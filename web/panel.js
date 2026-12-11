// The facet panel: the `huub facet` REPL rendered as UI.
//
// Pure-ish rendering — renderPanel(container, app, handlers) rebuilds the panel
// from the app's current engine `state` plus a little client-side bookkeeping
// (the assumption stack with each entry's recorded consequences, the optional
// inline weights). All mutations go back through `handlers`.
//
// The Properties box has three panes:
//   Open             — the current facets, each with true/false buttons and
//                      (when toggled on) its both-polarity weight inline;
//   Track            — every step of the track (activations, interval bounds
//                      and drops), in order, each with what it changed nested
//                      beneath it. Any active step can be dropped, which appends
//                      a drop step. A rollback bar views the state at any
//                      earlier point (later steps greyed out, read-only), and
//                      can drop all later steps. When the engine provides no
//                      track (`state.track`), the pane falls back to the
//                      client-side assumption list (`app.stack`, LIFO);
//   Global forced    — what the model forces on its own (the empty-track
//                      consequences), independent of any user choice.
//
// A property one of the user's steps forced can be redirected: the panel asks
// for the minimal sets of steps to drop so that its other value is possible
// (`app.redirect`, filled by the handlers) and offers each as one action.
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

// A forced property (a consequence). Shown nested under the step that caused
// it, or at the top level of the Global-forced pane. With `handlers` and
// `redirectable`, it offers to find the steps to drop so that its other value
// becomes possible.
function forcedItem(app, e, cls, { nested, handlers, redirectable, global } = {}) {
  const dir = cls === "ForcedTrue" ? "→ true" : cls === "ForcedFalse" ? "→ false" : cls === "Reopened" ? "→ open" : "undetermined";
  const tone = cls === "ForcedTrue" ? "is-true" : cls === "ForcedFalse" ? "is-false" : cls === "Reopened" ? "is-open" : "is-undet";
  const controls = [];
  const wanted = cls === "ForcedTrue" ? false : true;
  if (redirectable) {
    controls.push(
      h(
        "button",
        {
          class: "redirect",
          title: `find which of your steps to drop so that ${e.label} can be ${wanted}`,
          disabled: app.busy,
          onClick: () => handlers.onRedirections(e.index, wanted),
        },
        `make ${wanted}`,
      ),
    );
  }
  controls.push(h("span", { class: `val val-forced ${tone}`, title: global ? "forced by the model itself: no step can change this" : null }, dir));
  const item = h(
    "div",
    { class: `char-item forced ${nested ? "is-nested" : ""}`, "data-index": nested ? null : String(e.index) },
    itemText(app, e.label),
    h("div", { class: "char-controls" }, ...controls),
  );
  const box = redirectable && app.redirect && app.redirect.index === e.index ? redirectBox(app, e, handlers) : null;
  return box ? h("div", { class: "redirect-wrap" }, item, box) : item;
}

// A step as a short text, e.g. "use_v3 = false" or "cost ≤ 26".
function stepText(e) {
  if (e.kind === "bound") return `${e.chain} ${e.le ? "≤" : "≥"} ${e.threshold}`;
  return `${e.label} = ${e.value}`;
}

