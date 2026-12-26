# Sarvam hackathon

A Rust project built on [Sarvam AI](https://docs.sarvam.ai/) for the Sarvam Year-End Hackathon.

## Setup

1. Create an API key at <https://indus.sarvam.ai/key-management>. Sarvam shows it only once.
2. Run `cp .env.example .env` and paste the key into `.env`, which git ignores.
3. Run `cargo run -- check` to confirm that Sarvam accepts the key. This call is free.

## Commands

These use your Sarvam credits.

```sh
cargo run -- chat "Suggest a 10 minute morning routine"
cargo run -- translate "Good morning" --to ta-IN
cargo run -- speak "नमस्ते" --lang hi-IN
cargo run -- transcribe out/speech.wav
cargo run -- ask out/speech.wav
```

`ask` transcribes a spoken question with Saaras, answers it with Sarvam 105B and saves a spoken reply made with Bulbul.

## Layout

- `src/sarvam/`: typed client for chat, translation, text to speech and speech to text
- `src/main.rs`: command-line tool for trying the client
- `tests/client.rs`: tests against a mock server, which need no key or credits

## Development

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```
