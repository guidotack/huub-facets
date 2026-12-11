# Facet exploration

Solving a model answers the question "is there a solution, and what is one?".
Facet exploration answers a different question: "of the choices that are still open, which ones genuinely still matter, and how does committing to one narrow the rest?".
It lets you walk through the solution space interactively, asserting one decision at a time and watching the remaining freedom shrink, without ever painting yourself into an infeasible corner.

This feature is built entirely on Huub's assumption interface, so it adds no new constraints to the model and every step is reversible.
It is currently **experimental**: the candidate-declaration predicate lives in Huub's experimental MiniZinc library, and the tool is exposed through a dedicated `facet` subcommand rather than the standard solve path.

## Brave, cautious, and facet

All of the following are relative to a model and a (possibly empty) set of asserted Boolean literals.

- A literal is **brave** when it is true in *some* solution.
- A literal is **cautious** (a backbone literal) when it is true in *every* solution.
- A literal is a **facet** when it is brave but not cautious: true in some solution and false in some other.

A facet is exactly a choice that is still open.
Asserting a facet, or its negation, is always safe: because the literal is true in some solution, the model stays satisfiable, and because it is also false in some solution, its negation is equally safe.
Asserting a facet strictly shrinks the set of solutions, so the set of remaining facets can only shrink as you go.
The number of facets is therefore a direct measure of "how much freedom is left", and the goal of the tool is to let you feel how much each choice spends that freedom.

## Declaring candidates with `huub_facet`

You choose which Boolean conditions are candidates by listing them in a `huub_facet` constraint.
The predicate lives in Huub's experimental MiniZinc library, exposed through `experimental/facet.mzn`.
Include it — it is found automatically on Huub's library path (`-Ghuub`, which the solver configuration sets) — then list your candidates:

```mzn
include "experimental/facet.mzn";

var bool: gpu;
var bool: battery;
var bool: screen4k;

% Named conditions can be candidates too.
var bool: premium = gpu /\ screen4k;

constraint huub_facet([gpu, battery, screen4k, premium]);
```

A candidate is any `var bool`.
It can be a primitive Boolean decision, or a *reified condition* — a Boolean variable defined by an equality such as `premium = gpu /\ screen4k` or `budget_heavy = price >= 1800`.
Naming the condition gives the candidate a readable label in the tool's output.

Carrying the candidate set in a *constraint* is deliberate.
A Boolean variable that is only declared to track a condition is "write-only", and MiniZinc's flattening would eliminate it or inline its definition, taking a bare marker annotation with it.
A `huub_facet` constraint is the "use" that keeps such a variable alive as a real, named Boolean variable.

### A shorthand: the `::facet` and `::facets` annotations

When you would rather mark a candidate where you declare it than gather the candidates into one constraint, the library provides a `::facet` annotation for a single `var bool` and a `::facets` annotation for a whole array of them:

```mzn
var bool: gpu      ::facet;
var bool: premium  ::facet = gpu /\ screen4k;

array[1..3] of var bool: extras ::facets = [battery, ssd2tb, cellular];
```

These are exact sugar: `::facet` lowers to a `huub_facet([x])` call for the variable it annotates, and `::facets` to a single `huub_facet` call over the whole array. That call is also what keeps the variables alive, so — unlike a bare marker annotation — they survive flattening. The annotation styles and the explicit `huub_facet` constraint can be mixed freely, and each variable's name is still used as its label.

### Candidates must be fully reified

Facet classification assumes that each candidate `b` faithfully tracks its condition `C` in *both* directions: asserting `b` forces `C`, and asserting `not b` forces `not C`.
In other words, every candidate must be **fully reified** (`b <-> C`), not half-reified (`b -> C` only).
Without the false-side implication, asserting `not b` would not rule out `C`, and the classification of that candidate would be unsound.

MiniZinc produces a full reification for an `=`-defined candidate by default, so the pattern above is safe.
The one thing to avoid is supplying only a one-directional implication by hand.
If a condition is awkward to reify directly, supply *both* halves, which together are equivalent to `b <-> C`:

