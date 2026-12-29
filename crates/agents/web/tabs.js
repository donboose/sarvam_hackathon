// The tabs of an investigation. Each one draws the same world in its own way.
import { STATES, brief, clock, compact, count, isBusy, isOver, lasted, modelName, rupees, t } from "./world.js";
import { pullButton, pulls } from "./pull.js";
import { briefing, code, codeBox, command, copy, el, fold, glyph, icon, who, patchOf } from "./draw.js";
import { graph } from "./graph.js";

const SVG = "http://www.w3.org/2000/svg";
const shape = (name, props = {}, text) => {
  const node = document.createElementNS(SVG, name);
  for (const [key, value] of Object.entries(props)) node.setAttribute(key, value);
  if (text != null) node.textContent = text;
  return node;
};
/** Redraws only when what it shows has changed, so nothing under the pointer jumps. */
const once = (key, draw) => {
  let last;
  return (box, world, app) => {
    const now = key(world, app);
    if (last && now === last.now && box === last.box && world === last.world) return;
    last = { now, box, world };
    draw(box, world, app);
  };
};
const agentButton = (task, app, ...kids) => {
  const button = el("button", { type: "button" }, ...kids);
  button.addEventListener("click", () => app.inspect(task.id));
  return button;
};
// ---- Proof

const testRun = (name, works, says) => el("li", { className: works ? "good" : "bad" }, el("span", { className: "face" }, glyph(works ? "tick" : "close")),
  el("small", { textContent: name }), el("strong", { textContent: works ? t("Works") : t("Fails") }), el("p", { textContent: says }));

function causeOf({ cause, where, owner_name }) {
  const { tldr, points } = brief(cause);
  return { title: t("The cause"), tldr, points: [...points, where && t("Where: {place}", { place: where }), owner_name && t("Who has to change it: {name}", { name: owner_name })].filter(Boolean) };
}

function faultOf(fault, world, app) {
  const { broken, control, answer, fix } = fault;
  const said = (proof) => proof.refusals[0] ? t("Sarvam said: {text}", { text: proof.refusals[0] }) : proof.last;
  return [
    el("ol", { className: "tests" },
      testRun(t("As you have it"), broken.exit === 0, said(broken)),
      testRun(t("With one change"), control.exit === 0, control.exit === 0 ? t("Same test, same Sarvam. Only the cause is different.") : said(control)),
      fix ? testRun(t("With the fix"), true, t("The test itself was not changed.")) : el("li", { className: "next" }, el("small", { textContent: t("With the fix") }), el("p", { textContent: world.ended ? t("No fix passed the test.") : t("Not tested yet") }))),
    el("section", { className: "card" }, briefing(causeOf(answer))),
    fix && codeBox("fix.patch", fix.patch, patchOf(fix.patch)),
    pullButton(fault, app),
    el("section", { className: "card" }, el("h2", { textContent: t("The test") }), el("p", { className: "note", textContent: t("Run it yourself with these files.") }),
      ...Object.entries(broken.files).filter(([name]) => name !== "fix.patch").map(([name, text]) => fold(name, code(text)))),
  ].filter(Boolean);
}

export const proof = {
  name: "Proof", glyph: "proof",
  draw: once((world, app) => `${world.faults.map((fault) => fault.fix?.id)} ${world.unproven.length} ${Boolean(world.ended)} ${Boolean(app.pulls)}`, (box, world, app) => {
    const { faults, unproven } = world;
    if (!faults.length && !unproven.length) {
      box.replaceChildren(el("p", { className: "empty" }, glyph("proof"), el("strong", { textContent: t("Nothing is proven yet") }),
        world.ended ? t("Nothing was tested in this investigation.") : t("Test results show up here as soon as the sandbox has them.")));
      return;
    }
    box.replaceChildren(...faults.flatMap((fault) => faultOf(fault, world, app)), unproven.length ? el("section", { className: "card" }, el("h2", { textContent: t("Not proven") }),
      el("ul", { className: "rows" }, ...unproven.map((why) => el("li", {}, el("strong", { textContent: why.suspect }), el("small", { textContent: why.why }))))) : "");
  }),
};

// ---- Plan

