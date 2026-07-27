// SVG VRP map: places the depot and customers from the geometry sidecar and, on
// demand, draws each vehicle's route from a solution's decision arrays.
//
// Node ids are 1-based and align with the solver's succ/veh/arr/load arrays:
// node id `k` <-> array index `k-1`. Ids 1..customers are customers, the
// following ids are one depot copy per vehicle (each carrying its `vehicle`).

const SVG = "http://www.w3.org/2000/svg";
const SIZE = 560; // square canvas, in px
const MARGIN = 48;

// One colour per vehicle (1-based). Extended/cycled if there are more vehicles.
export const VEHICLE_COLORS = ["#d6336c", "#1c7ed6", "#2f9e44", "#f08c00", "#7048e8", "#0ca678"];

export function vehicleColor(v) {
  return VEHICLE_COLORS[(v - 1) % VEHICLE_COLORS.length];
}

function el(tag, attrs = {}, children = []) {
  const node = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  for (const c of children) node.appendChild(c);
  return node;
}

// Build the world->pixel projection from the geometry bounds, flipping y so that
// north (+y) is up on screen. A little padding keeps nodes off the edge.
function projector(geom) {
  const b = geom.bounds;
  const pad = 0.6;
  const minX = b.minX - pad;
  const maxX = b.maxX + pad;
  const minY = b.minY - pad;
  const maxY = b.maxY + pad;
  const span = SIZE - 2 * MARGIN;
  const sx = (x) => MARGIN + ((x - minX) / (maxX - minX)) * span;
  const sy = (y) => MARGIN + ((maxY - y) / (maxY - minY)) * span;
  return { sx, sy };
}

/**
 * Render the static base map (depot, customers, the pickup->delivery request)
 * into `container`. Returns a handle with the svg, projector, and the layer the
 * routes are drawn into, so renderSolution can update just the routes.
 */
export function renderMap(container, geom) {
  const { sx, sy } = projector(geom);
  container.replaceChildren();

  const svg = el("svg", {
    viewBox: `0 0 ${SIZE} ${SIZE}`,
    class: "vrp-map",
    role: "img",
    "aria-label": "Vehicle routing map",
  });

  const routesLayer = el("g", { class: "routes" });
  const requestLayer = el("g", { class: "request" });
  const nodesLayer = el("g", { class: "nodes" });
  // Routes sit under the request hint, which sits under the node markers.
  svg.append(routesLayer, requestLayer, nodesLayer);

  const byId = new Map(geom.nodes.map((n) => [n.id, n]));

  // The synchronisation request, drawn as a faint dashed link between its ends.
  for (const req of geom.requests || []) {
    const p = byId.get(req.pickup);
    const d = byId.get(req.deliver);
    if (p && d) {
      requestLayer.appendChild(
        el("line", {
          x1: sx(p.x),
          y1: sy(p.y),
          x2: sx(d.x),
          y2: sy(d.y),
          class: "request-link",
        }),
      );
    }
  }
  const pickupIds = new Set((geom.requests || []).map((r) => r.pickup));
  const deliverIds = new Set((geom.requests || []).map((r) => r.deliver));

  for (const n of geom.nodes) {
    const cx = sx(n.x);
    const cy = sy(n.y);
    if (n.type === "depot") {
      // Draw a single depot marker (all copies share the same coordinates).
      if (n.vehicle === Math.min(...geom.nodes.filter((m) => m.type === "depot").map((m) => m.vehicle))) {
        nodesLayer.appendChild(el("rect", { x: cx - 11, y: cy - 11, width: 22, height: 22, class: "depot" }));
        nodesLayer.appendChild(
          el("text", { x: cx, y: cy + 4, class: "depot-label" }, [document.createTextNode("D")]),
        );
      }
      continue;
    }
    const g = el("g", { class: "node-group", "data-id": String(n.id) });
    const circle = el("circle", { cx, cy, r: 14, class: "customer", "data-id": String(n.id) });
    g.appendChild(circle);
    g.appendChild(el("text", { x: cx, y: cy + 4, class: "node-label" }, [document.createTextNode(String(n.id))]));

    // Pickup / delivery badge for the request pair.
    if (pickupIds.has(n.id) || deliverIds.has(n.id)) {
      g.appendChild(el("circle", { cx, cy, r: 19, class: "request-ring" }));
      const tag = pickupIds.has(n.id) ? "P" : "D";
      g.appendChild(
        el("text", { x: cx + 20, y: cy - 14, class: "request-badge" }, [document.createTextNode(tag)]),
      );
    }

    // A small below-node line for arrival/load, filled in by renderSolution.
    g.appendChild(el("text", { x: cx, y: cy + 30, class: "node-annot", "data-annot": String(n.id) }, []));

    // Tooltip with the static facts from the geometry.
    const parts = [`customer ${n.id}`];
    if (n.demand != null) parts.push(`demand ${n.demand}`);
    if (n.tw) parts.push(`window [${n.tw[0]}, ${n.tw[1]}]`);
    g.appendChild(el("title", {}, [document.createTextNode(parts.join(" · "))]));

    nodesLayer.appendChild(g);
  }

  container.appendChild(svg);
  return { svg, sx, sy, routesLayer, nodesLayer, byId, geom, customers: geom.customers };
}

