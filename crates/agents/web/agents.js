// The window: the list of investigations, the conversation, and the pane with the details.
import { ROLES, STATES, World, clock, isOver, lasted, rupees, t } from "./world.js";
import { $, drawFeed, el, fold, glyph, icon, who, sarvamLine } from "./draw.js";
import { followPulls, waiting } from "./pull.js";
import { TABS, readColours } from "./tabs.js";
import { drawNow, drawThread } from "./thread.js";

const SPEEDS = [1, 4, 8, 20];
const PAUSED = 0;
const PLAYING = 1;
const FOLLOWING = 2; // sticks to the newest event of a live run

let events = [];
let world = new World();
let shown = 0;     // how many events the world has seen
let time = 0;      // the playhead, in ms
let live = false;
let mode = PAUSED;
let replaying = false;
let speed = 8;
let arrived = 0;   // when the last live event came, to keep the clock moving
let tab = "graph";
let current = "";  // the open investigation, like "watch=livekit-silent"
let source;
let speaks = false; // only where the agents run, not on the public page
let sends = false;  // pull requests, only on the person's own computer
let dirty = true;
const boxes = {};

const end = () => {
  const last = events.length ? events[events.length - 1].ms : 0;
  return live ? last + Math.min(performance.now() - arrived, 60000) : last;
};

/** When the latest round began. */
const began = () => events.findLast((event) => event.type === "follow")?.ms ?? 0;

// What the panes may see and do.
const app = {
  open: null,
  get now() { return time; },
  get end() { return end(); },
  get live() { return live; },
  get speaker() { return speaks ? speaker : null; },
  /** Opens one agent's own work in the details pane, or goes back to the tab. */
  inspect(id) {
    app.open = id === app.open ? null : id;
    $("agent").hidden = app.open == null;
    $("view").hidden = app.open != null;
    if (app.open != null) {
      setPanes({ detail: true });
      show("detail");
      $("agent").focus({ preventScroll: true });
    }
    dirty = true;
  },
  /** Where to ask for a pull request. Only for investigations made on this computer that are over. */
  get pulls() { return sends && !live && !replaying && current.startsWith("run=") ? (fix) => `api/runs/${current.split("=")[1]}/pull/${fix}` : null; },
  get run() { return current.split("=")[1]; },
  get here() { return sends; },
  /** Follows the new round of the open investigation. */
  again() {
    watch(app.run);
    showTab(tab);
    listRuns();
  },
  redraw() { dirty = true; },
  /** The plan can change until the orchestrator is done. */
  get steerable() { return live && !world.ended && !(world.lead && isOver(world.lead)); },
  /** Sends a change to the running agents. Returns what went wrong, or nothing. */
  steer: (change) => post("steer", change),
};

