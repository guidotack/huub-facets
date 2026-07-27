% vrp.mzn — Vehicle Routing facet-exploration demo.
%
% A small capacitated VRP with time windows and a pickup->delivery
% synchronisation request. The base model has *many* feasible routings; the
% interesting questions are about the *characteristics* of those routings
% ("can vehicle 3 stay home?", "must customers 1 and 4 share a van?", "what
% does insisting on a morning delivery cost in distance?"). Each such
% characteristic is declared as a Boolean facet candidate (or, for a quantity,
% an integer facet chain), and explored interactively with `huub facet`.
%
% Routing is the giant-tour formulation: one Hamiltonian `circuit` over the
% customers plus one depot copy per vehicle. Travelling depot_k -> customers
% -> depot_k' splits the tour into per-vehicle routes; a customer's vehicle
% label flows along the tour from the depot copy that starts its run. Time and
% load accumulate along the tour and reset (to 0) at each depot copy.
%
% See README.md for the worked exploration.
include "globals.mzn";             % circuit
include "experimental/facet.mzn";  % huub_facet predicate + ::facet annotation

% ---------------------------------------------------------------------------
% Instance data (see vrp_data.dzn)
% ---------------------------------------------------------------------------
int: N;                            % number of customers
int: K;                            % number of vehicles
set of int: CUST  = 1..N;
set of int: VEH   = 1..K;
set of int: NODE  = 1..N+K;        % customers + one depot copy per vehicle
set of int: DEPOT = N+1..N+K;      % depot copy N+k is the start of vehicle k

array[CUST] of int: cx;            % customer x coordinate
array[CUST] of int: cy;            % customer y coordinate
array[CUST] of int: demand;        % customer demand
array[CUST] of int: svc;           % service duration at the customer
array[CUST] of int: tw_early;      % time-window opening
array[CUST] of int: tw_late;       % time-window closing
array[VEH]  of int: cap;           % vehicle capacity
int: horizon;                      % planning horizon

int: R;                            % number of pickup -> delivery requests
array[1..R] of CUST: pickup;       % request r: pick up at pickup[r] ...
array[1..R] of CUST: deliver;      % ... and drop off at deliver[r]

% Depot sits at the origin; all depot copies coincide there.
int: depot_x = 0;
int: depot_y = 0;
array[NODE] of int: px = [ if i <= N then cx[i] else depot_x endif | i in NODE ];
array[NODE] of int: py = [ if i <= N then cy[i] else depot_y endif | i in NODE ];

% Integer (Manhattan) travel distance between any two nodes.
array[NODE,NODE] of int: dist =
    array2d(NODE, NODE, [ abs(px[i]-px[j]) + abs(py[i]-py[j]) | i, j in NODE ]);

int: max_arc = max([ dist[i,j] | i, j in NODE ]);
int: maxD    = (N + K) * max_arc;  % safe upper bound on total tour length

array[NODE] of int: svc0 = [ if i <= N then svc[i]    else 0 endif | i in NODE ];
array[NODE] of int: dem0 = [ if i <= N then demand[i] else 0 endif | i in NODE ];
int: max_cap = max(cap);

% ---------------------------------------------------------------------------
% Decision variables
% ---------------------------------------------------------------------------
array[NODE] of var NODE: succ;          % successor of each node in the tour
array[NODE] of var VEH:  veh;           % vehicle (route) each node belongs to
array[NODE] of var 0..horizon: arr;     % service-start time at each node
array[NODE] of var 0..max_cap: load;    % cumulative load on arrival

% ---------------------------------------------------------------------------
% Routing
% ---------------------------------------------------------------------------
constraint circuit(succ);

% Each depot copy anchors its vehicle; the label flows forward along the tour.
constraint forall(k in VEH)( veh[N+k] = k );
constraint forall(i in NODE)( succ[i] <= N -> veh[succ[i]] = veh[i] );

% ---------------------------------------------------------------------------
% Time windows
% ---------------------------------------------------------------------------
constraint forall(k in VEH)( arr[N+k] = 0 );
constraint forall(c in CUST)( tw_early[c] <= arr[c] /\ arr[c] <= tw_late[c] );
constraint forall(i in NODE)(
    succ[i] <= N -> arr[succ[i]] >= arr[i] + svc0[i] + dist[i, succ[i]]
);

% ---------------------------------------------------------------------------
% Capacities (load accumulates along a route, resets at the depot)
% ---------------------------------------------------------------------------
constraint forall(k in VEH)( load[N+k] = 0 );
constraint forall(i in NODE)(
    succ[i] <= N -> load[succ[i]] = load[i] + dem0[succ[i]]
);
constraint forall(c in CUST)( load[c] <= cap[veh[c]] );

% ---------------------------------------------------------------------------
% Synchronisation: each request is served by one vehicle, pickup before drop
% ---------------------------------------------------------------------------
constraint forall(r in 1..R)(
    veh[pickup[r]] = veh[deliver[r]]
    /\ arr[pickup[r]] + svc[pickup[r]] <= arr[deliver[r]]
);

% ---------------------------------------------------------------------------
% Derived quantities (also explorable as facet chains)
% ---------------------------------------------------------------------------
array[NODE] of var 0..max_arc: arc_cost;
constraint forall(i in NODE)( arc_cost[i] = dist[i, succ[i]] );

% `::facet` on a bounded integer explores its threshold ladder: the facet band
% reports which thresholds are genuine forks in the solution space. The two
% strings are the chain's stable name (Huub prefers it over the FlatZinc variable
% name) and a human-readable description shown in the facet UI.
var 0..maxD: total_distance ::facet("total_distance", "total Manhattan travel distance")
    = sum(i in NODE)( arc_cost[i] );
