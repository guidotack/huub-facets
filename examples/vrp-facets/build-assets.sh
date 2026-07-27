#!/usr/bin/env bash
#
# Regenerate the static assets for the VRP facet web demo from the source model.
#
# Produces, in this directory:
#   vrp.fzn.json   the model flattened to Huub's JSON FlatZinc (the solver input)
#   vrp.geom.json  the instance geometry + facet/chain labels (the map layout)
#
# Coordinates, demands, time windows, capacities and request pairs are folded
# into the flattened model and do not survive as named outputs, so the geometry
# is extracted separately (vrp_geom.mzn) into the sidecar. The two together are
# everything the browser demo needs: the wasm engine loads vrp.fzn.json and the
# frontend draws the solver's succ/veh/arr/load arrays onto vrp.geom.json.
#
# Requires `minizinc` (>= 2.9.7, with Gecode) on PATH; override with MINIZINC=.
# Run from anywhere:  examples/vrp-facets/build-assets.sh

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
MZN="${MINIZINC:-minizinc}"
MZNLIB="$REPO_ROOT/share/minizinc/huub"

echo "==> Flattening vrp.mzn -> vrp.fzn.json"
# Warns "ignore unsupported constraint annotation ... =facet" once per ::facet
# chain variable — a harmless cosmetic leftover of the annotation.
"$MZN" -c --solver mzn-fzn -G"$MZNLIB" \
	--fzn-format json --output-fzn-to-file "$SCRIPT_DIR/vrp.fzn.json" \
	"$SCRIPT_DIR/vrp.mzn" "$SCRIPT_DIR/vrp_data.dzn"

echo "==> Extracting geometry -> vrp.geom.json"
"$MZN" --solver gecode --soln-sep "" --search-complete-msg "" \
	"$SCRIPT_DIR/vrp_geom.mzn" "$SCRIPT_DIR/vrp_data.dzn" >"$SCRIPT_DIR/vrp.geom.json"

# The flatten step drops a .ozn byproduct next to the model; remove it.
rm -f "$SCRIPT_DIR"/*.ozn

echo "==> Refreshing the huub-wasm test fixture"
cp "$SCRIPT_DIR/vrp.fzn.json" "$REPO_ROOT/crates/huub-wasm/tests/vrp.fzn.json"

if command -v node >/dev/null 2>&1; then
	echo "==> Validating JSON"
	node -e "JSON.parse(require('fs').readFileSync(process.argv[1],'utf8'))" "$SCRIPT_DIR/vrp.fzn.json"
	node -e "JSON.parse(require('fs').readFileSync(process.argv[1],'utf8'))" "$SCRIPT_DIR/vrp.geom.json"
fi

echo "OK: regenerated vrp.fzn.json + vrp.geom.json (and refreshed the huub-wasm fixture)."
