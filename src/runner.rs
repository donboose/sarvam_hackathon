//! Runs each integration against the fake Sarvam server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use dobara_fake::Sessions;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::judge::{self, CHECKS, Run, Verdict};
use crate::results::{Moment, Outcome, Report, State};

const LIMIT: Duration = Duration::from_secs(45);
const SETUP_LIMIT: Duration = Duration::from_secs(900);

#[derive(Clone, Debug, Deserialize)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub language: String,
    pub repo: Option<String>,
    /// `client` for a thin SDK, which should report a dropped connection rather than hide it.
    #[serde(default)]
    pub kind: Option<String>,
    pub checks: Vec<String>,
    #[serde(default)]
    pub variants: BTreeMap<String, Vec<String>>,
    pub targets: BTreeMap<String, Option<Value>>,
    #[serde(skip)]
    folder: PathBuf,
}

pub struct Choice {
    pub integration: Option<String>,
    pub check: Option<String>,
    pub target: Option<String>,
    pub parallel: usize,
}

pub fn adapters(root: &Path) -> Result<Vec<Adapter>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root.join("adapters"))? {
        let folder = entry?.path();
        let file = folder.join("adapter.json");
        if file.exists() {
            let mut adapter: Adapter = serde_json::from_slice(&std::fs::read(&file)?)
                .with_context(|| format!("could not read {}", file.display()))?;
            adapter.folder = folder;
            found.push(adapter);
        }
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

#[derive(Clone)]
struct Job {
    adapter: Arc<Adapter>,
    target: String,
    check: &'static str,
    basis: &'static str,
    variant: Option<String>,
}

fn jobs(adapters: &[Adapter], choice: &Choice) -> Vec<Job> {
    let wanted = |filter: &Option<String>, value: &str| {
        filter.as_deref().is_none_or(|filter| filter == value)
    };
    let mut jobs = Vec::new();
    for adapter in adapters
        .iter()
        .filter(|adapter| wanted(&choice.integration, &adapter.id))
    {
        let adapter = Arc::new(adapter.clone());
        for (target, _) in adapter.targets.iter().filter(|(_, value)| value.is_some()) {
            for check in CHECKS
                .iter()
                .filter(|check| wanted(&choice.check, check.id))
            {
                if !wanted(&choice.target, target) || !adapter.checks.iter().any(|c| c == check.id)
                {
                    continue;
                }
                let variants = match adapter.variants.get(check.id) {
                    Some(variants) => variants.iter().cloned().map(Some).collect(),
                    None => vec![None],
                };
                jobs.extend(variants.into_iter().map(|variant| Job {
                    adapter: adapter.clone(),
                    target: target.clone(),
                    check: check.id,
                    basis: check.basis,
                    variant,
                }));
            }
        }
    }
    jobs
}

async fn script(folder: &Path, name: &str, target: &str) -> Command {
    let mut command = Command::new("bash");
    command
        .arg(folder.join(name))
        .arg(target)
        .env("SARVAM_API_KEY", "test-key")
        .process_group(0)
        .kill_on_drop(true);
    command
}

/// Stops a script along with anything it started.
fn stop(child: &tokio::process::Child) {
    if let Some(id) = child.id() {
        std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{id}")])
            .stderr(Stdio::null())
            .status()
            .ok();
    }
}

async fn set_up(root: &Path, adapter: &Adapter, target: &str) -> Result<()> {
    let logs = root.join("out/logs");
    std::fs::create_dir_all(&logs)?;
    let path = logs.join(format!("{}-{target}-setup.log", adapter.id));
    let log = std::fs::File::create(&path)?;
    let mut child = script(&adapter.folder, "setup.sh", target)
        .await
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    match tokio::time::timeout(SETUP_LIMIT, child.wait()).await {
        Ok(status) => {
            if !status?.success() {
                bail!("setup failed; see {}", path.display());
            }
            Ok(())
        }
        Err(_) => {
            stop(&child);
            bail!("setup took too long; see {}", path.display())
        }
    }
}

struct Attempt {
    verdict: Verdict,
    timeline: Vec<Moment>,
}

async fn attempt(root: &Path, job: &Job, sessions: &Sessions, address: &str) -> Result<Attempt> {
    let variant = job.variant.as_deref();
    let id = sessions.create(judge::scenario(job.check, variant));
    let session = sessions.get(&id).context("the session is gone")?;
    let audio: BTreeMap<_, _> = ["hi", "hinglish", "ta", "en", "od"]
        .into_iter()
        .map(|clip| (clip, root.join(format!("fixtures/audio/{clip}.wav"))))
        .collect();
    let input = json!({
        "check": job.check, "variant": variant, "language": judge::language(job.check),
        "http": format!("http://{address}/s/{id}"), "ws": format!("ws://{address}/s/{id}"),
        "audio": audio, "timeout_ms": 30000,
    });

    let name = format!(
        "{}-{}-{}-{}.log",
        job.adapter.id,
        job.target,
        job.check,
        variant.unwrap_or("only")
    );
    let log_path = root.join("out/logs").join(name);
    let log = std::fs::File::create(&log_path)?;
    let mut child = script(&job.adapter.folder, "run.sh", &job.target)
        .await
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()?;
    let mut stdin = child.stdin.take().context("no input")?;
    stdin.write_all(input.to_string().as_bytes()).await?;
    drop(stdin);

    let mut app = Vec::new();
    let mut lines = BufReader::new(child.stdout.take().context("no output")?).lines();
    let read = async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(mut event) = serde_json::from_str::<Value>(&line)
                && event.is_object()
            {
                // One clock for both sides, so the replay is in order.
                event["ms"] = json!(session.elapsed_ms());
                let done = event["event"] == "done";
                app.push(event);
                if done {
                    break;
                }
            }
        }
    };
    tokio::time::timeout(LIMIT, read).await.ok();
    stop(&child);
    child.wait().await?;

    let sarvam = session.events();
    sessions.remove(&id);
    let verdict = Run {
        check: job.check,
        variant,
        client_library: job.adapter.kind.as_deref() == Some("client"),
        logged: String::from_utf8_lossy(&std::fs::read(&log_path)?).contains(judge::ERROR_TEXT),
        session_reconnects: variant.is_some_and(|variant| {
            let session = format!("{variant}-session");
            let variants = job.adapter.variants.get(job.check);
            variants.is_some_and(|all| all.contains(&session))
        }),
        app: &app,
        sarvam: &sarvam,
    }
    .judge();
    Ok(Attempt {
        verdict,
        timeline: timeline(&app, &sarvam, &job.adapter.name),
    })
}

