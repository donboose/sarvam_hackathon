use reqwest::StatusCode;
use serde::Deserialize;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the Sarvam API key is empty or contains invalid characters")]
    InvalidKey,
    #[error("Sarvam returned {status} ({code}): {message}")]
    Api {
        status: StatusCode,
        code: String,
        message: String,
    },
    #[error("Sarvam returned audio that is not valid base64")]
    Audio(#[from] base64::DecodeError),
    #[error("could not read the audio file")]
    Io(#[from] std::io::Error),
    #[error("request to Sarvam failed")]
    Http(#[from] reqwest::Error),
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: String,
    message: String,
}

impl Error {
    pub(super) fn from_body(status: StatusCode, body: &str) -> Self {
        let (code, message) = match serde_json::from_str::<ErrorBody>(body) {
            Ok(ErrorBody { error }) => (error.code, error.message),
            Err(_) => ("unknown".to_owned(), body.to_owned()),
        };
        Self::Api {
            status,
            code,
            message,
        }
    }
}
