//! Turns a proven fix into a pull request, with the person's own GitHub login.
//!
//! The agents have no part in this. They read web pages and code by strangers, so they must not be
//! able to post anything. `prepare` only reads. `send` posts, and runs only when the person has seen
//! the text and the patch and pressed the button. No code from the project is run or even cloned.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use futures_util::future::try_join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::patch::{self, Change, Source, finish};

const ABOUT: &str = "https://github.com/donboose/sarvam_hackathon";

pub struct GitHub {
    /// The GitHub command line tool. It keeps the login, so Dobara never sees the token.
    program: PathBuf,
    /// One pull request at a time, so that two clicks cannot open two.
    pub(crate) busy: Mutex<()>,
}

/// A pull request that was opened from here, and what was last sent to it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    /// The project as the agents named it.
    pub(crate) asked: String,
    pub(crate) repo: String,
    pub(crate) number: u64,
    pub(crate) url: String,
    home: String,
    branch: String,
    /// The fix it holds, and the state of the project that this fix was applied to.
    fix: u64,
    patch: String,
    base: String,
    commit: String,
    pub(crate) sent: String,
    /// Feedback that the agents have already been given.
    pub(crate) taken: Vec<String>,
}

/// A proven fix, as the recording has it.
#[derive(Debug, PartialEq)]
pub struct Fix {
    id: u64,
    patch: String,
    /// Like `livekit/agents-js`.
    repo: String,
    title: String,
    body: String,
    /// What to tell the reviewers, if this fix came from their feedback.
    reply: String,
}

/// What the person decided to send.
pub struct Words {
    pub title: String,
    pub body: String,
    pub draft: bool,
    /// Goes to the reviewers when the pull request is already open.
    pub reply: String,
}

struct Project {
    login: String,
    email: String,
    repo: String,
    branch: String,
    commit: String,
    tree: String,
    /// The person may write to the project itself, so no copy is needed.
    own: bool,
}