// The redirection options for one forced property: each is a minimal set of
// steps to drop, offered as one action.
function redirectBox(app, e, handlers) {
  const r = app.redirect;
  const body = [];
  if (r.loading) {
    body.push(h("div", { class: "muted" }, "searching for the steps to drop…"));
  } else if (r.error) {
    body.push(h("div", { class: "muted" }, r.error));
  } else if (r.result && r.result.impossible) {
    body.push(h("div", { class: "muted" }, `No set of your steps can be dropped to make ${e.label} = ${r.value} possible.`));
  } else if (r.result) {
    body.push(h("div", { class: "redirect-head" }, `To make ${e.label} = ${r.value} possible, drop:`));
    for (const option of r.result.options) {
      body.push(
        h(
          "button",
          {
            class: "redirect-option",
            disabled: app.busy,
            title: `drop ${option.steps.map(stepText).join(" and ")}, then activate ${e.label} = ${r.value}`,
            onClick: () => handlers.onRedirect(option.drops, e.index, r.value),
          },
          option.steps.map((st) => `${st.step + 1}. ${stepText(st)}`).join(", "),
        ),
      );
    }
  }
  body.push(h("button", { class: "redirect-cancel", onClick: handlers.onCancelRedirect }, "cancel"));
  return h("div", { class: "redirect-box" }, ...body);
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

function openItem(app, c, handlers, maxTrue, readOnly) {
  const controls = [];
  if (app.weights || app.weighing) controls.push(weightCell(app, c.index, maxTrue));
  const shown = witnessValue(app, c.index);
  const mark = (value) => (shown === value ? " in-witness" : "");
  const tip = (value) => `assume this is ${value}` + (shown === value ? " (the example solution has this value)" : "");
  controls.push(
    h("button", { class: "assert-true" + mark(true), title: tip(true), disabled: app.busy || readOnly, onClick: () => handlers.onAssert(c.index, true) }, "true"),
    h("button", { class: "assert-false" + mark(false), title: tip(false), disabled: app.busy || readOnly, onClick: () => handlers.onAssert(c.index, false) }, "false"),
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

// --- The track ---

// Whether the view is rolled back to an earlier point of the track.
function rolledBack(app) {
  const st = app.state;
  return st.track != null && st.at < st.length;
}

// For every property currently forced by one of the user's steps (not by the
// model alone), the most recent step whose changes record it: the place to
// offer a redirection.
function redirectionSites(app) {
  const sites = new Map();
  if (rolledBack(app)) return sites;
  const global = new Set((app.baseForced || []).map((e) => e.index));
  const forced = new Map(app.state.forced.filter((e) => e.class === "ForcedTrue" || e.class === "ForcedFalse").map((e) => [e.index, e.class]));
  app.state.track.forEach((step) => {
    for (const [cls, group] of [
      ["ForcedTrue", step.changes.cautious],
      ["ForcedFalse", step.changes.nonBrave],
    ]) {
      for (const e of group) {
        if (!global.has(e.index) && forced.get(e.index) === cls) sites.set(e.index, step.step);
      }
    }
  });
  return sites;
}

// The properties a step changed, nested beneath it.
function stepConsequences(app, step, handlers, sites) {
  const own = step.kind === "activate" ? step.index : null;
  const items = [];
  const c = step.changes;
  for (const [cls, group] of [
    ["ForcedTrue", c.cautious],
    ["ForcedFalse", c.nonBrave],
    ["Undetermined", c.undetermined],
    ["Reopened", c.reopened],
  ]) {
    for (const e of group || []) {
      if (e.index === own && cls !== "Reopened") continue;
      items.push(forcedItem(app, e, cls, { nested: true, handlers, redirectable: sites.get(e.index) === step.step }));
    }
  }
  return items;
}

// One step of the track: its number (click to roll back to just after it), its
// description, a drop button while it is active, and what it changed.
function trackStep(app, step, handlers, sites) {
  const view = app.state.at;
  const later = step.step >= view;
  const droppedInView = step.droppedBy != null && step.droppedBy < view;
  let main;
  if (step.kind === "drop") {
    main = h(
      "div",
      { class: "char-item assumed is-drop" },
      h("div", { class: "char-text" }, h("span", { class: "drop-tag" }, "drop"), h("code", null, stepText(step.of))),
      h("div", { class: "char-controls" }),
    );
  } else {
    const isFacet = step.kind === "activate";
    const valText = isFacet ? `= ${step.value}` : `${step.le ? "≤" : "≥"} ${step.threshold}`;
    const valCls = isFacet ? (step.value ? "is-true" : "is-false") : "is-bound";
    const canDrop = !rolledBack(app) && step.active;
    main = h(
      "div",
      { class: "char-item assumed", "data-index": isFacet && !later && !droppedInView ? String(step.index) : null },
      itemText(app, isFacet ? step.label : step.chain),
      h(
        "div",
        { class: "char-controls" },
        droppedInView ? h("span", { class: "dropped-note muted" }, `dropped in step ${step.droppedBy + 1}`) : null,
        h("span", { class: `val val-set ${valCls}` }, valText),
        canDrop ? h("button", { class: "undo", title: `drop this step (adds “drop ${stepText(step)}” to the track)`, disabled: app.busy, onClick: () => handlers.onDrop(step.step) }, "×") : null,
      ),
    );
  }
  const cons = stepConsequences(app, step, handlers, sites);
  return h(
    "div",
    { class: `track-step${later ? " is-later" : ""}${droppedInView ? " is-dropped" : ""}`, "data-step": String(step.step) },
    h("button", { class: "step-no", title: later ? "roll forward to just after this step" : "roll back to just after this step", disabled: app.busy, onClick: () => handlers.onRollback(step.step + 1) }, String(step.step + 1)),
    h("div", { class: "track-main" }, main, cons.length ? h("div", { class: "consequences" }, ...cons) : null),
  );
}

// The rollback bar: it sits after the last step in view and can be dragged
// along the track. While rolled back it offers to drop all later steps.
function rollbackBar(app, handlers) {
  const { at, length } = app.state;
  const back = at < length;
  const bar = h(
    "div",
    { class: `rollback-bar${back ? " is-back" : ""}`, title: "drag along the track to view an earlier point" },
    h("span", { class: "rollback-grip" }),
    h("span", { class: "rollback-label" }, back ? `viewing step ${at} of ${length} — read-only` : "end of track"),
    back ? h("button", { class: "pane-action", disabled: app.busy, onClick: () => handlers.onTruncate(at), title: "remove every step after this point from the track" }, "Drop all later steps") : null,
    back ? h("button", { class: "pane-action", disabled: app.busy, onClick: () => handlers.onRollback(length) }, "Back to end") : null,
  );
  bar.addEventListener("pointerdown", (ev) => {
    if (ev.target.closest("button") || app.busy) return;
    ev.preventDefault();
    const pane = bar.closest(".track-body");
    const rows = [...pane.querySelectorAll(".track-step")];
    let position = at;
    const preview = (clientY) => {
      position = rows.filter((r) => {
        const b = r.getBoundingClientRect();
        return clientY > b.top + b.height / 2;
      }).length;
      rows.forEach((r, i) => r.classList.toggle("is-later", i >= position));
      const anchor = rows[position - 1];
      if (anchor) anchor.after(bar);
      else pane.prepend(bar);
    };
    // Listen on the document rather than capturing the pointer on the bar:
    // the preview moves the bar within the track, which would release a
    // capture.
    bar.classList.add("is-dragging");
    const move = (e) => preview(e.clientY);
    const up = () => {
      document.removeEventListener("pointermove", move);
      document.removeEventListener("pointerup", up);
      bar.classList.remove("is-dragging");
      if (position !== at) handlers.onRollback(position);
    };
    document.addEventListener("pointermove", move);
    document.addEventListener("pointerup", up);
  });
  return bar;
}

function trackPane(app, handlers) {
  const st = app.state;
  const back = rolledBack(app);
  const resetBtn = h("button", { class: "pane-action", title: "remove every step from the track", disabled: app.busy || back || st.length === 0, onClick: handlers.onReset }, "Reset");
  const sites = redirectionSites(app);
  const rows = st.track.map((step) => trackStep(app, step, handlers, sites));
  const body = [];
  if (rows.length === 0) {
    body.push(h("div", { class: "pane-empty muted" }, "activate an open property with true / false; your steps appear here"));
  } else {
    rows.forEach((row, i) => {
      if (i === st.at) body.push(rollbackBar(app, handlers));
      body.push(row);
    });
    if (st.at === rows.length) body.push(rollbackBar(app, handlers));
  }
  return h(
    "div",
    { class: "pane" },
    paneHead("Track", st.length ? `${st.length} step${st.length === 1 ? "" : "s"}` : null, resetBtn),
    h("div", { class: "pane-body track-body" }, ...body),
  );
}

// The client-side assumption list, for front-ends whose engine reports no track.
function assumptionPane(app, handlers) {
  const resetBtn = h("button", { class: "pane-action", title: "clear all assumptions", disabled: app.busy || app.stack.length === 0, onClick: handlers.onReset }, "Reset");
  const topIndex = app.stack.length - 1;
  return pane(
    paneHead("Your assumptions", app.stack.length ? `${app.stack.length} set` : null, resetBtn),
    app.stack.map((entry, i) => assumptionBlock(app, entry, i === topIndex, handlers)),
    "press true / false on an open property to assume it",
  );
}

function renderCharacteristics(app, handlers) {
  const maxTrue = app.weights ? Math.max(0, ...[...app.weights.values()].map((w) => (typeof w.true === "number" ? w.true : 0))) : 0;
  const hasTrack = app.state.track != null;
  const back = hasTrack && rolledBack(app);

  // Weights are costly (O(|facets|^2) solves), so they are computed on demand and
  // cleared on any change — never recomputed automatically.
  const weightsBtn = h(
    "button",
    { class: "pane-action", disabled: app.busy || back, onClick: handlers.onComputeWeights, title: "compute how many other facets asserting each would remove (true / false)" },
    app.weighing ? "Computing…" : "Compute weights",
  );
  const openItems = app.state.facets.map((f) => openItem(app, f, handlers, maxTrue, back));
  if (openItems.length && app.witness && app.witness.facetValues) {
    openItems.push(
      h("div", { class: "witness-legend muted" }, h("span", { class: "witness-dot" }), "the value in the example solution shown — either choice is still possible"),
    );
  }
  const openPane = pane(
    paneHead("Open", back ? "read-only while rolled back" : "you can still decide these", weightsBtn),
    openItems,
    "no open properties — everything is decided or forced",
  );

  const middle = hasTrack ? trackPane(app, handlers) : assumptionPane(app, handlers);

  const globalPane = pane(
    paneHead("Global forced", "forced by the model itself"),
    (app.baseForced || []).map((e) => forcedItem(app, e, e.class, { global: true })),
    "nothing forced by the model",
  );

  return section("Properties", h("div", { class: "panes" }, openPane, middle, globalPane));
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
      const back = app.state.track != null && rolledBack(app);
      const dir = h("select", { class: "chain-dir", disabled: app.busy || back }, h("option", { value: "le" }, "≤"), h("option", { value: "ge" }, "≥"));
      const mid = Math.round((lo0 + hi0) / 2);
      const slider = h("input", { type: "range", min: String(lo0), max: String(hi0), value: String(mid), class: "chain-slider", disabled: app.busy || back });
      const valOut = h("output", { class: "chain-value" }, String(mid));
      slider.addEventListener("input", () => (valOut.textContent = slider.value));
      const apply = h("button", { class: "chain-apply", disabled: app.busy || back, onClick: () => handlers.onAssertChain(chain.label, dir.value === "le", Number(slider.value)) }, "Apply");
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
