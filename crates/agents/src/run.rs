//! The orchestrator. It hands out the tasks, moves every agent through the shared states, and
//! decides what happens next. The agents only ever see their own task.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::graph::{Graph, Id, Role};
use crate::judge::{self, Finding, Proof};
use crate::kit::Kit;
use crate::log::Log;
use crate::managed::{Managed, Session, Step, Tool, TurnError, json_answer};
use crate::prism::Prism;
use crate::roles;
use crate::state::{Event, State};

const FIX_TRIES: usize = 3;
const PARALLEL: usize = 2;
const PROOF_TRIES: usize = 2;
const HOW_TO_PROVE_A_FIX: &str = "It reads only two things: the full output of `./prove fixed` from this turn, run as \
    a command of its own with nothing piped, cut or saved to a file, and the fix.patch that was in the case folder at that \
    moment. If your fix is already right, just run `./prove fixed` once more in that way. Then finish with the JSON. Do not \
    look into how the judge works.";
/// Charged when an agent was stopped, because Sarvam only reports usage at the end.
const STOPPED_RUPEES: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Straight to the models that do the work.
    English,
    /// Sarvam 105B carries the words both ways.
    Indic,
}

pub struct Team {
    pub managed: Managed,
    pub prism: Prism,
    pub kit: Kit,
    pub max_rupees: f64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Suspect {
    title: String,
    why: String,
    #[serde(rename = "where")]
    place: String,
    test: String,
}

/// Work for one agent. `resume` continues an earlier conversation with a shorter message.
struct Brief {
    text: String,
    case: Option<BTreeMap<String, String>>,
    resume: Option<(Session, String)>,
}

impl Brief {
    fn new(text: String) -> Self {
        Self {
            text,
            case: None,
            resume: None,
        }
    }
}

struct Answer {
    json: Value,
    tools: Vec<Tool>,
    session: Session,
}

pub struct Run {
    pub id: String,
    team: Arc<Team>,
    pub log: Log,
    graph: Mutex<Graph>,
    sessions: Mutex<HashMap<Id, Session>>,
    spent: Mutex<f64>,
    stop: Notify,
    over: AtomicBool,
}

impl Run {
    pub fn new(id: String, team: Arc<Team>, log: Log) -> Self {
        Self {
            id,
            team,
            log,
            graph: Mutex::default(),
            sessions: Mutex::default(),
            spent: Mutex::default(),
            stop: Notify::new(),
            over: AtomicBool::new(false),
        }
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }

    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Runs to the end, whatever happens, and leaves no agent working.
    pub async fn go(&self, question: &str, mode: Mode) {
        let start = Instant::now();
        self.log.add(
            "run",
            json!({"id": self.id, "question": question, "mode": mode}),
        );
        let ended = tokio::select! {
            result = self.work(question, mode) => match result {
                Ok(()) => "done",
                Err(error) => {
                    self.log.add("problem", json!({"text": format!("{error:#}")}));
                    "failed"
                }
            },
            () = self.stop.notified() => "stopped",
        };
        let open: Vec<Id> = {
            let graph = self.graph.lock().unwrap();
            let open = graph.tasks().iter().filter(|task| !task.state.is_over());
            open.map(|task| task.id).collect()
        };
        for id in open {
            self.drop_task(id).await;
        }
        self.log.add(
            "end",
            json!({"how": ended, "seconds": start.elapsed().as_secs(), "rupees": self.spent()}),
        );
        self.over.store(true, Ordering::Release);
        self.log.wake();
    }

    fn spent(&self) -> f64 {
        *self.spent.lock().unwrap()
    }

    fn spend(&self, id: Id, rupees: f64, guessed: bool) {
        *self.spent.lock().unwrap() += rupees;
        self.log.add(
            "cost",
            json!({"id": id, "rupees": rupees, "guessed": guessed}),
        );
    }

    fn task(&self, role: Role, about: &str, needs: &[Id]) -> Id {
        let mut graph = self.graph.lock().unwrap();
        let task = graph.add(role, about, needs);
        self.log.add("task", json!({"task": task}));
        task.id
    }

