% base.mzn — shared routing model for the web-demo VRP scenarios.
%
% The same CVRPTW + pickup/delivery-synchronisation model as the standalone
% examples/vrp-facets/vrp.mzn, but WITHOUT the Boolean facet candidates: each
% scenario file `include`s this base and adds its own `huub_facet([...])` set of
% characteristics (and its own data .dzn). The three quantity chains
% (total_distance, vehicles_used, makespan) are shared, so every scenario gets
% the same "what it costs" number lines.
%
% Node ids 1..N are customers; N+1..N+K are the per-vehicle depot copies. A
% vehicle's route is the stretch of the giant tour between two depot copies; time
% and load accumulate along the tour and reset at each depot.
include "globals.mzn";             % circuit
include "experimental/facet.mzn";  % huub_facet predicate + ::facet annotation

% --- Instance data (see each scenario's .dzn) ------------------------------
int: N;                            % number of customers
int: K;                            % number of vehicles
set of int: CUST  = 1..N;
set of int: VEH   = 1..K;
set of int: NODE  = 1..N+K;
set of int: DEPOT = N+1..N+K;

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

int: depot_x = 0;
int: depot_y = 0;
array[NODE] of int: px = [ if i <= N then cx[i] else depot_x endif | i in NODE ];
array[NODE] of int: py = [ if i <= N then cy[i] else depot_y endif | i in NODE ];

array[NODE,NODE] of int: dist =
    array2d(NODE, NODE, [ abs(px[i]-px[j]) + abs(py[i]-py[j]) | i, j in NODE ]);

int: max_arc = max([ dist[i,j] | i, j in NODE ]);
int: maxD    = (N + K) * max_arc;

array[NODE] of int: svc0 = [ if i <= N then svc[i]    else 0 endif | i in NODE ];
array[NODE] of int: dem0 = [ if i <= N then demand[i] else 0 endif | i in NODE ];
int: max_cap = max(cap);

% --- Decision variables ----------------------------------------------------
array[NODE] of var NODE: succ;
array[NODE] of var VEH:  veh;
array[NODE] of var 0..horizon: arr;
array[NODE] of var 0..max_cap: load;

% --- Routing ---------------------------------------------------------------
constraint circuit(succ);
constraint forall(k in VEH)( veh[N+k] = k );
constraint forall(i in NODE)( succ[i] <= N -> veh[succ[i]] = veh[i] );

% --- Time windows ----------------------------------------------------------
constraint forall(k in VEH)( arr[N+k] = 0 );
constraint forall(c in CUST)( tw_early[c] <= arr[c] /\ arr[c] <= tw_late[c] );
constraint forall(i in NODE)(
    succ[i] <= N -> arr[succ[i]] >= arr[i] + svc0[i] + dist[i, succ[i]]
);

% --- Capacities ------------------------------------------------------------
constraint forall(k in VEH)( load[N+k] = 0 );
constraint forall(i in NODE)(
    succ[i] <= N -> load[succ[i]] = load[i] + dem0[succ[i]]
);
constraint forall(c in CUST)( load[c] <= cap[veh[c]] );

% --- Synchronisation -------------------------------------------------------
constraint forall(r in 1..R)(
    veh[pickup[r]] = veh[deliver[r]]
    /\ arr[pickup[r]] + svc[pickup[r]] <= arr[deliver[r]]
);

% --- Derived quantities (shared facet chains) ------------------------------
array[NODE] of var 0..max_arc: arc_cost;
constraint forall(i in NODE)( arc_cost[i] = dist[i, succ[i]] );

var 0..maxD:    total_distance ::facet = sum(i in NODE)( arc_cost[i] );
var 1..K:       vehicles_used  ::facet = sum(k in VEH)( bool2int(succ[N+k] <= N) );

% makespan = latest service-start time. Declared with a *constraint* rather than
% a functional `= max(...)`: a functional definition would alias `makespan` to
% the introduced max variable and the facet chain would lose its name (showing as
% `X_INTRODUCED_...`); a constrained variable keeps its identity.
var 0..horizon: makespan ::facet;
constraint makespan = max(c in CUST)( arr[c] );

solve satisfy;

output [
    "succ           = \(succ)\n",
    "veh            = \(veh)\n",
    "arr            = \(arr)\n",
    "load           = \(load)\n",
    "total_distance = \(total_distance)\n",
    "vehicles_used  = \(vehicles_used)\n",
    "makespan       = \(makespan)\n",
];