async function post(what, body) {
  try {
    const answer = await fetch(`api/runs/${current.split("=")[1]}/${what}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    return answer.ok ? "" : (await answer.json()).error;
  } catch {
    return t("The agents could not be reached. Try again.");
  }
}

/** On a small screen only one pane fits. */
const show = (view) => (document.body.dataset.view = view);

function goTo(ms) {
  if (ms < time) {
    world = new World();
    shown = 0;
  }
  time = ms;
  const before = shown;
  while (shown < events.length && events[shown].ms <= time) world.apply(events[shown++]);
  if (shown !== before || ms === 0) dirty = true;
  if (app.open != null && !world.tasks[app.open]) app.inspect(app.open);
}

function setMode(next) {
  mode = next;
  dirty = true;
  $("play").classList.toggle("paused", mode === PAUSED);
  $("play").setAttribute("aria-label", mode === PAUSED ? t("Play") : t("Pause"));
}

// ---- Drawing

// Which panes and tabs are open is kept for the next visit.
const saved = (() => {
  try {
    return JSON.parse(localStorage.getItem("dobara-window")) ?? {};
  } catch {
    return {};
  }
})();
const panes = { side: saved.side !== false, detail: saved.detail !== false, closed: (saved.closed ?? []).filter((id) => Object.hasOwn(TABS, id)) };
const opened = () => Object.keys(TABS).filter((id) => !panes.closed.includes(id));

function setPanes(change = {}) {
  Object.assign(panes, change);
  document.body.classList.toggle("no-side", !panes.side);
  document.body.classList.toggle("no-detail", !panes.detail);
  dirty = true;
  try {
    localStorage.setItem("dobara-window", JSON.stringify(panes));
  } catch {
    // Without storage the choice lasts until the page closes.
  }
}

function pick(id) {
  if (app.open != null) app.inspect(app.open);
  history.replaceState(null, "", `#${current}/${id}`);
  showTab(id);
}

function closeTab(id) {
  const before = opened();
  const left = before.filter((one) => one !== id);
  setPanes({ closed: [...panes.closed, id], detail: left.length > 0 });
  if (left.length) {
    pick(id === tab ? left[Math.min(before.indexOf(id), left.length - 1)] : tab);
    $("tabs").querySelector("[aria-selected=true]").focus();
  } else {
    show("talk");
    $("show-detail").focus();
  }
}

function buildTabs() {
  $("tabs").replaceChildren(...opened().map((id) => {
    const name = t(TABS[id].name);
    const button = el("button", { type: "button", role: "tab", title: name }, glyph(TABS[id].glyph), el("span", { textContent: name }));
    button.dataset.id = id;
    button.addEventListener("click", () => pick(id));
    const close = el("button", { type: "button", className: "shut", tabIndex: -1, title: t("Close this tab"), ariaLabel: t("Close {name}", { name }) }, glyph("close"));
    close.addEventListener("click", () => closeTab(id));
    return el("div", { className: "one", role: "presentation" }, button, close);
  }));
  $("more").hidden = !panes.closed.length;
  $("more-menu").hidden = true;
  $("more").setAttribute("aria-expanded", "false");
  $("more-menu").replaceChildren(...Object.keys(TABS).filter((id) => panes.closed.includes(id)).map((id) => {
    const item = el("button", { type: "button", role: "menuitem" }, glyph(TABS[id].glyph), t(TABS[id].name));
    item.addEventListener("click", () => pick(id));
    return item;
  }));
}
$("tabs").addEventListener("keydown", (event) => {
  if (event.key === "Delete") return closeTab(tab);
  const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
  if (!step) return;
  const all = opened();
  pick(all[(all.indexOf(tab) + step + all.length) % all.length]);
  $("tabs").querySelector("[aria-selected=true]").focus();
});
function toggleMenu(isOpen) {
  $("more-menu").hidden = !isOpen;
  $("more").setAttribute("aria-expanded", isOpen);
  if (isOpen) $("more-menu").firstChild.focus();
}
$("more").onclick = () => toggleMenu($("more-menu").hidden);
$("more-menu").addEventListener("keydown", (event) => {
  const step = { ArrowDown: "nextElementSibling", ArrowUp: "previousElementSibling" }[event.key];
  if (step) document.activeElement[step]?.focus();
  if (event.key !== "Escape") return;
  event.stopPropagation();
  toggleMenu(false);
  $("more").focus();
});
addEventListener("pointerdown", (event) => {
  if (!$("more-menu").hidden && !event.target.closest("#more-menu, #more")) toggleMenu(false);
});

function showTab(id) {
  tab = id;
  // A link to a closed tab opens it again.
  if (panes.closed.includes(id)) setPanes({ closed: panes.closed.filter((one) => one !== id) });
  buildTabs();
  for (const button of $("tabs").querySelectorAll("[role=tab]")) {
    button.setAttribute("aria-selected", button.dataset.id === id);
    button.tabIndex = button.dataset.id === id ? 0 : -1;
  }
  boxes[id] ??= el("div", { className: `tab ${id}` });
  $("view").replaceChildren(boxes[id]);
  dirty = true;
}

function drawAgent() {
  const task = world.tasks[app.open];
  if (!task) return;
  if ($("agent-icon").task !== task) {
    $("agent-icon").task = task;
    $("agent-icon").replaceChildren(icon(task.role, "mid"));
    $("agent-back").replaceChildren(glyph("back"), t(TABS[tab].name));
  }
  $("agent-icon").firstChild.dataset.s = world.look(task);
  $("agent-name").textContent = task.about;
  $("agent-role").textContent = `${t(task.name)}. ${t(ROLES[task.role].job)}`;
  const facts = [["State", t(STATES[task.state])], ["Runs on", who(task)], ["Time", lasted(world.worked(task, time))], ["Cost", task.cost ? rupees(task.cost) : ""], ["Commands", task.commands.length]];
  $("agent-facts").replaceChildren(...facts.filter(([, value]) => value).map(([name, value]) => el("div", {}, el("dt", { textContent: t(name) }), el("dd", { textContent: value }))),
    ...(task.brief ? [brief(task)] : []));
  drawFeed($("feed"), task);
}

let briefed;
function brief(task) {
  if (briefed?.task !== task || briefed.text !== task.brief) briefed = { task, text: task.brief, node: el("div", { className: "brief" }, fold(t("What the orchestrator asked for"), el("p", { textContent: task.brief }))) };
  return briefed.node;
}

let before = performance.now();
let drawn = 0;
function frame(now) {
  requestAnimationFrame(frame);
  const passed = Math.min(now - before, 250);
  before = now;
  if ($("talk").hidden || !events.length) return;
  const last = end();
  if (mode === FOLLOWING) goTo(last);
  else if (mode === PLAYING) goTo(Math.min(last, time + passed * speed));
  if (!live && time >= last && mode !== PAUSED) {
    setMode(PAUSED);
    listRuns();
  }
  // Four times a second is plenty for clocks and counters.
  if (!dirty && !(mode !== PAUSED && now - drawn > 250)) return;
  if (now - drawn < 60) return;
  dirty = false;
  drawn = now;
  $("talk-title").textContent = world.turns[0].report?.headline ?? world.question;
  drawThread($("thread"), world, app);
  drawNow($("now"), world, app);
  if (panes.detail || innerWidth <= 760) app.open == null ? TABS[tab].draw(boxes[tab], world, app) : drawAgent();
  // Normally there is only the conversation. The timeline belongs to a replay.
  $("player").hidden = !replaying;
  if (replaying) {
    if (document.activeElement !== $("seek") || mode !== PAUSED) $("seek").value = last ? (time / last) * 1000 : 0;
    $("seek").style.setProperty("--at", `${last ? (time / last) * 100 : 0}%`);
    $("seek").setAttribute("aria-valuetext", clock(time));
    $("place").textContent = `${clock(time)} / ${clock(last)}`;
  }
  $("clock").hidden = $("stop").hidden = !live;
  $("clock").textContent = clock(time - began());
  $("replay").hidden = live || replaying;
  const news = waiting(app);
  const mark = $("tabs").querySelector("[data-id=pulls]");
  if (mark) news ? (mark.dataset.count = news) : delete mark.dataset.count;
  const mine = current.startsWith("run=") && !replaying;
  $("steer").hidden = !mine || !(app.steerable || (!live && world.ended));
  $("steer-text").placeholder = app.steerable ? t("Steer the agents") : t("Ask a question, or ask for a change");
}

// ---- Investigations

function open(isLive) {
  source?.close();
  events = [];
  world = new World();
  shown = 0;
  time = 0;
  live = isLive;
  replaying = false;
  $("steer-problem").textContent = "";
  arrived = performance.now();
  app.open = null;
  $("agent").hidden = true;
  $("view").hidden = false;
  $("ask").hidden = true;
  $("talk").hidden = $("detail").hidden = false;
  show("talk");
  setMode(isLive ? FOLLOWING : PAUSED);
}

function watch(id) {
  open(true);
  source = new EventSource(`api/runs/${id}/events`);
  source.onopen = () => {
    // A reconnect sends everything again.
    events = [];
    goTo(0);
  };
  source.onmessage = (message) => {
    const event = JSON.parse(message.data);
    events.push(event);
    arrived = performance.now();
  };
  source.addEventListener("done", () => {
    live = false;
    source.close();
  });
  source.onerror = () => {
    if (source.readyState !== EventSource.CLOSED || events.length) return;
    current = "";
    history.replaceState(null, "", "./");
    mark();
    showStart(t("That investigation could not be found."));
  };
  $("stop").onclick = () => fetch(`api/runs/${id}/stop`, { method: "POST", headers: { "content-type": "application/json" }, body: "{}" });
}

async function replay(name) {
  const answer = await fetch(`recordings/${encodeURIComponent(name)}.jsonl`);
  if (!answer.ok) {
    current = "";
    return showStart(t("That investigation could not be found."));
  }
  const lines = (await answer.text()).split("\n").filter(Boolean);
  open(false);
  events = lines.map((text) => JSON.parse(text));
  // People came for the answer. Watching how it happened is one press away.
  goTo(end());
}

function showStart(problem = "") {
  source?.close();
  events = [];
  live = false;
  $("ask").hidden = false;
  $("talk").hidden = $("detail").hidden = true;
  show("ask");
  $("problem").textContent = problem;
}

async function route() {
  const [, key, kind, id, name] = location.hash.match(/^#((run|watch)=([\w-]+))(?:\/(\w+))?$/) ?? [];
  if (key !== current || !key) {
    current = key ?? "";
    mark();
    if (!key) return showStart();
    if (kind === "run") watch(id);
    else await replay(id);
    if (current !== key) return;
  }
  if (Object.hasOwn(TABS, name ?? "")) showTab(name);
  else if (opened().length) showTab(opened()[0]);
}

function mark() {
  for (const link of document.querySelectorAll("#runs a, #new")) {
    if (link.hash === (current && `#${current}`)) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
}

/** Runs from this computer first, then the recordings that come with Dobara. */
async function listRuns() {
  const get = async (path) => {
    try {
      const answer = await fetch(path);
      return answer.ok ? await answer.json() : [];
    } catch {
      return [];
    }
  };
  const [mine, recorded] = await Promise.all([get("api/runs"), get("recordings/index.json")]);
  const item = (run, kind) => {
    const state = run.how ?? "done";
    const dot = el("i");
    dot.dataset.s = { running: "running", done: run.proven === false ? "quiet" : "done", failed: "failed" }[state] ?? "quiet";
    const about = state === "running" ? t("Working now") : state === "done" ? lasted(run.seconds * 1000) : state === "failed" ? t("Could not finish") : state === "cut" ? t("Did not finish") : t("Stopped");
    const link = el("a", { href: `#${kind}=${run.id}`, title: run.question }, dot, el("span", {}, el("strong", { textContent: run.headline || run.question }), el("small", { textContent: about })));
    return el("li", {}, link);
  };
  $("runs").replaceChildren(...mine.map((run) => item(run, "run")), ...recorded.filter((run) => !mine.some((one) => one.question === run.question && one.seconds === run.seconds)).map((run) => item(run, "watch")));
  mark();
}

$("play").onclick = () => {
  if (mode !== PAUSED) return setMode(PAUSED);
  if (time >= end()) goTo(0);
  setMode(PLAYING);
};
$("replay").onclick = () => {
  replaying = true;
  goTo(0);
  setMode(PLAYING);
  $("play").focus();
};
$("end-replay").append(glyph("close"));
$("end-replay").onclick = () => {
  replaying = false;
  setMode(PAUSED);
  goTo(end());
  $("replay").focus();
};
$("speed").onclick = () => {
  speed = SPEEDS[(SPEEDS.indexOf(speed) + 1) % SPEEDS.length];
  $("speed").textContent = `${speed}×`;
};
$("seek").oninput = () => {
  setMode(PAUSED);
  goTo(($("seek").value / 1000) * end());
};
$("hide-side").append(glyph("sidebar"));
$("hide-side").onclick = () => setPanes({ side: false });
for (const button of document.querySelectorAll(".show-side")) {
  button.append(glyph("sidebar"));
  button.onclick = () => setPanes({ side: true });
}
$("hide-detail").append(glyph("details"));
$("hide-detail").onclick = () => setPanes({ detail: false });
$("show-detail").append(glyph("details"));
$("show-detail").onclick = () => {
  setPanes({ detail: true });
  if (panes.closed.includes(tab)) showTab(opened()[0] ?? "graph");
};
$("more").append(glyph("plus"));
$("steer-send").append(glyph("up"));
$("steer").onsubmit = async (event) => {
  event.preventDefault();
  const text = $("steer-text").value.trim();
  if (!text) return;
  $("steer-send").disabled = true;
  const steering = app.steerable;
  const problem = await (steering ? app.steer({ do: "say", text }) : post("follow", { text }));
  $("steer-problem").textContent = problem;
  if (!problem) {
    $("steer-text").value = "";
    if (!steering) {
      app.again();
    }
  }
  $("steer-send").disabled = false;
};
$("steer-text").addEventListener("keydown", (event) => {
  if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
  event.preventDefault();
  $("steer").requestSubmit();
});
$("agent-back").onclick = () => app.inspect(app.open);
$("to-side").append(glyph("back"));
$("to-side").onclick = () => show("side");
$("to-talk").append(glyph("back"));
$("to-talk").onclick = () => show("talk");
$("to-detail").onclick = () => {
  if (!opened().length) showTab("graph");
  show("detail");
};
$("new").prepend(glyph("write"));
$("results").prepend(glyph("grid"));
$("send").append(glyph("up"));
$("new").onclick = (event) => {
  event.preventDefault();
  location.hash = "";
  show("ask");
  $("question").focus();
};
$("runs").onclick = (event) => event.target.closest("a") && show("talk");
addEventListener("keydown", (event) => {
  if (event.key === "Escape" && app.open != null) app.inspect(app.open);
});
new ResizeObserver(() => (dirty = true)).observe($("view"));

// ---- Asking

let recorder;
const micLabel = (text) => {
  $("mic").replaceChildren(glyph("mic"));
  $("mic").title = text;
  $("mic").setAttribute("aria-label", text);
};
async function listen() {
  const mic = $("mic");
  if (recorder) return recorder.stop();
  $("problem").textContent = "";
  let stream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  } catch {
    $("problem").textContent = t("The browser did not allow the microphone.");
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
    micLabel(t("Writing it down…"));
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
      $("problem").textContent = error.message || t("Sarvam could not be reached. Try again.");
    }
    mic.disabled = false;
    micLabel(t("Speak"));
  };
  recorder.start();
  mic.classList.add("on");
  micLabel(t("Stop and use this"));
}
$("mic").onclick = listen;
function speaker(text, language) {
  const button = el("button", { type: "button", className: "small", textContent: t("Listen") });
  let sound;
  button.addEventListener("click", async () => {
    if (sound && !sound.paused) {
      sound.pause();
      button.textContent = t("Listen");
      return;
    }
    if (!sound) {
      button.disabled = true;
      button.textContent = t("Preparing…");
      try {
        const answer = await fetch("api/speak", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ text, language }) });
        if (!answer.ok) throw new Error((await answer.json()).error);
        sound = new Audio(URL.createObjectURL(await answer.blob()));
        sound.onended = () => (button.textContent = t("Listen"));
      } catch (error) {
        button.textContent = error.message || t("Could not speak");
        button.disabled = false;
        return;
      }
      button.disabled = false;
    }
    sound.play();
    button.textContent = t("Pause");
  });
  return button;
}