fn quote(value: &Value) -> String {
    let text = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    if text.chars().count() > 220 {
        text.chars().take(220).collect::<String>() + "…"
    } else {
        text
    }
}

/// Turns both logs into one short story, oldest first.
fn timeline(app: &[Value], sarvam: &[Value], name: &str) -> Vec<Moment> {
    let mut moments: Vec<Moment> = Vec::new();
    let mut add = |event: &Value, who: &str, kind: &str, text: String| {
        moments.push(Moment {
            ms: event["ms"].as_u64().unwrap_or(0),
            who: who.to_owned(),
            text,
            kind: kind.to_owned(),
        });
    };
    for event in sarvam {
        let detail = &event["detail"];
        let message = &detail["message"];
        match event["kind"].as_str().unwrap_or_default() {
            "open" => add(
                event,
                "integration",
                "info",
                format!("{name} opens a connection"),
            ),
            "request" => add(
                event,
                "integration",
                "info",
                format!("{name} calls {}", quote(&detail["path"])),
            ),
            "audio" => add(event, "integration", "info", "Speech is sent".to_owned()),
            "close" if detail["by"] == "sarvam" => {
                let refused = matches!(detail["code"].as_u64(), Some(1000 | 1003 | 4000));
                let text = if refused {
                    "Closes the connection"
                } else {
                    "The connection drops"
                };
                add(event, "sarvam", "bad", text.to_owned());
            }
            "close" => add(
                event,
                "integration",
                "info",
                format!("{name} closes the connection"),
            ),
            "sent" => {
                let text = &message["data"]["transcript"];
                let text = if text.is_null() {
                    &message["text"]
                } else {
                    text
                };
                if message["event"] == "error" || message["type"] == "error" {
                    let error = &message["data"]["message"];
                    let error = if error.is_null() {
                        &message["message"]
                    } else {
                        error
                    };
                    add(event, "sarvam", "bad", format!("Error: {}", quote(error)));
                } else if message["event"] == "transcript.final" || message["type"] == "data" {
                    add(
                        event,
                        "sarvam",
                        "info",
                        format!("Transcript: {}", quote(text)),
                    );
                }
            }
            "speaking" => add(
                event,
                "sarvam",
                "info",
                format!("Speaks: {}", quote(&detail["text"])),
            ),
            _ => {}
        }
    }
    let drop = sarvam
        .iter()
        .find(|event| event["kind"] == "close" && event["detail"]["by"] == "sarvam")
        .and_then(|event| event["ms"].as_u64());
    // Whether something happened because of the drop rather than long before or after it.
    let near_drop = |event: &Value, within: u64| {
        let ms = event["ms"].as_u64().unwrap_or(0);
        drop.is_some_and(|drop| ms + 100 >= drop && ms <= drop + within)
    };
    let mut last_peak = None;
    for event in app {
        match event["event"].as_str().unwrap_or_default() {
            "transcript" if event["final"] != false => {
                let mut text = format!("The app gets: {}", quote(&event["text"]));
                if let Some(score) = event["confidence"].as_f64() {
                    text += &format!(" (confidence {score})");
                }
                // Words spoken before the drop can arrive just after it.
                let kind = if near_drop(event, 1000) {
                    "info"
                } else {
                    "good"
                };
                add(event, "app", kind, text);
            }
            "reply" => add(
                event,
                "app",
                "good",
                format!("The app gets: {}", quote(&event["text"])),
            ),
            "error" => add(
                event,
                "app",
                "bad",
                format!("The app sees: {}", quote(&event["message"])),
            ),
            "closed" => {
                let kind = if near_drop(event, 3000) {
                    "bad"
                } else {
                    "info"
                };
                add(
                    event,
                    "app",
                    kind,
                    "The app sees the connection end".to_owned(),
                );
            }
            "interrupted" => {
                last_peak = None;
                add(event, "app", "info", "The person interrupts".to_owned());
            }
            "audio" if last_peak != Some(event["peak"].clone()) => {
                last_peak = Some(event["peak"].clone());
                let number = event["peak"].as_u64().unwrap_or(0) / 1000;
                add(
                    event,
                    "app",
                    "info",
                    format!("The app plays reply {number}"),
                );
            }
            _ => {}
        }
    }
    moments.sort_by_key(|moment| moment.ms);
    moments.dedup_by(|a, b| a.text == b.text && a.who == b.who);
    if moments.len() > 40 {
        moments.truncate(40);
    }
    moments
}

