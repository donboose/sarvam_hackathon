//! Carrying on after the answer. Everything needed is read back from the recording, so this also works
//! long after the first round, when the server has been restarted.

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::lead::{Board, Fault, Outcome, clip, summary};
use super::{Mode, Run, Team};
use crate::graph::{Graph, Id, Role, Task};
use crate::judge::Proof;
use crate::log::Log;
use crate::state::State;

pub(super) struct Earlier {
    /// The first question, in English.
    pub(super) asked: String,
    /// What was said on both sides, oldest first.
    talk: String,
    tasks: Vec<Task>,
    pub(super) board: Board,
    /// What comes with the person's words this time, like the feedback on a pull request.
    pub(super) material: String,
}

impl Earlier {
    /// What the orchestrator is told when the person comes back.
    pub(super) fn brief(&self, now: &str) -> String {
        let mut out = format!("{}\n\nFinished tasks:\n", self.talk);
        for (id, outcome) in &self.board.done {
            let task = &self.tasks[*id];
            let result = clip(&outcome.result);
            out += &format!(
                "- {} ({:?}, {}): {result}\n",
                key(*id),
                task.role,
                task.about
            );
        }
        out + &format!(
            "\nThe person, who you work for, has read the answer and now says:\n{now}\n\nIf the results above already settle \
             this, plan nothing and say you are finished; the answer is written from them. Otherwise plan only the new work. A \
             new task gets what it builds on by naming a finished task in its needs, like {}.",
            self.board.keys.keys().next().map_or("t1", String::as_str)
        )
    }
}

fn key(id: Id) -> String {
    format!("t{id}")
}

impl Run {
    /// Takes up a finished run again, with a new allowance of money.
    pub fn reopen(id: String, team: Arc<Team>, log: Log) -> Result<(Self, Mode)> {
        let mut events = Vec::new();
        for line in log.from(0) {
            events.push(serde_json::from_str::<Value>(&line)?);
        }
        if events.last().is_some_and(|last| last["type"] != "end") {
            let ms = events.last().and_then(|last| last["ms"].as_u64());
            let end = json!({"how": "cut", "seconds": ms.unwrap_or_default() / 1000});
            log.add("end", end);
        }
        let (earlier, mode, spent) = read(&events)?;
        let mut run = Self::new(id, team, log);
        run.limit = spent + run.team.max_rupees;
        run.spent = Mutex::new(spent);
        run.graph = Mutex::new(Graph::from(earlier.tasks.clone()));
        run.earlier = Mutex::new(Some(earlier));
        Ok((run, mode))
    }

    /// Answers what the person says after a finished run, doing new work only where it is needed.
    /// The material is for the agents and is kept apart from what the person said.
    pub async fn go_on(&self, text: &str, material: &str, mode: Mode) {
        self.log.add(
            "follow",
            json!({"text": text, "material": material, "limit": self.limit}),
        );
        if let Some(earlier) = self.earlier.lock().unwrap().as_mut() {
            material.clone_into(&mut earlier.material);
        }
        self.play(text, mode).await;
    }
}

