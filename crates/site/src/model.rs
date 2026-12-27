//! `results/latest.json`, checked and arranged into squares.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Results {
    #[serde(default)]
    pub sample: bool,
    pub generated_at: String,
    #[serde(default)]
    pub integrations: Vec<Integration>,
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub results: Vec<Outcome>,
}

#[derive(Deserialize)]
pub struct Integration {
    pub id: String,
    pub name: String,
    pub language: String,
    pub repo: String,
    pub release: String,
    pub main: Option<String>,
}

#[derive(Deserialize)]
pub struct Check {
    pub id: String,
    pub title: String,
    pub question: String,
    pub why: String,
}

#[derive(Deserialize)]
pub struct Outcome {
    pub integration: String,
    pub check: String,
    pub variant: Option<String>,
    pub target: Target,
    pub state: Verdict,
    #[serde(default)]
    pub summary: String,
    pub basis: Basis,
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub upstream: Vec<Upstream>,
    #[serde(default)]
    pub timeline: Vec<Event>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Release,
    Main,
}

/// What one test run found.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Works,
    Broken,
    Missing,
    Differs,
    Na,
    Untested,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    Recorded,
    Docs,
}

#[derive(Deserialize, PartialEq, Eq, Hash)]
pub struct Upstream {
    pub kind: UpstreamKind,
    pub url: String,
    pub title: String,
    pub state: UpstreamState,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum UpstreamKind {
    Issue,
    Pr,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum UpstreamState {
    Open,
    Merged,
    Closed,
}

#[derive(Deserialize, PartialEq, Eq)]
pub struct Event {
    pub ms: u64,
    pub who: Who,
    pub text: String,
    pub kind: Kind,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    App,
    Integration,
    Sarvam,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Info,
    Bad,
    Good,
}

/// What a square shows. Ordered by what a reader most needs to see first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum State {
    Broken,
    Missing,
    Fixed,
    Differs,
    Works,
    Untested,
    Na,
}

impl State {
    pub const ALL: [State; 7] = [
        State::Broken,
        State::Missing,
        State::Fixed,
        State::Differs,
        State::Works,
        State::Untested,
        State::Na,
    ];

    pub fn id(self) -> &'static str {
        match self {
            State::Broken => "broken",
            State::Missing => "missing",
            State::Fixed => "fixed",
            State::Differs => "differs",
            State::Works => "works",
            State::Untested => "untested",
            State::Na => "na",
        }
    }

    /// Combines the two targets. Without a release result, main speaks for the square.
    fn of(release: Option<Verdict>, main: Option<Verdict>) -> State {
        match (release, main) {
            (Some(Verdict::Broken | Verdict::Missing), Some(Verdict::Works)) => State::Fixed,
            (Some(verdict), _) | (None, Some(verdict)) => verdict.into(),
            (None, None) => State::Untested,
        }
    }
}

impl From<Verdict> for State {
    fn from(verdict: Verdict) -> State {
        match verdict {
            Verdict::Works => State::Works,
            Verdict::Broken => State::Broken,
            Verdict::Missing => State::Missing,
            Verdict::Differs => State::Differs,
            Verdict::Na => State::Na,
            Verdict::Untested => State::Untested,
        }
    }
}

/// One variant of a check, or the whole check when it has none.
pub struct Part<'a> {
    pub variant: Option<&'a str>,
    pub state: State,
    pub release: Option<&'a Outcome>,
    pub main: Option<&'a Outcome>,
}

pub struct Square<'a> {
    pub integration: &'a Integration,
    pub check: &'a Check,
    pub state: State,
    /// How many variants share that state, out of those that apply.
    pub count: Option<(usize, usize)>,
    pub parts: Vec<Part<'a>>,
}

impl Results {
    pub fn parse(json: &str) -> Result<Results> {
        let results: Results = serde_json::from_str(json)?;
        results.validate()?;
        Ok(results)
    }

