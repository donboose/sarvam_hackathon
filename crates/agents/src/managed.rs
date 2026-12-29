//! Sarvam's Managed Agents API: create an agent, talk to it, and follow what it does.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout_at};

/// The most that one message may hold is 32,768 bytes.
pub const MAX_TEXT: usize = 32_000;
pub const BASE_URL: &str = "https://chat.sarvamclaw.sarvam.ai";

/// Rupees per million tokens: new input, repeated input, output.
fn price(model: &str) -> (f64, f64, f64) {
    match model {
        "glm5.3" => (126.0, 20.0, 390.0),
        "sarvam-105b" => (10.0, 0.25, 25.0),
        model if model.starts_with("deepseek") => (14.0, 0.25, 55.0),
        // Unknown prices count as the dearest, so a budget is never overshot by surprise.
        _ => (126.0, 126.0, 390.0),
    }
}

/// What a model read and wrote. `cached` is the part of `input` it had read before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

impl Tokens {
    pub fn rupees(self, model: &str) -> f64 {
        let (input, cached, output) = price(model);
        (self.input.saturating_sub(self.cached) as f64 * input
            + self.cached as f64 * cached
            + self.output as f64 * output)
            / 1e6
    }

    pub fn is_none(self) -> bool {
        self == Self::default()
    }

    pub fn add(&mut self, more: Self) {
        self.input += more.input;
        self.cached += more.cached;
        self.output += more.output;
    }

    pub fn minus(self, less: Self) -> Self {
        Self {
            input: self.input.saturating_sub(less.input),
            cached: self.cached.saturating_sub(less.cached),
            output: self.output.saturating_sub(less.output),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Think(String),
    Write(String),
    /// The agent is writing a command.
    ToolTyping,
    ToolInput {
        call: String,
        name: String,
        input: Value,
    },
    ToolDone {
        call: String,
        output: Value,
        failed: bool,
    },
}

/// A command and what the sandbox itself recorded about it.
#[derive(Clone, Debug)]
pub struct Tool {
    pub input: Value,
    pub output: Value,
}

impl Tool {
    pub fn command(&self) -> &str {
        self.input["command"].as_str().unwrap_or_default()
    }

    pub fn stdout(&self) -> &str {
        self.output["stdout"].as_str().unwrap_or_default()
    }
}

#[derive(Debug, Default)]
pub struct Turn {
    pub text: String,
    /// The answer as JSON, when the agent was given a schema.
    pub output: Option<Value>,
    pub tools: Vec<Tool>,
    pub tokens: Tokens,
}

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    #[error("no sign of life for {0} s")]
    Stalled(u64),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<reqwest::Error> for TurnError {
    fn from(error: reqwest::Error) -> Self {
        Self::Other(error.without_url().into())
    }
}

/// How long an agent may be silent.
#[derive(Clone, Copy)]
pub struct Patience {
    pub idle: Duration,
    pub command: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(60),
            command: Duration::from_secs(200),
        }
    }
}

pub struct File {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub agent: String,
    pub id: String,
    pub model: String,
}

pub struct Managed {
    http: reqwest::Client,
    base: String,
    /// Agents already on Sarvam, by a hash of their settings.
    known: Mutex<BTreeMap<String, String>>,
    known_file: PathBuf,
    patience: Patience,
}