    fn state(&self, id: Id) -> State {
        self.graph.lock().unwrap().tasks()[id].state
    }

    fn change(&self, id: Id, event: Event, why: &str) {
        let mut graph = self.graph.lock().unwrap();
        let before = graph.tasks()[id].state;
        match graph.change(id, event) {
            Ok(state) if state != before => {
                self.log
                    .add("state", json!({"id": id, "state": state, "why": why}));
            }
            Ok(_) => {}
            Err(error) => eprintln!("task {id}: {error}"),
        }
    }

    /// Takes a task from waiting to working.
    fn begin(&self, id: Id) -> Result<()> {
        if !self.graph.lock().unwrap().is_free(id) {
            bail!("task {id} started too early");
        }
        self.change(id, Event::Unblock, "");
        Ok(())
    }

    async fn drop_task(&self, id: Id) {
        self.change(id, Event::Skip, "no longer needed");
        let session = self.sessions.lock().unwrap().remove(&id);
        if let Some(session) = session {
            self.team.managed.stop(&session).await;
            self.spend(id, STOPPED_RUPEES, true);
        }
    }

    /// Plain code or a single question to Prism: no conversation, but the same states.
    fn instant<T>(&self, id: Id, work: impl FnOnce() -> T) -> Result<T> {
        self.begin(id)?;
        self.change(id, Event::Start, "");
        let result = work();
        self.change(id, Event::Finish, "");
        Ok(result)
    }

    /// Gives a task to an agent. If it goes silent, another model takes over.
    async fn agent(&self, id: Id, mut brief: Brief) -> Result<Answer> {
        self.begin(id)?;
        let role = self.graph.lock().unwrap().tasks()[id].role;
        let result = self.try_models(id, role, &mut brief).await;
        self.settle(id, role, result)
    }

    /// A reproducer that stops without a proof is sent back, unless it showed that the suspect works.
    async fn prove(&self, id: Id, mut brief: Brief) -> Result<Answer> {
        self.begin(id)?;
        let mut result = self.try_models(id, Role::Reproducer, &mut brief).await;
        for _ in 0..PROOF_TRIES {
            let Ok(answer) = &result else { break };
            let proofs = judge::proofs(&answer.tools, &self.id);
            let Finding::Unproven { why } = judge::fault(&proofs) else {
                break;
            };
            let works = proofs.iter().rfind(|proof| proof.mode == "broken");
            if works.is_some_and(|proof| proof.exit == 0) {
                break;
            }
            self.log.add("sent_back", json!({"id": id, "why": why}));
            let ask = format!(
                "The judge has no proof yet: {why} You have a fresh allowance of commands, so finish the job. If repro.sh \
                 is missing, write the smallest one now, and stop reading code. When it is ready, run `./prove broken` and \
                 `./prove control`, one after the other with the same repro.sh, each as a command of its own with nothing \
                 piped or cut. Then finish with the JSON."
            );
            brief.resume = Some((answer.session.clone(), ask));
            let earlier = answer.tools.clone();
            result = self.try_models(id, Role::Reproducer, &mut brief).await;
            if let Ok(answer) = &mut result {
                answer.tools.splice(0..0, earlier);
            }
        }
        self.settle(id, Role::Reproducer, result)
    }

    fn settle(&self, id: Id, role: Role, result: Result<Answer>) -> Result<Answer> {
        self.sessions.lock().unwrap().remove(&id);
        match &result {
            Ok(_) => self.change(id, Event::Finish, ""),
            Err(error) => self.change(id, Event::Fail, &format!("{error:#}")),
        }
        result.with_context(|| format!("{role:?} failed"))
    }