var 1..K:    vehicles_used  ::facet("vehicles_used", "number of vans that leave the depot")
    = sum(k in VEH)( bool2int(succ[N+k] <= N) );

% ---------------------------------------------------------------------------
% Facet candidates: characteristics of a solution worth exploring.
% Named Boolean conditions, kept alive through flattening by `huub_facet`.
% ---------------------------------------------------------------------------
var bool: use_v3      = exists(c in CUST)( veh[c] = 3 );  % vehicle 3 serves someone
var bool: same_14     = veh[1] = veh[4];              % customers 1 & 4 share a van
var bool: same_36     = veh[3] = veh[6];              % customers 3 & 6 share a van
var bool: same_25     = veh[2] = veh[5];              % the request's two ends share a van
var bool: heavy_by_v1 = veh[6] = 1;                   % heavy customer 6 on the big van
var bool: cross_16    = veh[1] != veh[6];             % customers 1 & 6 kept on different vans
var bool: early_5     = arr[5] <= horizon div 2;      % delivery 5 done before midday
var bool: first_2     = exists(k in VEH)( succ[N+k] = 2 );  % pickup 2 is a first stop

% The second and third arrays give each candidate a stable name (Huub prefers it
% over the renameable FlatZinc variable name) and a human-readable description the
% facet UI shows alongside it.
constraint huub_facet(
    [use_v3, same_14, same_36, same_25, heavy_by_v1, cross_16, early_5, first_2],
    ["use_v3", "same_14", "same_36", "same_25", "heavy_by_v1", "cross_16", "early_5", "first_2"],
    ["the small van is used at all",
     "customers 1 and 4 share a van",
     "customers 3 and 6 share a van",
     "the parcel's two ends share a van",
     "the heavy customer 6 rides on van 1",
     "customers 1 and 6 are kept on different vans",
     "customer 5 is served before midday",
     "the pickup (customer 2) is a route's first stop"]);

solve satisfy;

output [
    "succ           = \(succ)\n",
    "veh            = \(veh)\n",
    "arr            = \(arr)\n",
    "load           = \(load)\n",
    "total_distance = \(total_distance)\n",
    "vehicles_used  = \(vehicles_used)\n",
];
