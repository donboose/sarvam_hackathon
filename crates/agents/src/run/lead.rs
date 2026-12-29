//! The orchestrator at work. It designs a graph for the problem, and every time a task ends it may redraw
//! what has not started. The rules it cannot change are here, in plain code: what counts as proven, how
//! many tasks there may be, and when the money is spent.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::again::Earlier;
use super::{Answer, Brief, FIX_TRIES, HOW_TO_PROVE_A_FIX, Run, Steer};
use crate::graph::{Id, Role};
use crate::judge::{self, Finding, Proof};
use crate::managed::Session;
use crate::state::{Event, State};

const PARALLEL: usize = 3;
pub(super) const MAX_TASKS: usize = 12;
/// Longer results are cut before they go to another agent.
const MAX_RESULT: usize = 6000;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Plan {
    /// A title, a line and a few points for the person watching.
    say: Value,
    tasks: Vec<Wish>,
    stop: Vec<String>,
    finished: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Wish {
    key: String,
    kind: String,
    title: String,
    brief: String,
    needs: Vec<String>,
}

pub(super) fn role(kind: &str) -> Option<Role> {
    Some(match kind {
        "look" => Role::Scout,
        "rank" => Role::Ranker,
        "test" => Role::Reproducer,
        "fix" => Role::Fixer,
        "review" => Role::Skeptic,
        _ => return None,
    })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Suspect {
    pub(super) title: String,
    why: String,
    #[serde(rename = "where")]
    place: String,
    test: String,
}

#[derive(Clone)]
pub(super) struct Fault {
    pub(super) answer: Value,
    pub(super) broken: Proof,
    pub(super) control: Proof,
}

/// What a task left behind for the ones after it.
#[derive(Clone, Default)]
pub(super) struct Outcome {
    /// For the orchestrator and the agents that need this task.
    pub(super) result: Value,
    pub(super) suspects: Vec<Suspect>,
    pub(super) fault: Option<Fault>,
    pub(super) patch: Option<String>,
}

#[derive(Default)]
pub(super) struct Board {
    pub(super) keys: HashMap<String, Id>,
    pub(super) done: BTreeMap<Id, Outcome>,
    stops: HashMap<Id, Arc<Notify>>,
    /// Tasks whose results the orchestrator has not seen.
    news: Vec<Id>,
    /// What the person changed, for the orchestrator to hear.
    notes: Vec<String>,
    /// Tasks the person wrote or changed. The orchestrator must leave these alone.
    theirs: HashSet<Id>,
    /// Keys of tasks the person removed, which must not come back.
    removed: HashSet<String>,
    /// Everything the person said on the way, for the report.
    said: Vec<String>,
    /// How many keys and tasks there were when this round began.
    before: (usize, usize),
}

/// The orchestrator's own conversation, which lasts the whole run.
struct Lead {
    id: Id,
    session: Option<Session>,
    /// Everything it was told, in case another model has to take over.
    told: String,
}

impl Run {
    /// Runs the orchestrator's graph to its end. Returns the facts for the report and the tasks they came from.
    pub(super) async fn investigate(
        &self,
        request: &str,
        after: Vec<Id>,
        earlier: Option<Earlier>,
        sarvam: &Value,
    ) -> Result<(Value, Vec<Id>)> {
        let (first, request, title, mut board) = match earlier {
            None => (
                format!("The person says:\n{request}"),
                request.to_owned(),
                "Plan the investigation",
                Board::default(),
            ),
            Some(earlier) => (
                earlier.brief(request),
                format!("{}\n\nLater they said:\n{request}", earlier.asked),
                "Take up what you said",
                earlier.board,
            ),
        };
        let first = format!("{first}\n\n{}", crate::status::words(sarvam));
        let request = request.as_str();
        board.before = (board.keys.len(), self.count());
        let id = self.task(Role::Orchestrator, title, "", &after);
        let lead = Lead {
            id,
            session: None,
            told: String::new(),
        };
        let mut finished = false;
        let mut deciding = Some(Box::pin(self.decide(lead, first)));
        let mut resting = None;
        let mut working = FuturesUnordered::new();
        loop {
            tokio::select! {
                (lead, plan) = async { deciding.as_mut().expect("checked").await }, if deciding.is_some() => {
                    deciding = None;
                    resting = Some(lead);
                    match plan {
                        Ok(plan) => finished = self.redraw(&mut board, plan),
                        // Without a first plan there is nothing to go on. Later, the graph as drawn still stands.
                        Err(error) if board.keys.len() == board.before.0 => return Err(error),
                        Err(_) => {}
                    }
                }
                Some((id, outcome)) = working.next(), if !working.is_empty() => {
                    board.stops.remove(&id);
                    if let Some(outcome) = outcome {
                        board.done.insert(id, outcome);
                        board.news.push(id);
                    } else {
                        self.drop_task(id).await;
                    }
                }
                () = self.steered.notified() => {}
            }
            for change in self.steering() {
                self.obey(&mut board, change);
            }
            if deciding.is_some() {
                continue;
            }
            let broke = self.spent() >= self.limit;
            let over = self.state(id).is_over();
            finished &= board.notes.is_empty();
            let told = !board.news.is_empty() || !board.notes.is_empty();
            if told && !finished && !broke && !over {
                let news = self.news(&mut board);
                let lead = resting.take().expect("it rests while nobody decides");
                deciding = Some(Box::pin(self.decide(lead, news)));
                continue;
            }
            if !finished && !broke {
                for id in self.ready() {
                    if board.stops.len() == PARALLEL {
                        break;
                    }
                    let stop = Arc::new(Notify::new());
                    board.stops.insert(id, stop.clone());
                    let needs = self.graph.lock().unwrap().tasks()[id].needs.clone();
                    let done = board.done.clone();
                    working.push(async move {
                        tokio::select! {
                            outcome = self.carry_out(id, request, &needs, done) => (id, Some(outcome)),
                            () = stop.notified() => (id, None),
                        }
                    });
                }
            }
            if (finished || working.is_empty()) && self.close_steering() {
                break;
            }
        }
        drop(working);
        let open: Vec<Id> = {
            let graph = self.graph.lock().unwrap();
            let open = graph.tasks().iter();
            let open = open.filter(|task| task.id > id && !task.state.is_over());
            open.map(|task| task.id).collect()
        };
        for id in open {
            self.drop_task(id).await;
        }
        if !self.state(id).is_over() {
            self.wake(id);
            self.change(id, Event::Finish, "");
        }
        Ok((self.facts(request, &board, sarvam), self.leaves(id)))
    }

    /// Asks the orchestrator what to do now. In between it waits, like any task that needs another.
    async fn decide(&self, mut lead: Lead, news: String) -> (Lead, Result<Plan>) {
        lead.told = format!("{}\n\n{news}", lead.told).trim().to_owned();
        self.change(lead.id, Event::Unblock, "");
        let mut brief = Brief::new(lead.told.clone());
        brief.resume = lead.session.clone().map(|session| (session, news));
        let answer = self
            .try_models(lead.id, Role::Orchestrator, &mut brief)
            .await;
        self.sessions.lock().unwrap().remove(&lead.id);
        let plan = answer.and_then(|answer| {
            lead.session = Some(answer.session);
            Ok(serde_json::from_value(answer.json)?)
        });
        match &plan {
            Ok(_) => self.change(lead.id, Event::Rest, ""),
            Err(error) => self.change(lead.id, Event::Fail, &format!("{error:#}")),
        }
        (lead, plan)
    }

    fn wake(&self, id: Id) {
        self.change(id, Event::Unblock, "");
        self.change(id, Event::Start, "");
    }

    /// Puts the orchestrator's wishes into the graph, as far as the rules allow. Returns whether it is finished.
    fn redraw(&self, board: &mut Board, plan: Plan) -> bool {
        self.log.add("plan", json!({"say": plan.say}));
        for key in &plan.stop {
            let id = board.keys.get(key);
            let id = id.filter(|id| !board.theirs.contains(id));
            if let Some(stop) = id.and_then(|id| board.stops.get(id)) {
                stop.notify_one();
            }
        }
        let mut wished = Vec::new();
        for wish in &plan.tasks {
            let Some(role) = role(&wish.kind) else {
                continue;
            };
            if board.removed.contains(&wish.key) {
                continue;
            }
            let known = board.keys.get(&wish.key).copied();
            if known.is_some_and(|id| board.theirs.contains(&id)) {
                continue;
            }
            let waiting = known.filter(|id| self.state(*id) == State::Waiting);
            let same = waiting.filter(|id| self.graph.lock().unwrap().tasks()[*id].role == role);
            let id = match same {
                Some(id) => {
                    let mut graph = self.graph.lock().unwrap();
                    graph.reword(id, &wish.title, &wish.brief);
                    id
                }
                // A key that has already been worked on names the finished task, not a new one.
                None if known.is_some() && waiting.is_none() => continue,
                None if board.keys.len() >= board.before.0 + MAX_TASKS
                    || self.count() >= board.before.1 + 2 * MAX_TASKS =>
                {
                    continue;
                }
                None => {
                    let id = self.task(role, &wish.title, &wish.brief, &[]);
                    board.keys.insert(wish.key.clone(), id);
                    id
                }
            };
            wished.push((id, wish));
        }
        // Lines come second, because a wish may name a task further down the list.
        for (id, wish) in &wished {
            let needs: Vec<Id> = wish
                .needs
                .iter()
                .filter_map(|key| board.keys.get(key).copied())
                .collect();
            let mut graph = self.graph.lock().unwrap();
            graph.rewire(*id, &needs);
            self.log.add("redraw", json!({"task": graph.tasks()[*id]}));
        }
        let dropped: Vec<Id> = board
            .keys
            .values()
            .copied()
            .filter(|id| self.state(*id) == State::Waiting && !board.theirs.contains(id))
            .filter(|id| !wished.iter().any(|(wished, _)| wished == id))
            .collect();
        for id in dropped {
            self.change(id, Event::Skip, "dropped from the plan");
        }
        board
            .keys
            .retain(|_, id| self.state(*id) != State::Skipped || board.done.contains_key(id));
        // Work the person asked for is still done.
        let theirs = board.theirs.iter().any(|id| !self.state(*id).is_over());
        plan.finished && wished.is_empty() && !theirs
    }

    /// Carries out what the person changed. It was checked when they sent it, but tasks move on.
    fn obey(&self, board: &mut Board, change: Steer) {
        let key = |id: Id| {
            let key = board.keys.iter().find(|(_, known)| **known == id);
            key.map(|(key, _)| key.clone()).unwrap_or_default()
        };
        self.log.add("steer", json!(change));
        let note = match change {
            Steer::Say { text } => {
                board.said.push(text.clone());
                format!("They say: {text}")
            }
            Steer::Edit { id, title, brief } => {
                if self.state(id) != State::Waiting {
                    return;
                }
                let mut graph = self.graph.lock().unwrap();
                graph.reword(id, &title, &brief);
                self.log.add("redraw", json!({"task": graph.tasks()[id]}));
                board.theirs.insert(id);
                format!("They rewrote {}: {title}. {brief}", key(id))
            }
            Steer::Drop { id } => {
                let key = key(id);
                board.removed.insert(key.clone());
                board.theirs.remove(&id);
                if let Some(stop) = board.stops.get(&id) {
                    stop.notify_one();
                } else if !self.state(id).is_over() {
                    self.change(id, Event::Skip, "you removed it");
                }
                format!("They removed {key}. Do not plan it again.")
            }
            Steer::Add {
                kind,
                title,
                brief,
                needs,
            } => {
                let Some(role) = role(&kind) else { return };
                let id = self.task(role, &title, &brief, &needs);
                let key = format!("theirs-{id}");
                board.keys.insert(key.clone(), id);
                board.theirs.insert(id);
                let needs: Vec<String> = needs
                    .iter()
                    .filter_map(|need| board.keys.iter().find(|(_, id)| *id == need))
                    .map(|(key, _)| key.clone())
                    .collect();
                format!(
                    "They added {key}, a {kind}: {title}. {brief} It waits for: {}",
                    needs.join(", ")
                )
            }
        };
        board.notes.push(note);
    }

    fn count(&self) -> usize {
        self.graph.lock().unwrap().tasks().len()
    }

    fn ready(&self) -> Vec<Id> {
        let graph = self.graph.lock().unwrap();
        let ready = graph.tasks().iter().filter(|task| {
            task.role != Role::Orchestrator
                && task.state == State::Waiting
                && graph.is_free(task.id)
        });
        ready.map(|task| task.id).collect()
    }

    /// The last tasks that did something, which the report builds on.
    fn leaves(&self, lead: Id) -> Vec<Id> {
        let graph = self.graph.lock().unwrap();
        let done = |id: Id| graph.tasks()[id].state == State::Done;
        let leaf = |id: Id| {
            !graph
                .tasks()
                .iter()
                .any(|task| done(task.id) && task.needs.contains(&id))
        };
        let leaves: Vec<Id> = (lead + 1..graph.tasks().len())
            .filter(|id| done(*id) && leaf(*id))
            .collect();
        if leaves.is_empty() {
            vec![lead]
        } else {
            leaves
        }
    }

    /// What the orchestrator needs to know now.
    fn news(&self, board: &mut Board) -> String {
        let names: HashMap<Id, &String> = board.keys.iter().map(|(key, id)| (*id, key)).collect();
        let graph = self.graph.lock().unwrap();
        let list = |wanted: &dyn Fn(State) -> bool| {
            let tasks = graph.tasks().iter();
            let keys = tasks.filter(|task| wanted(task.state) && names.contains_key(&task.id));
            let keys: Vec<&str> = keys.map(|task| names[&task.id].as_str()).collect();
            if keys.is_empty() {
                "none".to_owned()
            } else {
                keys.join(", ")
            }
        };
        let mut out = String::new();
        if !board.notes.is_empty() {
            out += &format!("The person steers:\n- {}\n\n", board.notes.join("\n- "));
            board.notes.clear();
        }
        for id in board.news.drain(..) {
            let result = clip(&board.done[&id].result);
            out += &format!("Result of {}:\n{result}\n\n", names[&id]);
        }
        out + &format!(
            "Running: {}\nNot started: {}\nSpent: ₹{:.0} of ₹{}\n\nWhat now?",
            list(&|state| !state.is_over() && state != State::Waiting),
            list(&|state| state == State::Waiting),
            self.spent(),
            self.limit.round()
        )
    }

    /// One task from start to end. It always ends in a state and an outcome, never in an error.
    async fn carry_out(
        &self,
        id: Id,
        request: &str,
        needs: &[Id],
        done: BTreeMap<Id, Outcome>,
    ) -> Outcome {
        let task = self.graph.lock().unwrap().tasks()[id].clone();
        let near: Vec<&Outcome> = needs.iter().filter_map(|need| done.get(need)).collect();
        let mut brief = format!(
            "The person says:\n{request}\n\nYour task: {}\n{}",
            task.about, task.brief
        );
        for outcome in &near {
            brief += &format!("\n\nFrom a task before yours:\n{}", clip(&outcome.result));
        }
        // What it needs directly comes first, then anything found so far.
        let all: Vec<&Outcome> = near.iter().copied().chain(done.values().rev()).collect();
        let fault = all.iter().find_map(|outcome| outcome.fault.clone());
        let result = match task.role {
            Role::Ranker => self.rank(id, request, &near, &all).await,
            Role::Reproducer => self.test(id, brief).await,
            Role::Fixer => match fault {
                Some(fault) => self.fix(id, brief, &fault).await,
                None => self.refuse(id, "there is no proven fault to fix"),
            },
            Role::Skeptic => match fault {
                Some(fault) => {
                    let patch = all.iter().find_map(|outcome| outcome.patch.clone());
                    self.review(id, request, &fault, patch).await
                }
                None => self.refuse(id, "there is no proof to review"),
            },
            _ => self.look(id, brief).await,
        };
        result.unwrap_or_else(|error| Outcome {
            result: json!({"failed": format!("{error:#}")}),
            ..Outcome::default()
        })
    }

    #[allow(clippy::unnecessary_wraps)]
    fn refuse(&self, id: Id, why: &str) -> Result<Outcome> {
        self.change(id, Event::Skip, why);
        Ok(Outcome {
            result: json!({"not_done": why}),
            ..Outcome::default()
        })
    }

    async fn look(&self, id: Id, brief: String) -> Result<Outcome> {
        let answer = self.agent(id, Brief::new(brief)).await?.json;
        let suspects: Vec<Suspect> =
            serde_json::from_value(answer["suspects"].clone()).unwrap_or_default();
        self.log.add(
            "suspects",
            json!({"id": id, "software": answer["software"], "suspects": suspects}),
        );
        Ok(Outcome {
            result: answer,
            suspects,
            ..Outcome::default()
        })
    }

    async fn rank(
        &self,
        id: Id,
        request: &str,
        near: &[&Outcome],
        all: &[&Outcome],
    ) -> Result<Outcome> {
        let gather = |from: &[&Outcome]| -> Vec<Suspect> {
            from.iter()
                .flat_map(|outcome| outcome.suspects.clone())
                .collect()
        };
        let mut list = gather(near);
        if list.is_empty() {
            list = gather(all);
        }
        if list.is_empty() {
            return self.refuse(id, "there are no suspects to put in order");
        }
        self.begin(id)?;
        self.change(id, Event::Start, "");
        let causes: Vec<String> = list
            .iter()
            .map(|s| format!("{}. {}", s.title, s.why))
            .collect();
        let ranked = match self.team.prism.rank(request, &causes).await {
            Ok(ranked) => ranked,
            Err(error) => {
                self.change(id, Event::Fail, &format!("{error:#}"));
                return Err(error);
            }
        };
        *self.spent.lock().unwrap() += ranked.rupees;
        self.log.add(
            "cost",
            json!({"id": id, "rupees": ranked.rupees, "guessed": ranked.guessed, "model": "sarvam-prism",
                "tokens": ranked.tokens, "measured": ranked.measured}),
        );
        let mut scored: Vec<_> = ranked.scores.into_iter().zip(list).collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let shown: Vec<_> = scored
            .iter()
            .map(|(score, suspect)| json!({"title": suspect.title, "score": score}))
            .collect();
        self.log.add("ranking", json!({"id": id, "ranking": shown}));
        self.change(id, Event::Finish, "");
        let result = scored
            .iter()
            .map(|(score, suspect)| json!({"score": score, "suspect": suspect}));
        Ok(Outcome {
            result: json!({"likeliest_first": result.collect::<Vec<_>>()}),
            suspects: scored.iter().map(|(_, suspect)| suspect.clone()).collect(),
            ..Outcome::default()
        })
    }

    async fn test(&self, id: Id, text: String) -> Result<Outcome> {
        let brief = Brief {
            text,
            case: Some(BTreeMap::new()),
            resume: None,
        };
        let answer = self.prove(id, brief).await;
        let finding = match &answer {
            Ok(answer) => judge::fault(&judge::proofs(&answer.tools, &self.id)),
            Err(_) => Finding::Unproven {
                why: "The agent could not finish.",
            },
        };
        match (finding, answer) {
            (Finding::Proven { broken, control }, Ok(answer)) => {
                self.log.add(
                    "finding",
                    json!({"id": id, "proven": true, "answer": answer.json, "broken": broken, "control": control}),
                );
                let fault = Fault {
                    answer: answer.json,
                    broken: *broken,
                    control: *control,
                };
                Ok(Outcome {
                    result: json!({"judge": "proven", "finding": fault.answer, "with_the_fault": summary(&fault.broken),
                        "with_one_change": summary(&fault.control)}),
                    fault: Some(fault),
                    ..Outcome::default()
                })
            }
            (finding, answer) => {
                let why = match finding {
                    Finding::Unproven { why } => why,
                    Finding::Proven { .. } => "The agent could not finish.",
                };
                self.log
                    .add("finding", json!({"id": id, "proven": false, "why": why}));
                let said = answer.map_or(Value::Null, |answer| answer.json);
                Ok(Outcome {
                    result: json!({"judge": "not proven", "why": why, "agent_said": said}),
                    ..Outcome::default()
                })
            }
        }
    }

    async fn fix(&self, id: Id, text: String, fault: &Fault) -> Result<Outcome> {
        let brief = Brief {
            text: format!(
                "{text}\n\nProven fault:\n{:#}\n\nIt fails like this: {}\nIt works with one change: {}",
                fault.answer,
                summary(&fault.broken),
                summary(&fault.control)
            ),
            case: Some(fault.broken.files.clone()),
            resume: None,
        };
        let check = |tools: &[crate::managed::Tool]| {
            judge::fix(&judge::proofs(tools, &self.id), &fault.broken)
        };
        let fixed: Result<Answer> = self
            .insist(id, brief, FIX_TRIES - 1, |tools| {
                let why = check(tools).err()?;
                Some((
                    why,
                    format!("The judge refused this: {why} {HOW_TO_PROVE_A_FIX}"),
                ))
            })
            .await;
        let checked = match &fixed {
            Ok(fixed) => check(&fixed.tools),
            Err(_) => Err("The agent could not finish."),
        };
        let said = fixed.map_or(Value::Null, |fixed| fixed.json);
        let (patch, why) = match checked {
            Ok(patch) => (Some(patch), None),
            Err(why) => (None, Some(why)),
        };
        self.log.add(
            "fix",
            json!({"id": id, "proven": patch.is_some(), "patch": patch, "why": why}),
        );
        let result = match why {
            None => {
                json!({"judge": "the same test passes with the fix", "summary": said["summary"],
                "unchecked": said["unchecked"]})
            }
            Some(why) => json!({"judge": "refused", "why": why}),
        };
        Ok(Outcome {
            result,
            patch,
            ..Outcome::default()
        })
    }

    async fn review(
        &self,
        id: Id,
        request: &str,
        fault: &Fault,
        patch: Option<String>,
    ) -> Result<Outcome> {
        let evidence = json!({
            "person": request, "finding": fault.answer, "test_files": fault.broken.files,
            "with_the_fault": summary(&fault.broken), "with_one_change": summary(&fault.control),
            "same_test_with_the_fix": patch.as_ref().map(|_| "passed"), "fix": patch,
        });
        let brief = Brief::new(format!("Evidence:\n{evidence:#}"));
        let review = self.agent(id, brief).await?.json;
        self.log.add("review", json!({"id": id, "review": review}));
        Ok(Outcome {
            result: json!({"review": review}),
            ..Outcome::default()
        })
    }

    /// Everything the report may say, with what was proven kept apart from what was only read.
    fn facts(&self, request: &str, board: &Board, sarvam: &Value) -> Value {
        let graph = self.graph.lock().unwrap();
        let tasks = graph.tasks();
        let of = |role: Role| {
            board
                .done
                .iter()
                .filter(|(id, _)| tasks[**id].role == role)
                .map(|(id, outcome)| {
                    let mut result = outcome.result.clone();
                    if let (Some(patch), Some(result)) = (&outcome.patch, result.as_object_mut()) {
                        result.insert("patch".into(), patch.as_str().into());
                    }
                    json!({"task": tasks[*id].about, "result": result})
                })
                .collect::<Vec<_>>()
        };
        json!({
            "sarvams_status_page": crate::status::words(sarvam), "person": request, "person_said_later": board.said, "read_but_not_tested": of(Role::Scout), "tests": of(Role::Reproducer),
            "fixes": of(Role::Fixer), "reviews": of(Role::Skeptic),
        })
    }
}

pub(super) fn clip(result: &Value) -> String {
    let result = format!("{result:#}");
    match result.char_indices().nth(MAX_RESULT) {
        Some((end, _)) => format!("{}…", &result[..end]),
        None => result,
    }
}

pub(super) fn summary(proof: &Proof) -> Value {
    json!({"exit": proof.exit, "sarvam_said": proof.refusals, "last_line": proof.last, "seconds": proof.ms / 1000})
}
