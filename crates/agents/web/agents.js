"use strict";
const $ = (id) => document.getElementById(id);
const el = (name, props = {}, ...kids) => {
  const node = Object.assign(document.createElement(name), props);
  node.append(...kids.filter((kid) => kid != null));
  return node;
};
const ROLES = {
  translator: "Translator", scout: "Scout", ranker: "Prism", reproducer: "Reproducer",
  judge: "Judge", fixer: "Fixer", skeptic: "Skeptic", reporter: "Reporter",
};
const MODELS = { "deepseekv4.1-flash-1017": "DeepSeek V4.1 Flash", "glm5.3": "GLM-5.3", "sarvam-105b": "Sarvam 105B" };
const FIXED = { ranker: "Sarvam Prism", judge: "Plain code, no AI" };
const STATES = {
  waiting: "Waiting", ready: "Ready", thinking: "Thinking", writing: "Writing", running: "Running a command",
  stalled: "Stalled", done: "Done", failed: "Failed", skipped: "Not needed",
};
const BUSY = new Set(["thinking", "writing", "running"]);
const calm = matchMedia("(prefers-reduced-motion: reduce)");

let events = [];
let shown = 0;      // how many events are on screen
let time = 0;       // playhead, in ms
let live = false;   // still receiving
let follow = true;  // playhead sticks to the newest event
let playing = true;
let speed = 8;
let arrived = 0;    // when the last live event came, to keep the clock moving
let picked = null;  // chosen by the person; otherwise the busiest agent is shown
let selected = null;
let world;
let source;
let canSpeak = false; // only where the agents run, not on the public page

const fresh = () => ({ tasks: [], ended: null });
const end = () => {
  const last = events.length ? events[events.length - 1].ms : 0;
  return live ? last + Math.min(performance.now() - arrived, 60000) : last;
};
const clock = (ms) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

// ---- What has happened up to the playhead

function apply(event) {
  const task = world.tasks[event.id];
  switch (event.type) {
    case "run":
      $("asked").textContent = event.question;
      $("asked").classList.toggle("indic", event.mode === "indic");
      break;
    case "english":
      world.language = event.language;
      $("english").textContent = `In English: ${event.text}`;
      $("english").hidden = false;
      break;
    case "task": {
      const made = { ...event.task, spans: [], model: FIXED[event.task.role], feed: [], bins: new Map(), cost: 0, born: event.ms };
      world.tasks.push(made);
      addLane(made);
      break;
    }
    case "state": {
      const last = task.spans.at(-1);
      if (last) last.to = event.ms;
      task.state = event.state;
      if (!["waiting", "ready"].includes(event.state)) task.spans.push({ state: event.state, from: event.ms, to: null });
      if (["done", "failed", "skipped"].includes(event.state)) task.ended = event.ms;
      if (event.state === "thinking" && task.started == null) task.started = event.ms;
      task.been ??= new Set(["waiting"]);
      task.been.add(event.state);
      if (event.why) task.feed.push({ kind: "move", text: `${STATES[event.state]}: ${event.why}`, bad: ["stalled", "failed"].includes(event.state) });
      break;
    }
    case "model": task.model = MODELS[event.model] ?? event.model; break;
    case "text": {
      bump(task, event.ms, event.text.length);
      const last = task.feed.at(-1);
      if (last?.kind === event.kind) last.text += event.text;
      else task.feed.push({ kind: event.kind, text: event.text });
      break;
    }
    case "tool":
      bump(task, event.ms, 160);
      task.feed.push({ kind: "tool", call: event.call, about: event.about, command: event.command });
      break;
    case "tool_done": {
      bump(task, event.ms, 120);
      const tool = task.feed.find((item) => item.call === event.call);
      if (tool) Object.assign(tool, { output: event.output, took: event.took, failed: event.failed });
      break;
    }
    case "cost": if (task) task.cost += event.rupees; break;
    case "sent_back": task.feed.push({ kind: "move", text: `Sent back: ${event.why}`, bad: true }); break;
    case "ranking":
      task.feed.push({ kind: "write", text: event.ranking.map((r) => `${Math.round(r.score * 100)}%  ${r.title}`).join("\n") });
      break;
    case "finding":
      task.verdict = event.proven ? "Proven" : "Not proven";
      task.refused = !event.proven;
      task.feed.push({
        kind: "write",
        text: event.proven
          ? "Proven. It fails as you have it, and works with one change, against the same Sarvam."
          : `Not proven.\n${event.whys.map((w) => `${w.suspect}: ${w.why}`).join("\n")}`,
      });
      if (event.proven) world.finding = event;
      break;
    case "fix":
      task.verdict = event.proven ? "The fix works" : "Refused";
      task.refused = !event.proven;
      task.feed.push({ kind: "write", text: event.proven ? "The same test now passes." : event.why });
      if (event.proven) world.fix = event;
      break;
    case "review": world.review = event.review; break;
    case "report": world.report = event; break;
    case "problem": world.problem = event.text; break;
    case "end": world.ended = event; break;
  }
}

