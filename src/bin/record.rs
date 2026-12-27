//! Records short real Sarvam sessions into `fixtures/`, which the fake server is built from.
//!
//! `cargo run --bin record -- <group>`, where group is audio, chat, rest, realtime, legacy or tts.
//! Existing recordings are kept, so a rerun only spends credits on missing ones.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::{SinkExt, StreamExt};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Error as WsError, Message, client::IntoClientRequest};

const REST: &str = "https://api.sarvam.ai";
const WS: &str = "wss://api.sarvam.ai";
const PAUSE: Duration = Duration::from_millis(1300);
/// 100 ms of 16 kHz mono 16-bit audio.
const CHUNK: usize = 3200;
const CHUNK_PAUSE: Duration = Duration::from_millis(60);

const CLIPS: [(&str, &str, &str); 5] = [
    ("hi", "hi-IN", "नमस्ते, मेरा नाम विकास है।"),
    ("hinglish", "hi-IN", "मेरा order अभी तक deliver नहीं हुआ।"),
    ("ta", "ta-IN", "வணக்கம், எப்படி இருக்கிறீர்கள்?"),
    ("en", "en-IN", "Please check the status of my order."),
    ("od", "od-IN", "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?"),
];

struct Recorder {
    http: reqwest::Client,
    key: String,
}

enum Step {
    Send(Value),
    /// Sends a clip in 100 ms chunks, then a second and a half of silence.
    Speak(&'static str, fn(&str) -> Value),
    /// Sends a clip the same way, but as raw binary messages.
    SpeakRaw(&'static str),
    Wait(u64),
}

fn fixture(name: &str) -> PathBuf {
    Path::new("fixtures").join(name)
}

fn save(path: &Path, value: &Value) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("fixture has no folder")?)?;
    std::fs::write(path, serde_json::to_string_pretty(value)? + "\n")?;
    Ok(())
}

/// Replaces audio, identifiers and anything secret, keeping the shape of the message.
fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (name, item) in map.iter_mut() {
                match (name.as_str(), &*item) {
                    ("request_id" | "id" | "session_id", Value::String(_)) => *item = json!("<id>"),
                    ("audio" | "data", Value::String(text)) if text.len() > 200 => {
                        *item = json!(format!("<{} base64 characters>", text.len()));
                    }
                    _ => redact(item),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(text) if text.len() > 2000 => {
                        *item = json!(format!("<{} base64 characters>", text.len()));
                    }
                    _ => redact(item),
                }
            }
        }
        _ => {}
    }
}

fn parse(text: &str) -> Value {
    let mut value = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
    redact(&mut value);
    value
}

fn pcm(clip: &str) -> Result<Vec<u8>> {
    let wav = std::fs::read(fixture(&format!("audio/{clip}.wav")))
        .with_context(|| format!("no audio for {clip}; run the audio group first"))?;
    let start = wav
        .windows(4)
        .position(|window| window == b"data")
        .context("WAV has no data chunk")?
        + 8;
    Ok(wav[start..].to_vec())
}

/// A clip followed by a second and a half of silence.
fn spoken(clip: &str) -> Result<Vec<u8>> {
    let mut audio = pcm(clip)?;
    audio.resize(audio.len() + CHUNK * 15, 0);
    Ok(audio)
}

impl Recorder {
    async fn rest(&self, name: &str, path: &str, body: Value) -> Result<()> {
        let request = self
            .http
            .post(format!("{REST}{path}"))
            .header("api-subscription-key", &self.key)
            .json(&body);
        self.save_rest(name, path, body, request).await
    }

