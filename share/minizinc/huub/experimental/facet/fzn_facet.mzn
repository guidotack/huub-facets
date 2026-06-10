% NOTE: no ::promise_ctx_monotone — facet candidates must be fully reified
% (b <-> C) so that both assuming `b` and assuming `not b` are sound.
predicate huub_facet(array [int] of var bool: b);
predicate fzn_facet(array [int] of var bool: b) = huub_facet(b);

function ann: facet(var bool: b ::annotated_expression) = let {
    constraint huub_facet([b]);
} in empty_annotation;

function ann: facets(array[$T] of var bool: b ::annotated_expression) = let {
    constraint huub_facet(array1d(b));
} in empty_annotation;