impl Managed {
    pub fn new(base: &str, key: &str, known_file: PathBuf, patience: Patience) -> Result<Self> {
        let mut bearer = HeaderValue::try_from(format!("Bearer {key}"))?;
        bearer.set_sensitive(true);
        let headers = HeaderMap::from_iter([
            (reqwest::header::AUTHORIZATION, bearer),
            (
                "x-panja-origin".parse()?,
                HeaderValue::from_static("managed_agents"),
            ),
        ]);
        let known = match std::fs::read(&known_file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => BTreeMap::new(),
        };
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent("dobara")
                .default_headers(headers)
                .connect_timeout(Duration::from_secs(15))
                .build()?,
            base: base.trim_end_matches('/').to_owned(),
            known: Mutex::new(known),
            known_file,
            patience,
        })
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let request = self.http.post(format!("{}{path}", self.base)).json(body);
        let answer = request
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status = answer.status();
        let text = answer.text().await.unwrap_or_default();
        if !status.is_success() {
            let short: String = text.chars().take(400).collect();
            bail!("Sarvam answered {status}: {short}");
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Finds the agent with these settings, or creates and deploys it.
    pub async fn agent(&self, name: &str, instructions: &str, settings: &Value) -> Result<String> {
        let hash = Sha256::digest(format!("{name}\n{instructions}\n{settings}"));
        let hash: String = hash.iter().take(5).map(|b| format!("{b:02x}")).collect();
        let mut known = self.known.lock().await;
        if let Some(id) = known.get(&hash) {
            return Ok(id.clone());
        }
        let body = json!({
            "name": format!("{name}-{hash}"), "instructions": instructions, "settings": settings,
        });
        let created = self.post("/v2/agents", &body).await?;
        let id = created["id"].as_str().context("no agent ID")?.to_owned();
        self.post(
            &format!("/v2/agents/{id}/versions"),
            &json!({"note": "Dobara"}),
        )
        .await?;
        self.post(&format!("/v2/agents/{id}/deploy"), &json!({"version": 1}))
            .await?;
        known.insert(hash, id.clone());
        if let Some(folder) = self.known_file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&self.known_file, serde_json::to_vec_pretty(&*known)?)?;
        Ok(id)
    }

    pub async fn session(&self, agent: &str, model: &str) -> Result<Session> {
        let made = self
            .post("/v1/conversations", &json!({"agentId": agent}))
            .await?;
        Ok(Session {
            agent: agent.to_owned(),
            id: made["id"].as_str().context("no session ID")?.to_owned(),
            model: model.to_owned(),
        })
    }

    pub async fn stop(&self, session: &Session) {
        let path = format!("/v1/conversations/{}/stop", session.id);
        if let Err(error) = self.post(&path, &json!({})).await {
            eprintln!("could not stop an agent: {error}");
        }
    }

    /// Everything a session has used so far, also by turns that were stopped.
    pub async fn used(&self, session: &Session) -> Option<Tokens> {
        let path = format!(
            "/v1/agents/{}/conversations/{}/summary",
            session.agent, session.id
        );
        let request = self.http.get(format!("{}{path}", self.base));
        let answer = request.timeout(Duration::from_secs(5)).send().await.ok()?;
        let answer: Value = answer.error_for_status().ok()?.json().await.ok()?;
        let count = |name: &str| answer["usage"]["tokens"][name].as_u64().unwrap_or(0);
        let used = Tokens {
            input: count("input"),
            cached: count("cacheRead"),
            output: count("output"),
        };
        (!used.is_none()).then_some(used)
    }

    async fn upload(&self, session: &Session, file: &File) -> Result<Value> {
        let size = file.bytes.len();
        let link = json!({
            "conversationId": session.id, "filename": file.name, "mimeType": file.mime,
            "sizeBytes": size,
        });
        let link = self.post("/v1/artifacts/upload-url", &link).await?;
        let url = link["uploadUrl"].as_str().context("no upload address")?;
        // A plain client, because this address must not be sent our key.
        reqwest::Client::new()
            .put(url)
            .header("content-type", file.mime)
            .body(file.bytes.clone())
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)?;
        let hash: String = Sha256::digest(&file.bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let commit = json!({
            "conversationId": session.id, "artifactId": link["artifactId"],
            "storagePath": link["storagePath"], "filename": file.name, "mimeType": file.mime,
            "sizeBytes": size, "sha256Hex": hash,
        });
        self.post("/v1/artifacts/commit", &commit).await?;
        let id = link["artifactId"].as_str().context("no file ID")?;
        Ok(json!({
            "type": "file", "mediaType": file.mime, "filename": file.name,
            "url": format!("artifact://{id}"),
            "providerMetadata": {"custom": {"artifactId": id, "filename": file.name}},
        }))
    }

    /// Sends a message and follows the agent until it finishes, fails or goes silent.
    pub async fn send(
        &self,
        session: &Session,
        text: &str,
        files: &[File],
        mut on_step: impl FnMut(Step) + Send,
    ) -> Result<Turn, TurnError> {
        let mut parts = vec![json!({"type": "text", "text": cut_middle(text, MAX_TEXT)})];
        for file in files {
            parts.push(self.upload(session, file).await?);
        }
        let body = json!({
            "id": session.id, "agentId": session.agent,
            "message": {"id": new_id(), "role": "user", "parts": parts},
        });
        let request = self.http.post(format!("{}/v1/responses", self.base));
        let answer = tokio::time::timeout(self.patience.idle, request.json(&body).send())
            .await
            .map_err(|_| TurnError::Stalled(self.patience.idle.as_secs()))??;
        let status = answer.status();
        if !status.is_success() {
            let text = answer.text().await.unwrap_or_default();
            let short: String = text.chars().take(400).collect();
            return Err(anyhow::anyhow!("Sarvam answered {status}: {short}").into());
        }

        let mut turn = Turn::default();
        let mut reader = Reader::default();
        let mut stream = answer.bytes_stream();
        let mut last_sign = Instant::now();
        loop {
            // Sarvam pings every 15 seconds even when the agent is stuck, so only real events count.
            let limit = if reader.running.is_empty() {
                self.patience.idle
            } else {
                self.patience.command
            };
            let chunk = match timeout_at(last_sign + limit, stream.next()).await {
                Err(_) => return Err(TurnError::Stalled(limit.as_secs())),
                Ok(None) => {
                    return Err(
                        anyhow::anyhow!("the stream ended before the agent finished").into(),
                    );
                }
                Ok(Some(chunk)) => chunk?,
            };
            for event in reader.push(&chunk) {
                last_sign = Instant::now();
                if reader.apply(&event, &mut turn, &mut on_step)? {
                    return Ok(turn);
                }
            }
        }
    }
}

