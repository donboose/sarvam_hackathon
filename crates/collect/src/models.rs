use std::{
    collections::{BTreeMap, HashSet},
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use anyhow::{Context, bail};
use dobara::sarvam::{ChatRequest, ChatResponse, Message};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{
    StatusCode,
    header::{HeaderMap, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{sync::Notify, time::Instant};

use crate::store;

pub const CHAT: &str = "glm5.3";
pub const PRISM: &str = "sarvam-prism";
/// Rupees per million tokens.
const CHAT_IN: f64 = 126.0;
const CHAT_CACHED: f64 = 20.0;
const CHAT_OUT: f64 = 390.0;
const PRISM_IN: f64 = 4.0;
const CHAT_MAX_TOKENS: u32 = 3000;
/// What one chat reply usually costs in tokens, for estimates only.
const CHAT_USUAL_TOKENS: f64 = 400.0;
/// Bytes per token: the fewest to expect, for limits, and the measured average, for estimates.
const FEWEST_BYTES: f64 = 2.8;
const USUAL_BYTES: f64 = 3.5;
const BATCH: usize = 80;
const PARALLEL: usize = 4;

#[derive(Clone, Debug, Serialize)]
pub struct Noul {
    #[serde(rename = "type")]
    kind: &'static str,
    instructions: String,
}

impl Noul {
    /// The conditions go in the question text because Prism ignores `criteria` on a question that
    /// also has `instructions`: swapping the two criteria returned the same probability (27 Dec 2026).
    pub fn new(question: &str, yes: &str, no: &str) -> Self {
        Self::plain(&format!(
            "{question}\nAnswer yes if: {yes}\nAnswer no if: {no}"
        ))
    }

    pub fn plain(question: &str) -> Self {
        Self {
            kind: "noul",
            instructions: question.to_owned(),
        }
    }
}

/// One text and the yes/no questions to ask about it.
pub struct Job {
    pub state: String,
    pub questions: BTreeMap<String, Noul>,
}

/// `None` means the text is over the model's token limit.
pub type Answers = Option<BTreeMap<String, f64>>;

#[derive(Debug, thiserror::Error)]
#[error("Sarvam returned {status}: {message}")]
struct ApiError {
    status: StatusCode,
    message: String,
}

/// The reply was cut off or empty. Asking again would cost the same and return the cached reply.
#[derive(Debug, thiserror::Error)]
#[error("no full reply (finish reason: {0})")]
pub struct NoReply(String);

#[derive(Default)]
struct Spend {
    spent: f64,
    reserved: f64,
    input: u64,
    output: u64,
    calls: u64,
}

pub struct Models {
    http: reqwest::Client,
    base: String,
    cache: PathBuf,
    ledger: PathBuf,
    max_rupees: f64,
    spend: Mutex<Spend>,
    settled: Notify,
    pace: Duration,
    next_call: tokio::sync::Mutex<Instant>,
}

#[derive(Deserialize)]
struct PrismResponse {
    answers: BTreeMap<String, PrismAnswer>,
}

#[derive(Deserialize)]
struct PrismAnswer {
    noul: f64,
}

impl Models {
    pub fn new(
        key: &str,
        base: &str,
        out: &Path,
        max_rupees: f64,
        pace: Duration,
    ) -> anyhow::Result<Self> {
        let mut key =
            HeaderValue::from_str(key.trim()).context("the Sarvam API key is not valid")?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("api-subscription-key", key);
        Ok(Self {
            http: reqwest::Client::builder()
                .default_headers(headers)
                .timeout(Duration::from_secs(240))
                .build()?,
            base: base.trim_end_matches('/').to_owned(),
            cache: out.join("cache/models"),
            ledger: out.join("usage.jsonl"),
            max_rupees,
            spend: Mutex::default(),
            settled: Notify::new(),
            pace,
            next_call: tokio::sync::Mutex::new(Instant::now()),
        })
    }

    /// Rupees the uncached part of `requests` is likely to cost.
    pub fn estimate_chats(&self, requests: &[Value]) -> f64 {
        let new = requests
            .iter()
            .filter(|request| !self.chat_path(request).exists());
        new.map(|request| {
            rupees(
                CHAT,
                tokens(&request.to_string()) * FEWEST_BYTES / USUAL_BYTES,
                0.0,
                CHAT_USUAL_TOKENS,
            )
        })
        .sum()
    }

    pub fn estimate_jobs(&self, jobs: &[Job]) -> f64 {
        jobs.iter()
            .map(|job| {
                let new = self.unanswered(job);
                let asked: f64 = new.iter().map(|(_, noul)| question_tokens(noul)).sum();
                let states = new.len().div_ceil(BATCH) as f64;
                rupees(PRISM, states * tokens(&job.state) + asked, 0.0, 0.0) * FEWEST_BYTES
                    / USUAL_BYTES
            })
            .sum()
    }

    pub fn allow(&self, what: &str, estimate: f64) -> anyhow::Result<()> {
        let spent = self.spend.lock().unwrap().spent;
        eprintln!(
            "{what}: about ₹{estimate:.2} (limit ₹{:.2}, spent ₹{spent:.4})",
            self.max_rupees
        );
        if spent + estimate > self.max_rupees {
            bail!("this would pass --max-rupees {}", self.max_rupees);
        }
        Ok(())
    }

    pub fn report(&self) -> String {
        let spend = self.spend.lock().unwrap();
        let total: f64 = std::fs::read_to_string(&self.ledger)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok()?["rupees"].as_f64())
            .fold(0.0, |sum, rupees| sum + rupees);
        format!(
            "spent ₹{:.4} in {} calls ({} tokens in, {} out); ₹{total:.4} in all runs",
            spend.spent, spend.calls, spend.input, spend.output
        )
    }

    pub async fn chat(&self, request: &Value) -> anyhow::Result<String> {
        let path = self.chat_path(request);
        let body = match store::read::<Value>(&path)? {
            Some(body) => body,
            None => {
                let input = tokens(&request.to_string());
                let worst = rupees(CHAT, input, 0.0, f64::from(CHAT_MAX_TOKENS));
                let body = self
                    .post("/v2/chat/completions", CHAT, request, worst)
                    .await?;
                store::write(&path, body.to_string().as_bytes())?;
                body
            }
        };
        let response: ChatResponse = serde_json::from_value(body)?;
        let choice = response.choices.into_iter().next().context("no reply")?;
        match choice.message.content {
            Some(text) if choice.finish_reason == "stop" => Ok(text),
            _ => Err(NoReply(choice.finish_reason).into()),
        }
    }

    pub async fn decide_all(&self, jobs: &[Job]) -> anyhow::Result<Vec<Answers>> {
        // Collected first: a closure borrowing `self` inside the stream is not general enough.
        let calls: Vec<_> = jobs.iter().map(|job| self.decide(job)).collect();
        stream::iter(calls).buffered(PARALLEL).try_collect().await
    }

    async fn decide(&self, job: &Job) -> anyhow::Result<Answers> {
        let mut waiting: Vec<Vec<(&String, &Noul)>> = self
            .unanswered(job)
            .chunks(BATCH)
            .map(<[_]>::to_vec)
            .collect();
        while let Some(batch) = waiting.pop() {
            let asked: BTreeMap<_, _> = batch.iter().copied().collect();
            let request = json!({"model": PRISM, "state": job.state, "questions": asked});
            let input = tokens(&job.state)
                + batch
                    .iter()
                    .map(|(_, noul)| question_tokens(noul))
                    .sum::<f64>();
            let worst = rupees(PRISM, input, 0.0, 0.0);
            let body = match self.post("/v2/systemone", PRISM, &request, worst).await {
                Ok(body) => body,
                Err(error) => match error.downcast_ref::<ApiError>() {
                    Some(api)
                        if api.status == StatusCode::UNPROCESSABLE_ENTITY
                            && api.message.contains("token") =>
                    {
                        return Ok(None);
                    }
                    Some(api)
                        if api.status == StatusCode::SERVICE_UNAVAILABLE && batch.len() > 1 =>
                    {
                        let (left, right) = batch.split_at(batch.len() / 2);
                        waiting.extend([left.to_vec(), right.to_vec()]);
                        continue;
                    }
                    _ => return Err(error),
                },
            };
            let response: PrismResponse =
                serde_json::from_value(body).context("unexpected Prism reply")?;
            for (id, noul) in batch {
                let answer = response
                    .answers
                    .get(id)
                    .with_context(|| format!("Prism skipped `{id}`"))?;
                if !(0.0..=1.0).contains(&answer.noul) {
                    bail!("Prism returned {} for `{id}`", answer.noul);
                }
                store::write(
                    &self.answer_path(&job.state, noul),
                    answer.noul.to_string().as_bytes(),
                )?;
            }
        }
        let answers = job.questions.iter().map(|(id, noul)| {
            let saved =
                store::read(&self.answer_path(&job.state, noul))?.context("missing answer")?;
            Ok((id.clone(), saved))
        });
        answers.collect::<anyhow::Result<_>>().map(Some)
    }

    fn unanswered<'a>(&self, job: &'a Job) -> Vec<(&'a String, &'a Noul)> {
        let new = job
            .questions
            .iter()
            .filter(|(_, noul)| !self.answer_path(&job.state, noul).exists());
        new.collect()
    }

    fn answer_path(&self, state: &str, noul: &Noul) -> PathBuf {
        self.cache
            .join(store::hash(&[PRISM, state, &noul.instructions]))
    }

    fn chat_path(&self, request: &Value) -> PathBuf {
        let mut request = request.clone();
        request.sort_all_objects();
        self.cache.join(store::hash(&[CHAT, &request.to_string()]))
    }

    async fn post(
        &self,
        path: &str,
        model: &str,
        body: &Value,
        worst: f64,
    ) -> anyhow::Result<Value> {
        self.reserve(worst).await?;
        let result = self.send(path, body).await;
        let cost = result.as_ref().map(|reply| self.record(model, reply));
        let mut spend = self.spend.lock().unwrap();
        spend.reserved -= worst;
        if let Ok((input, output, rupees)) = cost {
            spend.input += input;
            spend.output += output;
            spend.spent += rupees;
            spend.calls += 1;
        }
        drop(spend);
        self.settled.notify_waiters();
        result
    }

    /// Holds back the most a call can cost, so parallel calls cannot pass the limit together.
    async fn reserve(&self, worst: f64) -> anyhow::Result<()> {
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            {
                let mut spend = self.spend.lock().unwrap();
                if spend.spent + spend.reserved + worst <= self.max_rupees {
                    spend.reserved += worst;
                    return Ok(());
                }
                if spend.reserved < 1e-9 {
                    bail!(
                        "stopped at ₹{:.2}: the next call could pass --max-rupees {}",
                        spend.spent,
                        self.max_rupees
                    );
                }
            }
            settled.await;
        }
    }

    async fn send(&self, path: &str, body: &Value) -> anyhow::Result<Value> {
        let mut attempt = 0;
        loop {
            self.wait_turn().await;
            let error = match self
                .http
                .post(format!("{}{path}", self.base))
                .json(body)
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => {
                    return Ok(response.json().await?);
                }
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().await.unwrap_or_default();
                    let message = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|body| Some(body["error"]["message"].as_str()?.to_owned()))
                        .unwrap_or_else(|| store::clip(&text, 300).to_owned());
                    let error = ApiError { status, message };
                    if !matches!(status.as_u16(), 429 | 500 | 502 | 503) {
                        return Err(error.into());
                    }
                    anyhow::Error::from(error)
                }
                // A request that never connected was not billed. Anything later might have been.
                Err(error) if error.is_connect() => error.into(),
                Err(error) => return Err(error.into()),
            };
            attempt += 1;
            if attempt == 5 {
                return Err(error);
            }
            tokio::time::sleep(self.pace * (4 << attempt)).await;
        }
    }

    async fn wait_turn(&self) {
        let mut next = self.next_call.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + self.pace;
    }

    fn record(&self, model: &str, reply: &Value) -> (u64, u64, f64) {
        let usage = &reply["usage"];
        let count = |names: [&str; 2]| {
            names
                .iter()
                .find_map(|name| usage[*name].as_u64())
                .unwrap_or(0)
        };
        let input = count(["prompt_tokens", "input_tokens"]);
        let output = count(["completion_tokens", "output_tokens"]);
        let cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0)
            .min(input);
        let cost = rupees(model, (input - cached) as f64, cached as f64, output as f64);
        let line = json!({"at": store::now(), "model": model, "input": input, "cached": cached, "output": output, "rupees": cost});
        let saved = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.ledger);
        if let Err(error) = saved.and_then(|mut file| writeln!(file, "{line}")) {
            eprintln!("warning: could not save usage {line}: {error}");
        }
        (input, output, cost)
    }
}

