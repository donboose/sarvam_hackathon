use axum::Json;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::jobs::JobError;
use crate::machines::Job;
use crate::store::StoreError;

/// Every way a request can be turned down.
#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    BadRequest,
    SignIn,
    WorkerToken,
    Forbidden,
    NotFound,
    Method,
    ActiveJob(String),
    LeaseLost,
    WrongState(Job),
    TooLarge,
    NotJson,
    UnknownTest,
    BadResult,
    DailyLimit,
    SiteLimit,
    SlowDown(u64),
    Paused,
    LoginUnavailable,
    Busy,
    Closed,
    Internal,
}

impl From<StoreError> for Reject {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Busy | StoreError::Conflict => Self::Busy,
            StoreError::Stopped
            | StoreError::UnknownState(_)
            | StoreError::Refused(_)
            | StoreError::Sql(_) => {
                eprintln!("database error: {error}");
                Self::Internal
            }
        }
    }
}

impl From<JobError> for Reject {
    fn from(error: JobError) -> Self {
        match error {
            JobError::ActiveJob(id) => Self::ActiveJob(id),
            JobError::DailyLimit => Self::DailyLimit,
            JobError::SiteLimit => Self::SiteLimit,
            JobError::LeaseLost => Self::LeaseLost,
            JobError::WrongState(_, state) => Self::WrongState(state),
            JobError::BadResult => Self::BadResult,
            JobError::Store(error) => error.into(),
        }
    }
}

impl IntoResponse for Reject {
    fn into_response(self) -> Response {
        use StatusCode as S;
        let (status, code, message) = match &self {
            Self::BadRequest => (S::BAD_REQUEST, "bad_request", "The request is not valid."),
            Self::SignIn => (S::UNAUTHORIZED, "sign_in", "Sign in first."),
            Self::WorkerToken => (
                S::UNAUTHORIZED,
                "worker_token",
                "The worker token is wrong.",
            ),
            Self::Forbidden => (S::FORBIDDEN, "forbidden", "Reload the page and try again."),
            Self::NotFound => (S::NOT_FOUND, "not_found", "There is nothing here."),
            Self::Method => (
                S::METHOD_NOT_ALLOWED,
                "method",
                "This address does not support that method.",
            ),
            Self::ActiveJob(_) => (
                S::CONFLICT,
                "active_job",
                "You already have a rerun in progress.",
            ),
            Self::LeaseLost => (S::CONFLICT, "lease_lost", "This lease is no longer valid."),
            Self::WrongState(_) => (
                S::CONFLICT,
                "wrong_state",
                "The job is not in a state that allows this.",
            ),
            Self::TooLarge => (
                S::PAYLOAD_TOO_LARGE,
                "too_large",
                "The request is too large.",
            ),
            Self::NotJson => (S::UNSUPPORTED_MEDIA_TYPE, "not_json", "Send JSON."),
            Self::UnknownTest => (
                S::UNPROCESSABLE_ENTITY,
                "unknown_test",
                "That test is not in the results.",
            ),
            Self::BadResult => (
                S::UNPROCESSABLE_ENTITY,
                "bad_result",
                "The result is not valid for this job.",
            ),
            Self::DailyLimit => (
                S::TOO_MANY_REQUESTS,
                "daily_limit",
                "You have used your reruns for today.",
            ),
            Self::SiteLimit => (
                S::TOO_MANY_REQUESTS,
                "site_limit",
                "All reruns for today are used.",
            ),
            Self::SlowDown(_) => (
                S::TOO_MANY_REQUESTS,
                "slow_down",
                "Too many requests. Try again shortly.",
            ),
            Self::Paused => (S::SERVICE_UNAVAILABLE, "paused", "Reruns are paused."),
            Self::LoginUnavailable => (
                S::SERVICE_UNAVAILABLE,
                "login_unavailable",
                "Sign-in is not available.",
            ),
            Self::Busy => (S::SERVICE_UNAVAILABLE, "busy", "Busy. Try again shortly."),
            Self::Closed => (
                S::SERVICE_UNAVAILABLE,
                "closed",
                "This month's data allowance is used up.",
            ),
            Self::Internal => (
                S::INTERNAL_SERVER_ERROR,
                "internal",
                "Something went wrong.",
            ),
        };
        let mut body = json!({"error": code, "message": message});
        match &self {
            Self::ActiveJob(id) => body["job"] = json!(id),
            Self::WrongState(state) => body["status"] = json!(state.as_str()),
            _ => {}
        }
        let mut response = (status, Json(body)).into_response();
        let wait = match self {
            Self::SlowDown(seconds) => Some(seconds),
            Self::Busy => Some(5),
            _ => None,
        };
        if let Some(seconds) = wait {
            let headers = response.headers_mut();
            headers.insert(RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}
