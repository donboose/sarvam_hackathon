//! One investigation: it gives agents their work, moves them through the shared states and keeps count
//! of the money. What the work is, the orchestrator decides (see `lead`).

mod again;
mod lead;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::graph::{Graph, Id, Role};
use crate::judge::{self, Finding};
use crate::kit::Kit;
use crate::log::Log;
use crate::managed::{MAX_TEXT, Managed, Session, Step, Tokens, Tool, TurnError, json_answer};
use crate::prism::Prism;
use crate::roles;
use crate::state::{Event, State};
use crate::status::Status;

const FIX_TRIES: usize = 3;
const PROOF_TRIES: usize = 2;
const HOW_TO_PROVE_A_FIX: &str = "It reads only two things: the full output of `./prove fixed` from this turn, run as \
    a command of its own with nothing piped, cut or saved to a file, and the fix.patch that was in the case folder at that \
    moment. If your fix is already right, just run `./prove fixed` once more in that way. Then finish with the JSON. Do not \
    look into how the judge works.";
/// Charged for a stopped agent until Sarvam says what it had used.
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
    pub status: Status,
    pub max_rupees: f64,
}

/// Work for one agent. `resume` continues an earlier conversation with a shorter message.
struct Brief {
    text: String,
    case: Option<std::collections::BTreeMap<String, String>>,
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

/// A change the person makes to the plan while the agents work.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Steer {
    /// Something for the orchestrator to weigh.
    Say { text: String },
    /// New words for a task that has not started.
    Edit {
        id: Id,
        title: String,
        brief: String,
    },
    /// Leaves a task out, or stops it.
    Drop { id: Id },
    Add {
        kind: String,
        title: String,
        #[serde(default)]
        brief: String,
        #[serde(default)]
        needs: Vec<Id>,
    },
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
    /// No agent gets new work once this much is spent.
    limit: f64,
    /// What earlier rounds of the same conversation left behind.
    earlier: Mutex<Option<again::Earlier>>,
    /// Tokens already paid for, by session.
    paid: Mutex<HashMap<String, Tokens>>,
    /// Stopped agents whose cost is still a guess.
    guessed: Mutex<Vec<(Id, Session)>>,
    stop: Notify,
    /// Changes the orchestrator has not taken up yet. `None` once it is too late for them.
    steer: Mutex<Option<Vec<Steer>>>,
    steered: Notify,
    over: AtomicBool,
}

impl Run {
    pub fn new(id: String, team: Arc<Team>, log: Log) -> Self {
        Self {
            limit: team.max_rupees,
            earlier: Mutex::default(),
            id,
            team,
            log,
            graph: Mutex::default(),
            sessions: Mutex::default(),
            spent: Mutex::default(),
            paid: Mutex::default(),
            guessed: Mutex::default(),
            stop: Notify::new(),
            steer: Mutex::new(Some(Vec::new())),
            steered: Notify::new(),
            over: AtomicBool::new(false),
        }
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }

    /// Takes a change to the plan, or says in plain words why it cannot.
    pub fn steer(&self, change: Steer) -> Result<(), &'static str> {
        let fits = |text: &str, most: usize| text.chars().count() <= most;
        let titled = |title: &str| !title.trim().is_empty() && fits(title, 120);
        let mut queue = self.steer.lock().unwrap();
        let Some(queue) = queue.as_mut().filter(|_| !self.is_over()) else {
            return Err("It is too late to change the plan. The answer is being written.");
        };
        if self.spent() >= self.limit {
            return Err("This investigation has reached its spending limit.");
        }
        let graph = self.graph.lock().unwrap();
        let task = |id: Id| graph.tasks().get(id).filter(|task| task.role.is_planned());
        match &change {
            Steer::Say { text } if text.trim().is_empty() || !fits(text, 2000) => {
                return Err("Write up to 2,000 characters.");
            }
            Steer::Say { .. } => {}
            Steer::Edit { id, title, brief } => {
                if task(*id).is_none_or(|task| task.state != State::Waiting) {
                    return Err(
                        "This task has already started. You can stop it and add a new one.",
                    );
                }
                if !titled(title) || !fits(brief, 2000) {
                    return Err(
                        "A task needs a short title, and up to 2,000 characters of detail.",
                    );
                }
            }
            Steer::Drop { id } => {
                if task(*id).is_none_or(|task| task.state.is_over()) {
                    return Err("This task has already ended.");
                }
            }
            Steer::Add {
                kind,
                title,
                brief,
                needs,
            } => {
                if lead::role(kind).is_none() || needs.iter().any(|id| task(*id).is_none()) {
                    return Err("There is no such kind of task.");
                }
                if !titled(title) || !fits(brief, 2000) {
                    return Err(
                        "A task needs a short title, and up to 2,000 characters of detail.",
                    );
                }
                let round = graph.tasks().iter().rev();
                let round = round.take_while(|task| task.role != Role::Orchestrator);
                let count =
                    round.filter(|task| task.role.is_planned() && task.state != State::Skipped);
                let queued = queue.iter().filter(|one| matches!(one, Steer::Add { .. }));
                if count.count() + queued.count() >= lead::MAX_TASKS {
                    return Err("The plan is full. Remove a task first.");
                }
            }
        }
        queue.push(change);
        self.steered.notify_one();
        Ok(())
    }

    fn steering(&self) -> Vec<Steer> {
        let mut queue = self.steer.lock().unwrap();
        queue.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Ends steering, unless a change came in at the last moment.
    fn close_steering(&self) -> bool {
        let mut queue = self.steer.lock().unwrap();
        if queue.as_ref().is_some_and(|queue| !queue.is_empty()) {
            return false;
        }
        *queue = None;
        true
    }

    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Runs to the end, whatever happens, and leaves no agent working.
    pub async fn go(&self, question: &str, mode: Mode) {
        self.log.add(
            "run",
            json!({"id": self.id, "question": question, "mode": mode, "limit": self.limit}),
        );
        self.play(question, mode).await;
    }

    async fn play(&self, question: &str, mode: Mode) {
        let start = Instant::now();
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
        self.settle_guesses().await;
        self.log.add(
            "end",
            json!({"how": ended, "seconds": start.elapsed().as_secs(), "rupees": self.spent()}),
        );
        self.over.store(true, Ordering::Release);
        self.log.wake();
    }

    /// Spends at most this much more, if that is less than usual.
    pub fn cap(&mut self, rupees: f64) {
        let most = self.spent() + rupees;
        self.limit = self.limit.min(most);
    }

    fn spent(&self) -> f64 {
        *self.spent.lock().unwrap()
    }

    fn spend(&self, id: Id, rupees: f64, guessed: bool, model: &str, tokens: Option<Tokens>) {
        *self.spent.lock().unwrap() += rupees;
        self.log.add(
            "cost",
            json!({"id": id, "rupees": rupees, "guessed": guessed, "model": model, "tokens": tokens}),
        );
    }

    fn spend_tokens(&self, id: Id, session: &Session, tokens: Tokens) {
        let mut paid = self.paid.lock().unwrap();
        paid.entry(session.id.clone()).or_default().add(tokens);
        let rupees = tokens.rupees(&session.model);
        self.spend(id, rupees, false, &session.model, Some(tokens));
    }

    fn spend_stopped(&self, id: Id, session: &Session) {
        self.spend(id, STOPPED_RUPEES, true, &session.model, None);
        self.guessed.lock().unwrap().push((id, session.clone()));
    }

    /// Sarvam reports what a stopped agent used some 15 seconds later, so the guesses are replaced at the end.
    async fn settle_guesses(&self) {
        let guessed = std::mem::take(&mut *self.guessed.lock().unwrap());
        for (id, session) in guessed {
            let Some(used) = self.team.managed.used(&session).await else {
                continue;
            };
            let tokens = {
                let mut paid = self.paid.lock().unwrap();
                let paid = paid.entry(session.id.clone()).or_default();
                let tokens = used.minus(*paid);
                paid.add(tokens);
                tokens
            };
            let rupees = tokens.rupees(&session.model);
            *self.spent.lock().unwrap() += rupees - STOPPED_RUPEES;
            self.log.add(
                "cost_known",
                json!({"id": id, "rupees": rupees, "tokens": tokens}),
            );
        }
    }

    fn task(&self, role: Role, about: &str, brief: &str, needs: &[Id]) -> Id {
        let mut graph = self.graph.lock().unwrap();
        let task = graph.add(role, about, brief, needs);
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
            self.spend_stopped(id, &session);
        }
    }

    /// Gives a task to an agent. If it goes silent, another model takes over.
    async fn agent(&self, id: Id, mut brief: Brief) -> Result<Answer> {
        self.begin(id)?;
        let role = self.graph.lock().unwrap().tasks()[id].role;
        let result = self.try_models(id, role, &mut brief).await;
        self.settle(id, role, result)
    }

    /// Lets an agent work, and sends it back for as long as `check` finds something missing.
    async fn insist(
        &self,
        id: Id,
        mut brief: Brief,
        tries: usize,
        check: impl Fn(&[Tool]) -> Option<(&'static str, String)>,
    ) -> Result<Answer> {
        self.begin(id)?;
        let role = self.graph.lock().unwrap().tasks()[id].role;
        let mut result = self.try_models(id, role, &mut brief).await;
        for _ in 0..tries {
            let Ok(answer) = &result else { break };
            let Some((why, ask)) = check(&answer.tools) else {
                break;
            };
            self.log.add("sent_back", json!({"id": id, "why": why}));
            brief.resume = Some((answer.session.clone(), ask));
            let earlier = answer.tools.clone();
            result = self.try_models(id, role, &mut brief).await;
            if let Ok(answer) = &mut result {
                answer.tools.splice(0..0, earlier);
            }
        }
        self.settle(id, role, result)
    }

    /// A tester that stops without a proof is sent back, unless it showed that the suspect works.
    async fn prove(&self, id: Id, brief: Brief) -> Result<Answer> {
        self.insist(id, brief, PROOF_TRIES, |tools| {
            let proofs = judge::proofs(tools, &self.id);
            let Finding::Unproven { why } = judge::fault(&proofs) else {
                return None;
            };
            let works = proofs.iter().rfind(|proof| proof.mode == "broken");
            if works.is_some_and(|proof| proof.exit == 0) {
                return None;
            }
            let ask = format!(
                "The judge has no proof yet: {why} You have a fresh allowance of commands, so finish the job. If repro.sh \
                 is missing, write the smallest one now, and stop reading code. When it is ready, run `./prove broken` and \
                 `./prove control`, one after the other with the same repro.sh, each as a command of its own with nothing \
                 piped or cut. Then finish with the JSON."
            );
            Some((why, ask))
        })
        .await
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
            if !tells && self.spent() >= self.limit {
                bail!("this run reached its limit of ₹{:.0}", self.limit);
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
                        self.spend_tokens(id, &session, turn.tokens);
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
                        self.spend_stopped(id, &session);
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
        let sarvam = self.team.status.read().await;
        self.log.add("sarvam", sarvam.clone());
        let mut bridge = None;
        let mut english = false;
        let mut request = question.to_owned();
        let mut last = Vec::new();
        if mode == Mode::Indic {
            let id = self.task(Role::Translator, "Understand the person", "", &[]);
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
            english = text(&answer.json, "language").starts_with("en");
            bridge = Some(answer.session);
            last = vec![id];
        }

        let earlier = self.earlier.lock().unwrap().take();
        if let Some(earlier) = earlier
            .as_ref()
            .filter(|earlier| !earlier.material.is_empty())
        {
            request += &format!("\n\n{}", earlier.material);
        }
        let now = earlier.as_ref().map(|_| request.clone());
        let (facts, last) = self.investigate(&request, last, earlier, &sarvam).await?;
        let ask = now.map(|now| {
            format!(
                "The person has read your last answer and now says:\n{now}\n\nAnswer exactly that, from the facts. The headline \
                 answers it. Leave do_now, issue_title, issue_body, pr_title and pr_body empty unless this changes them.\n\n"
            )
        });
        let ask = ask.unwrap_or_default();
        let room = MAX_TEXT.saturating_sub(ask.len() + 100).max(MAX_TEXT / 2);
        let known = crate::managed::fit(&facts, room);
        let id = self.task(Role::Reporter, "Write the answer", "", &last);
        let mut report = self
            .agent(id, Brief::new(format!("{ask}Facts:\n{known}")))
            .await?
            .json;
        // Someone who writes in English gets the English answer as it is.
        if let Some(session) = bridge.filter(|_| !english) {
            let told = json!({"headline": report["headline"], "tldr": report["tldr"], "points": report["points"], "do_now": report["do_now"]});
            let back = self.task(Role::Translator, "Answer in their language", "", &[id]);
            let brief = Brief {
                text: format!("TEAM: The person wrote: {question}\nTell them: {told}"),
                case: None,
                resume: Some((session, format!("TEAM: {told}"))),
            };
            report["local"] = self.agent(back, brief).await?.json;
        }
        self.log
            .add("report", json!({"report": report, "facts": facts}));
        Ok(())
    }
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().trim().to_owned()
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
