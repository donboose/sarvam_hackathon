use std::sync::Arc;

use axum::Json;
use axum::extract::{Multipart, OriginalUri, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::{Engine, prelude::BASE64_STANDARD};
use include_dir::{Dir, include_dir};
use serde_json::{Value, json};

use crate::audio;
use crate::session::{Session, Sessions};

static RECORDINGS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../fixtures/rest");

fn recording(name: &str) -> Option<Value> {
    let file = RECORDINGS.get_file(format!("{name}.json"))?;
    serde_json::from_slice(file.contents()).ok()
}

/// Sends a recorded response exactly as Sarvam sent it.
fn replay(name: &str) -> Response {
    let recorded = recording(name).unwrap_or_else(|| panic!("missing recording {name}"));
    let status = recorded["status"].as_u64().unwrap_or(500) as u16;
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(recorded["response"].clone()),
    )
        .into_response()
}

fn rejection(message: &str) -> Response {
    let body = json!({"error": {
        "code": "invalid_request_error", "message": message, "request_id": "fake-request",
    }});
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

pub fn has_key(headers: &HeaderMap) -> bool {
    headers.contains_key("api-subscription-key")
        || headers.contains_key(header::AUTHORIZATION)
        || headers
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("api-subscription-key."))
}

/// Finds the run and applies the checks every REST endpoint shares.
fn enter(
    sessions: &Sessions,
    id: &str,
    headers: &HeaderMap,
    on: &str,
    detail: Value,
) -> Result<Arc<Session>, Response> {
    let Some(session) = sessions.get(id) else {
        return Err(StatusCode::NOT_FOUND.into_response());
    };
    session.log("request", on, detail);
    if !has_key(headers) {
        return Err(replay("tts/bad-key"));
    }
    if let Some(message) = session.error_for(on) {
        session.log("refused", on, json!({"reason": message}));
        return Err(rejection(message));
    }
    Ok(session)
}

pub async fn chat(
    State(sessions): State<Arc<Sessions>>,
    Path((id, version)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let detail = json!({"path": format!("/{version}/chat/completions"), "body": body});
    let session = match enter(&sessions, &id, &headers, "chat", detail) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let model = body["model"].as_str().unwrap_or_default();
    let effort = body["reasoning_effort"].as_str();
    let mut name = format!("chat/{version}-{model}");
    if recording(&name).is_none() {
        session.log("unrecorded", "chat", json!({"model": model}));
        return replay("chat/unknown-model");
    }
    // `/v1` rejects by model alone; `/v2` was recorded with each reasoning setting.
    if let (Some(effort), "v2") = (effort, version.as_str()) {
        let with_effort = format!("{name}-{effort}");
        if recording(&with_effort).is_some() {
            name = with_effort;
        } else {
            session.log("unrecorded", "chat", json!({"reasoning_effort": effort}));
        }
    }
    if recording(&name).is_some_and(|recorded| recorded["status"] != 200) {
        return replay(&name);
    }
    if body["stream"] == true {
        return stream(model);
    }
    // Recordings were cut off at 16 tokens, so the reply text is filled in.
    let mut reply = recording(&name).unwrap_or_default()["response"].take();
    reply["id"] = json!("fake-chat");
    reply["choices"][0]["finish_reason"] = json!("stop");
    reply["choices"][0]["message"]["content"] = json!("Namaste");
    Json(reply).into_response()
}

fn stream(model: &str) -> Response {
    let recorded = recording("chat/stream").unwrap_or_default();
    let mut text = String::new();
    for chunk in recorded["response"].as_array().into_iter().flatten() {
        let line = match chunk {
            Value::String(done) => done.clone(),
            chunk => {
                let mut chunk = chunk.clone();
                chunk["model"] = json!(model);
                chunk["id"] = json!("fake-chat");
                chunk.to_string()
            }
        };
        text += &format!("data: {line}\n\n");
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], text).into_response()
}