#[derive(Default)]
struct Reader {
    buffer: Vec<u8>,
    /// Commands still being written, as far as they have come: tool name and JSON.
    typing: HashMap<String, (String, String)>,
    running: HashMap<String, Value>,
}

impl Reader {
    fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(data) = line.strip_prefix("data:")
                && let Ok(event) = serde_json::from_str(data.trim())
            {
                events.push(event);
            }
        }
        events
    }

    fn start(&mut self, call: String, name: String, input: Value, on_step: &mut impl FnMut(Step)) {
        self.typing.remove(&call);
        self.running.insert(call.clone(), input.clone());
        on_step(Step::ToolInput { call, name, input });
    }

    /// Returns true when the turn is complete.
    fn apply(
        &mut self,
        event: &Value,
        turn: &mut Turn,
        on_step: &mut impl FnMut(Step),
    ) -> Result<bool> {
        let text = |name: &str| event[name].as_str().unwrap_or_default().to_owned();
        match event["type"].as_str().unwrap_or_default() {
            "reasoning-delta" => on_step(Step::Think(text("delta"))),
            "text-delta" => {
                turn.text.push_str(&text("delta"));
                on_step(Step::Write(text("delta")));
            }
            "tool-input-start" => {
                self.typing
                    .insert(text("toolCallId"), (text("toolName"), String::new()));
                on_step(Step::ToolTyping);
            }
            "tool-input-delta" => {
                let call = text("toolCallId");
                // Sarvam only says that the input is complete after the command has run, so the
                // closing bracket is the sign that it starts.
                if let Some((name, typed)) = self.typing.get_mut(&call) {
                    typed.push_str(&text("inputTextDelta"));
                    if let Ok(input) = serde_json::from_str::<Value>(typed) {
                        let name = std::mem::take(name);
                        self.start(call, name, input, on_step);
                    }
                }
            }
            "tool-input-available" => {
                let call = text("toolCallId");
                if !self.running.contains_key(&call) {
                    self.start(call, text("toolName"), event["input"].clone(), on_step);
                }
            }
            kind @ ("tool-output-available" | "tool-output-error") => {
                let call = text("toolCallId");
                let input = self.running.remove(&call).unwrap_or_default();
                let failed = kind == "tool-output-error";
                let output = event[if failed { "errorText" } else { "output" }].clone();
                turn.tools.push(Tool {
                    input,
                    output: output.clone(),
                });
                on_step(Step::ToolDone {
                    call,
                    output,
                    failed,
                });
            }
            "data-output" => turn.output = Some(event["data"]["output"].clone()),
            "data-approval-request" | "data-clarify-request" => {
                bail!("the agent is waiting for a person")
            }
            "error" => bail!("the agent failed: {}", text("errorText")),
            "data-stopped" => bail!("the agent was stopped"),
            "finish" => {
                let usage = &event["messageMetadata"]["usage"];
                let count = |name: &str| usage[name].as_u64().unwrap_or(0);
                turn.tokens = Tokens {
                    input: count("inputTokens"),
                    cached: count("cachedInputTokens"),
                    output: count("outputTokens"),
                };
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}

pub fn new_id() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("the system has randomness");
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The JSON object in an answer, whether it came as structured output or as text.
pub fn json_answer(turn: &Turn) -> Result<Value> {
    if let Some(output) = turn.output.as_ref().filter(|output| output.is_object()) {
        return Ok(output.clone());
    }
    let (start, end) = (turn.text.find('{'), turn.text.rfind('}'));
    let (Some(start), Some(end)) = (start, end) else {
        bail!("the agent did not answer in the agreed form");
    };
    ensure!(start < end, "the agent did not answer in the agreed form");
    serde_json::from_str(&turn.text[start..=end]).context("the agent's answer is not valid JSON")
}

/// Sarvam refuses longer messages. The start and the end say the most, so the middle goes.
fn cut_middle(text: &str, most: usize) -> String {
    const GAP: &str = "\n[… left out, too long …]\n";
    if text.len() <= most {
        return text.to_owned();
    }
    let half = (most - GAP.len()) / 2;
    let start = text.floor_char_boundary(half);
    let end = text.ceil_char_boundary(text.len() - half);
    format!("{}{GAP}{}", &text[..start], &text[end..])
}

/// Writes facts as JSON of at most this many bytes, by shortening the longest texts in them first.
pub fn fit(facts: &Value, most: usize) -> String {
    let mut facts = facts.clone();
    let mut longest = 8000;
    loop {
        let text = format!("{facts:#}");
        if text.len() <= most || longest < 60 {
            return cut_middle(&text, most);
        }
        shorten(&mut facts, longest);
        longest /= 2;
    }
}

fn shorten(value: &mut Value, most: usize) {
    match value {
        Value::String(text) => *text = cut_middle(text, most),
        Value::Array(all) => all.iter_mut().for_each(|one| shorten(one, most)),
        Value::Object(all) => all.values_mut().for_each(|one| shorten(one, most)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_facts_are_shortened_to_fit() {
        let long = "नमस्ते ".repeat(4000);
        let facts = json!({"short": "kept", "tests": [{"patch": long, "why": "also kept"}, long]});
        let text = fit(&facts, 20_000);
        assert!(text.len() <= 20_000 && text.contains("\"kept\"") && text.contains("also kept"));
        assert!(serde_json::from_str::<Value>(&text).is_ok());
        assert_eq!(fit(&json!({"a": 1}), 100), "{\n  \"a\": 1\n}");
        assert!(cut_middle(&long, MAX_TEXT).len() <= MAX_TEXT);
        // Many small texts cannot be shortened, but nothing too long is sent either.
        assert!(fit(&json!(vec!["x".repeat(40); 2000]), 20_000).len() <= 20_000);
    }
}
