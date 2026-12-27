use std::{path::Path, time::Duration};

use dobara_collect::{
    ask::{self, Category, Questions},
    collect::{self, Kind},
    config::Integration,
    github::GitHub,
    models::Models,
    rank, store,
};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, query_param},
};

const MAIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MERGE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PARENT: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn integration(id: &str) -> Integration {
    Integration {
        id: id.into(),
        repo: format!("org/{id}"),
        commit: MAIN.into(),
        search: "sarvam".into(),
        source: vec!["src/".into()],
    }
}

async fn get(server: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn source(server: &MockServer, repo: &str, commit: &str, text: &str) {
    Mock::given(path(format!("/repos/org/{repo}/contents/src/stt.py")))
        .and(query_param("ref", commit))
        .respond_with(ResponseTemplate::new(200).set_body_string(text))
        .mount(server)
        .await;
}

fn item(number: u64, title: &str, extra: Value) -> Value {
    let mut item = json!({
        "number": number, "html_url": format!("https://github.com/org/one/pull/{number}"),
        "title": title, "body": "Sarvam closes the socket. Co-authored-by: x", "user": {"login": "dev"},
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z"
    });
    item.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    item
}

async fn github_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/search/issues"))
        .respond_with(|request: &Request| {
            let query = request
                .url
                .query_pairs()
                .find(|(key, _)| key == "q")
                .unwrap()
                .1
                .into_owned();
            let items = match query.as_str() {
                "repo:org/one sarvam is:pr is:merged" => vec![item(
                    7,
                    "fix(sarvam): reconnect",
                    json!({"pull_request": {"merged_at": "2026-01-02T00:00:00Z"}}),
                )],
                "repo:org/one sarvam is:pr is:open" => {
                    vec![item(
                        8,
                        "docs",
                        json!({"pull_request": {"merged_at": null}}),
                    )]
                }
                "repo:org/two sarvam is:issue is:open" => {
                    vec![item(9, "Sarvam is slow", json!({}))]
                }
                _ => Vec::new(),
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"incomplete_results": false, "items": items}))
        })
        .mount(&server)
        .await;
    let patch = json!([
        {"filename": "src/stt.py", "patch": "@@\n-stop()\n+reconnect()"},
        {"filename": "tests/test_sarvam.py", "patch": "@@\n+secret test"},
        {"filename": "README.md", "patch": "@@\n+hello"}
    ]);
    get(&server, "/repos/org/one/pulls/7/files", patch).await;
    get(
        &server,
        "/repos/org/one/pulls/7",
        json!({"merge_commit_sha": MERGE}),
    )
    .await;
    get(
        &server,
        "/repos/org/one/pulls/8/files",
        json!([{"filename": "README.md"}]),
    )
    .await;
    get(
        &server,
        &format!("/repos/org/one/commits/{MERGE}"),
        json!({"parents": [{"sha": PARENT}]}),
    )
    .await;
    let tree = json!({"truncated": false, "tree": [
        {"path": "src/stt.py", "type": "blob"}, {"path": "src", "type": "tree"}, {"path": "README.md", "type": "blob"}
    ]});
    for repo in ["one", "two"] {
        get(
            &server,
            &format!("/repos/org/{repo}/git/trees/{MAIN}"),
            tree.clone(),
        )
        .await;
    }
    source(&server, "one", MAIN, "fixed\n").await;
    source(&server, "one", PARENT, "buggy\n").await;
    source(&server, "two", MAIN, "buggy too\n").await;
    server
}

/// Says yes to every question about a text that contains "buggy" or a diff.
async fn sarvam_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/v2/systemone"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            let state = body["state"].as_str().unwrap();
            // Used to label the question.
            let label =
                |text: &str| text.contains("not reopened") || text.contains("older streaming");
            let bug = state.contains("buggy") || state.contains("reconnect()");
            let answers: serde_json::Map<_, _> = body["questions"]
                .as_object()
                .unwrap()
                .keys()
                .map(|id| {
                    let text = body["questions"][id]["instructions"].as_str().unwrap();
                    let yes = bug || label(text) || text.contains("This file contains");
                    (
                        id.clone(),
                        json!({"type": "noul", "noul": if yes { 0.9 } else { 0.1 }}),
                    )
                })
                .collect();
            ResponseTemplate::new(200).set_body_json(
                json!({"answers": answers, "usage": {"input_tokens": 1000, "output_tokens": 0}}),
            )
        })
        .mount(&server)
        .await;
    server
}

