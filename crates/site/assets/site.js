(() => {
"use strict";
const script = document.currentScript;
const root = new URL("../", script.src);
const $ = (q, el = document) => el.querySelector(q);
const $$ = (q, el = document) => [...el.querySelectorAll(q)];

// The 404 and bandwidth pages cannot know their own depth.
for (const a of $$("a[data-home]")) a.href = new URL(a.dataset.home, root);

const menu = $(".langs");
if (menu) {
  addEventListener("click", e => { if (!menu.contains(e.target)) menu.open = false; });
  menu.addEventListener("keydown", e => {
    if (e.key === "Escape" && menu.open) { menu.open = false; $("summary", menu).focus(); }
  });
}

// Filters: the stylesheet hides squares, this keeps count.
const form = $(".filters"), grid = $(".grid");
if (form) {
  const update = () => {
    const states = $$("[type=checkbox]:checked", form).map(i => i.id.slice(2));
    const lang = $("[type=radio]:checked", form)?.id.slice(2);
    const cells = $$("tbody td", grid);
    const shown = cells.filter(td =>
      (!states.length || states.some(s => td.classList.contains(s))) &&
      (!lang || td.parentNode.dataset.l === lang));
    const status = $("#shown");
    status.textContent = states.length || lang
      ? status.dataset.text.replace("{n}", shown.length).replace("{total}", cells.length) : "";
    $("#none").hidden = shown.length > 0;
    $(".gridbox").hidden = !shown.length;
    const quiet = states.some(s => ["works", "untested", "na"].includes(s));
    for (const d of $$(".list details")) d.open = quiet;
  };
  form.addEventListener("change", update);
  form.addEventListener("submit", e => e.preventDefault());
  $("#none button").addEventListener("click", () => { form.reset(); update(); $("input", form).focus(); });
  addEventListener("pageshow", update);
}

// Arrow keys move through the grid, which is one tab stop.
if (grid) {
  grid.setAttribute("role", "grid");
  const rows = () => $$("tbody tr", grid).filter(r => r.offsetParent).map(r => $$("a", r));
  let current = $("tbody a", grid);
  for (const a of $$("tbody a", grid)) a.tabIndex = a === current ? 0 : -1;
  const seen = a => a && getComputedStyle(a).visibility !== "hidden" && a.offsetParent;
  const go = a => { current.tabIndex = -1; current = a; a.tabIndex = 0; };
  form.addEventListener("change", () => { if (!seen(current)) { const a = rows()[0]?.[0]; if (a) go(a); } });
  grid.addEventListener("focusin", e => { const a = e.target.closest("tbody a"); if (a) go(a); });
  grid.addEventListener("keydown", e => {
    const all = rows();
    let y = all.findIndex(r => r.includes(current)), x = all[y]?.indexOf(current);
    if (x === undefined || e.altKey || e.metaKey) return;
    const step = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [-1, 0], ArrowDown: [1, 0] }[e.key];
    let next;
    if (step) {
      do { y += step[0]; x += step[1]; next = all[y]?.[x]; } while (next && !seen(next));
    } else if (e.key === "Home" || e.key === "End") {
      const row = all[e.ctrlKey ? (e.key === "Home" ? 0 : all.length - 1) : y].filter(seen);
      next = e.key === "Home" ? row[0] : row.at(-1);
    } else return;
    e.preventDefault();
    if (next) next.focus();
  });
}

// Replay: a playhead crosses each strip. Long waits are shortened and quick steps slowed enough to follow.
const calm = matchMedia("(prefers-reduced-motion: reduce)");
for (const button of $$("[data-replay]")) {
  button.hidden = false;
  const label = button.textContent;
  const runs = $$(".run", button.closest(".part")).filter(r => $(".strip", r)).map(el => {
    const steps = $$(".log li", el), marks = $$(".mark", el), ms = steps.map(li => +li.dataset.ms), at = [0];
    for (let i = 1; i < ms.length; i++) at.push(at[i - 1] + Math.min(Math.max(ms[i] - ms[i - 1], 450), 1800));
    return { el, steps, marks, at, head: $(".head", el), x: marks.map(m => parseFloat(m.getAttribute("x"))) };
  });
  const end = Math.max(...runs.map(r => r.at.at(-1))) + 900;
  let frame = 0;
  const show = ({ steps, marks, at, x, head }, now) => {
    const last = at.findLastIndex(t => t <= now), next = last + 1 < at.length ? last + 1 : last;
    steps.forEach((li, i) => {
      li.classList.toggle("wait", i > last);
      li.classList.toggle("now", i === last);
      marks[i].classList.toggle("wait", i > last);
    });
    const part = next > last && !calm.matches ? (now - at[last]) / (at[next] - at[last]) : 0;
    const place = x[last] + (x[next] - x[last]) * part + "%";
    head.setAttribute("x1", place);
    head.setAttribute("x2", place);
  };
  const stop = () => {
    cancelAnimationFrame(frame);
    frame = 0;
    button.textContent = label;
    for (const r of runs) {
      r.el.classList.remove("playing");
      for (const el of [...r.steps, ...r.marks]) el.classList.remove("wait", "now");
    }
  };
  button.addEventListener("click", () => {
    if (frame) return stop();
    button.textContent = button.dataset.replay;
    for (const r of runs) r.el.classList.add("playing");
    let begin;
    const tick = t => {
      const now = t - (begin ??= t);
      if (now > end) return stop();
      for (const r of runs) show(r, now);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
  });
}

for (const button of navigator.clipboard ? $$("[data-copy]") : []) {
  button.hidden = false;
  const label = button.textContent;
  button.addEventListener("click", async () => {
    await navigator.clipboard.writeText($("code", button.parentNode).textContent);
    button.textContent = button.dataset.copy;
    setTimeout(() => { button.textContent = label; }, 2000);
  });
}

// Sign-in and reruns exist only where the server answers. Elsewhere the page stays as it is.
const account = $("#account");
if (!account) return;
const home = new URL(account.dataset.home, location.href);
const api = (path, options) => fetch(new URL("api/" + path, root), options);
const h = (tag, props, ...children) => {
  const el = Object.assign(document.createElement(tag), props);
  el.append(...children.filter(c => c != null));
  return el;
};
let me, text;

const signIn = () => {
  const here = location.pathname.startsWith(home.pathname + "signin") ? home.pathname + "reruns/" : location.pathname;
  const next = new URLSearchParams(location.search).get("next") || here;
  return h("a", { className: "main", href: new URL("auth/login?next=" + encodeURIComponent(next), root) }, text["signin.button"]);
};

const symbol = id => {
  const ns = "http://www.w3.org/2000/svg", svg = document.createElementNS(ns, "svg"), use = document.createElementNS(ns, "use");
  svg.setAttribute("class", "i");
  svg.setAttribute("aria-hidden", "true");
  use.setAttribute("href", "#" + id);
  svg.append(use);
  return svg;
};

const drawAccount = () => {
  account.hidden = false;
  if (!me.user) {
    const next = location.pathname === home.pathname ? "" : "?next=" + encodeURIComponent(location.pathname);
    account.append(h("a", { href: new URL("signin/" + next, home) }, text["nav.signin"]));
    return;
  }
  account.append(h("a", { href: new URL("reruns/", home) }, text["nav.reruns"]));
};

const signOut = () => h("p", {}, text["signin.done"].replace("{name}", me.user.name) + " ",
  h("button", { className: "plain", type: "button", onclick: async () => {
    await fetch(new URL("auth/logout", root), { method: "POST", headers: { "X-CSRF-Token": me.csrf } }).catch(() => {});
    location.reload();
  } }, text["nav.signout"]));

const drawSignIn = box => {
  $(".offline", box).replaceWith(me.user ? signOut() : h("p", {}, signIn()));
};

const drawRerun = box => {
  const { integration, check, main } = box.dataset, variants = JSON.parse(box.dataset.variants);
  const status = h("p", { role: "status" }), left = h("p", { className: "note" });
  const count = () => { left.textContent = text["rerun.left"].replace("{n}", me.user.left); };
  const body = [h("h2", {}, text["rerun.title"])];
  if (!me.reruns) body.push(h("p", {}, text["rerun.paused"]));
  else if (!me.user) body.push(h("p", {}, signIn()));
  else {
    const select = (label, name, options) => h("label", {}, h("span", {}, label),
      h("select", { name }, ...options.map(([value, text]) => h("option", { value }, text))));
    const button = h("button", { className: "main" }, text["rerun.button"]);
    const form = h("form", { className: "ask", onsubmit: async e => {
      e.preventDefault();
      const f = new FormData(form);
      button.disabled = true;
      let code = "busy";
      try {
        const r = await api("reruns", { method: "POST",
          headers: { "Content-Type": "application/json", "X-CSRF-Token": me.csrf },
          body: JSON.stringify({ integration, check, variant: f.get("variant"), target: f.get("target") }) });
        code = r.ok ? "queued" : (await r.json()).error;
        if (r.status === 201) { me.user.left--; count(); }
      } catch {}
      status.textContent = (text["rerun." + code] ?? text["rerun.busy"]) + " ";
      if (code === "queued" || code === "active_job")
        status.append(h("a", { href: new URL("reruns/", home) }, text["rerun.follow"]));
      button.disabled = code === "queued";
    } },
      variants.length ? select(text["rerun.which"], "variant", variants) : null,
      select(text["rerun.target"], "target", [["release", text["rerun.release"]], ...main === undefined ? [] : [["main", text["rerun.main"]]]]),
      button);
    count();
    body.push(form, status, left);
  }
  box.replaceChildren(...body);
  box.hidden = false;
};

const drawReruns = box => {
  const names = JSON.parse(box.dataset.names), name = id => names[id] ?? id;
  const lang = document.documentElement.lang;
  const when = new Intl.DateTimeFormat(lang === "en" ? "en-IN" : lang, { dateStyle: "medium", timeStyle: "short" });
  const busy = ["queued", "leased", "running", "retry_waiting"];
  let wait = 0, timer;
  const message = (title, words, action) => box.replaceChildren(
    h("div", { className: "empty" }, title && h("h2", {}, title), h("p", {}, words), action));
  const load = async () => {
    clearTimeout(timer);
    let jobs;
    try {
      const r = await api("reruns");
      if (r.status === 401) return message("", text["reruns.signin"], signIn());
      if (!r.ok) throw 0;
      ({ jobs } = await r.json());
    } catch {
      return message(text["reruns.error_title"], text["reruns.error"],
        h("button", { className: "main", type: "button", onclick: start }, text["reruns.retry"]));
    }
    if (!jobs.length) return message(text["reruns.empty_title"], text["reruns.empty"], h("a", { className: "main", href: home }, text["reruns.browse"]));
      box.replaceChildren(h("ul", { className: "checks" }, ...jobs.map(job => h("li", {},
      h("a", { href: new URL(`r/${job.integration}/${job.check}/`, home) },
        h("span", { className: "n" }, h("b", {}, `${name("i/" + job.integration)}, ${name("r/" + job.check)}`),
          h("span", {}, [job.variant && name("v/" + job.variant), text["rerun." + job.target], when.format(job.created_at * 1000)].filter(Boolean).join(", "))),
        h("span", { className: "t job-" + job.status }, h("span", { className: "s" }, symbol({ failed: "untested", published: "fixed", reported: "fixed" }[job.status] ?? "wait"), text["job." + job.status])))))));
    const asks = jobs.filter(j => busy.includes(j.status) && j.poll_after).map(j => j.poll_after);
    if (!asks.length) return;
    wait = Math.min(Math.max(wait * 1.5, ...asks), 300);
    timer = setTimeout(() => document.hidden ? document.addEventListener("visibilitychange", load, { once: true }) : load(), wait * 1000);
  };
  const start = () => {
    box.replaceChildren(h("p", { className: "loading", role: "status" }, text["reruns.loading"]));
    load();
  };
  if (!me.user) return message("", text["reruns.signin"], signIn());
  box.after(signOut());
  start();
};

// The static text says "read-only copy", so keep it hidden until the server has had a chance to answer.
const pending = $("#reruns, .offline");
pending?.classList.add("pending");
(async () => {
  try {
    const r = await api("me");
    if (!r.ok) return;
    me = await r.json();
    if (!me.login && !me.user) return;
    text = await (await fetch(script.dataset.ui)).json();
  } catch { return; } finally { pending?.classList.remove("pending"); }
  drawAccount();
  const pages = { "#signin": drawSignIn, "#rerun": drawRerun, "#reruns": drawReruns };
  for (const [id, draw] of Object.entries(pages)) { const box = $(id); if (box) draw(box); }
  const failed = new URLSearchParams(location.search).get("login"), notice = $("#notice");
  if (notice && ["failed", "expired", "cancelled"].includes(failed)) {
    notice.textContent = text["signin." + failed];
    notice.hidden = false;
  }
})();
})();
