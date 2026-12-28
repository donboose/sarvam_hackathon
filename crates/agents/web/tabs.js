// The tabs of an investigation. Each one draws the same world in its own way.
import { STATES, clock, compact, count, isBusy, isOver, lasted, modelName, rupees, t } from "./world.js";
import { code, codeBox, command, copy, el, fold, glyph, icon, who } from "./draw.js";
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

function patchOf(text) {
  const box = el("pre", { className: "code" });
  for (const row of text.trimEnd().split("\n")) {
    box.append(el("span", { className: /^\+(?!\+\+)/.test(row) ? "add" : /^-(?!--)/.test(row) ? "del" : /^(diff|@@)/.test(row) ? "hunk" : "", textContent: `${row}\n` }));
  }
  return box;
}

const testRun = (name, works, says) => el("li", { className: works ? "good" : "bad" }, el("span", { className: "face" }, glyph(works ? "tick" : "close")),
  el("small", { textContent: name }), el("strong", { textContent: works ? t("Works") : t("Fails") }), el("p", { textContent: says }));

function faultOf(fault, world) {
  const { broken, control, answer, fix } = fault;
  const said = (proof) => proof.refusals[0] ? t("Sarvam said: {text}", { text: proof.refusals[0] }) : proof.last;
  return [
    el("ol", { className: "tests" },
      testRun(t("As you have it"), broken.exit === 0, said(broken)),
      testRun(t("With one change"), control.exit === 0, control.exit === 0 ? t("Same test, same Sarvam. Only the cause is different.") : said(control)),
      fix ? testRun(t("With the fix"), true, t("The test itself was not changed.")) : el("li", { className: "next" }, el("small", { textContent: t("With the fix") }), el("p", { textContent: world.ended ? t("No fix passed the test.") : t("Not tested yet") }))),
    el("section", { className: "card" }, el("h2", { textContent: t("The cause") }), el("p", { textContent: answer.cause }), answer.where && el("p", { className: "note", textContent: t("Where: {place}", { place: answer.where }) })),
    fix && codeBox("fix.patch", fix.patch, patchOf(fix.patch)),
    el("section", { className: "card" }, el("h2", { textContent: t("The test") }), el("p", { className: "note", textContent: t("Run it yourself with these files.") }),
      ...Object.entries(broken.files).filter(([name]) => name !== "fix.patch").map(([name, text]) => fold(name, code(text)))),
  ].filter(Boolean);
}