impl GitHub {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            busy: Mutex::default(),
        }
    }

    /// Everything the person should see before deciding. Changes nothing anywhere.
    pub async fn prepare(&self, fix: &Fix, saved: &Path) -> Result<Value> {
        let project = self.project(fix).await?;
        if let Some(record) = self.still_open(fix, saved).await? {
            if record.fix == fix.id {
                return Ok(json!({"url": record.url, "sent": true}));
            }
            let next = self.next(&record, &project, fix).await;
            return Ok(
                json!({"update": record.number, "url": record.url, "repo": project.repo, "login": project.login,
                "reply": fix.reply, "patch": fix.patch, "problem": next.err().map(|error| error.to_string())}),
            );
        }
        let words = fix.title.split_whitespace().take(6).collect::<Vec<_>>();
        let words: String = words.join(" ").replace(|c: char| !c.is_alphanumeric(), " ");
        let seek = |what: &str| {
            let query = format!("repo:{} is:open {what}", project.repo);
            format!("search/issues?per_page=6&q={}", escape(&query))
        };
        let (by_name, by_title) = (seek("sarvam in:title"), seek(&words));
        let profile = format!("repos/{}/community/profile", project.repo);
        let (applies, by_name, by_title, rules) = tokio::join!(
            self.changes(&project.repo, &project.commit, &fix.patch),
            self.get(&by_name),
            self.get(&by_title),
            self.get(&profile),
        );
        let mut similar: Vec<Value> = Vec::new();
        for found in [&by_title, &by_name].into_iter().flatten() {
            for item in found["items"].as_array().into_iter().flatten() {
                let seen = similar.iter().any(|old| old["number"] == item["number"]);
                if !seen && similar.len() < 6 {
                    similar.push(json!({"number": item["number"], "title": item["title"],
                        "url": item["html_url"], "pull": item["pull_request"].is_object()}));
                }
            }
        }
        Ok(json!({
            "repo": project.repo, "base": project.branch, "login": project.login, "own": project.own,
            "title": fix.title, "body": fix.body, "patch": fix.patch,
            "problem": applies.err().map(|error| error.to_string()),
            "similar": similar, "searched": by_name.is_ok() && by_title.is_ok(),
            "rules": rules.ok().and_then(|rules| rules["files"]["contributing"]["html_url"].as_str().map(str::to_owned)),
        }))
    }

    /// Opens the pull request, or brings the open one up to date. Returns its address.
    pub async fn send(
        &self,
        fix: &Fix,
        words: &Words,
        branch: &str,
        saved: &Path,
    ) -> Result<String> {
        let _one = self.busy.lock().await;
        let project = self.project(fix).await?;
        let Some(mut record) = self.still_open(fix, saved).await? else {
            return self.open(fix, words, branch, saved, &project).await;
        };
        if record.fix == fix.id {
            return Ok(record.url);
        }
        let (tree, parents, base, changes) = self.next(&record, &project, fix).await?;
        let title = format!("Take up feedback: {}", fix.title);
        let title: String = title.chars().take(100).collect();
        let commit = self
            .commit(&record.home, &project, &title, &tree, &parents, &changes)
            .await?;
        let path = format!("repos/{}/git/refs/heads/{}", record.home, record.branch);
        let sha = text(&commit, "sha")?;
        // Without force, GitHub refuses if somebody else was faster.
        self.call("PATCH", &path, Some(&json!({"sha": sha, "force": false})))
            .await?;
        record.commit = sha;
        record.sent = commit["committer"]["date"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        (record.fix, record.patch, record.base) = (fix.id, fix.patch.clone(), base);
        note(saved, &record);
        if !words.reply.is_empty() {
            self.reply(&record, &words.reply)
                .await
                .context("The pull request is up to date, but your reply was not posted")?;
        }
        Ok(record.url)
    }

    pub async fn reply(&self, record: &Record, text: &str) -> Result<()> {
        let path = format!("repos/{}/issues/{}/comments", record.repo, record.number);
        self.post(&path, &json!({"body": text})).await?;
        Ok(())
    }

    async fn open(
        &self,
        fix: &Fix,
        words: &Words,
        branch: &str,
        saved: &Path,
        project: &Project,
    ) -> Result<String> {
        if words.title.is_empty() {
            bail!(
                "The pull request was closed. Close this window and start again to open a new one."
            );
        }
        let changes = self
            .changes(&project.repo, &project.commit, &fix.patch)
            .await?;
        let home = if project.own {
            project.repo.clone()
        } else {
            self.copy(project).await?
        };
        let parents = [project.commit.clone()];
        let commit = self
            .commit(
                &home,
                project,
                &words.title,
                &project.tree,
                &parents,
                &changes,
            )
            .await?;
        let sha = text(&commit, "sha")?;
        let new = json!({"ref": format!("refs/heads/{branch}"), "sha": sha});
        if self
            .post(&format!("repos/{home}/git/refs"), &new)
            .await
            .is_err()
        {
            // Left over from an attempt that failed at the last step.
            let again = json!({"sha": sha, "force": true});
            let path = format!("repos/{home}/git/refs/heads/{branch}");
            self.call("PATCH", &path, Some(&again)).await?;
        }
        let owner = home.split('/').next().unwrap_or_default();
        let pull = json!({"title": words.title, "body": words.body, "draft": words.draft,
            "head": format!("{owner}:{branch}"), "base": project.branch});
        let pull = self
            .post(&format!("repos/{}/pulls", project.repo), &pull)
            .await
            .context("The change is on a branch in your account, but the pull request could not be opened")?;
        let record = Record {
            asked: fix.repo.clone(),
            repo: project.repo.clone(),
            number: pull["number"]
                .as_u64()
                .context("GitHub left out the number")?,
            url: text(&pull, "html_url")?,
            home,
            branch: branch.to_owned(),
            fix: fix.id,
            patch: fix.patch.clone(),
            base: project.commit.clone(),
            commit: sha,
            sent: commit["committer"]["date"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            taken: Vec::new(),
        };
        note(saved, &record);
        Ok(record.url)
    }

    /// The pull request that is already open for the same project, if any.
    async fn still_open(&self, fix: &Fix, saved: &Path) -> Result<Option<Record>> {
        let Some(record) = records(saved).remove(&fix.repo) else {
            return Ok(None);
        };
        let pull = self
            .get(&format!("repos/{}/pulls/{}", record.repo, record.number))
            .await?;
        Ok((pull["state"] == "open" || record.fix == fix.id).then_some(record))
    }

    /// Works out the next commit of an open pull request: the tree and parents to build on, the
    /// project state behind it, and the files to write. Never undoes what other people did there.
    async fn next(
        &self,
        record: &Record,
        project: &Project,
        fix: &Fix,
    ) -> Result<(String, Vec<String>, String, Vec<Change>)> {
        let pull = self
            .get(&format!("repos/{}/pulls/{}", record.repo, record.number))
            .await?;
        let head = text(&pull["head"], "sha")?;
        if pull["mergeable"] == false {
            // The project moved on under it. Put the fix on top of today's code, as a merge.
            if head != record.commit {
                bail!(
                    "The pull request conflicts with the project, and somebody else has worked on it. Do this by hand."
                );
            }
            let changes = self
                .changes(&project.repo, &project.commit, &fix.patch)
                .await?;
            let parents = vec![head, project.commit.clone()];
            return Ok((
                project.tree.clone(),
                parents,
                project.commit.clone(),
                changes,
            ));
        }
        let (was, will) = tokio::try_join!(
            self.changes(&record.repo, &record.base, &record.patch),
            self.changes(&record.repo, &record.base, &fix.patch),
        )?;
        let mut steps: Vec<Change> = Vec::new();
        for old in &was {
            // A file that the new fix leaves alone goes back to what it was.
            if !will.iter().any(|new| new.path == old.path) {
                let content = self.file(&record.repo, &record.base, &old.path).await.ok();
                steps.push(Change {
                    path: old.path.clone(),
                    mode: old.mode.clone(),
                    content,
                });
            }
        }
        steps.extend(will.into_iter().filter(|new| !was.contains(new)));
        if steps.is_empty() {
            bail!("The pull request already has this change.");
        }
        if head != record.commit {
            for step in &steps {
                let now = self.file(&record.home, &head, &step.path).await.ok();
                let ours = match was.iter().find(|old| old.path == step.path) {
                    Some(old) => old.content.clone(),
                    None => self.file(&record.repo, &record.base, &step.path).await.ok(),
                };
                if now != ours {
                    bail!(
                        "Somebody else has changed {} in the pull request. Do this by hand.",
                        step.path
                    );
                }
            }
        }
        let commit = self
            .get(&format!("repos/{}/git/commits/{head}", record.home))
            .await?;
        Ok((
            text(&commit["tree"], "sha")?,
            vec![head],
            record.base.clone(),
            steps,
        ))
    }

    async fn commit(
        &self,
        home: &str,
        project: &Project,
        title: &str,
        tree: &str,
        parents: &[String],
        changes: &[Change],
    ) -> Result<Value> {
        let blobs = try_join_all(changes.iter().map(|change| self.blob(home, change))).await?;
        let tree = json!({"base_tree": tree, "tree": blobs});
        let tree = self.post(&format!("repos/{home}/git/trees"), &tree).await?;
        // The address GitHub gives everyone, so that no private one is published.
        let me = json!({"name": project.login, "email": project.email});
        let commit = json!({"message": title, "tree": tree["sha"], "parents": parents, "author": me, "committer": me});
        self.post(&format!("repos/{home}/git/commits"), &commit)
            .await
    }

    async fn file(&self, repo: &str, commit: &str, path: &str) -> Result<Vec<u8>> {
        let place = path.split('/').map(escape).collect::<Vec<_>>().join("/");
        let place = format!("repos/{repo}/contents/{place}?ref={commit}");
        self.run("GET", &place, None, "application/vnd.github.raw+json")
            .await
    }

    /// What a patch makes of the project as it was at a commit.
    async fn changes(&self, repo: &str, commit: &str, text: &str) -> Result<Vec<Change>> {
        let sections = patch::sections(text);
        patch::check(&sections)?;
        for section in sections.iter().filter(|section| section.old.is_none()) {
            let path = section.new.as_deref().unwrap_or_default();
            if self.file(repo, commit, path).await.is_ok() {
                bail!("The project now has its own {path}, so the patch does not fit any more.");
            }
        }
        let files = sections
            .iter()
            .filter_map(|section| Some((section.old.clone()?, section.runs)));
        let files = files.map(|(path, runs)| async move {
            let content = self.file(repo, commit, &path).await;
            let content = content.map_err(|_| {
                anyhow!("{path} is not in the project any more, so the patch does not fit.")
            })?;
            Ok::<_, anyhow::Error>(Source {
                path,
                runs,
                content,
            })
        });
        patch::apply(&try_join_all(files).await?, text).await
    }

    async fn project(&self, fix: &Fix) -> Result<Project> {
        let me = self.get("user").await.map_err(|error| {
            if error.downcast_ref::<std::io::Error>().is_some() {
                anyhow!("Install the GitHub command line tool (gh) first, then run: gh auth login")
            } else {
                anyhow!("GitHub did not accept your login. Run: gh auth login")
            }
        })?;
        let login = text(&me, "login")?;
        let about = format!("repos/{}", fix.repo);
        let about = self
            .get(&about)
            .await
            .context("The project could not be found on GitHub")?;
        if about["archived"] == true {
            bail!("This project is archived, so it takes no pull requests.");
        }
        // A project that has moved answers with its new name.
        let repo = text(&about, "full_name")?;
        let branch = text(&about, "default_branch")?;
        let path = format!("repos/{repo}/commits/{}", escape(&branch));
        let head = self.get(&path).await?;
        Ok(Project {
            email: format!("{}+{login}@users.noreply.github.com", me["id"]),
            commit: text(&head, "sha")?,
            tree: text(&head["commit"]["tree"], "sha")?,
            own: about["permissions"]["push"] == true,
            login,
            repo,
            branch,
        })
    }

    /// The person's own copy of the project. GitHub answers with the old one if there is one.
    async fn copy(&self, project: &Project) -> Result<String> {
        let path = format!("repos/{}/forks", project.repo);
        let fork = self
            .post(&path, &json!({"default_branch_only": true}))
            .await?;
        let home = text(&fork, "full_name")?;
        if fork["owner"]["login"] != project.login.as_str() {
            bail!("GitHub made the copy in another account.");
        }
        // A new copy takes a moment to be filled.
        for _ in 0..20 {
            let commit = format!("repos/{home}/git/commits/{}", project.commit);
            if self.get(&commit).await.is_ok() {
                return Ok(home);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        bail!(
            "Your copy of the project is not ready. If it is an old one, press \"Sync fork\" on GitHub, then try again."
        )
    }

    async fn blob(&self, home: &str, change: &Change) -> Result<Value> {
        let sha = match &change.content {
            None => Value::Null,
            Some(content) => {
                let content = BASE64_STANDARD.encode(content);
                let blob = json!({"content": content, "encoding": "base64"});
                self.post(&format!("repos/{home}/git/blobs"), &blob).await?["sha"].take()
            }
        };
        Ok(json!({"path": change.path, "mode": change.mode, "type": "blob", "sha": sha}))
    }

    pub(crate) async fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, None).await
    }

    pub(crate) async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.call("POST", path, Some(body)).await
    }

    pub(crate) async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let answer = self
            .run(method, path, body, "application/vnd.github+json")
            .await?;
        Ok(serde_json::from_slice(&answer)?)
    }

    pub(crate) async fn run(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        accept: &str,
    ) -> Result<Vec<u8>> {
        let mut command = Command::new(&self.program);
        command
            .args(["api", "--hostname", "github.com", "--method", method])
            .args(["-H", &format!("Accept: {accept}"), path])
            .env("GH_PROMPT_DISABLED", "1");
        if body.is_some() {
            command.args(["--input", "-"]);
        }
        let input = body.map(Value::to_string).unwrap_or_default();
        let answer = finish(command, input.as_bytes()).await?;
        if answer.status.success() {
            return Ok(answer.stdout);
        }
        let said: Value = serde_json::from_slice(&answer.stdout).unwrap_or_default();
        let detail = said["errors"][0]["message"].as_str();
        let said = detail.or_else(|| said["message"].as_str());
        bail!("GitHub said: {}", said.unwrap_or("it could not be reached"))
    }
}

