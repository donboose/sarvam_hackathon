//! Asks Sarvam Prism how likely each suspect is.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};

use crate::managed::Tokens;

const MODEL: &str = "sarvam-prism";
const RUPEES_PER_TOKEN: f64 = 4.0 / 1e6;

/// What one call to Prism took in and gave back, measured here.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Measured {
    pub questions: usize,
    /// Characters of text sent, without the wrapping around them.
    pub read: usize,
    pub scores: usize,
    pub ms: u64,
}

pub struct Ranked {
    pub scores: Vec<f64>,
    pub tokens: Tokens,
    /// Sarvam left its count out, so the tokens are worked out from the text.
    pub guessed: bool,
    pub rupees: f64,
    pub measured: Measured,
}

pub struct Prism {
    http: reqwest::Client,
    base: String,
    key: String,
}

impl Prism {
    pub fn new(base: &str, key: &str) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent("dobara")
                .timeout(Duration::from_secs(30))
                .build()?,
            base: base.trim_end_matches('/').to_owned(),
            key: key.to_owned(),
        })
    }

    /// A number from 0 to 1 for each cause, in order, and what asking took.
    pub async fn rank(&self, symptom: &str, causes: &[String]) -> Result<Ranked> {
        let mut read = 0;
        let questions: BTreeMap<String, Value> = causes
            .iter()
            .enumerate()
            .map(|(at, cause)| {
                let ask = format!(
                    "Proposed cause: {cause}\nAnswer yes if this cause alone would produce exactly what the person describes. \
                     Answer no if they would see something else."
                );
                read += ask.chars().count();
                (format!("s{at}"), json!({"type": "noul", "instructions": ask}))
            })
            .collect();
        let state =
            format!("A person reports a problem with software that uses Sarvam AI:\n{symptom}");
        read += state.chars().count();
        let start = Instant::now();
        let body = json!({"model": MODEL, "state": state, "questions": questions});
        let answer = self
            .http
            .post(format!("{}/v2/systemone", self.base))
            .bearer_auth(&self.key)
            .json(&body)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if !answer.status().is_success() {
            bail!("Prism answered {}", answer.status());
        }
        let answer: Value = answer.json().await?;
        let scores = (0..causes.len())
            .map(|at| {
                let score = answer["answers"][format!("s{at}")]["noul"].as_f64();
                score.filter(|score| (0.0..=1.0).contains(score))
            })
            .collect::<Option<Vec<_>>>()
            .context("Prism skipped a suspect")?;
        let count = |name: &str| answer["usage"][name].as_u64();
        let told = count("input_tokens");
        let tokens = Tokens {
            // English has about 4 characters to a token.
            input: told.unwrap_or(read as u64 / 4),
            cached: 0,
            output: count("output_tokens").unwrap_or_default(),
        };
        Ok(Ranked {
            tokens,
            guessed: told.is_none(),
            rupees: (tokens.input + tokens.output) as f64 * RUPEES_PER_TOKEN,
            measured: Measured {
                questions: causes.len(),
                read,
                scores: scores.len(),
                ms: start.elapsed().as_millis() as u64,
            },
            scores,
        })
    }
}
