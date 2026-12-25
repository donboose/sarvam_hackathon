use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use sarvam_hackathon::sarvam::{ChatRequest, Client, Message, TranslateRequest, TtsRequest};

#[derive(Parser)]
#[command(about = "Try Sarvam's APIs from the terminal")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Check that your API key works (free)")]
    Check,
    #[command(about = "Ask the chat model a question")]
    Chat { prompt: String },
    #[command(about = "Translate text")]
    Translate {
        text: String,
        #[arg(long, default_value = "en-IN")]
        from: String,
        #[arg(long, default_value = "hi-IN")]
        to: String,
    },
    #[command(about = "Turn text into a WAV file")]
    Speak {
        text: String,
        #[arg(long, default_value = "hi-IN")]
        lang: String,
        #[arg(long)]
        speaker: Option<String>,
        #[arg(short, long, default_value = "out/speech.wav")]
        output: PathBuf,
    },
    #[command(about = "Transcribe an audio clip of up to 30 seconds")]
    Transcribe {
        file: PathBuf,
        #[arg(
            help = "transcribe, translate, verbatim, translit or codemix",
            long,
            default_value = "transcribe"
        )]
        mode: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if let Err(error) = dotenvy::dotenv()
        && !error.not_found()
    {
        return Err(error).context("could not load .env");
    }
    let cli = Cli::parse();
    let key = std::env::var("SARVAM_API_KEY").unwrap_or_default();
    if key.trim().is_empty() {
        bail!(
            "SARVAM_API_KEY is not set. Copy .env.example to .env and paste a key from https://indus.sarvam.ai/key-management"
        );
    }
    let client = Client::new(&key)?;

    match cli.command {
        Command::Check => {
            let models = client.models().await?;
            println!("Key accepted. {} chat models available:", models.len());
            for model in models {
                println!("  {}", model.id);
            }
        }
        Command::Chat { prompt } => {
            let response = client
                .chat(&ChatRequest::new(vec![Message::user(prompt)]))
                .await?;
            let choice = response
                .choices
                .first()
                .context("Sarvam returned no choices")?;
            match &choice.message.content {
                Some(text) => println!("{text}"),
                None => bail!("no reply text (finish reason: {})", choice.finish_reason),
            }
        }
        Command::Translate { text, from, to } => {
            let translation = client
                .translate(&TranslateRequest::new(text, from, to))
                .await?;
            println!("{}", translation.translated_text);
        }
        Command::Speak {
            text,
            lang,
            speaker,
            output,
        } => {
            let mut request = TtsRequest::new(text, lang);
            request.speaker = speaker;
            let audio = client.speak(&request).await?;
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&output, audio)
                .with_context(|| format!("could not write {}", output.display()))?;
            println!("Saved {}", output.display());
        }
        Command::Transcribe { file, mode } => {
            let result = client.transcribe(&file, &mode).await?;
            println!("{}", result.transcript);
            if let Some(language) = result.language_code {
                eprintln!("Detected language: {language}");
            }
        }
    }
    Ok(())
}
