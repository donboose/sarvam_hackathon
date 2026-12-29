//! The agents tab: a page, the runs, and what happens in them as it happens.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dobara_web::files::Files;
use flate2::{Compression, write::GzEncoder};
use futures_util::stream;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::github::{Fix, GitHub, Record, Words, note, records};
use crate::log::Log;
use crate::managed::new_id;
use crate::public::Public;
use crate::run::{Mode, Run, Steer, Team};
use crate::voice::Voice;

const MAX_QUESTION: usize = 2000;
/// Rupees for a recording of a minute, which is more than most, and for each character spoken.
const LISTENING: f64 = 0.5;
const SPEAKING: f64 = 0.003;
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self' data:; font-src 'self'; media-src 'self' blob:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

const SCRIPT: &str = "text/javascript; charset=utf-8";
const PAGE: &[(&str, &str, &[u8])] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!("../web/index.html"),
    ),
    (
        "/agents.css",
        "text/css; charset=utf-8",
        include_bytes!("../web/agents.css"),
    ),
    ("/agents.js", SCRIPT, include_bytes!("../web/agents.js")),
    ("/world.js", SCRIPT, include_bytes!("../web/world.js")),
    ("/draw.js", SCRIPT, include_bytes!("../web/draw.js")),
    ("/graph.js", SCRIPT, include_bytes!("../web/graph.js")),
    ("/thread.js", SCRIPT, include_bytes!("../web/thread.js")),
    ("/pull.js", SCRIPT, include_bytes!("../web/pull.js")),
    ("/tabs.js", SCRIPT, include_bytes!("../web/tabs.js")),
    (
        "/inter.woff2",
        "font/woff2",
        include_bytes!("../web/inter.woff2"),
    ),
];

pub struct App {
    pub team: Arc<Team>,
    pub voice: Voice,
    pub github: GitHub,
    pub out: PathBuf,
    /// Finished runs shown on the start page.
    pub recordings: PathBuf,
    /// The results site around the tab. Empty until it has been built.
    pub site: Files,
    pub runs: Mutex<BTreeMap<String, Arc<Run>>>,
    /// Set when this is on the internet.
    pub public: Option<Public>,
}

pub fn router(app: Arc<App>) -> Router {
    let mut tab = Router::new();
    for (path, kind, body) in PAGE {
        tab = tab.route(
            path,
            get(
                move |State(app): State<Arc<App>>, headers: HeaderMap| async move {
                    // On the internet, the site's compressed copies save traffic.
                    if app.public.is_some() {
                        let path = format!("/agents{path}");
                        return app.site.respond(&Method::GET, &path, &headers);
                    }
                    ([(header::CONTENT_TYPE, *kind)], *body).into_response()
                },
            ),
        );
    }
    let own = Router::new()
        .route("/api/runs", get(list).post(start))
        .route("/api/runs/{id}/events", get(events))
        .route("/api/runs/{id}/stop", post(stop))
        .route("/api/runs/{id}/steer", post(steer))
        .route("/api/runs/{id}/follow", post(go_on))
        .route("/api/runs/{id}/pull", get(pull_status))
        .route("/api/runs/{id}/pull/work", post(pull_work))
        .route("/api/runs/{id}/pull/reply", post(pull_reply))
        .route("/api/runs/{id}/pull/{fix}", get(draft_pull).post(open_pull))
        .route("/api/listen", post(listen))
        .route("/api/speak", post(speak))
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            only_with_the_code,
        ));
    let tab = tab
        .route("/recordings/{name}", get(recording))
        .route("/api/status", get(sarvam_status))
        .route("/api/voice", get(what_works))
        .route("/api/enter", post(enter))
        .merge(own)
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(axum::middleware::from_fn(own_files_only));
    Router::new()
        .route("/agents", get(|| async { Redirect::permanent("/agents/") }))
        .nest("/agents/", tab)
        .fallback(site)
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            only_from_here,
        ))
        .with_state(app)
}

fn problem(status: StatusCode, text: &str) -> Response {
    (status, Json(json!({"error": text}))).into_response()
}

