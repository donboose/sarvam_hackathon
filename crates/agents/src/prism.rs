//! Asks Sarvam Prism how likely each suspect is.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const MODEL: &str = "sarvam-prism";
const RUPEES_PER_TOKEN: f64 = 4.0 / 1e6;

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

    /// A number from 0 to 1 for each cause, in order, and what asking cost.
    pub async fn rank(&self, symptom: &str, causes: &[String]) -> Result<(Vec<f64>, f64)> {
        let questions: BTreeMap<String, Value> = causes
            .iter()
            .enumerate()
            .map(|(at, cause)| {
                let ask = format!(
                    "Proposed cause: {cause}\nAnswer yes if this cause alone would produce exactly what the person describes. \
                     Answer no if they would see something else."
                );
                (format!("s{at}"), json!({"type": "noul", "instructions": ask}))
            })
            .collect();
        let state =
            format!("A person reports a problem with software that uses Sarvam AI:\n{symptom}");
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
            .collect::<Option<_>>()
            .context("Prism skipped a suspect")?;
        // About 3 bytes a token, which is on the high side.
        Ok((
            scores,
            body.to_string().len() as f64 / 3.0 * RUPEES_PER_TOKEN,
        ))
    }
}
