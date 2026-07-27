// Assemble the demo into a single self-contained HTML file that opens straight
// from the filesystem (file://) — no server, no separate assets. Everything is
// inlined: the CSS, the scenario data (as globalThis.__ASSETS), the Emscripten
// engine (built with -sSINGLE_FILE=1 so the .wasm is embedded as base64), and the
// app code (the ES modules concatenated as classic scripts, since modules and
// fetch are blocked from file://). The engine runs on the main thread via the
// inline HuubClient (no Web Worker — unreliable from file://).
//
// Usage:  node web/build-standalone.mjs [enginePath] [outPath]
//   enginePath defaults to the SINGLE_FILE build at
//   target/wasm32-unknown-emscripten/release/huub_wasm.js (see build-standalone.sh).
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const web = path.dirname(fileURLToPath(import.meta.url));
const repo = path.dirname(web);
const enginePath = process.argv[2] || path.join(repo, "target/wasm32-unknown-emscripten/release/huub_wasm.js");
const outPath = process.argv[3] || path.join(web, "huub-facets-standalone.html");
const read = (p) => fs.readFileSync(p, "utf8");

// Strip ESM module syntax so the sources run as classic concatenated scripts
// sharing one global scope.
const declassify = (src) =>
  src.replace(/^\s*import\b[^\n]*\n/gm, "").replace(/^(\s*)export\s+/gm, "$1");

// Guard inline <script> bodies against an accidental "</script>" terminating them.
const safe = (s) => s.replace(/<\/script>/gi, "<\\/script>");

// 1) Inline scenario assets as a path -> text map (mirrors the http layout).
const manifest = JSON.parse(read(path.join(web, "scenarios.json")));
const assets = { "scenarios.json": read(path.join(web, "scenarios.json")) };
for (const s of manifest.scenarios) {
  assets[s.fzn] = read(path.join(web, s.fzn));
  assets[s.geom] = read(path.join(web, s.geom));
}

// 2) The single-file engine (a createHuub factory with the wasm embedded).
const engine = read(enginePath);
if (!engine.includes("createHuub")) throw new Error("engine js missing createHuub: " + enginePath);

// 3) The app bundle: client + map + panel + main, declassified. Order matters:
//    main.js constructs `new HuubClient()` and uses renderMap/renderPanel at top
//    level, so their definitions must come first.
const bundle = ["lib/huub-client-inline.js", "map.js", "panel.js", "main.js"]
  .map((f) => `// ===== ${f} =====\n` + declassify(read(path.join(web, f))))
  .join("\n");

// 4) Assemble from index.html, swapping the stylesheet link + module script for
//    the inlined CSS + scripts.
const css = read(path.join(web, "style.css"));
let html = read(path.join(web, "index.html"));
const scripts =
  `<script>globalThis.__ASSETS = ${safe(JSON.stringify(assets))};</script>\n` +
  `<script>${safe(engine)}</script>\n` +
  `<script>${safe(bundle)}</script>`;
// Use FUNCTION replacements: the replacement strings contain `$` (in the engine
// code and base64) which a string replacement would interpret as $&/$1/$$ etc.
html = html.replace('<link rel="stylesheet" href="./style.css" />', () => `<style>\n${css}\n</style>`);
html = html.replace('<script type="module" src="./main.js"></script>', () => scripts);

if (html.includes('src="./main.js"') || html.includes('href="./style.css"'))
  throw new Error("index.html anchors not replaced — check the markers");

fs.writeFileSync(outPath, html);
console.log(`wrote ${outPath} (${(html.length / 1e6).toFixed(2)} MB, ${manifest.scenarios.length} scenarios)`);
