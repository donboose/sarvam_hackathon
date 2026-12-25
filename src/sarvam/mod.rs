mod chat;
mod error;
mod speech;
mod text;

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, de::DeserializeOwned};

pub use chat::{ChatRequest, ChatResponse, Choice, Message, Reply, Usage};
pub use error::{Error, Result};
pub use speech::{Transcript, TtsRequest};
pub use text::{TranslateRequest, Translation};

pub const BASE_URL: &str = "https://api.sarvam.ai";
pub const CHAT_MODEL: &str = "sarvam-105b";
pub const STT_MODEL: &str = "saaras:v4";
pub const TTS_MODEL: &str = "bulbul:v4-flash";
pub const TRANSLATE_MODEL: &str = "sarvam-translate:v1";
#[derive(Clone, Debug)]
pub struct Client {
    http: reqwest::Client,
    base_url: String,
}

#[derive(Debug, Deserialize)]
pub struct Model {
    pub id: String,
    pub owned_by: String,
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<Model>,
}

impl Client {
    pub fn new(api_key: &str) -> Result<Self> {
        Self::with_base_url(api_key, BASE_URL)
    }
    pub fn with_base_url(api_key: &str, base_url: &str) -> Result<Self> {
        let api_key = api_key.trim();
        if api_key.is_empty() {
            return Err(Error::InvalidKey);
        }
        let mut key = HeaderValue::from_str(api_key).map_err(|_| Error::InvalidKey)?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("api-subscription-key", key);

        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }
    pub async fn models(&self) -> Result<Vec<Model>> {
        let list: ModelList = self.send(self.http.get(self.url("/v2/models"))).await?;
        Ok(list.data)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<T> {
        self.send(self.http.post(self.url(path)).json(body)).await
    }

    async fn send<T: DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T> {
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::from_body(status, &response.text().await?));
        }
        Ok(response.json().await?)
    }
}
