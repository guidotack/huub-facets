% The running example of the paper "Faceted Navigation for Constraint
% Programming": a small vehicle-assignment problem.
%
% Six customers A-F along a single road are served by three vans. We only
% decide which van serves which customer (no route order): a van simply drives
% out to its farthest customer and back. This keeps the solution set small
% enough to list in full (14 solutions), so every example in the paper can be
% checked by hand.
%
% Every property below is a function of `veh` alone. Adding or removing a
% property therefore never changes the solution set; it only adds a column to
% the solution table.

include "globals.mzn";             % nvalue, alldifferent
include "experimental/facet.mzn";  % huub_facet predicate + ::facet annotation
include "ide/vis.mzn";             % vis_server custom visualisation

enum CUST = {A, B, C, D, E, F};
set of int: VAN = 1..3;

array[CUST] of int: demand = [2, 1, 1, 3, 1, 6];   % customer F is heavy
array[VAN]  of int: cap    = [8, 6, 2];            % van 3 is the small van
array[CUST] of int: pos    = [3, 6, 1, 2, 2, 7];   % distance from the depot

array[CUST] of var VAN: veh;                  % the van serving each customer

% A parcel is sent from customer B to customer E: they share a van.
constraint veh[B] = veh[E];

% Van capacities.
constraint forall(v in VAN)(
  sum(c in CUST)(demand[c] * bool2int(veh[c] = v)) <= cap[v]
);

% ---------------------------------------------------------------------------
% Integer properties, explored as interval facets [z <= k].
% ---------------------------------------------------------------------------

% Cost: each used van drives out to its farthest customer and back.
var 0..2 * sum(pos): cost ::facet("cost", "total distance driven")
  = 2 * sum(v in VAN)( max(c in CUST)( pos[c] * bool2int(veh[c] = v) ) );

% Soft alldifferent: customers A, C and D would like separate vans. The
% violation is how many of them would have to move (3 - nvalue).
var 0..2: spread ::facet("spread", "violation of alldifferent(A, C, D)")
  = 3 - nvalue([veh[A], veh[C], veh[D]]);

% ---------------------------------------------------------------------------
% Boolean properties, labelled in the paper's notation: use(v) (van v is
% used), X~Y (customers X and Y share a van) and F→v1 (F rides on van v1).
% ---------------------------------------------------------------------------
var bool: use_v3  = exists(c in CUST)( veh[c] = 3 );  % use(v3): small van used
var bool: same_AD = veh[A] = veh[D];                  % A~D
var bool: same_CF = veh[C] = veh[F];                  % C~F
var bool: same_AF = veh[A] = veh[F];                  % A~F
var bool: F_on_v1 = veh[F] = 1;                       % F→v1
var bool: same_BE = veh[B] = veh[E];                  % B~E (a hard constraint)
var bool: use_v2  = exists(c in CUST)( veh[c] = 2 );  % use(v2)
var bool: same_DF = veh[D] = veh[F];                  % D~F

% The properties to explore. To try another one, declare it with ::facet and
% press Run, for example a property defined by a global constraint:
%
%   var bool: alldiff_ACD ::facet("alldiff(A,C,D)", "A, C and D on three different vans")
%     = alldifferent([veh[A], veh[C], veh[D]]);
%
% A new property never changes the solutions, but it can change the weights,
% because they count facets.
constraint huub_facet(
  [use_v3, same_AD, same_CF, same_AF, F_on_v1, same_BE, use_v2, same_DF],
  ["use(v3)", "A~D", "C~F", "A~F", "F→v1", "B~E", "use(v2)", "D~F"],
  ["the small van v3 is used",
   "customers A and D share a van",
   "customers C and F share a van",
   "customers A and F share a van",
   "the heavy customer F rides on van v1",
   "customers B and E share a van (the parcel)",
   "van v2 is used",
   "customers D and F share a van"]);

solve satisfy;

% Plain textual output (shown in the Output pane): the customers on each van.
output ["v\(v): " ++ concat([show(c) ++ " " | c in CUST where fix(veh[c]) = v])
        ++ "\n" | v in VAN]
    ++ ["cost = \(cost), spread = \(spread)\n"];

% The visualisation draws the instance as in the paper's Fig. 1. The instance
% data is passed once; the assignment is passed with every solution.
output :: vis_server("fleet-vis.html",
    (names: [show(c) | c in CUST], demand: demand, pos: pos, cap: cap))
    (veh: veh, cost: cost, spread: spread);
