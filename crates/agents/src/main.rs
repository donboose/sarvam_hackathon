use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use dobara_agents::github::GitHub;
use dobara_agents::kit::Kit;
use dobara_agents::log::Log;
use dobara_agents::managed::{self, Managed, Patience};
use dobara_agents::prism::Prism;
use dobara_agents::run::{Mode, Run, Team};
use dobara_agents::server::{App, router};
use dobara_agents::status::{self, Status};
use dobara_agents::voice::Voice;
use dobara_web::files::Files;
use tokio::net::TcpListener;

const SARVAM_URL: &str = "https://api.sarvam.ai";

/// Opens the agents tab on this computer, or asks one question here. Uses your Sarvam credits.
#[derive(Parser)]
struct Args {
    /// Ask this here instead of opening the page.
    question: Option<String>,
    #[arg(long, default_value_t = 8090)]
    port: u16,
    #[arg(long, default_value = "crates/agents/recordings")]
    recordings: PathBuf,
    /// The results site, built by dobara-site.
    #[arg(long, default_value = "dist")]
    dist: PathBuf,
    /// Pass the question and answer through Sarvam 105B.
    #[arg(long)]
    indic: bool,
    /// Give no new work to agents after this many rupees.
    #[arg(long, default_value_t = 20.0)]
    max_rupees: f64,
    #[arg(long, default_value = "target/release/dobara-fake")]
    fake: PathBuf,
    #[arg(long, default_value = "out/agents")]
    out: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    dotenvy::dotenv().ok();
    let key = std::env::var("SARVAM_API_KEY").context("set SARVAM_API_KEY in .env")?;
    let team = Arc::new(Team {
        managed: Managed::new(
            managed::BASE_URL,
            &key,
            args.out.join("known.json"),
            Patience::default(),
        )?,
        prism: Prism::new(SARVAM_URL, &key)?,
        status: Status::new(status::PAGE)?,
        kit: Kit::load(&args.fake)?,
        max_rupees: args.max_rupees,
    });
    let Some(question) = args.question else {
        let app = Arc::new(App {
            team,
            voice: Voice::new(
                SARVAM_URL,
                &key,
                std::env::var("DOBARA_TTS_MODEL").ok(),
                std::env::var("DOBARA_TTS_SPEAKER").ok(),
            )?,
            github: GitHub::new("gh"),
            out: args.out,
            recordings: args.recordings,
            site: Files::load(&args.dist).unwrap_or_default(),
            runs: Mutex::default(),
        });
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port)).await?;
        println!("Open http://localhost:{}/agents/", args.port);
        tokio::select! {
            served = axum::serve(listener, router(app.clone())) => served?,
            _ = tokio::signal::ctrl_c() => {}
        }
        // Leave no agent working after the page is gone.
        let runs: Vec<_> = app.runs.lock().unwrap().values().cloned().collect();
        for run in runs.iter().filter(|run| !run.is_over()) {
            run.stop();
            for _ in 0..50 {
                if run.is_over() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        return Ok(());
    };
    let id = managed::new_id();
    let id = &id[..8];
    let path = args.out.join(format!("{id}.jsonl"));
    println!("Recording to {}", path.display());
    let run = Run::new(id.to_owned(), team, Log::create(&path)?);
    let mode = if args.indic {
        Mode::Indic
    } else {
        Mode::English
    };
    let mut lines = run.log.watch();
    let mut shown = 0;
    let work = run.go(&question, mode);
    tokio::pin!(work);
    let mut over = false;
    while !over {
        tokio::select! {
            () = &mut work => over = true,
            _ = lines.changed() => {}
            _ = tokio::signal::ctrl_c() => run.stop(),
        }
        for line in run.log.from(shown) {
            shown += 1;
            if !line.contains(r#""type":"text""#) {
                println!("{}", line.chars().take(300).collect::<String>());
            }
        }
    }
    Ok(())
}
