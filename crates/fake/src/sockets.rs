use std::collections::{HashMap, VecDeque};
use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep_until};

use crate::audio::{self, Heard, Listener};
use crate::rest::{RETIRED_VOICE, has_key, valid_keyterms};
use crate::session::{Session, Sessions};

pub const LANGUAGE_SCORE: f64 = 0.42;
const CHUNK_MS: u64 = 100;

const REALTIME_LANGUAGES: &str = "auto, hi-IN, bn-IN, kn-IN, ml-IN, mr-IN, or-IN, pa-IN, ta-IN, te-IN, en-IN, gu-IN, as-IN, ur-IN, ne-IN, kok-IN, ks-IN, sd-IN, sa-IN, sat-IN, mni-IN, brx-IN, mai-IN, doi-IN";
const LEGACY_LANGUAGES: &str = "'unknown', 'hi-IN', 'bn-IN', 'kn-IN', 'ml-IN', 'mr-IN', 'od-IN', 'pa-IN', 'ta-IN', 'te-IN', 'en-IN', 'gu-IN', 'as-IN', 'ur-IN', 'ne-IN', 'kok-IN', 'ks-IN', 'sd-IN', 'sa-IN', 'sat-IN', 'mni-IN', 'brx-IN', 'mai-IN' or 'doi-IN'";
const TTS_LANGUAGES: &str = "'bn-IN', 'en-IN', 'gu-IN', 'hi-IN', 'kn-IN', 'ml-IN', 'mr-IN', 'od-IN', 'pa-IN', 'ta-IN' or 'te-IN'";

type Params = HashMap<String, String>;

static CONNECTIONS: AtomicU64 = AtomicU64::new(1);

/// One live connection. Sending fails once the client has gone, which ends the handler.
struct Connection {
    socket: WebSocket,
    session: Arc<Session>,
    on: &'static str,
    id: u64,
    drop_at: Option<Instant>,
    finals: u32,
    /// Messages that arrived while audio was being sent.
    queued: VecDeque<Value>,
}

/// The connection is finished, whichever side ended it.
struct Finished;

type Step = Result<(), Finished>;

enum Incoming {
    Message(Value),
    /// Raw audio, which the realtime socket also accepts.
    Audio(Vec<u8>),
    /// The planned drop is due.
    Drop,
}

impl Connection {
    fn new(socket: WebSocket, session: Arc<Session>, on: &'static str, params: &Params) -> Self {
        let id = CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        session.log("open", on, json!({"connection": id, "query": params}));
        Self {
            socket,
            session,
            on,
            id,
            drop_at: None,
            finals: 0,
            queued: VecDeque::new(),
        }
    }

    async fn send(&mut self, message: Value) -> Step {
        if message["type"] != "audio" {
            let detail = json!({"connection": self.id, "message": message});
            self.session.log("sent", self.on, detail);
        }
        self.socket
            .send(Message::text(message.to_string()))
            .await
            .map_err(|_| Finished)
    }

    async fn close(&mut self, code: u16, reason: &str) -> Finished {
        let detail = json!({"connection": self.id, "by": "sarvam", "code": code, "reason": reason});
        self.session.log("close", self.on, detail);
        let frame = CloseFrame {
            code,
            // Sarvam cuts the reason to fit a close message.
            reason: reason.chars().take(120).collect::<String>().into(),
        };
        self.socket.send(Message::Close(Some(frame))).await.ok();
        while let Ok(Some(Ok(_))) =
            tokio::time::timeout(Duration::from_secs(1), self.socket.recv()).await
        {}
        Finished
    }

    fn arm_drop(&mut self) {
        if self.drop_at.is_none()
            && let Some(ms) = self
                .session
                .planned_drop(self.on)
                .and_then(|drop| drop.after_ms)
        {
            self.drop_at = Some(Instant::now() + Duration::from_millis(ms));
        }
    }

    async fn drop_now(&mut self) -> Finished {
        let Some(drop) = self.session.planned_drop(self.on).cloned() else {
            return Finished;
        };
        self.session.use_drop();
        match drop.code {
            Some(code) => self.close(code, &drop.reason).await,
            None => {
                let detail = json!({"connection": self.id, "by": "sarvam", "code": null});
                self.session.log("close", self.on, detail);
                Finished
            }
        }
    }

    /// Counts a finished transcript and drops the connection if that was the plan.
    async fn count_final(&mut self) -> Step {
        self.finals += 1;
        let due = self
            .session
            .planned_drop(self.on)
            .and_then(|drop| drop.after_finals)
            .is_some_and(|after| self.finals >= after);
        if due {
            return Err(self.drop_now().await);
        }
        Ok(())
    }