/// Runs one job, repeating anything but a pass until three runs agree.
async fn run_job(root: &Path, job: &Job, sessions: &Sessions, address: &str) -> Result<Outcome> {
    let first = attempt(root, job, sessions, address).await?;
    let mut runs = 1;
    let mut verdict = first.verdict;
    if !matches!(verdict.state, State::Works | State::Na) {
        for _ in 0..2 {
            let again = attempt(root, job, sessions, address).await?.verdict;
            runs += 1;
            if again.state != verdict.state {
                verdict = Verdict {
                    state: State::Untested,
                    summary: format!(
                        "Results varied between runs: {} / {}",
                        verdict.summary, again.summary
                    ),
                };
                break;
            }
        }
    }
    Ok(Outcome {
        integration: job.adapter.id.clone(),
        check: job.check.to_owned(),
        variant: job.variant.clone(),
        target: job.target.clone(),
        state: verdict.state,
        summary: verdict.summary,
        basis: job.basis.to_owned(),
        runs,
        upstream: Vec::new(),
        timeline: first.timeline,
    })
}

/// Attaches the known upstream issues and fixes to anything that doesn't pass.
fn link_upstream(root: &Path, report: &mut Report) -> Result<()> {
    let links: Vec<Value> =
        serde_json::from_slice(&std::fs::read(root.join("checks/upstream.json"))?)
            .context("could not read checks/upstream.json")?;
    for outcome in &mut report.results {
        outcome.upstream.clear();
        if outcome.state == State::Works {
            continue;
        }
        for link in &links {
            let same = link["integration"] == *outcome.integration
                && link["check"] == *outcome.check
                && link["variant"].as_str() == outcome.variant.as_deref();
            if same {
                outcome.upstream.push(json!({
                    "kind": link["kind"], "url": link["url"], "title": link["title"],
                    "state": link["state"],
                }));
            }
        }
    }
    Ok(())
}

