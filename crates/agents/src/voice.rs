//! Speech in with Saaras, speech out with Bulbul.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};

const LISTENS: &str = "saaras:v3";
const SPEAKS: &str = "bulbul:v3";
/// The shortest limit of any voice model, with a little room.
const MOST_AT_ONCE: usize = 480;

pub struct Voice {
    http: reqwest::Client,
    base: String,
    key: String,
    model: String,
    speaker: Option<String>,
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

    pub async fn speak(&self, text: &str, language: &str) -> Result<Vec<u8>> {
        let language = full_code(language);
        let pieces = pieces(text, MOST_AT_ONCE);
        let sounds = pieces
            .iter()
            .map(|piece| self.speak_piece(piece, &language));
        join_wavs(futures_util::future::try_join_all(sounds).await?)
    }

    async fn speak_piece(&self, text: &str, language: &str) -> Result<Vec<u8>> {
        let mut body = json!({"text": text, "language_code": language, "model": self.model});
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

/// Joins WAV files that share one format.
fn join_wavs(sounds: Vec<Vec<u8>>) -> Result<Vec<u8>> {
    let mut joined = Vec::new();
    let mut size_at = 0;
    for sound in &sounds {
        let data = sound.windows(4).position(|name| name == b"data");
        let start = data.context("the sound is not a WAV file")? + 8;
        if joined.is_empty() {
            joined.extend_from_slice(sound.get(..start).context("the WAV file is cut short")?);
            size_at = start - 4;
        }
        joined.extend_from_slice(sound.get(start..).unwrap_or_default());
    }
    if joined.is_empty() {
        bail!("there was nothing to say");
    }
    let sizes = [(4, joined.len() - 8), (size_at, joined.len() - size_at - 4)];
    for (at, size) in sizes {
        joined[at..at + 4].copy_from_slice(&u32::try_from(size)?.to_le_bytes());
    }
    Ok(joined)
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
    fn sounds_join_into_one_file() {
        let wav = |sound: &[u8]| {
            let mut file = b"RIFF\0\0\0\0WAVEfmt data\0\0\0\0".to_vec();
            file.extend_from_slice(sound);
            file
        };
        let joined = join_wavs(vec![wav(b"ab"), wav(b"cd")]).unwrap();
        assert!(joined.ends_with(b"data\x04\0\0\0abcd"));
        assert_eq!(joined[4] as usize, joined.len() - 8);
        assert!(join_wavs(vec![b"no".to_vec()]).is_err());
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
