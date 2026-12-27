//! The agents tab: a page, the runs, and what happens in them as it happens.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dobara_web::files::Files;
use futures_util::Stream;
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::log::Log;
use crate::managed::new_id;
use crate::run::{Mode, Run, Team};
use crate::voice::Voice;

const MAX_QUESTION: usize = 2000;
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self' data:; media-src 'self' blob:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

pub struct App {
    pub team: Arc<Team>,
    pub voice: Voice,
    pub out: PathBuf,
    /// Finished runs shown on the start page.
    pub recordings: PathBuf,
    /// The results site around the tab. Empty until it has been built.
    pub site: Files,
    pub runs: Mutex<BTreeMap<String, Arc<Run>>>,
}

pub fn router(app: Arc<App>) -> Router {
    let file = |kind: &'static str, body: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], body) })
    };
    let tab = Router::new()
        .route(
            "/",
            file(
                "text/html; charset=utf-8",
                include_str!("../web/index.html"),
            ),
        )
        .route(
            "/agents.css",
            file("text/css; charset=utf-8", include_str!("../web/agents.css")),
        )
        .route(
            "/agents.js",
            file(
                "text/javascript; charset=utf-8",
                include_str!("../web/agents.js"),
            ),
        )
        .route("/recordings/{name}", get(recording))
        .route("/api/runs", post(start))
        .route("/api/runs/{id}/events", get(events))
        .route("/api/runs/{id}/stop", post(stop))
        .route("/api/voice", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/listen", post(listen))
        .route("/api/speak", post(speak))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(axum::middleware::from_fn(own_files_only));
    Router::new()
        .route("/agents", get(|| async { Redirect::permanent("/agents/") }))
        .nest("/agents/", tab)
        .fallback(site)
        .layer(axum::middleware::from_fn(only_this_computer))
        .with_state(app)
}

fn problem(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"error": text}))).into_response()
}

/// Runs cost money, so another website open in the same browser must not be able to start one.
async fn only_this_computer(headers: HeaderMap, request: Request, next: Next) -> Response {
    let text = |name| {
        headers
            .get(name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
    };
    let host = text(header::HOST).unwrap_or_default();
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if !matches!(name, "localhost" | "127.0.0.1") {
        return problem(
            StatusCode::FORBIDDEN,
            "Open this page on the computer it runs on.",
        );
    }
    if text(header::ORIGIN).is_some_and(|origin| origin != format!("http://{host}")) {
        return problem(
            StatusCode::FORBIDDEN,
            "This request came from another website.",
        );
    }
    next.run(request).await
}

async fn site(State(app): State<Arc<App>>, request: Request) -> Response {
    if app.site.is_empty() {
        return Redirect::temporary("/agents/").into_response();
    }
    app.site
        .respond(request.method(), request.uri().path(), request.headers())
}

async fn own_files_only(request: Request, next: Next) -> Response {
    let mut answer = next.run(request).await;
    let headers = answer.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    answer
}

#[derive(Deserialize)]
struct Ask {
    question: String,
    mode: Mode,
}

async fn start(State(app): State<Arc<App>>, Json(ask): Json<Ask>) -> Response {
    let question = ask.question.trim().to_owned();
    if question.is_empty() || question.chars().count() > MAX_QUESTION {
        return problem(
            StatusCode::BAD_REQUEST,
            "Describe the problem in up to 2,000 characters.",
        );
    }
    let id = new_id()[..8].to_owned();
    let run = {
        let mut runs = app.runs.lock().unwrap();
        if runs.values().any(|run| !run.is_over()) {
            return problem(
                StatusCode::CONFLICT,
                "The agents are busy. Wait for them, or stop them.",
            );
        }
        let log = match Log::create(&app.out.join(format!("{id}.jsonl"))) {
            Ok(log) => log,
            Err(error) => {
                eprintln!("could not start a recording: {error:#}");
                return problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The run could not be saved.",
                );
            }
        };
        let run = Arc::new(Run::new(id.clone(), app.team.clone(), log));
        runs.insert(id.clone(), run.clone());
        run
    };
    tokio::spawn(async move { run.go(&question, ask.mode).await });
    Json(json!({"id": id})).into_response()
}

fn find(app: &App, id: &str) -> Option<Arc<Run>> {
    app.runs.lock().unwrap().get(id).cloned()
}

async fn stop(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(_): Json<Value>,
) -> Response {
    match find(&app, &id) {
        Some(run) => {
            run.stop();
            StatusCode::ACCEPTED.into_response()
        }
        None => problem(StatusCode::NOT_FOUND, "There is no such run."),
    }
}

async fn events(State(app): State<Arc<App>>, Path(id): Path<String>) -> Response {
    let Some(run) = find(&app, &id) else {
        return problem(StatusCode::NOT_FOUND, "There is no such run.");
    };
    Sse::new(follow(run))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Everything so far, then each new line, until the run ends.
fn follow(run: Arc<Run>) -> impl Stream<Item = Result<Event, Infallible>> {
    let count = run.log.watch();
    stream::unfold((run, count, 0), |(run, mut count, at)| async move {
        loop {
            if let Some(line) = run.log.get(at) {
                return Some((Ok(Event::default().data(&*line)), (run, count, at + 1)));
            }
            if run.is_over() {
                return None;
            }
            count.changed().await.ok()?;
        }
    })
}

async fn recording(State(app): State<Arc<App>>, Path(name): Path<String>) -> Response {
    let safe = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    let kind = match name.rsplit_once('.') {
        Some((_, "json")) => "application/json",
        Some((_, "jsonl")) => "application/x-ndjson",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if !safe {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(app.recordings.join(&name)).await {
        Ok(body) => ([(header::CONTENT_TYPE, kind)], body).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn listen(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Response {
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok());
    let kind = kind
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default();
    if !kind.starts_with("audio/") || body.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "There was no sound in the recording.",
        );
    }
    match app.voice.listen(kind, body.to_vec()).await {
        Ok((text, _)) if text.is_empty() => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "No words were heard. Try again.",
        ),
        Ok((text, language)) => Json(json!({"text": text, "language": language})).into_response(),
        Err(error) => {
            eprintln!("listening failed: {error:#}");
            problem(
                StatusCode::BAD_GATEWAY,
                "Sarvam could not write that down. Try again.",
            )
        }
    }
}

#[derive(Deserialize)]
struct Say {
    text: String,
    language: Option<String>,
}

async fn speak(State(app): State<Arc<App>>, Json(say): Json<Say>) -> Response {
    let text: String = say.text.chars().take(1500).collect();
    match app
        .voice
        .speak(&text, say.language.as_deref().unwrap_or("en-IN"))
        .await
    {
        Ok(sound) => ([(header::CONTENT_TYPE, "audio/wav")], sound).into_response(),
        Err(error) => {
            eprintln!("speaking failed: {error:#}");
            problem(StatusCode::BAD_GATEWAY, "Sarvam could not read it out")
        }
    }
}