function bump(task, ms, size) {
  const bin = Math.floor(ms / 250);
  task.bins.set(bin, (task.bins.get(bin) ?? 0) + size);
}

function reset() {
  world = fresh();
  shown = 0;
  selected = null;
  $("lanes").replaceChildren();
  $("english").hidden = true;
}

function goTo(ms) {
  if (ms < time) reset();
  time = ms;
  const before = shown;
  while (shown < events.length && events[shown].ms <= time) apply(events[shown++]);
  if (shown !== before || before === 0) update();
}

// ---- Drawing

function addLane(task) {
  const button = el("button", { type: "button" });
  button.append(el("span", { className: "dot" }), el("strong"), el("small"));
  button.addEventListener("click", () => {
    picked = picked === task.id ? null : task.id;
    update();
  });
  $("lanes").append(el("li", {}, button));
  task.button = button;
}

function line(task) {
  if (task.state === "running") {
    const tool = task.feed.findLast((item) => item.kind === "tool" && item.output == null);
    if (tool?.about) return tool.about;
  }
  if (task.verdict) return task.verdict;
  if (task.state === "done") return `Done in ${span(task)}`;
  return STATES[task.state];
}
const span = (task) => {
  const seconds = Math.round(((task.ended ?? time) - (task.started ?? task.born)) / 1000);
  return seconds < 1 ? "under a second" : seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${seconds % 60} s`;
};

function update() {
  for (const task of world.tasks) {
    const [dot, name, about] = task.button.children;
    dot.dataset.s = task.refused && task.state === "done" ? "refused" : task.state;
    name.textContent = `${ROLES[task.role]}: ${task.about}`;
    name.title = task.about;
    about.textContent = line(task);
  }
  const busy = world.tasks.filter((task) => BUSY.has(task.state));
  const next = world.tasks[picked] ?? busy.find((task) => task.id === selected) ?? busy[0] ?? (world.ended ? world.tasks.at(-1) : world.tasks[selected]) ?? world.tasks[0];
  selected = next?.id ?? null;
  for (const task of world.tasks) task.button.setAttribute("aria-pressed", task.id === selected);
  if (next) {
    drawFeed(next);
    drawMachine(next);
  }
  drawAnswer();
  drawProof();
}

let feedOf = null;
function drawFeed(task) {
  const box = $("feed");
  $("feed-title").textContent = `${ROLES[task.role]}${task.model ? `, ${task.model}` : ""}`;
  const stuck = feedOf !== task || box.scrollTop + box.clientHeight > box.scrollHeight - 60;
  if (feedOf !== task) box.replaceChildren();
  feedOf = task;
  if (!task.feed.length) {
    box.replaceChildren(el("p", { className: "move", textContent: task.state === "waiting" ? "This task starts when the ones before it are finished." : "Starting…" }));
    return;
  }
  if (box.firstChild && !box.firstChild.item) box.replaceChildren();
  task.feed.forEach((item, at) => {
    let node = box.children[at];
    if (!node) {
      node = item.kind === "tool"
        ? el("div", { className: "tool" }, el("p", {}, item.about || "Command", el("span")), el("pre", { textContent: item.command }))
        : el("p", { className: item.bad ? "bad" : item.kind });
      node.item = true;
      box.append(node);
    }
    if (item.kind === "tool") {
      if (item.output != null && !node.finished) {
        node.finished = true;
        node.querySelector("span").textContent = item.took == null ? "" : `${(item.took / 1000).toFixed(1)} s`;
        node.append(el("pre", { textContent: item.output || "No output" }));
      }
    } else if (node.size !== item.text.length + (task.state === "done")) {
      node.size = item.text.length + (task.state === "done");
      const answer = item.kind === "write" && task.state === "done" ? readable(item.text) : null;
      if (answer) node.replaceWith(Object.assign(answer, { item: true, size: node.size }));
      else node.textContent = item.text;
    }
  });
  if (stuck) box.scrollTop = box.scrollHeight;
}

// Agents finish with JSON for the orchestrator. People get it as a list.
function readable(text) {
  const from = text.search(/(```json\s*)?\{\s*"/);
  if (from < 0) return null;
  let value;
  try {
    value = JSON.parse(text.slice(text.indexOf("{", from), text.lastIndexOf("}") + 1));
  } catch {
    return null;
  }
  const show = (value) => {
    if (Array.isArray(value)) return el("ol", {}, ...value.map((item) => el("li", {}, show(item))));
    if (value && typeof value === "object") {
      return el("dl", {}, ...Object.entries(value).filter(([, v]) => v !== "" && v != null)
        .flatMap(([name, v]) => [el("dt", { textContent: name.replaceAll("_", " ") }), el("dd", {}, show(v))]));
    }
    return value === true ? "yes" : value === false ? "no" : String(value);
  };
  const said = text.slice(0, from).trim();
  return el("div", { className: "answer" }, said ? el("p", { className: "write", textContent: said }) : null, show(value));
}

