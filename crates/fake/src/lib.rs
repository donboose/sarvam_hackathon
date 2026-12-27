//! A local stand-in for Sarvam's speech and chat APIs.
//!
//! Replies, error texts and close codes come from the recordings in `fixtures/`. Each test run gets
//! its own session with its own address, so runs can share one server without mixing.

mod audio;
mod rest;
mod session;
mod sockets;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde_json::json;

pub use session::{Drop, Failure, Scenario, Sessions};

pub fn router(sessions: Arc<Sessions>) -> Router {
    Router::new()
        .route("/_dobara/sessions", post(create))
        .route("/_dobara/sessions/{id}", get(events))
        .route("/s/{id}/speech-to-text-realtime/ws", any(sockets::realtime))
        .route("/s/{id}/speech-to-text/ws", any(sockets::legacy))
        .route("/s/{id}/text-to-speech/ws", any(sockets::tts))
        .route("/s/{id}/{version}/chat/completions", post(rest::chat))
        .route("/s/{id}/{version}/models", get(rest::models))
        .route("/s/{id}/speech-to-text", post(rest::transcribe))
        .route("/s/{id}/text-to-speech", post(rest::speak))
        .fallback(rest::unknown)
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(sessions)
}

/// Serves on a listener that is already bound, so callers can use a free port.
pub async fn serve(
    listener: tokio::net::TcpListener,
    sessions: Arc<Sessions>,
) -> std::io::Result<()> {
    axum::serve(listener, router(sessions)).await
}

async fn create(
    State(sessions): State<Arc<Sessions>>,
    Json(scenario): Json<Scenario>,
) -> impl IntoResponse {
    Json(json!({"id": sessions.create(scenario)}))
}

async fn events(State(sessions): State<Arc<Sessions>>, Path(id): Path<String>) -> Response {
    match sessions.get(&id) {
        Some(session) => Json(json!({"events": session.events()})).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
