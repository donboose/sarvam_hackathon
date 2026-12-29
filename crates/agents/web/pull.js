// Pull requests: opening one, watching what others say about it, and bringing it up to date.
// Everything that would be sent is shown first. Only the button at the end sends it.
import { $, briefing, codeBox, el, fold, glyph, patchOf } from "./draw.js";
import { count, t } from "./world.js";

const link = (href, textContent) => el("a", { href, textContent, target: "_blank", rel: "noopener" });
const github = (url) => /^https:\/\/github\.com\//.test(url ?? "");

async function ask(path, body) {
  try {
    const answer = await fetch(path, body && { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const text = await answer.text();
    const said = text ? JSON.parse(text) : {};
    return answer.ok ? said : { error: said.error ?? t("Dobara could not be reached. Try again.") };
  } catch {
    return { error: t("Dobara could not be reached. Try again.") };
  }
}

// How the pull requests of the open investigation are doing. Read again every minute.
const state = { run: "", data: null, error: "", at: 0, busy: false, picked: new Map() };

/** Called often. Looks at GitHub when it is time to, and calls back when something is new. */
export async function followPulls(app) {
  if (!app.pulls || document.hidden) return;
  if (state.run !== app.run) Object.assign(state, { run: app.run, data: null, error: "", at: 0, busy: false, picked: new Map() });
  if (state.busy || (state.at && performance.now() - state.at < 60000)) return;
  const { run } = state;
  Object.assign(state, { busy: true, at: performance.now() });
  const said = await ask(`api/runs/${run}/pull`);
  if (state.run !== run) return;
  state.busy = false;
  if (said.error) state.error = said.error;
  else Object.assign(state, { data: said, error: "" });
  app.redraw();
}

const todo = (item) => !item.taken && !item.resolved && (item.result === "failed" || (item.new && item.role !== "you"));

/** How many things in the pull request nobody has looked at yet. */
export const waiting = (app) => app.pulls && state.run === app.run ? (state.data ?? []).filter((pull) => pull.state === "open").reduce((sum, pull) => sum + pull.items.filter(todo).length + Number(pull.conflict), 0) : 0;

/** The button under a tested fix, where there is a project to send it to. */
export function pullButton(fault, app, fix = fault?.fix) {
  if (!app.pulls || !fix || !github(fault?.answer.repository)) return null;
  const words = state.data?.some((pull) => pull.state === "open") ? t("Use this fix in the pull request") : t("Open a pull request");
  const button = el("button", { type: "button", className: "small strong pull" }, glyph("pull"), words);
  button.addEventListener("click", () => openPull(app.pulls(fix.id), fault, app));
  return button;
}

function done(box, url, app, old = "") {
  const words = { sent: ["The pull request already has this fix", "Nothing was sent."], updated: ["The pull request is up to date", "The reviewers can see the new fix now."] }[old] ?? ["The pull request is open", "The project's developers can see it now. Dobara keeps an eye on it in the Pull request tab."];
  state.at = 0;
  app.redraw();
  box.replaceChildren(
    el("h2", { id: "pull-title", textContent: t(words[0]) }),
    el("p", { className: "tldr" }, el("b", { textContent: "TL;DR" }), " ", t(words[1])),
    el("p", {}, github(url) && link(url, url)),
    el("div", { className: "row-end" }, close(t("Done"))));
  box.querySelector("a")?.focus();
}

function close(words) {
  const button = el("button", { type: "button", className: "small", textContent: words });
  button.addEventListener("click", () => $("pull").close());
  return button;
}

async function openPull(path, fault, app) {
  const dialog = $("pull");
  const box = el("div");
  const head = () => el("h2", { id: "pull-title", textContent: t("Open a pull request") });
  box.append(head(), el("p", { className: "note", role: "status", textContent: t("Checking that the fix still fits the project, and whether someone else was faster.") }), el("div", { className: "row-end" }, close(t("Cancel"))));
  dialog.replaceChildren(box);
  dialog.showModal();
  const plan = await ask(path);
  if (!box.isConnected || !dialog.open) return;
  if (plan.sent) return done(box, plan.url, app, "sent");
  if (plan.update) return updatePull(box, path, plan, app);
  if (plan.error) {
    box.replaceChildren(head(), el("p", { className: "problem", role: "alert", textContent: plan.error }), el("div", { className: "row-end" }, close(t("Close"))));
    return;
  }

  const title = el("input", { type: "text", id: "pull-name", value: plan.title, maxLength: 200, required: true });
  const body = el("textarea", { id: "pull-body", value: plan.body, rows: 9 });
  const draft = el("input", { type: "checkbox", checked: true });
  const problem = el("p", { className: "problem", role: "alert", textContent: plan.problem ?? "" });
  const send = el("button", { type: "submit", className: "small strong", disabled: Boolean(plan.problem), textContent: t("Open it on GitHub") });
  const doubt = fault.review?.agrees === false && fault.review.doubt;
  const form = el("form", { className: "taskform" },
    el("label", { htmlFor: "pull-name", textContent: t("Title") }), title,
    el("label", { htmlFor: "pull-body", textContent: t("Description") }), body,
    el("label", {}, draft, t("As a draft, so the developers know it is not final")),
    problem,
    el("div", { className: "row-end" }, close(t("Cancel")), send));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    send.disabled = true;
    send.textContent = t("Opening…");
    problem.textContent = "";
    const answer = await ask(path, { title: title.value, body: body.value, draft: draft.checked });
    if (answer.url) return done(box, answer.url, app);
    problem.textContent = answer.error;
    send.disabled = false;
    send.textContent = t("Open it on GitHub");
  });
  box.replaceChildren(
    head(),
    el("p", { className: "tldr" }, el("b", { textContent: "TL;DR" }), " ", t("This is what {login} would send. Everyone can see it once it is open. Nothing is sent before you press the button.", { login: plan.login })),
    el("ul", {},
      el("li", {}, t("To:"), " ", link(`https://github.com/${plan.repo}`, plan.repo), ", ", plan.base),
      el("li", { textContent: plan.own ? t("From: a new branch in the same project") : t("From: a new branch in your public copy of the project, which is made if you have none") }),
      plan.rules && el("li", {}, t("Read first:"), " ", link(plan.rules, t("the project's rules for contributions"))),
      doubt && el("li", { textContent: t("A second model has a doubt: {doubt}", { doubt }) }),
      !plan.searched && el("li", { textContent: t("The search for similar reports did not work. Look for them yourself first.") })),
    plan.similar.length ? el("section", { className: "similar" }, el("h3", { textContent: t("Check these first, they may be about the same thing") }),
      el("ul", {}, ...plan.similar.map((item) => el("li", {}, link(item.url, `#${item.number} ${item.title}`), item.pull ? ` ${t("(pull request)")}` : "")))) : null,
    form,
    fold(t("What changes in the code"), codeBox("fix.patch", plan.patch, patchOf(plan.patch))));
  box.querySelector("details").open = true;
  title.focus();
}

