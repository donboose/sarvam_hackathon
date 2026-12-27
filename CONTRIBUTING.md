# Contributing

## If a result is wrong

Open an issue with the integration, the check and what you expected. Run the test yourself first if you can; each result page shows the command.

## Add an integration

Create a folder in `adapters/` with four files. `adapters/pipecat` is a good example.

- **`adapter.json`**: name, language, repository, pinned versions, and the checks that apply. List `variants` when a check covers several APIs or models.
- **`setup.sh <release|main>`**: builds an isolated environment in `.envs/`.
- **`run.sh <release|main>`**: starts the adapter.
- **The adapter**: reads one JSON object from standard input, uses the integration as an app would, and prints what the app sees as JSON lines.

An adapter must:

- use the integration's public interface and never patch it, except to point it at the test server
- report what happened, and never decide whether it passed
- leave out checks for features the integration doesn't have

Then run it:

```sh
cargo run -- test your-integration
```

Read the timeline in `results/latest.json` before trusting a failure. The mistake is often in the adapter or the fake server.

## Change the fake server

It must behave like the real Sarvam. Record a session with `cargo run --bin record`, then make `cargo test -p dobara-fake` pass.

## Before you open a pull request

```sh
scripts/check.sh
```
