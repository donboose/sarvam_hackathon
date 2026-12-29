// What has happened in an investigation up to one moment, built from its events.

/** Every sentence on screen goes through here, so it can be translated. */
export const t = (text, values = {}) => text.replace(/\{(\w+)\}/g, (_, name) => values[name]);

export const count = (n, one, many) => t(n === 1 ? one : many, { n });

export const ROLES = {
  orchestrator: { name: "Orchestrator", job: "Designs the graph for this problem and redraws it as results come in." },
  translator: { name: "Translator", job: "Carries the words between the person and the team." },
  scout: { name: "Scout", job: "Reads the software and lists what could cause this." },
  ranker: { name: "Prism", job: "Puts the suspects in order, likeliest first." },
  reproducer: { name: "Reproducer", job: "Makes one suspect fail, then makes it work with one change." },
  judge: { name: "Judge", job: "Reads the test results from the sandbox. It is plain code, so nobody can talk it round." },
  fixer: { name: "Fixer", job: "Changes the software until the same test passes." },
  skeptic: { name: "Skeptic", job: "Looks for holes in the proof and the fix." },
  reporter: { name: "Reporter", job: "Writes the answer from what was proven." },
};
const MODELS = {
  "deepseekv4.1-flash-1017": "DeepSeek V4.1 Flash", "glm5.3": "GLM-5.3", "sarvam-105b": "Sarvam 105B", "sarvam-prism": "Sarvam Prism",
};
export const modelName = (id) => MODELS[id] ?? id;
export const STATES = {
  waiting: "Waiting", ready: "Ready", thinking: "Thinking", writing: "Writing", running: "Running",
  stalled: "Stalled", done: "Done", failed: "Failed", skipped: "Not needed",
};
const BUSY = ["thinking", "writing", "running"];
const OVER = ["done", "failed", "skipped"];
export const isBusy = (task) => BUSY.includes(task.state);
export const isOver = (task) => OVER.includes(task.state);

export const clock = (ms) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;
export const lasted = (ms) => {
  const seconds = Math.floor(ms / 1000);
  if (seconds < 1) return t("under 1 s");
  return seconds < 60 ? t("{n} s", { n: seconds }) : t("{m} min {s} s", { m: Math.floor(seconds / 60), s: seconds % 60 });
};
export const rupees = (amount) => `₹${amount.toFixed(amount > 0 && amount < 0.1 ? 3 : 2)}`;
export const compact = (count) => count < 10000 ? count.toLocaleString("en") : count < 1e6 ? `${(count / 1000).toFixed(0)}K` : `${(count / 1e6).toFixed(1)}M`;

