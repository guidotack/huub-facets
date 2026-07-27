# Vehicle routing: exploring solution characteristics with facets

A constraint model usually answers *one* question — "give me **a** plan" or "give me **the
cheapest** plan". But a planner rarely wants a single number; they want to understand the
*shape* of the possibilities: **Can I get away with two vans instead of three? Must these two
customers ride together? If I insist on a morning delivery, what does it cost me?**

This example uses Huub's **facet exploration** to answer exactly those questions on a small
Vehicle Routing Problem (VRP). A *facet* is a **brave, non-cautious** consequence of the model:
a yes/no characteristic of a solution that is **true in some solution and false in some other** —
a genuine *fork* in the solution space. The `huub facet` tool computes all the facets, lets you
assert one (or its negation), and recomputes which other characteristics are still open, which
have become forced, and what it does to the quantities you care about.

## The problem

Six customers must be served from a single depot by three vans. The model
([`vrp.mzn`](./vrp.mzn), instance [`vrp_data.dzn`](./vrp_data.dzn)) is a textbook **CVRPTW with a
synchronisation request**:

- **Capacities.** Vans 1 and 2 are big (capacity 12 and 11); van 3 is small (capacity 5).
  Customer 6 is heavy (demand 8) — it fits only on van 1 or 2. Total demand is 22, so a
  two-van plan is *possible* (12 + 11 ≥ 22) but tight.
- **Time windows.** Each customer has a `[earliest, latest]` service window; customer 2 must be
  served early (`[5, 30]`), customer 5 later (`[20, 80]`).
- **Synchronisation.** Customers 2 and 5 are the two ends of one parcel: the **same van** must
  serve both, and it must visit **2 before 5**.

Routing is the classic *giant-tour* formulation — one Hamiltonian `circuit` over the customers
plus one depot copy per van — so a van's route is the stretch of tour between two depot copies.
Time and load accumulate along the tour and reset at each depot. This has **many** feasible
solutions; that is the point.

## The characteristics we explore

The bottom of `vrp.mzn` declares eight Boolean *characteristics* (collected with the `huub_facet`
predicate so they survive flattening) and two integer *quantities* (annotated `::facet`, which
explores their threshold ladder):

| candidate | meaning |
|---|---|
| `use_v3` | the small van is used at all |
| `same_14` | customers 1 and 4 share a van |
| `same_36` | customers 3 and 6 share a van |
| `same_25` | the parcel's two ends share a van |
| `heavy_by_v1` | the heavy customer 6 rides on van 1 |
| `cross_16` | customers 1 and 6 are kept on **different** vans |
| `early_5` | customer 5 is served before midday |
| `first_2` | the pickup (customer 2) is a route's first stop |
| `total_distance` *(quantity)* | total Manhattan travel distance |
| `vehicles_used` *(quantity)* | number of vans that leave the depot |

## Running it

Build the solver and flatten the model to the JSON FlatZinc that `huub facet` consumes (run from
the repository root; `minizinc` is the MiniZinc ≥ 2.9.7 compiler):

```sh
cargo build --release --bin huub

minizinc -c --solver mzn-fzn -Gshare/minizinc/huub \
  --fzn-format json --output-fzn-to-file vrp.fzn.json \
  examples/vrp-facets/vrp.mzn examples/vrp-facets/vrp_data.dzn

target/release/huub facet vrp.fzn.json        # interactive REPL
```

> Flattening prints two harmless warnings — `ignore unsupported constraint annotation
> annotation=facet constraint=int_lin_eq` — the cosmetic leftover of the `::facet` annotation on
> the two quantity variables. They are omitted from the transcripts below.
>
> With MiniZinc ≥ 2.9.8 and Huub's `huub-facet` solver configuration installed you can skip the
> manual flatten and run the REPL directly: `minizinc --solver huub-facet examples/vrp-facets/vrp.mzn
> examples/vrp-facets/vrp_data.dzn`.

## 1. What can vary, and what can't