    async fn try_models(&self, id: Id, role: Role, brief: &mut Brief) -> Result<Answer> {
        let mut models = roles::models(role).iter().peekable();
        while let Some(model) = models.next() {
            // Whatever happens, there is enough left to tell the person what was found.
            let tells = matches!(role, Role::Reporter | Role::Translator);
            if !tells && self.spent() >= self.team.max_rupees {
                bail!("this run reached its limit of ₹{}", self.team.max_rupees);
            }
            let managed = &self.team.managed;
            let (session, text, files) = match brief.resume.take() {
                Some((session, text)) => (session, text, vec![]),
                None => {
                    let name = format!("dobara-{}", format!("{role:?}").to_lowercase());
                    let settings = roles::settings(role, model);
                    let told = roles::instructions(role);
                    let agent = managed.agent(&name, &told, &settings).await?;
                    let session = managed.session(&agent, model).await?;
                    let files = match &brief.case {
                        Some(files) => vec![self.team.kit.pack(&self.id, files)?],
                        None => vec![],
                    };
                    (session, brief.text.clone(), files)
                }
            };
            self.sessions.lock().unwrap().insert(id, session.clone());
            self.log
                .add("model", json!({"id": id, "model": session.model}));
            if self.state(id) == State::Ready {
                self.change(id, Event::Start, "");
            }

            let mut text = text;
            let mut files = files;
            let mut tools = Vec::new();
            let mut asked_again = false;
            let mut woken = false;
            loop {
                let mut watcher = Watcher::new(self, id);
                let sent = managed.send(&session, &text, &files, |step| watcher.see(step));
                let sent = sent.await;
                watcher.flush();
                match sent {
                    Ok(turn) => {
                        self.spend(id, turn.rupees, false);
                        tools.extend(turn.tools.iter().cloned());
                        match json_answer(&turn) {
                            Ok(json) => {
                                return Ok(Answer {
                                    json,
                                    tools,
                                    session,
                                });
                            }
                            Err(error) if asked_again => return Err(error),
                            Err(_) => {
                                asked_again = true;
                                self.log.add(
                                    "sent_back",
                                    json!({"id": id, "why": "It did not finish with an answer."}),
                                );
                                files = vec![];
                                text =
                                    "Stop working now. Reply with only the JSON you were asked to \
                                        finish with, and nothing else."
                                        .into();
                            }
                        }
                    }
                    Err(TurnError::Other(error)) => return Err(error),
                    Err(TurnError::Stalled(seconds)) => {
                        self.change(id, Event::Silence, &format!("silent for {seconds} s"));
                        managed.stop(&session).await;
                        // Its sandbox still holds the work, so waking it costs far less than starting again.
                        if !woken {
                            woken = true;
                            self.change(id, Event::HandOver, "woken up to carry on");
                            self.change(id, Event::Start, "");
                            files = vec![];
                            text = "You went silent and were stopped. Your files are still there. Carry on from where \
                                    you were, and finish with the JSON."
                                .into();
                            continue;
                        }
                        self.spend(id, STOPPED_RUPEES, true);
                        match models.peek() {
                            Some(next) => {
                                self.change(id, Event::HandOver, &format!("handed to {next}"));
                            }
                            None => bail!("every model went silent"),
                        }
                        break;
                    }
                }
            }
        }
        bail!("no model could do this")
    }

