use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::Parser;

/// Builds the static Dobara site.
#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "results/latest.json")]
    results: PathBuf,
    #[arg(long, default_value = "dist")]
    out: PathBuf,
    /// Recorded agent runs for the agents tab.
    #[arg(long, default_value = "crates/agents/recordings")]
    recordings: PathBuf,
    /// The project on GitHub, for source and issue links.
    #[arg(long, default_value = "https://github.com/donboose/sarvam_hackathon")]
    repo: String,
    /// The GitHub Pages copy, linked from the 404 and bandwidth pages.
    #[arg(long, default_value = "https://donboose.github.io/sarvam_hackathon/")]
    pages_url: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    for url in [&args.repo, &args.pages_url] {
        ensure!(
            dobara_site::model::https(url).is_some(),
            "{url} is not an https address"
        );
    }
    let json = std::fs::read_to_string(&args.results)
        .with_context(|| format!("reading {}", args.results.display()))?;
    let results = dobara_site::model::Results::parse(&json)
        .with_context(|| format!("in {}", args.results.display()))?;
    let pages_url = format!("{}/", args.pages_url.trim_end_matches('/'));
    let mut files = dobara_site::render(&results, args.repo.trim_end_matches('/'), &pages_url);
    dobara_site::add_agents(&mut files, &args.recordings)?;
    let packed = dobara_site::pack(files);
    let report = dobara_site::measure(&packed);
    println!("{} pages", report.pages);
    for (name, (path, size)) in [
        ("Largest first visit", &report.first_visit),
        ("Largest details page", &report.details),
    ] {
        println!(
            "{name}: {} bytes Brotli, {} gzip ({path})",
            size.br, size.gz
        );
    }
    report.within_budget()?;
    dobara_site::write(&packed, &args.out)?;
    println!("Wrote {}", args.out.display());
    Ok(())
}
