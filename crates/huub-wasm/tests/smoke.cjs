// Node smoke test for the huub-wasm headless facet-session API.
//
// Loads the Emscripten module, drives the full session workflow (init, list,
// weights, assert, assertChain, withdraw, reset, solution) over the C ABI, and
// checks the results against the native `huub facet` transcript on the VRP
// instance (see examples/vrp-facets/README.md). Build the module first:
//
//   RUSTFLAGS="-Clink-arg=-sEXPORTED_FUNCTIONS=_huub_init,_huub_command,_huub_free,_malloc,_free \
//     -Clink-arg=-sEXPORTED_RUNTIME_METHODS=ccall,cwrap,UTF8ToString,stringToNewUTF8,lengthBytesUTF8 \
//     -Clink-arg=-sALLOW_MEMORY_GROWTH=1 -Clink-arg=-sMODULARIZE=1 -Clink-arg=-sEXPORT_NAME=createHuub" \
//   cargo build -p huub-wasm --target wasm32-unknown-emscripten --release
//
// then run:  node crates/huub-wasm/tests/smoke.cjs

const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");

const RELEASE = path.join(
  __dirname,
  "../../../target/wasm32-unknown-emscripten/release",
);
const createHuub = require(path.join(RELEASE, "huub_wasm.js"));
const FZN = fs.readFileSync(path.join(__dirname, "vrp.fzn.json"), "utf8");
// The geometry sidecar lives with the example; load it to check it lines up
// with the engine's decision arrays (the Phase 2 asset pair).
const GEOM = JSON.parse(
  fs.readFileSync(
    path.join(__dirname, "../../../examples/vrp-facets/vrp.geom.json"),
    "utf8",
  ),
);

/// A thin JS wrapper over the C ABI: copy a JSON string into the wasm heap, call
/// the exported function, read the JSON result back, and free both buffers.
function makeSession(M) {
  const call = (rawFn, input) => {
    const ptrIn = M.stringToNewUTF8(input);
    const ptrOut = rawFn(ptrIn);
    const out = M.UTF8ToString(ptrOut);
    M._free(ptrIn);
    M._huub_free(ptrOut);
    return JSON.parse(out);
  };
  return {
    init: (fzn) => call(M._huub_init, fzn),
    command: (obj) => call(M._huub_command, JSON.stringify(obj)),
  };
}

const labels = (array) => array.map((e) => e.label);
const chain = (state, label) => state.chains.find((c) => c.label === label);

async function main() {
  const M = await createHuub();
  const s = makeSession(M);

  // init --------------------------------------------------------------------
  const initial = s.init(FZN);
  assert.strictEqual(initial.ok, true);
  assert.strictEqual(initial.feasible, true);
  assert.strictEqual(initial.candidates, 8);
  assert.deepStrictEqual(labels(initial.facets), [
    "use_v3",
    "same_14",
    "same_36",
    "heavy_by_v1",
    "cross_16",
    "early_5",
    "first_2",
  ]);
  // same_25 is forced true (the synchronisation makes it cautious).
  assert.ok(
    initial.forced.some(
      (e) => e.label === "same_25" && e.class === "ForcedTrue",
    ),
  );
  assert.deepStrictEqual(chain(initial, "total_distance").range, [42, 84]);
  assert.deepStrictEqual(chain(initial, "total_distance").band, [42, 83]);

  // weights -----------------------------------------------------------------
  const weights = s.command({ cmd: "weights" });
  assert.strictEqual(weights.facets[0].label, "same_36");
  assert.strictEqual(weights.facets[0].true, 3);
  assert.strictEqual(weights.facets[0].false, 1);
  const cross = weights.facets.find((f) => f.label === "cross_16");
  assert.strictEqual(cross.true, 1);
  assert.strictEqual(cross.false, 3);

  // assert same_36 (index 2) ------------------------------------------------
  const asserted = s.command({ cmd: "assert", index: 2, value: true });
  assert.strictEqual(asserted.ok, true);
  assert.deepStrictEqual(labels(asserted.removed.cautious), [
    "same_36",
    "heavy_by_v1",
    "cross_16",
  ]);
  assert.strictEqual(asserted.state.facets.length, 4);
  assert.deepStrictEqual(chain(asserted.state, "total_distance").band, [42, 61]);

  // a non-facet is rejected -------------------------------------------------
  const rejected = s.command({ cmd: "assert", index: 4, value: true });
  assert.ok(/is not a current facet/.test(rejected.error), rejected.error);

  // reset, then a chain bound + solution ------------------------------------
  const reset = s.command({ cmd: "reset" });
  assert.strictEqual(reset.state.facets.length, 7);

  const bounded = s.command({
    cmd: "assertChain",
    label: "total_distance",
    le: true,
    threshold: 46,
  });
  assert.strictEqual(bounded.ok, true);
  assert.deepStrictEqual(chain(bounded.state, "total_distance").band, [42, 45]);
  assert.strictEqual(chain(bounded.state, "vehicles_used").determined, true);

  const solution = s.command({ cmd: "solution" });
  assert.strictEqual(solution.feasible, true);
  for (const key of ["succ", "veh", "arr", "load"]) {
    assert.ok(Array.isArray(solution.outputs[key]), `missing ${key}`);
  }
  // Nine tour nodes (six customers + three depot copies).
  assert.strictEqual(solution.outputs.succ.length, 9);
  assert.strictEqual(solution.outputs.veh.length, 9);

  // geometry sidecar lines up with the solution -----------------------------
  // The geometry's node ids are 1-based and match the succ/veh array indices,
  // so the frontend can draw the solver's arrays straight onto the layout.
  assert.strictEqual(GEOM.customers + GEOM.vehicles, GEOM.nodes.length);
  assert.strictEqual(GEOM.nodes.length, solution.outputs.succ.length);
  for (const node of GEOM.nodes) {
    if (node.type === "depot") {
      // A depot copy anchors its vehicle, so the veh array agrees at that node.
      assert.strictEqual(
        solution.outputs.veh[node.id - 1],
        node.vehicle,
        `depot node ${node.id} should belong to vehicle ${node.vehicle}`,
      );
    }
  }
  // Every facet/chain the engine reports has a human label in the sidecar.
  const described = new Set(
    [...GEOM.facets, ...GEOM.chains].map((e) => e.label),
  );
  for (const f of initial.facets) {
    assert.ok(described.has(f.label), `no geometry label for facet ${f.label}`);
  }
  for (const c of initial.chains) {
    assert.ok(described.has(c.label), `no geometry label for chain ${c.label}`);
  }

  // withdraw ----------------------------------------------------------------
  const withdrawn = s.command({ cmd: "withdraw" });
  assert.strictEqual(withdrawn.state.facets.length, 7);

  console.log("huub-wasm smoke test: OK");
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