const BOXES = {
  waiting: [58, 20], ready: [170, 20], skipped: [282, 20],
  thinking: [170, 92], writing: [58, 160], running: [282, 160],
  stalled: [170, 224], failed: [282, 290], done: [58, 290],
};
const ARROWS = [
  "M104 20H122", "M218 20H234", "M170 36V74", "M134 108L98 142", "M86 142L132 108", "M206 108L244 142", "M254 142L212 108",
  "M106 154H232", "M232 166H108", "M96 178L130 208", "M244 178L210 208", "M170 110V206", "M124 218C-6 200 -6 60 128 32",
  "M206 242L252 272", "M58 178V272", "M282 178V272",
];
function drawMachine(task) {
  const box = $("machine");
  if (!box.firstChild) {
    box.innerHTML = `<svg viewBox="0 0 340 312" role="img"><defs><marker id="tip" viewBox="0 0 6 6" refX="5" refY="3" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0L6 3L0 6z"/></marker></defs>${
      ARROWS.map((d) => `<path d="${d}"/>`).join("")}${
      Object.entries(BOXES).map(([state, [x, y]]) => `<g data-s="${state}"><rect x="${x - 46}" y="${y - 16}" width="92" height="32" rx="8"/><text x="${x}" y="${y}">${state === "running" ? "Running" : STATES[state]}</text></g>`).join("")}</svg>`;
  }
  box.firstChild.setAttribute("aria-label", `${ROLES[task.role]} is now: ${STATES[task.state]}`);
  for (const group of box.querySelectorAll("g")) {
    const state = group.dataset.s;
    group.setAttribute("class", state === task.state ? "now" : task.been?.has(state) ? "been" : "");
  }
}

