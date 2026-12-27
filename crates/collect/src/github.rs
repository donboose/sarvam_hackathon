use std::{path::PathBuf, process::Command, time::Duration};

use anyhow::{Context, bail};
use reqwest::{
    StatusCode, Url,
    header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT},
};
use serde::Deserialize;

use crate::store;

pub const API: &str = "https://api.github.com";
const JSON: &str = "application/vnd.github+json";
const RAW: &str = "application/vnd.github.raw+json";

pub struct GitHub {
    http: reqwest::Client,
    base: Url,
    cache: PathBuf,
    pause: Duration,
}

#[derive(Debug, Deserialize)]
pub struct Item {
    pub number: u64,
    pub html_url: String,
    pub title: String,
    pub body: Option<String>,
    pub user: Option<User>,
    pub created_at: String,
    pub updated_at: String,
    pub pull_request: Option<PullMark>,
}

#[derive(Debug, Deserialize)]
pub struct User {
    pub login: String,
}

#[derive(Debug, Deserialize)]
pub struct PullMark {
    pub merged_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ChangedFile {
    pub filename: String,
    pub patch: Option<String>,
}

#[derive(Deserialize)]
struct SearchPage {
    incomplete_results: bool,
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Pull {
    merge_commit_sha: Option<String>,
}

#[derive(Deserialize)]
struct Commit {
    parents: Vec<Sha>,
}

#[derive(Deserialize)]
struct Sha {
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<Entry>,
    truncated: bool,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

/// Asks the GitHub command line tool for its token, which is only ever kept in memory.
pub fn token() -> anyhow::Result<String> {
    let output = Command::new("gh")
        .args(["auth", "token"])
        .output()
        .context("could not run `gh`")?;
    if !output.status.success() {
        bail!("`gh auth token` failed: run `gh auth login` first");
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

impl GitHub {
    pub fn new(token: &str, base: &str, cache: PathBuf, pause: Duration) -> anyhow::Result<Self> {
        let mut key = HeaderValue::from_str(&format!("Bearer {token}"))?;
        key.set_sensitive(true);
        let headers = HeaderMap::from_iter([
            (AUTHORIZATION, key),
            (USER_AGENT, HeaderValue::from_static("dobara-collect")),
        ]);
        Ok(Self {
            http: reqwest::Client::builder()
                .default_headers(headers)
                .timeout(Duration::from_secs(60))
                .build()?,
            base: Url::parse(base)?,
            cache,
            pause,
        })
    }

    pub async fn search(&self, query: &str) -> anyhow::Result<Vec<Item>> {
        let mut items = Vec::new();
        for page in 1..=10 {
            let mut url = self.url("search/issues");
            url.query_pairs_mut()
                .append_pair("q", query)
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let found: SearchPage =
                serde_json::from_str(&self.get(url, JSON).await?.context("search failed")?)?;
            if found.incomplete_results {
                eprintln!("warning: GitHub returned incomplete results for `{query}`");
            }
            let last = found.items.len() < 100;
            items.extend(found.items);
            if last {
                break;
            }
        }
        Ok(items)
    }

    /// `updated_at` is part of the cache key, so an unchanged pull request is fetched once.
    pub async fn changed_files(
        &self,
        repo: &str,
        number: u64,
        updated_at: &str,
    ) -> anyhow::Result<Vec<ChangedFile>> {
        let mut files = Vec::new();
        for page in 1..=5 {
            let mut url = self.url(&format!("repos/{repo}/pulls/{number}/files"));
            url.query_pairs_mut()
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let text = self
                .cached(url, JSON, updated_at)
                .await?
                .context("pull request not found")?;
            let found: Vec<ChangedFile> = serde_json::from_str(&text)?;
            let last = found.len() < 100;
            files.extend(found);
            if last {
                break;
            }
        }
        Ok(files)
    }

    pub async fn merge_commit(
        &self,
        repo: &str,
        number: u64,
        updated_at: &str,
    ) -> anyhow::Result<Option<String>> {
        let url = self.url(&format!("repos/{repo}/pulls/{number}"));
        let text = self
            .cached(url, JSON, updated_at)
            .await?
            .context("pull request not found")?;
        Ok(serde_json::from_str::<Pull>(&text)?.merge_commit_sha)
    }

    pub async fn parent(&self, repo: &str, commit: &str) -> anyhow::Result<Option<String>> {
        let url = self.url(&format!("repos/{repo}/commits/{commit}"));
        let Some(text) = self.cached(url, JSON, "").await? else {
            return Ok(None);
        };
        let commit: Commit = serde_json::from_str(&text)?;
        Ok(commit.parents.into_iter().next().map(|parent| parent.sha))
    }

    pub async fn paths(&self, repo: &str, commit: &str) -> anyhow::Result<Vec<String>> {
        let mut url = self.url(&format!("repos/{repo}/git/trees/{commit}"));
        url.set_query(Some("recursive=1"));
        let text = self
            .cached(url, JSON, "")
            .await?
            .context("commit not found")?;
        let tree: Tree = serde_json::from_str(&text)?;
        if tree.truncated {
            bail!("{repo} has too many files to list");
        }
        let files = tree.tree.into_iter().filter(|entry| entry.kind == "blob");
        Ok(files.map(|entry| entry.path).collect())
    }

    pub async fn file(
        &self,
        repo: &str,
        commit: &str,
        path: &str,
    ) -> anyhow::Result<Option<String>> {
        let mut url = self.url(&format!("repos/{repo}/contents"));
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("bad GitHub address"))?
            .extend(path.split('/'));
        url.query_pairs_mut().append_pair("ref", commit);
        self.cached(url, RAW, "").await
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(path);
        url
    }

    async fn cached(
        &self,
        url: Url,
        accept: &str,
        version: &str,
    ) -> anyhow::Result<Option<String>> {
        let path = self.cache.join(store::hash(&[
            url.path(),
            url.query().unwrap_or(""),
            accept,
            version,
        ]));
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Ok(Some(text));
        }
        let text = self.get(url, accept).await?;
        if let Some(text) = &text {
            store::write(&path, text.as_bytes())?;
        }
        Ok(text)
    }

    async fn get(&self, url: Url, accept: &str) -> anyhow::Result<Option<String>> {
        for attempt in 0..5 {
            tokio::time::sleep(self.pause).await;
            let response = self
                .http
                .get(url.clone())
                .header(ACCEPT, accept)
                .send()
                .await?;
            let status = response.status();
            if status.is_success() {
                return Ok(Some(response.text().await?));
            }
            if status == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            let limited = matches!(
                status,
                StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
            );
            if !limited && !status.is_server_error() {
                bail!("GitHub returned {status} for {}", url.path());
            }
            let header = |name: &str| -> Option<u64> {
                response.headers().get(name)?.to_str().ok()?.parse().ok()
            };
            let until_reset = || {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?;
                (header("x-ratelimit-remaining")? == 0).then(|| {
                    header("x-ratelimit-reset").map(|reset| reset.saturating_sub(now.as_secs()) + 1)
                })?
            };
            let wait = header("retry-after")
                .or_else(until_reset)
                .unwrap_or(2 << attempt);
            if wait > 120 {
                bail!("GitHub's rate limit resets in {wait} seconds: try again then");
            }
            eprintln!("GitHub returned {status}, waiting {wait} s");
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        bail!("GitHub kept failing for {}", url.path())
    }
}
