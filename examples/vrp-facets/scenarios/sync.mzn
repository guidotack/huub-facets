% "Coupled deliveries" scenario: the routing base + sync/capacity characteristics.
include "base.mzn";

% same_14 / same_25 mirror the request constraints (veh[i]=veh[j]); written that
% way both fold to the constant `true` and de-dup to a single candidate (the
% view-collision gotcha). The exists-over-vehicles form is equivalent but stays a
% distinct reified bool, so each keeps its label as its own forced-true consequence.
% (For the same reason, no candidate below is a bare `veh[c] = const`: that would
% collide with the `veh[i]=k` terms these comprehensions introduce.)
var bool: same_14   = exists(k in VEH)( veh[1] = k /\ veh[4] = k );  % parcel A's ends share
var bool: same_25   = exists(k in VEH)( veh[2] = k /\ veh[5] = k );  % parcel B's ends share
var bool: couple_12 = veh[1] = veh[2];                    % both parcels on one van
var bool: use_v3    = exists(c in CUST)( veh[c] = 3 );    % the small van is used
var bool: same_13   = veh[1] = veh[3];                    % free customer 3 joins parcel A
var bool: same_16   = veh[1] = veh[6];                    % free customer 6 joins parcel A
var bool: same_36   = veh[3] = veh[6];                    % the two free customers share
var bool: first_3   = exists(k in VEH)( succ[N+k] = 3 );  % customer 3 starts a route

constraint huub_facet([
    same_14, same_25, couple_12, use_v3, same_13, same_16, same_36, first_3,
]);
