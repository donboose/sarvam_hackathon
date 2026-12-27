use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Works,
    Broken,
    /// The feature isn't offered.
    Missing,
    /// A deliberate choice that callers should know about.
    Differs,
    Na,
    Untested,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Moment {
    pub ms: u64,
    pub who: String,
    pub text: String,
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Outcome {
    pub integration: String,
    pub check: String,
    pub variant: Option<String>,
    pub target: String,
    pub state: State,
    pub summary: String,
    pub basis: String,
    pub runs: u32,
    #[serde(default)]
    pub upstream: Vec<Value>,
    pub timeline: Vec<Moment>,
}

impl Outcome {
    pub fn key(&self) -> (&str, &str, Option<&str>, &str) {
        (
            &self.integration,
            &self.check,
            self.variant.as_deref(),
            &self.target,
        )
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct Report {
    pub generated_at: String,
    pub integrations: Vec<Value>,
    pub checks: Vec<Value>,
    pub results: Vec<Outcome>,
}

impl Report {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        serde_json::from_slice(&std::fs::read(path)?)
            .with_context(|| format!("{} is not a valid report", path.display()))
    }

    /// Replaces outcomes that were just rerun and keeps the rest.
    pub fn merge(&mut self, fresh: Vec<Outcome>) {
        self.results
            .retain(|old| !fresh.iter().any(|new| new.key() == old.key()));
        self.results.extend(fresh);
        self.results.sort_by(|a, b| a.key().cmp(&b.key()));
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let temporary = path.with_extension("json.new");
        std::fs::write(&temporary, serde_json::to_string_pretty(self)? + "\n")?;
        std::fs::rename(temporary, path)?;
        Ok(())
    }
}
