// Draws any graph the orchestrator comes up with, from top to bottom, and always fits it into its pane.
import { count, isBusy, t } from "./world.js";
import { el, icon } from "./draw.js";

const SIDE = 16;
const SIZES = [[212, 62], [180, 62], [152, 80]];
const SVG = "http://www.w3.org/2000/svg";

/** Places for the tasks, and for the bends of lines that pass other tasks on their way down. */
function layout(world, WIDE, most) {
  const tasks = world.drawn;
  const here = new Set(tasks.map((task) => task.id));
  const lead = world.lead;
  const above = new Map(tasks.map((task) => {
    const needs = task.needs.filter((id) => here.has(id));
    // Whatever waits for nobody was handed out by the orchestrator.
    return [task.id, needs.length || !lead || task.id <= lead.id ? needs : [lead.id]];
  }));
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

function draw(path, TALL) {
  let d = "";
  path.forEach((spot, at) => {
    if (!at) d = `M${spot.x} ${spot.y + TALL + 3}`;
    else {
      const [from, last] = [path[at - 1], at === path.length - 1];
      const [y1, y2] = [from.y + TALL + (at === 1 ? 3 : 0), spot.y - (last ? 7 : 0)];
      const bend = (y2 - y1) * 0.55;
      d += `C${from.x} ${y1 + bend} ${spot.x} ${y2 - bend} ${spot.x} ${y2}`;
      if (!last) d += `V${spot.y + TALL}`;
    }
  });
  return d;
}

export const graph = {
  name: "Graph", glyph: "graph",
  draw(box, world, app) {
    if (box.world !== world || !box.board) {
      Object.assign(box, { world, nodes: new Map(), wires: new Map(), key: "" });
      box.svg = document.createElementNS(SVG, "svg");
      box.svg.setAttribute("aria-hidden", "true");
      box.svg.innerHTML = '<defs><marker id="tip" viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="9" markerHeight="9" markerUnits="userSpaceOnUse" orient="auto"><path d="M1.5 1 6.5 4 1.5 7"/></marker></defs>';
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
        const least = view.rows.length * TALL + gaps * 26;
        const scale = Math.min(1.12, roomX / view.wide, roomY / least);
        const down = gaps ? Math.min(64, (roomY / scale - view.rows.length * TALL) / gaps) : 0;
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
      for (const { path } of box.wires.values()) path.remove();
      box.wires.clear();
      for (const line of view.lines) {
        const path = document.createElementNS(SVG, "path");
        path.setAttribute("d", draw(line.path, TALL));
        path.setAttribute("marker-end", "url(#tip)");
        box.svg.append(path);
        box.wires.set(line.key, { ...line, path });
      }
    }
    for (const [id, node] of box.nodes) {
      const task = world.tasks[id];
      const [face, words] = node.children;
      face.dataset.s = world.look(task);
      node.dataset.s = task.state;
      const lead = task === world.lead;
      const name = lead ? t("Orchestrator") : task.about;
      const line = lead ? leadLine(world, task) : task.state === "waiting" ? t(task.name) : `${t(task.name)}: ${world.line(task, app.now)}`;
      if (words.firstChild.textContent !== name) {
        words.firstChild.textContent = name;
        node.title = name;
      }
      if (words.lastChild.textContent !== line) words.lastChild.textContent = line;
      node.setAttribute("aria-pressed", app.open === id);
    }
    for (const { path, id, need } of box.wires.values()) {
      const [task, from] = [world.tasks[id], world.tasks[need]];
      path.setAttribute("class", isBusy(task) && task !== world.lead ? "live" : task.started != null && from.started != null ? "used" : "");
    }
  },
};

function leadLine(world, task) {
  if (isBusy(task)) return world.redraws ? t("Redrawing the graph") : t("Designing the graph");
  if (world.redraws < 2) return t("Designed this graph");
  return count(world.redraws - 1, "Redrew this graph once", "Redrew this graph {n} times");
}