/** Shows what a newer fix would change in a pull request that is already open. */
function updatePull(box, path, plan, app) {
  const reply = el("textarea", { id: "pull-reply", value: plan.reply, rows: 5 });
  const problem = el("p", { className: "problem", role: "alert", textContent: plan.problem ?? "" });
  const send = el("button", { type: "submit", className: "small strong", disabled: Boolean(plan.problem), textContent: t("Update it on GitHub") });
  const form = el("form", { className: "taskform" },
    el("label", { htmlFor: "pull-reply", textContent: t("Reply to the reviewers (leave empty to say nothing)") }), reply, problem,
    el("div", { className: "row-end" }, close(t("Cancel")), send));
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    send.disabled = true;
    problem.textContent = "";
    const answer = await ask(path, { reply: reply.value });
    if (answer.url) return done(box, answer.url, app, "updated");
    problem.textContent = answer.error;
    send.disabled = false;
  });
  box.replaceChildren(
    el("h2", { id: "pull-title", textContent: t("Update pull request #{number}", { number: plan.update }) }),
    el("p", { className: "tldr" }, el("b", { textContent: "TL;DR" }), " ", t("This fix takes the place of the one that is there, as a new commit by {login}. Nothing is sent before you press the button.", { login: plan.login })),
    el("p", {}, github(plan.url) && link(plan.url, `${plan.repo} #${plan.update}`)),
    form,
    fold(t("The whole change after this"), codeBox("fix.patch", plan.patch, patchOf(plan.patch))));
  box.querySelector("details").open = true;
  reply.focus();
}

