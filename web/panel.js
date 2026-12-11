// The facet panel: the `huub facet` REPL rendered as UI.
//
// Pure-ish rendering — renderPanel(container, app, handlers) rebuilds the panel
// from the app's current engine `state` plus a little client-side bookkeeping
// (the assumption stack with each entry's recorded consequences, the optional
// inline weights). All mutations go back through `handlers`.
//
// The Characteristics box has three panes:
//   Open             — the current facets, each with true/false buttons and
//                      (when toggled on) its both-polarity weight inline;
//   Your assumptions — every decision the user made (facet asserts AND chain
//                      bounds), in stack order, each with the facets it forced
//                      nested directly beneath it; only the most-recent is
//                      retractable (LIFO);
//   Global forced    — what the model forces on its own (the empty-stack
//                      consequences), independent of any user choice.
// Moves between panes animate with a FLIP transition keyed by candidate index.
//
// When the app supplies `app.witness` (the example solution currently shown,
// with `facetValues` per candidate and `chainValues` per chain), the panel marks
// which way that solution resolves each open facet and where each chain's
// quantity lies, so the example can be read against the open choices.

// Tiny hyperscript helper for HTML elements.
function h(tag, props, ...children) {
  const node = document.createElement(tag);
  if (props) {
    for (const [k, v] of Object.entries(props)) {
      if (v == null || v === false) continue;
      if (k === "class") node.className = v;
      else if (k === "html") node.innerHTML = v;
      else if (k === "style") node.style.cssText = v;
      else if (k.startsWith("on") && typeof v === "function") node.addEventListener(k.slice(2).toLowerCase(), v);
      else if (k === "disabled") node.disabled = !!v;
      else if (k === "value") node.value = v;
      else node.setAttribute(k, v);
    }
  }
  for (const c of children.flat()) {
    if (c == null || c === false) continue;
    node.appendChild(typeof c === "object" ? c : document.createTextNode(String(c)));
  }
  return node;
}

function section(title, ...body) {
  return h("section", { class: "panel-section" }, h("h2", null, title), ...body);
}

function describe(app, label) {
  return app.descriptions.get(label) || "";
}

function itemText(app, label) {
  const desc = describe(app, label);
  return h("div", { class: "char-text" }, h("code", { title: desc }, label), h("span", { class: "char-desc" }, desc));
}

function renderMessage(app) {
  if (!app.message) return null;
  return h("div", { class: `panel-message ${app.message.kind || ""}` }, app.message.text);
}

function pane(head, items, emptyText) {
  const body = items.length ? items : [h("div", { class: "pane-empty muted" }, emptyText)];
  return h("div", { class: "pane" }, head, h("div", { class: "pane-body" }, ...body));
}

function paneHead(title, sub, action) {
  return h(
    "div",
    { class: "pane-head" },
    h("span", { class: "pane-title" }, title),
    sub ? h("span", { class: "pane-sub" }, sub) : null,
    action || null,
  );
}

// A forced characteristic (a consequence). Shown nested under the assumption that
// caused it, or at the top level of the Global-forced pane.
function forcedItem(app, e, cls, { nested } = {}) {
  const dir = cls === "ForcedTrue" ? "→ true" : cls === "ForcedFalse" ? "→ false" : "undetermined";
  const tone = cls === "ForcedTrue" ? "is-true" : cls === "ForcedFalse" ? "is-false" : "is-undet";
  return h(
    "div",
    { class: `char-item forced ${nested ? "is-nested" : ""}`, "data-index": String(e.index) },
    itemText(app, e.label),
    h("div", { class: "char-controls" }, h("span", { class: `val val-forced ${tone}` }, dir)),
  );
}

// The both-polarity weight of one open facet, shown inline when weights are on.
function weightCell(app, index, maxTrue) {
  if (!app.weights) return h("span", { class: "wt muted" }, app.weighing ? "…" : "");
  const w = app.weights.get(index);
  if (!w) return h("span", { class: "wt muted" }, "");
  const t = w.true == null ? "—" : String(w.true);
  const f = w.false == null ? "—" : String(w.false);
  const dominant = typeof w.true === "number" && w.true === maxTrue && maxTrue > 1;
  return h(
    "span",
    { class: `wt ${dominant ? "dominant" : ""}`, title: `asserting true removes ${t} facet(s), false removes ${f}` },
    h("span", { class: "wt-n" }, t),
    h("span", { class: "wt-slash" }, "/"),
    h("span", { class: "wt-n" }, f),
  );
}

// The value candidate `index` takes in the example solution, if one is shown.
function witnessValue(app, index) {
  const values = app.witness && app.witness.facetValues;
  return values ? values[index] : undefined;
}