```
$ target/release/huub facet --list vrp.fzn.json
Facets (7):
  [0] use_v3
  [1] same_14
  [2] same_36
  [4] heavy_by_v1
  [5] cross_16
  [6] early_5
  [7] first_2
%%%mzn-facets: [use_v3, same_14, same_36, heavy_by_v1, cross_16, early_5, first_2]
Facet chains (2):
  total_distance: brave range [42, 84], facets total_distance <= 42 .. total_distance <= 83 (42 facets)
  vehicles_used: brave range [2, 3], facets vehicles_used <= 2 .. vehicles_used <= 2 (1 facets)
```

Seven of the eight Boolean characteristics are genuine forks — each is achievable **and**
deniable. Two readings already pay off before we assert anything:

- **`same_25` is missing** (it is candidate `[3]`). It is *not* a facet because the
  synchronisation constraint makes it **always true** — the parcel's two ends *always* share a
  van. A cautious consequence like this is exactly what facet exploration filters out: it is not a
  decision you get to make.
- **`vehicles_used` ranges over `[2, 3]`** — the fleet size is a real choice: some plans use two
  vans, some use all three. And **`total_distance` can be anything from 42 to 84** — a wide band
  of efficiency is available.

## 2. Which characteristics dominate

Not all forks are equal. `weights` measures, for each characteristic, **how many other facets
asserting it would remove** — in both polarities (asserting it *true* vs *false*):

```
facet> weights
Facet weights (7 facets, up to 98 probes; weight = facets removed):
  true  false  facet
     3      1  [2] same_36
     2      1  [1] same_14
     1      1  [0] use_v3
     1      2  [4] heavy_by_v1
     1      3  [5] cross_16
     1      1  [6] early_5
     1      1  [7] first_2
```

`same_36` is the **dominant knob**: insisting that customers 3 and 6 share a van (`true`) collapses
three other characteristics. Note the **asymmetry**: `cross_16` barely matters asserted true
(weight 1), but asserting it *false* — forcing customers 1 and 6 *together* — removes three
facets. The biggest levers are not symmetric, and the table tells you which direction bites.

## 3. Carving out a region

Asserting a facet pins it and recomputes everything under that assumption. `why` then explains
what the assertion did to the rest.

**Assert the dominant knob (`same_36`, candidate 2):**

```
facet> assert 2
Asserted [2] same_36 = true: 4 facets remain (3 removed: 3 forced true).
facet> why
Most recent assertion: [2] same_36 = true (3 facets removed).
  now forced true (cautious): [2] same_36, [4] heavy_by_v1, [5] cross_16
```

A clean logical cascade falls out, and the tool *explains* it: customers 3 (demand 4) and 6
(demand 8) together weigh 12, which exactly fills van 1 — the only van big enough. So **the shared
van must be van 1** (`heavy_by_v1` forced true) and **customer 1 can no longer join them**
(`cross_16` forced true). One asserted characteristic determined two others.

**Now the other polarity — force customers 1 and 6 *together* (`cross_16 = false`):**

```
facet> assert 5 false
Asserted [5] cross_16 = false: 4 facets remain (3 removed: 3 forced false).
facet> why
Most recent assertion: [5] cross_16 = false (3 facets removed).
  now forced false (non-brave): [1] same_14, [2] same_36, [5] cross_16
```

The mirror image: putting customers 1 and 6 on one van (3 + 8 = 11) leaves no room, so `same_14`
and `same_36` become **impossible** (forced false). The weights table predicted both cascades —
this is what "`same_36` = 3/1" and "`cross_16` = 1/3" *mean*.

## 4. What a characteristic costs

The `total_distance` band quantifies the price of a characteristic. Compare the band before and
after each assertion above:

| assumption | distance band | reading |
|---|---|---|
| *(none)* | 42 .. 84 | full freedom |
| `same_36 = true` | 42 .. 62 | grouping 3 & 6 caps the *worst* plans |
| `cross_16 = false` | **58** .. 80 | splitting 1 & 6 onto far routes raises the *cheapest* plan from 42 to 58 |

Forcing the two distant customers (1 in the north, 6 in the south-west) onto one van costs **at
least 16 units of distance** — a number you read straight off the band, without running a separate
optimisation.

