// Draws any graph the orchestrator comes up with, from top to bottom, and always fits it into its pane.
import { count, isBusy, t } from "./world.js";
import { el, icon } from "./draw.js";

const [SIDE, HEAD, BEND] = [18, 9, 11];
const SIZES = [[212, 62], [180, 62], [152, 80]];
const SVG = "http://www.w3.org/2000/svg";

/** Places for the tasks, and for the bends of lines that pass other tasks on their way down. */
function layout(world, WIDE, most) {
  const tasks = world.chart;
  const here = new Set(tasks.map((task) => task.id));
  // The orchestrator of the round shown, which may not be the latest one.
  const lead = tasks.findLast((task) => task.role === "orchestrator");
  const all = new Map(tasks.map((task) => {
    const needs = task.needs.filter((id) => here.has(id));
    // Whatever waits for nobody was handed out by the orchestrator.
    // So was work that builds only on an earlier round.
    const given = lead && task.id > lead.id && needs.every((id) => id < lead.id);
    return [task.id, given ? [...needs, lead.id] : needs];
  }));
  // A line that another path already implies would only add clutter.
  const reaches = (from, to) => all.get(from).some((need) => need === to || reaches(need, to));
  const above = new Map([...all].map(([id, needs]) => [id, needs.filter((need) => !needs.some((other) => other !== need && reaches(other, need)))]));
  // Row by row, oldest task first. What does not fit in a row moves to the next one.
  const level = new Map();
  for (let row = 0; level.size < here.size; row++) {
    const free = [...here].filter((id) => !level.has(id) && above.get(id).every((need) => level.has(need)));
    for (const id of free.slice(0, most)) level.set(id, row);
  }
  const depth = (id) => level.get(id);
  const rows = [];
  for (const id of here) (rows[depth(id)] ??= []).push({ key: `${id}`, id, wide: WIDE, ups: [], downs: [] });
  const spots = new Map(rows.flat().map((spot) => [spot.key, spot]));
  const lines = [];
  for (const [id, needs] of above) {
    for (const need of needs) {
      let from = spots.get(`${need}`);
      const path = [from];
      for (let at = depth(need) + 1; at <= depth(id); at++) {
        const last = at === depth(id);
        const spot = last ? spots.get(`${id}`) : { key: `${need}>${id}@${at}`, wide: 26, ups: [], downs: [] };
        if (!last) rows[at].push(spot);
        from.downs.push(spot);
        spot.ups.push(from);
        path.push(spot);
        from = spot;
      }
      lines.push({ key: `${need}>${id}`, need, id, path });
    }
  }
  const pack = (row) => {
    const all = row.reduce((sum, spot) => sum + spot.wide + SIDE, -SIDE);
    let x = -all / 2;
    for (const spot of row) {
      spot.x = x + spot.wide / 2;
      x += spot.wide + SIDE;
    }
  };
  rows.forEach(pack);
  const middle = (spots) => spots.reduce((sum, spot) => sum + spot.x, 0) / spots.length;
  // Each pass sorts a row by where its neighbours are, which untangles the lines.
  for (let pass = 0; pass < 6; pass++) {
    const side = pass % 2 ? "downs" : "ups";
    for (const row of pass % 2 ? [...rows].reverse() : rows) {
      const wish = new Map(row.map((spot) => [spot, spot[side].length ? middle(spot[side]) : spot.x]));
      row.sort((a, b) => wish.get(a) - wish.get(b));
      pack(row);
    }
  }
  // A row with a single task sits right under what it follows.
  for (const row of rows) if (row.length === 1 && row[0].ups.length) row[0].x = middle(row[0].ups);
  const edges = rows.flat().flatMap((spot) => [spot.x - spot.wide / 2, spot.x + spot.wide / 2]);
  const left = Math.min(...edges);
  return { WIDE, rows, spots, lines, left, wide: Math.max(...edges) - left };
}

/** Straight down, a rounded turn, across, a rounded turn, straight down. */
function draw(path, TALL, lane) {
  let d = "";
  path.forEach((spot, at) => {
    if (!at) {
      d = `M${spot.x} ${spot.y + TALL}`;
      return;
    }
    const [from, last] = [path[at - 1], at === path.length - 1];
    const [y1, y2] = [from.y + TALL, spot.y - (last ? HEAD - 1 : 0)];
    const across = spot.x - from.x;
    if (Math.abs(across) < 1) d += `V${y2}`;
    else {
      const y = lane(from, spot);
      const [side, r] = [Math.sign(across), Math.min(BEND, Math.abs(across) / 2, y - y1, y2 - y)];
      d += `V${y - r}Q${from.x} ${y} ${from.x + side * r} ${y}H${spot.x - side * r}Q${spot.x} ${y} ${spot.x} ${y + r}V${y2}`;
    }
    if (!last) d += `V${spot.y + TALL}`;
  });
  return d;
}

/** Lines that split from one task or meet at one share a level. Others get their own, so none can be mistaken. */
function lanes(view, TALL) {
  const level = new Map();
  view.rows.forEach((row, at) => {
    if (!at) return;
    const keys = new Set();
    for (const spot of row) for (const up of spot.ups) if (Math.abs(up.x - spot.x) >= 1) keys.add(spot.ups.length > 1 ? spot : up);
    const [top, gap] = [view.rows[at - 1][0].y + TALL, view.down - HEAD];
    [...keys].forEach((key, index) => level.set(`${at} ${key.key}`, top + (gap * (index + 1)) / (keys.size + 1)));
  });
  const rowOf = new Map(view.rows.flatMap((row, at) => row.map((spot) => [spot, at])));
  return (from, to) => level.get(`${rowOf.get(to)} ${(to.ups.length > 1 ? to : from).key}`);
}