impl Fix {
    /// Finds a fix that passed the judge in a recording, and whom it is for.
    pub fn find(events: &[Value], id: u64) -> Result<Self> {
        let of = |kind: &'static str| events.iter().filter(move |event| event["type"] == kind);
        let patch = of("fix")
            .rfind(|event| event["id"] == id && event["proven"] == true)
            .and_then(|event| event["patch"].as_str())
            .context("There is no tested fix here.")?;
        // The fault it mends is the nearest one among the tasks it built on.
        let needs = |id: u64| {
            let tasks = events.iter().rev().map(|event| &event["task"]);
            let task = tasks.into_iter().find(|task| task["id"] == id);
            let needs = task.and_then(|task| task["needs"].as_array());
            needs
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect::<Vec<_>>()
        };
        let mut line = std::collections::VecDeque::from([id]);
        let mut seen = std::collections::BTreeSet::new();
        let mut fault = None;
        while let Some(next) = line.pop_front() {
            if !seen.insert(next) {
                continue;
            }
            fault = of("finding").rfind(|event| event["id"] == next && event["proven"] == true);
            if fault.is_some() {
                break;
            }
            line.extend(needs(next));
        }
        // A fix of a later round does not always name the test. It mends what was proven last before it.
        let end = events
            .iter()
            .rposition(|event| event["type"] == "fix" && event["id"] == id);
        let latest = events[..end.unwrap_or(0)].iter();
        let latest = || {
            latest
                .rev()
                .find(|event| event["type"] == "finding" && event["proven"] == true)
        };
        let fault = fault
            .or_else(latest)
            .context("The fault behind this fix could not be found.")?;
        let repo = repository(fault["answer"]["repository"].as_str().unwrap_or_default())
            .context("The agents found no GitHub project to send this fix to.")?;
        let written = |name: &str| {
            let texts = of("report").rev();
            let mut texts = texts.filter_map(|event| event["report"][name].as_str());
            texts.find(|text| !text.trim().is_empty())
        };
        let title = written("pr_title").or_else(|| written("issue_title"));
        let body = written("pr_body").or_else(|| written("issue_body"));
        let body = body.or_else(|| fault["answer"]["cause"].as_str());
        let broken = &fault["broken"];
        let said = broken["refusals"][0]
            .as_str()
            .or_else(|| broken["last"].as_str());
        let said: String = said.unwrap_or_default().replace(['`', '\n'], " ");
        let said: String = said.chars().take(300).collect();
        let reply = of("report").next_back();
        let reply = reply.and_then(|event| event["report"]["reply"].as_str());
        Ok(Self {
            reply: quiet(reply.unwrap_or_default().trim()),
            id,
            patch: crate::patch::source_only(patch),
            repo,
            title: title
                .unwrap_or("Fix the Sarvam integration")
                .trim()
                .to_owned(),
            body: format!(
                "{}\n\n## How this was tested\n\n- Before the change, a small test fails: `{}`\n- After it, the same test passes.\n\n\
                 The test runs the code against a stand-in for Sarvam's API that follows recordings of the real one. It is not \
                 this project's own test suite.\n\nWritten and tested by AI agents, using [Dobara]({ABOUT}).",
                quiet(body.unwrap_or_default().trim()),
                said.trim()
            ),
        })
    }
}