let answered;
function drawAnswer() {
  const box = $("answer");
  const key = world.report ?? world.problem ?? (world.ended?.how === "stopped" ? "stopped" : null);
  if (key === answered) return;
  answered = key;
  box.hidden = !key;
  if (!key) return;
  if (!world.report) {
    box.className = "";
    box.replaceChildren(el("h2", { textContent: world.problem ? "The agents could not finish" : "You stopped the agents" }), el("p", { textContent: world.problem ?? "What they found so far is below." }));
    return;
  }
  const { report } = world.report;
  const proven = Boolean(world.finding);
  box.className = "";
  const status = !proven ? "Not proven" : world.fix ? "Proven, and the fix passes the same test" : "Proven";
  const doubt = world.review?.agrees === false && world.review.doubt;
  box.replaceChildren(
    ...[
      report.local && el("p", { className: "local", textContent: report.local }),
      report.local && canSpeak && speaker(report.local, world.language),
      el("div", { className: "verdict" }, el("h2", { textContent: report.headline }),
        el("p", { className: proven ? "sure" : "unsure", textContent: status })),
      el("p", { textContent: report.answer }),
      !report.local && canSpeak && speaker(`${report.headline}. ${report.answer}`, "en-IN"),
      report.do_now && el("pre", { className: "block", textContent: report.do_now }),
      report.do_now && copy(report.do_now, "Copy the change"),
      doubt && el("p", { className: "note", textContent: `A second model is not fully convinced: ${doubt}` }),
      proven && report.issue_title && el("details", {}, el("summary", { textContent: "Bug report you can send" }),
        el("pre", { className: "block", textContent: `${report.issue_title}\n\n${report.issue_body ?? ""}` }), copy(`${report.issue_title}\n\n${report.issue_body ?? ""}`, "Copy the report")),
    ].filter(Boolean),
  );
}

function copy(text, label) {
  const button = el("button", { type: "button", className: "copy", textContent: label });
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
    } catch {
      button.textContent = "Could not copy";
    }
    setTimeout(() => (button.textContent = label), 2000);
  });
  return button;
}

let proved;
function drawProof() {
  const key = world.finding && (world.fix ?? world.finding);
  if (key === proved) return;
  proved = key;
  const box = $("proof");
  box.hidden = !key;
  if (!key) return;
  const { broken, control, answer } = world.finding;
  const card = (title, proof, word) => {
    const works = proof.exit === 0;
    return el("div", { className: works ? "" : "bad" }, el("h3", { textContent: title }), el("b", { textContent: word ?? (works ? "Works" : "Fails") }),
      el("p", { textContent: proof.says ?? (works ? "The person gets a working result." : proof.refusals[0] ? `Sarvam said: ${proof.refusals[0]}` : proof.last) }));
  };
  const scripts = Object.entries(broken.files).filter(([name]) => name !== "fix.patch");
  box.replaceChildren(
    el("h2", { textContent: "The same test, run again" }),
    el("p", { textContent: "Dobara reads these results from the sandbox itself, not from what an agent says." }),
    el("div", { className: "runs" }, card("As you have it", broken), card("With one thing changed", control), world.fix && card("With the fix", { exit: 0, says: "The test itself was not changed." })),
    answer.where && el("p", { textContent: `Where: ${answer.where}` }),
    ...scripts.map(([name, text]) => el("details", {}, el("summary", { textContent: name }), el("pre", { className: "block", textContent: text }))),
  );
  if (world.fix) {
    const patch = el("pre", { className: "block" });
    for (const row of world.fix.patch.split("\n")) {
      patch.append(el("span", { className: /^\+(?!\+\+)/.test(row) ? "add" : /^-(?!--)/.test(row) ? "del" : "", textContent: `${row}\n` }));
    }
    box.append(el("details", { open: true }, el("summary", { textContent: "The fix" }), patch));
  }
}