function inline(text) {
  return text.split(/(\*\*.+?\*\*|`[^`]+`)/).filter(Boolean).map((part) => part.startsWith("**") ? el("strong", { textContent: part.slice(2, -2) }) : part.startsWith("`") ? el("code", { textContent: part.slice(1, -1) }) : part);
}
/** Only the Markdown that `World.plan` writes. */
function page(markdown) {
  const out = el("article", { className: "paper" });
  let list = null;
  for (const line of markdown.split("\n")) {
    const box = line.match(/^- \[(.)\] (.*)/);
    const point = line.match(/^(?:-|\d+\.) (.*)/);
    if (box || point) {
      const kind = box ? "todo" : line[0] === "-" ? "points" : "numbers";
      if (list?.className !== kind) out.append(list = el(kind === "numbers" ? "ol" : "ul", { className: kind }));
      const item = el("li", {}, box && el("span", { className: box[1] === "x" ? "box on" : "box" }, box[1] === "x" && glyph("tick")), el("span", {}, ...inline((box?.[2] ?? point[1]))));
      if (box) item.firstChild.setAttribute("aria-label", box[1] === "x" ? t("done") : t("to do"));
      list.append(item);
    } else if (line.startsWith("   ")) list.lastChild.lastChild.append(el("small", {}, ...inline(line.trim())));
    else {
      if (line) list = null;
      if (line.startsWith("## ")) out.append(el("h2", { textContent: line.slice(3) }));
      else if (line.startsWith("# ")) out.append(el("h1", { textContent: line.slice(2) }));
      else if (line.startsWith("> ")) out.append(el("blockquote", { textContent: line.slice(2) }));
      else if (line) out.append(el("p", {}, ...inline(line)));
    }
  }
  return out;
}

const KINDS = { look: "Look into something", test: "Test a suspect", fix: "Fix a proven fault", review: "Review the proof and the fix", rank: "Put the suspects in order" };

/** A small form to write or rewrite a task. */
function taskForm(box, world, app, task) {
  const title = el("input", { type: "text", maxLength: 120, required: true, value: task?.about ?? "", placeholder: t("What should this task do?"), ariaLabel: t("Title") });
  const brief = el("textarea", { maxLength: 2000, rows: 4, value: task?.brief ?? "", placeholder: t("What must the agent know? Versions, links, what to run."), ariaLabel: t("Details") });
  const kind = !task && el("select", { ariaLabel: t("Kind of task") }, ...Object.entries(KINDS).map(([value, name]) => el("option", { value, textContent: t(name) })));
  const others = task ? [] : world.listed.filter((one) => ["scout", "ranker", "reproducer", "fixer", "skeptic"].includes(one.role));
  const after = others.map((one) => el("label", {}, el("input", { type: "checkbox", value: one.id }), one.about));
  const problem = el("p", { className: "problem", role: "alert" });
  const close = () => {
    box.form = null;
    box.last = "";
    app.redraw();
  };
  const form = el("form", { className: "taskform" }, kind, title, brief, after.length > 0 && el("fieldset", {}, el("legend", { textContent: t("Wait for") }), ...after), problem,
    el("div", { className: "row-end" }, el("button", { type: "button", className: "small", textContent: t("Cancel"), onclick: close }), el("button", { type: "submit", className: "small strong", textContent: task ? t("Save") : t("Add") })));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const words = { title: title.value.trim(), brief: brief.value.trim() };
    const needs = after.map((label) => label.firstChild).filter((tick) => tick.checked).map((tick) => Number(tick.value));
    problem.textContent = await app.steer(task ? { do: "edit", id: task.id, ...words } : { do: "add", kind: kind.value, needs, ...words });
    if (!problem.textContent) close();
  });
  form.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    event.stopPropagation();
    close();
  });
  setTimeout(() => title.focus());
  return form;
}

function taskButtons(box, world, app, task, item) {
  if (isOver(task) || !["scout", "ranker", "reproducer", "fixer", "skeptic"].includes(task.role)) return;
  const waiting = task.state === "waiting";
  const drop = el("button", { type: "button", className: "small", textContent: waiting ? t("Remove") : t("Stop") });
  drop.addEventListener("click", async () => {
    drop.disabled = true;
    const problem = await app.steer({ do: "drop", id: task.id });
    if (problem) item.append(el("p", { className: "problem", textContent: problem }));
  });
  const edit = waiting && el("button", { type: "button", className: "small", textContent: t("Change") });
  edit && edit.addEventListener("click", () => {
    box.form = taskForm(box, world, app, task);
    item.replaceWith(el("li", { className: "forming" }, box.form));
  });
  item.append(el("span", { className: "tools" }, edit, drop));
}

export const plan = {
  name: "Plan", glyph: "plan",
  draw(box, world, app) {
    // Nothing moves under someone who is writing.
    if (box.world === world && box.form?.isConnected && app.steerable) return;
    const text = world.plan(app.now);
    const key = `${app.steerable} ${world.listed.map((task) => task.state)} ${text.replace(/\d+ (min|s)\b/g, world.ended ? "$&" : "")}`;
    if (box.world === world && box.last === key) return;
    Object.assign(box, { world, last: key, form: null });
    const save = el("a", { className: "small", download: "plan.md", textContent: t("Download") });
    save.href = `data:text/markdown;charset=utf-8,${encodeURIComponent(text)}`;
    const paper = page(text);
    box.replaceChildren(el("div", { className: "sheet" }, el("div", { className: "codehead" }, el("span", { textContent: "plan.md" }), save, copy(text)), paper));
    if (!app.steerable) return;
    const list = paper.querySelector(".todo");
    [...(list?.children ?? [])].forEach((item, at) => taskButtons(box, world, app, world.listed[at], item));
    const add = el("button", { type: "button", className: "small" }, glyph("plus"), t("Add a task"));
    add.addEventListener("click", () => add.replaceWith(box.form = taskForm(box, world, app)));
    (list ?? paper.querySelector("h2")).after(add);
  },
};