    /// Waits while still reading, so a client that hangs up mid-sentence is noticed at once.
    async fn pause(&mut self, time: Duration) -> Step {
        let end = Instant::now() + time;
        while let Ok(incoming) = tokio::time::timeout_at(end, self.next()).await {
            match incoming? {
                Incoming::Message(message) => self.queued.push_back(message),
                Incoming::Audio(_) => {}
                Incoming::Drop => return Err(self.drop_now().await),
            }
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<Incoming, Finished> {
        match self.queued.pop_front() {
            Some(message) => Ok(Incoming::Message(message)),
            None => self.next().await,
        }
    }

    async fn next(&mut self) -> Result<Incoming, Finished> {
        let drop_at = self.drop_at;
        let due = async {
            match drop_at {
                Some(at) => sleep_until(at).await,
                None => pending().await,
            }
        };
        tokio::pin!(due);
        loop {
            let message = tokio::select! {
                () = &mut due => return Ok(Incoming::Drop),
                message = self.socket.recv() => message,
            };
            match message {
                Some(Ok(Message::Text(text))) => {
                    return Ok(Incoming::Message(
                        serde_json::from_str(&text).unwrap_or_default(),
                    ));
                }
                Some(Ok(Message::Close(frame))) => {
                    let code = frame.map(|frame| frame.code);
                    let detail = json!({"connection": self.id, "by": "client", "code": code});
                    self.session.log("close", self.on, detail);
                    return Err(Finished);
                }
                Some(Ok(Message::Binary(audio))) => return Ok(Incoming::Audio(audio.into())),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => {
                    let detail = json!({"connection": self.id, "by": "client", "code": null});
                    self.session.log("close", self.on, detail);
                    return Err(Finished);
                }
            }
        }
    }

    fn log_message(&self, message: &Value) {
        let detail = json!({"connection": self.id, "message": message});
        self.session.log("message", self.on, detail);
    }
}

fn find(sessions: &Sessions, id: &str) -> Result<Arc<Session>, Response> {
    sessions
        .get(id)
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
}

/// Browser-style clients pass the key as a subprotocol, and Sarvam confirms it by sending it back.
fn confirm_protocol(upgrade: WebSocketUpgrade, headers: &HeaderMap) -> WebSocketUpgrade {
    let offered = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(|value| value.trim().to_owned());
    upgrade.protocols(offered)
}

fn refuse_key(session: &Session, on: &str) -> Response {
    session.log("refused", on, json!({"reason": "no key"}));
    let body = json!({"error": {
        "code": "invalid_api_key_error",
        "message": "Invalid or missing authentication credentials", "request_id": "fake-request",
    }});
    (StatusCode::FORBIDDEN, Json(body)).into_response()
}

fn transcript(language: &str) -> (&'static str, &'static str) {
    match language {
        "auto" | "unknown" | "ta-IN" => ("ta-IN", "வணக்கம், எப்படி இருக்கிறீர்கள்?"),
        "en-IN" => ("en-IN", "Please check the status of my order."),
        "od-IN" | "or-IN" => ("or-IN", "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?"),
        _ => ("hi-IN", "नमस्ते, मेरा नाम विकास है।"),
    }
}

pub async fn realtime(
    State(sessions): State<Arc<Sessions>>,
    Path(id): Path<String>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let session = match find(&sessions, &id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    let keyed = has_key(&headers);
    confirm_protocol(upgrade, &headers).on_upgrade(move |socket| async move {
        let mut connection = Connection::new(socket, session, "realtime", &params);
        run_realtime(&mut connection, params, keyed).await.ok();
    })
}

async fn realtime_error(
    connection: &mut Connection,
    code: &str,
    status: u16,
    message: &str,
) -> Finished {
    let error = json!({
        "event": "error", "code": code, "is_fatal": true, "message": message, "status_code": status,
    });
    if connection.send(error).await.is_err() {
        return Finished;
    }
    connection
        .close(if status == 401 { 1003 } else { 4000 }, message)
        .await
}

async fn run_realtime(connection: &mut Connection, params: Params, keyed: bool) -> Step {
    let get = |name: &str| params.get(name).map(String::as_str);
    if !keyed {
        let message = "Invalid subscription key. Visit the API Dashboard to review and manage your subscription.";
        return Err(realtime_error(connection, "invalid_subscription_key", 401, message).await);
    }
    let mut language = get("language_code").unwrap_or_default().to_owned();
    let rate = get("sample_rate").unwrap_or("16000");
    let problem = if !REALTIME_LANGUAGES
        .split(", ")
        .any(|known| known == language)
    {
        Some(format!(
            "Unsupported language_code '{language}'. Supported values: {REALTIME_LANGUAGES}."
        ))
    } else if !matches!(rate, "8000" | "16000") {
        Some(format!(
            "Invalid sample_rate '{rate}'. Only 8000 and 16000 are supported."
        ))
    } else if get("keyterms").is_some_and(|terms| !valid_keyterms(terms)) {
        Some(r#"'keyterms' must be a valid JSON array of strings, e.g. keyterms=["Sarvam","New Delhi"]."#.to_owned())
    } else {
        None
    };
    if let Some(problem) = problem {
        return Err(realtime_error(connection, "invalid_request", 400, &problem).await);
    }
    let rate: u32 = rate.parse().unwrap_or(16000);
    let keyterms: Value = get("keyterms")
        .and_then(|terms| serde_json::from_str(terms).ok())
        .unwrap_or_default();
    let timestamps = get("return_timestamps") == Some("true");
    let config = json!({
        "encoding": get("encoding").unwrap_or("linear16"), "keyterms": keyterms,
        "language_code": language, "min_speech_duration_ms": 250,
        "mode": get("mode").unwrap_or("transcribe"), "model": get("model").unwrap_or("saaras:v4"),
        "prefix_padding_ms": 300, "prompt": get("prompt"),
        "return_timestamps": timestamps, "sample_rate": rate,
        "silence_duration_ms": 1000, "stream_type": get("stream_type").unwrap_or("balanced"),
        "threshold": 0.3, "turn_detection": get("endpointing").unwrap_or("vad"),
    });
    let begin = json!({"event": "session.begin", "request_id": "fake-request", "config": config});
    connection.send(begin).await?;

    let manual = get("endpointing") == Some("manual");
    let mut listener = Listener::default();
    let mut utterance = 0;
    let mut heard_ms = 0;
    loop {
        let mut raw = None;
        let message = match connection.receive().await? {
            Incoming::Message(message) => message,
            Incoming::Audio(audio) => {
                raw = Some(audio);
                json!({"event": "audio_input"})
            }
            Incoming::Drop => return Err(connection.drop_now().await),
        };
        let mut heard = None;
        match message["event"].as_str() {
            Some("audio_input") => {
                let samples = raw.unwrap_or_else(|| {
                    audio::decode(message["audio"].as_str().unwrap_or_default())
                });
                connection
                    .session
                    .log_audio("realtime", connection.id, samples.len());
                heard_ms += samples.len() as u64 * 500 / u64::from(rate);
                connection.arm_drop();
                if let Some(error) = connection.session.error_for("realtime").map(str::to_owned) {
                    return Err(realtime_error(connection, "invalid_request", 400, &error).await);
                }
                heard = listener.hear(&samples, rate);
                if manual && heard == Some(Heard::End) {
                    heard = None;
                }
            }
            Some("speech_end" | "flush") => {
                connection.log_message(&message);
                heard = listener.stop().or(manual.then_some(Heard::End));
            }
            Some("config.update") => {
                connection.log_message(&message);
                if let Some(code) = message["language_code"].as_str() {
                    language = code.to_owned();
                }
                let mut applied = message.clone();
                applied.as_object_mut().map(|fields| fields.remove("event"));
                let reply =
                    json!({"event": "config.updated", "applied": applied, "config": config});
                connection.send(reply).await?;
            }
            Some("ping") => connection.send(json!({"event": "pong"})).await?,
            Some("end") => {
                connection.log_message(&message);
                if listener.stop().is_some() {
                    realtime_final(connection, &language, utterance, timestamps).await?;
                    utterance += 1;
                }
                let seconds = heard_ms as f64 / 1000.0;
                let end = json!({
                    "event": "session.end", "request_id": "fake-request",
                    "total_duration_s": seconds, "audio_duration_s": seconds,
                    "total_utterances": utterance,
                });
                connection.send(end).await?;
            }
            _ => connection.log_message(&message),
        }
        match heard {
            Some(Heard::Start) => {
                let start = json!({"event": "vad.speech_start", "utterance_idx": utterance, "confidence": 0.96});
                connection.send(start).await?;
            }
            Some(Heard::End) => {
                realtime_final(connection, &language, utterance, timestamps).await?;
                utterance += 1;
            }
            None => {}
        }
    }
}

async fn realtime_final(
    connection: &mut Connection,
    language: &str,
    utterance: u32,
    timestamps: bool,
) -> Step {
    let (detected, text) = transcript(language);
    let detecting = language == "auto";
    let end = json!({
        "event": "vad.speech_end", "utterance_idx": utterance, "confidence": 0.01,
        "speech_end_s": 2.2,
    });
    connection.send(end).await?;
    let mut partial = json!({
        "event": "transcript.partial", "utterance_idx": utterance, "text": text,
        "speech_start_s": 0.032, "speech_end_s": 2.2,
    });
    if detecting {
        partial["language"] = json!(detected);
    }
    let mut last = partial.clone();
    last["event"] = json!("transcript.final");
    if timestamps {
        last["start_s"] = json!(0.0);
        last["end_s"] = json!(3.3);
    }
    connection.send(partial).await?;
    if detecting {
        let low = connection.session.scenario.confidence.as_deref() == Some("language");
        last["language_confidence"] = json!(if low { LANGUAGE_SCORE } else { 1.0 });
    }
    connection.send(last).await?;
    connection.count_final().await
}

pub async fn legacy(
    State(sessions): State<Arc<Sessions>>,
    Path(id): Path<String>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let session = match find(&sessions, &id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if !has_key(&headers) {
        return refuse_key(&session, "legacy");
    }
    confirm_protocol(upgrade, &headers).on_upgrade(move |socket| async move {
        let mut connection = Connection::new(socket, session, "legacy", &params);
        run_legacy(&mut connection, params).await.ok();
    })
}

/// The older socket reports an error in `data.message`, then closes as if all were well.
async fn typed_error(
    connection: &mut Connection,
    code: Option<u16>,
    message: &str,
    reason: &str,
) -> Finished {
    let mut data = json!({"message": message});
    if let Some(code) = code {
        data["code"] = json!(code);
        data["request_id"] = json!("fake-request");
    }
    if connection
        .send(json!({"type": "error", "data": data}))
        .await
        .is_err()
    {
        return Finished;
    }
    connection.close(1000, reason).await
}

async fn run_legacy(connection: &mut Connection, params: Params) -> Step {
    let language = params
        .get("language-code")
        .or(params.get("language_code"))
        .map_or("unknown", String::as_str);
    let rate: u32 = params
        .get("sample_rate")
        .and_then(|rate| rate.parse().ok())
        .unwrap_or(16000);
    let signals = params
        .get("vad_signals")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"));
    let mut listener = Listener::default();
    loop {
        let message = match connection.receive().await? {
            Incoming::Message(message) => message,
            Incoming::Audio(_) => continue,
            Incoming::Drop => return Err(connection.drop_now().await),
        };
        let heard = if let Some(data) = message["audio"]["data"].as_str() {
            let samples = audio::decode(data);
            connection
                .session
                .log_audio("legacy", connection.id, samples.len());
            connection.arm_drop();
            if let Some(error) = connection.session.error_for("legacy").map(str::to_owned) {
                return Err(typed_error(connection, None, &error, "").await);
            }
            let sent_rate = &message["audio"]["sample_rate"];
            let sent_rate = sent_rate
                .as_u64()
                .or(sent_rate.as_str().and_then(|r| r.parse().ok()));
            if sent_rate.is_some_and(|sent| sent != u64::from(rate)) {
                let error = format!(
                    "Error in Pipeline : Invalid request: 'audio.sample_rate' must be {rate}"
                );
                return Err(typed_error(connection, None, &error, "").await);
            }
            listener.hear(&samples, rate)
        } else {
            connection.log_message(&message);
            (message["type"] == "flush")
                .then(|| listener.stop())
                .flatten()
        };
        let Some(heard) = heard else { continue };
        let signal = if heard == Heard::Start {
            "START_SPEECH"
        } else {
            "END_SPEECH"
        };
        if signals {
            let mut data = json!({"signal_type": signal, "occured_at": 1798365891.8});
            if heard == Heard::End {
                data["speech_end"] = json!(2.112);
            }
            connection
                .send(json!({"type": "events", "data": data}))
                .await?;
        }
        if heard == Heard::Start {
            continue;
        }
        if !LEGACY_LANGUAGES.contains(&format!("'{language}'")) {
            let error = format!("Input should be {LEGACY_LANGUAGES}");
            return Err(typed_error(connection, None, &error, &error).await);
        }
        let (detected, text) = transcript(language);
        let score = (language == "unknown").then(|| {
            let low = connection.session.scenario.confidence.as_deref() == Some("language");
            if low { LANGUAGE_SCORE } else { 1.0 }
        });
        let data = json!({
            "request_id": "fake-request", "transcript": text,
            "language_code": if detected == "or-IN" { "od-IN" } else { detected },
            "language_probability": score, "timestamps": null, "diarized_transcript": null,
            "audio_hash": null, "audio_mime": null, "speech_start": 0.032, "speech_end": 2.112,
            "metrics": {"audio_duration": 2.688, "processing_latency": 0.095},
        });
        connection
            .send(json!({"type": "data", "data": data}))
            .await?;
        connection.count_final().await?;
    }
}

pub async fn tts(
    State(sessions): State<Arc<Sessions>>,
    Path(id): Path<String>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let session = match find(&sessions, &id) {
        Ok(session) => session,
        Err(response) => return response,
    };
    if !has_key(&headers) {
        return refuse_key(&session, "tts");
    }
    confirm_protocol(upgrade, &headers).on_upgrade(move |socket| async move {
        let mut connection = Connection::new(socket, session, "tts", &params);
        run_tts(&mut connection, params).await.ok();
    })
}

async fn run_tts(connection: &mut Connection, params: Params) -> Step {
    let completion = params
        .get("send_completion_event")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"));
    let mut config: Option<Value> = None;
    let mut waiting = String::new();
    loop {
        let message = match connection.receive().await? {
            Incoming::Message(message) => message,
            Incoming::Audio(_) => continue,
            Incoming::Drop => return Err(connection.drop_now().await),
        };
        if message["type"] != "ping" {
            connection.log_message(&message);
        }
        match message["type"].as_str() {
            Some("config") => {
                let data = &message["data"];
                let language = data["language_code"]
                    .as_str()
                    .or(data["target_language_code"].as_str())
                    .unwrap_or_default();
                if !TTS_LANGUAGES.contains(&format!("'{language}'")) {
                    let error = format!(
                        "Validation Error(s):\n- config.data.language_code: Input should be {TTS_LANGUAGES}. More languages are available in beta; contact our support team to request access. More languages are available on bulbul:v3."
                    );
                    return Err(typed_error(connection, Some(422), &error, "").await);
                }
                config = Some(data.clone());
            }
            Some("text") => {
                if config.is_none() {
                    let error = "config required before text";
                    return Err(typed_error(connection, Some(422), error, "").await);
                }
                if let Some(error) = connection.session.error_for("tts").map(str::to_owned) {
                    return Err(typed_error(connection, Some(422), &error, "").await);
                }
                if params
                    .get("model")
                    .is_some_and(|model| model == RETIRED_VOICE)
                {
                    let error =
                        "Model 'bulbul:v2' has been deprecated. Please use 'bulbul:v3' instead.";
                    return Err(typed_error(connection, Some(422), error, "").await);
                }
                connection.arm_drop();
                waiting += message["data"]["text"].as_str().unwrap_or_default();
            }
            Some("flush") if !waiting.trim().is_empty() => {
                let config = config.clone().unwrap_or_default();
                speak(connection, &config, &std::mem::take(&mut waiting)).await?;
                if completion {
                    let end = json!({"type": "event", "data": {"event_type": "final"}});
                    connection.send(end).await?;
                }
            }
            _ => {}
        }
    }
}

/// Sends audio at twice the speed of speech, so an interruption lands while more is on its way.
async fn speak(connection: &mut Connection, config: &Value, text: &str) -> Step {
    let rate = &config["speech_sample_rate"];
    let rate = rate
        .as_u64()
        .or(rate.as_str().and_then(|rate| rate.parse().ok()))
        .unwrap_or(24000) as u32;
    let number = connection.session.next_spoken();
    let chunks = (text.chars().count() as u64 * 80 / CHUNK_MS).clamp(4, 100);
    let detail =
        json!({"connection": connection.id, "text": text, "number": number, "chunks": chunks});
    connection.session.log("speaking", "tts", detail);
    let wrapped = config["output_audio_codec"] == "wav";
    for _ in 0..chunks {
        let mut samples = audio::tone(number, CHUNK_MS, rate);
        if wrapped {
            samples = audio::wav(&samples, rate);
        }
        let message = json!({"type": "audio", "data": {
            "content_type": if wrapped { "audio/wav" } else { "audio/pcm" },
            "audio": BASE64_STANDARD.encode(samples), "request_id": "fake-request",
        }});
        connection.send(message).await?;
        connection
            .pause(Duration::from_millis(CHUNK_MS / 2))
            .await?;
    }
    Ok(())
}
