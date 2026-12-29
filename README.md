<div align="center">

# Dobara

**Is it your wrapper, or is Sarvam to blame?**<br>
A team of Sarvam Managed Agents finds out, proves it and fixes it.

[**Open the live site**](https://dobara-518274746363.us-central1.run.app/agents/) · [**See its first pull request**](https://github.com/livekit/agents-js/pull/3323) · [**Browse the known bugs**](https://dobara-518274746363.us-central1.run.app)

</div>

https://github.com/user-attachments/assets/39cb5604-9bcb-4809-9d5a-8e291b8d1fdc

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/graph-dark.webp">
  <img src="docs/graph-light.webp" alt="An investigation at work: the conversation in the middle, and on the right the graph of tasks that the orchestrator drew for this problem">
</picture>

## The problem

Your voice agent is running, but it says nothing.

Most developers use [Sarvam AI](https://www.sarvam.ai/) through a wrapper such as LiveKit, Pipecat or n8n. When something breaks in between, they get silence instead of a reason. Sarvam gets the blame, or a day goes into looking.

## How Dobara helps

### 1. Say what goes wrong

Type or speak, in English or an Indian language. Dobara first checks whether Sarvam itself reports a problem.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/ask-dark.webp">
  <img src="docs/ask-light.webp" alt="The start page: Is it Sarvam, or is it your code? Below it are a box for the problem, a language switch, a microphone, and a line saying that Sarvam reports no problems">
</picture>

### 2. Watch the agents work

An orchestrator draws a plan for your exact problem, as in the first picture. Scouts read the code and the docs, Sarvam Prism ranks the suspects, and others try to make it fail in a sandbox. You can change the plan while they work.

### 3. Get proof, not an opinion

The same test must **fail as you have it** and **work with one change**. Ordinary code decides that, not AI. The fix must then pass the same test, unchanged.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/proof-dark.webp">
  <img src="docs/proof-light.webp" alt="A verdict in Hindi beside its proof: the test fails as the person has it, works with one change, and works with the fix">
</picture>

### 4. Send the fix

Ask for changes until you are happy, then open a pull request from Dobara. You see every word and every line first, and only your click sends it. Dobara then follows the checks and reviews, so the agents can work on the feedback.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pull-dark.webp">
  <img src="docs/pull-light.webp" alt="The Pull request tab, following pull request 3323 on LiveKit: its checks, its comments, and a button to let the agents work on them">
</picture>

## It has already found real bugs

A bug that was fixed in one wrapper is often still in the others. So Dobara also tests **14 Sarvam integrations** against **8 known kinds of bug**, and shows the results in English, Hindi, Hinglish and Tamil.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/grid-dark.webp">
  <img src="docs/grid-light.webp" alt="The grid of known bugs: one row for each integration, one column for each check">
</picture>

| Integration | Problem | Status |
|---|---|---|
| LiveKit Agents (JavaScript) 1.12.1 | Text to speech fails unless you choose a model. The default, `bulbul:v2`, has been retired by Sarvam. Pipecat and LiveKit's Python plugin already moved off it. | [Fix proposed](https://github.com/livekit/agents-js/pull/3323) by us |
| Pipecat 1.19.0 | When the older speech-to-text connection drops, the rest of the call is lost. | [Fixed](https://github.com/pipecat-ai/pipecat/pull/7648) on the main branch, not released |
| Pipecat 1.19.0 | On the same connection, the app never sees Sarvam's error message. | [Fix proposed](https://github.com/pipecat-ai/pipecat/pull/7382) |
| LiveKit Agents (Python) 1.9.7 | Realtime speech to text refuses Odia when it is written `od-IN`, the code Sarvam's other speech APIs use. | [Fix proposed](https://github.com/livekit/agents/pull/7857) |
| n8n community node 0.2.0 | When Sarvam rejects a request, the user sees only "Bad request", without Sarvam's explanation. A user [reported being stuck on it](https://github.com/sarvamai/n8n-sarvam-node/issues/3) in July. | [Fix proposed](https://github.com/sarvamai/n8n-sarvam-node/pull/18) |

The other ten integrations had nothing broken, though some lack a feature. Every failure was repeated three times.

## Built on Sarvam

| Product | What it does here |
|---|---|
| **Managed Agents** | The whole team: each agent works in its own sandbox |
| **Prism** | Ranks the suspects, so the likeliest is tested first |
| **Token Factory** | DeepSeek and GLM-5.3 are the minds of the agents |
| **Sarvam 105B** | Carries questions and answers between Indian languages and English |
| **Saaras** | Writes down what you say |
| **Bulbul** | Reads the answer aloud, and speaks the test clips |

## Try it

**Online:** [open the live site](https://dobara-518274746363.us-central1.run.app/agents/), pick the investigation and press **Replay**. It needs no login. Starting a new one spends our credits, so it needs an access code.

**On your computer:** you need [Rust](https://rustup.rs/), [uv](https://docs.astral.sh/uv/) and Node.js 24.

```sh
git clone https://github.com/donboose/sarvam_hackathon
cd sarvam_hackathon
cp .env.example .env    # add your Sarvam API key
scripts/agents.sh       # opens on http://localhost:8090/agents/
```

A new investigation takes about 7 to 10 minutes and ₹10 of your Sarvam credits. Watching the recorded ones is free. Opening pull requests also needs the [GitHub CLI](https://cli.github.com), logged in with `gh auth login`.

**Test an integration yourself.** This is free and needs no Sarvam key:

```sh
cargo run --release --bin dobara -- test livekit-js defaults
```

## Safe by design

- **Nothing is posted without you.** The agents have no GitHub access. Only your click sends something, with your own login.
- **Your API key stays with you.** The agents never get it.
- **Spending is limited.** No agent gets new work once a run reaches ₹20.
- **You can check everything.** Every command, decision and rupee is on the page, with the test files to run yourself.

## More

[How it works in detail](docs/how-it-works.md): the agents, how the results are made, all the commands, and putting it online.

Dobara (दोबारा) means "again": the same bug, in another wrapper.

Built for the Sarvam Year-End Hackathon. It is not an official Sarvam project. Only our team works on it, so we are not accepting contributions, but if a result is wrong, please [open an issue](https://github.com/donboose/sarvam_hackathon/issues).

[MIT licence](LICENSE)
