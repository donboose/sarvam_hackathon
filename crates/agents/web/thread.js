// The conversation: what was asked, what the orchestrator decided, who is working now, and the answer.
import { clock, count, isBusy, lasted, rupees, t } from "./world.js";
import { code, codeBox, copy, el, fold, glyph, icon } from "./draw.js";

const OWNERS = { sarvam: "It is Sarvam", library: "It is the library", app: "It is the app", settings: "It is a setting" };

function row(moment, world, app) {
  const task = world.tasks[moment.id];
  if (moment.tone === "say") return el("li", { className: "say" }, el("p", { textContent: moment.text }), el("time", { textContent: clock(moment.ms) }));
  const face = icon(task?.role ?? "orchestrator", "tiny");
  face.dataset.s = { bad: "failed", good: "done" }[moment.tone] ?? "quiet";
  const button = el("button", { type: "button" }, face, el("span", { textContent: moment.text }), el("time", { textContent: clock(moment.ms) }));
  if (task) {
    button.title = `${t(task.name)}: ${task.about}`;
    button.addEventListener("click", () => app.inspect(task.id));
  }
  return el("li", {}, button);
}

function answer(world, app) {
  const { report, ended } = world;
  if (!report) {
    const said = { stopped: ["You stopped the agents", "What they found so far is on the right."], cut: ["This investigation did not finish", "Dobara was closed, or it is still running in a terminal."] }[ended.how];
    return [el("section", { className: "verdict" }, el("h1", { textContent: t(said?.[0] ?? "The agents could not finish") }),
      el("p", { textContent: said ? t(said[1]) : world.problem }))];
  }
  const fault = world.faults[0];
  const doubt = world.faults.map((fault) => fault.review).find((review) => review?.agrees === false)?.doubt;
  const fixed = world.faults.length && world.faults.every((fault) => fault.fix);
  const issue = `${report.issue_title}\n\n${report.issue_body ?? ""}`;
  const local = report.local;
  return [
    el("section", { className: "verdict" },
      el("p", { className: fault ? "sure" : "unsure" }, fault && glyph("tick"),
        [fault ? t(OWNERS[fault.answer.owner] ?? "Proven") : t("Not proven"), fault && (fixed ? t("and the fix passes the same test") : t("proven by a test"))].filter(Boolean).join(", ")),
      el("h1", { textContent: report.headline }),
      local ? el("p", { className: "local", lang: world.language, textContent: local }) : el("p", { textContent: report.answer }),
      app.speaker && app.speaker(local || `${report.headline}. ${report.answer}`, local ? world.language : "en-IN")),
    doubt && el("p", { className: "doubt", textContent: t("A second model is not fully convinced: {doubt}", { doubt }) }),
    report.do_now && codeBox(t("Change this now"), report.do_now),
    local && fold(t("The answer in English"), el("p", { textContent: report.answer })),
    fault && report.issue_title && fold(t("Bug report you can send"), copy(issue), code(issue)),
  ].filter(Boolean);
}

export function drawThread(box, world, app) {
  if (box.world !== world) {
    box.replaceChildren();
    Object.assign(box, { world, shown: 0, end: null, asked: null });
    box.log = el("ol", { className: "log" });
  }
  if (!world.question) return;
  const asked = `${world.question}${world.english ?? ""}`;
  if (box.asked !== asked) {
    box.asked = asked;
    const bubble = el("div", { className: "asked" }, el("p", { lang: world.language ?? "en", textContent: world.question }),
      world.english && el("small", { textContent: t("In English: {text}", { text: world.english }) }));
    if (box.bubble) box.bubble.replaceWith(bubble);
    box.bubble = bubble;
  }
  const end = world.ended ? `${world.ended.ms} ${Boolean(app.speaker)}` : "";
  if (box.end !== end || !box.firstChild) {
    box.end = end;
    if (end) {
      const facts = t("Worked for {time}, {agents}, {cost}", { time: lasted(world.ended.seconds * 1000), agents: count(world.drawn.length, "1 task", "{n} tasks"), cost: rupees(world.spent) });
      box.replaceChildren(box.bubble, el("details", { className: "worked" }, el("summary", { textContent: facts }), box.log), ...answer(world, app));
      box.scrollTop = 0;
    } else box.replaceChildren(box.bubble, box.log);
  }
  const near = box.scrollTop + box.clientHeight > box.scrollHeight - 80;
  const news = world.moments.slice(box.shown);
  if (!news.length) return;
  box.shown = world.moments.length;
  box.log.append(...news.map((moment) => row(moment, world, app)));
  if (near && !end) box.scrollTop = box.scrollHeight;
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
