use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use dobara::runner::{self, Choice};
use dobara::sarvam::{ChatRequest, Client, Message, TranslateRequest, TtsRequest};

#[derive(Parser)]
#[command(about = "Find bugs shared by Sarvam integrations")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Test integrations against the fake Sarvam server (free, no key needed)")]
    Test {
        #[arg(help = "For example pipecat; leave out to test all")]
        integration: Option<String>,
        #[arg(help = "For example reconnect; leave out to run all")]
        check: Option<String>,
        #[arg(long, help = "release or main; leave out for both")]
        target: Option<String>,
        #[arg(long, default_value_t = 3, help = "How many tests to run at once")]
        parallel: usize,
    },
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
    #[command(about = "Answer a spoken question with a spoken reply in the same language")]
    Ask {
        file: PathBuf,
        #[arg(short, long, default_value = "out/reply.wav")]
        output: PathBuf,
    },
}

const VOICE_PROMPT: &str = "You are a friendly voice assistant. Reply in the language the user speaks, in one or two short sentences of plain text without markdown.";

async fn reply_text(client: &Client, messages: Vec<Message>) -> anyhow::Result<String> {
    let response = client.chat(&ChatRequest::new(messages)).await?;
    let choice = response
        .choices
        .into_iter()
        .next()
        .context("Sarvam returned no choices")?;
    match choice.message.content {
        Some(text) if !text.trim().is_empty() => Ok(text.trim().to_owned()),
        _ => bail!("no reply text (finish reason: {})", choice.finish_reason),
    }
}

fn save_audio(output: &Path, audio: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output, audio)
        .with_context(|| format!("could not write {}", output.display()))?;
    println!("Saved {}", output.display());
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if let Err(error) = dotenvy::dotenv()
        && !error.not_found()
    {
        return Err(error).context("could not load .env");
    }
    let cli = Cli::parse();
    if let Command::Test {
        integration,
        check,
        target,
        parallel,
    } = cli.command
    {
        let choice = Choice {
            integration,
            check,
            target,
            parallel,
        };
        let report = runner::run(&std::env::current_dir()?, choice).await?;
        println!("Saved {} results", report.results.len());
        return Ok(());
    }
    let key = std::env::var("SARVAM_API_KEY").unwrap_or_default();
    if key.trim().is_empty() {
        bail!(
            "SARVAM_API_KEY is not set. Copy .env.example to .env and paste a key from https://indus.sarvam.ai/key-management"
        );
    }
    let client = Client::new(&key)?;

    match cli.command {
        Command::Test { .. } => unreachable!("handled before the key is needed"),
        Command::Check => {
            let models = client.models().await?;
            println!("Key accepted. {} chat models available:", models.len());
            for model in models {
                println!("  {}", model.id);
            }
        }
        Command::Chat { prompt } => {
            println!(
                "{}",
                reply_text(&client, vec![Message::user(prompt)]).await?
            );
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
            save_audio(&output, &audio)?;
        }
        Command::Transcribe { file, mode } => {
            let result = client.transcribe(&file, &mode).await?;
            println!("{}", result.transcript);
            if let Some(language) = result.language_code {
                eprintln!("Detected language: {language}");
            }
        }
        Command::Ask { file, output } => {
            let question = client.transcribe(&file, "transcribe").await?;
            if question.transcript.trim().is_empty() {
                bail!("no speech found in {}", file.display());
            }
            println!("You: {}", question.transcript);
            let language = question
                .language_code
                .context("Sarvam could not detect the language")?;
            let messages = vec![
                Message::system(VOICE_PROMPT),
                Message::user(question.transcript),
            ];
            let reply = reply_text(&client, messages).await?;
            println!("Reply: {reply}");
            let audio = client.speak(&TtsRequest::new(reply, language)).await?;
            save_audio(&output, &audio)?;
        }
    }
    Ok(())
}
