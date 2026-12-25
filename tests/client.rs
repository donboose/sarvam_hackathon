use sarvam_hackathon::sarvam::{ChatRequest, Client, Error, Message, TranslateRequest, TtsRequest};
use serde_json::json;
use wiremock::matchers::{body_json, body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn setup() -> (MockServer, Client) {
    let server = MockServer::start().await;
    let client = Client::with_base_url("test-key", &server.uri()).unwrap();
    (server, client)
}

#[tokio::test]
async fn chat_sends_key_and_reads_reply() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/v2/chat/completions"))
        .and(header("api-subscription-key", "test-key"))
        .and(body_json(json!({
            "model": "sarvam-105b",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 4096
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "1", "object": "chat.completion", "created": 1, "model": "sarvam-105b",
            "choices": [{
                "index": 0,
                "finish_reason": "stop",
                "message": {"role": "assistant", "content": "namaste"}
            }]
        })))
        .mount(&server)
        .await;

    let request = ChatRequest::new(vec![Message::user("hi")]);
    let response = client.chat(&request).await.unwrap();
    assert_eq!(
        response.choices[0].message.content.as_deref(),
        Some("namaste")
    );
}

#[tokio::test]
async fn translate_reads_text() {
    let (server, client) = setup().await;
    Mock::given(path("/translate"))
        .and(body_json(json!({
            "input": "hello",
            "source_language_code": "en-IN",
            "target_language_code": "hi-IN",
            "model": "sarvam-translate:v1"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "request_id": null, "translated_text": "नमस्ते", "source_language_code": "en-IN"
        })))
        .mount(&server)
        .await;

    let request = TranslateRequest::new("hello", "en-IN", "hi-IN");
    assert_eq!(
        client.translate(&request).await.unwrap().translated_text,
        "नमस्ते"
    );
}

#[tokio::test]
async fn speak_decodes_audio() {
    let (server, client) = setup().await;
    Mock::given(path("/text-to-speech"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"request_id": null, "audios": ["UklGRg=="]})),
        )
        .mount(&server)
        .await;

    let audio = client
        .speak(&TtsRequest::new("नमस्ते", "hi-IN"))
        .await
        .unwrap();
    assert_eq!(audio, b"RIFF");
}

#[tokio::test]
async fn transcribe_uploads_file() {
    let (server, client) = setup().await;
    Mock::given(path("/speech-to-text"))
        .and(body_string_contains("saaras:v4"))
        .and(body_string_contains("filename=\"clip.wav\""))
        .and(body_string_contains("Content-Type: audio/wav"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "request_id": null, "transcript": "hello", "language_code": "en-IN"
        })))
        .mount(&server)
        .await;

    let clip = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("clip.wav");
    std::fs::write(&clip, b"RIFF").unwrap();
    let result = client.transcribe(&clip, "transcribe").await.unwrap();
    assert_eq!(result.transcript, "hello");
}

#[tokio::test]
async fn api_error_keeps_code_and_message() {
    let (server, client) = setup().await;
    Mock::given(path("/v2/models"))
        .respond_with(ResponseTemplate::new(402).set_body_json(json!({
            "error": {"message": "No credits available.", "code": "insufficient_quota_error"}
        })))
        .mount(&server)
        .await;

    match client.models().await.unwrap_err() {
        Error::Api {
            status,
            code,
            message,
        } => {
            assert_eq!(status, 402);
            assert_eq!(code, "insufficient_quota_error");
            assert_eq!(message, "No credits available.");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn key_is_validated_and_hidden() {
    assert!(matches!(Client::new("  "), Err(Error::InvalidKey)));
    assert!(!format!("{:?}", Client::new("secret-key").unwrap()).contains("secret-key"));
}
