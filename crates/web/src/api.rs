//! The JSON API for the page and the worker.

use std::sync::Arc;

use axum::Json;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::value::RawValue;

use crate::access::{Allowed, Policy, Public, SignedIn, SignedInWrite, Visitor, Worker};
use crate::catalog::Test;
use crate::jobs::{self, Asked, JobRow, Report};
use crate::machines::Egress;
use crate::reject::Reject;
use crate::secrets;
use crate::server::App;

pub async fn files(app: Arc<App>, request: Allowed<Public>) -> Result<Response, Reject> {
    let parts = request.parts();
    let path = parts.uri.path();
    if path.starts_with("/api/") || path.starts_with("/auth/") {
        return Err(Reject::NotFound);
    }
    if parts.method != Method::GET && parts.method != Method::HEAD {
        return Err(Reject::Method);
    }
    let site = app.site();
    Ok(site.files.respond(&parts.method, path, &parts.headers))
}

pub async fn me(app: Arc<App>, request: Allowed<Visitor>) -> Result<Response, Reject> {
    let mut body = json!({
        "login": app.config.github.is_some(),
        "reruns": app.takes_reruns(),
        "mode": app.egress().as_str(),
        "user": null,
    });
    if let Some(member) = request.who() {
        let (now, user) = (app.now(), member.user.clone());
        let left = app
            .store
            .run(move |tx| jobs::left_today(tx, now, &user))
            .await?;
        body["user"] = json!({"name": member.user.name, "left": left});
        body["csrf"] = json!(secrets::csrf_token(&member.session));
    }
    Ok(Json(body).into_response())
}

#[derive(Serialize)]
struct JobView {
    id: String,
    #[serde(flatten)]
    test: Test,
    status: &'static str,
    attempts: u32,
    created_at: i64,
    updated_at: i64,
    poll_after: Option<u32>,
}

#[derive(Serialize)]
struct JobWithResult {
    #[serde(flatten)]
    job: JobView,
    result: Option<Box<RawValue>>,
}

fn view(app: &App, job: JobRow) -> JobView {
    let wait = match app.egress() {
        Egress::Normal => 10,
        Egress::Saving => 60,
        Egress::Essential | Egress::Closed => 300,
    };
    JobView {
        id: job.id,
        test: job.test,
        status: job.state.as_str(),
        attempts: job.attempts,
        created_at: job.created_at,
        updated_at: job.updated_at,
        poll_after: job.state.is_active().then_some(wait),
    }
}

fn with_result(app: &App, job: JobRow) -> JobWithResult {
    JobWithResult {
        result: job.result_json(),
        job: view(app, job),
    }
}

pub async fn ask(app: Arc<App>, request: Allowed<SignedInWrite>) -> Result<Response, Reject> {
    let test: Test = json_body(&request)?;
    if !app.takes_reruns() {
        return Err(Reject::Paused);
    }
    if !app.site().catalog.contains(&test) {
        return Err(Reject::UnknownTest);
    }
    let (now, user, id) = (app.now(), request.who().user.clone(), secrets::random_id());
    let asked = app
        .store
        .run(move |tx| jobs::ask(tx, now, &user, &test, &id))
        .await?;
    let (status, job) = match asked {
        Asked::New(job) => (StatusCode::CREATED, job),
        Asked::Joined(job) => (StatusCode::OK, job),
    };
    Ok((status, Json(with_result(&app, job))).into_response())
}

pub async fn mine(app: Arc<App>, request: Allowed<SignedIn>) -> Result<Response, Reject> {
    let user = request.who().user.clone();
    let jobs = app.store.run(move |tx| jobs::list(tx, &user)).await?;
    let jobs: Vec<_> = jobs.into_iter().map(|job| view(&app, job)).collect();
    Ok(Json(json!({"jobs": jobs})).into_response())
}

pub async fn one(app: Arc<App>, request: Allowed<SignedIn>) -> Result<Response, Reject> {
    let path = request.parts().uri.path();
    let id = path.rsplit('/').next().unwrap_or_default().to_owned();
    if id.len() != 32 || !secrets::is_hex(&id) {
        return Err(Reject::NotFound);
    }
    let user = request.who().user.clone();
    let job = app
        .store
        .run(move |tx| jobs::get(tx, &user, &id))
        .await?
        .ok_or(Reject::NotFound)?;
    Ok(Json(with_result(&app, job)).into_response())
}

pub async fn lease(app: Arc<App>, _: Allowed<Worker>) -> Result<Response, Reject> {
    if app.egress() == Egress::Closed {
        return Ok(Json(json!({"job": null})).into_response());
    }
    let token = secrets::random_token();
    let (now, hash) = (app.now(), secrets::hash(&token));
    let job = app.store.run(move |tx| jobs::lease(tx, now, &hash)).await?;
    let job = job.map(|job| {
        json!({
            "id": job.id,
            "lease": token,
            "attempt": job.attempts,
            "expires_at": job.deadline,
            "integration": job.test.integration,
            "check": job.test.check,
            "variant": job.test.variant,
            "target": job.test.target,
        })
    });
    Ok(Json(json!({"job": job})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerReport {
    job: String,
    lease: String,
    status: Status,
    result: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Running,
    Done,
    Published,
    Failed,
}

pub async fn results(app: Arc<App>, request: Allowed<Worker>) -> Result<Response, Reject> {
    let sent: WorkerReport = json_body(&request)?;
    let report = match (sent.status, sent.result) {
        (Status::Done, Some(result)) => {
            Report::Done(serde_json::from_str(result.get()).map_err(|_| Reject::BadResult)?)
        }
        (Status::Running, None) => Report::Running,
        (Status::Published, None) => Report::Published,
        (Status::Failed, None) => Report::Failed,
        (Status::Done, None) | (Status::Running | Status::Published | Status::Failed, Some(_)) => {
            return Err(Reject::BadRequest);
        }
    };
    let (now, lease) = (app.now(), secrets::hash(&sent.lease));
    let state = app
        .store
        .run(move |tx| jobs::report(tx, now, &sent.job, &lease, report))
        .await?;
    Ok(Json(json!({"status": state.as_str()})).into_response())
}

fn json_body<T: DeserializeOwned, P: Policy>(request: &Allowed<P>) -> Result<T, Reject> {
    let kind = request.parts().headers.get(CONTENT_TYPE);
    let kind = kind.and_then(|value| value.to_str().ok()).unwrap_or("");
    let kind = kind.split(';').next().unwrap_or_default().trim();
    if !kind.eq_ignore_ascii_case("application/json") {
        return Err(Reject::NotJson);
    }
    serde_json::from_slice(request.body()).map_err(|_| Reject::BadRequest)
}
