//! The page as strangers on the internet see it. Checked through real requests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dobara_agents::github::GitHub;
use dobara_agents::kit::Kit;
use dobara_agents::managed::{Managed, Patience, new_id};
use dobara_agents::prism::Prism;
use dobara_agents::public::Public;
use dobara_agents::run::Team;
use dobara_agents::server::{App, router};
use dobara_agents::status::Status;
use dobara_agents::voice::Voice;
use dobara_web::files::Files;
use reqwest::{Client, Method, StatusCode};

const DEAD: &str = "http://127.0.0.1:9";

async fn ask(
    at: &str,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> reqwest::Response {
    let mut request = Client::new()
        .request(method, format!("{at}{path}"))
        .header("host", "demo.example");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    if !body.is_empty() {
        request = request
            .header("content-type", "application/json")
            .body(body.to_owned());
    }
    request.send().await.unwrap()
}

#[tokio::test]
async fn strangers_can_look_but_not_spend() {
    let folder = std::env::temp_dir().join(format!("dobara-{}", new_id()));
    std::fs::create_dir_all(folder.join("out")).unwrap();
    std::fs::create_dir_all(folder.join("site/agents")).unwrap();
    std::fs::write(
        folder.join("site/agents/index.html"),
        "the page, the page, the page",
    )
    .unwrap();
    std::fs::write(folder.join("site/agents/index.html.br"), "small").unwrap();
    std::fs::write(folder.join("server"), "x").unwrap();
    let run = "{\"ms\":1,\"type\":\"run\",\"question\":\"private\"}\n{\"ms\":2,\"type\":\"end\",\"how\":\"done\",\"seconds\":1,\"rupees\":98}\n";
    std::fs::write(folder.join("out/abcdef12.jsonl"), run).unwrap();
    let patience = Patience {
        idle: Duration::ZERO,
        command: Duration::ZERO,
    };
    let app = Arc::new(App {
        team: Arc::new(Team {
            managed: Managed::new(DEAD, "key", folder.join("known.json"), patience).unwrap(),
            prism: Prism::new(DEAD, "key").unwrap(),
            status: Status::new(DEAD).unwrap(),
            kit: Kit::load(&folder.join("server")).unwrap(),
            max_rupees: 20.0,
        }),
        voice: Voice::new(DEAD, "key", None, None).unwrap(),
        github: GitHub::new("/no/such/gh"),
        out: folder.join("out"),
        recordings: folder.clone(),
        site: Files::load(&folder.join("site")).unwrap(),
        runs: Mutex::default(),
        public: Some(Public::new(
            "demo.example".into(),
            "team:another secret,judges:a long secret",
            100.0,
            &folder.join("out"),
        )),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(app)).await });
    let (get, post) = (Method::GET, Method::POST);

    let page = ask(
        &at,
        get.clone(),
        "/agents/",
        &[("accept-encoding", "br")],
        "",
    )
    .await;
    assert_eq!(
        (
            page.status(),
            page.headers()["content-encoding"].to_str().unwrap()
        ),
        (StatusCode::OK, "br")
    );
    assert!(
        page.headers().contains_key("content-security-policy")
            && page.headers().contains_key("strict-transport-security")
    );
    let can = ask(&at, get.clone(), "/agents/api/voice", &[], "")
        .await
        .text()
        .await
        .unwrap();
    assert_eq!(can, r#"{"open":false,"pulls":false}"#);

    let question = r#"{"question":"x","mode":"english"}"#;
    for (method, path, body) in [
        (&post, "/agents/api/runs", question),
        (&get, "/agents/api/runs", ""),
        (&get, "/agents/api/runs/abcdef12/events", ""),
        (&post, "/agents/api/runs/abcdef12/follow", r#"{"text":"x"}"#),
        (&post, "/agents/api/runs/abcdef12/stop", "{}"),
        (&post, "/agents/api/speak", r#"{"text":"x"}"#),
        (&post, "/agents/api/listen", "x"),
        (&get, "/agents/api/runs/abcdef12/pull", ""),
    ] {
        let answer = ask(&at, method.clone(), path, &[], body).await;
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    let wrong = ask(
        &at,
        post.clone(),
        "/agents/api/enter",
        &[],
        r#"{"code":"guess"}"#,
    )
    .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let right = ask(
        &at,
        post.clone(),
        "/agents/api/enter",
        &[],
        r#"{"code":"a long secret"}"#,
    )
    .await;
    let cookie = right.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(
        cookie.contains("HttpOnly")
            && cookie.contains("Secure")
            && !cookie.contains("a long secret")
    );
    let mine = [("cookie", cookie.split(';').next().unwrap())];
    // Everybody has their own code, so the log can tell them apart.
    let codes = Public::new("x".into(), "team:one,judges:two", 1.0, &folder);
    assert_eq!(codes.enter(" two ").unwrap().0, "judges");
    assert!(codes.enter("judges:two").is_none() && codes.enter("").is_none());
    let sent = codes.enter("one").unwrap().1.parse().unwrap();
    let headers = [(reqwest::header::COOKIE, sent)].into_iter().collect();
    assert_eq!(codes.who(&headers), Some("team"));

    let saved = ask(
        &at,
        get.clone(),
        "/agents/api/runs/abcdef12/events",
        &mine,
        "",
    )
    .await;
    assert_eq!(saved.headers()["content-encoding"], "gzip");
    // Even with the code, nobody can post from the owner's account or go past the budget.
    let pull = ask(
        &at,
        get.clone(),
        "/agents/api/runs/abcdef12/pull",
        &mine,
        "",
    )
    .await;
    assert_eq!(pull.status(), StatusCode::NOT_FOUND);
    for (path, body) in [
        ("/agents/api/runs", question),
        ("/agents/api/runs/abcdef12/follow", r#"{"text":"x"}"#),
        ("/agents/api/speak", r#"{"text":"x"}"#),
    ] {
        let answer = ask(&at, post.clone(), path, &mine, body).await;
        assert_eq!(answer.status(), StatusCode::PAYMENT_REQUIRED, "{path}");
    }
    let elsewhere = [mine[0], ("origin", "https://evil.example")];
    let answer = ask(&at, post.clone(), "/agents/api/runs", &elsewhere, question).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    let other = Client::new()
        .get(format!("{at}/agents/"))
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), StatusCode::FORBIDDEN);
    std::fs::remove_dir_all(folder).unwrap();
}