/// Runs cost money, so another website open in the same browser must not be able to start one.
async fn only_from_here(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let text = |name| {
        headers
            .get(name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
    };
    let host = text(header::HOST).unwrap_or_default();
    let (known, origin) = match &app.public {
        Some(public) => (host == public.host, format!("https://{host}")),
        None => {
            let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
            (
                matches!(name, "localhost" | "127.0.0.1"),
                format!("http://{host}"),
            )
        }
    };
    if !known {
        return problem(StatusCode::FORBIDDEN, "Open this page at its own address.");
    }
    if text(header::ORIGIN).is_some_and(|sent| sent != origin) {
        return problem(
            StatusCode::FORBIDDEN,
            "This request came from another website.",
        );
    }
    let mut answer = next.run(request).await;
    if app.public.is_some() {
        let forever = HeaderValue::from_static("max-age=31536000");
        answer
            .headers_mut()
            .insert(header::STRICT_TRANSPORT_SECURITY, forever);
    }
    answer
}

/// On the internet, everything that costs money or shows other people's questions needs the code.
async fn only_with_the_code(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let Some(public) = &app.public else {
        return next.run(request).await;
    };
    let Some(who) = public.who(&headers) else {
        return problem(StatusCode::UNAUTHORIZED, "This needs the access code.");
    };
    // For the server's log. What was asked is in the recording.
    if request.method() == Method::POST {
        println!("code of {who}: {}", request.uri().path());
    }
    // The pull requests would come from the account of whoever runs this server.
    if request.uri().path().contains("/pull") {
        return problem(
            StatusCode::NOT_FOUND,
            "Pull requests only work on your own computer.",
        );
    }
    next.run(request).await
}

/// Tells the page what it can offer here.
async fn what_works(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let open = app
        .public
        .as_ref()
        .is_none_or(|public| public.who(&headers).is_some());
    Json(json!({"open": open, "pulls": app.public.is_none()})).into_response()
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

async fn enter(State(app): State<Arc<App>>, Json(code): Json<Code>) -> Response {
    let Some(public) = &app.public else {
        return StatusCode::NO_CONTENT.into_response();
    };
    // The code is long and random. This only keeps guessing from being cheap.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    match public.enter(&code.code) {
        Some((who, cookie)) => {
            println!("code of {who}: entered");
            (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
        }
        None => {
            println!("wrong code");
            problem(StatusCode::UNAUTHORIZED, "That is not the access code.")
        }
    }
}

/// What a new round may cost, or why there can be none.
fn allowance(app: &App) -> Result<Option<f64>, Response> {
    let Some(public) = &app.public else {
        return Ok(None);
    };
    let left = public.left(&app.out);
    left.map(Some).ok_or_else(|| {
        problem(
            StatusCode::PAYMENT_REQUIRED,
            "The budget of this demo is used up. Watch the recorded investigations, or run Dobara with your own key.",
        )
    })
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
    // Files of the site come with their own rules.
    let fresh = HeaderValue::from_static("no-cache");
    headers.entry(header::CACHE_CONTROL).or_insert(fresh);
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
    let left = match allowance(&app) {
        Ok(left) => left,
        Err(problem) => return problem,
    };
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
        // Finished runs are read from their files from now on.
        runs.clear();
        let mut run = Run::new(id.clone(), app.team.clone(), log);
        if let Some(left) = left {
            run.cap(left);
        }
        let run = Arc::new(run);
        runs.insert(id.clone(), run.clone());
        run
    };
    tokio::spawn(async move { run.go(&question, ask.mode).await });
    Json(json!({"id": id})).into_response()
}

#[derive(Deserialize)]
struct More {
    text: String,
}

async fn go_on(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(more): Json<More>,
) -> Response {
    let text = more.text.trim().to_owned();
    if text.is_empty() || text.chars().count() > MAX_QUESTION {
        return problem(StatusCode::BAD_REQUEST, "Write up to 2,000 characters.");
    }
    carry_on(&app, id, text, String::new())
}

/// Carries on with a finished investigation, also one from before the server last started.
fn carry_on(app: &App, id: String, text: String, material: String) -> Response {
    let path = app.out.join(format!("{id}.jsonl"));
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit()) || !path.exists() {
        return problem(StatusCode::NOT_FOUND, "There is no such investigation.");
    }
    let left = match allowance(app) {
        Ok(left) => left,
        Err(problem) => return problem,
    };
    let opened = {
        let mut runs = app.runs.lock().unwrap();
        if runs.values().any(|run| !run.is_over()) {
            return problem(
                StatusCode::CONFLICT,
                "The agents are busy. Wait for them, or stop them.",
            );
        }
        if !runs.contains_key(&id) && elsewhere(&path) {
            return problem(
                StatusCode::CONFLICT,
                "This investigation may still be running in a terminal. Try again in two minutes.",
            );
        }
        let opened =
            Log::open(&path).and_then(|log| Run::reopen(id.clone(), app.team.clone(), log));
        opened.map(|(mut run, mode)| {
            if let Some(left) = left {
                run.cap(left);
            }
            runs.clear();
            let run = Arc::new(run);
            runs.insert(id, run.clone());
            (run, mode)
        })
    };
    match opened {
        Ok((run, mode)) => {
            tokio::spawn(async move { run.go_on(&text, &material, mode).await });
            StatusCode::ACCEPTED.into_response()
        }
        Err(error) => {
            eprintln!("could not carry on: {error:#}");
            problem(
                StatusCode::CONFLICT,
                "This investigation is from an older version of Dobara. Start a new one instead.",
            )
        }
    }
}

