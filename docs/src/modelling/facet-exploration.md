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
The predicate lives in Huub's experimental MiniZinc library, in `fzn_facet.mzn`.
Include it, and make sure the experimental facet directory is on MiniZinc's include path, then list your candidates:

```mzn
include "fzn_facet.mzn";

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

Using a predicate, rather than an annotation on each variable, is deliberate.
A Boolean variable that is only declared to track a condition is "write-only", and MiniZinc's flattening would eliminate it or inline its definition, taking any annotation with it.
Passing the conditions through a `huub_facet` constraint keeps them alive as real, named Boolean variables.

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
include "fzn_facet.mzn";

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
Flatten the model to JSON, keeping the experimental facet directory on the include path:

```sh
minizinc -c --solver huub -I <huub-share>/minizinc/huub/experimental/facet \
  --fzn-format json --output-fzn-to-file laptop_config.fzn.json laptop_config.mzn
```

## Listing facets

The quickest way to see the current facets is the non-interactive `--list` mode, which computes the facets once and exits:

```sh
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
- `assert <index> [true|false]` — assert the chosen polarity of a candidate (the polarity defaults to `true`), then recompute. Only a *current* facet can be asserted, which is what guarantees the model stays satisfiable.
- `withdraw` — undo the most recent assertion, restoring the previous facets from the cache.
- `reset` — clear the whole assumption stack.
- `status` — show the assumption stack and the current facet count.
- `help` — list the commands.
- `quit` — leave the session.

The worked example shows the contrast between a high-impact and a low-impact choice.
Asserting the 4K screen forces the discrete GPU and the large battery through the implication chain, which consumes 1950 of the budget and leaves only 50 — too little for any other option.
The configuration becomes the *unique* solution, so every other facet collapses at once:

```text
facet> assert 2 true
Asserted [2] screen4k = true: 0 facets remain (7 removed).
```

Withdrawing that choice and instead asserting the 2 TB SSD spends far less of the budget.
It only rules out the 4K screen (and therefore the premium bundle); the GPU, the battery, the modem, and the budget-heavy profile all remain open:

```text
facet> withdraw
facet> assert 3 true
Asserted [3] ssd2tb = true: 4 facets remain (3 removed).
facet> list
Facets (4):
  [0] gpu
  [1] battery
  [4] cellular
  [6] budget_heavy
%%%mzn-facets: [gpu, battery, cellular, budget_heavy]
```

The difference between "7 facets removed" and "3 facets removed" is the "how much does this choice cost me" signal that makes the exploration useful.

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

## Limits and undecided candidates

A facet computation can be bounded with `--time-limit`.
If a probe is interrupted before it finishes, the candidate it was testing is reported honestly as *undetermined* rather than guessed to be a facet or forced.
With no limit, the classification is complete: every candidate is decided as a facet, forced true, or forced false.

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

After asserting a facet, [`recompute_facets`](https://docs.rs/huub/latest/huub/facet/fn.recompute_facets.html) reuses the previous report and, by monotonicity, only re-examines the candidates that were facets before — far fewer probes than a full recomputation.
