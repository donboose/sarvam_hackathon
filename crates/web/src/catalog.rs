//! The tests that may be rerun, read from the published results, and the format of a new result.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use url::Url;

const MAX_FILE: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Test {
    pub integration: String,
    pub check: String,
    #[serde(default)]
    pub variant: Option<String>,
    pub target: String,
}

#[derive(Default)]
pub struct Catalog(HashSet<Test>);

impl Catalog {
    /// A missing file gives an empty catalogue: the site still serves, without reruns.
    pub fn load(path: &Path) -> Result<Self> {
        let size = match std::fs::metadata(path) {
            Ok(meta) => meta.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).context(format!("reading {}", path.display())),
        };
        ensure!(size <= MAX_FILE, "{} is too large", path.display());
        Self::parse(&std::fs::read(path)?).with_context(|| format!("reading {}", path.display()))
    }

    pub fn parse(json: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct File {
            results: Vec<Row>,
        }
        #[derive(Deserialize)]
        struct Row {
            integration: String,
            check: String,
            variant: Option<String>,
            target: String,
            state: String,
        }
        let file: File = serde_json::from_slice(json)?;
        Ok(Self(
            file.results
                .into_iter()
                .filter(|row| row.state != "na")
                .map(|row| Test {
                    integration: row.integration,
                    check: row.check,
                    variant: row.variant,
                    target: row.target,
                })
                .filter(Test::is_plain)
                .collect(),
        ))
    }

    pub fn contains(&self, test: &Test) -> bool {
        self.0.contains(test)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl Test {
    /// The worker builds a script path from these, so they must be plain names.
    fn is_plain(&self) -> bool {
        let plain = |name: &str| {
            (1..=64).contains(&name.len())
                && name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        };
        plain(&self.integration)
            && plain(&self.check)
            && self.variant.as_deref().is_none_or(plain)
            && matches!(self.target.as_str(), "release" | "main")
    }
}

/// One entry of `results/latest.json`, as sent by the worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    integration: String,
    check: String,
    #[serde(default)]
    variant: Option<String>,
    target: String,
    state: State,
    summary: String,
    basis: Basis,
    runs: u32,
    #[serde(default)]
    upstream: Vec<Upstream>,
    #[serde(default)]
    timeline: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Works,
    Broken,
    Missing,
    Differs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Basis {
    Recorded,
    Docs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Upstream {
    kind: UpstreamKind,
    url: String,
    title: String,
    state: UpstreamState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum UpstreamKind {
    Issue,
    Pr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum UpstreamState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    ms: u64,
    who: Who,
    text: String,
    kind: StepKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Who {
    App,
    Integration,
    Sarvam,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StepKind {
    Info,
    Bad,
    Good,
}

impl Entry {
    pub fn is_for(&self, test: &Test) -> bool {
        self.integration == test.integration
            && self.check == test.check
            && self.variant == test.variant
            && self.target == test.target
    }

    pub fn is_valid(&self) -> bool {
        let short = |text: &str, max: usize| text.chars().count() <= max;
        (1..=100).contains(&self.runs)
            && !self.summary.trim().is_empty()
            && short(&self.summary, 1000)
            && self.timeline.len() <= 300
            && self.timeline.iter().all(|step| short(&step.text, 500))
            && self.upstream.len() <= 20
            && self.upstream.iter().all(|link| {
                short(&link.title, 300)
                    && short(&link.url, 500)
                    && Url::parse(&link.url).is_ok_and(|url| url.scheme() == "https")
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn only_listed_plain_tests_are_allowed() {
        let row = |integration: &str, target: &str, state: &str| {
            json!({"integration": integration, "check": "odia", "variant": "tts",
                   "target": target, "state": state, "summary": "x"})
        };
        let file = json!({"generated_at": "x", "results": [
            row("livekit", "release", "broken"),
            row("sdk", "release", "na"),
            row("../../bin", "release", "works"),
            row("livekit", "nightly", "works"),
        ]});
        let catalog = Catalog::parse(file.to_string().as_bytes()).unwrap();
        assert_eq!(catalog.len(), 1);
        let test = |variant: Option<&str>| Test {
            integration: "livekit".into(),
            check: "odia".into(),
            variant: variant.map(Into::into),
            target: "release".into(),
        };
        assert!(catalog.contains(&test(Some("tts"))));
        assert!(!catalog.contains(&test(None)));
        let missing = Catalog::load(Path::new("/nonexistent/x.json")).unwrap();
        assert!(missing.is_empty());
        assert!(Catalog::parse(b"{").is_err());
    }

    #[test]
    fn entries_are_checked() {
        let good = json!({
            "integration": "livekit", "check": "odia", "variant": null, "target": "release",
            "state": "broken", "summary": "Sends the wrong code.", "basis": "recorded", "runs": 3,
            "upstream": [{"kind": "pr", "url": "https://github.com/a/b/pull/1",
                          "title": "Fix", "state": "open"}],
            "timeline": [{"ms": 0, "who": "app", "text": "starts", "kind": "info"}],
        });
        let valid = |value: Value| {
            serde_json::from_value::<Entry>(value).is_ok_and(|entry| entry.is_valid())
        };
        assert!(valid(good.clone()));
        for (pointer, bad) in [
            ("/state", json!("untested")),
            ("/runs", json!(0)),
            ("/runs", json!(-1)),
            ("/summary", json!(" ")),
            ("/summary", json!("x".repeat(1001))),
            ("/upstream/0/url", json!("javascript:alert(1)")),
            ("/upstream/0/url", json!("http://example.com")),
            ("/timeline/0/who", json!("root")),
            ("/timeline/0/text", json!("x".repeat(501))),
            ("/timeline/0", json!({"ms": 0})),
        ] {
            let mut entry = good.clone();
            *entry.pointer_mut(pointer).unwrap() = bad;
            assert!(!valid(entry), "{pointer}");
        }
    }
}