export const graph = {
  name: "Graph", glyph: "graph",
  draw(box, world, app) {
    if (box.world !== world || !box.board) {
      Object.assign(box, { world, nodes: new Map(), wires: new Map(), heads: new Map(), key: "" });
      box.svg = document.createElementNS(SVG, "svg");
      box.svg.setAttribute("aria-hidden", "true");
      box.board = el("div", { className: "board" }, box.svg);
      box.replaceChildren(box.board);
    }
    const key = `${box.clientWidth} ${box.clientHeight} ${world.shape} ${world.tasks.length}`;
    if (key !== box.key && box.clientWidth) {
      box.key = key;
      const [roomX, roomY] = [box.clientWidth - 32, box.clientHeight - 36];
      // Wide graphs get narrower tasks before everything gets smaller. Tall ones get shorter lines.
      const fit = (view, TALL) => {
        const gaps = view.rows.length - 1;
        const least = view.rows.length * TALL + gaps * 30;
        const scale = Math.min(1.12, roomX / view.wide, roomY / least);
        const down = gaps ? Math.min(58, (roomY / scale - view.rows.length * TALL) / gaps) : 0;
        return { ...view, TALL, scale, down, tall: view.rows.length * TALL + gaps * down };
      };
      const view = SIZES.map(([wide, tall]) => fit(layout(world, wide, Math.max(2, Math.round(roomX / 190))), tall)).reduce((best, next) => next.scale > best.scale * 1.04 ? next : best);
      const { scale, WIDE, TALL } = view;
      box.board.classList.toggle("narrow", WIDE < 180);
      view.rows.forEach((row, at) => row.forEach((spot) => (spot.y = at * (TALL + view.down))));
      const [x, y] = [16 + (roomX - view.wide * scale) / 2 - view.left * scale, 14 + (roomY - view.tall * scale) / 2];
      box.board.style.transform = `translate(${x}px, ${y}px) scale(${scale})`;
      const kept = new Set();
      for (const { id, x, y } of view.spots.values()) {
        if (id == null) continue;
        kept.add(id);
        let node = box.nodes.get(id);
        if (!node) {
          const task = world.tasks[id];
          node = el("button", { type: "button", className: "node" }, icon(task.role), el("span", {}, el("strong"), el("small")));
          node.addEventListener("click", () => app.inspect(id));
          node.style.height = `${TALL}px`;
          box.nodes.set(id, node);
          box.board.append(node);
        }
        node.style.width = `${WIDE}px`;
        node.style.transform = `translate(${x - WIDE / 2}px, ${y}px)`;
      }
      for (const [id, node] of box.nodes) {
        if (kept.has(id)) continue;
        node.remove();
        box.nodes.delete(id);
      }
      box.svg.replaceChildren();
      box.wires.clear();
      box.heads.clear();
      const lane = lanes(view, TALL);
      for (const line of view.lines) {
        const path = document.createElementNS(SVG, "path");
        path.setAttribute("d", draw(line.path, TALL, lane));
        box.svg.append(path);
        box.wires.set(line.key, { ...line, path });
        if (box.heads.has(line.id)) continue;
        const { x, y } = line.path.at(-1);
        const head = document.createElementNS(SVG, "path");
        head.setAttribute("d", `M${x - 4.5} ${y - HEAD}H${x + 4.5}L${x} ${y - 2.5}Z`);
        box.heads.set(line.id, head);
      }
      box.svg.append(...box.heads.values());
    }
    for (const [id, node] of box.nodes) {
      const task = world.tasks[id];
      const [face, words] = node.children;
      face.dataset.s = world.look(task);
      node.dataset.s = task.state;
      const lead = task.role === "orchestrator";
      const name = lead ? t("Orchestrator") : task.about;
      const line = lead ? leadLine(world, task) : task.state === "waiting" ? t(task.name) : `${t(task.name)}: ${world.line(task, app.now)}`;
      if (words.firstChild.textContent !== name) {
        words.firstChild.textContent = name;
        node.title = name;
      }
      if (words.lastChild.textContent !== line) words.lastChild.textContent = line;
      node.setAttribute("aria-pressed", app.open === id);
    }
    // Lines still to come are faint, used ones are clear, and work in progress flows.
    for (const { path, id, need } of box.wires.values()) {
      const [task, from] = [world.tasks[id], world.tasks[need]];
      const kind = isBusy(task) && task.role !== "orchestrator" ? "live" : task.started != null && from.started != null ? "used" : "";
      if (path.getAttribute("class") === kind) continue;
      path.setAttribute("class", kind);
      if (kind === "live") box.svg.insertBefore(path, box.heads.values().next().value);
    }
    for (const [id, head] of box.heads) {
      const task = world.tasks[id];
      head.setAttribute("class", `head ${isBusy(task) && task.role !== "orchestrator" ? "live" : task.started != null ? "used" : ""}`);
    }
  },
};

function leadLine(world, task) {
  if (isBusy(task)) return world.redraws ? t("Redrawing the graph") : t("Designing the graph");
  if (world.redraws < 2) return t("Designed this graph");
  return count(world.redraws - 1, "Redrew this graph once", "Redrew this graph {n} times");
}