pub fn chat_request(system: &str, user: &str, schema: Value) -> Value {
    let mut request = ChatRequest::new(vec![Message::system(system), Message::user(user)]);
    request.model = CHAT.to_owned();
    request.max_tokens = CHAT_MAX_TOKENS;
    request.reasoning_effort = Some("low".to_owned());
    let mut request = json!(request);
    request["response_format"] = json!({
        "type": "json_schema",
        "json_schema": {"name": "answer", "strict": true, "schema": schema}
    });
    request
}

fn tokens(text: &str) -> f64 {
    text.len() as f64 / FEWEST_BYTES
}

fn question_tokens(noul: &Noul) -> f64 {
    tokens(&json!(noul).to_string()) + 20.0
}

fn rupees(model: &str, input: f64, cached: f64, output: f64) -> f64 {
    let total = if model == PRISM {
        input * PRISM_IN
    } else {
        input * CHAT_IN + cached * CHAT_CACHED + output * CHAT_OUT
    };
    total / 1e6
}

/// Question ids must be unique inside a request.
pub fn unique(id: &str, taken: &mut HashSet<String>) -> String {
    let mut candidate = id.to_owned();
    let mut number = 2;
    while !taken.insert(candidate.clone()) {
        candidate = format!("{id}-{number}");
        number += 1;
    }
    candidate
}