const ROLES = { maintainer: "Maintainer", bot: "Bot", other: "Somebody else", you: "You" };
const RESULTS = { passed: "Passed", failed: "Failed", running: "Running" };

/** An agreement that the project wants from each person. No agent can sign it. */
const unsigned = (pull) => pull.items.find((item) => item.kind === "check" && item.result !== "passed" && /\b(cla|dco)\b/i.test(item.name));

/** Title, TL;DR and points, like everything else that is meant to be read. */
function sum(pull) {
  const checks = pull.items.filter((item) => item.kind === "check");
  const failed = checks.filter((item) => item.result === "failed").length;
  const running = checks.filter((item) => item.result === "running").length;
  const fresh = pull.items.filter((item) => item.kind !== "check" && todo(item)).length;
  const approved = pull.items.some((item) => item.verdict === "APPROVED" && item.role === "maintainer");
  const tldr = pull.state === "merged" ? t("It is merged. The fix is part of the project now.")
    : pull.state === "closed" ? t("The developers closed it without merging.")
      : failed || fresh || pull.conflict ? t("It needs you. Pick what the agents should work on.")
        : running ? t("The checks are still running.")
          : approved ? t("Approved. A maintainer can merge it now.") : t("Nothing to do now. It waits for the developers.");
  return { title: `#${pull.number} ${pull.title}`, tldr, points: pull.state !== "open" ? [] : [
    pull.state === "open" && unsigned(pull) && t("Sign the project's contributor agreement. Only you can do that: follow the link at \"{name}\" below.", { name: unsigned(pull).name }),
    pull.held && t("A maintainer has to allow the checks to run first. This is normal for a first contribution."),
    checks.length > 0 && t("Checks: {failed} failed, {running} running, {passed} passed", { failed, running, passed: checks.length - failed - running }),
    fresh > 0 && count(fresh, "1 new comment", "{n} new comments"),
    pull.conflict && t("It conflicts with newer code in the project. The next update solves that if the fix still fits."),
    pull.draft && t("It is a draft. Press \"Ready for review\" on GitHub when you are happy with it."),
  ].filter(Boolean) };
}

