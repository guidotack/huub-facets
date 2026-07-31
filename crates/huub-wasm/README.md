# huub-wasm

WebAssembly bindings for Huub's facet exploration, for the browser-based facet explorer
(`playground/README.md`), the interface shown in Fig. 1 of *Faceted Navigation for Constraint
Programming*. The crate drives the shared `huub::facet::Session` state
machine — the same one the `huub facet` CLI uses — from JavaScript, exposing the full headless
session API (init / list / weights / assert / assertChain / withdraw / reset / solution) as JSON in
and JSON out over a small C ABI.

The boundary is C-ABI rather than `wasm-bindgen` (which the Emscripten target does not support):
**one** global session lives behind a thread-local, and three exported functions move JSON strings
across the boundary.

| function | argument | returns |
|---|---|---|
| `huub_init(fzn_json)` | a FlatZinc-JSON model | the initial classification (`{ ok, feasible, candidates, facets, forced, chains }`) |
| `huub_command(cmd_json)` | a command object (below) | the command's JSON result |
| `huub_free(ptr)` | a string returned above | — (releases it) |

Errors are returned in-band as `{"error": "…"}`, so the JavaScript side never inspects a return
code. Every returned string is owned by the caller and must be released with `huub_free`.

### Commands (`huub_command`)

```jsonc
{ "cmd": "list" }                                              // -> state
{ "cmd": "weights" }                                           // -> { facets: [{index,label,true,false}, …] }
{ "cmd": "weights", "which": [2, 5] }                          // weigh only those facets
{ "cmd": "assert", "index": 2, "value": true }                 // -> { ok, removed, state }
{ "cmd": "assertChain", "label": "total_distance",
  "le": true, "threshold": 46 }                                // -> { ok, removed, state }
{ "cmd": "withdraw" }                                          // -> { ok, state }
{ "cmd": "reset" }                                             // -> { ok, state }
{ "cmd": "solution" }                                          // -> { feasible, outputs: { succ:[…], veh:[…], … } }
```

The `state` object (returned by `list` and embedded in the mutating commands) is
`{ feasible, candidates, facets: [{index,label}], forced: [{index,label,class}], chains:
[{label, feasible, interrupted, range, band, determined}] }`. `removed` partitions the facets an
assertion dropped: `{ cautious, nonBrave, undetermined }`, each a list of `{index,label}`.

## Why a `bin` (not a `cdylib`)

The crate is built as an **executable with an empty `main`** so Emscripten emits its JavaScript
loader (`huub_wasm.js`) next to the module (`huub_wasm.wasm`); the session functions are reached
through the exported C ABI after the runtime initialises, not through `main`. Building as a `cdylib`
fails to link on `wasm32-unknown-emscripten` with `undefined symbol: main` (Emscripten links the C
runtime startup, which expects a `main`), and a bare `.wasm` would not get the JS glue needed to load
it easily.

## Build

Requires the Emscripten SDK (`emcc`; tested with 6.0.1, `brew install emscripten`) and the Rust
target (`rustup target add wasm32-unknown-emscripten`). From the repository root:

```sh
RUSTFLAGS="\
  -Clink-arg=-sEXPORTED_FUNCTIONS=_huub_init,_huub_command,_huub_free,_malloc,_free \
  -Clink-arg=-sEXPORTED_RUNTIME_METHODS=ccall,cwrap,UTF8ToString,stringToNewUTF8,lengthBytesUTF8 \
  -Clink-arg=-sALLOW_MEMORY_GROWTH=1 \
  -Clink-arg=-sMODULARIZE=1 \
  -Clink-arg=-sEXPORT_NAME=createHuub" \
cargo build -p huub-wasm --target wasm32-unknown-emscripten --release
```

Outputs `target/wasm32-unknown-emscripten/release/huub_wasm.{js,wasm}` (~2.85 MB wasm, ~0.9 MB
gzipped). No source changes to `pindakaas-cadical` are needed — the `cc` crate drives `em++` for the
emscripten target, and Emscripten 6.0.1 enables the wasm exception/longjmp support CaDiCaL needs
automatically (no extra flags).

## Testing

The session logic has fast **native** unit tests (`cargo test -p huub-wasm`) that drive `init` and
the command dispatcher against the bundled VRP fixture (`tests/vrp.fzn.json`) and check the cascades
against the native `huub facet` transcript.

After building the wasm module, `tests/smoke.cjs` exercises the **real** C ABI end to end:

```sh
node crates/huub-wasm/tests/smoke.cjs   # -> "huub-wasm smoke test: OK"
```

`createHuub` is a MODULARIZE factory returning a promise for the module; the test copies each JSON
string into the wasm heap with `stringToNewUTF8`, calls the exported function, reads the result with
`UTF8ToString`, and frees both buffers:

```js
const createHuub = require(".../huub_wasm.js");
const M = await createHuub();
const call = (rawFn, input) => {
  const ptrIn = M.stringToNewUTF8(input);
  const ptrOut = rawFn(ptrIn);
  const out = M.UTF8ToString(ptrOut);
  M._free(ptrIn);
  M._huub_free(ptrOut);
  return JSON.parse(out);
};
call(M._huub_init, fznJsonString);                       // -> { ok:true, facets:[…], chains:[…], … }
call(M._huub_command, JSON.stringify({ cmd: "weights" }));
```

The fixture `tests/vrp.fzn.json` is the `examples/vrp-facets` instance flattened to FlatZinc JSON;
it (and the demo's geometry sidecar `vrp.geom.json`) are regenerated by
`examples/vrp-facets/build-assets.sh`, which also refreshes this copy.