```mzn
constraint b -> C;
constraint b \/ not C;   % equivalent to (not b) -> (not C)
```

This is the single correctness obligation of the feature, and it is the reason the `huub_facet` predicate, unlike `huub_assume`, does not promise a monotone context.

## A worked example

The following product-configuration model has hand-checkable facets and a deliberate contrast between a high-impact and a low-impact choice.
A laptop has a base price of 800 and a budget of 2000, leaving 1200 of headroom for options.

```mzn
include "experimental/facet.mzn";

int: budget     = 2000;
int: base_price =  800;

var bool: gpu;       % discrete GPU   (+600)
var bool: battery;   % large battery  (+150)
var bool: screen4k;  % 4K display     (+400)
var bool: ssd2tb;    % 2 TB SSD       (+300)
var bool: cellular;  % 5G modem       (+200)

var int: price =
    base_price
  + 600 * bool2int(gpu)      + 150 * bool2int(battery)
  + 400 * bool2int(screen4k) + 300 * bool2int(ssd2tb)
  + 200 * bool2int(cellular);

constraint screen4k -> gpu;      % 4K needs the discrete GPU
constraint gpu      -> battery;  % the GPU needs the large battery
constraint price    <= budget;

% Reified "profile" conditions, also facet candidates.
var bool: premium      = gpu /\ screen4k;
var bool: budget_heavy = price >= 1800;

constraint huub_facet([gpu, battery, screen4k, ssd2tb, cellular,
                       premium, budget_heavy]);

solve satisfy;
```

The `facet` subcommand reads the FlatZinc JSON that MiniZinc produces, exactly as the normal solve path does.
There are two ways to run it.

The simplest is the bundled `Huub Facet` solver configuration, which lets MiniZinc compile the model and hand it straight to `huub facet`.
This is ideal for the non-interactive modes below:

```sh
minizinc --solver huub-facet --list laptop_config.mzn
```

Alternatively — and necessarily for the interactive session, since MiniZinc does not forward a terminal to the solver — flatten the model to JSON once and run the `facet` subcommand on the result directly:

```sh
minizinc -c --solver huub --fzn-format json \
  --output-fzn-to-file laptop_config.fzn.json laptop_config.mzn
huub facet laptop_config.fzn.json   # then explore interactively
```

## Listing facets

The quickest way to see the current facets is the non-interactive `--list` mode, which computes the facets once and exits.
Use either invocation — the `Huub Facet` solver on the model, or the `facet` subcommand on the flattened file:

```sh
minizinc --solver huub-facet --list laptop_config.mzn
huub facet --list laptop_config.fzn.json
```

```text
Facets (7):
  [0] gpu
  [1] battery
  [2] screen4k
  [3] ssd2tb
  [4] cellular
  [5] premium
  [6] budget_heavy
%%%mzn-facets: [gpu, battery, screen4k, ssd2tb, cellular, premium, budget_heavy]
```

Every candidate is initially a facet: with 1200 of headroom, each option can independently be taken or left out.
The final `%%%mzn-facets` line is a machine-readable summary, analogous to the `%%%mzn-core` line that the solver emits for an unsatisfiable core, so the output is easy to consume from a script.

## Exploring interactively

Running `huub facet` without `--list` starts an interactive session.
The session keeps one solver instance, so learned clauses are reused across every step, and it caches the facets at each depth, so withdrawing a choice is instant.

The available commands are:

- `list` — show the current facets with their indices and labels.
- `weights [<index>...]` — weigh facets: how many facets asserting each one would remove, in *both* polarities (asserting it `true` versus `false`); see [Weighing facets](#weighing-facets). With no indices it weighs every current facet; given indices, it weighs only those (each must be a current facet). This is opt-in because it is much more expensive than `list`.
- `assert <index> [true|false]` — assert the chosen polarity of a candidate (the polarity defaults to `true`), then recompute. Only a *current* facet can be asserted, which is what guarantees the model stays satisfiable.
- `assert <chain> <= <n>` (or `>= <n>`) — bound a [facet chain](#softening-a-constraint-into-a-facet-chain)'s quantity, pinning it from one end. The threshold must be one that is currently a facet, which again keeps the model satisfiable.
- `drop <index>` (or `drop <chain>`) — drop an active assertion, *any* one, not only the most recent: the facet with that candidate index, or the bound on that chain. The drop is appended to the track rather than erasing the earlier step, and the facets are recomputed; dropping only removes a constraint, so the remaining assertions stay valid. This is the `drop(f)` step of the paper's tracks.
- `why` — explain the most recent step: for an assertion, the facets it removed, grouped by whether each became *cautious* (now true in every solution) or *non-brave* (now false in every solution); for a drop, the facets it reopened.
- `solution` (or `sol`) — print a representative solution consistent with the current assumptions; see [Showing a solution](#showing-a-solution).
- `withdraw` — undo the most recent step (an assertion or a drop), restoring the previous facets from the cache.
- `reset` — clear the whole assumption stack.
- `status` — show the assumption stack (the active assertions) and the current facet count, and once something has been dropped, the whole track.
- `help` — list the commands.
- `quit` — leave the session.

The worked example shows the contrast between a high-impact and a low-impact choice.
Asserting the 4K screen forces the discrete GPU and the large battery through the implication chain, which consumes 1950 of the budget and leaves only 50 — too little for any other option.
The configuration becomes the *unique* solution, so every other facet collapses at once:

```text
facet> assert 2 true
Asserted [2] screen4k = true: 0 facets remain (7 removed: 5 forced true, 2 forced false).
```

The summary also reports *why* each facet was removed: a facet leaves the set either because it became **cautious** (now true in every remaining solution — "forced true") or **non-brave** (now false in every remaining solution — "forced false").
Here five conditions are forced on by the choice and two are ruled out.

Withdrawing that choice and instead asserting the 2 TB SSD spends far less of the budget.
It only rules out the 4K screen (and therefore the premium bundle); the GPU, the battery, the modem, and the budget-heavy profile all remain open:

```text
facet> withdraw
facet> assert 3 true
Asserted [3] ssd2tb = true: 4 facets remain (3 removed: 1 forced true, 2 forced false).
facet> list
Facets (4):
  [0] gpu
  [1] battery
  [4] cellular
  [6] budget_heavy
%%%mzn-facets: [gpu, battery, cellular, budget_heavy]
```

The `why` command spells out that breakdown for the most recent assertion, naming the facets in each group:

```text
facet> why
Most recent assertion: [3] ssd2tb = true (3 facets removed).
  now forced true (cautious): [3] ssd2tb
  now forced false (non-brave): [2] screen4k, [5] premium
```

The difference between "7 facets removed" and "3 facets removed" is the "how much does this choice cost me" signal that makes the exploration useful.

## Showing a solution

Facets and weights describe *which choices remain*; sometimes you also want to see *a concrete configuration* that satisfies the choices you have made so far.
The `solution` command (or `sol`, or the non-interactive `--solution` flag) prints one:

```text
facet> assert 2 true
Asserted [2] screen4k = true: 0 facets remain (6 removed: 5 forced true, 1 forced false).
facet> solution
%%%mzn-sol-begin
gpu = true;
battery = true;
screen4k = true;
ssd2tb = false;
cellular = false;
----------
%%%mzn-sol-end
```

It re-solves under the current assumptions — always feasible, since every asserted facet is brave — and prints the model's output variables.
The `%%%mzn-sol-begin`/`%%%mzn-sol-end` markers let a MiniZinc frontend driving the tool render the enclosed assignment through the model's output section, exactly as it would for an ordinary solution.

The solution is *a* configuration consistent with your assertions, not a canonical one: it is whatever the solver finds.
When the assertions pin the model down to a single solution — as asserting the 4K screen does here — that one solution is all there is; otherwise you get one representative of the remaining solution space.

## Weighing facets

`assert` reports how many facets a choice removed *after* you commit to it.
The **weight** of a facet answers the same question *before* you choose: it is how many facets asserting that facet would remove, `|facets now| − |facets after asserting it|`.
A weight is always at least one, because asserting a facet always removes at least that facet itself, and a high weight marks a choice that collapses many others at once.

Each facet is weighed in *both* polarities, because asserting a facet and asserting its negation can remove very different amounts of freedom.

Weighing is opt-in because it is expensive: it asks a question per pair of facets, so it is quadratic in the facet set where `list` computes the facets just once.
Reach for it when you want to compare choices, not on every step.
Huub shares the work across the whole set rather than weighing each facet from scratch — see [How weighing is made affordable](#how-weighing-is-made-affordable) below — which cuts the probes it needs several-fold, but the quadratic shape remains.

The non-interactive `--weights` flag weighs every facet, prints them sorted with the most restrictive (by its `true` polarity) first, and exits:

```sh
huub facet --weights laptop_config.fzn.json
```

```text
Facet weights (7 facets, up to 98 probes; weight = facets removed):
  true  false  facet
     7      2  [2] screen4k
     7      2  [5] premium
     4      1  [4] cellular
     4      3  [6] budget_heavy
     3      1  [3] ssd2tb
     2      4  [0] gpu
     1      5  [1] battery
%%%mzn-facet-weights: [screen4k=7/2, premium=7/2, cellular=4/1, budget_heavy=4/3, ssd2tb=3/1, gpu=2/4, battery=1/5]
```

The interactive `weights` command does the same for the current stack depth.
The two columns are the facets removed by asserting the candidate `true` and `false` respectively.
Asserting the 4K screen `true` forces the whole configuration (weight 7), but asserting it `false` only rules out the premium bundle (weight 2).
The large battery is the mirror image: asserting it `true` rules out nothing else (weight 1), but asserting it `false` cascades through the implication chain — no battery means no GPU, hence no 4K screen, no premium bundle, and too little spent to be budget-heavy (weight 5).

### Weighing only a few candidates

Weighing all of a large facet set is expensive.
When you are only deciding between a handful of candidates, weigh just those: it is linear in the number you ask for rather than quadratic in the whole set.
In the REPL, pass the candidate indices to the `weights` command; non-interactively, use the repeatable `--weigh LABEL` option:

```sh
huub facet --weigh gpu --weigh ssd2tb laptop_config.fzn.json
```

```text
Facet weights (2 facets, up to 28 probes; weight = facets removed):
  true  false  facet
     3      1  [3] ssd2tb
     2      4  [0] gpu
%%%mzn-facet-weights: [ssd2tb=3/1, gpu=2/4]
```

Each candidate you name must be a current facet, the same requirement as `assert`.
This is the same contrast as before, but now you can see it *without* having to assert and withdraw each candidate in turn.
The GPU again shows the asymmetry: weight 2 asserted `true`, but weight 4 asserted `false`.

If the probes behind a weight are cut short by `--time-limit`, the weight is reported as `?` rather than guessed, the same honesty as an undetermined class.
The machine-readable `%%%mzn-facet-weights` line mirrors `%%%mzn-facets`, pairing each facet label with its two weights as `true/false` (either of which may be `?`).

### How weighing is made affordable

Whether a facet survives the assertion of another one is a question about a *pair* of choices: the candidate `c` is still open after asserting `f` exactly when `f` can hold together with `c` in one solution and with `not c` in another, and is forced — removed — otherwise.
So a weight never needs the facets recomputed from scratch; it only needs to know which pairs of choices are compatible.

Huub therefore weighs the whole set from one shared record of that compatibility relation.
Two things make it fill quickly.
Compatibility is symmetric, so a question answered while weighing one facet is already answered for the other.
And every solution the solver finds along the way assigns *every* candidate at once, which witnesses a whole group of mutually compatible choices in a single solve — so most pairs are settled without ever being asked about directly, and only the genuinely incompatible ones cost a solve of their own.
The two polarities of a facet read the same record, and so does every other facet, which is why weighing an entire set costs far less than weighing each of its facets in turn.

The weights are the same either way — this is purely an accelerator, and the alternative is still available as `--weigh-method recompute` for comparison — but on real models it cuts the number of solves by roughly three- to sevenfold.
The remaining cost is the price of each individual solve, which is a property of the model rather than of weighing.

## Softening a constraint into a facet chain

A Boolean facet candidate asks a yes/no question. But some of the most useful questions are quantitative: not *is `all_different(x)` satisfied?* — in a tight model it may be impossible — but *how far is it from being satisfiable, and how much would I have to relax it before the relaxation becomes a real fork in the search space?*

The way to ask this is to replace the hard constraint with a **soft** one: an integer *violation* measure that is `0` when the constraint holds and grows as it is broken. For `all_different`, a natural measure is the number of colliding pairs:

```mzn
function var int: soft_alldiff(array[int] of var int: x) =
    sum (i, j in index_set(x) where i < j) (bool2int(x[i] = x[j]));
```

Each threshold `viol <= i` is then a facet candidate, and together they form a **chain**: `viol <= i` implies `viol <= i+1` in every solution. The `::facet` annotation on an integer variable sets this up for you:

```mzn
array[1..3] of var 1..2: x;
var 0..3: viol ::facet = soft_alldiff(x);
```

Two things to note about the declaration:

- The annotation goes on the **variable name**, before the `=`, like any declaration annotation — `var 0..3: viol ::facet = …`, not `… = soft_alldiff(x) ::facet`.
- The variable needs a **finite domain** (`var 0..3:`, not bare `var int:`): its bounds `lb(viol)..ub(viol)` are the interval Huub searches, so they must be finite. (Under the hood, `::facet` on an integer lowers to a `huub_facet_chain` predicate; you can also write that call directly if you prefer.) The domain may be **wide** — nothing is materialised per value, so `var 0..1000000: cost ::facet` is as cheap as a small one.

Huub does not probe every threshold. The whole chain's facet structure is fixed by the **reachable range** `[vmin, vmax]` of the quantity — the threshold `viol <= i` is a facet exactly when `vmin ≤ i ≤ vmax − 1` — so two binary searches, one for each endpoint, pin it in a logarithmic number of probes, however wide the domain. Each search assumes a bound `viol <= i` directly, minting the solver's own order-encoding literal for it on demand (the same mechanism that bounds an objective in branch-and-bound), and reads `viol`'s value from each witness to leap toward the answer.

`list` reports a chain by its range and the band of thresholds that are facets:

```
$ huub facet --list soft_alldiff.fzn.json
Facets (0):
%%%mzn-facets: []
Facet chains (1):
  viol: brave range [1, 3], facets viol <= 1 .. viol <= 2 (2 facets)
%%%mzn-facet-chains: [viol=1..2]
```

Read this off directly: three variables over two values cannot all differ, so at least one pair always collides (`vmin = 1`) and all three can coincide (`vmax = 3`). The hard `all_different` (`viol <= 0`) is therefore not even feasible — you must allow **one** collision before the threshold becomes reachable — and `viol <= 1` and `viol <= 2` are the facets: the genuine forks in the remaining space. The machine-readable `%%%mzn-facet-chains` line gives each chain as `label=lo..hi` (or `label=det` when the quantity is determined to a single value, `label=?` when a probe was interrupted).

You explore a chain by **bounding** it, pinning the quantity from either end:

```
facet> assert viol <= 2
Asserted viol <= 2: determined (= 1), no facets.
```

Asserting `viol <= 2` here collapses the quantity to a single value, because `viol` is reachable only at 1 or 3 — equality is transitive, so two colliding pairs force a third, and `viol = 2` never occurs. The engine handles such gaps correctly: a threshold is a facet whenever *some* solution falls on each side of it, whether or not the values in between are reachable. Pinning the other end with `assert viol >= 2` instead lifts the lower bound. As with facet assertions, only a threshold that is currently a facet may be asserted, and withdrawing restores the previous band from the cache.

## Preset assertions

You can apply assertions up front with the repeatable `--assert` option, by label.
`--assert LABEL` asserts the candidate true, and `--assert LABEL=false` asserts it false.
This works in both modes, and is handy for scripting a particular starting point:

```sh
huub facet --list --assert screen4k=true laptop_config.fzn.json
```

```text
Asserted screen4k = true: 0 facets remain (7 removed).
Facets (0):
%%%mzn-facets: []
```

Each preset must be a facet at the point it is applied, for the same safety reason as the interactive `assert`.
A chain bound can be preset the same way, by writing it as the comparison: `--assert "viol<=2"` (or `viol>=2`).

## Limits and undecided candidates

A facet computation can be bounded with `--time-limit`.
If a probe is interrupted before it finishes, the candidate it was testing is reported honestly as *undetermined* rather than guessed to be a facet or forced.
With no limit, the classification is complete: every candidate is decided as a facet, forced true, or forced false.

### Partial answers from an interrupted chain

A chain does not fall back to "undetermined" as bluntly.
Because [resolving a chain](#softening-a-constraint-into-a-facet-chain) is two binary searches, each one always holds a *bracket* on the endpoint it is converging to, and an interrupted search reports that bracket instead of discarding it:

```
$ huub facet curriculum.fzn.json --list --time-limit 1s
spread: brave range [0..2, 5..101] (partial: interrupted), at least spread <= 2 .. spread <= 4 are facets
%%%mzn-facet-chains: [spread=2..4?]
```

Read this as: the smallest reachable value lies somewhere in `0..2`, the largest in `5..101`, and the thresholds `spread <= 2` through `spread <= 4` are *already proven* to be facets.
Every part of that is sound — the exact resolution of the same model gives the range `[2, 75]` and the band `spread <= 2 .. spread <= 74`, which the partial answer brackets correctly.
The trailing `?` in the machine-readable line marks the band as partial; a bare `?` means the budget ran out before anything was established.

This matters because a chain's endpoints are *optimisation* questions — `vmin` is the best achievable value of the quantity — so they can be far more expensive than Boolean candidates.
A time limit turns a chain from all-or-nothing into an anytime computation.

Note that the limit is a single budget shared by the whole computation, not a per-chain one: an expensive first chain can consume it and leave later chains with nothing.
Order the chains you care about most first, or give each its own run.

## Statistics

Passing `--statistics` reports what each facet operation cost, as MiniZinc statistics blocks:

```
$ huub facet laptop.fzn.json --list --statistics
%%%mzn-stat: blockType="facetInit"
%%%mzn-stat: facetProbes=2
%%%mzn-stat: facetTime=0.001076
%%%mzn-stat: facetConflicts=15
%%%mzn-stat: facetPropagations=3208
%%%mzn-stat: facetCandidates=7
%%%mzn-stat: facetChains=0
%%%mzn-stat: facetCount=7
%%%mzn-stat: facetChainProbes=0
%%%mzn-stat: facetChainTime=0.0
%%%mzn-stat-end
```

A *probe* is one call to the underlying solver — the unit of work every facet operation is built from, and a deterministic cost measure that (unlike time) does not vary between runs.
`facetConflicts` and `facetPropagations` are deltas taken across the operation, so they attribute search effort to the operation that caused it.

Three block types are emitted:

- `facetInit` — the initial classification, including the first resolution of every chain. Paid once.
- `facetStep` — a navigation step (`assert`), reported after each one. This is the latency that decides whether exploration feels interactive; it also carries `facetStackDepth` and the running `facetSteps`.
- `facetWeigh` — a `weights` call, the most expensive operation.

In the interactive session a block follows each command that solves.
Commands that do not solve — `list`, `status`, `why`, and `withdraw` (a cache pop) — report nothing, which is itself informative: withdrawing an assertion costs no search at all.

## Using the engine from Rust

The classification itself is available as a small, reusable library in the `huub::facet` module, independent of the FlatZinc front-end.
You provide a slice of [`Candidate`](https://docs.rs/huub/latest/huub/facet/struct.Candidate.html)s and a base set of asserted literals, and it returns a report classifying each candidate:

```rust
# extern crate huub;
# use huub::{
# 	facet::{compute_facets, Candidate},
# 	model::Model,
# 	solver::Solver,
# };
# let mut model = Model::default();
# let gpu = model.new_bool_decision();
# let battery = model.new_bool_decision();
# let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
let candidates = vec![
	Candidate { label: "gpu".to_owned(), view: map.get(&mut solver, gpu) },
	Candidate { label: "battery".to_owned(), view: map.get(&mut solver, battery) },
];

// Classify every candidate under the empty assumption set.
let report = compute_facets(&mut solver, &candidates, &[]);
for &i in &report.facets {
	println!("facet: {}", candidates[i].label);
}
```

For the first, full classification of a large candidate set, [`compute_facets_bundled`](https://docs.rs/huub/latest/huub/facet/fn.compute_facets_bundled.html) is a faster, result-identical alternative to `compute_facets`.
It assumes the *unseen* polarity of many candidates at once: a satisfiable bundle confirms them all as facets in a single probe, while an unsatisfiable one is split on the solver's failed-assumption core to localize the few forced candidates.
It reaches exactly the same report — only the number of probes differs — so it is purely an accelerator, and the `facet` subcommand uses it for the initial listing.
It pays off when facets dominate the candidate set; the interactive `assert` step below stays per-candidate, because the small, often-collapsing facet sets it works on favour individual probes.

After asserting a facet, [`recompute_facets`](https://docs.rs/huub/latest/huub/facet/fn.recompute_facets.html) reuses the previous report and, by monotonicity, only re-examines the candidates that were facets before — far fewer probes than a full recomputation.

The weights are exposed as [`weigh_facets_together`](https://docs.rs/huub/latest/huub/facet/fn.weigh_facets_together.html), which takes a report and returns both polarities' [`Weight`](https://docs.rs/huub/latest/huub/facet/enum.Weight.html) for each facet it is asked about, derived from one shared co-occurrence relation.
This is what the `weights` command uses, and what makes weighing a whole set affordable: a probe answered for one facet counts for every other facet, and for both polarities, instead of being thrown away with each recomputation.

For weighing a single facet in isolation there is [`weigh_facet`](https://docs.rs/huub/latest/huub/facet/fn.weigh_facet.html), and [`weigh_facets`](https://docs.rs/huub/latest/huub/facet/fn.weigh_facets.html) for a whole report; both take a `value: bool` selecting the polarity — `true` for asserting the facet, `false` for asserting its negation — and each weight is a phase-biased recomputation of the facet set under that assertion.
They report the same weights as the shared relation does, so they double as its reference implementation; [`WeighMethod`](https://docs.rs/huub/latest/huub/facet/enum.WeighMethod.html) selects which a [`Session`](https://docs.rs/huub/latest/huub/facet/struct.Session.html) uses.
All of them are kept separate from [`compute_facets`](https://docs.rs/huub/latest/huub/facet/fn.compute_facets.html) precisely so that the common case stays cheap and only callers that want weights pay for them.

A facet chain is resolved with [`resolve_chain`](https://docs.rs/huub/latest/huub/facet/fn.resolve_chain.html), which takes a [`Chain`](https://docs.rs/huub/latest/huub/facet/struct.Chain.html) — a label and the integer quantity together with the `[lb, ub]` that bounds the search — and returns a [`ChainReport`](https://docs.rs/huub/latest/huub/facet/struct.ChainReport.html) with the reachable range and the facet band.
Its two binary searches assume the bound `q <= t` for each probed threshold, minting the order-encoding literal on demand and reading `q`'s value from each witness; nothing is materialised, so a chain over a wide domain costs only a few dozen probes.