/// Reads a fix from a recording. The second part is where its pull request is noted down.
fn find_fix(app: &App, id: &str, fix: u64) -> anyhow::Result<(Fix, PathBuf)> {
    let plain = !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit());
    anyhow::ensure!(plain, "There is no such investigation.");
    let text = std::fs::read_to_string(app.out.join(format!("{id}.jsonl")))
        .map_err(|_| anyhow::anyhow!("There is no such investigation."))?;
    let events: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let saved = app.out.join(format!("{id}.pulls.json"));
    Ok((Fix::find(&events, fix)?, saved))
}

/// Shows what a pull request would say and where it would go. Sends nothing.
async fn draft_pull(State(app): State<Arc<App>>, Path((id, fix)): Path<(String, u64)>) -> Response {
    let draft = async {
        let (found, saved) = find_fix(&app, &id, fix)?;
        app.github.prepare(&found, &saved).await
    };
    match draft.await {
        Ok(draft) => Json(draft).into_response(),
        Err(error) => problem(StatusCode::BAD_GATEWAY, &format!("{error:#}")),
    }
}

#[derive(Deserialize)]
struct Pull {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    /// For the reviewers of a pull request that is already open.
    reply: Option<String>,
}

/// The person pressed the button.
async fn open_pull(
    State(app): State<Arc<App>>,
    Path((id, fix)): Path<(String, u64)>,
    Json(pull): Json<Pull>,
) -> Response {
    let words = Words {
        title: pull.title.trim().to_owned(),
        body: pull.body.trim().to_owned(),
        draft: pull.draft,
        reply: pull.reply.as_deref().unwrap_or_default().trim().to_owned(),
    };
    // An open pull request keeps its title.
    let update = pull.reply.is_some();
    let bad =
        words.title.is_empty() || words.title.contains('\n') || words.title.chars().count() > 200;
    if bad && !update {
        return problem(
            StatusCode::BAD_REQUEST,
            "Write a title of up to 200 characters.",
        );
    }
    // Finish even if the page is closed meanwhile, so nothing is left half done.
    let work = tokio::spawn(async move {
        let (found, saved) = find_fix(&app, &id, fix)?;
        let branch = format!("dobara/{id}-{fix}");
        app.github.send(&found, &words, &branch, &saved).await
    });
    match work.await.unwrap_or_else(|error| Err(error.into())) {
        Ok(url) => Json(json!({"url": url})).into_response(),
        Err(error) => problem(StatusCode::BAD_GATEWAY, &format!("{error:#}")),
    }
}