const note = () => {
  const indic = document.querySelector("input[name=mode]:checked").value === "indic";
  $("mode-note").textContent = indic
    ? t("Write in any Indian language. Sarvam 105B passes it to the agents and explains the answer in your language.")
    : t("Your words go straight to Sarvam Managed Agents.");
};
for (const input of document.querySelectorAll("input[name=mode]")) input.onchange = note;
// Tab takes the example, but only in an empty box, so the keyboard can still leave it.
$("question").addEventListener("keydown", (event) => {
  const box = event.currentTarget;
  if (event.key !== "Tab" || event.shiftKey || event.ctrlKey || event.altKey || event.metaKey || box.value) return;
  event.preventDefault();
  box.value = box.placeholder;
});
$("form").onsubmit = async (event) => {
  event.preventDefault();
  const send = event.submitter ?? $("send");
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
    listRuns();
  } catch (error) {
    $("problem").textContent = error.message || t("The agents could not be reached. Try again.");
  } finally {
    send.disabled = false;
  }
};

/** Finds out what this place offers: everything at home, less on the internet, only watching on a plain website. */
async function look() {
  let can = null;
  try {
    const answer = await fetch("api/voice");
    if (answer.ok) can = await answer.json();
  } catch { /* A plain website has no such address. */ }
  speaks = Boolean(can?.open);
  sends = speaks && can.pulls;
  $("mic").hidden = !speaks || !navigator.mediaDevices || !window.MediaRecorder;
  $("form").hidden = !speaks;
  $("enter").hidden = !can || speaks;
  $("only-watch").hidden = Boolean(can);
  if (speaks) note();
  else $("mode-note").textContent = "";
  if (can) lookAtSarvam();
  if (speaks && !current) $("question").focus();
  dirty = true;
}

$("enter").onsubmit = async (event) => {
  event.preventDefault();
  $("problem").textContent = "";
  try {
    const answer = await fetch("api/enter", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ code: $("code").value }) });
    if (!answer.ok) throw new Error((await answer.json()).error);
    $("code").value = "";
    await look();
    listRuns();
  } catch (error) {
    $("problem").textContent = error.message || t("The agents could not be reached. Try again.");
  }
};

function start() {
  readColours();
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    readColours();
    dirty = true;
  });
  setPanes();
  micLabel(t("Speak"));
  addEventListener("hashchange", route);
  route();
  requestAnimationFrame(frame);
  look();
  listRuns();
}
start();
setInterval(() => followPulls(app), 2000);

/** Before anything is asked: is Sarvam itself having problems? */
async function lookAtSarvam() {
  try {
    const line = sarvamLine(await (await fetch("api/status")).json());
    $("sarvam").replaceChildren(...(line ? [line] : []));
  } catch {
    $("sarvam").replaceChildren();
  }
}
setInterval(() => (speaks || !$("enter").hidden) && !current && !document.hidden && lookAtSarvam(), 60000);