pub async fn run(root: &Path, choice: Choice) -> Result<Report> {
    let adapters = adapters(root)?;
    let jobs = jobs(&adapters, &choice);
    if jobs.is_empty() {
        bail!("nothing to test; check the integration, check and target names");
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    let sessions = Arc::<Sessions>::default();
    let server = tokio::spawn(dobara_fake::serve(listener, sessions.clone()));

    let limit = Arc::new(Semaphore::new(choice.parallel.max(1)));
    let mut groups: BTreeMap<(String, String), Vec<Job>> = BTreeMap::new();
    for job in jobs {
        groups
            .entry((job.adapter.id.clone(), job.target.clone()))
            .or_default()
            .push(job);
    }
    let mut tasks = tokio::task::JoinSet::new();
    for ((id, target), jobs) in groups {
        let (root, limit) = (root.to_owned(), limit.clone());
        let (sessions, address) = (sessions.clone(), address.clone());
        tasks.spawn(async move {
            {
                let _slot = limit.acquire().await?;
                if let Err(error) = set_up(&root, &jobs[0].adapter, &target).await {
                    eprintln!("{id} {target}: {error:#}");
                    return Ok(Vec::new());
                }
            }
            let mut running = tokio::task::JoinSet::new();
            for job in jobs {
                let (root, limit) = (root.clone(), limit.clone());
                let (sessions, address) = (sessions.clone(), address.clone());
                running.spawn(async move {
                    let _slot = limit.acquire().await?;
                    let outcome = run_job(&root, &job, &sessions, &address).await?;
                    println!(
                        "{:<9} {} {} {}{}: {}",
                        format!("{:?}", outcome.state).to_lowercase(),
                        outcome.integration,
                        outcome.target,
                        outcome.check,
                        job.variant.map(|v| format!("/{v}")).unwrap_or_default(),
                        outcome.summary
                    );
                    anyhow::Ok(outcome)
                });
            }
            let mut outcomes = Vec::new();
            while let Some(outcome) = running.join_next().await {
                outcomes.push(outcome??);
            }
            anyhow::Ok(outcomes)
        });
    }
    let mut fresh = Vec::new();
    while let Some(outcomes) = tasks.join_next().await {
        fresh.extend(outcomes??);
    }
    server.abort();

    let path = root.join("results/latest.json");
    // Several runs may finish at once; each adds its results in turn.
    let lock = std::fs::File::create(root.join("out/results.lock"))?;
    lock.lock()?;
    let mut report = Report::load(&path)?;
    report.merge(fresh);
    let all = self::jobs(
        &adapters,
        &Choice {
            integration: None,
            check: None,
            target: None,
            parallel: 1,
        },
    );
    report.results.retain(|old| {
        all.iter().any(|job| {
            old.key()
                == (
                    &job.adapter.id,
                    job.check,
                    job.variant.as_deref(),
                    &job.target,
                )
        })
    });
    for adapter in &adapters {
        for check in &CHECKS {
            if !adapter.checks.iter().any(|offered| offered == check.id) {
                report.results.push(Outcome {
                    integration: adapter.id.clone(),
                    check: check.id.to_owned(),
                    variant: None,
                    target: "release".to_owned(),
                    state: State::Na,
                    summary: "This integration has no feature for this check.".to_owned(),
                    basis: check.basis.to_owned(),
                    runs: 0,
                    upstream: Vec::new(),
                    timeline: Vec::new(),
                });
            }
        }
    }
    link_upstream(root, &mut report)?;
    report.checks = judge::described();
    report.integrations = adapters
        .iter()
        .map(|adapter| {
            let target = |name: &str| adapter.targets.get(name).cloned().flatten();
            json!({
                "id": adapter.id, "name": adapter.name, "language": adapter.language,
                "repo": adapter.repo,
                "release": target("release").map(|release| release["version"].clone()),
                "main": target("main").map(|main| main["commit"].clone()),
            })
        })
        .collect();
    let now = std::process::Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()?;
    report.generated_at = String::from_utf8(now.stdout)?.trim().to_owned();
    report.save(&path)?;
    Ok(report)
}
