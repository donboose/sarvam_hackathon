# How Dobara works

[Back to the README](../README.md)

## The bug that started it

In February 2026, a developer reported that Sarvam speech to text in Pipecat [went dead partway through calls](https://github.com/pipecat-ai/pipecat/issues/3699). Pipecat added a fix within days. In May, LiveKit users [hit the same idle limit](https://github.com/livekit/agents/issues/5681) in a different plugin, and their report pointed back to Pipecat's fix. Nothing had carried the lesson across.

To the person whose call went silent, it just looks as if Sarvam failed.

## The window

The conversation and the agents at work are always in view. The pane beside them shows how they got there:

- **Graph:** the tasks the orchestrator made for this problem, and what each one waits for. It is redrawn when a finding changes the plan. Pick a task to read everything its agent wrote and ran.
- **States:** one state machine, with every agent sitting in the state it is in.
- **Activity:** all agents on one timeline, with every command.
- **Plan:** the same plan as a Markdown file, with each decision and its reason. While the agents work, you can change it: rewrite, remove or add a task, or stop one that is running.
- **Proof:** the test as you have it, with one change and with the fix, plus the files to run it yourself.
- **Pull request:** sends a tested fix to the project, and follows what happens to it there.
- **Cost and Usage:** rupees, tokens and time, by agent and by model, including what Prism read and scored.

Close the tabs you don't need with ×, and bring them back with +.

## From a fix to a merged pull request

1. **Open it.** Dobara checks that the fix still fits the project's code of today and lists similar open issues and pull requests. You see and edit the text, see the whole change, and then decide. It starts as a draft.
2. **Follow it.** Dobara reads the checks, reviews and comments every minute while the page is open, and says whether something came from a maintainer, a bot or somebody else.
3. **Take up feedback.** Pick what the agents should work on. They get your choice with the logs of the failed checks. A new fix must still pass the test that proved the fault.
4. **Update it.** You see the new change and a drafted reply before anything is sent. Commits that other people made in the pull request are never overwritten.

## Recorded investigations

Two real investigations are included, and watching them is free: open one and press **Replay**. The second was recorded before the orchestrator designed the graphs, so its graph is simpler.

- **LiveKit's JavaScript agent says nothing**, asked in Hindi. The plugin's default voice model has been retired by Sarvam. The agents' fix passes the test that caught it.
- **Every VoicEra call fails.** Sarvam isn't down: the app's default speech model is one its own version of Pipecat refuses. It was [reported in November](https://github.com/COSS-India/VoicEra/issues/214) and is still open.

## The agents

| Agent | Job | Model |
|---|---|---|
| Translator | Carries your words to the team and the answer back, in your language | Sarvam 105B |
| Orchestrator | Designs the graph for your problem, and changes it as results come in | DeepSeek V4.1 Flash |
| Scouts | Each reads one part of the problem and names suspects | DeepSeek V4.1 Flash |
| Prism | Puts the suspects in order, when there are many | Sarvam Prism |
| Reproducers | Make it fail in a sandbox, each testing one suspect | DeepSeek V4.1 Flash |
| Fixer | Writes a fix; up to three tries | DeepSeek V4.1 Flash |
| Skeptic | Looks for holes in the proof and the fix | GLM-5.3 |
| Reporter | Writes the answer and a bug report | DeepSeek V4.1 Flash |

- **You only get a verdict that was proved.** The same test must fail as you have it and work with one change, against the same Sarvam. Ordinary code decides this, reading the sandbox's own record and not what an agent says.
- **A fix counts only if the unchanged test passes with it.**
- **No two graphs need to be alike.** The orchestrator picks from five kinds of task: look, rank, test, fix and review. Up to three run at once, and a run has at most 12.
- **Every agent has a state, and one state machine moves them all.** An agent that goes silent is stopped and woken once. If that doesn't help, its task goes to another model.
- **It asks Sarvam first.** Before each round, Dobara reads [Sarvam's status page](https://status.sarvam.ai). If Sarvam reports a problem that explains yours, that is the answer. The page can lag behind, so "no problems" is not taken as proof.
- **You can steer.** Tell the orchestrator something at any time, or change the plan yourself. It cannot undo your changes. The rules for proof, the 12-task limit and the spending limit still hold.
- **You can carry on.** When the answer is there, ask a question about it or ask for a change. Questions are answered from what was found. Changes start only the work that is missing, and a new fix must still pass the earlier test.
- **Nothing is posted without you.** The agents have no access to GitHub. Only the buttons for pull requests post, with your own login.
- **Two modes.** In English, you talk to DeepSeek and GLM directly. In any Indian language, you can type or speak: Saaras writes it down, Sarvam 105B translates, and Bulbul reads the answer aloud.
- **The agents never get your API key.**

## How the results are made

1. **Collect.** Dobara gathers Sarvam bug fixes from each integration's repository.
2. **Ask.** GLM-5.3, on Sarvam's Token Factory, turns each fix into a yes/no question.
3. **Rank.** Sarvam Prism puts every question to every integration's source code and ranks the likeliest suspects.
4. **Test.** The real, unmodified integration runs against a fake Sarvam server that can drop connections and send errors.
5. **Judge.** Ordinary code compares what the app saw with what the server recorded. AI suggests where to look, but never decides a result.

### Is the fake server accurate?

It is built from recordings of the real Sarvam API, stored in [`fixtures/`](../fixtures). A test replays each recorded connection and compares the fake server's answers, error messages and close codes with Sarvam's. Checks that rely on documentation instead of a recording say so in their results.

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

## See the results

```sh
cargo run --release -p dobara-site   # builds the site from the saved results
cargo run --release -p dobara-web    # serves it
```

Open <http://localhost:8080>. Click any square to see what happened, then press **Replay** to watch it step by step. The language menu has English, Hindi, Hinglish and Tamil.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="result-dark.webp">
  <img src="result-light.webp" alt="A result page: Pipecat loses the call after a dropped connection in the release, and recovers on the main branch">
</picture>

## Run the tests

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

## Layout

- `adapters/`: runs each integration through its public interface
- `checks/`: links to known upstream issues and fixes
- `crates/agents`: the agent team, its state machine and the agents tab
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

## Put it online

```sh
DOBARA_ACCESS_CODE=<at least 12 characters> \
  target/release/dobara-agents --public <your host name> --total-rupees 100
```

This is for a small server behind a proxy with HTTPS. Anyone can watch the recordings. Asking the agents needs the access code, and all visitors together can spend at most `--total-rupees`. Pull requests are turned off. It uses about 25 MB of memory.

To tell people apart, give each group its own code: `DOBARA_ACCESS_CODE=team:<code>,judges:<code>`. The server's log then says whose code was used.

Some of Sarvam's addresses have no IPv6. If your server has only that, point `DOBARA_SARVAM_URL` and `DOBARA_STATUS_URL` at a proxy that passes calls on to `https://api.sarvam.ai` and `https://status.sarvam.ai`.