Run it the other way — **insist on a cheap plan** and watch the structure freeze:

```
facet> assert total_distance <= 46
Asserted total_distance <= 46: brave range [42, 46], facets total_distance <= 42 .. total_distance <= 45 (4 facets).
facet> why
Most recent assertion: total_distance <= 46 (5 facets removed).
  now forced true (cautious): [1] same_14, [2] same_36, [4] heavy_by_v1, [5] cross_16
  now forced false (non-brave): [0] use_v3
facet> list
Facets (2):
  [6] early_5
  [7] first_2
%%%mzn-facets: [early_5, first_2]
Facet chains (2):
  total_distance: brave range [42, 46], facets total_distance <= 42 .. total_distance <= 45 (4 facets)
  vehicles_used: determined (= 2), no facets
```

Demanding a near-optimal plan **collapses almost every structural choice at once**: the small van
must stay home (`vehicles_used` is now *determined* at 2), and the entire packing is fixed
(`same_14`, `same_36`, `heavy_by_v1`, `cross_16` all forced). Only the *timing* characteristics
(`early_5`, `first_2`) remain free. **Cheap solutions are rigid** — and facets show you precisely
how rigid, and along which dimensions you still have a choice.

## 5. A concrete plan

At any point, `solution` prints a representative plan honouring the current assumptions (here,
under `total_distance <= 46`):

```
facet> solution
%%%mzn-sol-begin
succ = [4,5,6,2,9,8,3,1,7];
veh = [2,2,1,2,2,1,1,2,3];
arr = [10,26,42,17,34,54,0,0,0];
load = [3,8,4,6,10,12,0,0,0];
%%%mzn-sol-end
```

Reading `veh` (nodes 7–9 are the vans' depot copies): **van 1** serves customers 3 and 6, **van 2**
serves 1, 4, 2, 5 (with 2 before 5, as the parcel requires), and **van 3 stays idle** — total
distance 46, two vans, exactly the rigid structure the facets promised.

## Takeaways

- **Facets turn one model into a map.** Instead of a single solution, you get the catalogue of
  characteristics that genuinely *can* vary — and the cautious consequences (like `same_25`) are
  filtered out automatically.
- **Weights rank your levers.** They tell you which characteristics dominate the solution space,
  and the true/false asymmetry tells you *which way* each one bites.
- **Asserting carves out regions interactively.** Each assumption recomputes what is still open and
  *explains* (via `why`) what became forced — letting a planner reason about combinations of
  requirements without re-modelling.
- **Quantity chains price your choices.** The `total_distance` and `vehicles_used` bands put a
  number on what each characteristic costs in efficiency or fleet size.

This is the argument for facets: on a real model with many solutions, the interesting questions are
about the *characteristics* of solutions and how they trade off — and facet exploration answers
them directly.

## Web-demo assets

This instance also backs the browser-based facet demo (`docs/design/facet-web-demo.md`), which runs
Huub compiled to WebAssembly (`crates/huub-wasm`) against precompiled static assets. Regenerate them
from the model with:

```sh
examples/vrp-facets/build-assets.sh        # needs `minizinc` (with Gecode) on PATH
```

It writes two files next to the model:

- **`vrp.fzn.json`** — the model flattened to Huub's JSON FlatZinc; this is what the wasm engine
  loads (`huub_init`). It is also copied to `crates/huub-wasm/tests/vrp.fzn.json` as the bindings'
  test fixture.
- **`vrp.geom.json`** — the instance *geometry*: depot/customer coordinates, demands, service times,
  time windows, capacities, the request pair, the drawing bounds, and the human-readable
  facet/chain labels. Flattening folds these into the `dist` matrix and the reified constraints, so
  they do not survive as named outputs — `vrp_geom.mzn` re-reads `vrp_data.dzn` and emits them. The
  solver returns only the *decision* arrays (`succ`/`veh`/`arr`/`load`); the sidecar supplies the
  *fixed* layout to render them. Its node ids are 1-based and match those arrays' indices (ids
  `1..N` are customers, `N+1..N+K` the per-vehicle depot copies).