function itemRow(item, open) {
  const pick = open && item.role !== "you" && item.result !== "passed" && item.result !== "running" && el("input", { type: "checkbox", value: item.key, checked: state.picked.get(item.key) ?? (todo(item) && !/\b(cla|dco)\b/i.test(item.name ?? "")) });
  if (pick) pick.addEventListener("change", () => state.picked.set(item.key, pick.checked));
  const name = item.kind === "check" ? item.name : item.who;
  const verdict = { APPROVED: t("Approves"), CHANGES_REQUESTED: t("Wants changes") }[item.verdict];
  const facts = [item.kind === "check" ? t(RESULTS[item.result]) : t(ROLES[item.role]), verdict, item.place, item.taken && t("Given to the agents")].filter(Boolean).join(", ");
  const text = (item.text ?? "").trim();
  return el("li", { className: item.result ?? item.role },
    el("label", {}, pick || el("span", { className: "nopick" }), el("span", {}, el("strong", { textContent: name }), el("small", { textContent: facts }))),
    text && (text.length > 260 ? fold(`${text.slice(0, 160).replace(/\s+/g, " ")}…`, el("p", { className: "words", textContent: text })) : el("p", { className: "words", textContent: text })),
    /^https:\/\//.test(item.url ?? "") && link(item.url, t("See it there")));
}

function pullCard(pull, app) {
  const open = pull.state === "open";
  const problem = el("p", { className: "problem", role: "alert" });
  const card = el("section", { className: "card" }, briefing({ ...sum(pull) }), el("p", {}, github(pull.url) && link(pull.url, `${pull.repo} #${pull.number}`)));
  const checks = pull.items.filter((item) => item.kind === "check");
  const words = pull.items.filter((item) => item.kind !== "check" && !item.resolved).reverse();
  const settled = pull.items.filter((item) => item.resolved);
  // Failed checks come first, and finished ones need no attention.
  const order = ["failed", "running", "passed"];
  checks.sort((a, b) => order.indexOf(a.result) - order.indexOf(b.result));
  const good = checks.filter((item) => item.result === "passed");
  const list = (items) => el("ul", { className: "feedback" }, ...items.map((item) => itemRow(item, open)));
  if (checks.length > good.length) card.append(el("h3", { textContent: t("Checks") }), list(checks.filter((item) => item.result !== "passed")));
  if (good.length) card.append(fold(count(good.length, "1 check passed", "{n} checks passed"), list(good)));
  if (words.length) card.append(el("h3", { textContent: t("Reviews and comments") }), list(words));
  if (settled.length) card.append(fold(count(settled.length, "1 resolved comment", "{n} resolved comments"), list(settled)));
  if (!open) return card;

  const note = el("textarea", { rows: 2, maxLength: 1800, placeholder: t("Anything the agents or the reviewers should know") });
  note.setAttribute("aria-label", t("Your words"));
  note.value = state.note ?? "";
  note.addEventListener("input", () => (state.note = note.value));
  const act = (words, className, what) => {
    const button = el("button", { type: "button", className, textContent: words });
    button.addEventListener("click", async () => {
      button.disabled = true;
      problem.textContent = await what();
      button.disabled = false;
    });
    return button;
  };
  const work = act(t("Let the agents work on it"), "small strong", async () => {
    const keys = [...card.querySelectorAll(".feedback input:checked")].map((input) => input.value);
    if (!keys.length && !pull.conflict && !note.value.trim()) return t("Pick something first.");
    const text = [t("Take up the feedback on pull request #{number}.", { number: pull.number }), note.value.trim()].filter(Boolean).join(" ");
    const said = await ask(`api/runs/${app.run}/pull/work`, { number: pull.number, keys, text });
    if (said.error) return said.error;
    Object.assign(state, { at: 0, note: "", picked: new Map() });
    app.again();
    return "";
  });
  const reply = act(t("Post as your comment"), "small", async () => {
    if (!note.value.trim()) return t("Write something first.");
    const said = await ask(`api/runs/${app.run}/pull/reply`, { number: pull.number, text: note.value });
    if (said.error) return said.error;
    Object.assign(state, { at: 0, note: "" });
    note.value = "";
    return "";
  });
  card.append(el("div", { className: "taskform" }, note, problem, el("p", { className: "note", textContent: t("The agents only prepare a new fix. You see it before it goes to GitHub.") }), el("div", { className: "row-end" }, reply, work)));
  return card;
}

export const pulls = {
  name: "Pull request", glyph: "pull",
  draw(box, world, app) {
    const mine = Boolean(app.pulls) && state.run === app.run;
    const key = JSON.stringify([app.run, mine, app.live, mine && state.data, mine && state.error, world.faults.map((fault) => fault.fix?.id)]);
    // Half written words are not thrown away by a redraw.
    if (box.key === key || (box.key && box.contains(document.activeElement) && document.activeElement.matches("textarea") && box.run === app.run)) return;
    Object.assign(box, { key, run: app.run });
    if (mine && state.data?.length) return box.replaceChildren(...(state.error ? [el("p", { className: "problem", textContent: state.error })] : []), ...state.data.map((pull) => pullCard(pull, app)));
    const ready = world.faults.findLast((fault) => fault.fix && github(fault.answer.repository));
    const [title, text] = !app.here ? ["Only on your own computer", "Run Dobara yourself to send a fix to the project."]
      : app.live ? ["The agents are at work", "When they are done, their fix can go to GitHub from here."]
        : state.error ? ["GitHub could not be read", state.error]
          : ready ? ["No pull request yet", "The fix passes the test. You can send it to the project, and follow it here."]
            : ["No pull request yet", "This needs a fix that passed the test, for a project on GitHub."];
    box.replaceChildren(el("div", { className: "empty" }, glyph("pull"), el("strong", { textContent: t(title) }), el("p", { textContent: t(text) }), ready && pullButton(ready, app)));
  },
};