export const proof = {
  name: "Proof", glyph: "proof",
  draw: once((world) => `${world.faults.map((fault) => Boolean(fault.fix))} ${world.unproven.length} ${Boolean(world.ended)}`, (box, world) => {
    const { faults, unproven } = world;
    if (!faults.length && !unproven.length) {
      box.replaceChildren(el("p", { className: "empty" }, glyph("proof"), el("strong", { textContent: t("Nothing is proven yet") }),
        world.ended ? t("Nothing was tested in this investigation.") : t("Test results show up here as soon as the sandbox has them.")));
      return;
    }
    box.replaceChildren(...faults.flatMap((fault) => faultOf(fault, world)), unproven.length ? el("section", { className: "card" }, el("h2", { textContent: t("Not proven") }),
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

export const plan = {
  name: "Plan", glyph: "plan",
  draw: once((world, app) => world.plan(world.ended ? app.now : 0), (box, world, app) => {
    const text = world.plan(app.now);
    const save = el("a", { className: "small", download: "plan.md", textContent: t("Download") });
    save.href = `data:text/markdown;charset=utf-8,${encodeURIComponent(text)}`;
    box.replaceChildren(el("div", { className: "sheet" }, el("div", { className: "codehead" }, el("span", { textContent: "plan.md" }), save, copy(text)), page(text)));
  }),
};

// ---- States

const NOTES = {
  waiting: "for other tasks", ready: "to start", thinking: "", writing: "words, code", running: "a command",
  stalled: "silent for 60 s", done: "", failed: "out of options", skipped: "or stopped",
};
const WIDE = {
  size: [600, 424], group: [172, 0, 246, 296],
  trays: { waiting: [0, 0, 132, 94], ready: [0, 152, 132, 94], thinking: [182, 40, 100, 104], writing: [308, 40, 100, 104], running: [242, 178, 106, 104], stalled: [229, 332, 132, 92], done: [458, 0, 142, 206], skipped: [458, 218, 142, 94], failed: [458, 330, 142, 94] },
  lines: ["M172 47H140", "M66 102V144", "M140 199H164", "M426 100H450", "M426 262H450", "M295 304V324", "M221 378H80Q66 378 66 364V254", "M369 378H450"],
  both: ["M286 92H304", "M246 150L264 172", "M344 150L326 172"],
};
const TALL = {
  size: [360, 742], group: [0, 148, 360, 268],
  trays: { ready: [0, 0, 168, 104], waiting: [192, 0, 168, 104], thinking: [12, 192, 156, 98], writing: [192, 192, 156, 98], running: [102, 306, 156, 98], stalled: [0, 456, 168, 98], done: [192, 456, 168, 170], skipped: [0, 578, 168, 98], failed: [192, 648, 168, 94] },
  lines: ["M188 52H176", "M84 108V140", "M84 420V448", "M276 420V448", "M276 144V112", "M-4 505H-8Q-16 505 -16 497V60Q-16 52 -8 52H-6"],
  both: ["M172 240H188"],
};

export const states = {
  name: "States", glyph: "states",
  draw(box, world, app) {
    const narrow = box.clientWidth < 520;
    if (box.world !== world || box.narrow !== narrow || !box.firstChild) {
      Object.assign(box, { world, narrow, tokens: new Map(), moved: 0, plan: narrow ? TALL : WIDE });
      const { size, group, trays, lines, both } = box.plan;
      box.stage = el("div", { className: "machine" });
      const place = (node, [x, y, w, h]) => Object.assign(node.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` }) && node;
      const svg = shape("svg", { viewBox: `0 0 ${size[0]} ${size[1]}`, width: size[0], height: size[1], "aria-hidden": "true" });
      svg.innerHTML = '<defs><marker id="head" viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="9" markerHeight="9" markerUnits="userSpaceOnUse" orient="auto-start-reverse"><path d="M1 1 6.5 4 1 7"/></marker></defs>';
      for (const d of lines) svg.append(shape("path", { d, "marker-end": "url(#head)" }));
      for (const d of both) svg.append(shape("path", { d, "marker-end": "url(#head)", "marker-start": "url(#head)" }));
      box.trays = Object.fromEntries(Object.entries(trays).map(([state, at]) => {
        const tray = place(el("div", { className: "tray" }, el("strong", { textContent: t(STATES[state]) }), el("small", { textContent: t(NOTES[state]) })), at);
        tray.dataset.s = state;
        return [state, tray];
      }));
      box.stage.append(svg, place(el("div", { className: "group" }, el("strong", { textContent: t("Working") })), group), ...Object.values(box.trays));
      box.frame = el("div", { className: "frame" }, box.stage);
      box.detail = el("section", { className: "card" });
      box.replaceChildren(box.frame, box.detail);
    }
    const [w, h] = box.plan.size;
    const scale = Math.min(1.25, (box.frame.clientWidth - (narrow ? 60 : 40)) / w);
    box.stage.style.transform = `scale(${scale})`;
    box.frame.style.height = `${h * scale + 40}px`;
    const picked = world.tasks[box.picked] ?? world.star;
    // Agents change state many times a second in a fast replay. The eye needs a moment for each.
    const time = performance.now();
    if (time - box.moved > 260 || world.ended) {
      box.moved = time;
      const seats = {};
      for (const task of world.drawn) {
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
        const [x, y, wide] = box.plan.trays[task.state];
        const seat = (seats[task.state] = (seats[task.state] ?? -1) + 1);
        const across = Math.floor((wide - 14) / 36);
        token.style.transform = `translate(${x + 9 + (seat % across) * 36}px, ${y + 52 + Math.floor(seat / across) * 37}px)`;
        token.firstChild.dataset.s = world.look(task);
        token.setAttribute("aria-label", `${t(task.name)}, ${task.about}: ${t(STATES[task.state])}`);
        token.setAttribute("aria-pressed", task === picked);
      }
      for (const [id, token] of box.tokens) {
        if (world.drawn.includes(world.tasks[id])) continue;
        token.remove();
        box.tokens.delete(id);
      }
      for (const [state, tray] of Object.entries(box.trays)) tray.classList.toggle("on", state in seats);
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
  colours = Object.fromEntries(["thinking", "writing", "running", "done", "failed", "stalled", "idle", "ink", "raised"].map((name) => [name, style.getPropertyValue(`--${name}`).trim()]));
};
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
  const range = app.live ? Math.max(60000, app.end * 1.12) : Math.max(1000, app.end);
  const x = (ms) => left + (ms / range) * (right - left);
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
    pen.fillRect(x(Math.min(app.now, range)), 0, 1.5, height);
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
    const prism = world.costs.some((cost) => cost.model === "sarvam-prism");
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
          el("p", { className: "note", textContent: [t("From Sarvam's token counts and prices."), prism && t("Prism does not report its tokens, so its cost is an estimate."), stopped && t("A stopped agent counts as ₹2 until Sarvam reports what it used.")].filter(Boolean).join(" ") })),
      ] : []));
  }),
};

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
          ...(model.known || model.input ? [model.input - model.cached, model.cached, model.output].map((count) => el("td", { textContent: count.toLocaleString("en") })) : [el("td", { colSpan: 3, textContent: t("not reported by Sarvam") })]))))) : el("p", { className: "empty", textContent: t("Sarvam reports tokens when an agent finishes.") })),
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

export const TABS = { graph, states, activity, plan, proof, cost, usage };