// ---- States

const NOTES = {
  waiting: "for other tasks", ready: "about to start", thinking: "", writing: "words, code", running: "a command",
  stalled: "", done: "", failed: "", skipped: "",
};
// Each line has the change it stands for, so it can light up when an agent takes it.
const WIDE = {
  size: [610, 432], group: [170, 0, 270, 304],
  trays: { waiting: [0, 0, 130, 98], ready: [0, 156, 130, 98], thinking: [182, 40, 108, 100], writing: [320, 40, 108, 100], running: [251, 190, 108, 100], stalled: [241, 348, 128, 84], done: [480, 0, 130, 196], skipped: [480, 214, 130, 90], failed: [480, 342, 130, 90] },
  lines: [
    ["work waiting", "M170 49H140"], ["waiting ready", "M65 98V146", "needs met", 73, 128], ["ready work", "M130 205H160"],
    ["work done", "M440 98H470"], ["work skipped", "M440 259H470"], ["work stalled", "M305 304V338", "silent for 60 s", 313, 327],
    ["stalled ready", "M241 390H79Q65 390 65 376V264", "woken up", 128, 382], ["stalled failed", "M369 390H470", "gives up", 398, 382],
    ["thinking writing", "M300 90H310", "", 0, 0, true], ["thinking running", "M220 150V226Q220 240 234 240H241", "", 0, 0, true], ["writing running", "M390 150V226Q390 240 376 240H369", "", 0, 0, true],
  ],
};
const TALL = {
  size: [360, 742], group: [0, 148, 360, 268],
  trays: { ready: [0, 0, 160, 104], waiting: [200, 0, 160, 104], thinking: [12, 192, 150, 98], writing: [198, 192, 150, 98], running: [105, 306, 150, 98], stalled: [0, 456, 160, 98], done: [200, 456, 160, 170], skipped: [0, 578, 160, 98], failed: [200, 648, 160, 94] },
  lines: [
    ["waiting ready", "M200 52H170"], ["ready work", "M80 104V138"], ["work waiting", "M280 148V114"], ["work stalled", "M80 416V446", "silent for 60 s", 90, 440], ["work done", "M280 416V446"],
    ["thinking writing", "M172 240H188", "", 0, 0, true], ["thinking running", "M52 300V344Q52 358 66 358H95", "", 0, 0, true], ["writing running", "M308 300V344Q308 358 294 358H265", "", 0, 0, true],
  ],
};
const stepOf = (from, to) => {
  const inside = ["thinking", "writing", "running"];
  if (inside.includes(from) && inside.includes(to)) return [`${from} ${to}`, `${to} ${from}`];
  return [`${inside.includes(from) ? "work" : from} ${inside.includes(to) ? "work" : to}`];
};