/// Takes `owner/name` out of a GitHub address, and nothing else.
fn repository(address: &str) -> Option<String> {
    let rest = address.trim().strip_prefix("https://github.com/")?;
    let mut parts = rest.trim_end_matches('/').split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let plain = |text: &str| {
        !text.is_empty()
            && !matches!(text, "." | "..")
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (plain(owner) && plain(name)).then(|| format!("{owner}/{name}"))
}

/// Puts `@names` that stand outside code into backticks. GitHub would otherwise send a message to
/// whoever has that name, which package names like `@livekit/agents` often do.
fn quiet(text: &str) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            out += line;
            continue;
        }
        for (at, part) in line.split('`').enumerate() {
            if at > 0 {
                out.push('`');
            }
            if fenced || at % 2 == 1 {
                out += part;
                continue;
            }
            let mut rest = part;
            while let Some(from) = rest.find('@') {
                let name =
                    |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.');
                let after = &rest[from + 1..];
                let long = after.find(|c| !name(c)).unwrap_or(after.len());
                let long = after[..long].trim_end_matches('.').len();
                let inside = rest[..from].ends_with(|c: char| c.is_ascii_alphanumeric());
                let (before, word) = (&rest[..from], &rest[from..=from + long]);
                out += before;
                if long == 0 || inside {
                    out += word;
                } else {
                    out += &format!("`{word}`");
                }
                rest = &rest[from + 1 + long..];
            }
            out += rest;
        }
    }
    out
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte.into());
        } else {
            out += &format!("%{byte:02X}");
        }
    }
    out
}

