use std::path::Path;

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};

use super::{Client, Result, STT_MODEL, TTS_MODEL};

#[derive(Debug, Deserialize)]
pub struct Transcript {
    pub transcript: String,
    pub language_code: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TtsRequest {
    pub text: String,
    pub language_code: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
}

impl TtsRequest {
    pub fn new(text: impl Into<String>, language_code: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            language_code: language_code.into(),
            model: TTS_MODEL.to_owned(),
            speaker: None,
        }
    }
}

#[derive(Deserialize)]
struct TtsResponse {
    audios: Vec<String>,
}

impl Client {
    pub async fn transcribe(&self, audio: &Path, mode: &str) -> Result<Transcript> {
        let form = Form::new()
            .text("model", STT_MODEL)
            .text("mode", mode.to_owned())
            .text("language_code", "unknown")
            .part("file", Part::file(audio).await?);
        self.send(self.http.post(self.url("/speech-to-text")).multipart(form))
            .await
    }
    pub async fn speak(&self, request: &TtsRequest) -> Result<Vec<u8>> {
        let response: TtsResponse = self.post_json("/text-to-speech", request).await?;
        Ok(BASE64_STANDARD.decode(response.audios.concat())?)
    }
}
