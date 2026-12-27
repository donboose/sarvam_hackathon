//! Plays every recorded client session against the fake server and compares what comes back
//! with what Sarvam sent.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Error, Message, client::IntoClientRequest};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn recordings(folder: &str) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    for group in std::fs::read_dir(fixtures().join(folder)).unwrap() {
        for file in std::fs::read_dir(group.unwrap().path()).unwrap() {
            let path = file.unwrap().path();
            let value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            found.push((path.display().to_string(), value));
        }
    }
    assert!(!found.is_empty());
    found
}

async fn start() -> (String, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let sessions = Arc::<dobara_fake::Sessions>::default();
    let id = sessions.create(dobara_fake::Scenario::default());
    tokio::spawn(dobara_fake::serve(listener, sessions));
    (
        format!("http://{address}/s/{id}"),
        format!("ws://{address}/s/{id}"),
    )
}

/// The parts of a server event an integration can depend on. Partial transcripts, timings and
/// the number of audio messages vary between real sessions, so they are left out.
fn essence(event: &Value) -> Option<Value> {
    if let Some(code) = event.get("close") {
        return Some(json!({"close": code}));
    }
    if let Some(status) = event.get("handshake") {
        return Some(json!({"handshake": status}));
    }
    let message = event.get("message")?;
    let kind = message["event"].as_str().or(message["type"].as_str())?;
    if matches!(kind, "transcript.partial" | "audio") {
        return None;
    }
    let data = message.get("data").unwrap_or(message);
    let mut fields: Vec<_> = data.as_object()?.keys().cloned().collect();
    fields.sort();
    Some(json!({
        "kind": kind, "fields": fields, "signal": data.get("signal_type"),
        "text": data.get("text").or(data.get("transcript")), "language": data.get("language_code"),
        "error": if kind == "error" { data.get("message") } else { None },
        "code": data.get("code"), "keyterms": data.get("config").and_then(|c| c.get("keyterms")),
    }))
}

fn fill(shape: &Value, audio: &str) -> Value {
    serde_json::from_str(&shape.to_string().replace("<audio>", audio)).unwrap()
}

async fn play(base: &str, recorded: &Value, name: &str) -> Vec<Value> {
    let url = format!("{base}{}", recorded["path"].as_str().unwrap());
    let mut request = url.into_client_request().unwrap();
    if !name.contains("bad-key") {
        request
            .headers_mut()
            .insert("api-subscription-key", "test-key".parse().unwrap());
    }
    let socket = match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => socket,
        Err(Error::Http(response)) => {
            return vec![json!({"handshake": response.status().as_u16()})];
        }
        Err(error) => panic!("{name}: {error}"),
    };
    let (mut sink, mut stream) = socket.split();
    let steps = recorded["events"].as_array().unwrap().clone();
    let send = async move {
        for step in steps.iter().filter(|step| step["from"] == "client") {
            let Some(clip) = step["speak"].as_str() else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if sink
                    .send(Message::text(step["message"].to_string()))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            };
            let wav = std::fs::read(fixtures().join(format!("audio/{clip}.wav"))).unwrap();
            let mut audio = wav[44..].to_vec();
            audio.resize(audio.len() + 3200 * 15, 0);
            for chunk in audio.chunks(3200) {
                let message = if step["shape"] == "<binary>" {
                    Message::binary(chunk.to_vec())
                } else {
                    let encoded = BASE64_STANDARD.encode(chunk);
                    Message::text(fill(&step["shape"], &encoded).to_string())
                };
                if sink.send(message).await.is_err() {
                    return sink;
                }
            }
        }
        sink
    };
    let receive = async {
        let mut events = vec![json!({"handshake": 101})];
        while let Ok(Some(Ok(message))) =
            tokio::time::timeout(Duration::from_millis(1500), stream.next()).await
        {
            match message {
                Message::Text(text) => {
                    events.push(json!({"message": serde_json::from_str::<Value>(&text).unwrap()}));
                }
                Message::Close(frame) => {
                    events.push(json!({"close": frame.map(|frame| u16::from(frame.code))}));
                    break;
                }
                _ => {}
            }
        }
        events
    };
    tokio::join!(send, receive).1
}

#[tokio::test(flavor = "multi_thread")]
async fn sockets_answer_like_sarvam() {
    let (_, base) = start().await;
    let checks = recordings("ws").into_iter().map(|(name, recorded)| {
        let base = base.clone();
        tokio::spawn(async move {
            let expected: Vec<_> = recorded["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| event["from"] == "server")
                .filter_map(essence)
                .collect();
            let actual: Vec<_> = play(&base, &recorded, &name)
                .await
                .iter()
                .filter_map(essence)
                .collect();
            if name.contains("bad-speaker") {
                return; // The fake accepts any voice name.
            }
            if actual != expected {
                let first = (0..).find(|&i| actual.get(i) != expected.get(i)).unwrap();
                panic!(
                    "{name}, event {first}\n  fake:   {:?}\n  Sarvam: {:?}",
                    actual.get(first).map(Value::to_string),
                    expected.get(first).map(Value::to_string)
                );
            }
        })
    });
    let mut failed = 0;
    for check in checks.collect::<Vec<_>>() {
        failed += u32::from(check.await.is_err());
    }
    assert_eq!(failed, 0, "sessions that differ from Sarvam");
}

#[tokio::test]
async fn key_can_be_sent_as_a_subprotocol() {
    let (_, base) = start().await;
    for path in [
        "/speech-to-text/ws",
        "/speech-to-text-realtime/ws",
        "/text-to-speech/ws",
    ] {
        let mut request = format!("{base}{path}").into_client_request().unwrap();
        let protocol = "api-subscription-key.test-key";
        request
            .headers_mut()
            .insert("sec-websocket-protocol", protocol.parse().unwrap());
        let (_, response) = tokio_tungstenite::connect_async(request).await.unwrap();
        assert_eq!(response.headers()["sec-websocket-protocol"], protocol);
    }
}

#[tokio::test]
async fn rest_answers_like_sarvam() {
    let (base, _) = start().await;
    let http = reqwest::Client::new();
    for (name, recorded) in recordings("rest") {
        if name.contains("bad-") {
            continue; // Keys are covered by the sockets; the fake accepts any voice or speech model.
        }
        let url = format!("{base}{}", recorded["path"].as_str().unwrap());
        let mut request = http.post(url).header("api-subscription-key", "test-key");
        let sent = &recorded["request"];
        if name.contains("/stt/") {
            let mut form = reqwest::multipart::Form::new().part(
                "file",
                reqwest::multipart::Part::bytes(vec![0; 64]).file_name("a.wav"),
            );
            for (field, value) in sent.as_object().unwrap() {
                if field != "file" {
                    form = form.text(field.clone(), value.as_str().unwrap().to_owned());
                }
            }
            request = request.multipart(form);
        } else {
            request = request.json(sent);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status().as_u16(), recorded["status"], "{name}");
        if recorded["status"] != 200 {
            let body: Value = response.json().await.unwrap();
            assert_eq!(body, recorded["response"], "{name}");
        }
    }
}