    /// IDs become file names and links, so only plain ones are accepted.
    fn validate(&self) -> Result<()> {
        let mut integrations = HashSet::new();
        for i in &self.integrations {
            ensure!(plain(&i.id), "bad integration id {:?}", i.id);
            ensure!(
                integrations.insert(i.id.as_str()),
                "integration {} appears twice",
                i.id
            );
        }
        let mut checks = HashSet::new();
        for c in &self.checks {
            ensure!(plain(&c.id), "bad check id {:?}", c.id);
            ensure!(checks.insert(c.id.as_str()), "check {} appears twice", c.id);
        }
        let mut seen = HashSet::new();
        for r in &self.results {
            let key = (&r.integration, &r.check, &r.variant, r.target);
            ensure!(
                integrations.contains(r.integration.as_str()),
                "unknown integration in {key:?}"
            );
            ensure!(
                checks.contains(r.check.as_str()),
                "unknown check in {key:?}"
            );
            ensure!(
                r.variant.as_deref().is_none_or(plain),
                "bad variant in {key:?}"
            );
            ensure!(seen.insert(key), "{key:?} appears twice");
            ensure!(
                r.timeline.is_sorted_by_key(|e| e.ms),
                "timeline out of order in {key:?}"
            );
        }
        Ok(())
    }

    /// Every integration and check, row by row.
    pub fn squares(&self) -> Vec<Square<'_>> {
        let mut found: BTreeMap<(&str, &str), Vec<Part>> = BTreeMap::new();
        for r in &self.results {
            let parts = found.entry((&r.integration, &r.check)).or_default();
            let variant = r.variant.as_deref();
            let at = parts
                .iter()
                .position(|p| p.variant == variant)
                .unwrap_or_else(|| {
                    parts.push(Part {
                        variant,
                        state: State::Untested,
                        release: None,
                        main: None,
                    });
                    parts.len() - 1
                });
            match r.target {
                Target::Release => parts[at].release = Some(r),
                Target::Main => parts[at].main = Some(r),
            }
        }
        let mut squares = Vec::new();
        for integration in &self.integrations {
            for check in &self.checks {
                let mut parts = found
                    .remove(&(&integration.id, &check.id))
                    .unwrap_or_default();
                for p in &mut parts {
                    p.state = State::of(p.release.map(|r| r.state), p.main.map(|r| r.state));
                }
                let state = parts
                    .iter()
                    .map(|p| p.state)
                    .min()
                    .unwrap_or(State::Untested);
                let applies = parts.iter().filter(|p| p.state != State::Na).count();
                let same = parts.iter().filter(|p| p.state == state).count();
                let count = (applies > 1).then_some((same, applies));
                squares.push(Square {
                    integration,
                    check,
                    state,
                    count,
                    parts,
                });
            }
        }
        squares
    }
}

fn plain(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && !id.starts_with(['.', '-'])
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The address, only if it is a normal https link.
pub fn https(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let bad = |c: char| c.is_whitespace() || c.is_control() || c == '\\' || c == '@';
    (rest.starts_with(|c: char| c.is_ascii_alphanumeric()) && !rest.contains(bad)).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_needs_a_failing_release_and_a_working_main() {
        use Verdict::*;
        assert_eq!(State::of(Some(Broken), Some(Works)), State::Fixed);
        assert_eq!(State::of(Some(Missing), Some(Works)), State::Fixed);
        assert_eq!(State::of(Some(Broken), Some(Broken)), State::Broken);
        assert_eq!(State::of(Some(Broken), None), State::Broken);
        assert_eq!(State::of(Some(Works), Some(Broken)), State::Works);
        assert_eq!(State::of(Some(Differs), Some(Works)), State::Differs);
        assert_eq!(State::of(None, None), State::Untested);
    }

    #[test]
    fn only_plain_https_links() {
        assert!(https("https://github.com/a/b/pull/1").is_some());
        for bad in [
            "http://a.b",
            "javascript:alert(1)",
            "https://",
            "https://a b",
            "https://a@b",
            " https://a",
        ] {
            assert!(https(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn ids_cannot_leave_their_folder() {
        assert!(plain("glm5.3") && plain("n8n-sarvam_node"));
        for bad in ["", "..", "a/b", ".x", "-x", "a b", "ஆ"] {
            assert!(!plain(bad), "{bad}");
        }
    }
}