/**
 * Draw the routes of a solution onto a map handle. `outputs` is the engine's
 * solution payload ({ succ, veh, arr, load, ... }), all 1-based-node arrays.
 */
export function renderSolution(handle, outputs) {
  const { sx, sy, routesLayer, nodesLayer, byId, geom } = handle;
  const N = geom.customers;
  const succ = outputs.succ;
  const veh = outputs.veh;
  const arr = outputs.arr || [];
  const load = outputs.load || [];

  routesLayer.replaceChildren();

  // Walk the giant tour from each vehicle's depot copy, collecting the customers
  // it serves until the tour reaches the next depot copy.
  for (const depot of geom.nodes.filter((n) => n.type === "depot")) {
    const k = depot.vehicle;
    const path = [depot.id];
    let cur = succ[depot.id - 1];
    let guard = 0;
    // Follow successors through customers; stop at the next depot copy (cur > N).
    while (cur <= N && guard++ < N + 1) {
      path.push(cur);
      cur = succ[cur - 1];
    }
    // Close the loop back to the depot (the van returns home).
    path.push(depot.id);

    if (path.length <= 2) continue; // idle vehicle: depot -> depot

    const points = path.map((id) => {
      const n = byId.get(id);
      return `${sx(n.x)},${sy(n.y)}`;
    });
    routesLayer.appendChild(
      el("polyline", {
        points: points.join(" "),
        class: "route",
        stroke: vehicleColor(k),
        "data-vehicle": String(k),
      }),
    );
  }

  // Colour each customer by its vehicle and fill in arrival/load annotations.
  for (const n of geom.nodes) {
    if (n.type !== "customer") continue;
    const circle = nodesLayer.querySelector(`circle.customer[data-id="${n.id}"]`);
    if (circle) {
      circle.style.fill = vehicleColor(veh[n.id - 1]);
      circle.classList.add("assigned");
    }
    const annot = nodesLayer.querySelector(`text.node-annot[data-annot="${n.id}"]`);
    if (annot) {
      const a = arr[n.id - 1];
      const l = load[n.id - 1];
      annot.textContent = a != null ? `t=${a}${l != null ? ` · q=${l}` : ""}` : "";
    }
  }
}

/** Remove any drawn routes and reset customer colouring/annotations. */
export function clearSolution(handle) {
  const { routesLayer, nodesLayer, geom } = handle;
  routesLayer.replaceChildren();
  for (const n of geom.nodes) {
    if (n.type !== "customer") continue;
    const circle = nodesLayer.querySelector(`circle.customer[data-id="${n.id}"]`);
    if (circle) {
      circle.style.fill = "";
      circle.classList.remove("assigned");
    }
    const annot = nodesLayer.querySelector(`text.node-annot[data-annot="${n.id}"]`);
    if (annot) annot.textContent = "";
  }
}
