//! Whole runs against a pretend Managed Agents service. No key, no cost.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{any, get, post, put};
use axum::{Json, Router};
use base64::{Engine, prelude::BASE64_STANDARD};
use dobara_agents::kit::Kit;
use dobara_agents::log::Log;
use dobara_agents::managed::{Managed, Patience};
use dobara_agents::prism::Prism;
use dobara_agents::run::{Mode, Run, Team};
use flate2::{Compression, write::ZlibEncoder};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};

/// What the next agent says. `None` means it goes silent.
type Script = Arc<Mutex<Pretend>>;

#[derive(Default)]
struct Pretend {
    turns: VecDeque<Option<Vec<Value>>>,
    agents: Vec<Value>,
    asked: Vec<String>,
    stopped: usize,
}

fn proof(mode: &str, exit: i32) -> [Value; 2] {
    let line = json!({
        "run": "r1", "mode": mode, "exit": exit, "ms": 5, "script": "s", "reached": 3,
        "refusals": [], "last": "", "files": files(mode),
    });
    let input = json!({"command": format!("./prove {mode}")});
    [
        json!({"type": "tool-input-available", "toolCallId": mode, "toolName": "run", "input": input}),
        json!({"type": "tool-output-available", "toolCallId": mode, "output": {"stdout": format!("DOBARA_PROOF {line}\n")}}),
    ]
}

fn files(mode: &str) -> String {
    let mut files = json!({"repro.sh": "x"});
    if mode == "fixed" {
        files["fix.patch"] = "@@ -1 +1 @@\n-a\n+b\n".into();
    }
    let mut zip = ZlibEncoder::new(Vec::new(), Compression::best());
    zip.write_all(files.to_string().as_bytes()).unwrap();
    BASE64_STANDARD.encode(zip.finish().unwrap())
}

fn says(proofs: &[(&str, i32)], answer: Value) -> Option<Vec<Value>> {
    let mut events: Vec<Value> = proofs
        .iter()
        .flat_map(|(mode, exit)| proof(mode, *exit))
        .collect();
    events.push(json!({"type": "text-delta", "delta": answer.to_string()}));
    events.push(json!({"type": "finish", "messageMetadata": {"usage": {"inputTokens": 1000, "cachedInputTokens": 0, "outputTokens": 100}}}));
    Some(events)
}

async fn service(turns: Vec<Option<Vec<Value>>>) -> (String, Script) {
    let script = Arc::new(Mutex::new(Pretend {
        turns: turns.into(),
        ..Pretend::default()
    }));
    let app = Router::new()
        .route(
            "/v2/agents",
            post(|State(script): State<Script>, Json(body): Json<Value>| async move {
                let mut script = script.lock().unwrap();
                script.agents.push(body);
                Json(json!({"id": format!("a{}", script.agents.len())}))
            }),
        )
        .route("/v2/agents/{id}/{step}", any(|| async { Json(json!({})) }))
        .route("/v1/conversations", post(|| async { Json(json!({"id": "c"})) }))
        .route(
            "/v1/conversations/{id}/stop",
            post(|State(script): State<Script>, Path(_): Path<String>| async move {
                script.lock().unwrap().stopped += 1;
                Json(json!({"ok": true}))
            }),
        )
        .route(
            "/v1/agents/{agent}/conversations/{id}/summary",
            get(|| async { Json(json!({"usage": {"tokens": {"input": 5000, "cacheRead": 1000, "output": 10}}})) }),
        )
        .route(
            "/v1/artifacts/{step}",
            post(|headers: HeaderMap| async move {
                let here = headers["host"].to_str().unwrap();
                Json(json!({"uploadUrl": format!("http://{here}/put"), "artifactId": "f", "storagePath": "p"}))
            }),
        )
        .route("/put", put(|| async {}))
        .route(
            "/v1/responses",
            post(|State(script): State<Script>, Json(body): Json<Value>| async move {
                let mut script = script.lock().unwrap();
                script.asked.push(body["message"]["parts"][0]["text"].as_str().unwrap().into());
                let turn = script.turns.pop_front().expect("one turn too many");
                let silent = turn.is_none();
                let lines: Vec<_> = turn
                    .unwrap_or_else(|| vec![json!({"type": "reasoning-delta", "delta": "hm"})])
                    .into_iter()
                    .map(|event| Ok::<_, std::io::Error>(format!("data: {event}\n\n")))
                    .collect();
                let rest = stream::once(async move {
                    if silent {
                        std::future::pending::<()>().await;
                    }
                    Ok(String::new())
                });
                Body::from_stream(stream::iter(lines).chain(rest))
            }),
        )
        .with_state(script.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address, script)
}

