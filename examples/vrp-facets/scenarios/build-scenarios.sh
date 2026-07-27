#!/usr/bin/env bash
#
# Build the web-demo assets for the extra VRP scenarios (everything except the
# original "capacity" instance, which keeps its own examples/vrp-facets pipeline).
#
# For each <id> below it writes, into web/assets/:
#   <id>.fzn.json   the scenario flattened to Huub's JSON FlatZinc (engine input)
#   <id>.geom.json  the geometry + facet/chain labels (the map layout + sidecar)
#
# Each scenario is `scenarios/<id>.mzn` (includes base.mzn, adds its facet
# candidates) over data `scenarios/<id>.dzn`; the geometry sidecar comes from the
# shared geom.mzn plus the scenario's <id>.dzn and <id>.labels.dzn (the human
# facet labels/descriptions, mirroring the .mzn's huub_facet order).
#
# Requires `minizinc` (>= 2.9.7, with Gecode) on PATH; override with MINIZINC=.
# Run from anywhere:  examples/vrp-facets/scenarios/build-scenarios.sh
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
MZN="${MINIZINC:-minizinc}"
MZNLIB="$REPO_ROOT/share/minizinc/huub"
OUT="$REPO_ROOT/web/assets"

mkdir -p "$OUT"

for id in timewindows sync; do
  echo "==> $id: flattening -> $id.fzn.json"
  # Warns "ignore unsupported constraint annotation ... =facet" once per ::facet
  # chain variable — a harmless cosmetic leftover of the annotation.
  "$MZN" -c --solver mzn-fzn -G"$MZNLIB" \
    --fzn-format json --output-fzn-to-file "$OUT/$id.fzn.json" \
    "$SCRIPT_DIR/$id.mzn" "$SCRIPT_DIR/$id.dzn"

  echo "==> $id: extracting geometry -> $id.geom.json"
  "$MZN" --solver gecode --soln-sep "" --search-complete-msg "" \
    "$SCRIPT_DIR/geom.mzn" "$SCRIPT_DIR/$id.dzn" "$SCRIPT_DIR/$id.labels.dzn" >"$OUT/$id.geom.json"
done

# The flatten step drops a .ozn byproduct next to the model; remove it.
rm -f "$SCRIPT_DIR"/*.ozn

if command -v node >/dev/null 2>&1; then
  echo "==> Validating JSON + geometry alignment"
  for id in timewindows sync; do
    node -e '
      const fs = require("fs");
      const id = process.argv[1], dir = process.argv[2];
      JSON.parse(fs.readFileSync(`${dir}/${id}.fzn.json`, "utf8"));
      const g = JSON.parse(fs.readFileSync(`${dir}/${id}.geom.json`, "utf8"));
      if (g.nodes.length !== g.customers + g.vehicles) throw new Error(`${id}: node count mismatch`);
      console.log(`   ${id}: ${g.facets.length} facets, ${g.chains.length} chains, ${g.nodes.length} nodes OK`);
    ' "$id" "$OUT"
  done
fi

echo "OK: built timewindows + sync assets into $OUT."