fn read(events: &[Value]) -> Result<(Earlier, Mode, f64)> {
    let first = events.first().context("the recording is empty")?;
    let mode = serde_json::from_value(first["mode"].clone())?;
    let mut asked = first["question"].as_str().unwrap_or_default().to_owned();
    let mut talk = Vec::new();
    let mut tasks: Vec<Task> = Vec::new();
    let mut board = Board::default();
    let mut spent = 0.0;
    let mut translated = false;
    for event in events {
        let id = event["id"].as_u64().unwrap_or_default() as Id;
        match event["type"].as_str().unwrap_or_default() {
            "run" => talk.push(format!("The person said:\n{asked}")),
            "english" => {
                let text = event["text"].as_str().unwrap_or_default();
                if !translated && talk.len() == 1 {
                    text.clone_into(&mut asked);
                }
                translated = true;
                if let Some(last) = talk.last_mut() {
                    *last = format!("The person said:\n{text}");
                }
            }
            "follow" => {
                translated = true;
                let text = event["text"].as_str().unwrap_or_default();
                talk.push(format!("The person said:\n{text}"));
            }
            "steer" if event["do"] == "say" => {
                let text = event["text"].as_str().unwrap_or_default();
                talk.push(format!("The person said:\n{text}"));
            }
            "report" => {
                let report = &event["report"];
                let told = json!({"headline": report["headline"], "tldr": report["tldr"], "points": report["points"],
                    "answer": report["answer"], "do_now": report["do_now"]});
                talk.push(format!("They were told:\n{told}"));
                remember_looks(&event["facts"], &tasks, &mut board);
            }
            "task" => {
                let task: Task = serde_json::from_value(event["task"].clone())
                    .context("this recording is from an older Dobara")?;
                if task.id != tasks.len() {
                    bail!("this recording is damaged");
                }
                tasks.push(task);
            }
            "redraw" => {
                let task: Task = serde_json::from_value(event["task"].clone())?;
                let id = task.id;
                *tasks.get_mut(id).context("this recording is damaged")? = task;
            }
            "state" => {
                let state = serde_json::from_value(event["state"].clone())?;
                tasks
                    .get_mut(id)
                    .context("this recording is damaged")?
                    .state = state;
            }
            "cost" => spent += event["rupees"].as_f64().unwrap_or_default(),
            "end" => spent = event["rupees"].as_f64().unwrap_or(spent),
            kind => {
                if let Some(outcome) = outcome(kind, event, board.done.get(&id))? {
                    board.done.insert(id, outcome);
                }
            }
        }
    }
    // Whatever was cut off is not going to finish.
    for task in &mut tasks {
        if !task.state.is_over() {
            task.state = State::Skipped;
        }
    }
    if board.done.keys().any(|id| *id >= tasks.len()) {
        bail!("this recording is damaged");
    }
    board.keys = board.done.keys().map(|id| (key(*id), *id)).collect();
    let earlier = Earlier {
        asked,
        talk: talk.join("\n\n"),
        tasks,
        board,
        material: String::new(),
    };
    Ok((earlier, mode, spent))
}

/// What one line of the recording says a task left behind.
fn outcome(kind: &str, event: &Value, before: Option<&Outcome>) -> Result<Option<Outcome>> {
    let mut outcome = before.cloned().unwrap_or_default();
    match kind {
        "suspects" => {
            outcome.suspects = serde_json::from_value(event["suspects"].clone())?;
            outcome.result = json!({"software": event["software"], "suspects": event["suspects"]});
        }
        "ranking" => outcome.result = json!({"likeliest_first": event["ranking"]}),
        "finding" if event["proven"] == true => {
            let fault = Fault {
                answer: event["answer"].clone(),
                broken: proof(&event["broken"])?,
                control: proof(&event["control"])?,
            };
            outcome.result = json!({"judge": "proven", "finding": fault.answer, "with_the_fault": summary(&fault.broken),
                "with_one_change": summary(&fault.control)});
            outcome.fault = Some(fault);
        }
        "finding" => outcome.result = json!({"judge": "not proven", "why": event["why"]}),
        "fix" => {
            outcome.patch = event["patch"].as_str().map(str::to_owned);
            outcome.result = match &outcome.patch {
                Some(patch) => {
                    json!({"judge": "the same test passes with the fix", "patch": patch})
                }
                None => json!({"judge": "refused", "why": event["why"]}),
            };
        }
        "review" => outcome.result = json!({"review": event["review"]}),
        _ => return Ok(None),
    }
    Ok(Some(outcome))
}

/// Proofs are saved with their files unpacked, unlike the ones that come from the sandbox.
fn proof(saved: &Value) -> Result<Proof> {
    let mut bare = saved.clone();
    let files = bare.as_object_mut().and_then(|proof| proof.remove("files"));
    let mut proof: Proof = serde_json::from_value(bare)?;
    if let Some(files) = files {
        proof.files = serde_json::from_value(files)?;
    }
    Ok(proof)
}

/// The report has everything the scouts said, not only their suspects.
fn remember_looks(facts: &Value, tasks: &[Task], board: &mut Board) {
    for look in facts["read_but_not_tested"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let named = |task: &&Task| task.role == Role::Scout && look["task"] == *task.about;
        if let Some(task) = tasks.iter().find(named) {
            board.done.entry(task.id).or_default().result = look["result"].clone();
        }
    }
}