async fn run(turns: Vec<Option<Vec<Value>>>, mode: Mode, stop_early: bool) -> (Vec<Value>, Script) {
    let (address, script) = service(turns).await;
    let folder = std::env::temp_dir().join(format!("dobara-{}", dobara_agents::managed::new_id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("server"), "x").unwrap();
    let patience = Patience {
        idle: Duration::from_millis(300),
        command: Duration::from_millis(300),
    };
    let team = Arc::new(Team {
        managed: Managed::new(&address, "key", folder.join("known.json"), patience).unwrap(),
        prism: Prism::new(&address, "key").unwrap(),
        kit: Kit::load(&folder.join("server")).unwrap(),
        max_rupees: 20.0,
    });
    let run = Run::new(
        "r1".into(),
        team,
        Log::create(&folder.join("run.jsonl")).unwrap(),
    );
    if stop_early {
        let (_, ()) = tokio::join!(run.go("It is silent", mode), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            run.stop();
        });
    } else {
        run.go("It is silent", mode).await;
    }
    assert!(run.is_over());
    let saved = std::fs::read_to_string(folder.join("run.jsonl")).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    let events = saved
        .lines()
        .map(|line| serde_json::from_str(line).unwrap());
    (events.collect(), script)
}

fn of<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["type"] == kind)
        .collect()
}

fn plan(tasks: Value, finished: bool) -> Option<Vec<Value>> {
    says(
        &[],
        json!({"say": "s", "tasks": tasks, "stop": [], "finished": finished}),
    )
}

fn wish(key: &str, kind: &str, needs: &[&str]) -> Value {
    json!({"key": key, "kind": kind, "title": format!("{key} it"), "brief": "b", "needs": needs})
}

fn look() -> Option<Vec<Value>> {
    says(
        &[],
        json!({"software": "x 1", "facts": ["f"], "suspects": [{"title": "Old model", "why": "w", "where": "a.ts:1", "test": "t"}]}),
    )
}

fn found() -> Value {
    json!({"proven": true, "cause": "c", "where": "a.ts:1", "owner": "library"})
}

fn report() -> Option<Vec<Value>> {
    says(&[], json!({"headline": "h", "answer": "a", "do_now": ""}))
}

fn states(events: &[Value], id: usize) -> Vec<&str> {
    of(events, "state")
        .into_iter()
        .filter(|event| event["id"] == id)
        .map(|event| event["state"].as_str().unwrap())
        .collect()
}

const PROOFS: &[(&str, i32)] = &[("broken", 1), ("control", 0)];

#[tokio::test]
async fn finds_proves_fixes_and_answers_in_their_language() {
    let test = wish("test", "test", &["look"]);
    let fix = wish("fix", "fix", &["test"]);
    let review = wish("review", "review", &["fix"]);
    let turns = vec![
        says(&[], json!({"task": "It says nothing", "language": "hi-IN"})),
        // The list names a task before the one it needs.
        plan(json!([test, wish("look", "look", &[]), fix, review]), false),
        look(),
        plan(json!([test, fix, review]), false),
        says(PROOFS, found()),
        plan(json!([fix, review]), false),
        says(&[("fixed", 1)], json!({"fixed": true})),
        says(&[("fixed", 0)], json!({"fixed": true, "summary": "s"})),
        plan(json!([review]), false),
        says(
            &[],
            json!({"agrees": true, "fix_is_wrong": false, "doubt": ""}),
        ),
        plan(json!([]), true),
        report(),
        says(&[], json!({"answer": "जवाब"})),
    ];
    let (events, script) = run(turns, Mode::Indic, false).await;
    assert_eq!(of(&events, "end")[0]["how"], "done", "{events:#?}");
    assert_eq!(of(&events, "finding")[0]["proven"], true);
    assert_eq!(of(&events, "sent_back").len(), 1);
    assert_eq!(of(&events, "fix")[0]["proven"], true);
    assert_eq!(of(&events, "report")[0]["report"]["local"], "जवाब");
    let roles: Vec<_> = of(&events, "task")
        .iter()
        .map(|e| e["task"]["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "translator",
            "orchestrator",
            "reproducer",
            "scout",
            "fixer",
            "skeptic",
            "reporter",
            "translator"
        ]
    );
    let lines: Vec<_> = of(&events, "redraw")
        .iter()
        .take(4)
        .map(|e| e["task"]["needs"].clone())
        .collect();
    assert_eq!(lines, [json!([3]), json!([]), json!([2]), json!([4])]);
    let lead = states(&events, 1);
    assert_eq!(lead[..4], ["ready", "thinking", "writing", "waiting"]);
    assert_eq!(lead.last(), Some(&"done"));
    let asked = &script.lock().unwrap().asked;
    assert!(
        asked[4].contains("From a task before yours"),
        "{}",
        asked[4]
    );
    assert!(asked.iter().any(|text| text.contains("Result of test")));
}