/** Text to read, as a title, one line that says it all, and short points. Older recordings only have sentences. */
export function brief(value, title = "") {
  if (value && typeof value === "object") return { title: value.title || title, tldr: value.tldr ?? "", points: (value.points ?? []).filter(Boolean) };
  // A quoted message stays in one piece, whatever it says.
  const whole = (value ?? "").replace(/(?<=^|\s)(['"])(?:(?!\1).){2,200}\1/g, (quote) => quote.replaceAll(" ", "\u0000"));
  const [tldr = "", ...points] = whole.split(/(?<=[.!?।]["')]?)\s+(?=\S)/).filter(Boolean).map((part) => part.replaceAll("\u0000", " "));
  return { title, tldr, points };
}

export class World {
  tasks = [];
  /** The turning points, in order. */
  moments = [];
  /** The conversation: what the person said each time, what happened then, and the answer. */
  turns = [{ question: "", moments: [], spent: 0, first: 0 }];
  /** Every fault with its own proof, fix and review. */
  faults = [];
  redraws = 0;
  counted = false;
  costs = [];
  /** Every call to Prism, as Dobara measured it. */
  prism = [];
  spent = 0;
  suspects = [];
  scores = new Map();
  unproven = [];
  /** Goes up when the graph changes. */
  shape = 0;
  software = "";
  question = "";
  ended = null;
  now = 0;

  get turn() {
    return this.turns.at(-1);
  }

  note(moment) {
    this.moments.push(moment);
    this.turn.moments.push(moment);
  }

  /** A decision counts as a redraw only once, and only if it changed the graph. */
  changed() {
    if (this.counted) return;
    this.counted = true;
    this.redraws++;
  }

  apply(event) {
    this.now = event.ms;
    const task = this.tasks[event.id];
    const say = (text, at = task, tone = "") => this.note({ ms: event.ms, text, id: at?.id, tone });
    switch (event.type) {
      case "run":
        Object.assign(this, { question: event.question, mode: event.mode, limit: event.limit });
        this.turn.question = event.question;
        break;
      case "follow":
        this.turns.push({ question: event.text, material: event.material, moments: [], spent: this.spent, first: this.tasks.length });
        Object.assign(this, { ended: null, problem: "", limit: event.limit, redraws: 0, planned: false });
        break;
      case "sarvam":
        this.turn.sarvam = event;
        break;
      case "english":
        if (this.turns.length === 1) this.english = event.text;
        this.language = event.language;
        Object.assign(this.turn, { english: event.text, language: event.language });
        say(t("Put the question into English"), this.tasks.find((one) => one?.role === "translator"));
        break;
      case "task":
        this.addTask(event);
        if (!["orchestrator", "reporter", "translator"].includes(event.task.role)) this.changed();
        break;
      case "redraw": {
        const { about, brief, needs } = event.task;
        const old = this.tasks[event.task.id];
        if (old.about !== about || `${old.needs}` !== `${needs}`) this.changed();
        Object.assign(old, { about, brief, needs });
        this.shape++;
        break;
      }
      case "plan":
        this.counted = false;
        if (event.say) this.note({ ms: event.ms, id: this.lead?.id, tone: "say", brief: brief(event.say, this.planned ? t("Next step") : t("The plan")) });
        this.planned = true;
        break;
      case "state": this.move(task, event, say); break;
      case "model": task.model = event.model; break;
      case "text": {
        bump(task, event.ms, event.text.length);
        const last = task.feed.at(-1);
        if (last?.kind === event.kind) last.text += event.text;
        else task.feed.push({ kind: event.kind, text: event.text });
        break;
      }
      case "tool":
        bump(task, event.ms, 160);
        task.commands.push({ ms: event.ms, id: task.id, call: event.call, about: event.about || describe(event), command: event.command });
        task.feed.push({ kind: "tool", tool: task.commands.at(-1) });
        break;
      case "tool_done": {
        bump(task, event.ms, 120);
        const tool = task.commands.find((tool) => tool.call === event.call);
        if (tool) Object.assign(tool, { output: event.output, took: event.took ?? event.ms - tool.ms, failed: event.failed });
        break;
      }
      case "cost":
        this.spent += event.rupees;
        task.cost += event.rupees;
        task.model ??= event.model;
        if (event.model === "sarvam-prism" && !event.tokens) {
          // Recordings made before Dobara read Prism's own count. Prism costs ₹4 for a million tokens.
          event = { ...event, guessed: true, tokens: { input: Math.round(event.rupees / 4e-6), cached: 0, output: 0 } };
        }
        if (event.measured) this.prism.push(event);
        this.costs.push({ ...event, model: event.model ?? task.model, total: this.spent });
        break;
      case "cost_known": {
        const cost = this.costs.find((cost) => cost.id === event.id && cost.guessed && !cost.tokens);
        Object.assign(cost, { rupees: event.rupees, tokens: event.tokens, guessed: false });
        this.spent = 0;
        task.cost = 0;
        for (const cost of this.costs) {
          this.spent += cost.rupees;
          cost.total = this.spent;
          if (cost.id === event.id) task.cost += cost.rupees;
        }
        break;
      }
      case "suspects": {
        const from = task ?? this.tasks.find((task) => task.role === "scout");
        this.software ||= event.software;
        this.suspects.push(...event.suspects.map((suspect) => ({ ...suspect, from: from.id })));
        say(event.suspects.length ? count(event.suspects.length, "Found 1 suspect", "Found {n} suspects") : t("Found nothing wrong here"), from);
        break;
      }
      case "ranking":
        for (const { title, score } of event.ranking) this.scores.set(title, score);
        task.feed.push({ kind: "write", text: event.ranking.map((r) => `${Math.round(r.score * 100)}%  ${r.title}`).join("\n") });
        say(t("Likeliest: {title}", { title: event.ranking[0]?.title }));
        break;
      case "sent_back":
        task.feed.push({ kind: "move", text: t("Sent back: {why}", { why: event.why }), bad: true });
        say(t("Sent back: {why}", { why: event.why }), task, "bad");
        break;
      case "finding": {
        // In older recordings the judge was a task of its own.
        const test = this.tasks[event.of] ?? task;
        task.verdict = event.proven ? "good" : "bad";
        if (event.proven) {
          test.proved = true;
          this.faults.push({ ...event, test: test.id, turn: this.turn });
        } else this.unproven.push(...(event.whys ?? [{ suspect: task.about, why: event.why }]));
        const words = event.proven ? t("Proven: it fails, and works with one change") : t("Not proven: {why}", { why: event.why ?? event.whys.map((why) => why.why).join(" ") });
        task.feed.push({ kind: "move", text: words, bad: !event.proven });
        say(words, task, event.proven ? "good" : "bad");
        break;
      }
      case "fix": {
        task.verdict = event.proven ? "good" : "bad";
        const fault = this.faults.find((fault) => this.waitsFor(task, fault.test) && !fault.fix) ?? this.faults.findLast((fault) => this.waitsFor(task, fault.test)) ?? this.faults.at(-1);
        if (event.proven && fault) Object.assign(fault, { fix: event, fixer: task.id });
        if (event.proven) Object.assign(this.turn, { fixed: true, patch: event.patch, fix: event, mended: fault });
        const words = event.proven ? t("The fix passes the same test") : t("The fix was refused: {why}", { why: event.why });
        task.feed.push({ kind: "move", text: words, bad: !event.proven });
        say(words, task, event.proven ? "good" : "bad");
        break;
      }
      case "review": {
        const fault = this.faults.find((fault) => this.waitsFor(task, fault.test) && !fault.review) ?? this.faults.at(-1);
        if (fault) fault.review = event.review;
        if (event.review) say(event.review.agrees ? t("Agrees with the proof and the fix") : t("Has a doubt: {doubt}", { doubt: event.review.doubt }), task, event.review.agrees ? "good" : "bad");
        break;
      }
      case "report": {
        const { headline, tldr, points, answer, local } = event.report;
        this.turn.report = { ...event.report, brief: brief(tldr == null ? answer : { tldr, points }, headline), local: local && brief(local, headline) };
        break;
      }
      case "steer": {
        const at = this.tasks[event.id];
        const text = { say: event.text, edit: t("Changed a task: {title}", event), drop: t("Removed a task: {title}", { title: at?.about }), add: t("Added a task: {title}", event) }[event.do];
        this.note({ ms: event.ms, text, tone: "you" });
        break;
      }
      case "problem": this.problem = event.text; break;
      case "end":
        this.ended = this.turn.ended = event;
        this.turn.cost = this.spent - this.turn.spent;
        this.turn.problem = this.problem;
        break;
    }
  }

  addTask({ task, ms }) {
    this.shape++;
    this.tasks.push({
      ...task, name: ROLES[task.role].name, born: ms, state: "waiting", spans: [{ state: "waiting", from: ms, to: null }], feed: [], commands: [], bins: new Map(), cost: 0,
      model: task.role === "ranker" ? "sarvam-prism" : null,
    });
  }

  get lead() {
    return this.tasks.findLast((task) => task.role === "orchestrator");
  }

  /** Tasks that were planned and dropped before anyone started them leave no trace in the graph. */
  get drawn() {
    return this.tasks.filter((task) => task.state !== "skipped" || task.started != null);
  }

  /** What the plan lists: everything but the orchestrator itself. */
  get listed() {
    return this.drawn.filter((task) => task.role !== "orchestrator");
  }

  /** The tasks of the last round that planned any work, with the earlier ones they build on. */
  get chart() {
    const work = ["scout", "ranker", "reproducer", "judge", "fixer", "skeptic"];
    const at = Math.max(0, this.turns.findLastIndex((turn, at) => {
      const end = this.turns[at + 1]?.first ?? Infinity;
      return this.drawn.some((task) => task.id >= turn.first && task.id < end && work.includes(task.role));
    }));
    const [from, to] = [this.turns[at].first, this.turns[at + 1]?.first ?? Infinity];
    const round = this.drawn.filter((task) => task.id >= from && task.id < to);
    const base = new Set(round.flatMap((task) => task.needs).filter((id) => id < from));
    return [...this.drawn.filter((task) => base.has(task.id)), ...round];
  }

  waitsFor(task, id) {
    return task.needs.some((need) => need === id || this.waitsFor(this.tasks[need], id));
  }

  move(task, event, say) {
    task.spans.at(-1).to = event.ms;
    task.spans.push({ state: event.state, from: event.ms, to: null, why: event.why });
    const before = task.state;
    task.state = event.state;
    if (event.state === "thinking" && task.started == null) {
      task.started = event.ms;
      if (!["judge", "orchestrator"].includes(task.role)) say(task.about, task, "start");
    }
    if (OVER.includes(event.state)) task.ended = event.ms;
    if (event.state === "skipped") this.shape++;
    if (event.why) task.feed.push({ kind: "move", text: `${t(STATES[event.state])}: ${event.why}`, bad: ["stalled", "failed"].includes(event.state) });
    if (event.state === "stalled") say(t("Went silent"), task, "bad");
    if (event.state === "failed") say(t("Could not finish: {why}", { why: event.why }), task, "bad");
    if (before === "stalled" && event.state === "ready") say(event.why);
    if (event.state === "skipped" && task.started != null) say(t("Stopped, because it was no longer needed"));
  }

  /** How long a task has been worked on, in ms. */
  worked(task, now) {
    return task.started == null ? 0 : (task.ended ?? now) - task.started;
  }

  /** How long a task spent in each state. */
  shares(task, now) {
    const shares = {};
    for (const span of task.spans) {
      if (!isOver({ state: span.state })) shares[span.state] = (shares[span.state] ?? 0) + (span.to ?? Math.max(now, span.from)) - span.from;
    }
    return shares;
  }

  /** What the person needs to know about a task, in a few words. */
  line(task, now) {
    if (task.state === "running") {
      const tool = task.commands.findLast((tool) => tool.output == null);
      return tool?.about || t("Running a command");
    }
    if (task.verdict) return task.verdict === "good" ? t("Passed") : t("Refused");
    if (task.proved) return t("Proven in {time}", { time: lasted(this.worked(task, now)) });
    if (task.state === "done") return t("Done in {time}", { time: lasted(this.worked(task, now)) });
    if (task.state === "skipped" && task.started != null) return t("Stopped");
    return t(STATES[task.state]);
  }

  /** The colour a task wears: its state, except that a judge's refusal shows as a failure. */
  look(task) {
    return task.state === "done" && task.verdict === "bad" ? "failed" : task.state;
  }

  /** The agent a tab shows until the person picks one. */
  get star() {
    return this.tasks.find((task) => isBusy(task) && task !== this.lead) ?? this.tasks.find((task) => task.proved) ?? this.tasks.findLast((task) => task.started != null) ?? this.tasks[0];
  }

  /** The orchestrator's plan as a Markdown file. It changes whenever the graph is redrawn. */
  plan(now) {
    const out = [`# ${t("Plan")}`, "", `> ${this.question}`, ""];
    if (this.english) out.push(t("In English: {text}", { text: this.english }), "");
    if (this.software) out.push(`**${t("Software")}:** ${this.software}`, "");
    const done = this.listed.filter((task) => task.state === "done").length;
    const busy = this.listed.filter(isBusy).map((task) => task.about);
    out.push(`**TL;DR:** ${t("{done} of {all} tasks done.", { done, all: this.listed.length })}${busy.length ? ` ${t("Now: {tasks}", { tasks: busy.join("; ") })}` : ""}`, "");
    out.push(`## ${t("Tasks")}`, "");
    for (const task of this.listed) {
      const after = task.needs.filter((id) => this.tasks[id].role !== "orchestrator").map((id) => this.tasks[id].about);
      out.push(`- [${task.state === "done" ? "x" : " "}] **${task.about}** (${t(task.name)}${task.state === "waiting" ? "" : `, ${this.line(task, now)}`})`);
      if (after.length) out.push(`   ${t("After: {tasks}", { tasks: after.join("; ") })}`);
    }
    out.push("");
    if (this.suspects.length) {
      out.push(`## ${t("Suspects")}`, "");
      const seen = [...this.suspects].sort((a, b) => (this.scores.get(b.title) ?? 0) - (this.scores.get(a.title) ?? 0));
      seen.forEach((one, at) => {
        const score = this.scores.get(one.title);
        out.push(`${at + 1}. **${one.title}**${score == null ? "" : `, ${Math.round(score * 100)}%`}`);
        if (one.where) out.push(`   \`${one.where}\``);
      });
      out.push("");
    }
    const said = this.moments.filter((moment) => moment.tone === "say");
    if (said.length) out.push(`## ${t("Decisions")}`, "", ...said.flatMap(({ ms, brief }) => [`- **${clock(ms)}** ${brief.title}`, ...[brief.tldr, ...brief.points].filter(Boolean).map((line) => `   ${line}`)]), "");
    out.push(`## ${t("Rules the plan cannot change")}`, "",
      `- ${t("A claim counts only when the test fails with the fault and passes with one change.")}`,
      `- ${t("A fix counts only when the same test passes. The fixer gets three tries.")}`,
      `- ${t("An agent silent for 60 seconds is woken once. Then another model takes its task.")}`);
    if (this.limit) out.push(`- ${t("No new work once ₹{limit} is spent.", { limit: this.limit })}`);
    return `${out.join("\n")}\n`;
  }
}

/** Some tools come without a description, only with the file they touch. */
function describe({ name, command }) {
  const file = command.match(/"path":\s*"([^"]+)"/)?.[1].split("/").at(-1);
  if (!file) return "";
  return { read_file: t("Read {file}", { file }), write_file: t("Write {file}", { file }), patch: t("Change {file}", { file }) }[name] ?? file;
}

function bump(task, ms, size) {
  const bin = Math.floor(ms / 250);
  task.bins.set(bin, (task.bins.get(bin) ?? 0) + size);
}