// One canvas behind all lanes: each agent's activity as a waveform, and curves for the hand-overs.
let colours;
const readColours = () => {
  const style = getComputedStyle(document.documentElement);
  colours = Object.fromEntries(["thinking", "writing", "running", "done", "failed", "stalled", "idle", "line", "ink", "raised"].map((name) => [name, style.getPropertyValue(`--${name}`).trim()]));
};
let range = 60000;
function drawWaves(now) {
  const canvas = $("waves");
  const box = $("tracks");
  const width = box.clientWidth;
  const height = box.clientHeight;
  const dots = devicePixelRatio || 1;
  if (canvas.width !== Math.round(width * dots) || canvas.height !== Math.round(height * dots)) {
    canvas.width = Math.round(width * dots);
    canvas.height = Math.round(height * dots);
  }
  const pen = canvas.getContext("2d");
  pen.setTransform(dots, 0, 0, dots, 0, 0);
  pen.clearRect(0, 0, width, height);
  if (!world.tasks.length) return;
  const wide = width > 780;
  const left = wide ? 262 : 16;
  const right = width - 18;
  const lane = wide ? 64 : 104;
  const middle = (row) => row * lane + (wide ? lane / 2 : 76);
  // A recording shows its whole length; a live run zooms out as it grows.
  const want = live ? Math.max(60000, end() * 1.12) : Math.max(1000, end());
  range += (want - range) * (calm.matches || Math.abs(want - range) < 50 ? 1 : 0.08);
  const x = (ms) => left + (ms / range) * (right - left);

  for (const task of world.tasks) {
    const y = middle(task.id);
    for (const need of task.needs) {
      const from = world.tasks[need];
      if (from?.ended == null || task.started == null) continue;
      const [x1, y1, x2] = [x(from.ended), middle(need), x(task.started)];
      const lit = task.id === selected || need === selected;
      pen.strokeStyle = lit ? colours.ink : colours.idle;
      pen.globalAlpha = lit ? 0.9 : 0.4;
      pen.lineWidth = lit ? 1.6 : 1.2;
      pen.beginPath();
      pen.moveTo(x1, y1);
      const bend = Math.max(10, Math.min(36, (x2 - x1) / 2 + 12));
      pen.bezierCurveTo(x1 + bend, y1, x2 - bend, y, x2, y);
      pen.stroke();
      // The hand-over itself: a bead runs down the wire for a moment.
      const age = (time - task.started) / (live ? 1 : speed) / 700;
      if (age >= 0 && age < 1 && !calm.matches) {
        const u = 1 - age;
        const at = (a, b, c, d) => u * u * u * a + 3 * u * u * age * b + 3 * u * age * age * c + age * age * age * d;
        pen.globalAlpha = 1;
        pen.fillStyle = colours.ink;
        pen.beginPath();
        pen.arc(at(x1, x1 + bend, x2 - bend, x2), at(y1, y1, y, y), 4, 0, 7);
        pen.fill();
      }
    }
  }
  pen.globalAlpha = 1;
  for (const task of world.tasks) {
    const y = middle(task.id);
    const most = wide ? 24 : 20;
    for (const part of task.spans) {
      const from = x(part.from);
      if (["done", "failed", "skipped"].includes(part.state)) {
        pen.fillStyle = part.state === "done" && task.refused ? colours.failed : colours[part.state] ?? colours.idle;
        pen.beginPath();
        pen.arc(from, y, 5, 0, 7);
        pen.fill();
        pen.lineWidth = 2;
        pen.strokeStyle = colours.raised;
        pen.stroke();
        continue;
      }
      const to = x(part.to ?? time);
      pen.fillStyle = colours[part.state];
      const step = 4;
      for (let at = Math.ceil(from / step) * step; at < Math.max(to, from + step); at += step) {
        const t0 = ((at - left) / (right - left)) * range;
        const t1 = ((at + step - left) / (right - left)) * range;
        let size = 0;
        for (let bin = Math.floor(t0 / 250); bin <= Math.floor(t1 / 250); bin++) size += task.bins.get(bin) ?? 0;
        size /= Math.max(1, (t1 - t0) / 250);
        // Commands have no words, so they hum at a steady level.
        const hum = part.state === "running" ? 7 + 3 * Math.sin(at / 5 + (part.to == null && !calm.matches ? now / 160 : 0)) : 2;
        const tall = Math.min(most, Math.max(hum, Math.log1p(size / 12) * 6.5));
        pen.beginPath();
        pen.roundRect(at, y - tall, 2.6, tall * 2, 1.3);
        pen.fill();
      }
    }
  }
  pen.fillStyle = colours.ink;
  pen.globalAlpha = 0.55;
  pen.fillRect(x(Math.min(time, range)), 0, 1.5, height);
  pen.globalAlpha = 1;
}

