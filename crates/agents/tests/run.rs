//! Whole runs against a pretend Managed Agents service. No key, no cost.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{any, post, put};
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

fn scout() -> Option<Vec<Value>> {
    says(
        &[],
        json!({"software": "x 1", "suspects": [{"title": "Old model", "why": "w", "where": "a.ts:1", "test": "t"}]}),
    )
}

fn found() -> Value {
    json!({"proven": true, "cause": "c", "where": "a.ts:1", "owner": "library"})
}

const PROOFS: &[(&str, i32)] = &[("broken", 1), ("control", 0)];

#[tokio::test]
async fn finds_proves_fixes_and_answers_in_their_language() {
    let turns = vec![
        says(&[], json!({"task": "It says nothing", "language": "hi-IN"})),
        scout(),
        says(PROOFS, found()),
        says(&[("fixed", 1)], json!({"fixed": true})),
        says(&[("fixed", 0)], json!({"fixed": true, "summary": "s"})),
        says(
            &[],
            json!({"agrees": true, "fix_is_wrong": false, "doubt": ""}),
        ),
        says(&[], json!({"headline": "h", "answer": "a", "do_now": ""})),
        says(&[], json!({"answer": "जवाब"})),
    ];
    let (events, _) = run(turns, Mode::Indic, false).await;
    let end = of(&events, "end")[0];
    assert_eq!(end["how"], "done", "{events:#?}");
    assert_eq!(of(&events, "finding")[0]["proven"], true);
    let fixes: Vec<_> = of(&events, "fix")
        .iter()
        .map(|fix| fix["proven"] == true)
        .collect();
    assert_eq!(fixes, [false, true]);
    assert_eq!(of(&events, "report")[0]["report"]["local"], "जवाब");
    let roles: Vec<_> = of(&events, "task")
        .iter()
        .map(|e| e["task"]["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "translator",
            "scout",
            "reproducer",
            "judge",
            "fixer",
            "judge",
            "fixer",
            "judge",
            "skeptic",
            "reporter",
            "translator"
        ]
    );
}

#[tokio::test]
async fn a_silent_agent_is_stopped_and_another_model_takes_over() {
    let nothing = says(&[], json!({"software": "x 1", "suspects": []}));
    let report = says(&[], json!({"headline": "h", "answer": "a"}));
    let (events, script) = run(vec![None, None, nothing, report], Mode::English, false).await;
    let states: Vec<_> = of(&events, "state")
        .iter()
        .filter(|event| event["id"] == 0)
        .map(|event| event["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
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
        models[..2],
        [&json!("deepseekv4.1-flash-1017"), &json!("glm5.3")]
    );
    assert_eq!(of(&events, "end")[0]["how"], "done");
}

#[tokio::test]
async fn a_claim_without_proof_is_sent_back_and_then_not_believed() {
    let turns = vec![
        scout(),
        says(&[], found()),
        says(&[], json!({"proven": false})),
        says(&[("broken", 1)], found()),
        says(&[], json!({"headline": "h", "answer": "a"})),
    ];
    let (events, script) = run(turns, Mode::English, false).await;
    assert_eq!(of(&events, "sent_back").len(), 2);
    assert_eq!(of(&events, "finding")[0]["proven"], false);
    assert!(of(&events, "fix").is_empty());
    assert!(
        script
            .lock()
            .unwrap()
            .asked
            .last()
            .unwrap()
            .contains("not_proven")
    );
}

#[tokio::test]
async fn stopping_leaves_no_agent_working() {
    let (events, script) = run(vec![None], Mode::English, true).await;
    assert_eq!(of(&events, "end")[0]["how"], "stopped");
    assert_eq!(of(&events, "state").last().unwrap()["state"], "skipped");
    assert_eq!(script.lock().unwrap().stopped, 1);
}
