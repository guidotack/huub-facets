% "Tight schedules" scenario: the routing base + time-flavoured characteristics.
include "base.mzn";

var bool: use_v3    = exists(c in CUST)( veh[c] = 3 );    % the small van is used
var bool: split_12  = veh[1] != veh[2];                   % 1 & 2 on different vans
var bool: same_25   = veh[2] = veh[5];                    % the request's two ends share
var bool: first_1   = exists(k in VEH)( succ[N+k] = 1 );  % customer 1 starts a route
var bool: first_2   = exists(k in VEH)( succ[N+k] = 2 );  % customer 2 starts a route
var bool: early_6   = arr[6] <= 30;                       % the late customer 6 served early
var bool: same_36   = veh[3] = veh[6];                    % customers 3 & 6 share a van
var bool: before_45 = arr[4] <= arr[5];                   % 4 served no later than 5

constraint huub_facet([
    use_v3, split_12, same_25, first_1, first_2, early_6, same_36, before_45,
]);
