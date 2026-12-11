# Huub Facet Playground

A browser IDE for **facet exploration**: write an arbitrary MiniZinc model with
`::facet` / `huub_facet` annotations, press **Run**, and explore its facets
interactively — assert a property or its negation, see which others become
forced, weigh how restrictive each is, and tighten soft-constraint chains. The
witness for the current assumptions is rendered through MiniZinc's normal output
stage, so ordinary `output` items and `ide/vis.mzn` visualisations work too.

It is a fork of the [MiniZinc Playground](https://github.com/MiniZinc/minizinc-playground)
(Svelte 5 + Vite). The difference: **Run flattens with MiniZinc, then solves with
the separate Huub facet engine** — the two run as independent WebAssembly modules
in the browser.

## How it works

```
editor model ──(flatten, minizinc-js)──► { FlatZinc JSON, .ozn }
                                            │
   huub_init(fzn) ─► facet classification ─► Facet pane (assert / withdraw / weigh)
                                            │
   each assumption ─► huub solution stream ─► MiniZinc solns2out (--ozn-file)
                                            └─► Output pane + ide/vis.mzn Visualisation
```

- **minizinc-js** is patched (`flatten()` → JSON FlatZinc + `.ozn`; `render()` →
  pipe a solution stream through `--ozn-file`). See `../../minizinc-js`.
- **Huub** is compiled to WebAssembly (`crates/huub-wasm`) and exposes a small
  facet-session C ABI. See `../crates/huub-wasm/README.md`.
- The Huub MiniZinc library (`share/minizinc/huub`) is injected into minizinc-js's
  virtual filesystem so the facet predicates/annotations flatten.

## Building

Prerequisites: a Huub WASM build, a patched minizinc-js build, and Node.

```sh
# 1. Build the Huub facet WASM engine (emscripten). From the huub repo root;
#    recipe in crates/huub-wasm/README.md:
RUSTFLAGS="-Clink-arg=-sEXPORTED_FUNCTIONS=_huub_init,_huub_command,_huub_free,_malloc,_free \
  -Clink-arg=-sEXPORTED_RUNTIME_METHODS=ccall,cwrap,UTF8ToString,stringToNewUTF8,lengthBytesUTF8 \
  -Clink-arg=-sALLOW_MEMORY_GROWTH=1 -Clink-arg=-sMODULARIZE=1 -Clink-arg=-sEXPORT_NAME=createHuub" \
  cargo build -p huub-wasm --target wasm32-unknown-emscripten --release

# 2. Build the minizinc-js fork (https://github.com/guidotack/minizinc-js-facets,
#    branch `facets`) against MiniZinc compiled to WebAssembly; the demo uses
#    libminizinc a15305f4a and emscripten 6.0.1:
git clone -b facets https://github.com/guidotack/minizinc-js-facets ../minizinc-js-facets
(cd ../minizinc-js-facets && npm ci && MZN_WASM_DIR=/path/to/minizinc-install npm run build)

# 3. Vendor the artifacts and run the playground:
cd playground
npm ci
npm run sync-assets   # gathers minizinc-js + huub-wasm + the huub mznlib + panel.js
npm run dev           # or: npm run build && npm run preview
```

`npm run sync-assets` (re-run whenever the Huub or minizinc-js builds change)
copies the vendored artifacts into `public/` and `src/huub/`; those paths are
git-ignored — regenerate them rather than committing the WASM binaries. It
expects the minizinc-js checkout at `../minizinc-js-facets` relative to the huub
repo; set `MINIZINC_JS_DIR` to use another location.

To deploy under a subpath (e.g. GitHub Pages at `/<repo>/`), build with a
relative base so every asset and worker URL resolves next to `index.html`:

```sh
BASE_PATH=./ npm run build   # the static site is in dist/
```

## Layout

- `src/main.js`, `src/examples.js` — entry point + starter models.
- `src/FacetApp.svelte` — orchestrator (Run = flatten → huub → render).
- `src/lib/FacetPanel.svelte` — wraps the framework-agnostic facet panel.
- `src/huub/` — the facet client (`huub-client.js`), the panel UI (`panel.js`,
  `panel.css`), and the vendored minizinc-js (`minizinc.mjs`) + huub mznlib.
- `src/lib/`, `src/lang/`, `src/vis/` — reused playground components (editor,
  tabs, split panel, output, visualisation iframe protocol).