pub async fn models(
    State(sessions): State<Arc<Sessions>>,
    Path((id, version)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let detail = json!({"path": format!("/{version}/models")});
    if let Err(response) = enter(&sessions, &id, &headers, "models", detail) {
        return response;
    }
    let data: Vec<_> = RECORDINGS
        .get_dir("chat")
        .into_iter()
        .flat_map(|chat| chat.files())
        .filter_map(|file| serde_json::from_slice::<Value>(file.contents()).ok())
        .filter(|recorded| {
            recorded["status"] == 200
                && recorded["request"]["reasoning_effort"].is_null()
                && recorded["path"] == format!("/{version}/chat/completions")
        })
        .map(|recorded| {
            json!({"id": recorded["request"]["model"], "object": "model", "owned_by": "sarvam"})
        })
        .collect();
    Json(json!({"object": "list", "data": data})).into_response()
}

/// Names Sarvam listed when it rejected an unknown speech model.
const STT_MODELS: [&str; 9] = [
    "saarika:v2.5",
    "saaras:v3",
    "saaras:v3-realtime",
    "saaras:v4",
    "saaras-multispeaker",
    "saaras:v4-multispk",
    "saarika:v1",
    "saarika:v2",
    "saarika:flash",
];

pub const RETIRED_VOICE: &str = "bulbul:v2";

pub fn valid_keyterms(value: &str) -> bool {
    serde_json::from_str::<Vec<String>>(value).is_ok()
}

pub async fn transcribe(
    State(sessions): State<Arc<Sessions>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    mut form: Multipart,
) -> Response {
    let mut fields = json!({});
    while let Ok(Some(field)) = form.next_field().await {
        let name = field.name().unwrap_or_default().to_owned();
        if name == "file" {
            let kind = field.content_type().map(str::to_owned);
            let bytes = field.bytes().await.map_or(0, |bytes| bytes.len());
            fields["file"] = json!({"bytes": bytes, "content_type": kind});
        } else if let Ok(text) = field.text().await {
            // A repeated field becomes a list, so the log shows what was really sent.
            match &mut fields[&name] {
                Value::Null => fields[&name] = json!(text),
                Value::Array(items) => items.push(json!(text)),
                first => *first = json!([first.take(), text]),
            }
        }
    }
    let detail = json!({"path": "/speech-to-text", "form": fields});
    let session = match enter(&sessions, &id, &headers, "stt-rest", detail) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let model = fields["model"].as_str().unwrap_or("saaras:v4");
    if !STT_MODELS.contains(&model) {
        return replay("stt/bad-model");
    }
    let keyterms_ok = match &fields["keyterms"] {
        Value::Null => true,
        // Sarvam's own Python SDK sends "null" when no terms are given.
        Value::String(text) => text == "null" || valid_keyterms(text),
        _ => false,
    };
    if !keyterms_ok {
        return replay("stt/keyterms-commas");
    }
    match fields["language_code"].as_str() {
        Some("or-IN") => replay("stt/or-IN"),
        Some("od-IN") => replay("stt/od-IN"),
        Some("unknown") | None => {
            let mut reply = recording("stt/detect").unwrap_or_default()["response"].take();
            if session.scenario.confidence.as_deref() == Some("language") {
                reply["language_probability"] = json!(crate::sockets::LANGUAGE_SCORE);
            }
            Json(reply).into_response()
        }
        Some(_) => replay("stt/hindi"),
    }
}

pub async fn speak(
    State(sessions): State<Arc<Sessions>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let detail = json!({"path": "/text-to-speech", "body": body});
    let session = match enter(&sessions, &id, &headers, "tts-rest", detail) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if body["model"] == RETIRED_VOICE {
        return replay("tts/old-v2");
    }
    let language = body["language_code"]
        .as_str()
        .or(body["target_language_code"].as_str());
    if language == Some("or-IN") {
        return replay("tts/or-IN");
    }
    let rate = body["speech_sample_rate"]
        .as_u64()
        .or(body["speech_sample_rate"]
            .as_str()
            .and_then(|rate| rate.parse().ok()))
        .unwrap_or(24000) as u32;
    let samples = audio::tone(session.next_spoken(), 600, rate);
    let encoded = BASE64_STANDARD.encode(audio::wav(&samples, rate));
    Json(json!({"request_id": "fake-request", "audios": [encoded]})).into_response()
}

pub async fn unknown(
    State(sessions): State<Arc<Sessions>>,
    OriginalUri(uri): OriginalUri,
) -> StatusCode {
    let mut parts = uri.path().trim_start_matches("/s/").splitn(2, '/');
    if let Some(session) = parts.next().and_then(|id| sessions.get(id)) {
        let path = format!("/{}", parts.next().unwrap_or_default());
        session.log("unknown", "rest", json!({"path": path}));
    }
    StatusCode::NOT_FOUND
}