fn pulls(app: &App, id: &str) -> (PathBuf, Vec<Record>) {
    let plain = !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit());
    let saved = app.out.join(format!("{id}.pulls.json"));
    let found = if plain {
        records(&saved)
    } else {
        BTreeMap::new()
    };
    (saved, found.into_values().collect())
}

/// How the pull requests of an investigation are doing.
async fn pull_status(State(app): State<Arc<App>>, Path(id): Path<String>) -> Response {
    let (_, records) = pulls(&app, &id);
    let all = records.iter().map(|record| app.github.status(record));
    match futures_util::future::try_join_all(all).await {
        Ok(all) => Json(all).into_response(),
        Err(error) => problem(StatusCode::BAD_GATEWAY, &format!("{error:#}")),
    }
}

#[derive(Deserialize)]
struct Work {
    number: u64,
    #[serde(default)]
    keys: Vec<String>,
    text: String,
}

/// Lets the agents work on the feedback that the person picked.
async fn pull_work(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(work): Json<Work>,
) -> Response {
    let text = work.text.trim().to_owned();
    if text.is_empty() || text.chars().count() > MAX_QUESTION || work.keys.len() > 50 {
        return problem(StatusCode::BAD_REQUEST, "Write up to 2,000 characters.");
    }
    let (saved, records) = pulls(&app, &id);
    let Some(mut record) = records.into_iter().find(|one| one.number == work.number) else {
        return problem(StatusCode::NOT_FOUND, "There is no such pull request.");
    };
    let material = match app.github.feedback(&record, &work.keys).await {
        Ok((material, _)) => material,
        Err(error) => return problem(StatusCode::BAD_GATEWAY, &format!("{error:#}")),
    };
    let answer = carry_on(&app, id, text, material);
    if answer.status() == StatusCode::ACCEPTED {
        record.taken.extend(work.keys);
        record.taken.sort();
        record.taken.dedup();
        note(&saved, &record);
    }
    answer
}

/// Posts the person's own words, without touching the code.
async fn pull_reply(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(work): Json<Work>,
) -> Response {
    let text = work.text.trim();
    let (_, records) = pulls(&app, &id);
    let Some(record) = records.iter().find(|one| one.number == work.number) else {
        return problem(StatusCode::NOT_FOUND, "There is no such pull request.");
    };
    if text.is_empty() || text.chars().count() > 10_000 {
        return problem(StatusCode::BAD_REQUEST, "Write something first.");
    }
    match app.github.reply(record, text).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(error) => problem(StatusCode::BAD_GATEWAY, &format!("{error:#}")),
    }
}

/// For the start page: is Sarvam itself having problems right now?
async fn sarvam_status(State(app): State<Arc<App>>) -> Response {
    Json(app.team.status.read().await).into_response()
}

