// Small building blocks shared by every tab.
import { brief, modelName, t } from "./world.js";

export const $ = (id) => document.getElementById(id);
export const el = (name, props = {}, ...kids) => {
  const node = Object.assign(document.createElement(name), props);
  node.append(...kids.filter((kid) => kid != null && kid !== false));
  return node;
};

const GLYPHS = {
  pull: '<circle cx="6.5" cy="5.5" r="2.3"/><circle cx="6.5" cy="18.5" r="2.3"/><circle cx="17.5" cy="18.5" r="2.3"/><path d="M6.5 7.8v8.4M17.5 16.2V8.6a3 3 0 0 0-3-3h-3M13.8 3 11.2 5.6l2.6 2.6"/>',
  // Agents
  translator: '<text x="12" y="13" text-anchor="middle" dominant-baseline="central" font-size="16" font-weight="600" fill="currentColor" stroke="none">अ</text>',
  scout: '<circle cx="10.5" cy="10.5" r="5.5"/><path d="M14.7 14.7 19.5 19.5"/>',
  ranker: '<path d="M12 5 19 18H5zM2.5 13 8.5 11.6M15.3 11.2 21.5 9.5M16 12.8l5.5.2"/>',
  reproducer: '<path d="M9.5 4h5M10.3 4v5.6L5.6 17.8A1.8 1.8 0 0 0 7.2 20.5h9.6a1.8 1.8 0 0 0 1.6-2.7L13.7 9.6V4M8 15h8"/>',
  judge: '<path d="M12 4v16M8 20h8M5 7h14M5 7l-2.6 6.2a2.8 2.8 0 0 0 5.2 0zM19 7l-2.6 6.2a2.8 2.8 0 0 0 5.2 0z"/>',
  fixer: '<path d="M19.6 7.4 16.6 10.4 13.6 7.4 16.6 4.4A5 5 0 0 0 10.3 10.8L4.6 16.5a2 2 0 0 0 2.9 2.9l5.7-5.7A5 5 0 0 0 19.6 7.4z"/>',
  skeptic: '<path d="M2.5 12S6 5.8 12 5.8 21.5 12 21.5 12 18 18.2 12 18.2 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="2.8"/>',
  reporter: '<path d="M6.5 3.8h7.6L18.5 8v10.4a1.8 1.8 0 0 1-1.8 1.8H7.3a1.8 1.8 0 0 1-1.8-1.8V4.8a1 1 0 0 1 1-1zM9 12h6M9 15.8h4"/>',
  orchestrator: '<circle cx="12" cy="5.5" r="2.2"/><circle cx="5.5" cy="18" r="2.2"/><circle cx="12" cy="18" r="2.2"/><circle cx="18.5" cy="18" r="2.2"/><path d="M12 7.7v8.1M12 11.5H5.5v4.3M12 11.5h6.5v4.3"/>',
  // Tabs
  answer: '<path d="M4 6.5A2.5 2.5 0 0 1 6.5 4h11A2.5 2.5 0 0 1 20 6.5v7a2.5 2.5 0 0 1-2.5 2.5H11l-4.5 4v-4A2.5 2.5 0 0 1 4 13.5zM8.8 10.2l2.2 2.2 4.2-4.4"/>',
  proof: '<path d="M12 3.5 19 6v5.6c0 4.2-2.9 7.4-7 8.9-4.1-1.5-7-4.7-7-8.9V6zM8.8 11.8l2.3 2.3 4.2-4.4"/>',
  plan: '<path d="M4.5 6.5 6 8l2.6-2.8M4.5 13 6 14.5l2.6-2.8M12 7h7.5M12 13.5h7.5M12 19.5h7.5M5 19.5h2.6"/>',
  graph: '<rect x="3.5" y="9" width="6" height="6" rx="2"/><rect x="14.5" y="3.5" width="6" height="6" rx="2"/><rect x="14.5" y="14.5" width="6" height="6" rx="2"/><path d="M9.5 12h2.2M14.5 6.5h-.8a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h.8"/>',
  states: '<path d="M19.5 10A7.8 7.8 0 0 0 5.2 8.2M4.5 14a7.8 7.8 0 0 0 14.3 1.8M5 4v4.4h4.4M19 20v-4.4h-4.4"/>',
  activity: '<path d="M4 10.5v3M8 7v10M12 4v16M16 8.5v7M20 10.5v3"/>',
  cost: '<path d="M7 4.5h10M7 9h10M7 4.5h3.2a4.5 4.5 0 0 1 0 9H7l7.2 6.5"/>',
  usage: '<path d="M4.2 17.5a8.8 8.8 0 1 1 15.6 0M12 14.5l3.8-5"/><circle cx="12" cy="14.8" r="1.2"/>',
  // The rest
  close: '<path d="M6.5 6.5l11 11M17.5 6.5l-11 11"/>',
  back: '<path d="M14.5 5.5 8 12l6.5 6.5"/>',
  write: '<path d="M19 12.5V18a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5.5M10 14l.6-3L18.3 3.3a1.5 1.5 0 0 1 2.4 2.4L13 13.4z"/>',
  grid: '<rect x="4" y="4" width="6.5" height="6.5" rx="1.8"/><rect x="13.5" y="4" width="6.5" height="6.5" rx="1.8"/><rect x="4" y="13.5" width="6.5" height="6.5" rx="1.8"/><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.8"/>',
  up: '<path d="M12 19V5.5M6 11.2 12 5.2l6 6"/>',
  plus: '<path d="M12 5.5v13M5.5 12h13"/>',
  sidebar: '<rect x="3.5" y="5" width="17" height="14" rx="3.5"/><path d="M9.5 5v14"/>',
  details: '<rect x="3.5" y="5" width="17" height="14" rx="3.5"/><path d="M14.5 5v14"/>',
  tick: '<path d="M5.5 12.5l4.2 4.2 8.8-9.4"/>',
  mic: '<rect x="9" y="3.5" width="6" height="11" rx="3"/><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v2.8"/>',
};
export const glyph = (name) => {
  const box = el("span", { className: "glyph" });
  box.setAttribute("aria-hidden", "true");
  box.innerHTML = `<svg viewBox="0 0 24 24">${GLYPHS[name]}</svg>`;
  return box;
};