fn chat_reply(content: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": content}}],
        "usage": {"prompt_tokens": 1000, "completion_tokens": 100}
    }))
}

fn draft(question: &str) -> String {
    json!({
        "usable": true, "reject_reason": "", "id": "no-reconnect", "question": question,
        "yes": "The code stops after the socket closes.", "no": "The code opens a new socket.",
        "applies": "Does the code open a speech-to-text WebSocket?",
        "category": "reconnect", "apis": ["stt-streaming"],
        "draft_test": "The server drops the socket. A new one must open."
    })
    .to_string()
}

fn github(server: &MockServer, out: &Path) -> GitHub {
    GitHub::new(
        "token",
        &server.uri(),
        out.join("cache/github"),
        Duration::ZERO,
    )
    .unwrap()
}

fn models(server: &MockServer, out: &Path, max_rupees: f64) -> Models {
    Models::new("test-key", &server.uri(), out, max_rupees, Duration::ZERO).unwrap()
}

async fn calls(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

const OPTIONS: ask::Options = ask::Options {
    only: Vec::new(),
    limit: None,
    dry_run: false,
};

#[tokio::test]
async fn collects_asks_and_ranks_then_reruns_for_free() {
    let folder = tempfile::tempdir().unwrap();
    let out = folder.path();
    let (upstream, sarvam) = (github_server().await, sarvam_server().await);
    // The first reply breaks a rule, so the model is asked again.
    Mock::given(path("/v2/chat/completions"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            assert_eq!(body["model"], "glm5.3");
            assert_eq!(body["reasoning_effort"], "low");
            let retry = body["messages"].as_array().unwrap().len() > 2;
            chat_reply(&draft(if retry {
                "Does the code stop transcribing for good when Sarvam closes the socket mid-call?"
            } else {
                "Does the code properly reconnect when Sarvam closes the socket mid-call?"
            }))
        })
        .expect(2)
        .mount(&sarvam)
        .await;

    let integrations = [integration("one"), integration("two")];
    let github = github(&upstream, out);
    let fixes = collect::run(&github, &integrations, &out.join("fixes.json"))
        .await
        .unwrap();
    assert_eq!(
        fixes.fixes.len(),
        2,
        "the docs-only pull request is dropped"
    );
    let fix = &fixes.fixes[0];
    assert_eq!((fix.number, fix.kind), (7, Kind::Pr));
    assert_eq!(fix.files, ["src/stt.py", "tests/test_sarvam.py"]);
    assert_eq!(fix.diff, "--- src/stt.py\n@@\n-stop()\n+reconnect()");
    assert_eq!(fix.merge_commit.as_deref(), Some(MERGE));

    let before = calls(&upstream).await;
    collect::run(&github, &integrations, &out.join("fixes.json"))
        .await
        .unwrap();
    assert_eq!(
        calls(&upstream).await - before,
        6,
        "only the searches run again"
    );

    let path = out.join("questions.json");
    for _ in 0..2 {
        ask::run(&models(&sarvam, out, 5.0), &fixes, &OPTIONS, &path)
            .await
            .unwrap();
    }
    let questions: Questions = store::read(&path).unwrap().unwrap();
    assert_eq!(questions.questions.len(), 1);
    assert_eq!(questions.questions[0].category, Category::Reconnect);
    assert_eq!(questions.questions[0].sources[0].number, 7);

    let spent = calls(&sarvam).await;
    let path = out.join("suspects.json");
    let mut first = 0;
    for _ in 0..2 {
        let models = models(&sarvam, out, 5.0);
        let result = rank::run(&github, &models, &integrations, &questions, false, &path)
            .await
            .unwrap();
        assert_eq!(result.suspects.len(), 1);
        assert_eq!(result.suspects[0].integration, "two");
        assert_eq!(
            result.suspects[0].hit.url,
            format!("https://github.com/org/two/blob/{MAIN}/src/stt.py")
        );
        let control = &result.controls[0];
        assert_eq!(control.before.as_ref().unwrap().probability, 0.9);
        assert_eq!(control.after.as_ref().unwrap().probability, 0.1);
        let total = calls(&sarvam).await - spent;
        assert!(first == 0 || first == total, "the second run is free");
        first = total;
    }
    assert_eq!(
        first, 5,
        "two files matched, two asked about, one before the fix"
    );
}

#[tokio::test]
async fn refuses_to_pass_the_limit() {
    let folder = tempfile::tempdir().unwrap();
    let (upstream, sarvam) = (github_server().await, sarvam_server().await);
    let github = github(&upstream, folder.path());
    let path = folder.path().join("fixes.json");
    let fixes = collect::run(&github, &[integration("one")], &path)
        .await
        .unwrap();

    let limited = models(&sarvam, folder.path(), 0.0001);
    let error = ask::run(&limited, &fixes, &OPTIONS, &folder.path().join("q.json"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("--max-rupees"), "{error}");
    assert_eq!(calls(&sarvam).await, 0);

    let limited = models(&sarvam, folder.path(), 1.0);
    let request = json!({"messages": []});
    let error = limited.chat(&request).await.unwrap_err();
    assert!(
        error.to_string().contains("--max-rupees"),
        "a full-length reply could cost more: {error}"
    );
    assert_eq!(calls(&sarvam).await, 0);
}

#[tokio::test]
async fn retries_busy_replies_but_not_mistakes() {
    let folder = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    Mock::given(path("/v2/chat/completions"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(path("/v2/chat/completions"))
        .respond_with(chat_reply("hi"))
        .mount(&server)
        .await;
    let models = models(&server, folder.path(), 5.0);
    assert_eq!(models.chat(&json!({})).await.unwrap(), "hi");
    assert_eq!(calls(&server).await, 3);
    assert_eq!(models.chat(&json!({})).await.unwrap(), "hi");
    assert_eq!(calls(&server).await, 3, "cached");
    assert!(models.report().contains("1000 tokens in, 100 out"));

    server.reset().await;
    let refusal = json!({"error": {"code": "invalid_api_key_error", "message": "bad key"}});
    Mock::given(path("/v2/chat/completions"))
        .respond_with(ResponseTemplate::new(403).set_body_json(refusal))
        .expect(1)
        .mount(&server)
        .await;
    let error = models.chat(&json!({"new": 1})).await.unwrap_err();
    assert!(error.to_string().contains("bad key"));
}

#[tokio::test]
async fn halves_parts_that_are_over_the_token_limit() {
    let folder = tempfile::tempdir().unwrap();
    let upstream = github_server().await;
    let sarvam = MockServer::start().await;
    Mock::given(path("/v2/systemone"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            let state = body["state"].as_str().unwrap();
            if state.len() > 3000 {
                let message = "question 'q' encodes to 40026 tokens, over the 32768-token limit of this server";
                return ResponseTemplate::new(422).set_body_json(json!({"error": {"message": message}}));
            }
            let noul = if state.contains("bug_here") { 0.8 } else { 0.6 };
            let ids = body["questions"].as_object().unwrap().keys();
            let answers: Value = ids.map(|id| (id.clone(), json!({"noul": noul}))).collect::<serde_json::Map<_, _>>().into();
            ResponseTemplate::new(200).set_body_json(json!({"answers": answers, "usage": {"input_tokens": 10}}))
        })
        .mount(&sarvam)
        .await;
    let tree = json!({"truncated": false, "tree": [{"path": "src/stt.py", "type": "blob"}]});
    get(
        &upstream,
        &format!("/repos/org/three/git/trees/{MAIN}"),
        tree,
    )
    .await;
    let text = format!("{}bug_here = 1\n", "x = 1\n".repeat(800));
    source(&upstream, "three", MAIN, &text).await;
    let questions: Questions = serde_json::from_value(json!({
        "generated_at": "", "model": "", "rejected": [],
        "questions": [{
            "id": "a-b", "question": "?", "yes": "y", "no": "n", "applies": "?", "category": "errors", "api": "chat",
            "draft_test": "", "sources": []
        }]
    }))
    .unwrap();
    let models = models(&sarvam, folder.path(), 5.0);
    let path = folder.path().join("suspects.json");
    let github = github(&upstream, folder.path());
    let result = rank::run(
        &github,
        &models,
        &[integration("three")],
        &questions,
        false,
        &path,
    )
    .await
    .unwrap();
    let hit = &result.suspects[0].hit;
    assert_eq!(hit.probability, 0.8);
    assert_eq!(hit.lines.1, 801);
    assert!(hit.url.ends_with(&format!("#L{}-L801", hit.lines.0)));
}
