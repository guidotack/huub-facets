% NOTE: no ::promise_ctx_monotone — facet candidates must be fully reified
% (b <-> C) so that both assuming `b` and assuming `not b` are sound.
predicate huub_facet(array [int] of var bool: b);
predicate fzn_facet(array [int] of var bool: b) = huub_facet(b);

% A monotone facet chain: the threshold encoding of the integer quantity `x`,
% where `rung[k]` reifies `x <= offset + k` and, in every solution, `rung[k]`
% implies `rung[k+1]`. `offset` is the threshold of `rung[1]` so Huub can report
% the facet band in `x`'s own value terms. As with `huub_facet`, the rungs must
% be fully reified (no ::promise_ctx_monotone).
predicate huub_facet_chain(var int: x, int: offset, array [int] of var bool: rung);

function ann: facet(var bool: b ::annotated_expression) = let {
    constraint huub_facet([b]);
} in empty_annotation;

% `::facet` on an integer variable explores its softening ladder: it generates
% the threshold encoding `x <= i` for every i in the variable's domain and posts
% it as a `huub_facet_chain`. The facet tool then reports the band of thresholds
% that are facets — e.g. how far a soft constraint's violation must be relaxed
% before the threshold becomes a real fork in the solution space.
function ann: facet(var int: x ::annotated_expression) = let {
    constraint huub_facet_chain(x, lb(x), [ x <= i | i in lb(x)..ub(x) ]);
} in empty_annotation;

function ann: facets(array[$T] of var bool: b ::annotated_expression) = let {
    constraint huub_facet(array1d(b));
} in empty_annotation;
