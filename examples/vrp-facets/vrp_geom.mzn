% vrp_geom.mzn — emit the VRP instance geometry as a JSON sidecar.
%
% Flattening vrp.mzn folds the coordinates, demands, time windows, capacities
% and request pairs into the `dist` matrix and the reified constraints, so they
% do not survive as named outputs in vrp.fzn.json. This model re-reads the same
% instance data (vrp_data.dzn) and prints it — plus the human-readable
% facet/chain labels — as vrp.geom.json: the fixed layout the web demo draws the
% solver's decision arrays (succ/veh/arr/load) onto.
%
% Node ids are 1-based and match the solver's succ/veh/arr/load array indices:
% ids 1..N are the customers, ids N+1..N+K are the per-vehicle depot copies.
%
%   minizinc --solver gecode --soln-sep "" --search-complete-msg "" \
%     examples/vrp-facets/vrp_geom.mzn examples/vrp-facets/vrp_data.dzn \
%     > examples/vrp-facets/vrp.geom.json
%
% (build-assets.sh runs this; keep the data declarations below in sync with
% vrp.mzn.)

% --- Instance data (mirrors vrp.mzn) ---------------------------------------
int: N;                            % number of customers
int: K;                            % number of vehicles
set of int: CUST = 1..N;
set of int: VEH  = 1..K;

array[CUST] of int: cx;
array[CUST] of int: cy;
array[CUST] of int: demand;
array[CUST] of int: svc;
array[CUST] of int: tw_early;
array[CUST] of int: tw_late;
array[VEH]  of int: cap;
int: horizon;

int: R;                            % number of pickup -> delivery requests
array[1..R] of CUST: pickup;
array[1..R] of CUST: deliver;

% The depot (and every depot copy) sits at the origin.
int: depot_x = 0;
int: depot_y = 0;

% --- Drawing bounds (the customers and the depot at the origin) -------------
int: min_x = min(depot_x, min(cx));
int: max_x = max(depot_x, max(cx));
int: min_y = min(depot_y, min(cy));
int: max_y = max(depot_y, max(cy));

% --- Human-readable candidate metadata (mirrors the README table) ----------
% Order matches the huub_facet([...]) array in vrp.mzn.
array[1..8] of string: facet_label = [
    "use_v3", "same_14", "same_36", "same_25",
    "heavy_by_v1", "cross_16", "early_5", "first_2",
];
array[1..8] of string: facet_desc = [
    "the small van is used at all",
    "customers 1 and 4 share a van",
    "customers 3 and 6 share a van",
    "the parcel's two ends share a van",
    "the heavy customer 6 rides on van 1",
    "customers 1 and 6 are kept on different vans",
    "customer 5 is served before midday",
    "the pickup (customer 2) is a route's first stop",
];
array[1..2] of string: chain_label = ["total_distance", "vehicles_used"];
array[1..2] of string: chain_desc = [
    "total Manhattan travel distance",
    "number of vans that leave the depot",
];

solve satisfy;

% --- Emit the geometry as JSON ---------------------------------------------
% Scalars and 1-D integer arrays interpolate as valid JSON (e.g. `\(cap)` ->
% `[12, 11, 5]`); the nested arrays are assembled with comprehensions.
output
["{\n"] ++
["  \"instance\": \"vrp-facets\",\n"] ++
["  \"customers\": \(N),\n"] ++
["  \"vehicles\": \(K),\n"] ++
["  \"horizon\": \(horizon),\n"] ++
["  \"depot\": { \"x\": \(depot_x), \"y\": \(depot_y) },\n"] ++
["  \"bounds\": { \"minX\": \(min_x), \"maxX\": \(max_x), \"minY\": \(min_y), \"maxY\": \(max_y) },\n"] ++
["  \"capacities\": \(cap),\n"] ++
["  \"requests\": ["] ++
[ "{ \"pickup\": \(pickup[r]), \"deliver\": \(deliver[r]) }" ++ if r < R then ", " else "" endif
| r in 1..R ] ++
["],\n"] ++
["  \"nodes\": [\n"] ++
[ "    { \"id\": \(c), \"type\": \"customer\", \"x\": \(cx[c]), \"y\": \(cy[c]), \"demand\": \(demand[c]), \"svc\": \(svc[c]), \"tw\": [\(tw_early[c]), \(tw_late[c])] },\n"
| c in CUST ] ++
[ "    { \"id\": \(N + k), \"type\": \"depot\", \"x\": \(depot_x), \"y\": \(depot_y), \"vehicle\": \(k) }" ++ if k < K then ",\n" else "\n" endif
| k in VEH ] ++
["  ],\n"] ++
["  \"facets\": [\n"] ++
% Interpolating a string value yields its quoted, escaped JSON form, so the
% label/description are not wrapped in literal quotes here.
[ "    { \"label\": \(facet_label[i]), \"description\": \(facet_desc[i]) }" ++ if i < 8 then ",\n" else "\n" endif
| i in 1..8 ] ++
["  ],\n"] ++
["  \"chains\": [\n"] ++
[ "    { \"label\": \(chain_label[i]), \"description\": \(chain_desc[i]) }" ++ if i < 2 then ",\n" else "\n" endif
| i in 1..2 ] ++
["  ]\n"] ++
["}\n"];