let before = performance.now();
let second = -1;
function frame(now) {
  const passed = Math.min(now - before, 250);
  before = now;
  if (events.length && !$("stage").hidden) {
    const last = end();
    if (follow && live) goTo(last);
    else if (playing && time < last) goTo(Math.min(last, time + passed * speed));
    if (!live && time >= last && playing) setPlaying(false);
    drawWaves(now);
    if (document.activeElement !== $("seek") || playing) $("seek").value = last ? (time / last) * 1000 : 0;
    const whole = Math.floor(time / 1000);
    if (whole !== second) {
      second = whole;
      $("clock").textContent = `${clock(time)} of ${clock(last)}`;
      $("seek").setAttribute("aria-valuetext", clock(time));
    }
    $("live").hidden = !live || follow;
    $("stop").hidden = !live;
  }
  requestAnimationFrame(frame);
}

function setPlaying(on) {
  playing = on;
  if (!on) follow = false;
  $("play").classList.toggle("paused", !on);
  $("play").setAttribute("aria-label", on ? "Pause" : "Play");
}

// ---- Runs

function open(isLive) {
  source?.close();
  events = [];
  live = isLive;
  follow = isLive;
  time = 0;
  picked = null;
  range = 60000;
  answered = proved = undefined;
  feedOf = null;
  reset();
  setPlaying(true);
  follow = isLive;
  arrived = performance.now();
  $("speed").hidden = isLive;
  $("ask").hidden = true;
  $("stage").hidden = false;
  scrollTo(0, 0);
}

function receive(text) {
  const event = JSON.parse(text);
  events.push(event);
  arrived = performance.now();
  if (event.type === "end") {
    live = false;
    source?.close();
    $("speed").hidden = false;
  }
}

