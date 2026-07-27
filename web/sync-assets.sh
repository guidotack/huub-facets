#!/usr/bin/env sh
# Gather the files the static web demo serves into web/{vendor,assets}.
#
# This is deliberately decoupled from the two generators upstream of it:
#   * the wasm module comes from `cargo build -p huub-wasm --target
#     wasm32-unknown-emscripten --release` (see crates/huub-wasm/README.md);
#   * the JSON assets come from examples/vrp-facets/build-assets.sh.
# This script only copies their outputs into place so `web/` is self-contained
# and servable as static files. Re-run it after rebuilding the wasm or
# regenerating the assets.
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/.." && pwd)"
release="$repo/target/wasm32-unknown-emscripten/release"
example="$repo/examples/vrp-facets"

mkdir -p "$here/vendor" "$here/assets"

# The emscripten loader + module (the JS factory and its .wasm).
for f in huub_wasm.js huub_wasm.wasm; do
  if [ ! -f "$release/$f" ]; then
    echo "error: $release/$f not found." >&2
    echo "       Build the wasm module first (see crates/huub-wasm/README.md)." >&2
    exit 1
  fi
  cp "$release/$f" "$here/vendor/$f"
done

# The precompiled FlatZinc model (loaded via huub_init) and the map geometry.
for f in vrp.fzn.json vrp.geom.json; do
  if [ ! -f "$example/$f" ]; then
    echo "error: $example/$f not found." >&2
    echo "       Run examples/vrp-facets/build-assets.sh first." >&2
    exit 1
  fi
  cp "$example/$f" "$here/assets/$f"
done

echo "synced -> $here/vendor/{huub_wasm.js,huub_wasm.wasm}"
echo "synced -> $here/assets/{vrp.fzn.json,vrp.geom.json}"
