use serde::{Deserialize, Serialize};

use super::{Client, Result, TRANSLATE_MODEL};

#[derive(Clone, Debug, Serialize)]
pub struct TranslateRequest {
    pub input: String,
    pub source_language_code: String,
    pub target_language_code: String,
    pub model: String,
}

impl TranslateRequest {
    pub fn new(
        input: impl Into<String>,
        source: impl Into<String>,
        target: impl Into<String>,
    ) -> Self {
        Self {
            input: input.into(),
            source_language_code: source.into(),
            target_language_code: target.into(),
            model: TRANSLATE_MODEL.to_owned(),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Translation {
    pub translated_text: String,
    pub source_language_code: String,
}

impl Client {
    pub async fn translate(&self, request: &TranslateRequest) -> Result<Translation> {
        self.post_json("/translate", request).await
    }
}
