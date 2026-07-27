// App orchestration: load the assets, drive the worker, and wire the
// assert -> consequences -> solution loop between the map and panel.

import { HuubClient } from "./lib/huub-client.js";
import { renderMap, renderSolution, clearSolution, vehicleColor } from "./map.js";
import { renderPanel } from "./panel.js";

const app = {
  client: new HuubClient(),
  geom: null,
  descriptions: new Map(), // label -> human description (from the geometry sidecar)
  state: null, // latest engine classification
  stack: [], // assumption stack; each entry carries the consequences it forced
  scenarios: [], // the loaded scenario manifest
  scenarioId: null, // id of the current scenario
  initialRanges: {}, // chain label -> [lo, hi] at init, the number-line axis
  baseForced: [], // facets forced under the empty stack (the "Global forced" pane)
  weights: null, // Map(candidateIndex -> {true, false}); computed on demand, cleared on change
  weighing: false,
  busy: false,
  message: null,
};

let mapHandle = null;
let flashTimer = null;

const els = {
  map: document.getElementById("map"),
  caption: document.getElementById("map-caption"),
  legend: document.getElementById("legend"),
  panel: document.getElementById("panel"),
  scenarioSelect: document.getElementById("scenario-select"),
  tip: document.getElementById("tip"),
};

function render() {
  renderPanel(els.panel, app, handlers);
}

// Asset loading. In the standalone single-file build the scenario files are
// inlined as `globalThis.__ASSETS` (a path -> text map); otherwise they are
// fetched over http relative to the page.
async function loadText(path) {
  const inlined = globalThis.__ASSETS;
  if (inlined && path in inlined) return inlined[path];
  const res = await fetch("./" + path);
  return res.text();
}
async function loadJson(path) {
  return JSON.parse(await loadText(path));
}

function setBusy(b) {
  app.busy = b;
  document.body.classList.toggle("busy", b);
  els.scenarioSelect.disabled = b; // don't switch scenarios mid-operation
}

// Run an async engine action with the panel disabled, re-rendering around it.
async function withBusy(fn) {
  setBusy(true);
  render();
  try {
    await fn();
  } catch (err) {
    flash(String((err && err.message) || err), "error");
  } finally {
    setBusy(false);
    render();
  }
}

function flash(text, kind) {
  app.message = { text, kind };
  render();
  if (flashTimer) clearTimeout(flashTimer);
  flashTimer = setTimeout(() => {
    app.message = null;
    render();
  }, 4500);
}

// The label a candidate index shows under the *current* state (it was a facet
// when the button was clicked, but may have become forced after asserting).
function currentLabel(index) {
  const f = app.state.facets.find((x) => x.index === index);
  if (f) return f.label;
  const g = app.state.forced.find((x) => x.index === index);
  return g ? g.label : `#${index}`;
}

// Each vehicle's customers, by walking the giant tour from its depot copy.
function buildRoutes(geom, succ) {
  const N = geom.customers;
  const routes = [];
  for (const depot of geom.nodes.filter((n) => n.type === "depot")) {
    const customers = [];
    let cur = succ[depot.id - 1];
    let guard = 0;
    while (cur <= N && guard++ < N + 1) {
      customers.push(cur);
      cur = succ[cur - 1];
    }
    routes.push({ vehicle: depot.vehicle, customers });
  }
  routes.sort((a, b) => a.vehicle - b.vehicle);
  return routes;
}

function solutionCaption(outputs) {
  const routes = buildRoutes(app.geom, outputs.succ);
  const parts = routes.map((r) => {
    const swatch = `<span class="swatch" style="background:${vehicleColor(r.vehicle)}"></span>`;
    const body = r.customers.length ? r.customers.join(" → ") : "idle";
    return `${swatch}van ${r.vehicle}: ${body}`;
  });
  let total = "";
  if (Array.isArray(outputs.arc_cost)) {
    const sum = outputs.arc_cost.reduce((a, b) => a + (Number(b) || 0), 0);
    total = ` · total distance <strong>${sum}</strong>`;
  }
  return parts.join("&nbsp;&nbsp;") + total;
}

// Re-solve under the current assumptions and redraw the map. Called after every
// state change so the map always shows a representative plan ("always show
// solution"), no button needed.
async function refreshSolution() {
  if (!mapHandle) return;
  const res = await app.client.solution();
  if (res && res.feasible && !res.error) {
    renderSolution(mapHandle, res.outputs);
    els.caption.innerHTML = solutionCaption(res.outputs);
  } else {
    clearSolution(mapHandle);
    els.caption.innerHTML = '<span class="muted">no solution under the current assumptions</span>';
  }
}

// Apply a state-changing engine result: refresh the map and clear any weights
// (they are now stale and costly to recompute — the user asks for them again).
async function afterMutation(state) {
  app.message = null;
  app.state = state;
  app.weights = null;
  await refreshSolution();
}

