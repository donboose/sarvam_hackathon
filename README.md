# Dobara

**One bug fixed. Every integration checked.**

Dobara is "Can I use" for [Sarvam AI](https://www.sarvam.ai/). It takes a bug that was fixed in one Sarvam integration and tests whether the others still have it.

> *Dobara* (दोबारा) means "again" in Hindi, as in "not this bug again".

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/grid-dark.png">
  <img src="docs/grid-light.png" alt="The Dobara grid: one row for each integration, one column for each check">
</picture>

## Why

Developers rarely call Sarvam directly. They use Pipecat, LiveKit, the Vercel AI SDK or one of many other wrappers, and each wrapper repeats the same mistakes on its own.

In February 2026, a developer reported that Sarvam speech to text in Pipecat [went dead partway through calls](https://github.com/pipecat-ai/pipecat/issues/3699). Pipecat added a fix within days. In May, LiveKit users [hit the same idle limit](https://github.com/livekit/agents/issues/5681) in a different plugin, and their report pointed back to Pipecat's fix. Nothing had carried the lesson across.

To the person whose call went silent, it just looks as if Sarvam failed.

## What it found

| Integration | Problem | Status |
|---|---|---|
| LiveKit Agents (JavaScript) 1.12.1 | Text to speech fails unless you choose a model. The default, `bulbul:v2`, has been retired by Sarvam. Pipecat and LiveKit's Python plugin already moved off it. | Still on the main branch |
| Pipecat 1.19.0 | When the older speech-to-text connection drops, the rest of the call is lost. | [Fixed](https://github.com/pipecat-ai/pipecat/pull/7648) on the main branch, not released |
| Pipecat 1.19.0 | On the same connection, the app never sees Sarvam's error message. | [Fix proposed](https://github.com/pipecat-ai/pipecat/pull/7382) |
| LiveKit Agents (Python) 1.9.7 | Realtime speech to text refuses Odia when it is written `od-IN`, the code Sarvam's other speech APIs use. | [Fix proposed](https://github.com/livekit/agents/pull/7857) |
| n8n community node 0.2.0 | When Sarvam rejects a request, the user sees only "Bad request", without Sarvam's explanation. A user [reported being stuck on it](https://github.com/sarvamai/n8n-sarvam-node/issues/3) in July. | [Fix proposed](https://github.com/sarvamai/n8n-sarvam-node/pull/18) |

The other ten integrations had nothing broken, though some lack a feature. Every failure was repeated three times. The full results, for 14 integrations, are in [`results/latest.json`](results/latest.json).

## Try it

You need [Rust](https://rustup.rs/), [uv](https://docs.astral.sh/uv/) and Node.js 24. You don't need a Sarvam key, and testing is free.

```sh
git clone https://github.com/donboose/sarvam_hackathon
cd sarvam_hackathon
```

### See the results

```sh
cargo run --release -p dobara-site   # builds the site from the saved results
cargo run --release -p dobara-web    # serves it
```

Open <http://localhost:8080>. Click any square to see what happened, then press **Replay** to watch it step by step. The language menu has English, Hindi, Hinglish and Tamil.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/result-dark.png">
  <img src="docs/result-light.png" alt="A result page: Pipecat loses the call after a dropped connection in the release, and recovers on the main branch">
</picture>

### Run a test

```sh
cargo run --release --bin dobara -- test pipecat reconnect
```

This installs the latest Pipecat release and its main branch, starts a call with each, and drops the connection. On the older connection, `reconnect/legacy`, the release loses the rest of the call and the main branch recovers.

```sh
cargo run --release --bin dobara -- test livekit-js defaults   # one check
cargo run --release --bin dobara -- test livekit-js            # one integration
cargo run --release --bin dobara -- test                       # everything
```

The first run of an integration takes longer, because it installs it. New results go to `results/latest.json`; build the site again to see them.

| Result | Meaning |
|---|---|
| `works` | It passed. |
| `broken` | It failed three times in a row. |
| `missing` | The integration doesn't offer this. |
| `differs` | It behaves differently from Sarvam, perhaps on purpose. |
| `untested` | The test could not finish. |
| `na` | The check doesn't apply. |

## How it works

1. **Collect.** Dobara gathers Sarvam bug fixes from each integration's repository.
2. **Ask.** GLM-5.3, on Sarvam's Token Factory, turns each fix into a yes/no question.
3. **Rank.** Sarvam Prism puts every question to every integration's source code and ranks the likeliest suspects.
4. **Test.** The real, unmodified integration runs against a fake Sarvam server that can drop connections and send errors.
5. **Judge.** Ordinary code compares what the app saw with what the server recorded. AI suggests where to look, but never decides a result.

### Is the fake server accurate?

It is built from recordings of the real Sarvam API, stored in [`fixtures/`](fixtures). A test replays each recorded connection and compares the fake server's answers, error messages and close codes with Sarvam's. Checks that rely on documentation instead of a recording say so in their results.

Two integrations need extra setup. n8n's node runs with n8n's real libraries but outside its editor, so we also confirmed its bug by hand in the n8n 2.49.9 editor. Bifrost runs with its own login turned off, because otherwise it refuses every request before reaching Sarvam.

### How good are the suspects?

They are leads, not findings. We tried Prism on 40 bugs that had already been fixed: its score fell after the fix in 35 of them. But when we read the code behind its top 25 new suspects, only 6 were real, and 3 were deliberate design. That is why nothing is reported until a test fails.

## Checks

| Check | Question |
|---|---|
| Reconnects | Does it carry on after the connection drops? |
| Shows errors | Does the app see Sarvam's error message? |
| Works by default | Does it work if you don't choose a model? |
| Current chat models | Can it use Sarvam's current chat models? |
| Odia | Does Odia work on every API? Some use `od-IN` and others `or-IN`. |
| Key terms | Can you list names and terms to listen for? |
| Interruptions | Does it stop talking when interrupted? |
| Honest confidence | Is the confidence score a real one? |

## Sarvam products used

- **Saaras and Bulbul:** the speech APIs being tested. Real sessions with them shape the fake server, and Bulbul speaks the test clips in Hindi, Hinglish, Tamil, Odia and English.
- **Token Factory:** the chat models being tested, and GLM-5.3 for writing questions.
- **Prism:** ranking suspects.

## Layout

- `adapters/`: runs each integration through its public interface
- `checks/`: links to known upstream issues and fixes
- `crates/collect`: gathers fixes, writes questions and ranks suspects
- `crates/fake`: the fake Sarvam server
- `crates/site`: builds the results site in English, Hindi, Hinglish and Tamil
- `crates/web`: a small web server for the site, sign-in and reruns
- `data/`: the questions and the pinned source versions
- `fixtures/`: recordings of the real Sarvam API
- `src/`: test runner, judge and Sarvam client

## Development

```sh
scripts/check.sh           # formatting, lint and tests
scripts/rerun.py --check   # which integrations have new versions
scripts/rerun.py           # retest those and rebuild the site
```

These run on your computer. `rerun.py` runs newly published third-party code, so use a machine or container without secrets.

To record new Sarvam sessions, copy `.env.example` to `.env`, add an [API key](https://indus.sarvam.ai/key-management) and run `cargo run --bin record -- <group>`. This uses a small amount of credit.

To add an integration, see the [contributor guide](CONTRIBUTING.md).

## Fair play

Dobara tests current code, repeats each failure and links to existing reports. If a result is wrong, please [open an issue](https://github.com/donboose/sarvam_hackathon/issues).

Built for the Sarvam Year-End Hackathon. It is not an official Sarvam project.

[MIT licence](LICENSE)
