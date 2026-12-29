// The conversation: what was asked, what the orchestrator decided, who is working now, and the answer.
import { clock, count, isBusy, lasted, rupees, t } from "./world.js";
import { pullButton } from "./pull.js";
import { briefing, code, codeBox, copy, el, fold, glyph, icon, patchOf, sarvamLine } from "./draw.js";

const OWNERS = { sarvam: "It is Sarvam", library: "It is the library", app: "It is the app", settings: "It is a setting" };

function row(moment, world, app) {
  const task = world.tasks[moment.id];
  if (moment.tone === "say") return el("li", { className: "say" }, briefing(moment.brief, { heading: "h3" }), el("time", { textContent: clock(moment.ms) }));
  if (moment.tone === "you") return el("li", { className: "you" }, el("p", { textContent: moment.text }));
  const face = icon(task?.role ?? "orchestrator", "tiny");
  face.dataset.s = { bad: "failed", good: "done" }[moment.tone] ?? "quiet";
  const button = el("button", { type: "button" }, face, el("span", { textContent: moment.text }), el("time", { textContent: clock(moment.ms) }));
  if (task) {
    button.title = `${t(task.name)}: ${task.about}`;
    button.addEventListener("click", () => app.inspect(task.id));
  }
  return el("li", {}, button);
}

const spoken = ({ title, tldr, points }) => [title, tldr, ...points].map((line) => line.trim().replace(/[^.!?।]$/, "$&.")).join(" ");

function answer(turn, world, app) {
  const { report, ended } = turn;
  const first = turn === world.turns[0];
  const heading = first ? "h1" : "h2";
  if (!report) {
    const said = { stopped: ["You stopped the agents", "What they found so far is on the right."], cut: ["This investigation did not finish", "Dobara was closed, or it is still running in a terminal."] }[ended.how];
    return [el("section", { className: "verdict" }, el(heading, { textContent: t(said?.[0] ?? "The agents could not finish") }),
      el("p", { textContent: said ? t(said[1]) : turn.problem }))];
  }
  const faults = world.faults.filter((fault) => fault.turn === turn);
  const fault = faults[0];
  const doubt = faults.map((fault) => fault.review).find((review) => review?.agrees === false)?.doubt;
  const fixed = turn.fixed && faults.every((fault) => fault.fix);
  const issue = `${report.issue_title}\n\n${report.issue_body ?? ""}`;
  const local = report.local;
  const proven = fault ? [t(OWNERS[fault.answer.owner] ?? "Proven"), fixed ? t("and the fix passes the same test") : t("proven by a test")].join(", ") : turn.fixed ? t("The new fix passes the same test") : turn.sarvam?.known && !turn.sarvam.fine ? t("Sarvam reports a problem right now") : first ? t("Not proven") : "";
  return [
    el("section", { className: "verdict" },
      proven && el("p", { className: fault || turn.fixed ? "sure" : "unsure" }, (fault || turn.fixed) && glyph("tick"), proven),
      briefing(local || report.brief, { heading, lang: local ? turn.language : "" }),
      app.speaker && app.speaker(spoken(local || report.brief), local ? turn.language : "en-IN")),
    sarvamLine(turn.sarvam),
    doubt && el("div", { className: "doubt" }, briefing(doubt, { title: t("A second model has a doubt") })),
    !first && turn.patch && codeBox("fix.patch", turn.patch, patchOf(turn.patch)),
    pullButton(turn.mended, app, turn.fix),
    report.do_now && codeBox(t("Change this now"), report.do_now),
    local && fold(t("The answer in English"), briefing(report.brief)),
    report.issue_title && (fault || !first) && fold(t("Bug report you can send"), copy(issue), code(issue)),
  ].filter(Boolean);
}

/** One round: what the person said, what the agents did about it, and the answer. */
function drawTurn(part, turn, world, app) {
  const asked = `${turn.question}${turn.english ?? ""}`;
  if (part.asked !== asked) {
    part.asked = asked;
    const bubble = el("div", { className: "asked" }, el("p", { lang: turn.language ?? "en", textContent: turn.question }),
      turn.english && !turn.language?.startsWith("en") && el("small", { textContent: t("In English: {text}", { text: turn.english }) }));
    if (turn.material) bubble.append(fold(t("What the agents were given"), code(turn.material)));
    if (part.bubble) part.bubble.replaceWith(bubble);
    part.bubble = bubble;
  }
  const end = turn.ended ? `${turn.ended.ms} ${Boolean(app.speaker)} ${Boolean(app.pulls)}` : "";
  const turned = part.end !== end;
  if (turned) {
    part.end = end;
    if (end) {
      const next = world.turns[world.turns.indexOf(turn) + 1]?.first ?? Infinity;
      const tasks = world.drawn.filter((task) => task.id >= turn.first && task.id < next).length;
      const facts = t("Worked for {time}, {agents}, {cost}", { time: lasted(turn.ended.seconds * 1000), agents: count(tasks, "1 task", "{n} tasks"), cost: rupees(turn.cost) });
      part.replaceChildren(part.bubble, el("details", { className: "worked" }, el("summary", { textContent: facts }), part.log), ...answer(turn, world, app));
    } else part.replaceChildren(part.bubble, part.log);
  }
  part.log.append(...turn.moments.slice(part.shown).map((moment) => row(moment, world, app)));
  part.shown = turn.moments.length;
  return turned;
}

export function drawThread(box, world, app) {
  if (box.world !== world) {
    box.replaceChildren();
    Object.assign(box, { world, parts: [] });
  }
  if (!world.question) return;
  const near = box.scrollTop + box.clientHeight > box.scrollHeight - 80;
  let top = null;
  world.turns.forEach((turn, at) => {
    const fresh = !box.parts[at];
    if (fresh) {
      box.parts[at] = Object.assign(el("section", { className: "turn" }), { log: el("ol", { className: "log" }), shown: 0, end: null });
      box.append(box.parts[at]);
    }
    const turned = drawTurn(box.parts[at], turn, world, app);
    if (turned && (fresh || turn.ended)) top = box.parts[at];
  });
  // A new question or answer comes into view from its start. Otherwise the newest line stays in view.
  if (top) box.scrollTop = top.offsetTop - box.parts[0].offsetTop;
  else if (near && !world.ended) box.scrollTop = box.scrollHeight;
}

/** The agents at work. This stays in view whatever else is open. */
export function drawNow(box, world, app) {
  const busy = world.ended ? [] : world.tasks.filter((task) => isBusy(task) || task.state === "stalled");
  // The orchestrator only shows up while nobody else works, or its card would come and go.
  const list = busy.length > 1 ? busy.filter((task) => task !== world.lead) : busy;
  const key = list.map((task) => task.id).join();
  if (box.key !== key || box.world !== world) {
    Object.assign(box, { key, world });
    box.replaceChildren(...list.map((task) => {
      const button = el("button", { type: "button" }, icon(task.role, "mid"), el("span", {}, el("strong", { textContent: task.about }), el("small")), el("time"));
      button.addEventListener("click", () => app.inspect(task.id));
      return button;
    }));
  }
  list.forEach((task, at) => {
    const [face, words, time] = box.children[at].children;
    box.children[at].dataset.s = face.dataset.s = task.state;
    const line = `${t(task.name)}: ${world.line(task, app.now)}`;
    if (words.lastChild.textContent !== line) words.lastChild.textContent = line;
    time.textContent = clock(app.now - (task === world.lead ? task.spans.at(-1).from : task.started));
    box.children[at].setAttribute("aria-pressed", app.open === task.id);
  });
}