    async fn work(&self, question: &str, mode: Mode) -> Result<()> {
        let mut last = Vec::new();
        let mut bridge = None;
        let mut request = question.to_owned();
        if mode == Mode::Indic {
            let id = self.task(Role::Translator, "Understand the person", &[]);
            let answer = self
                .agent(id, Brief::new(format!("PERSON: {question}")))
                .await?;
            request = text(&answer.json, "task");
            if request.is_empty() {
                bail!("the question could not be translated");
            }
            self.log.add(
                "english",
                json!({"text": request, "language": answer.json["language"]}),
            );
            bridge = Some(answer.session);
            last = vec![id];
        }

        let scout = self.task(Role::Scout, "Read the software", &last);
        let found = self
            .agent(scout, Brief::new(format!("The person says:\n{request}")))
            .await?;
        let software = text(&found.json, "software");
        let suspects: Vec<Suspect> =
            serde_json::from_value(found.json["suspects"].clone()).unwrap_or_default();
        self.log.add(
            "suspects",
            json!({"software": software, "suspects": suspects}),
        );
        let mut last = scout;
        let mut suspects: Vec<Suspect> = suspects.into_iter().take(3).collect();
        if suspects.len() > 1 {
            let ranker = self.task(Role::Ranker, "Order the suspects", &[scout]);
            suspects = self.rank(ranker, &request, suspects).await?;
            last = ranker;
        }

        let mut proven = None;
        let mut whys = Vec::new();
        for group in suspects.chunks(PARALLEL) {
            let (judge, found) = self.reproduce(last, &request, &software, group).await?;
            last = judge;
            match found {
                Ok(found) => {
                    proven = Some(found);
                    break;
                }
                Err(more) => whys.extend(more),
            }
        }

        let mut facts = json!({
            "person": request, "software": software, "missing": found.json["missing"],
        });
        if let Some((answer, broken, control)) = proven {
            facts["finding"] = answer.clone();
            facts["with_the_fault"] = summary(&broken);
            facts["with_one_change"] = summary(&control);
            if answer["owner"] != "sarvam" {
                let (task, fix) = self.fix(last, &answer, &broken, &control, &request).await?;
                last = task;
                facts["fix"] = fix;
            }
        } else {
            facts["not_proven"] = json!(whys);
        }

        let id = self.task(Role::Reporter, "Write the answer", &[last]);
        let mut report = self
            .agent(id, Brief::new(format!("Facts:\n{facts:#}")))
            .await?
            .json;
        if let Some(session) = bridge {
            let told = json!({"headline": report["headline"], "answer": report["answer"], "do_now": report["do_now"]});
            let back = self.task(Role::Translator, "Answer in their language", &[id]);
            let brief = Brief {
                text: format!("TEAM: The person wrote: {question}\nTell them: {told}"),
                case: None,
                resume: Some((session, format!("TEAM: {told}"))),
            };
            report["local"] = self.agent(back, brief).await?.json["answer"].clone();
        }
        self.log
            .add("report", json!({"report": report, "facts": facts}));
        Ok(())
    }

    async fn rank(&self, id: Id, request: &str, list: Vec<Suspect>) -> Result<Vec<Suspect>> {
        self.begin(id)?;
        self.change(id, Event::Start, "");
        let causes: Vec<String> = list
            .iter()
            .map(|s| format!("{}. {}", s.title, s.why))
            .collect();
        let (scores, rupees) = match self.team.prism.rank(request, &causes).await {
            Ok(ranked) => ranked,
            // The scout's own order is good enough to go on with.
            Err(error) => {
                self.change(id, Event::Fail, &format!("{error:#}"));
                return Ok(list);
            }
        };
        self.spend(id, rupees, false);
        let mut scored: Vec<_> = scores.into_iter().zip(list).collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let shown: Vec<_> = scored
            .iter()
            .map(|(score, suspect)| json!({"title": suspect.title, "score": score}))
            .collect();
        self.log.add("ranking", json!({"id": id, "ranking": shown}));
        self.change(id, Event::Finish, "");
        Ok(scored.into_iter().map(|(_, suspect)| suspect).collect())
    }

