% NOTE: no ::promise_ctx_monotone — facet candidates must be fully reified
% (b <-> C) so that both assuming `b` and assuming `not b` are sound.
predicate huub_facet(array [int] of var bool: b);
predicate fzn_facet(array [int] of var bool: b) = huub_facet(b);