/** Anything longer than a line reads the same way: a title, a line that says it all, then short points. */
export function briefing(value, { title = "", heading = "h2", lang = "" } = {}) {
  const { title: name, tldr, points } = value?.points && !value.do ? value : brief(value, title);
  const box = el("div", { className: "briefing" }, (name || title) && el(heading, { textContent: name || title }),
    tldr && el("p", { className: "tldr" }, el("b", { textContent: "TL;DR" }), ` ${tldr}`), points.length > 0 && el("ul", {}, ...points.map((point) => el("li", { textContent: point }))));
  // Headlines stay in English.
  if (lang) for (const part of box.querySelectorAll(".tldr, ul")) part.lang = lang;
  return box;
}

/** An agent as an app icon. Its colour is its state. */
export const icon = (role, size = "") => el("span", { className: `icon ${size}` }, glyph(role));

export function copy(text, label = t("Copy")) {
  const button = el("button", { type: "button", className: "small", textContent: label });
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = t("Copied");
    } catch {
      button.textContent = t("Could not copy");
    }
    setTimeout(() => (button.textContent = label), 2000);
  });
  return button;
}

export const code = (text) => el("pre", { className: "code", textContent: text });

/** A titled block of code with its own copy button. */
export const codeBox = (title, text, body = code(text)) =>
  el("div", { className: "codebox" }, el("div", { className: "codehead" }, el("span", { textContent: title }), copy(text)), body);

export const fold = (title, ...kids) => el("details", {}, el("summary", { textContent: title }), ...kids);

/** The feed keeps its place in the page and only gets what is new. */
export function drawFeed(box, task) {
  const fresh = box.task !== task || box.childElementCount > Math.max(1, task.feed.length);
  const stuck = fresh || box.scrollTop + box.clientHeight > box.scrollHeight - 60;
  if (fresh) box.replaceChildren();
  box.task = task;
  if (!task.feed.length) {
    box.replaceChildren(el("p", { className: "move", textContent: task.state === "waiting" ? t("This task starts when the ones before it are finished.") : t("Starting…") }));
    return;
  }
  if (box.firstChild && !box.firstChild.item) box.replaceChildren();
  task.feed.forEach((item, at) => {
    let node = box.children[at];
    if (item.kind === "tool") {
      if (!node) box.append(node = Object.assign(command(item.tool), { item }));
      if (item.tool.output != null && !node.finished) {
        node.finished = true;
        node.replaceWith(Object.assign(command(item.tool), { item, finished: true }));
      }
      return;
    }
    const size = `${item.text.length} ${task.state === "done"}`;
    if (node?.size === size) return;
    const answer = item.kind === "write" && task.state === "done" ? readable(item.text) : null;
    if (!node) box.append(node = el("p"));
    if (answer) node.replaceWith(Object.assign(answer, { item, size }));
    else Object.assign(node, { item, size, className: item.bad ? "bad" : item.kind, textContent: item.text });
  });
  if (stuck) box.scrollTop = box.scrollHeight;
}

export function command(tool) {
  const took = tool.took == null ? "" : `${(tool.took / 1000).toFixed(1)} s`;
  return el("div", { className: `tool${tool.failed ? " bad" : ""}` },
    el("p", {}, tool.about || t("Command"), el("span", { textContent: took })),
    code(tool.command), tool.output != null && code(tool.output || t("No output")));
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
    return value === true ? t("yes") : value === false ? t("no") : String(value);
  };
  const said = text.slice(0, from).trim();
  return el("div", { className: "answered" }, said ? el("p", { className: "write", textContent: said }) : null, show(value));
}

export const who = (task) => task.role === "judge" ? t("Plain code, no AI") : task.model ? modelName(task.model) : "";

/** What Sarvam's own status page says, in one line. */
export function sarvamLine(sarvam) {
  if (!sarvam?.known) return null;
  const link = el("a", { href: "https://status.sarvam.ai", target: "_blank", rel: "noopener", textContent: t("Sarvam's status page") });
  if (sarvam.fine) return el("p", { className: "sarvam fine" }, el("i"), link, el("span", { textContent: t("reports no problems") }));
  const parts = [...sarvam.down.map((part) => `${part.name} (${part.status})`), ...sarvam.notices.map((notice) => notice.name)];
  return el("p", { className: "sarvam down", role: "status" }, el("i"), link, el("span", { textContent: t("reports: {parts}", { parts: parts.join(", ") || t("a problem") }) }));
}

export function patchOf(text) {
  const box = el("pre", { className: "code" });
  for (const row of text.trimEnd().split("\n")) {
    box.append(el("span", { className: /^\+(?!\+\+)/.test(row) ? "add" : /^-(?!--)/.test(row) ? "del" : /^(diff|@@)/.test(row) ? "hunk" : "", textContent: `${row}\n` }));
  }
  return box;
}
