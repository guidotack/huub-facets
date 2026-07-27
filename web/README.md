# Facet exploration — browser demo

A 100% static, browser-only demo of Huub's facet exploration on a small set of
vehicle-routing scenarios. Huub (with its CaDiCaL backend) is compiled to
WebAssembly and runs in a Web Worker; the page is plain ES modules + SVG with
**no build step**, so it can be served by any static host (e.g. GitHub Pages).

The SVG map draws a solution's routes, and the panel is the `huub facet` REPL as
UI — list the characteristics, weigh them on demand, assert one (or its
negation) and see its consequences nest beneath it, bound a quantity chain, and
watch the map re-solve. A **scenario picker** at the top switches between
precompiled instances (each with its own "Tip: try this here" guided sequence).

## Scenarios

The picker is driven by [`scenarios.json`](./scenarios.json) (committed; lists
each scenario's name, asset paths, and the authored tip). The instances are all
the same CVRPTW model with different data + characteristic sets:

| id | name | story |
|---|---|---|
| `capacity` | Capacity packing | a heavy customer makes the packing tight (the original instance) |
| `timewindows` | Tight schedules | generous vans, but tight time windows bind the schedule (adds a `makespan` chain) |
| `sync` | Coupled deliveries | two pickup→delivery parcels too heavy to combine on one van |

Sources live in [`../examples/vrp-facets/scenarios/`](../examples/vrp-facets/scenarios/):
a shared `base.mzn` (the routing model + the `total_distance`/`vehicles_used`/
`makespan` chains), a generalised `geom.mzn` (the geometry sidecar emitter), and
per-scenario `<id>.mzn` (facet candidates), `<id>.dzn` (data), and
`<id>.labels.dzn` (the human facet labels/descriptions). The `capacity` scenario
keeps its own original pipeline (`examples/vrp-facets/{vrp.mzn,vrp_geom.mzn}` →
`vrp.{fzn,geom}.json`).

## Run it

```sh
# 1. Build the wasm engine (see crates/huub-wasm/README.md for the recipe):
RUSTFLAGS="\
  -Clink-arg=-sEXPORTED_FUNCTIONS=_huub_init,_huub_command,_huub_free,_malloc,_free \
  -Clink-arg=-sEXPORTED_RUNTIME_METHODS=ccall,cwrap,UTF8ToString,stringToNewUTF8,lengthBytesUTF8 \
  -Clink-arg=-sALLOW_MEMORY_GROWTH=1 -Clink-arg=-sMODULARIZE=1 -Clink-arg=-sEXPORT_NAME=createHuub" \
  cargo build -p huub-wasm --target wasm32-unknown-emscripten --release

# 2. (Re)generate the scenario assets (needs `minizinc` with Gecode):
examples/vrp-facets/build-assets.sh                      # capacity -> vrp.{fzn,geom}.json
examples/vrp-facets/scenarios/build-scenarios.sh         # timewindows + sync -> web/assets/

# 3. Copy the wasm module + capacity assets into web/{vendor,assets}:
web/sync-assets.sh

# 4. Serve over http (workers + wasm do NOT work from file://):
cd web && python3 -m http.server 8123
# then open http://127.0.0.1:8123/
```

Steps 1–2 only need re-running when the engine or the models change; after that
`web/sync-assets.sh` + a static server is all you need. (`build-scenarios.sh`
writes its outputs straight into `web/assets/`; `sync-assets.sh` handles the wasm
and the `capacity` instance.)

## Single-file build (no server — just open it)

For sharing (e.g. emailing a colleague), `web/build-standalone.sh` bundles the
*entire* demo into one self-contained HTML, `web/huub-facets-standalone.html`,
that opens straight from the filesystem (`file://`) with **no server**:

```sh
examples/vrp-facets/build-assets.sh                 # if the data changed
examples/vrp-facets/scenarios/build-scenarios.sh    # if the data changed
web/build-standalone.sh                             # -> web/huub-facets-standalone.html (~3.4 MB)
# then just double-click the .html
```

It sidesteps every `file://` restriction by inlining everything: the wasm is
embedded as base64 (Emscripten `-sSINGLE_FILE=1`), the CSS / scenario data / app
code are inlined (the ES modules are concatenated as classic scripts, since
modules and `fetch` are blocked from `file://`), and the engine runs on the
**main thread** via `lib/huub-client-inline.js` (no Web Worker — unreliable from
`file://`; fine here since the instances are tiny). The cost is size (~3.4 MB, no
gzip on `file://`) and that weighing briefly blocks the UI instead of running off
-thread. The served version (`index.html` + a worker) is unaffected.

Note: `build-standalone.sh` leaves `target/.../huub_wasm.js` as the SINGLE_FILE
build; re-run the worker recipe + `sync-assets.sh` to refresh the served wasm.

## Layout

```
web/
  index.html        page shell + scenario bar + two-column layout
  style.css         all styling (no framework)
  main.js           orchestration: load the manifest, drive the worker, wire the loop
  lib/huub-client.js        worker-backed client (served version)
  lib/huub-client-inline.js main-thread client (standalone single-file version)
  worker.js         classic Web Worker: importScripts the wasm, marshals the C ABI
  map.js            SVG map: depot/customers + per-vehicle routes from a solution
  panel.js          the facet panel (three panes · inline weights · chains)
  scenarios.json    the scenario manifest (committed)
  sync-assets.sh    copies the wasm + capacity JSON into vendor/ and assets/
  build-standalone.{sh,mjs}  assemble the self-contained single-file HTML
  vendor/           huub_wasm.{js,wasm}                       (gitignored build output)
  assets/           <scenario>.{fzn,geom}.json               (gitignored build output)
  huub-facets-standalone.html  the single-file build           (gitignored output)
```

## How it talks to the engine

The worker is a **classic** worker on purpose: the Emscripten loader
(`vendor/huub_wasm.js`) is a UMD/CommonJS factory, not an ES module, so it is
pulled in with `importScripts` and used through the global `createHuub`. Running
the engine in the worker keeps the UI responsive — weighing is `O(|facets|²)`
solves.

The boundary is the huub-wasm C ABI (`huub_init` / `huub_command` / `huub_free`,
JSON in / JSON out — see [`crates/huub-wasm/README.md`](../crates/huub-wasm/README.md)).
`main.js` calls `HuubClient` methods (`init`, `list`, `weights`, `assert`,
`assertChain`, `withdraw`, `reset`, `solution`); the client posts a message per
call and resolves a Promise with the engine's JSON result.

## The geometry sidecar

`assets/vrp.geom.json` supplies the fixed layout the solver's decision arrays do
not carry: depot/customer coordinates, demands, time windows, capacities, the
pickup→delivery request, drawing bounds, and human labels/descriptions for the
facets and chains. Its node ids are 1-based and align with the
`succ`/`veh`/`arr`/`load` arrays (id `k` ↔ index `k-1`): ids `1..customers` are
customers, the rest are one depot copy per vehicle. The map draws each vehicle's
route by following `succ` from its depot copy until the next depot copy.