    /// Tests suspects side by side and stops the rest as soon as one is proven.
    async fn reproduce(
        &self,
        after: Id,
        request: &str,
        software: &str,
        suspects: &[Suspect],
    ) -> Result<(Id, Result<(Value, Box<Proof>, Box<Proof>), Vec<Value>>)> {
        let ids: Vec<Id> = suspects
            .iter()
            .map(|suspect| self.task(Role::Reproducer, &suspect.title, &[after]))
            .collect();
        let judge = self.task(Role::Judge, "Check the proof", &ids);
        let mut working: FuturesUnordered<_> = ids
            .iter()
            .zip(suspects)
            .map(|(&id, suspect)| async move {
                let brief = Brief {
                    text: format!(
                        "The person says:\n{request}\n\nSoftware: {software}\nSuspect: {}\nWhy: {}\nWhere: {}\nHow to test: {}",
                        suspect.title, suspect.why, suspect.place, suspect.test
                    ),
                    case: Some(BTreeMap::new()),
                    resume: None,
                };
                (id, suspect, self.prove(id, brief).await)
            })
            .collect();
        let mut proven = None;
        let mut whys = Vec::new();
        while let Some((id, suspect, answer)) = working.next().await {
            let finding = match &answer {
                Ok(answer) => judge::fault(&judge::proofs(&answer.tools, &self.id)),
                Err(_) => Finding::Unproven {
                    why: "The agent could not finish.",
                },
            };
            match (finding, answer) {
                (Finding::Proven { broken, control }, Ok(answer)) => {
                    proven = Some((id, answer.json, broken, control));
                    break;
                }
                (Finding::Unproven { why }, _) => {
                    whys.push(json!({"id": id, "suspect": suspect.title, "why": why}));
                }
                (Finding::Proven { .. }, Err(_)) => {}
            }
        }
        drop(working);
        for id in ids {
            let over = self.state(id).is_over();
            if !over {
                self.drop_task(id).await;
            }
        }
        self.instant(judge, || match &proven {
            Some((id, answer, broken, control)) => self.log.add(
                "finding",
                json!({"id": judge, "of": id, "proven": true, "answer": answer, "broken": broken, "control": control}),
            ),
            None => self
                .log
                .add("finding", json!({"id": judge, "proven": false, "whys": whys})),
        })?;
        let proven = proven.map(|(_, answer, broken, control)| (answer, broken, control));
        Ok((judge, proven.ok_or(whys)))
    }

    async fn fix(
        &self,
        after: Id,
        answer: &Value,
        broken: &Proof,
        control: &Proof,
        request: &str,
    ) -> Result<(Id, Value)> {
        let full = format!(
            "Proven fault:\n{answer:#}\n\nIt fails like this: {}\nIt works with one change: {}",
            summary(broken),
            summary(control)
        );
        let mut last = after;
        let mut resume: Option<(Session, String)> = None;
        let mut result = json!({"proven": false, "why": "No fix was found."});
        for attempt in 1..=FIX_TRIES {
            let about = match attempt {
                1 => "Write the fix".to_owned(),
                _ => format!("Try again ({attempt} of {FIX_TRIES})"),
            };
            let fixer = self.task(Role::Fixer, &about, &[last]);
            let judge = self.task(Role::Judge, "Run the same test", &[fixer]);
            let feedback = resume.as_ref().map(|(_, text)| text.clone());
            let brief = Brief {
                text: match feedback {
                    Some(feedback) => format!("{full}\n\nAn earlier fix was refused: {feedback}"),
                    None => full.clone(),
                },
                case: Some(broken.files.clone()),
                resume: resume.take(),
            };
            let fixed = self.agent(fixer, brief).await;
            let checked = match &fixed {
                Ok(fixed) => judge::fix(&judge::proofs(&fixed.tools, &self.id), broken),
                Err(_) => Err("The agent could not finish."),
            };
            self.instant(judge, || {
                let (patch, why) = match &checked {
                    Ok(patch) => (Some(patch), None),
                    Err(why) => (None, Some(why)),
                };
                self.log.add(
                    "fix",
                    json!({"id": judge, "proven": patch.is_some(), "patch": patch, "why": why}),
                );
            })?;
            last = judge;
            let Ok(fixed) = fixed else { break };
            let patch = match checked {
                Ok(patch) => patch,
                Err(why) => {
                    result = json!({"proven": false, "why": why});
                    let ask = format!("The judge refused this: {why} {HOW_TO_PROVE_A_FIX}");
                    resume = Some((fixed.session, ask));
                    continue;
                }
            };

            let skeptic = self.task(Role::Skeptic, "Look for holes", &[judge]);
            let evidence = json!({
                "person": request, "finding": answer, "test_files": broken.files,
                "with_the_fault": summary(broken), "with_one_change": summary(control),
                "fix": patch, "same_test_with_the_fix": "passed",
            });
            let doubt = self
                .agent(skeptic, Brief::new(format!("Evidence:\n{evidence:#}")))
                .await;
            last = skeptic;
            let review = doubt.map(|answer| answer.json).unwrap_or(Value::Null);
            self.log
                .add("review", json!({"id": skeptic, "review": review}));
            result = json!({
                "proven": true, "patch": patch, "summary": fixed.json["summary"],
                "unchecked": fixed.json["unchecked"], "review": review,
            });
            // One more try is worth it; after that the person sees the doubt and decides.
            if attempt == 1 && review["fix_is_wrong"] == true {
                let ask = format!(
                    "A reviewer says: {} If they are right, improve fix.patch and run `./prove fixed` again. \
                     If they are wrong, run `./prove fixed` again unchanged. Finish with the JSON.",
                    text(&review, "doubt")
                );
                resume = Some((fixed.session, ask));
                continue;
            }
            break;
        }
        Ok((last, result))
    }
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().trim().to_owned()
}

fn summary(proof: &Proof) -> Value {
    json!({"exit": proof.exit, "sarvam_said": proof.refusals, "last_line": proof.last, "seconds": proof.ms / 1000})
}

/// Turns what an agent does into states and log lines, joining the small pieces of text.
struct Watcher<'a> {
    run: &'a Run,
    id: Id,
    kind: &'static str,
    text: String,
    since: Instant,
    running: Vec<(String, Instant)>,
}