    async fn save_rest(
        &self,
        name: &str,
        path: &str,
        sent: Value,
        request: reqwest::RequestBuilder,
    ) -> Result<()> {
        let file = fixture(&format!("rest/{name}.json"));
        if file.exists() {
            return Ok(());
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let text = response.text().await?;
        let body = if content_type.starts_with("text/event-stream") {
            Value::Array(
                text.lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .map(parse)
                    .collect(),
            )
        } else {
            parse(&text)
        };
        println!("{status} {name}");
        save(
            &file,
            &json!({
                "path": path, "request": sent, "status": status,
                "content_type": content_type, "response": body,
            }),
        )?;
        tokio::time::sleep(PAUSE).await;
        Ok(())
    }

    async fn transcribe(&self, name: &str, clip: &str, fields: &[(&str, &str)]) -> Result<()> {
        let mut form = Form::new().part(
            "file",
            Part::file(fixture(&format!("audio/{clip}.wav"))).await?,
        );
        let mut sent = json!({"file": format!("{clip}.wav")});
        for (field, value) in fields {
            form = form.text(field.to_string(), value.to_string());
            sent[field] = json!(value);
        }
        let request = self
            .http
            .post(format!("{REST}/speech-to-text"))
            .header("api-subscription-key", &self.key)
            .multipart(form);
        self.save_rest(name, "/speech-to-text", sent, request).await
    }

    async fn socket(
        &self,
        name: &str,
        path: &str,
        key: Option<&str>,
        steps: Vec<Step>,
    ) -> Result<()> {
        let file = fixture(&format!("ws/{name}.json"));
        if file.exists() {
            return Ok(());
        }
        let mut request = format!("{WS}{path}").into_client_request()?;
        request
            .headers_mut()
            .insert("api-subscription-key", key.unwrap_or(&self.key).parse()?);

        let start = Instant::now();
        let mut log = Vec::new();
        match tokio_tungstenite::connect_async(request).await {
            Err(WsError::Http(response)) => {
                let body = response.body().as_deref().unwrap_or_default();
                log.push(json!({
                    "from": "server", "handshake": response.status().as_u16(),
                    "body": parse(&String::from_utf8_lossy(body)),
                }));
            }
            Err(error) => return Err(error).with_context(|| format!("could not connect: {name}")),
            Ok((socket, response)) => {
                log.push(json!({"from": "server", "handshake": response.status().as_u16()}));
                let (mut sink, mut stream) = socket.split();
                let (sender, mut sent) = tokio::sync::mpsc::unbounded_channel();
                let send = async {
                    'steps: for step in steps {
                        match step {
                            Step::Wait(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                            Step::Send(value) => {
                                let mut shown = value.clone();
                                redact(&mut shown);
                                sender.send(json!({
                                    "from": "client", "ms": start.elapsed().as_millis() as u64,
                                    "message": shown,
                                }))?;
                                if sink.send(Message::text(value.to_string())).await.is_err() {
                                    break;
                                }
                            }
                            Step::Speak(clip, wrap) => {
                                sender.send(json!({
                                    "from": "client", "ms": start.elapsed().as_millis() as u64,
                                    "speak": clip, "shape": wrap("<audio>"),
                                }))?;
                                for chunk in spoken(clip)?.chunks(CHUNK) {
                                    let message = wrap(&BASE64_STANDARD.encode(chunk)).to_string();
                                    if sink.send(Message::text(message)).await.is_err() {
                                        break 'steps;
                                    }
                                    tokio::time::sleep(CHUNK_PAUSE).await;
                                }
                            }
                            Step::SpeakRaw(clip) => {
                                sender.send(json!({
                                    "from": "client", "ms": start.elapsed().as_millis() as u64,
                                    "speak": clip, "shape": "<binary>",
                                }))?;
                                for chunk in spoken(clip)?.chunks(CHUNK) {
                                    let message = Message::binary(chunk.to_vec());
                                    if sink.send(message).await.is_err() {
                                        break 'steps;
                                    }
                                    tokio::time::sleep(CHUNK_PAUSE).await;
                                }
                            }
                        }
                    }
                    drop(sender);
                    anyhow::Ok(sink)
                };
                let mut received = Vec::new();
                let receive = async {
                    while let Ok(Some(message)) =
                        tokio::time::timeout(Duration::from_secs(8), stream.next()).await
                    {
                        let ms = start.elapsed().as_millis() as u64;
                        match message {
                            Ok(Message::Text(text)) => received
                                .push(json!({"from": "server", "ms": ms, "message": parse(&text)})),
                            Ok(Message::Close(frame)) => {
                                received.push(json!({
                                    "from": "server", "ms": ms,
                                    "close": frame.as_ref().map(|frame| u16::from(frame.code)),
                                    "reason": frame.map(|frame| frame.reason.to_string()),
                                }));
                                break;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                received.push(json!({
                                    "from": "server", "ms": ms, "dropped": error.to_string(),
                                }));
                                break;
                            }
                        }
                    }
                };
                let (sink, ()) = tokio::join!(send, receive);
                if let Ok(mut sink) = sink {
                    sink.close().await.ok();
                }
                while let Ok(entry) = sent.try_recv() {
                    log.push(entry);
                }
                log.append(&mut received);
                log.sort_by_key(|entry| entry["ms"].as_u64().unwrap_or(0));
            }
        }
        println!("{} events {name}", log.len());
        save(&file, &json!({"path": path, "events": log}))?;
        tokio::time::sleep(PAUSE).await;
        Ok(())
    }

    async fn audio(&self) -> Result<()> {
        for (name, language, text) in CLIPS {
            let file = fixture(&format!("audio/{name}.wav"));
            if file.exists() {
                continue;
            }
            let body = json!({
                "text": text, "language_code": language, "model": dobara::sarvam::TTS_MODEL,
                "speech_sample_rate": 16000,
            });
            let response: Value = self
                .http
                .post(format!("{REST}/text-to-speech"))
                .header("api-subscription-key", &self.key)
                .json(&body)
                .send()
                .await?
                .json()
                .await?;
            let audio = response["audios"][0]
                .as_str()
                .with_context(|| format!("no audio for {name}: {response}"))?;
            std::fs::create_dir_all("fixtures/audio")?;
            std::fs::write(&file, BASE64_STANDARD.decode(audio)?)?;
            println!("audio {name}");
            tokio::time::sleep(PAUSE).await;
        }
        Ok(())
    }

    async fn chat(&self) -> Result<()> {
        let ask = |model: &str| {
            json!({
                "model": model, "max_tokens": 16,
                "messages": [{"role": "user", "content": "Reply with one word: namaste"}],
            })
        };
        let models = [
            "sarvam-105b",
            "glm5.3",
            "deepseekv4.1-flash-1017",
            "deepseekv4.1-flash-1214",
            "gemma4",
            "qwen38-27b",
        ];
        for model in models {
            for version in ["v1", "v2"] {
                let path = format!("/{version}/chat/completions");
                self.rest(&format!("chat/{version}-{model}"), &path, ask(model))
                    .await?;
            }
            for effort in ["none", "low", "medium", "high"] {
                let mut body = ask(model);
                body["reasoning_effort"] = json!(effort);
                self.rest(
                    &format!("chat/v2-{model}-{effort}"),
                    "/v2/chat/completions",
                    body,
                )
                .await?;
            }
        }
        let mut body = ask("sarvam-105b");
        body["stream"] = json!(true);
        body["reasoning_effort"] = json!("none");
        self.rest("chat/stream", "/v2/chat/completions", body)
            .await?;
        self.rest(
            "chat/unknown-model",
            "/v2/chat/completions",
            ask("no-such-model"),
        )
        .await
    }

    async fn rest_speech(&self) -> Result<()> {
        let hindi = [("model", "saaras:v4"), ("language_code", "hi-IN")];
        self.transcribe("stt/hindi", "hi", &hindi).await?;
        self.transcribe(
            "stt/detect",
            "ta",
            &[("model", "saaras:v4"), ("language_code", "unknown")],
        )
        .await?;
        for code in ["od-IN", "or-IN"] {
            let fields = [("model", "saaras:v4"), ("language_code", code)];
            self.transcribe(&format!("stt/{code}"), "od", &fields)
                .await?;
        }
        for (name, terms) in [
            ("json", r#"["Vikas","Sarvam"]"#),
            ("commas", "Vikas,Sarvam"),
            ("null", "null"),
        ] {
            let fields = [hindi[0], hindi[1], ("keyterms", terms)];
            self.transcribe(&format!("stt/keyterms-{name}"), "hi", &fields)
                .await?;
        }
        self.transcribe("stt/bad-model", "hi", &[("model", "no-such-model")])
            .await?;
        for (name, model) in [("old-saarika", "saarika:v2.5"), ("v3", "saaras:v3")] {
            let fields = [("model", model), hindi[1]];
            self.transcribe(&format!("stt/{name}"), "hi", &fields)
                .await?;
        }
        for (name, change) in [
            ("ok", json!({})),
            ("or-IN", json!({"language_code": "or-IN"})),
            ("bad-speaker", json!({"speaker": "nobody"})),
            ("old-v2", json!({"model": "bulbul:v2"})),
            (
                "old-v2-anushka",
                json!({"model": "bulbul:v2", "speaker": "anushka"}),
            ),
            ("v3", json!({"model": "bulbul:v3"})),
        ] {
            let mut body = json!({
                "text": "नमस्ते", "language_code": "hi-IN", "model": dobara::sarvam::TTS_MODEL,
            });
            for (field, value) in change.as_object().context("not an object")? {
                body[field] = value.clone();
            }
            self.rest(&format!("tts/{name}"), "/text-to-speech", body)
                .await?;
        }
        let bad_key = self
            .http
            .post(format!("{REST}/text-to-speech"))
            .header("api-subscription-key", "not-a-key")
            .json(&json!({"text": "hi", "language_code": "en-IN"}));
        self.save_rest("tts/bad-key", "/text-to-speech", json!({}), bad_key)
            .await
    }

    async fn realtime(&self) -> Result<()> {
        fn audio(data: &str) -> Value {
            json!({"event": "audio_input", "audio": data})
        }
        let end = || Step::Send(json!({"event": "end"}));
        let path = |query: &str| format!("/speech-to-text-realtime/ws?{query}");
        for (name, clip, query) in [
            ("hindi", "hi", "language_code=hi-IN&return_timestamps=true"),
            ("detect", "ta", "language_code=auto"),
            ("or-IN", "od", "language_code=or-IN"),
            ("od-IN", "od", "language_code=od-IN"),
            (
                "keyterms-json",
                "hi",
                "language_code=hi-IN&keyterms=%5B%22Vikas%22%2C%22Sarvam%22%5D",
            ),
            (
                "keyterms-commas",
                "hi",
                "language_code=hi-IN&keyterms=Vikas%2CSarvam",
            ),
            ("bad-rate", "hi", "language_code=hi-IN&sample_rate=44100"),
        ] {
            let steps = vec![Step::Speak(clip, audio), Step::Wait(1500), end()];
            self.socket(&format!("realtime/{name}"), &path(query), None, steps)
                .await?;
        }
        self.socket(
            "realtime/binary",
            &path("language_code=hi-IN"),
            None,
            vec![Step::SpeakRaw("hi"), Step::Wait(1500), end()],
        )
        .await?;
        self.socket(
            "realtime/bad-message",
            &path("language_code=hi-IN"),
            None,
            vec![
                Step::Send(json!({"event": "nonsense"})),
                Step::Wait(1000),
                end(),
            ],
        )
        .await?;
        self.socket(
            "realtime/bad-key",
            &path("language_code=hi-IN"),
            Some("not-a-key"),
            vec![Step::Wait(500), end()],
        )
        .await
    }

    async fn legacy(&self) -> Result<()> {
        fn audio(data: &str) -> Value {
            json!({"audio": {"data": data, "sample_rate": 16000, "encoding": "audio/wav"}})
        }
        fn wrong_rate(data: &str) -> Value {
            json!({"audio": {"data": data, "sample_rate": 8000, "encoding": "audio/wav"}})
        }
        let base = "model=saaras:v4&input_audio_codec=pcm_s16le&vad_signals=true&flush_signal=true";
        let path = |query: &str| format!("/speech-to-text/ws?{base}&{query}");
        let flush = || Step::Send(json!({"type": "flush"}));
        for (name, clip, query) in [
            ("hindi", "hi", "language-code=hi-IN"),
            ("detect", "ta", "language-code=unknown"),
            ("od-IN", "od", "language-code=od-IN"),
            ("or-IN", "od", "language-code=or-IN"),
            ("underscore", "ta", "language_code=ta-IN"),
        ] {
            let steps = vec![Step::Speak(clip, audio), flush(), Step::Wait(1500)];
            self.socket(&format!("legacy/{name}"), &path(query), None, steps)
                .await?;
        }
        self.socket(
            "legacy/wrong-rate",
            &path("language-code=hi-IN"),
            None,
            vec![Step::Speak("hi", wrong_rate), flush()],
        )
        .await?;
        self.socket(
            "legacy/bad-key",
            &path("language-code=hi-IN"),
            Some("not-a-key"),
            vec![],
        )
        .await
    }

    async fn tts(&self) -> Result<()> {
        let path = "/text-to-speech/ws?model=bulbul:v4-flash&send_completion_event=true";
        let config = |language: &str, speaker: Option<&str>| {
            let mut data = json!({
                "language_code": language, "output_audio_codec": "linear16",
                "speech_sample_rate": 16000,
            });
            if let Some(speaker) = speaker {
                data["speaker"] = json!(speaker);
            }
            Step::Send(json!({"type": "config", "data": data}))
        };
        let text = || Step::Send(json!({"type": "text", "data": {"text": "नमस्ते, आप कैसे हैं?"}}));
        let flush = || Step::Send(json!({"type": "flush"}));
        for (name, steps) in [
            ("ok", vec![config("hi-IN", None), text(), flush()]),
            (
                "target-language",
                vec![
                    Step::Send(json!({"type": "config", "data": {
                        "target_language_code": "hi-IN", "output_audio_codec": "linear16",
                    }})),
                    text(),
                    flush(),
                ],
            ),
            ("no-config", vec![text(), flush()]),
            ("or-IN", vec![config("or-IN", None), text(), flush()]),
            (
                "bad-speaker",
                vec![config("hi-IN", Some("nobody")), text(), flush()],
            ),
        ] {
            self.socket(&format!("tts/{name}"), path, None, steps)
                .await?;
        }
        self.socket(
            "tts/old-v2",
            "/text-to-speech/ws?model=bulbul:v2&send_completion_event=true",
            None,
            vec![config("hi-IN", Some("anushka")), text(), flush()],
        )
        .await?;
        self.socket("tts/bad-key", path, Some("not-a-key"), vec![])
            .await
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let recorder = Recorder {
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?,
        key: std::env::var("SARVAM_API_KEY").context("SARVAM_API_KEY is not set")?,
    };
    let group = std::env::args().nth(1).unwrap_or_default();
    match group.as_str() {
        "audio" => recorder.audio().await,
        "chat" => recorder.chat().await,
        "rest" => recorder.rest_speech().await,
        "realtime" => recorder.realtime().await,
        "legacy" => recorder.legacy().await,
        "tts" => recorder.tts().await,
        _ => bail!("choose a group: audio, chat, rest, realtime, legacy or tts"),
    }
}