/// Whether another Dobara wrote to a recording that has no end, a moment ago.
fn elsewhere(path: &std::path::Path) -> bool {
    let ended = std::fs::read_to_string(path).is_ok_and(|text| {
        text.lines()
            .last()
            .is_some_and(|line| line.contains(r#""type":"end""#))
    });
    let written = std::fs::metadata(path).and_then(|data| data.modified());
    let age = written.ok().and_then(|written| written.elapsed().ok());
    !ended && age.is_some_and(|age| age.as_secs() < 120)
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

async fn steer(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(change): Json<Steer>,
) -> Response {
    match find(&app, &id).map(|run| run.steer(change)) {
        Some(Ok(())) => StatusCode::ACCEPTED.into_response(),
        Some(Err(why)) => problem(StatusCode::CONFLICT, why),
        None => problem(StatusCode::NOT_FOUND, "This investigation is over."),
    }
}

async fn events(State(app): State<Arc<App>>, Path(id): Path<String>) -> Response {
    let Some(run) = find(&app, &id) else {
        return match saved(&app, &id).await {
            Some(lines) => whole(&lines),
            None => problem(StatusCode::NOT_FOUND, "There is no such run."),
        };
    };
    Sse::new(follow(run).chain(done()))
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// A finished run in one piece, compressed to about a fifth.
fn whole(lines: &[String]) -> Response {
    let mut out = GzEncoder::new(Vec::new(), Compression::default());
    for line in lines {
        let _ = write!(out, "data: {line}\n\n");
    }
    let _ = out.write_all(b"event: done\ndata: {}\n\n");
    let kind = (header::CONTENT_TYPE, "text/event-stream");
    let packed = (header::CONTENT_ENCODING, "gzip");
    ([kind, packed], out.finish().unwrap_or_default()).into_response()
}

/// A recording can hold several rounds, so its last line alone does not say that nothing more comes.
fn done() -> impl Stream<Item = Result<Event, Infallible>> {
    stream::once(async { Ok(Event::default().event("done").data("{}")) })
}

/// A run from before the server last started. If it was cut off, it ends here.
async fn saved(app: &App, id: &str) -> Option<Vec<String>> {
    if !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let text = tokio::fs::read_to_string(app.out.join(format!("{id}.jsonl")))
        .await
        .ok()?;
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let last: Value = serde_json::from_str(lines.last()?).unwrap_or_default();
    if last["type"] != "end" {
        let ms = last["ms"].as_u64().unwrap_or_default();
        let end = json!({"ms": ms, "type": "end", "how": "cut", "seconds": ms / 1000});
        lines.push(end.to_string());
    }
    Some(lines)
}

/// Every run on this computer, newest first.
async fn list(State(app): State<Arc<App>>) -> Response {
    let mut found = Vec::new();
    let Ok(mut folder) = tokio::fs::read_dir(&app.out).await else {
        return Json(found).into_response();
    };
    while let Ok(Some(entry)) = folder.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        let Some(lines) = saved(&app, id).await else {
            continue;
        };
        let first: Value = serde_json::from_str(&lines[0]).unwrap_or_default();
        let end: Value = serde_json::from_str(&lines[lines.len() - 1]).unwrap_or_default();
        let of = |kind: &str| {
            let mark = format!(r#""type":"{kind}""#);
            let line = lines.iter().find(|line| line.contains(&mark))?;
            serde_json::from_str::<Value>(line).ok()
        };
        let running = find(&app, id).is_some_and(|run| !run.is_over());
        let started = entry.metadata().await.ok().and_then(|m| m.modified().ok());
        found.push(json!({
            "id": id, "question": first["question"], "headline": of("report").map(|r| r["report"]["headline"].clone()),
            "proven": lines.iter().any(|line| line.contains(r#""type":"finding""#) && line.contains(r#""proven":true"#)),
            "how": if running { json!("running") } else { end["how"].clone() }, "seconds": end["seconds"],
            "changed": started.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|t| t.as_secs()),
        }));
    }
    found.sort_by_key(|run| std::cmp::Reverse(run["changed"].as_u64()));
    Json(found).into_response()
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

async fn recording(
    State(app): State<Arc<App>>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if app.public.is_some() {
        let path = format!("/agents/recordings/{name}");
        return app.site.respond(&Method::GET, &path, &headers);
    }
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
    if let Some(public) = &app.public {
        if let Err(problem) = allowance(&app) {
            return problem;
        }
        public.spend_on_voice(LISTENING);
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
    let language = say.language.unwrap_or_else(|| "en-IN".into());
    if let Some(sound) = app.voice.remembered(&text, &language) {
        return ([(header::CONTENT_TYPE, "audio/mpeg")], sound).into_response();
    }
    if let Some(public) = &app.public {
        if let Err(problem) = allowance(&app) {
            return problem;
        }
        #[allow(clippy::cast_precision_loss)]
        public.spend_on_voice(text.chars().count() as f64 * SPEAKING);
    }
    match app.voice.speak(&text, &language).await {
        Ok(sound) => ([(header::CONTENT_TYPE, "audio/mpeg")], sound).into_response(),
        Err(error) => {
            eprintln!("speaking failed: {error:#}");
            problem(StatusCode::BAD_GATEWAY, "Sarvam could not read it out")
        }
    }
}