impl<'a> Watcher<'a> {
    fn new(run: &'a Run, id: Id) -> Self {
        Self {
            run,
            id,
            kind: "",
            text: String::new(),
            since: Instant::now(),
            running: vec![],
        }
    }

    fn flush(&mut self) {
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.run.log.add(
                "text",
                json!({"id": self.id, "kind": self.kind, "text": text}),
            );
        }
        self.since = Instant::now();
    }

    fn say(&mut self, kind: &'static str, text: &str) {
        if self.kind != kind || self.since.elapsed().as_millis() > 250 {
            self.flush();
        }
        self.kind = kind;
        self.text.push_str(text);
    }

    fn see(&mut self, step: Step) {
        match step {
            Step::Think(text) => {
                self.run.change(self.id, Event::Think, "");
                self.say("think", &text);
            }
            Step::Write(text) => {
                self.run.change(self.id, Event::Write, "");
                self.say("write", &text);
            }
            Step::ToolTyping => {
                self.flush();
                self.run.change(self.id, Event::Write, "");
            }
            Step::ToolInput { call, name, input } => {
                self.flush();
                self.running.push((call.clone(), Instant::now()));
                self.run.change(self.id, Event::RunTool, "");
                let command = input["command"].as_str().map(str::to_owned);
                let command = clip(&command.unwrap_or_else(|| input.to_string()), 4000);
                self.run.log.add(
                    "tool",
                    json!({"id": self.id, "call": call, "name": name, "command": command, "about": input["description"]}),
                );
            }
            Step::ToolDone {
                call,
                output,
                failed,
            } => {
                let took = self
                    .running
                    .iter()
                    .position(|(running, _)| *running == call);
                let took = took.map(|at| self.running.remove(at).1.elapsed().as_millis() as u64);
                let shown = match &output["stdout"] {
                    Value::String(stdout) => {
                        let stderr = output["stderr"].as_str().unwrap_or_default();
                        format!("{stdout}{stderr}")
                    }
                    _ => output
                        .as_str()
                        .map_or_else(|| output.to_string(), str::to_owned),
                };
                self.run.log.add(
                    "tool_done",
                    json!({"id": self.id, "call": call, "output": clip(&shown, 3000), "exit": output["exitCode"], "failed": failed, "took": took}),
                );
                if self.running.is_empty() && self.run.state(self.id) == State::Running {
                    self.run.change(self.id, Event::ToolDone, "");
                }
            }
        }
    }
}

fn clip(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
