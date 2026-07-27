#!/usr/bin/env bash
#
# Build the self-contained single-file demo -> web/huub-facets-standalone.html.
#
# The result opens straight from the filesystem (file://) with no server and no
# separate files: the wasm, CSS, app code, and all scenario data are inlined into
# one HTML. Just double-click it (or email it to a colleague).
#
# This rebuilds the engine with -sSINGLE_FILE=1 (the wasm embedded as base64) and
# then runs build-standalone.mjs to assemble everything. Requires the Emscripten
# SDK + the wasm32-unknown-emscripten Rust target (see crates/huub-wasm/README.md)
# and node. Run the scenario asset builds first if the data changed
# (examples/vrp-facets/build-assets.sh + .../scenarios/build-scenarios.sh).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

echo "==> Building the engine with -sSINGLE_FILE=1 (embeds the wasm as base64)…"
RUSTFLAGS="\
  -Clink-arg=-sEXPORTED_FUNCTIONS=_huub_init,_huub_command,_huub_free,_malloc,_free \
  -Clink-arg=-sEXPORTED_RUNTIME_METHODS=ccall,cwrap,UTF8ToString,stringToNewUTF8,lengthBytesUTF8 \
  -Clink-arg=-sALLOW_MEMORY_GROWTH=1 \
  -Clink-arg=-sMODULARIZE=1 \
  -Clink-arg=-sEXPORT_NAME=createHuub \
  -Clink-arg=-sSINGLE_FILE=1" \
  cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
    -p huub-wasm --target wasm32-unknown-emscripten --release

echo "==> Assembling web/huub-facets-standalone.html…"
node "$SCRIPT_DIR/build-standalone.mjs"

echo ""
echo "NOTE: this overwrote target/wasm32-unknown-emscripten/release/huub_wasm.js with the"
echo "      SINGLE_FILE build (no separate .wasm). To refresh the SERVED demo's wasm, re-run"
echo "      the worker recipe in crates/huub-wasm/README.md, then web/sync-assets.sh."
