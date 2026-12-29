//! What Sarvam says about its own services, on its public status page.

use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

pub const PAGE: &str = "https://status.sarvam.ai";

pub struct Status {
    http: reqwest::Client,
    base: String,
}

impl Status {
    pub fn new(base: &str) -> Result<Self> {
        Ok(Self {
            // An answer must not wait long for this.
            http: reqwest::Client::builder()
                .user_agent("dobara")
                .timeout(Duration::from_secs(6))
                .build()?,
            base: base.trim_end_matches('/').to_owned(),
        })
    }

    /// The services with a problem right now. `known` is false if the page could not be read.
    pub async fn read(&self) -> Value {
        match self.fetch().await {
            Ok(page) => sum(&page).unwrap_or_else(unknown),
            Err(_) => unknown(),
        }
    }

    async fn fetch(&self) -> Result<Value> {
        let address = format!("{}/api/v2/summary.json", self.base);
        let answer = self.http.get(address).send().await?.error_for_status()?;
        Ok(answer.json().await?)
    }
}

fn unknown() -> Value {
    json!({"known": false, "url": PAGE})
}

fn sum(page: &Value) -> Option<Value> {
    let parts = page["components"]
        .as_array()
        .filter(|parts| !parts.is_empty())?;
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let down: Vec<Value> = parts
        .iter()
        .filter(|part| part["status"] != "operational")
        .map(|part| json!({"name": word(&part["name"]), "status": word(&part["status"]).replace('_', " ")}))
        .collect();
    // Old maintenance notices stay on the page, so only what is unsolved or running now counts.
    let maintenance = page["scheduled_maintenances"]
        .as_array()
        .into_iter()
        .flatten();
    let maintenance = maintenance.filter(|one| one["status"] == "in_progress");
    let incidents = page["incidents"].as_array().into_iter().flatten();
    let incidents =
        incidents.filter(|one| !matches!(one["status"].as_str(), Some("resolved" | "postmortem")));
    let notices: Vec<Value> = incidents
        .chain(maintenance)
        .map(|one| {
            let latest = word(&one["incident_updates"][0]["body"]);
            json!({"name": word(&one["name"]), "says": latest.chars().take(600).collect::<String>()})
        })
        .collect();
    let fine = down.is_empty()
        && notices.is_empty()
        && matches!(page["status"]["indicator"].as_str(), Some("none") | None);
    Some(
        json!({"known": true, "fine": fine, "down": down, "notices": notices, "url": PAGE,
        "services": parts.iter().map(|part| word(&part["name"])).collect::<Vec<_>>()}),
    )
}

/// The same in words, for the agents.
pub fn words(status: &Value) -> String {
    if status["known"] != true {
        return "Sarvam's status page could not be read just now.".into();
    }
    if status["fine"] == true {
        return "Sarvam's status page, read just now, reports no problem with any service. Do not spend a look on that. It can lag \
                behind, so it is no proof that everything works."
            .into();
    }
    format!(
        "Sarvam's own status page, read just now, reports problems: {} {}. If a service the person uses is among them and that \
         explains what they see, that is the answer: say so and finish, or plan only what is needed to rule out a second cause. If \
         it is another service, go on as usual.",
        status["down"], status["notices"]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(speech: &str) -> Value {
        json!({"status": {"indicator": if speech == "operational" { "none" } else { "major" }},
            "components": [{"name": "Text To Speech", "status": speech}, {"name": "Login", "status": "operational"}],
            "scheduled_maintenances": [{"name": "April", "status": "scheduled"}]})
    }

    #[test]
    fn only_current_problems_count() {
        let fine = sum(&page("operational")).unwrap();
        assert_eq!(
            (&fine["fine"], &fine["notices"]),
            (&json!(true), &json!([]))
        );
        assert!(words(&fine).contains("no problem"));
        let down = sum(&page("major_outage")).unwrap();
        assert_eq!(down["fine"], false);
        assert_eq!(
            down["down"],
            json!([{"name": "Text To Speech", "status": "major outage"}])
        );
        assert!(words(&down).contains("major outage"));
    }

    #[test]
    fn a_page_without_services_says_nothing() {
        assert_eq!(sum(&json!({})), None);
        assert!(words(&unknown()).contains("could not be read"));
    }
}