export const states = {
  name: "States", glyph: "states",
  draw(box, world, app) {
    const narrow = box.clientWidth < 520;
    if (box.world !== world || box.narrow !== narrow || !box.firstChild) {
      Object.assign(box, { world, narrow, tokens: new Map(), lines: new Map(), moved: 0, plan: narrow ? TALL : WIDE });
      const { size, group, trays, lines } = box.plan;
      box.stage = el("div", { className: "machine" });
      const place = (node, [x, y, w, h]) => Object.assign(node.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` }) && node;
      const svg = shape("svg", { viewBox: `0 0 ${size[0]} ${size[1]}`, width: size[0], height: size[1], "aria-hidden": "true" });
      svg.innerHTML = '<defs><marker id="head" viewBox="0 0 9 9" refX="3" refY="4.5" markerWidth="9" markerHeight="9" markerUnits="userSpaceOnUse" orient="auto-start-reverse"><path d="M1.5 1.2 7.5 4.5 1.5 7.8Z" fill="context-stroke" stroke="context-stroke" stroke-width="1.6" stroke-linejoin="round"/></marker></defs>';
      for (const [step, d, label, x, y, both] of lines) {
        const line = shape("path", { d, "marker-end": "url(#head)", ...(both ? { "marker-start": "url(#head)" } : {}) });
        box.lines.set(step, line);
        svg.append(line);
        if (label) svg.append(shape("text", { x, y }, t(label)));
      }
      box.trays = Object.fromEntries(Object.entries(trays).map(([state, at]) => {
        const tray = place(el("div", { className: "tray" }, el("header", {}, el("i"), el("strong", { textContent: t(STATES[state]) }), el("b")), NOTES[state] && el("small", { textContent: t(NOTES[state]) })), at);
        tray.dataset.s = state;
        return [state, tray];
      }));
      box.stage.append(place(el("div", { className: "group" }, el("strong", { textContent: t("Working") })), group), svg, ...Object.values(box.trays));
      box.frame = el("div", { className: "frame" }, box.stage);
      box.detail = el("section", { className: "card" });
      box.replaceChildren(box.frame, box.detail);
    }
    const [w, h] = box.plan.size;
    const scale = Math.min(1.25, (box.frame.clientWidth - 24) / w);
    box.stage.style.transform = `scale(${scale})`;
    box.frame.style.height = `${h * scale + 24}px`;
    const picked = world.tasks[box.picked] ?? world.star;
    // Agents change state many times a second in a fast replay. The eye needs a moment for each.
    const time = performance.now();
    if (time - box.moved > 260 || world.ended) {
      box.moved = time;
      const seats = {};
      for (const task of world.chart) {
        let token = box.tokens.get(task.id);
        if (!token) {
          token = el("button", { type: "button", className: "token", title: `${t(task.name)}: ${task.about}` }, icon(task.role));
          token.addEventListener("click", () => {
            box.picked = task.id;
            app.redraw();
          });
          box.tokens.set(task.id, token);
          box.stage.append(token);
        }
        if (token.state && token.state !== task.state) {
          const line = stepOf(token.state, task.state).map((step) => box.lines.get(step)).find(Boolean);
          line?.getAnimations().forEach((running) => running.cancel());
          line?.animate([{ stroke: "var(--button)", strokeWidth: 3 }, { stroke: "var(--button)", strokeWidth: 3, offset: 0.5 }, {}], 900);
        }
        token.state = task.state;
        const [x, y, wide] = box.plan.trays[task.state];
        const seat = (seats[task.state] = (seats[task.state] ?? -1) + 1);
        const across = Math.floor((wide - 14) / 36);
        token.style.transform = `translate(${x + 10 + (seat % across) * 36}px, ${y + 52 + Math.floor(seat / across) * 36}px)`;
        token.firstChild.dataset.s = world.look(task);
        token.setAttribute("aria-label", `${t(task.name)}, ${task.about}: ${t(STATES[task.state])}`);
        token.setAttribute("aria-pressed", task === picked);
      }
      for (const [id, token] of box.tokens) {
        if (world.chart.includes(world.tasks[id])) continue;
        token.remove();
        box.tokens.delete(id);
      }
      for (const [state, tray] of Object.entries(box.trays)) {
        tray.classList.toggle("on", state in seats);
        tray.querySelector("b").textContent = state in seats ? seats[state] + 1 : "";
      }
    }
    if (picked) drawPath(box.detail, world, app);
  },
};

const LEGEND = ["thinking", "writing", "running", "stalled"];
const legend = () => el("ul", { className: "legend" }, ...LEGEND.map((state) => {
  const node = el("li", {}, el("i"), t(STATES[state]));
  node.dataset.s = state;
  return node;
}));

const drawPath = once((world, app) => app.pathKey, (box, world, app) => {
  const task = app.pathTask;
  const shares = world.shares(task, app.now);
  const total = LEGEND.reduce((sum, state) => sum + (shares[state] ?? 0), 0);
  const face = icon(task.role);
  face.dataset.s = world.look(task);
  const more = el("button", { type: "button", className: "small", textContent: t("See its work") });
  more.addEventListener("click", () => app.inspect(task.id));
  const from = task.started ?? app.now;
  const until = task.ended ?? app.now;
  const band = el("div", { className: "band", role: "img", ariaLabel: LEGEND.map((state) => `${t(STATES[state])} ${lasted(shares[state] ?? 0)}`).join(", ") });
  for (const span of task.spans) {
    if (!LEGEND.includes(span.state) || span.from < from) continue;
    const part = el("i");
    part.dataset.s = span.state;
    part.style.left = `${((span.from - from) / (until - from || 1)) * 100}%`;
    part.style.width = `${(((span.to ?? app.now) - span.from) / (until - from || 1)) * 100}%`;
    band.append(part);
  }
  box.replaceChildren(
    el("div", { className: "cardhead" }, face, el("div", {}, el("h2", { textContent: task.about }), el("p", { className: "note", textContent: t(task.name) })), more),
    total > 0 ? band : el("p", { className: "note", textContent: task.role === "judge" || isOver(task) ? t("This took a single moment.") : t("It has not started yet.") }),
    total > 0 && el("table", {}, el("thead", {}, el("tr", {}, ...["State", "Time", "Times entered"].map((name) => el("th", { scope: "col", textContent: t(name) })))),
      el("tbody", {}, ...LEGEND.filter((state) => shares[state] != null).map((state) => {
        const row = el("tr", {}, el("th", { scope: "row" }, el("i"), t(STATES[state])), el("td", { textContent: lasted(shares[state]) }), el("td", { textContent: task.spans.filter((span) => span.state === state).length }));
        row.dataset.s = state;
        return row;
      }))));
});

const statesDraw = states.draw;
states.draw = function (box, world, app) {
  app.pathTask = world.tasks[box.picked] ?? world.star;
  app.pathKey = `${app.pathTask?.id} ${app.pathTask?.spans.length} ${world.ended ? "" : Math.floor(app.now / 1000)}`;
  statesDraw.call(this, box, world, app);
};

// ---- Activity

export const activity = {
  name: "Activity", glyph: "activity",
  draw(box, world, app) {
    const tasks = world.drawn;
    const key = tasks.map((task) => task.id).join();
    if (box.world !== world || !box.lanes || box.key !== key) {
      const fresh = box.world !== world || !box.lanes;
      Object.assign(box, { world, key });
      if (fresh) {
        box.shown = null;
        box.waves = el("canvas");
        box.waves.setAttribute("aria-hidden", "true");
        box.lanes = el("ol", { className: "lanes" });
        box.tracks = el("div", { className: "tracks" }, box.waves, box.lanes);
        box.list = el("ol", { className: "commands" });
        box.replaceChildren(box.tracks, legend(), el("section", { className: "card" }, el("h2", { textContent: t("Commands") }), box.list));
      }
      box.lanes.replaceChildren(...tasks.map((task) => el("li", {}, agentButton(task, app, icon(task.role, "small-icon"), el("strong", { textContent: task.about, title: task.about }), el("small", { textContent: t(task.name) })))));
    }
    tasks.forEach((task, at) => (box.lanes.children[at].firstChild.firstChild.dataset.s = world.look(task)));
    drawWaves(box, world, app, tasks);
    const commands = tasks.flatMap((task) => task.commands).sort((a, b) => a.ms - b.ms);
    const count = `${commands.length} ${commands.filter((tool) => tool.output != null).length}`;
    if (count === box.shown) return;
    box.shown = count;
    const open = new Set([...box.list.querySelectorAll("details[open]")].map((node) => node.dataset.call));
    box.list.replaceChildren(...commands.map((tool) => {
      const face = icon(world.tasks[tool.id].role, "tiny");
      face.dataset.s = tool.failed ? "failed" : tool.output == null ? "running" : "quiet";
      const node = el("details", { open: open.has(tool.call) }, el("summary", {}, el("time", { textContent: clock(tool.ms) }), face, el("span", { textContent: tool.about || tool.command }), el("small", { textContent: tool.took == null ? "" : lasted(tool.took) })));
      node.dataset.call = tool.call;
      const fill = () => node.open && node.childElementCount === 1 && node.append(command(tool));
      node.addEventListener("toggle", fill);
      fill();
      return el("li", {}, node);
    }));
  },
};

// Every agent's work as a waveform, with curves for the hand-overs.
let colours;
export const readColours = () => {
  const style = getComputedStyle(document.documentElement);
  colours = Object.fromEntries(["thinking", "writing", "running", "done", "failed", "stalled", "idle", "ink", "soft", "raised", "sans"].map((name) => [name, style.getPropertyValue(`--${name}`).trim()]));
};
const AXIS = 30;
function drawWaves(box, world, app, tasks) {
  const [width, height] = [box.tracks.clientWidth, box.tracks.clientHeight];
  const dots = devicePixelRatio || 1;
  const canvas = box.waves;
  if (canvas.width !== Math.round(width * dots) || canvas.height !== Math.round(height * dots)) {
    canvas.width = Math.round(width * dots);
    canvas.height = Math.round(height * dots);
  }
  const pen = canvas.getContext("2d");
  pen.setTransform(dots, 0, 0, dots, 0, 0);
  pen.clearRect(0, 0, width, height);
  const wide = width > 460;
  const left = wide ? 216 : 18;
  const right = width - 20;
  const lane = wide ? 48 : 88;
  const rowOf = new Map(tasks.map((task, at) => [task.id, at]));
  const middle = (id) => rowOf.get(id) * lane + (wide ? 24 : 64);
  const floor = height - AXIS;
  const range = app.live ? Math.max(60000, app.end * 1.12) : Math.max(1000, app.end);
  const x = (ms) => left + (ms / range) * (right - left);
  // The clock along the bottom, with a faint line up through every agent.
  const step = [5, 10, 15, 30, 60, 120, 300, 600, 1200, 3600].map((s) => s * 1000).find((step) => (step / range) * (right - left) >= 52) ?? 7200000;
  pen.font = `11.5px ${colours.sans}`;
  pen.textBaseline = "middle";
  pen.lineWidth = 1;
  for (let at = 0; at <= range; at += step) {
    const place = Math.round(x(at)) + 0.5;
    pen.strokeStyle = colours.idle;
    pen.globalAlpha = 0.2;
    pen.beginPath();
    pen.moveTo(place, 0);
    pen.lineTo(place, floor);
    pen.stroke();
    pen.globalAlpha = 0.8;
    pen.beginPath();
    pen.moveTo(place, floor);
    pen.lineTo(place, floor + 5);
    pen.stroke();
    pen.globalAlpha = 1;
    pen.fillStyle = colours.soft;
    pen.textAlign = at ? "center" : "left";
    pen.fillText(clock(at), at ? place : place - 4, floor + 17);
  }
  pen.strokeStyle = colours.idle;
  pen.globalAlpha = 0.6;
  pen.beginPath();
  pen.moveTo(left, floor + 0.5);
  pen.lineTo(right, floor + 0.5);
  pen.stroke();
  if (wide) {
    pen.globalAlpha = 1;
    pen.textAlign = "left";
    pen.fillText(t("Time since the start"), 14, floor + 17);
  }
  for (const task of tasks) {
    for (const need of task.needs) {
      const from = world.tasks[need];
      if (!rowOf.has(need) || from.ended == null || from.ended > task.started || task.started == null) continue;
      const [x1, y1, x2, y2] = [x(from.ended), middle(need), x(task.started), middle(task.id)];
      const bend = Math.max(10, Math.min(36, (x2 - x1) / 2 + 12));
      pen.strokeStyle = colours.idle;
      pen.globalAlpha = 0.45;
      pen.lineWidth = 1.3;
      pen.beginPath();
      pen.moveTo(x1, y1);
      pen.bezierCurveTo(x1 + bend, y1, x2 - bend, y2, x2, y2);
      pen.stroke();
    }
  }
  pen.globalAlpha = 1;
  for (const task of tasks) {
    const y = middle(task.id);
    for (const part of task.spans) {
      if (["waiting", "ready"].includes(part.state)) continue;
      const from = x(part.from);
      if (["done", "failed", "skipped"].includes(part.state)) {
        pen.fillStyle = colours[world.look(task)] ?? colours.idle;
        pen.beginPath();
        pen.arc(from, y, 5, 0, 7);
        pen.fill();
        pen.lineWidth = 2;
        pen.strokeStyle = colours.raised;
        pen.stroke();
        continue;
      }
      pen.fillStyle = colours[part.state];
      const step = 4;
      const to = x(part.to ?? app.now);
      for (let at = Math.ceil(from / step) * step; at < Math.max(to, from + step); at += step) {
        const [t0, t1] = [((at - left) / (right - left)) * range, ((at + step - left) / (right - left)) * range];
        let size = 0;
        for (let bin = Math.floor(t0 / 250); bin <= Math.floor(t1 / 250); bin++) size += task.bins.get(bin) ?? 0;
        size /= Math.max(1, (t1 - t0) / 250);
        // Commands have no words, so they hum at a steady level.
        const tall = Math.min(17, Math.max(part.state === "running" ? 7 : 2, Math.log1p(size / 12) * 6));
        pen.beginPath();
        pen.roundRect(at, y - tall, 2.6, tall * 2, 1.3);
        pen.fill();
      }
    }
  }
  if (!world.ended) {
    pen.fillStyle = colours.ink;
    pen.globalAlpha = 0.55;
    pen.fillRect(x(Math.min(app.now, range)), 0, 1.5, floor);
    pen.globalAlpha = 1;
  }
}

// ---- Cost and usage

const bar = (part, whole) => {
  const node = el("i", { className: "bar-fill" });
  node.style.width = `${whole ? Math.max(0.6, (part / whole) * 100) : 0}%`;
  return el("span", { className: "bar-track" }, node);
};
const figure = (name, value, note) => el("div", {}, el("dt", { textContent: name }), el("dd", {}, value, note && el("small", { textContent: note })));

function spending(world, app, width) {
  const [W, H, L, R, T, B] = [Math.max(300, Math.min(width, 900)), 230, 40, 74, 14, 30];
  const span = Math.max(app.end, 1000);
  const most = world.spent || 1;
  const step = [0.5, 1, 2, 5, 10, 20].find((step) => most / step <= 4.5) ?? 50;
  const top = Math.ceil(most / step) * step;
  const x = (ms) => L + (ms / span) * (W - L - R);
  const y = (sum) => H - B - (sum / top) * (H - T - B);
  const svg = shape("svg", { viewBox: `0 0 ${W} ${H}`, role: "img", "aria-label": t("Money spent over time, {total} in all", { total: rupees(world.spent) }) });
  for (let sum = 0; sum <= top + 1e-9; sum += step) svg.append(shape("path", { class: sum ? "grid" : "axis", d: `M${L} ${y(sum)}H${W - R}` }), shape("text", { x: L - 10, y: y(sum) + 4, "text-anchor": "end" }, `₹${sum}`));
  const minutes = Math.max(1, Math.ceil(span / 60000 / (W / 100)));
  for (let at = 0; at * 60000 <= span; at += minutes) svg.append(shape("text", { x: x(at * 60000), y: H - 8, "text-anchor": "middle" }, t("{n} min", { n: at })));
  let d = `M${x(0)} ${y(0)}`;
  for (const cost of world.costs) d += `H${x(cost.ms)}V${y(cost.total)}`;
  d += `H${x(Math.min(app.now, span))}`;
  svg.append(shape("path", { class: "area", d: `${d}V${y(0)}H${x(0)}Z` }), shape("path", { class: "line", d }),
    shape("circle", { class: "end", cx: x(Math.min(app.now, span)), cy: y(world.spent), r: 5 }), shape("text", { class: "value", x: x(Math.min(app.now, span)) + 12, y: y(world.spent) + 5 }, rupees(world.spent)));
  const cross = shape("path", { class: "cross", d: "" });
  svg.append(cross);
  const tip = el("div", { className: "tip", hidden: true });
  const box = el("div", { className: "chart" }, svg, tip);
  box.addEventListener("pointermove", (event) => {
    const area = svg.getBoundingClientRect();
    const ms = (((event.clientX - area.left) / area.width) * W - L) / (W - L - R) * span;
    const near = world.costs.reduce((best, cost) => !best || Math.abs(cost.ms - ms) < Math.abs(best.ms - ms) ? cost : best, null);
    if (!near) return;
    cross.setAttribute("d", `M${x(near.ms)} ${T}V${H - B}`);
    tip.hidden = false;
    tip.replaceChildren(el("strong", { textContent: `${rupees(near.rupees)}` }), el("span", { textContent: t(world.tasks[near.id].name) }), el("small", { textContent: t("{time}, {total} so far", { time: clock(near.ms), total: rupees(near.total) }) }));
    tip.style.left = `${Math.min(Math.max((x(near.ms) / W) * area.width, 80), area.width - 80)}px`;
  });
  box.addEventListener("pointerleave", () => {
    tip.hidden = true;
    cross.setAttribute("d", "");
  });
  return box;
}

const byModel = (world) => {
  const models = new Map();
  for (const cost of world.costs) {
    const sum = models.get(cost.model) ?? { rupees: 0, input: 0, cached: 0, output: 0, turns: 0, known: true };
    sum.rupees += cost.rupees;
    sum.turns++;
    if (cost.tokens) for (const name of ["input", "cached", "output"]) sum[name] += cost.tokens[name];
    else sum.known = false;
    sum.guessed ||= cost.guessed;
    models.set(cost.model, sum);
  }
  return [...models].sort((a, b) => b[1].rupees - a[1].rupees);
};
const barTable = (head, rows, most) => el("table", { className: "bars" }, el("thead", {}, el("tr", {}, ...head.map((name) => el("th", { scope: "col", textContent: t(name) })))),
  el("tbody", {}, ...rows.map(([first, note, amount]) => el("tr", {}, el("th", { scope: "row" }, ...[first].flat()), el("td", { textContent: note }), el("td", {}, bar(amount, most)), el("td", { textContent: rupees(amount) })))));

export const cost = {
  name: "Cost", glyph: "cost",
  draw: once((world, app) => `${world.spent} ${world.costs.length} ${app.live} ${world.ended ? "" : Math.floor(app.now / 2000)}`, (box, world, app) => {
    const paid = world.tasks.filter((task) => task.cost > 0).sort((a, b) => b.cost - a.cost);
    const models = byModel(world);
    const stopped = world.costs.some((cost) => cost.guessed && cost.model !== "sarvam-prism");
    const prism = world.costs.some((cost) => cost.guessed && cost.model === "sarvam-prism");
    const meter = world.limit && el("div", { className: "meter", role: "img", ariaLabel: t("{part} of the ₹{limit} limit", { part: rupees(world.spent), limit: world.limit }) }, bar(world.spent, world.limit));
    box.replaceChildren(
      el("section", { className: "card spend" }, el("p", { className: "hero", textContent: rupees(world.spent) }), meter,
        world.limit && el("p", { className: "note", textContent: t("No agent gets new work once a run has spent ₹{limit}.", { limit: world.limit }) }),
        world.costs.length ? spending(world, app, box.clientWidth - 48) : el("p", { className: "empty", textContent: t("The first agent to finish shows up here.") })),
      ...(paid.length ? [
        el("section", { className: "card" }, el("h2", { textContent: t("By agent") }), barTable(["Agent", "Model", "Share", "Cost"], paid.map((task) => {
          const face = icon(task.role, "tiny");
          face.dataset.s = "quiet";
          return [[face, el("span", {}, task.about, el("small", { textContent: t(task.name) }))], who(task), task.cost];
        }), paid[0].cost)),
        el("section", { className: "card" }, el("h2", { textContent: t("By model") }), barTable(["Model", "Turns", "Share", "Cost"], models.map(([id, sum]) => [modelName(id), sum.turns, sum.rupees]), models[0]?.[1].rupees),
          el("p", { className: "note", textContent: [t("From Sarvam's token counts and prices."), prism && t("Prism's cost is an estimate in this recording."), stopped && t("A stopped agent counts as ₹2 until Sarvam reports what it used.")].filter(Boolean).join(" ") })),
      ] : []));
  }),
};

/** What Prism took in and gave back, measured by Dobara. */
function prismCard(world) {
  const costs = world.costs.filter((cost) => cost.model === "sarvam-prism");
  if (!costs.length) return [];
  const sum = (list, name) => list.reduce((total, one) => total + (one[name] ?? 0), 0);
  const guessed = costs.some((cost) => cost.guessed);
  const calls = world.prism.map((cost) => cost.measured);
  const tokens = costs.reduce((total, cost) => total + cost.tokens.input + cost.tokens.output, 0);
  const suspects = calls.length ? sum(calls, "questions") : world.scores.size;
  const best = [...world.scores].sort((a, b) => b[1] - a[1])[0];
  const points = [
    calls.length && t("Read: {n} characters, in {ms} ms", { n: sum(calls, "read").toLocaleString("en"), ms: sum(calls, "ms").toLocaleString("en") }),
    t("Gave back: {n} scores from 0 to 100%", { n: calls.length ? sum(calls, "scores") : suspects }),
    best && t("Highest: {title}, {score}%", { title: best[0], score: Math.round(best[1] * 100) }),
    guessed ? t("Tokens: about {n}, our estimate from the text", { n: tokens.toLocaleString("en") }) : t("Tokens: {n}, counted by Sarvam", { n: tokens.toLocaleString("en") }),
  ].filter(Boolean);
  const cost = sum(costs, "rupees");
  const tldr = t("Scored {n} suspects for {cost}.", { n: suspects, cost: cost < 0.01 ? t("less than ₹0.01") : rupees(cost) });
  return [el("section", { className: "card" }, briefing({ title: t("What Prism did"), tldr, points }))];
}

export const usage = {
  name: "Usage", glyph: "usage",
  draw: once((world, app) => `${world.spent} ${world.costs.length} ${world.tasks.length} ${world.ended ? "" : Math.floor(app.now / 2000)}`, (box, world, app) => {
    const models = byModel(world);
    const sum = (name) => models.reduce((total, [, model]) => total + model[name], 0);
    const [input, cached, output] = [sum("input"), sum("cached"), sum("output")];
    const commands = world.tasks.flatMap((task) => task.commands);
    const slowest = commands.reduce((slow, tool) => (tool.took ?? 0) > (slow?.took ?? 0) ? tool : slow, null);
    const worked = world.tasks.filter((task) => task.started != null && task.role !== "judge" && world.worked(task, app.now) > 0);
    const longest = Math.max(1, ...worked.map((task) => world.worked(task, app.now)));
    box.replaceChildren(
      el("dl", { className: "figures" },
        figure(t("Tokens read"), compact(input), input ? t("{part}% had been read before, at a lower price", { part: Math.round((cached / input) * 100) }) : ""),
        figure(t("Tokens written"), compact(output), t("words, commands and code")),
        figure(t("Commands run"), commands.length, slowest ? t("the slowest took {time}", { time: lasted(slowest.took) }) : ""),
        figure(t("Time worked"), lasted(world.tasks.reduce((total, task) => total + world.worked(task, app.now), 0)), t("by all agents, in {time}", { time: lasted(app.now) }))),
      el("section", { className: "card" }, el("h2", { textContent: t("Tokens by model") }), models.length ? el("table", { className: "numbers" },
        el("thead", {}, el("tr", {}, ...["Model", "New", "Read before", "Written"].map((name) => el("th", { scope: "col", textContent: t(name) })))),
        el("tbody", {}, ...models.map(([id, model]) => el("tr", {}, el("th", { scope: "row", textContent: modelName(id) }),
          ...(model.known || model.input ? [model.input - model.cached, model.cached, model.output].map((count) => el("td", { textContent: `${model.guessed && count ? "≈ " : ""}${count.toLocaleString("en")}` })) : [el("td", { colSpan: 3, textContent: t("not known yet") })]))))) : el("p", { className: "empty", textContent: t("Sarvam reports tokens when an agent finishes.") })),
      ...prismCard(world),
      el("section", { className: "card" }, el("h2", { textContent: t("Where the time went") }), legend(), el("table", { className: "bars time" },
        el("thead", { className: "vh" }, el("tr", {}, ...["Agent", "Time", "Total"].map((name) => el("th", { scope: "col", textContent: t(name) })))),
        el("tbody", {}, ...worked.map((task) => {
          const shares = world.shares(task, app.now);
          const parts = LEGEND.filter((state) => shares[state]).map((state) => {
            const part = el("i", { title: `${t(STATES[state])}: ${lasted(shares[state])}` });
            part.dataset.s = state;
            part.style.width = `${(shares[state] / longest) * 100}%`;
            return part;
          });
          return el("tr", {}, el("th", { scope: "row" }, el("span", {}, task.about, el("small", { textContent: t(task.name) }))), el("td", {}, el("span", { className: "stack" }, ...parts)), el("td", { textContent: lasted(world.worked(task, app.now)) }));
        })))));
  }),
};

export const TABS = { graph, states, activity, plan, proof, pulls, cost, usage };
