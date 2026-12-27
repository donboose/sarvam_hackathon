use std::{collections::HashMap, path::Path, sync::LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{
    config::Integration,
    github::{ChangedFile, GitHub, Item},
    store,
};

const MAX_BODY: usize = 1200;
const MAX_DIFF: usize = 9000;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Fixes {
    pub generated_at: String,
    pub fixes: Vec<Fix>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Fix {
    pub integration: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub kind: Kind,
    pub state: State,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diff: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pr,
    Issue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Open,
    Merged,
}

impl Fix {
    pub fn reference(&self) -> String {
        format!("{}#{}", self.repo, self.number)
    }
}

pub async fn run(
    github: &GitHub,
    integrations: &[Integration],
    path: &Path,
) -> anyhow::Result<Fixes> {
    let saved: Fixes = store::read(path)?.unwrap_or_default();
    let mut known: HashMap<String, Fix> = saved
        .fixes
        .into_iter()
        .map(|fix| (fix.reference(), fix))
        .collect();
    let mut fixes = Vec::new();
    for integration in integrations {
        let (mut new, mut kept) = (0, 0);
        let base = format!("repo:{} {}", integration.repo, integration.search);
        for (filter, state) in [
            ("is:pr is:merged", State::Merged),
            ("is:pr is:open", State::Open),
            ("is:issue is:open", State::Open),
        ] {
            for item in github.search(&format!("{base} {filter}")).await? {
                let reference = format!("{}#{}", integration.repo, item.number);
                match known.remove(&reference) {
                    Some(fix) if fix.updated_at == item.updated_at && fix.state == state => {
                        kept += 1;
                        fixes.push(fix);
                    }
                    _ => {
                        if let Some(fix) = fetch(github, integration, item, state).await? {
                            new += 1;
                            fixes.push(fix);
                        }
                    }
                }
            }
        }
        eprintln!("{}: {new} new or changed, {kept} unchanged", integration.id);
    }
    // Repos missing from this run's list keep what was saved earlier.
    let listed = |fix: &Fix| {
        integrations
            .iter()
            .any(|integration| integration.repo == fix.repo)
    };
    fixes.extend(known.into_values().filter(|fix| !listed(fix)));
    fixes.sort_by(|a, b| (&a.repo, b.number).cmp(&(&b.repo, a.number)));
    let result = Fixes {
        generated_at: store::now(),
        fixes,
    };
    store::write_rows(path, &result)?;
    Ok(result)
}

async fn fetch(
    github: &GitHub,
    integration: &Integration,
    item: Item,
    state: State,
) -> anyhow::Result<Option<Fix>> {
    let body = item.body.unwrap_or_default();
    if item
        .user
        .is_some_and(|user| user.login == "dependabot[bot]")
    {
        return Ok(None);
    }
    let mut fix = Fix {
        integration: integration.id.clone(),
        repo: integration.repo.clone(),
        number: item.number,
        url: item.html_url,
        kind: Kind::Issue,
        state,
        title: clean(&item.title, 300),
        created_at: item.created_at,
        updated_at: item.updated_at,
        merged_at: None,
        merge_commit: None,
        body: clean(&body, MAX_BODY),
        files: Vec::new(),
        diff: String::new(),
    };
    let Some(mark) = item.pull_request else {
        let mentions = |text: &str| text.to_lowercase().matches("sarvam").count();
        let relevant =
            integration.search.is_empty() || mentions(&fix.title) > 0 || mentions(&body) > 2;
        return Ok(relevant.then_some(fix));
    };
    let changed = github
        .changed_files(&fix.repo, fix.number, &fix.updated_at)
        .await?;
    if !changed
        .iter()
        .any(|file| integration.is_source(&file.filename))
    {
        return Ok(None);
    }
    fix.kind = Kind::Pr;
    fix.merged_at = mark.merged_at;
    if state == State::Merged {
        fix.merge_commit = github
            .merge_commit(&fix.repo, fix.number, &fix.updated_at)
            .await?;
    }
    fix.diff = clean(&source_diff(integration, &changed), usize::MAX);
    fix.files = changed
        .into_iter()
        .map(|file| file.filename)
        .filter(|path| integration.is_sarvam(path))
        .collect();
    Ok(Some(fix))
}

/// Shares the size limit between the changed source files, smallest first.
fn source_diff(integration: &Integration, changed: &[ChangedFile]) -> String {
    let mut patches: Vec<(&str, &str)> = changed
        .iter()
        .filter(|file| integration.is_source(&file.filename))
        .filter_map(|file| Some((file.filename.as_str(), file.patch.as_deref()?)))
        .collect();
    patches.sort_by_key(|(_, patch)| patch.len());
    let (mut text, mut room, count) = (String::new(), MAX_DIFF, patches.len());
    for (index, (path, patch)) in patches.into_iter().enumerate() {
        let part = store::clip(patch, room / (count - index));
        room -= part.len();
        text += &format!("--- {path}\n{part}\n");
        if part.len() < patch.len() {
            text += "[cut]\n";
        }
    }
    text
}

/// Removes comments, sign-off lines and anything shaped like a key, then trims.
fn clean(text: &str, max: usize) -> String {
    static NOISE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?s:<!--.*?-->)|(?mi)^\W*(co-authored-by|signed-off-by|.{0,4}generated (with|by)).*$",
        )
        .unwrap()
    });
    static KEYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(sk|gh[pousr]|github_pat|xox[abp])[-_][A-Za-z0-9_-]{16,}").unwrap()
    });
    let text = text.replace('\r', "");
    let text = NOISE.replace_all(&text, "");
    let text = KEYS.replace_all(text.trim(), "[key removed]");
    let short = store::clip(&text, max);
    if short.len() < text.len() {
        format!("{short} [cut]")
    } else {
        short.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_removes_keys_and_sign_offs() {
        let text = "Fix it <!-- hidden\nnote -->\nkey sk_abcdefghijklmnop1234\nCo-authored-by: A <a@b.c>\nEnd";
        assert_eq!(clean(text, 100), "Fix it \nkey [key removed]\n\nEnd");
        assert_eq!(clean("नमस्ते", 4), "न [cut]");
    }
}
