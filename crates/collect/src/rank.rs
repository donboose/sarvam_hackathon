use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

use anyhow::ensure;
use serde::{Deserialize, Serialize};

use crate::{
    ask::{Question, Questions, Source},
    collect::State,
    config::Integration,
    github::GitHub,
    models::{self, Job, Models, Noul},
    store,
};

/// About 27,000 tokens, which leaves room for a question under the 32,768 limit.
const MAX_PART: usize = 95_000;
const APPLIES: f64 = 0.5;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Suspects {
    pub generated_at: String,
    pub model: String,
    pub integrations: Vec<Scanned>,
    pub suspects: Vec<Suspect>,
    pub controls: Vec<Control>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Scanned {
    pub id: String,
    pub repo: String,
    pub commit: String,
    pub parts: usize,
    /// Questions that don't apply, because no part does what they are about.
    pub not_applicable: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Suspect {
    pub integration: String,
    pub question: String,
    #[serde(flatten)]
    pub hit: Hit,
}

/// The integration a fix came from. `before` should be high and `after` low.
#[derive(Debug, Deserialize, Serialize)]
pub struct Control {
    pub question: String,
    pub integration: String,
    pub fix: String,
    pub state: State,
    pub before: Option<Hit>,
    pub after: Option<Hit>,
    /// The same question about this integration's other files.
    pub elsewhere: Option<Hit>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Hit {
    pub probability: f64,
    pub path: String,
    pub lines: (usize, usize),
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    path: String,
    first: usize,
    total: usize,
    text: String,
}

/// One piece of source, what to ask about it, and which scan it belongs to.
struct Task {
    scan: usize,
    part: Part,
    asked: BTreeMap<String, Noul>,
}

struct Answered {
    scan: usize,
    part: Part,
    answers: BTreeMap<String, f64>,
}

pub async fn run(
    github: &GitHub,
    models: &Models,
    integrations: &[Integration],
    questions: &Questions,
    dry_run: bool,
    path: &Path,
) -> anyhow::Result<Suspects> {
    let questions = &questions.questions;
    ensure!(!questions.is_empty(), "no questions: run `ask` first");

    // First find which questions each file is relevant to, which costs little.
    let gates: BTreeMap<_, _> = questions.iter().map(|q| (q.id.clone(), gate(q))).collect();
    let mut tasks = Vec::new();
    for (scan, integration) in integrations.iter().enumerate() {
        let parts = main_parts(github, integration).await?;
        ensure!(
            !parts.is_empty(),
            "{}: no source files found",
            integration.id
        );
        tasks.extend(parts.into_iter().map(|part| Task {
            scan,
            part,
            asked: gates.clone(),
        }));
    }
    let what = format!(
        "match {} questions to {} parts",
        questions.len(),
        tasks.len()
    );
    models.allow(&what, estimate(models, &tasks))?;
    if dry_run {
        return Ok(Suspects::default());
    }
    let relevant = answer(models, tasks).await?;

    let mut tasks = Vec::new();
    let mut part_counts = vec![0; integrations.len()];
    for Answered {
        scan,
        part,
        answers,
    } in relevant
    {
        part_counts[scan] += 1;
        let integration = &integrations[scan];
        let asked: BTreeMap<_, _> = questions
            .iter()
            .filter(|q| answers[&q.id] >= APPLIES || fixed_in(q, integration, &part.path))
            .map(|q| (q.id.clone(), noul(q)))
            .collect();
        if !asked.is_empty() {
            tasks.push(Task { scan, part, asked });
        }
    }
    // Scans after the integrations are the files of one merged fix, just before it.
    let mut befores = Vec::new();
    for question in questions {
        for source in &question.sources {
            let Some(integration) = integrations.iter().find(|i| i.id == source.integration) else {
                continue;
            };
            let scan = integrations.len() + befores.len();
            let found = before(github, integration, source).await?;
            let (commit, parts) = found.unwrap_or_default();
            tasks.extend(parts.into_iter().map(|part| Task {
                scan,
                part,
                asked: BTreeMap::from([(question.id.clone(), noul(question))]),
            }));
            befores.push((question, source, commit));
        }
    }
    let what = format!("ask about {} relevant parts", tasks.len());
    models.allow(&what, estimate(models, &tasks))?;
    let answered = answer(models, tasks).await?;

    let mut result = Suspects {
        generated_at: store::now(),
        model: models::PRISM.to_owned(),
        ..Suspects::default()
    };
    for (scan, integration) in integrations.iter().enumerate() {
        let mut not_applicable = Vec::new();
        for question in questions {
            if question
                .sources
                .iter()
                .any(|source| source.integration == integration.id)
            {
                continue;
            }
            let in_scan = |answer: &Answered| answer.scan == scan;
            match best(
                integration,
                &integration.commit,
                question,
                &answered,
                in_scan,
            ) {
                Some(hit) => result.suspects.push(Suspect {
                    integration: integration.id.clone(),
                    question: question.id.clone(),
                    hit,
                }),
                None => not_applicable.push(question.id.clone()),
            }
        }
        result.integrations.push(Scanned {
            id: integration.id.clone(),
            repo: integration.repo.clone(),
            commit: integration.commit.clone(),
            parts: part_counts[scan],
            not_applicable,
        });
    }
    for (index, (question, source, commit)) in befores.into_iter().enumerate() {
        let Some(main) = integrations.iter().position(|i| i.id == source.integration) else {
            continue;
        };
        let integration = &integrations[main];
        let changed: HashSet<&str> = source.files.iter().map(String::as_str).collect();
        let on_main = |in_changed: bool| {
            best(
                integration,
                &integration.commit,
                question,
                &answered,
                |answer| {
                    answer.scan == main && changed.contains(answer.part.path.as_str()) == in_changed
                },
            )
        };
        let (before, after) = match source.state {
            State::Open => (on_main(true), None),
            State::Merged => {
                let before = best(integration, &commit, question, &answered, |answer| {
                    answer.scan == integrations.len() + index
                });
                (before, on_main(true))
            }
        };
        result.controls.push(Control {
            question: question.id.clone(),
            integration: integration.id.clone(),
            fix: source.url.clone(),
            state: source.state,
            before,
            after,
            elsewhere: on_main(false),
        });
    }
    result
        .suspects
        .sort_by(|a, b| b.hit.probability.total_cmp(&a.hit.probability));
    store::write_rows(path, &result)?;
    Ok(result)
}

fn fixed_in(question: &Question, integration: &Integration, path: &str) -> bool {
    question.sources.iter().any(|source| {
        source.integration == integration.id && source.files.iter().any(|file| file == path)
    })
}

async fn main_parts(github: &GitHub, integration: &Integration) -> anyhow::Result<Vec<Part>> {
    let (repo, commit) = (&integration.repo, &integration.commit);
    let mut parts = Vec::new();
    for path in github.paths(repo, commit).await? {
        if integration.is_source(&path)
            && let Some(text) = github.file(repo, commit, &path).await?
        {
            parts.extend(split(&path, &text, MAX_PART));
        }
    }
    Ok(parts)
}

/// The files a merged fix changed, as they were just before it.
async fn before(
    github: &GitHub,
    integration: &Integration,
    source: &Source,
) -> anyhow::Result<Option<(String, Vec<Part>)>> {
    let commit = match (source.state, &source.merge_commit) {
        // The bug is still on the main branch, which is read anyway.
        (State::Open, _) => None,
        (State::Merged, Some(merge)) => github.parent(&source.repo, merge).await?,
        (State::Merged, None) => None,
    };
    let Some(commit) = commit else {
        return Ok(None);
    };
    let mut parts = Vec::new();
    for path in source
        .files
        .iter()
        .filter(|path| integration.is_source(path))
    {
        if let Some(text) = github.file(&source.repo, &commit, path).await? {
            parts.extend(split(path, &text, MAX_PART));
        }
    }
    Ok((!parts.is_empty()).then_some((commit, parts)))
}

fn estimate(models: &Models, tasks: &[Task]) -> f64 {
    models.estimate_jobs(&tasks.iter().map(job).collect::<Vec<_>>())
}

/// Asks about every part, halving any that turn out to be over the token limit.
async fn answer(models: &Models, mut tasks: Vec<Task>) -> anyhow::Result<Vec<Answered>> {
    let mut done = Vec::new();
    while !tasks.is_empty() {
        let jobs: Vec<Job> = tasks.iter().map(job).collect();
        let replies = models.decide_all(&jobs).await?;
        let mut smaller = Vec::new();
        for (Task { scan, part, asked }, reply) in tasks.into_iter().zip(replies) {
            if let Some(answers) = reply {
                done.push(Answered {
                    scan,
                    part,
                    answers,
                });
                continue;
            }
            let halves = divide(&part, part.text.len() / 2 + 1);
            ensure!(
                halves.len() > 1,
                "{} has a line that is too long",
                part.path
            );
            smaller.extend(halves.into_iter().map(|part| Task {
                scan,
                part,
                asked: asked.clone(),
            }));
        }
        tasks = smaller;
    }
    Ok(done)
}

fn best(
    integration: &Integration,
    commit: &str,
    question: &Question,
    answered: &[Answered],
    wanted: impl Fn(&Answered) -> bool,
) -> Option<Hit> {
    let (part, probability) = answered
        .iter()
        .filter(|answer| wanted(answer))
        .filter_map(|answer| Some((&answer.part, *answer.answers.get(&question.id)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let lines = (
        part.first,
        part.first + part.text.lines().count().max(1) - 1,
    );
    let mut url = integration.blob_url(commit, &part.path);
    if lines != (1, part.total) {
        url += &format!("#L{}-L{}", lines.0, lines.1);
    }
    Some(Hit {
        probability,
        path: part.path.clone(),
        lines,
        url,
    })
}

fn gate(question: &Question) -> Noul {
    Noul::new(
        &question.applies,
        "This file contains the code that does it.",
        "This file does something else, or only defines names, lists or settings.",
    )
}

fn noul(question: &Question) -> Noul {
    Noul::new(&question.question, &question.yes, &question.no)
}

fn job(task: &Task) -> Job {
    let part = &task.part;
    let last = part.first + part.text.lines().count().max(1) - 1;
    let state = format!(
        "Source file {} (lines {} to {last} of {}):\n\n{}",
        part.path, part.first, part.total, part.text
    );
    Job {
        state,
        questions: task.asked.clone(),
    }
}

fn split(path: &str, text: &str, max: usize) -> Vec<Part> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let whole = Part {
        path: path.to_owned(),
        first: 1,
        total: text.lines().count(),
        text: text.to_owned(),
    };
    divide(&whole, max)
}

/// Cuts at the last top-level line in the final 40% of each part, or else at any line.
fn divide(part: &Part, max: usize) -> Vec<Part> {
    let mut parts = Vec::new();
    let (mut rest, mut first) = (part.text.as_str(), part.first);
    while rest.len() > max {
        let (mut line_cut, mut block_cut, mut position) = (0, 0, 0);
        for line in rest.split_inclusive('\n') {
            if position > max {
                break;
            }
            line_cut = position;
            if position > max * 3 / 5 && line.starts_with(|c: char| c.is_alphabetic() || c == '@') {
                block_cut = position;
            }
            position += line.len();
        }
        let cut = if block_cut > 0 { block_cut } else { line_cut };
        if cut == 0 {
            break;
        }
        let (head, tail) = rest.split_at(cut);
        parts.push(Part {
            first,
            text: head.to_owned(),
            ..part.clone()
        });
        first += head.lines().count();
        rest = tail;
    }
    parts.push(Part {
        first,
        text: rest.to_owned(),
        ..part.clone()
    });
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_at_top_level_lines_and_loses_nothing() {
        let block = "def f():\n    a = 1\n    b = 2\n\n";
        let text = block.repeat(50);
        let parts = split("a.py", &text, 300);
        assert!(parts.len() > 4);
        assert_eq!(
            parts.iter().map(|p| p.text.as_str()).collect::<String>(),
            text
        );
        let mut line = 1;
        for part in &parts {
            assert!(part.text.len() <= 300);
            assert!(part.text.starts_with("def f"));
            assert_eq!(part.first, line);
            line += part.text.lines().count();
        }
        assert_eq!(split("a.py", "x = 1\n", 300).len(), 1);
        assert!(split("a.py", " \n", 300).is_empty());
        assert_eq!(split("a.json", &"x".repeat(500), 300).len(), 1);
    }
}