pub(crate) fn text(value: &Value, name: &str) -> Result<String> {
    let text = value[name].as_str();
    Ok(text
        .with_context(|| format!("GitHub left out {name}"))?
        .to_owned())
}

/// The pull requests opened from one investigation, by project.
pub fn records(saved: &Path) -> BTreeMap<String, Record> {
    let old = std::fs::read(saved).ok();
    old.and_then(|old| serde_json::from_slice(&old).ok())
        .unwrap_or_default()
}

pub(crate) fn note(saved: &Path, record: &Record) {
    let mut all = records(saved);
    all.insert(record.asked.clone(), record.clone());
    let written = serde_json::to_vec(&all).map(|all| std::fs::write(saved, all));
    if !matches!(written, Ok(Ok(()))) {
        eprintln!("could not note down the pull request {}", record.url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_github_projects_count() {
        let is = |address: &str| repository(address);
        assert_eq!(
            is("https://github.com/livekit/agents-js/tree/main").as_deref(),
            Some("livekit/agents-js")
        );
        assert_eq!(is("https://github.com/a/b.git").as_deref(), Some("a/b"));
        for bad in [
            "",
            "https://gitlab.com/a/b",
            "https://github.com/a",
            "https://github.com/a/..",
            "https://github.com/a/b?x=1",
            "https://github.com.evil.com/a/b",
        ] {
            assert_eq!(is(bad), None, "{bad}");
        }
    }

    #[test]
    fn nobody_is_called_by_accident() {
        let text =
            "Use @livekit/agents-js, ask @bob. Not a@b.c or `@code`.\n```\n@fenced\n```\n@end";
        let quiet = quiet(text);
        assert_eq!(
            quiet,
            "Use `@livekit/agents-js`, ask `@bob`. Not a@b.c or `@code`.\n```\n@fenced\n```\n`@end`"
        );
    }
}