const handlers = {
  onAssert: (index, value) =>
    withBusy(async () => {
      const label = currentLabel(index);
      const res = await app.client.assert(index, value);
      if (res.error) {
        flash(res.error, "error");
        return;
      }
      // Record the facets this assumption forced, to nest under it in the panel.
      app.stack.push({ kind: "facet", index, label, value, removed: res.removed });
      await afterMutation(res.state);
    }),

  onAssertChain: (label, le, threshold) =>
    withBusy(async () => {
      const res = await app.client.assertChain(label, le, threshold);
      if (res.error) {
        flash(res.error, "error");
        return;
      }
      app.stack.push({ kind: "chain", label, le, threshold, removed: res.removed });
      await afterMutation(res.state);
    }),

  onWithdraw: () =>
    withBusy(async () => {
      const res = await app.client.withdraw();
      if (res.error) {
        flash(res.error, "error");
        return;
      }
      app.stack.pop();
      await afterMutation(res.state);
    }),

  onReset: () =>
    withBusy(async () => {
      const res = await app.client.reset();
      app.stack = [];
      await afterMutation(res.state);
    }),

  onComputeWeights: () =>
    withBusy(async () => {
      app.weighing = true;
      render();
      const res = await app.client.weights();
      app.weighing = false;
      if (res && res.error) {
        flash(res.error, "error");
        app.weights = null;
        return;
      }
      app.weights = res && res.facets ? new Map(res.facets.map((f) => [f.index, f])) : null;
    }),
};

function renderLegend(geom) {
  const items = [];
  for (let k = 1; k <= geom.vehicles; k++) {
    items.push(
      `<span class="legend-item"><span class="swatch" style="background:${vehicleColor(k)}"></span>van ${k} (cap ${geom.capacities[k - 1]})</span>`,
    );
  }
  items.push(`<span class="legend-item"><span class="legend-depot"></span>depot</span>`);
  if ((geom.requests || []).length) {
    const r = geom.requests[0];
    items.push(
      `<span class="legend-item"><span class="legend-request"></span>pickup ${r.pickup} → delivery ${r.deliver} (same van, in order)</span>`,
    );
  }
  els.legend.innerHTML = items.join("");
}

// Load a scenario: its precompiled model + geometry, re-initialise the engine,
// reset all per-scenario state, and redraw. Used for the initial load and every
// time the user switches scenario in the picker.
async function loadScenario(id) {
  const meta = app.scenarios.find((s) => s.id === id);
  if (!meta) return;
  app.scenarioId = id;
  els.scenarioSelect.value = id;
  els.tip.textContent = meta.tip ? `Tip: ${meta.tip}` : "";

  // Reset everything tied to the previous scenario.
  app.stack = [];
  app.weights = null;
  app.message = null;
  app.initialRanges = {};
  app.baseForced = [];
  app.descriptions = new Map();
  app.state = null;
  setBusy(true);
  render(); // shows "loading…"

  let fzn, geom;
  try {
    [fzn, geom] = await Promise.all([loadText(meta.fzn), loadJson(meta.geom)]);
  } catch (err) {
    setBusy(false);
    els.panel.textContent = "failed to load scenario assets (serve over http, not file://): " + err;
    return;
  }
  app.geom = geom;
  // The geometry sidecar provides descriptions as a fallback; the engine's own
  // descriptions (merged below, after init) take precedence when non-empty.
  for (const e of [...(geom.facets || []), ...(geom.chains || [])]) {
    if (e.description) app.descriptions.set(e.label, e.description);
  }
  mapHandle = renderMap(els.map, geom);
  renderLegend(geom);

  const initial = await app.client.init(fzn);
  if (initial.error) {
    setBusy(false);
    els.panel.textContent = "engine init failed: " + initial.error;
    return;
  }
  // Engine-supplied names/descriptions are the stable, author-provided strings;
  // prefer them over the sidecar fallback wherever the engine gives a non-empty
  // description. Every candidate appears in `facets`/`forced`/`chains` at init.
  mergeDescriptions(app, initial);
  for (const c of initial.chains) app.initialRanges[c.label] = c.range;
  // The empty-stack forced facets are the model's own consequences; they stay in
  // the Global-forced pane regardless of what the user later assumes.
  app.baseForced = initial.forced || [];
  app.state = initial; // init returns a state object (plus ok:true)
  setBusy(false);
  render();
  await refreshSolution(); // always show a plan, from the start
}

// Fold any non-empty engine-supplied descriptions from a state object into
// `app.descriptions`, overriding the geometry-sidecar fallback. Covers facets,
// forced candidates, and chains, each of which carries `label`/`description`.
function mergeDescriptions(app, state) {
  const entries = [
    ...(state.facets || []),
    ...(state.forced || []),
    ...(state.chains || []),
  ];
  for (const e of entries) {
    if (e && e.label && e.description) app.descriptions.set(e.label, e.description);
  }
}

async function boot() {
  render(); // shows "loading…"
  let manifest;
  try {
    manifest = await loadJson("scenarios.json");
  } catch (err) {
    els.panel.textContent = "failed to load scenarios.json (serve over http, not file://): " + err;
    return;
  }
  app.scenarios = manifest.scenarios || [];
  els.scenarioSelect.replaceChildren(
    ...app.scenarios.map((s) => {
      const opt = document.createElement("option");
      opt.value = s.id;
      opt.textContent = s.name;
      if (s.blurb) opt.title = s.blurb;
      return opt;
    }),
  );
  els.scenarioSelect.addEventListener("change", () => loadScenario(els.scenarioSelect.value));

  if (app.scenarios.length) await loadScenario(app.scenarios[0].id);
  else els.panel.textContent = "no scenarios defined";
}

boot();