#[tokio::test]
async fn a_silent_agent_is_stopped_and_another_model_takes_over() {
    let nothing = says(&[], json!({"software": "x 1", "suspects": []}));
    let turns = vec![
        plan(json!([wish("look", "look", &[])]), false),
        None,
        None,
        nothing,
        plan(json!([]), true),
        report(),
    ];
    let (events, script) = run(turns, Mode::English, false).await;
    assert_eq!(
        states(&events, 1),
        [
            "ready", "thinking", "stalled", "ready", "thinking", "stalled", "ready", "thinking",
            "writing", "done"
        ]
    );
    let script = script.lock().unwrap();
    assert_eq!(script.stopped, 2);
    let models: Vec<_> = script
        .agents
        .iter()
        .map(|agent| &agent["settings"]["model"])
        .collect();
    assert_eq!(
        models[1..3],
        [&json!("deepseekv4.1-flash-1017"), &json!("glm5.3")]
    );
    assert_eq!(of(&events, "end")[0]["how"], "done");
    // Both stops are guessed at first. The pretend service has one session, so the first takes all it used,
    // less what the finished turns had already paid for.
    let guessed = of(&events, "cost");
    let guessed = guessed.iter().filter(|cost| cost["guessed"] == true);
    assert_eq!(guessed.count(), 2);
    let known = of(&events, "cost_known");
    assert_eq!(known[0]["tokens"]["input"], 1000);
    assert_eq!(known[1]["tokens"]["input"], 0);
    let spent = of(&events, "end")[0]["rupees"].as_f64().unwrap();
    assert!((0.0..1.0).contains(&spent), "{spent}");
}

#[tokio::test]
async fn a_claim_without_proof_is_sent_back_and_then_not_believed() {
    let fix = wish("fix", "fix", &["test"]);
    let turns = vec![
        plan(json!([wish("test", "test", &[]), fix]), false),
        says(&[], found()),
        says(&[], json!({"proven": false})),
        says(&[("broken", 1)], found()),
        // The orchestrator wants a fix all the same. The rules say no.
        plan(json!([fix]), false),
        plan(json!([]), true),
        report(),
    ];
    let (events, script) = run(turns, Mode::English, false).await;
    assert_eq!(of(&events, "sent_back").len(), 2);
    assert_eq!(of(&events, "finding")[0]["proven"], false);
    assert!(of(&events, "fix").is_empty());
    assert_eq!(states(&events, 2), ["skipped"]);
    let script = script.lock().unwrap();
    assert!(script.asked.last().unwrap().contains("not proven"));
}

#[tokio::test]
async fn the_graph_is_redrawn_and_tasks_run_side_by_side() {
    let first = json!([
        wish("one", "look", &[]),
        wish("two", "look", &[]),
        wish("late", "look", &["one", "two"]),
        wish("odd", "dance", &[]),
        wish("loop", "look", &["loop"]),
    ]);
    let turns = vec![
        plan(first, false),
        look(),
        look(),
        look(),
        plan(json!([]), true),
        report(),
    ];
    let (events, script) = run(turns, Mode::English, false).await;
    assert_eq!(of(&events, "end")[0]["how"], "done", "{events:#?}");
    assert_eq!(of(&events, "task").len(), 6);
    assert_eq!(states(&events, 3), ["skipped"]);
    let at = |id: usize, state: &str| {
        let found = |event: &Value| event["id"] == id && event["state"] == state;
        events.iter().position(found).unwrap()
    };
    assert!(at(2, "thinking") < at(1, "done"));
    assert!(!script.lock().unwrap().asked[4].is_empty());
}

#[tokio::test]
async fn stopping_leaves_no_agent_working() {
    let (events, script) = run(vec![None], Mode::English, true).await;
    assert_eq!(of(&events, "end")[0]["how"], "stopped");
    assert_eq!(of(&events, "state").last().unwrap()["state"], "skipped");
    assert_eq!(script.lock().unwrap().stopped, 1);
}
