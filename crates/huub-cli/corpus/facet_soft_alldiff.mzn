% soft_alldiff_facet.mzn — facet-chain proof-of-concept.
%
% Three variables over a two-value domain cannot be all-different, so the hard
% `all_different` rules out every solution. Softening it into a violation count
% (colliding pairs, 0 = all-different) and exploring its threshold ladder with
% the `::facet` annotation lets the facet tool report *how much* the constraint
% must be softened before the threshold becomes a facet: with three values in
% two slots at least one pair collides, so `viol >= 1` always and the facet band
% is `viol <= 1 .. viol <= 2` (brave range 1..3).
%
% `::facet` on an integer variable posts a `huub_facet_chain` over `viol`; the
% facet tool probes the thresholds `viol <= i` on demand, so the variable must
% carry an explicit bounded domain (it bounds the search).
include "experimental/facet.mzn";

function var int: soft_alldiff(array[int] of var int: x) =
    sum (i, j in index_set(x) where i < j) (bool2int(x[i] = x[j]));

array[1..3] of var 1..2: x;
var 0..3: viol ::facet("viol", "colliding pairs (0 = all-different)") = soft_alldiff(x);

solve satisfy;
