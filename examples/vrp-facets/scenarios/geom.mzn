% geom.mzn — emit a scenario's geometry as the JSON sidecar the web demo draws.
%
% Generalised version of examples/vrp-facets/vrp_geom.mzn: it re-reads a
% scenario's instance data (the .dzn) plus the human-readable facet labels and
% descriptions (also given as data, mirroring the scenario .mzn's huub_facet
% order) and prints <id>.geom.json. The three quantity chains are fixed (they
% are defined in base.mzn), so only the Boolean facet metadata is data.
%
% Node ids are 1-based and match succ/veh/arr/load: ids 1..N customers,
% N+1..N+K per-vehicle depot copies.

% --- Instance data (mirrors base.mzn) --------------------------------------
int: N;
int: K;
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
int: R;
array[1..R] of CUST: pickup;
array[1..R] of CUST: deliver;

% --- Scenario + candidate metadata (data) ----------------------------------
string: instance_name;
int: n_facets;
array[1..n_facets] of string: facet_label;
array[1..n_facets] of string: facet_desc;

% The shared quantity chains, in base.mzn declaration order.
array[1..3] of string: chain_label = ["total_distance", "vehicles_used", "makespan"];
array[1..3] of string: chain_desc = [
    "total Manhattan travel distance",
    "number of vans that leave the depot",
    "the latest service-start time (how late the schedule runs)",
];

int: depot_x = 0;
int: depot_y = 0;
int: min_x = min(depot_x, min(cx));
int: max_x = max(depot_x, max(cx));
int: min_y = min(depot_y, min(cy));
int: max_y = max(depot_y, max(cy));

solve satisfy;

% Interpolating a string value yields its quoted, escaped JSON form, so labels
% and descriptions are not wrapped in literal quotes here.
output
["{\n"] ++
["  \"instance\": \(instance_name),\n"] ++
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
[ "    { \"label\": \(facet_label[i]), \"description\": \(facet_desc[i]) }" ++ if i < n_facets then ",\n" else "\n" endif
| i in 1..n_facets ] ++
["  ],\n"] ++
["  \"chains\": [\n"] ++
[ "    { \"label\": \(chain_label[i]), \"description\": \(chain_desc[i]) }" ++ if i < 3 then ",\n" else "\n" endif
| i in 1..3 ] ++
["  ]\n"] ++
["}\n"];
