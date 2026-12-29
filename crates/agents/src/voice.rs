//! Speech in with Saaras, speech out with Bulbul.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::body::Bytes;
use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};

const LISTENS: &str = "saaras:v3";
const SPEAKS: &str = "bulbul:v3";
/// The shortest limit of any voice model, with a little room.
const MOST_AT_ONCE: usize = 480;
const REMEMBERED: usize = 8;

pub struct Voice {
    http: reqwest::Client,
    base: String,
    key: String,
    model: String,
    speaker: Option<String>,
    /// The last answers that were read out, so that hearing one again costs nothing.
    said: Mutex<VecDeque<(String, Bytes)>>,
}

impl Voice {
    /// `model` and `speaker` replace the usual voice.
    pub fn new(
        base: &str,
        key: &str,
        model: Option<String>,
        speaker: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent("dobara")
                .timeout(Duration::from_secs(90))
                .build()?,
            base: base.trim_end_matches('/').to_owned(),
            key: key.to_owned(),
            model: model
                .filter(|model| !model.is_empty())
                .unwrap_or_else(|| SPEAKS.into()),
            speaker: speaker.filter(|speaker| !speaker.is_empty()),
            said: Mutex::default(),
        })
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value> {
        let request = request.header("api-subscription-key", &self.key);
        let answer = request.send().await.map_err(reqwest::Error::without_url)?;
        let status = answer.status();
        let body: Value = answer.json().await.unwrap_or_default();
        if !status.is_success() {
            let why = body["error"]["message"]
                .as_str()
                .unwrap_or("no reason given");
            bail!("Sarvam answered {status}: {why}");
        }
        Ok(body)
    }

    /// The words, in the language they were spoken in, and that language.
    pub async fn listen(&self, kind: &str, sound: Vec<u8>) -> Result<(String, Option<String>)> {
        let ending = kind.trim_start_matches("audio/").trim_start_matches("x-");
        let file = Part::bytes(sound)
            .file_name(format!("question.{ending}"))
            .mime_str(kind)?;
        let form = Form::new()
            .text("model", LISTENS)
            .text("mode", "transcribe")
            .text("language_code", "unknown")
            .part("file", file);
        let request = self.http.post(format!("{}/speech-to-text", self.base));
        let heard = self.send(request.multipart(form)).await?;
        let text = heard["transcript"].as_str().unwrap_or_default().trim();
        Ok((
            text.to_owned(),
            heard["language_code"].as_str().map(str::to_owned),
        ))
    }

    pub fn remembered(&self, text: &str, language: &str) -> Option<Bytes> {
        let name = format!("{language} {text}");
        let said = self.said.lock().unwrap();
        said.iter()
            .find(|(old, _)| *old == name)
            .map(|(_, sound)| sound.clone())
    }

    /// An MP3 with the text read out.
    pub async fn speak(&self, text: &str, language: &str) -> Result<Bytes> {
        let code = full_code(language);
        let pieces = pieces(text, MOST_AT_ONCE);
        let sounds = pieces.iter().map(|piece| self.speak_piece(piece, &code));
        let sounds = futures_util::future::try_join_all(sounds).await?;
        // MP3 is a row of frames that each stand alone, so the pieces can simply follow each other.
        let sound = Bytes::from(sounds.concat());
        if sound.is_empty() {
            bail!("there was nothing to say");
        }
        let mut said = self.said.lock().unwrap();
        said.push_front((format!("{language} {text}"), sound.clone()));
        said.truncate(REMEMBERED);
        Ok(sound)
    }

    async fn speak_piece(&self, text: &str, language: &str) -> Result<Vec<u8>> {
        let mut body = json!({"text": text, "language_code": language, "model": self.model, "output_audio_codec": "mp3"});
        if let Some(speaker) = &self.speaker {
            body["speaker"] = json!(speaker);
        }
        let request = self.http.post(format!("{}/text-to-speech", self.base));
        let spoken = self.send(request.json(&body)).await?;
        let sound = spoken["audios"][0].as_str().context("no sound came back")?;
        Ok(BASE64_STANDARD.decode(sound)?)
    }
}

/// Cuts at the ends of sentences where it can, and between words where it can't.
fn pieces(text: &str, most: usize) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut sentence_end = true;
    for word in text.split_whitespace() {
        let size = pieces.last().map_or(0, |piece| piece.chars().count());
        // Past the halfway mark, the next sentence starts a new piece.
        let full = size + 1 + word.chars().count() > most || (sentence_end && size > most / 2);
        match pieces.last_mut() {
            Some(piece) if !full => {
                piece.push(' ');
                piece.push_str(word);
            }
            _ => pieces.push(word.chars().take(most).collect()),
        }
        sentence_end = word.ends_with(['.', '?', '!', '।']);
    }
    pieces
}

/// Models write `hi`, `hi-Latn` or `hi-IN`; Sarvam wants `hi-IN`.
fn full_code(language: &str) -> String {
    let short = language
        .split(['-', '_'])
        .next()
        .unwrap_or("en")
        .to_lowercase();
    let short = match short.as_str() {
        "or" => "od",
        "" => "en",
        other => other,
    };
    format!("{short}-IN")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_answers_are_cut_at_sentences() {
        let text = "पहला वाक्य यहाँ है। दूसरा वाक्य यहाँ है। तीसरा।";
        let cut = pieces(text, 24);
        assert_eq!(cut, ["पहला वाक्य यहाँ है।", "दूसरा वाक्य यहाँ है।", "तीसरा।"]);
        assert_eq!(cut.join(" "), text);
        assert!(
            pieces(&"word ".repeat(400), 480)
                .iter()
                .all(|piece| piece.len() <= 480)
        );
        assert_eq!(pieces(&"x".repeat(900), 480)[0].len(), 480);
    }

    #[test]
    fn language_codes_become_sarvams() {
        for (from, to) in [
            ("hi", "hi-IN"),
            ("hi-Latn", "hi-IN"),
            ("or-IN", "od-IN"),
            ("ta_IN", "ta-IN"),
            ("", "en-IN"),
        ] {
            assert_eq!(full_code(from), to);
        }
    }
}
