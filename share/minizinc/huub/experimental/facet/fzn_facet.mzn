% The modelling interface to facet exploration, in the terms of *Faceted
% Navigation for Constraint Programming*: a `huub_facet` candidate `b` is the
% decision variable `x^b_c` of a reified soft constraint (§"Facets for CSPs"),
% and MiniZinc's own reification is what produces the constraint `b <-> C`
% linking it to the property `C` the user wants to explore. A
% `huub_facet_chain` over an integer `x` is the reified cost variable `x^z_c` of
% a partially satisfiable soft constraint (Def. 12), whose interval facet the
% solver recovers by probing the thresholds `x <= t` (Alg. 3).
%
% NOTE: no ::promise_ctx_monotone — facet candidates must be fully reified
% (b <-> C) so that both assuming `b` and assuming `not b` are sound. This is
% the soundness condition the paper's facet test relies on: assuming `b` must
% force `C` and assuming `not b` must force `not C`, so that a witness for
% either polarity is a witness for the property itself.
%
% Each candidate carries an author-supplied `name` and `description` (one entry
% per element of `b`). The name is a stable identifier the solver prefers over
% the FlatZinc variable name (which MiniZinc may rename or unify away); an empty
% name falls back to the variable name. The description is human-readable prose
% shown in the facet UI; an empty description means "none".
predicate huub_facet(array [int] of var bool: b,
                     array [int] of string: names,
                     array [int] of string: descriptions);
% Back-compat: a bare array of candidates with no names or descriptions.
predicate huub_facet(array [int] of var bool: b) =
    huub_facet(b, [ "" | _ in index_set(b) ], [ "" | _ in index_set(b) ]);
predicate fzn_facet(array [int] of var bool: b) = huub_facet(b);

% A facet chain over the integer quantity `x`: Huub explores the thresholds
% `x <= t`, minting the order-encoding literal for each threshold on demand
% during resolution — the same bound literals the solver uses for its own
% objective in branch-and-bound — so nothing is materialised in the model. `lb`
% and `ub` bound the search (typically `lb(x)`/`ub(x)`); the reported band is in
% `x`'s own value terms. `name`/`description` label the chain (see `huub_facet`);
% an empty name falls back to the variable name.
predicate huub_facet_chain(var int: x, int: lb, int: ub,
                           string: name, string: description);

function ann: facet(var bool: b ::annotated_expression) = let {
    constraint huub_facet([b], [""], [""]);
} in empty_annotation;
function ann: facet(var bool: b ::annotated_expression, string: name) = let {
    constraint huub_facet([b], [name], [""]);
} in empty_annotation;
function ann: facet(var bool: b ::annotated_expression, string: name, string: description) = let {
    constraint huub_facet([b], [name], [description]);
} in empty_annotation;

% `::facet` on an integer variable explores its softening ladder: it posts a
% `huub_facet_chain` over `x`, and the facet tool probes the thresholds `x <= t`
% on demand to report the band of thresholds that are facets — e.g. how far a
% soft constraint's violation must be relaxed before the threshold becomes a
% real fork in the solution space. No per-value rungs are generated, so this is
% affordable even for wide-domain quantities.
function ann: facet(var int: x ::annotated_expression) = let {
    constraint huub_facet_chain(x, lb(x), ub(x), "", "");
} in empty_annotation;
function ann: facet(var int: x ::annotated_expression, string: name) = let {
    constraint huub_facet_chain(x, lb(x), ub(x), name, "");
} in empty_annotation;
function ann: facet(var int: x ::annotated_expression, string: name, string: description) = let {
    constraint huub_facet_chain(x, lb(x), ub(x), name, description);
} in empty_annotation;

function ann: facets(array[$T] of var bool: b ::annotated_expression) = let {
    constraint huub_facet(array1d(b),
        [ "" | _ in index_set(array1d(b)) ], [ "" | _ in index_set(array1d(b)) ]);
} in empty_annotation;
function ann: facets(array[$T] of var bool: b ::annotated_expression,
                     array[int] of string: names) = let {
    constraint huub_facet(array1d(b), array1d(names),
        [ "" | _ in index_set(array1d(b)) ]);
} in empty_annotation;
function ann: facets(array[$T] of var bool: b ::annotated_expression,
                     array[int] of string: names, array[int] of string: descriptions) = let {
    constraint huub_facet(array1d(b), array1d(names), array1d(descriptions));
} in empty_annotation;