function openItem(app, c, handlers, maxTrue) {
  const controls = [];
  if (app.weights || app.weighing) controls.push(weightCell(app, c.index, maxTrue));
  const shown = witnessValue(app, c.index);
  const mark = (value) => (shown === value ? " in-witness" : "");
  const tip = (value) => `assume this is ${value}` + (shown === value ? " (the example solution has this value)" : "");
  controls.push(
    h("button", { class: "assert-true" + mark(true), title: tip(true), disabled: app.busy, onClick: () => handlers.onAssert(c.index, true) }, "true"),
    h("button", { class: "assert-false" + mark(false), title: tip(false), disabled: app.busy, onClick: () => handlers.onAssert(c.index, false) }, "false"),
  );
  return h("div", { class: "char-item open", "data-index": String(c.index) }, itemText(app, c.label), h("div", { class: "char-controls" }, ...controls));
}

// The facets a single assumption forced, taken from the removal breakdown
// recorded when it was asserted (excluding the asserted facet itself).
function consequenceItems(app, entry) {
  const own = entry.kind === "facet" ? entry.index : null;
  const r = entry.removed || {};
  const groups = [
    ["ForcedTrue", r.cautious],
    ["ForcedFalse", r.nonBrave],
    ["Undetermined", r.undetermined],
  ];
  const items = [];
  for (const [cls, arr] of groups) {
    for (const e of arr || []) {
      if (e.index === own) continue;
      items.push(forcedItem(app, e, cls, { nested: true }));
    }
  }
  return items;
}

// One assumption: its own row, with the facets it forced nested beneath.
function assumptionBlock(app, entry, removable, handlers) {
  const isFacet = entry.kind === "facet";
  const valText = isFacet ? `= ${entry.value}` : `${entry.le ? "≤" : "≥"} ${entry.threshold}`;
  const valCls = isFacet ? (entry.value ? "is-true" : "is-false") : "is-bound";
  const headProps = { class: "char-item assumed" };
  if (isFacet) headProps["data-index"] = String(entry.index); // FLIP key (chain rows have none)
  const head = h(
    "div",
    headProps,
    itemText(app, entry.label),
    h(
      "div",
      { class: "char-controls" },
      h("span", { class: `val val-set ${valCls}` }, valText),
      removable ? h("button", { class: "undo", title: "withdraw this assumption", disabled: app.busy, onClick: handlers.onWithdraw }, "×") : null,
    ),
  );
  const cons = consequenceItems(app, entry);
  return h("div", { class: "assume-block" }, head, cons.length ? h("div", { class: "consequences" }, ...cons) : null);
}

function renderCharacteristics(app, handlers) {
  const maxTrue = app.weights ? Math.max(0, ...[...app.weights.values()].map((w) => (typeof w.true === "number" ? w.true : 0))) : 0;

  // Weights are costly (O(|facets|^2) solves), so they are computed on demand and
  // cleared on any change — never recomputed automatically.
  const weightsBtn = h(
    "button",
    { class: "pane-action", disabled: app.busy, onClick: handlers.onComputeWeights, title: "compute how many other facets asserting each would remove (true / false)" },
    app.weighing ? "Computing…" : "Compute weights",
  );
  const openItems = app.state.facets.map((f) => openItem(app, f, handlers, maxTrue));
  if (openItems.length && app.witness && app.witness.facetValues) {
    openItems.push(
      h("div", { class: "witness-legend muted" }, h("span", { class: "witness-dot" }), "the value in the example solution shown — either choice is still possible"),
    );
  }
  const openPane = pane(paneHead("Open", "you can still decide these", weightsBtn), openItems, "no open characteristics — everything is decided or forced");

  const resetBtn = h("button", { class: "pane-action", title: "clear all assumptions", disabled: app.busy || app.stack.length === 0, onClick: handlers.onReset }, "Reset");
  const topIndex = app.stack.length - 1;
  const assumePane = pane(
    paneHead("Your assumptions", app.stack.length ? `${app.stack.length} set` : null, resetBtn),
    app.stack.map((entry, i) => assumptionBlock(app, entry, i === topIndex, handlers)),
    "press true / false on an open characteristic to assume it",
  );

  const globalPane = pane(
    paneHead("Global forced", "forced by the model itself"),
    (app.baseForced || []).map((e) => forcedItem(app, e, e.class)),
    "nothing forced by the model",
  );

  return section("Characteristics", h("div", { class: "panes" }, openPane, assumePane, globalPane));
}

// --- Chains (quantity number lines + bound controls) ---

