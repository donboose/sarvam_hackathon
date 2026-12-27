use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

use crate::{ask::Questions, rank::Suspects, store};

const THRESHOLDS: [f64; 7] = [0.3, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95];

#[derive(Deserialize)]
struct Latest {
    results: Vec<TestResult>,
}

#[derive(Deserialize)]
struct TestResult {
    integration: String,
    check: String,
    target: String,
    state: String,
}

#[derive(Debug, Serialize)]
pub struct Score {
    pub generated_at: String,
    pub thresholds: Vec<Row>,
    pub pairs: Vec<Pair>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Row {
    pub threshold: f64,
    pub real: usize,
    pub false_alarms: usize,
    pub missed: usize,
    pub precision: Option<f64>,
    pub recall: Option<f64>,
}

/// One integration and check: Prism's highest probability next to what the tests found.
#[derive(Debug, PartialEq, Serialize)]
pub struct Pair {
    pub integration: String,
    pub check: String,
    pub probability: f64,
    pub question: String,
    pub broken: bool,
}

pub fn run(
    results: &Path,
    suspects: &Suspects,
    questions: &Questions,
    path: &Path,
) -> anyhow::Result<Option<Score>> {
    let Some(latest) = store::read::<Latest>(results)? else {
        return Ok(None);
    };
    let pairs = pairs(&latest.results, suspects, questions);
    let score = Score {
        generated_at: store::now(),
        thresholds: THRESHOLDS
            .iter()
            .map(|threshold| row(*threshold, &pairs))
            .collect(),
        pairs,
    };
    store::write_rows(path, &score)?;
    Ok(Some(score))
}

/// Only pairs that were both ranked and tested count. Missing features, differences by design and
/// untested squares are neither real bugs nor false alarms.
fn pairs(results: &[TestResult], suspects: &Suspects, questions: &Questions) -> Vec<Pair> {
    let checks: BTreeMap<&str, &str> = questions
        .questions
        .iter()
        .filter_map(|q| Some((q.id.as_str(), q.category.check()?)))
        .collect();
    let mut top: BTreeMap<(&str, &str), (f64, &str)> = BTreeMap::new();
    for suspect in &suspects.suspects {
        let Some(check) = checks.get(suspect.question.as_str()) else {
            continue;
        };
        let best = top
            .entry((&suspect.integration, check))
            .or_insert((-1.0, ""));
        if suspect.hit.probability > best.0 {
            *best = (suspect.hit.probability, &suspect.question);
        }
    }
    let tested = |integration: &str, check: &str, target: &str| -> Option<bool> {
        let mut verdict = None;
        for result in results {
            if (
                result.integration.as_str(),
                result.check.as_str(),
                result.target.as_str(),
            ) == (integration, check, target)
            {
                match result.state.as_str() {
                    "broken" => verdict = Some(true),
                    "works" => verdict = verdict.or(Some(false)),
                    _ => {}
                }
            }
        }
        verdict
    };
    top.into_iter()
        .filter_map(|((integration, check), (probability, question))| {
            Some(Pair {
                integration: integration.to_owned(),
                check: check.to_owned(),
                probability,
                question: question.to_owned(),
                // Suspects come from the main branch, so only its results are comparable.
                broken: tested(integration, check, "main")?,
            })
        })
        .collect()
}

fn row(threshold: f64, pairs: &[Pair]) -> Row {
    let count = |flagged: bool, broken: bool| {
        pairs
            .iter()
            .filter(|p| (p.probability >= threshold) == flagged && p.broken == broken)
            .count()
    };
    let (real, false_alarms, missed) = (count(true, true), count(true, false), count(false, true));
    let share = |total: usize| (total > 0).then_some(real as f64 / total as f64);
    Row {
        threshold,
        real,
        false_alarms,
        missed,
        precision: share(real + false_alarms),
        recall: share(real + missed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_real_bugs_and_false_alarms() {
        let pair = |probability, broken| Pair {
            integration: "a".into(),
            check: "errors".into(),
            probability,
            question: "q".into(),
            broken,
        };
        let pairs = [
            pair(0.9, true),
            pair(0.8, false),
            pair(0.4, true),
            pair(0.1, false),
        ];
        let expected = Row {
            threshold: 0.5,
            real: 1,
            false_alarms: 1,
            missed: 1,
            precision: Some(0.5),
            recall: Some(0.5),
        };
        assert_eq!(row(0.5, &pairs), expected);
        assert_eq!(row(0.95, &pairs).precision, None);
    }

    #[test]
    fn pairs_need_a_ranked_and_a_tested_side() {
        let results: Vec<TestResult> = serde_json::from_value(serde_json::json!([
            {"integration": "a", "check": "errors", "target": "main", "state": "works"},
            {"integration": "a", "check": "errors", "target": "main", "state": "broken"},
            {"integration": "a", "check": "errors", "target": "release", "state": "works"},
            {"integration": "b", "check": "errors", "target": "main", "state": "missing"},
            {"integration": "c", "check": "errors", "target": "main", "state": "works"}
        ]))
        .unwrap();
        let suspect = |integration: &str, question: &str, probability: f64| {
            serde_json::json!({"integration": integration, "question": question, "path": "x",
                "probability": probability, "lines": [1, 2], "url": ""})
        };
        let suspects: Suspects = serde_json::from_value(serde_json::json!({
            "generated_at": "", "model": "", "integrations": [], "controls": [],
            "suspects": [suspect("a", "q1", 0.7), suspect("a", "q2", 0.9), suspect("b", "q1", 0.8)]
        }))
        .unwrap();
        let question = |id: &str| {
            serde_json::json!({"id": id, "question": "", "yes": "", "no": "", "applies": "",
                "category": "errors", "api": "chat", "draft_test": "", "sources": []})
        };
        let questions: Questions = serde_json::from_value(serde_json::json!({
            "generated_at": "", "model": "", "rejected": [], "questions": [question("q1"), question("q2")]
        }))
        .unwrap();
        let expected = Pair {
            integration: "a".into(),
            check: "errors".into(),
            probability: 0.9,
            question: "q2".into(),
            broken: true,
        };
        assert_eq!(pairs(&results, &suspects, &questions), [expected]);
    }
}