function watch(id) {
  open(true);
  source = new EventSource(`api/runs/${id}/events`);
  source.onopen = () => {
    // A reconnect sends everything again.
    events = [];
    time = 0;
    reset();
  };
  source.onmessage = (message) => receive(message.data);
  $("stop").onclick = () => fetch(`api/runs/${id}/stop`, { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
}

async function replay(name) {
  const answer = await fetch(`recordings/${encodeURIComponent(name)}.jsonl`);
  if (!answer.ok) return showStart("That recording could not be found.");
  const lines = (await answer.text()).split("\n").filter(Boolean);
  open(false);
  events = lines.map((text) => JSON.parse(text));
  range = Math.max(1000, end());
}

function showStart(problem = "") {
  source?.close();
  events = [];
  live = false;
  $("ask").hidden = false;
  $("stage").hidden = true;
  $("problem").textContent = problem;
}

function route() {
  const [, kind, id] = location.hash.match(/^#(run|watch)=([\w-]+)$/) ?? [];
  if (kind === "run") watch(id);
  else if (kind === "watch") replay(id);
  else showStart();
}

$("play").onclick = () => {
  if (!playing && time >= end()) goTo(0);
  setPlaying(!playing);
};
$("speed").onclick = () => {
  speed = { 1: 4, 4: 8, 8: 20, 20: 1 }[speed];
  $("speed").textContent = `${speed}×`;
};
$("live").onclick = () => {
  setPlaying(true);
  follow = true;
};
$("seek").oninput = () => {
  follow = false;
  goTo(($("seek").value / 1000) * end());
  if (live) setPlaying(false);
};
let recorder;
async function listen() {
  const mic = $("mic");
  if (recorder) return recorder.stop();
  $("problem").textContent = "";
  let stream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  } catch {
    $("problem").textContent = "The browser did not allow the microphone.";
    return;
  }
  const parts = [];
  recorder = new MediaRecorder(stream);
  const limit = setTimeout(() => recorder?.stop(), 28000);
  recorder.ondataavailable = (event) => parts.push(event.data);
  recorder.onstop = async () => {
    clearTimeout(limit);
    const kind = recorder.mimeType;
    recorder = null;
    for (const track of stream.getTracks()) track.stop();
    mic.classList.remove("on");
    mic.textContent = "Writing it down…";
    mic.disabled = true;
    try {
      const answer = await fetch("api/listen", { method: "POST", headers: { "content-type": kind }, body: new Blob(parts, { type: kind }) });
      const body = await answer.json();
      if (!answer.ok) throw new Error(body.error);
      const box = $("question");
      box.value = `${box.value} ${body.text}`.trim();
      if (body.language && !body.language.startsWith("en")) document.querySelector("input[value=indic]").checked = true;
      note();
    } catch (error) {
      $("problem").textContent = error.message || "Sarvam could not be reached. Try again.";
    }
    mic.disabled = false;
    mic.textContent = "Speak";
  };
  recorder.start();
  mic.classList.add("on");
  mic.textContent = "Stop and use this";
}
$("mic").onclick = listen;

function speaker(text, language) {
  const button = el("button", { type: "button", className: "copy", textContent: "Listen" });
  let sound;
  button.addEventListener("click", async () => {
    if (sound && !sound.paused) {
      sound.pause();
      button.textContent = "Listen";
      return;
    }
    if (!sound) {
      button.disabled = true;
      button.textContent = "Preparing…";
      try {
        const answer = await fetch("api/speak", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ text, language }) });
        if (!answer.ok) throw new Error((await answer.json()).error);
        sound = new Audio(URL.createObjectURL(await answer.blob()));
        sound.onended = () => (button.textContent = "Listen");
      } catch (error) {
        button.textContent = error.message || "Could not speak";
        button.disabled = false;
        return;
      }
      button.disabled = false;
    }
    sound.play();
    button.textContent = "Pause";
  });
  return button;
}

const note = () => {
  const indic = document.querySelector("input[name=mode]:checked").value === "indic";
  $("mode-note").textContent = indic
    ? "Write in any Indian language. Sarvam 105B passes it to the agents and explains the answer in your language."
    : "Your words go straight to DeepSeek and GLM.";
};
for (const input of document.querySelectorAll("input[name=mode]")) input.onchange = note;
$("form").onsubmit = async (event) => {
  event.preventDefault();
  const send = event.submitter ?? $("form").querySelector(".main");
  send.disabled = true;
  $("problem").textContent = "";
  try {
    const answer = await fetch("api/runs", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ question: $("question").value, mode: document.querySelector("input[name=mode]:checked").value }),
    });
    const body = await answer.json();
    if (!answer.ok) throw new Error(body.error);
    location.hash = `run=${body.id}`;
  } catch (error) {
    $("problem").textContent = error.message || "The agents could not be reached. Try again.";
  } finally {
    send.disabled = false;
  }
};

async function start() {
  readColours();
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", readColours);
  note();
  addEventListener("hashchange", route);
  route();
  requestAnimationFrame(frame);
  fetch("api/voice").then((answer) => {
    canSpeak = answer.ok;
    $("mic").hidden = !answer.ok || !navigator.mediaDevices || !window.MediaRecorder;
    $("form").hidden = !answer.ok;
    $("only-watch").hidden = answer.ok;
    answered = undefined;
  }, () => {});
  try {
    const list = await (await fetch("recordings/index.json")).json();
    $("recordings").replaceChildren(...list.map((run) => el("li", {}, el("a", { href: `#watch=${run.id}` },
      el("strong", { textContent: run.question }), el("time", { textContent: clock(run.seconds * 1000) }), el("span", { textContent: run.headline })))));
    $("recorded").hidden = !list.length;
  } catch { /* The page works without recordings. */ }
}
start();