function chainNumberLine(app, chain, shown) {
  const initial = app.initialRanges[chain.label];
  if (!initial) return h("div", { class: "muted" }, "no range");
  const [lo0, hi0] = initial;
  const spanv = hi0 - lo0 || 1;
  const pct = (v) => (((v - lo0) / spanv) * 100).toFixed(2);

  const wrap = h("div", { class: "numline" });
  wrap.appendChild(h("div", { class: "numline-track" }));
  if (chain.determined && chain.range) {
    wrap.appendChild(h("div", { class: "numline-dot", style: `left:${pct(chain.range[0])}%` }));
  } else if (chain.range) {
    const [lo, hi] = chain.range;
    const width = (((hi - lo) / spanv) * 100).toFixed(2);
    wrap.appendChild(h("div", { class: "numline-fill", style: `left:${pct(lo)}%;width:${width}%` }));
  }
  if (shown != null) {
    wrap.appendChild(h("div", { class: "numline-witness", style: `left:${pct(shown)}%`, title: `the example solution has ${chain.label} = ${shown}` }));
  }
  wrap.appendChild(h("span", { class: "numline-end left" }, String(lo0)));
  wrap.appendChild(h("span", { class: "numline-end right" }, String(hi0)));
  return wrap;
}

function renderChains(app, handlers) {
  const body = [];
  const chainValues = (app.witness && app.witness.chainValues) || [];
  app.state.chains.forEach((chain, ci) => {
    const shown = chainValues[ci];
    const card = h("div", { class: "chain-card" });
    let reading;
    if (!chain.feasible) reading = "infeasible";
    else if (chain.determined && chain.range) reading = `= ${chain.range[0]}`;
    else if (chain.range) reading = `${chain.range[0]} … ${chain.range[1]} (freedom ${chain.range[1] - chain.range[0]})`;
    else reading = "—";
    card.appendChild(
      h(
        "div",
        { class: "chain-head" },
        h("code", { title: describe(app, chain.label) }, chain.label),
        h("span", { class: "chain-reading" }, reading, shown != null ? h("span", { class: "chain-witness muted" }, ` · example: ${shown}`) : null),
      ),
    );
    card.appendChild(h("div", { class: "chain-desc muted" }, describe(app, chain.label)));
    card.appendChild(chainNumberLine(app, chain, shown));

    const [lo0, hi0] = app.initialRanges[chain.label] || [0, 0];
    if (hi0 > lo0) {
      const dir = h("select", { class: "chain-dir", disabled: app.busy }, h("option", { value: "le" }, "≤"), h("option", { value: "ge" }, "≥"));
      const mid = Math.round((lo0 + hi0) / 2);
      const slider = h("input", { type: "range", min: String(lo0), max: String(hi0), value: String(mid), class: "chain-slider", disabled: app.busy });
      const valOut = h("output", { class: "chain-value" }, String(mid));
      slider.addEventListener("input", () => (valOut.textContent = slider.value));
      const apply = h("button", { class: "chain-apply", disabled: app.busy, onClick: () => handlers.onAssertChain(chain.label, dir.value === "le", Number(slider.value)) }, "Apply");
      card.appendChild(h("div", { class: "row gap chain-controls" }, dir, slider, valOut, apply));
    }
    body.push(card);
  });
  return section("What it costs", ...body);
}

// --- FLIP animation: animate characteristics moving between panes ---

const REDUCED_MOTION = typeof window !== "undefined" && window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

function recordPositions(container) {
  const map = new Map();
  for (const el of container.querySelectorAll(".char-item[data-index]")) map.set(el.dataset.index, el.getBoundingClientRect());
  return map;
}

function animateFrom(container, previous) {
  if (REDUCED_MOTION || previous.size === 0) return;
  for (const el of container.querySelectorAll(".char-item[data-index]")) {
    const prev = previous.get(el.dataset.index);
    if (!prev) continue;
    const now = el.getBoundingClientRect();
    const dx = prev.left - now.left;
    const dy = prev.top - now.top;
    if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5) continue;
    el.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "translate(0, 0)" }], { duration: 300, easing: "cubic-bezier(.2,.7,.2,1)" });
  }
}

export function renderPanel(container, app, handlers) {
  const previous = recordPositions(container);
  container.replaceChildren();
  if (!app.state) {
    container.appendChild(h("div", { class: "muted" }, "loading…"));
    return;
  }
  const msg = renderMessage(app);
  if (msg) container.appendChild(msg);
  container.appendChild(renderCharacteristics(app, handlers));
  container.appendChild(renderChains(app, handlers));
  animateFrom(container, previous);
}
