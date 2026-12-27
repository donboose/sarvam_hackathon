use std::{path::PathBuf, time::Duration};

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use dobara::sarvam::BASE_URL;
use dobara_collect::{
    ask::{self, Questions},
    collect::{self, Fixes, Kind, State},
    config,
    github::{self, GitHub},
    models::Models,
    rank::{self, Suspects},
    score, store,
};

#[derive(Parser)]
#[command(about = "Finds bugs that Sarvam integrations may share")]
struct Cli {
    #[arg(
        long,
        global = true,
        default_value = "data",
        help = "Folder for saved results"
    )]
    data: PathBuf,
    #[arg(
        long,
        global = true,
        default_value = "out",
        help = "Folder for the cache and usage log"
    )]
    out: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Save merged fixes and open issues from GitHub")]
    Collect,
    #[command(about = "Turn each bug fix into a yes/no question")]
    Ask {
        #[arg(
            long,
            help = "Only these pull requests, such as owner/name#12",
            value_delimiter = ','
        )]
        only: Vec<String>,
        #[arg(
            long,
            help = "Write questions for at most this many fixes, most promising first"
        )]
        limit: Option<usize>,
        #[command(flatten)]
        budget: Budget,
    },
    #[command(about = "Ask every question about every integration's source")]
    Rank {
        #[arg(long, default_value_t = 25, help = "How many suspects to print")]
        top: usize,
        #[command(flatten)]
        budget: Budget,
    },
    #[command(about = "Compare suspects with test results")]
    Score {
        #[arg(long, default_value = "results/latest.json")]
        results: PathBuf,
    },
}

#[derive(Args)]
struct Budget {
    #[arg(
        long,
        default_value_t = 5.0,
        help = "Stop before spending more than this"
    )]
    max_rupees: f64,
    #[arg(long, help = "Print the estimated cost and stop")]
    dry_run: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let data = |name: &str| cli.data.join(name);
    let (fixes, questions, suspects) = (
        data("fixes.json"),
        data("questions.json"),
        data("suspects.json"),
    );
    let github = || {
        let cache = cli.out.join("cache/github");
        GitHub::new(
            &github::token()?,
            github::API,
            cache,
            Duration::from_millis(200),
        )
    };
    let models = |budget: &Budget| {
        dotenvy::dotenv().ok();
        let key = std::env::var("SARVAM_API_KEY").context("set SARVAM_API_KEY in .env")?;
        // 550 ms between calls stays under 120 requests a minute.
        Models::new(
            &key,
            BASE_URL,
            &cli.out,
            budget.max_rupees,
            Duration::from_millis(550),
        )
    };
    let missing = |name: &str| format!("run `dobara-collect {name}` first");
    match &cli.command {
        Command::Collect => {
            let integrations = config::load(&data("integrations.json"))?;
            let saved = collect::run(&github()?, &integrations, &fixes).await?.fixes;
            let count = |kind, state| {
                saved
                    .iter()
                    .filter(|f| f.kind == kind && f.state == state)
                    .count()
            };
            println!(
                "{} merged pull requests, {} open pull requests, {} open issues",
                count(Kind::Pr, State::Merged),
                count(Kind::Pr, State::Open),
                count(Kind::Issue, State::Open)
            );
        }
        Command::Ask {
            only,
            limit,
            budget,
        } => {
            let saved: Fixes = store::read(&fixes)?.with_context(|| missing("collect"))?;
            let models = models(budget)?;
            let options = ask::Options {
                only: only.clone(),
                limit: *limit,
                dry_run: budget.dry_run,
            };
            let result = ask::run(&models, &saved, &options, &questions).await;
            println!("{}", models.report());
            result?;
        }
        Command::Rank { top, budget } => {
            let integrations = config::load(&data("integrations.json"))?;
            let saved: Questions = store::read(&questions)?.with_context(|| missing("ask"))?;
            let models = models(budget)?;
            let result = rank::run(
                &github()?,
                &models,
                &integrations,
                &saved,
                budget.dry_run,
                &suspects,
            )
            .await;
            println!("{}", models.report());
            for (index, suspect) in result?.suspects.iter().take(*top).enumerate() {
                let hit = &suspect.hit;
                println!(
                    "{:>3}. {:.2} {} {} {}",
                    index + 1,
                    hit.probability,
                    suspect.integration,
                    suspect.question,
                    hit.url
                );
            }
        }
        Command::Score { results } => {
            let ranked: Suspects = store::read(&suspects)?.with_context(|| missing("rank"))?;
            let saved: Questions = store::read(&questions)?.with_context(|| missing("ask"))?;
            let Some(score) = score::run(results, &ranked, &saved, &data("score.json"))? else {
                println!("no test results yet at {}", results.display());
                return Ok(());
            };
            let percent = |share: Option<f64>| {
                share.map_or("-".to_owned(), |share| format!("{:.0}%", share * 100.0))
            };
            println!("threshold  real  false alarms  missed  precision  recall");
            for row in &score.thresholds {
                println!(
                    "{:>9.2}  {:>4}  {:>12}  {:>6}  {:>9}  {:>6}",
                    row.threshold,
                    row.real,
                    row.false_alarms,
                    row.missed,
                    percent(row.precision),
                    percent(row.recall)
                );
            }
            println!(
                "{} integration and check pairs were both ranked and tested",
                score.pairs.len()
            );
        }
    }
    Ok(())
}
