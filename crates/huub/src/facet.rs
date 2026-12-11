//! Facet extraction over the solver's assumption interface.
//!
//! A *facet* of a model `M` under a set of base assumptions `A` is a Boolean
//! literal that is true in some solution of `M ∧ A` and false in some other —
//! a *brave*, non-*cautious* consequence. Facets are the choices that genuinely
//! still matter: asserting one (or its negation) shrinks the solution space
//! without ever closing it, which is what makes them the basis for interactive
//! search-space exploration.
//!
//! This module classifies a list of [`Candidate`] literals under a base `A`
//! into [`Class`]es using only the public solver surface
//! ([`Solver::solve_assuming`](crate::solver::Solver::solve_assuming)); it adds
//! no clauses and relies only on temporary assumptions, so every probe runs
//! against the unmodified model plus the current base and withdrawal needs no
//! rollback.
//!
//! # Relation to the paper
//!
//! This module implements the facet machinery of *Faceted Navigation for
//! Constraint Programming*. Every item that realises a numbered definition,
//! theorem or algorithm of that paper names it, so each step can be traced back
//! to where it comes from. The shared vocabulary:
//!
//! - A *candidate* is the decision variable `x^b_c` of a reified soft
//!   constraint. [`Candidate::view`] is that variable; it must be *fully*
//!   reified for the facet test to be sound (see below).
//! - A *probe* is one call to the paper's oracle `Solve(I ∪ {ℓ})`:
//!   [`Solver::solve_assuming`](crate::solver::Solver::solve_assuming) under
//!   the current base plus the literals under test. Probes, not seconds, are
//!   the cost measure the paper's algorithms count ([`FacetReport::probes`]).
//! - *Harvesting* (`Harvest` in Alg. 1) is recorded per candidate as the
//!   polarities witnessed so far, and is what keeps the probe count well below
//!   one probe per candidate.
//! - Brave and cautious consequences `BC(I)` and `CC(I)` (Def. 4) appear as
//!   [`Class`]: a candidate in `BC(I) \ CC(I)` is [`Class::Facet`], one in
//!   `CC(I)` is [`Class::ForcedTrue`], and one whose negation is in `CC(I)` is
//!   [`Class::ForcedFalse`].
//! - One [`Class::Facet`] candidate accounts for both an inclusive facet in
//!   `F⁺(I)` and its exclusive counterpart in `F⁻(I)`, so
//!   [`facets`](FacetReport::facets) enumerates `F⁺(I)`, and the paper's
//!   `|F(I)|` is twice its length. That factor two carries into [`Weight`].
//! - Tracks and redirections (§"Facets for CSPs") are the assumption stack of a
//!   [`Session`], which is also where Thm. 7 is put to work: asserting a facet
//!   is guaranteed to leave the instance satisfiable, so [`Session::assert`]
//!   needs no satisfiability check of its own.
//!
//! The three algorithms are [`compute_facets`] (Alg. 1 `ComputeFacets`),
//! [`weigh_facets_together`] (Alg. 2 `WeightFacets`) and [`resolve_chain`]
//! (Alg. 3 `IntervalMin`, run twice — once per endpoint).
//!
//! Four things here go beyond the paper, each flagged where it appears: bundled
//! probing, phase-biased weighing, monotone chains as an incremental structure
//! rather than a one-shot computation, and reporting partial answers under a
//! time limit ([`Class::Undetermined`], [`Weight::Unknown`],
//! [`ChainReport::certain_band`]) where the paper assumes a complete oracle.
//! None of them changes *what* is reported — only how many probes it takes, or
//! how an interrupted run degrades.
//!
//! # The identity that makes it cheap
//!
//! A literal `x` is *not cautious* under `A` exactly when `¬x` is brave, so
//!
//! ```text
//! x is a facet under A  ⟺  x is brave under A  AND  ¬x is brave under A
//! ```
//!
//! i.e. a literal is a facet iff *both* of its polarities are reachable.
//! Because every solution returned by the oracle assigns a value to every
//! candidate, a single witness classifies many candidates as brave in whichever
//! polarity they took, and a candidate is confirmed a facet the moment it has
//! been witnessed both true and false. Only candidates seen one way so far need
//! a targeted opposite-polarity probe. This *model harvesting* is what keeps
//! the number of probes far below one-per-candidate in practice.
//!
//! Candidates must be **fully reified** (`b <-> C`): assuming `b` forces `C`
//! and assuming `¬b` forces `¬C`, so the single Boolean view `b` faithfully
//! tracks the underlying constraint in both directions. The FlatZinc front-end
//! guarantees this for `huub_facet` candidates (see the `huub_facet`
//! predicate).
//!
//! # Monotonicity
//!
//! Adding an assumption shrinks the solution set, so brave shrinks and cautious
//! grows: `facets(A ∪ {f}) ⊆ facets(A)`. After asserting a facet `f`, only the
//! previous facet set can still contain facets, so [`recompute_facets`]
//! re-examines a strictly smaller candidate set than [`compute_facets`].
//!
//! # Bundled probing
//!
//! *Beyond the paper.* Alg. 1 resolves the one-sided candidates one probe at a
//! time. That is not the only option. [`compute_facets_bundled`] instead
//! assumes the *unseen* polarity of many candidates at once: if that bundle is
//! satisfiable, the witness flips every candidate in it, confirming them all as
//! facets in a single probe; if it is unsatisfiable, the solver's
//! failed-assumption core points at the candidates responsible, and the engine
//! splits on it to localize the forced ones. The classification it produces is
//! identical to [`compute_facets`] — satisfiability does not depend on how the
//! question is asked — so bundling is purely an accelerator: it tends to use
//! far fewer probes when facets dominate the candidate set, at the cost of
//! extra probes when many candidates are forced and the bundle has to be split
//! apart. The core is only ever used to *guide* the split, never to decide a
//! class: every forced verdict rests on a probe that proved the unseen polarity
//! unreachable, so a non-minimal core (which CaDiCaL does not promise to avoid)
//! can only cost probes, never correctness.
//!
//! # Phase-biased weighing
//!
//! *Beyond the paper.* Bundling does not generalize to facet *weighing*.
//! Weighing recomputes the
//! facet set once per facet, per polarity ([`weigh_facet`]), and the
//! post-assertion set of a low-weight facet stays large — so a bundled
//! recompute would fold its many unseen polarities into one probe that, on a
//! real model, is far harder to solve than the cheap single-assumption probes
//! it replaces.
//!
//! Instead the weigh recompute keeps per-candidate probing but *biases the
//! solver's phase*: before each probe it suggests, for every still-one-sided
//! candidate, the polarity it has not yet been witnessed in. The probe still
//! assumes only its own target literal, so it stays a cheap single-assumption
//! solve; the bias merely steers the witness to flip the *other* one-sided
//! candidates too, so one witness harvests many at once and the loop needs far
//! fewer probes. A phase suggestion is a heuristic hint, never a constraint, so
//! the classification — and therefore every weight — is identical to plain
//! per-candidate probing; only the probe count drops. The interactive `assert`
//! recompute ([`recompute_facets`]) stays plain per-candidate, where the small,
//! often-collapsing facet set leaves little to gain.
//!
//! # Weighing by co-occurrence
//!
//! This is Alg. 2 `WeightFacets`, and the paper's reasoning for it applies
//! verbatim: biasing the phases makes each recomputation cheaper, but there are
//! still `2|F|` of them and they share nothing. The deeper observation is that
//! a weight is a *pairwise* property: writing `compat(x, y)` for "`A ∪ {x, y}`
//! is satisfiable", a candidate `c` survives the assertion of `ℓ` exactly when
//! both `compat(ℓ, c)` and `compat(ℓ, ¬c)` hold, and is removed — forced to a
//! single value — otherwise. So
//!
//! ```text
//! weight(ℓ) = |{ c ∈ F : ¬compat(ℓ, c) or ¬compat(ℓ, ¬c) }|
//! ```
//!
//! which is the paper's
//! `ω(ℓ) = |F| − 2·|{ f' : compat(ℓ, f') ∧ compat(ℓ, ¬f') }|` counted over
//! candidates rather than over literals, i.e. exactly half of it (see
//! [`Weight`]).
//!
//! Weighing therefore reduces to deciding, for pairs of candidate literals,
//! whether the two can hold together. [`weigh_facets_together`] keeps those
//! decisions
//! in one three-valued relation over the `2|F|` candidate literals instead of
//! discarding them with each classifier. Because `compat` is symmetric, and
//! because every satisfiable probe returns a complete assignment that witnesses
//! one literal per candidate — a whole *clique* of compatible pairs, spread
//! over every row it satisfies — the relation fills far faster than it is
//! queried, and one relation yields every facet's weight in both polarities at
//! once. On real models this cuts the probes weighing needs by three- to
//! sevenfold; it is again a pure accelerator, reporting the same weights as
//! [`weigh_facet`] whenever the probes run to completion. The submodule
//! documentation has the details, and [`WeighMethod`] selects between them.
//!
//! # Monotone chains (the paper's interval facets)
//!
//! A *chain* lifts facet reasoning from a single Boolean to an integer
//! quantity. Given a quantity `q` (for instance the violation measure of a soft
//! constraint, or an objective in a near-optimal band), its thresholds `q <= t`
//! form a monotone family — `q <= t` implies `q <= t + 1` — and `q <= t` is a
//! facet exactly when `vmin <= t <= vmax - 1`, where `[vmin, vmax]` is the
//! reachable range of `q`. [`Chain`] names the quantity and [`resolve_chain`]
//! recovers that band.
//!
//! This is the paper's *interval facet*, in the paper's terms: `q` is the
//! reified cost variable `x^z_c` of a partially satisfiable soft constraint
//! (Def. 12), `[vmin, vmax]` is its interval `[u, w]`, and the dichotomy of
//! Lemma 13 — either `x^z_c` is cautiously fixed to one value, or it is a facet
//! spanning `[u, w]` with `u < w` — is [`ChainReport::band`] being empty or
//! not. Thm. 14 is what makes asserting a bound in that band safe, exactly as
//! Thm. 7 does for a Boolean facet. Where the paper says *interval facet*,
//! *cost variable* and `[u, w]`, this module says *chain*, *quantity* and
//! *band*: the code names the mechanism (a monotone ladder of thresholds)
//! rather than the object it classifies.
//!
//! Because the band is fixed by `vmin` and `vmax`, two binary searches — for
//! the smallest reachable `q` and the largest — pin the whole classification in
//! `O(log(ub - lb))` probes, reading `q`'s value from each witness to leap
//! toward the answer. Those are the two halves of Alg. 3 `IntervalMin`: the
//! search for `vmin` is the algorithm as printed, and the search for `vmax` is
//! its mirror image, asserting `q >= mid` and raising the lower bracket to the
//! witness value. Nothing is materialised: each probe mints the order-encoding
//! literal for its threshold `q <= t` on demand — the same bound literals the
//! solver creates to bound its own objective in branch-and-bound — so a chain
//! over a million-value domain costs a few dozen probes and no extra model.
//! This is why a chain is an accelerator like bundled probing: the
//! classification is identical to probing every threshold independently, but
//! reached in logarithmically many solves.
//!
//! *Beyond the paper*, a chain is re-resolved under every base a [`Session`]
//! reaches rather than computed once, so an interval facet narrows as Boolean
//! facets are asserted, and its bounds can themselves be asserted
//! ([`Session::assert_chain`]) to navigate within the interval.

mod session;
mod weigh;

pub use session::{
	OpStats, RemovalBreakdown, Session, SessionStats, StackEntry, Strategies, TrackStep,
};
pub use weigh::weigh_facets_together;

use crate::{
	IntVal,
	actions::IntDecisionActions,
	solver::{BoolView, IntLitMeaning, Solver, Status, Valuation, View},
};

/// A facet candidate: a fully reified Boolean view together with a
/// human-readable label used when reporting the candidate to a user.
///
/// The view is the paper's decision variable `x^b_c` of a reified soft
/// constraint `R_c` (§"Facets for CSPs"); the label and description carry the
/// modeller's name for `R_c` through to the user interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
	/// A human-readable label for the candidate: the author-supplied name, or a
	/// FlatZinc identifier as a fallback.
	pub label: String,
	/// A human-readable description of the candidate, or the empty string if
	/// none was supplied. Front-ends may show it alongside the label.
	pub description: String,
	/// The fully reified Boolean view that the candidate tracks.
	pub view: View<bool>,
}

/// The classification of a [`Candidate`] under a set of base assumptions.
///
/// The first three variants are the paper's classes (Def. 4, and the
/// `Facet`/`ForcedTrue`/`ForcedFalse` outcome of Alg. 1): a candidate in
/// `BC(I) \ CC(I)` is a facet, one in `CC(I)` is forced true, and one whose
/// negation is in `CC(I)` is forced false. [`Class::Undetermined`] is beyond
/// the paper, which assumes a complete oracle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Class {
	/// Both polarities are reachable: the candidate is a facet.
	Facet,
	/// The candidate is true in every remaining solution (a cautious
	/// consequence, i.e. a backbone literal).
	ForcedTrue,
	/// The candidate is false in every remaining solution.
	ForcedFalse,
	/// The candidate could not be decided within the solver's limits (a probe
	/// was interrupted). Reported honestly rather than guessed.
	Undetermined,
}

/// The result of classifying a list of [`Candidate`]s under a base `A`.
///
/// When [`feasible`](FacetReport::feasible) is `false` the model is
/// unsatisfiable under `A`; [`classes`](FacetReport::classes) and
/// [`facets`](FacetReport::facets) are then empty, since no solution remains to
/// classify against.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct FacetReport {
	/// `false` if the model is unsatisfiable under the base assumptions.
	pub feasible: bool,
	/// The class of every candidate, paired with its index into the candidate
	/// list, in candidate order.
	pub classes: Vec<(usize, Class)>,
	/// The indices of the candidates classified [`Class::Facet`], for
	/// convenience; a subsequence of the indices in [`classes`](Self::classes).
	pub facets: Vec<usize>,
	/// The number of oracle probes (calls to
	/// [`Solver::solve_assuming`](crate::solver::Solver::solve_assuming)) this
	/// classification performed, including the initial feasibility probe.
	///
	/// A solver-independent cost measure: unlike wall-clock time it is
	/// deterministic, so it is the right statistic for comparing resolution
	/// strategies. It says nothing about how *hard* each probe was — see the
	/// module documentation on why a probe-count model is not a runtime model.
	/// This is the quantity the paper's algorithms count as their cost, and the
	/// one its scaling experiments report.
	pub probes: usize,
}

/// How a single candidate should be handled during a classification pass.
#[derive(Clone, Copy)]
enum Mode {
	/// Actively classify the candidate by harvesting and, if needed, probing.
	Probe,
	/// Carry over an already-known class without probing. Used by
	/// [`recompute_facets`] for candidates that monotonicity proves cannot be
	/// facets under the tighter base.
	Carry(Class),
}

/// The outcome of a single oracle probe.
enum Probe {
	/// Satisfiable; carries the value every candidate took in the witness.
	Sat(Vec<bool>),
	/// Proven unsatisfiable under the probed assumptions; carries, for each
	/// test literal in the order they were probed, whether the solver used it
	/// to derive the conflict (its failed-assumption core). Empty for the
	/// feasibility probe, which tests no literals.
	Unsat(Vec<bool>),
	/// Interrupted before a result was reached.
	Unknown,
}

/// How the one-sided candidates are resolved into facet-or-forced verdicts.
///
/// Every strategy reaches the *same* classification whenever each probe runs to
/// completion — they differ only in how many probes that takes, which is what
/// makes them an accelerator choice rather than a semantic one. The defaults
/// ([`Session`]) are tuned per operation; this enum is public so an evaluation
/// can A/B them ([`compute_facets_with`], [`Strategies`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Strategy {
	/// Probe each one-sided candidate's unseen polarity on its own: one probe
	/// per candidate that a witness has not already settled.
	PerCandidate,
	/// Like [`Strategy::PerCandidate`], but before each probe bias every
	/// still-one-sided candidate's phase toward its unseen polarity, so the
	/// witness flips many of them at once and the loop needs fewer probes. The
	/// probes stay cheap single-assumption solves — a phase bias is a heuristic
	/// hint, never a constraint — so the report is identical to
	/// [`Strategy::PerCandidate`]; see the module documentation.
	PhasedPerCandidate,
	/// Probe the unseen polarity of many candidates at once, confirming a whole
	/// satisfiable bundle as facets in a single probe and using the
	/// unsatisfiable core to localize the forced ones. Result-identical to
	/// [`Strategy::PerCandidate`]; see the module documentation for the
	/// trade-off.
	Bundled,
}

/// How a whole set of facet weights is computed.
///
/// Both methods report the *same* weights whenever every probe runs to
/// completion — like [`Strategy`] they are an accelerator choice, not a
/// semantic one — and they differ only in how many probes that takes and, under
/// a time limit, in which weights come back [`Weight::Unknown`]. Selected per
/// session through [`Strategies`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeighMethod {
	/// Weigh each facet on its own, by recomputing the facet set under the
	/// asserted literal and counting what is left ([`weigh_facet`]). Two
	/// independent recomputations per facet, sharing nothing.
	Recompute,
	/// Weigh every facet from one shared co-occurrence matrix
	/// ([`weigh_facets_together`]); see the module documentation.
	CoOccurrence,
}

/// Per-candidate bookkeeping during a classification pass.
#[derive(Clone, Copy, Default)]
struct Tracking {
	/// The candidate has been witnessed taking the value `true`.
	seen_true: bool,
	/// The candidate has been witnessed taking the value `false`.
	seen_false: bool,
	/// The candidate is forced to the stored value, either because it is a
	/// constant or because the opposite polarity was proven unsatisfiable. This
	/// is terminal.
	forced: Option<bool>,
	/// A probe targeting this candidate was interrupted, so it cannot be
	/// resolved without re-probing. Non-terminal: a later witness may still
	/// reveal the opposite polarity and promote it to a facet.
	gave_up: bool,
}

/// How many facets asserting a given facet would remove from the current facet
/// set — the design's "more informative" restrictiveness measure.
///
/// For a facet `f` under base `A` the weight is
/// `|facets(A)| − |facets(A ∪ {f})|`: a high weight means asserting `f`
/// collapses many remaining choices at once, while a weight of one means it
/// removes only `f` itself. Produced by [`weigh_facets`].
///
/// This is the paper's facet-counting weight `ω_{#F}` (Def. 9 and Def. 10) with
/// one convention difference: the paper's `#F(I^δ) = |F(I^δ)|` counts facet
/// *literals*, both polarities of every facet, whereas [`facets`] counts
/// candidates. So `ω_{#F}(f) = 2 · Weight::Exact(_)`, and the lower bound of
/// one here is the paper's lower bound of two.
///
/// [`facets`]: FacetReport::facets
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Weight {
	/// Asserting the facet removes exactly this many facets. Always at least
	/// one, because asserting `f` forces `f` and so removes `f` from the set.
	Exact(usize),
	/// A probe was interrupted while recomputing the post-assertion facets, so
	/// how many facets the assertion removes is not known. Surfaced honestly
	/// rather than guessed, mirroring [`Class::Undetermined`].
	Unknown,
}

/// A single classification pass over a candidate list under a fixed base.
///
/// The classifier owns the per-candidate [`Tracking`] and threads the solver,
/// candidates, base, and per-candidate [`Mode`]s through the shared probing,
/// harvesting, and resolution steps that back [`compute_facets`],
/// [`compute_facets_bundled`], and [`recompute_facets`]. It also counts the
/// oracle probes it performs, which is what lets the tests confirm that
/// bundling resolves a facet-heavy candidate set in fewer probes than
/// per-candidate probing.
struct Classifier<'a> {
	/// The solver every probe runs against, reused incrementally.
	slv: &'a mut Solver,
	/// The candidates being classified, indexed by position.
	candidates: &'a [Candidate],
	/// The base assumptions held for every probe (the asserted facets).
	base: &'a [View<bool>],
	/// How each candidate is handled: actively probed or carried over.
	modes: &'a [Mode],
	/// Per-candidate bookkeeping, mutated as witnesses and cores arrive.
	track: Vec<Tracking>,
	/// The number of oracle probes performed so far.
	probes: usize,
}

impl Tracking {
	/// The class implied by the current bookkeeping for an actively probed
	/// candidate.
	fn class(&self) -> Class {
		match self.forced {
			Some(true) => Class::ForcedTrue,
			Some(false) => Class::ForcedFalse,
			None if self.seen_true && self.seen_false => Class::Facet,
			None => Class::Undetermined,
		}
	}
}

/// Classify `candidates` under the base assumptions `base`, probing every
/// candidate as needed (full computation).
///
/// This is Alg. 1 `ComputeFacets`: an initial feasibility solve, then a loop
/// that picks an unclassified candidate's unseen polarity, probes it, and
/// either classifies the candidate as forced (unsatisfiable) or as a facet and
/// harvests the witness (satisfiable). The harvesting is what the paper's
/// `Harvest` does; the loop itself is `Classifier::run`, shared with the
/// strategy-selecting entry points below.
///
/// The candidates should be fully reified Boolean views (see the module
/// documentation); the `base` literals are the currently asserted facets, if
/// any — the paper's track `δ`, held as solver assumptions. Indices in the
/// returned [`FacetReport`] are positions in `candidates`.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{compute_facets, Candidate},
/// # 	model::Model,
/// # 	solver::Solver,
/// # };
/// # let mut model = Model::default();
/// # let gpu = model.new_bool_decision();
/// # let battery = model.new_bool_decision();
/// # let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
/// let candidates = vec![
/// 	Candidate {
/// 		label: "gpu".to_owned(),
/// 		description: String::new(),
/// 		view: map.get(&mut solver, gpu),
/// 	},
/// 	Candidate {
/// 		label: "battery".to_owned(),
/// 		description: String::new(),
/// 		view: map.get(&mut solver, battery),
/// 	},
/// ];
///
/// let report = compute_facets(&mut solver, &candidates, &[]);
/// for &i in &report.facets {
/// 	println!("facet: {}", candidates[i].label);
/// }
/// ```
pub fn compute_facets(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
) -> FacetReport {
	compute_facets_with(slv, candidates, base, Strategy::PerCandidate)
}

/// Classify `candidates` under the base assumptions `base` like
/// [`compute_facets`], but resolve the candidates with bundled probing: assume
/// the unseen polarity of many candidates at once, confirm a satisfiable bundle
/// as facets in a single probe, and split on the unsatisfiable core to localize
/// the forced ones (see the module documentation).
///
/// Beyond the paper: Alg. 1 probes one candidate at a time, and this is a
/// result-identical accelerator over it.
///
/// The returned [`FacetReport`] is identical to [`compute_facets`]'s whenever
/// every probe runs to completion; bundling only changes how many probes that
/// takes. It is the better choice for the first, full classification of a large
/// candidate set, where facets typically dominate and a single satisfiable
/// bundle settles many at once. It is *not* a good fit for the incremental step
/// after an assertion: [`recompute_facets`] re-examines a small, often
/// collapsing facet set, where bundling would tend to probe more, not less, so
/// that path stays per-candidate.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{compute_facets, compute_facets_bundled, Candidate},
/// # 	model::Model,
/// # 	solver::Solver,
/// # };
/// # let mut model = Model::default();
/// # let gpu = model.new_bool_decision();
/// # let battery = model.new_bool_decision();
/// # let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
/// let candidates = vec![
/// 	Candidate {
/// 		label: "gpu".to_owned(),
/// 		description: String::new(),
/// 		view: map.get(&mut solver, gpu),
/// 	},
/// 	Candidate {
/// 		label: "battery".to_owned(),
/// 		description: String::new(),
/// 		view: map.get(&mut solver, battery),
/// 	},
/// ];
///
/// // Bundled probing reaches the same classification as the per-candidate path,
/// // and settles both candidates in fewer probes.
/// let bundled = compute_facets_bundled(&mut solver, &candidates, &[]);
/// let per_candidate = compute_facets(&mut solver, &candidates, &[]);
/// assert_eq!(bundled.classes, per_candidate.classes);
/// assert_eq!(bundled.facets, per_candidate.facets);
/// assert!(bundled.probes < per_candidate.probes);
/// ```
pub fn compute_facets_bundled(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
) -> FacetReport {
	compute_facets_with(slv, candidates, base, Strategy::Bundled)
}

/// Classify `candidates` under `base` with an explicitly chosen [`Strategy`],
/// the shared body of [`compute_facets`] ([`Strategy::PerCandidate`]) and
/// [`compute_facets_bundled`] ([`Strategy::Bundled`]).
///
/// Prefer those two: they name the strategy that suits their use. This entry
/// point exists so an evaluation can hold everything else fixed and vary only
/// the accelerator, measuring what it saves.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{compute_facets_with, Candidate, Strategy},
/// # 	model::Model,
/// # 	solver::Solver,
/// # };
/// # let mut model = Model::default();
/// # let gpu = model.new_bool_decision();
/// # let battery = model.new_bool_decision();
/// # let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
/// # let candidates = vec![
/// # 	Candidate {
/// # 		label: "gpu".to_owned(),
/// # 		description: String::new(),
/// # 		view: map.get(&mut solver, gpu),
/// # 	},
/// # 	Candidate {
/// # 		label: "battery".to_owned(),
/// # 		description: String::new(),
/// # 		view: map.get(&mut solver, battery),
/// # 	},
/// # ];
/// // The strategy changes the probe count, never the classification.
/// let bundled = compute_facets_with(&mut solver, &candidates, &[], Strategy::Bundled);
/// let phased = compute_facets_with(&mut solver, &candidates, &[], Strategy::PhasedPerCandidate);
/// assert_eq!(bundled.classes, phased.classes);
/// ```
pub fn compute_facets_with(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	strategy: Strategy,
) -> FacetReport {
	let modes = vec![Mode::Probe; candidates.len()];
	Classifier::new(slv, candidates, base, &modes).run(strategy)
}

/// Recompute the facets after asserting a facet, reusing a cached `parent`
/// report computed under the previous base.
///
/// This is one navigation step: the paper extends the track `δ` to
/// `⟨δ, f⟩` (§"Facets for CSPs") and, by Thm. 7, `I^{⟨δ,f⟩}` stays satisfiable,
/// so the step cannot dead-end and needs no separate feasibility check. What it
/// does need is the facets of the new instance, which is what this computes.
///
/// By monotonicity only the parent's facets can still be facets under the
/// tighter `base`, so only those are re-probed; every other candidate keeps the
/// class it had in `parent`. When every probe runs to completion the result is
/// identical to [`compute_facets`] under `base`, but reached with far fewer
/// probes. (A carried [`Class::Undetermined`] is never revisited, so an
/// interrupted parent classification can stay coarser than a full recomputation
/// — never wrong, only less precise.)
///
/// `base` must be the parent's base extended with the asserted facet literal.
/// The asserted candidate is naturally reclassified as forced, because its
/// literal now appears in `base`.
pub fn recompute_facets(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	parent: &FacetReport,
) -> FacetReport {
	recompute_with(slv, candidates, base, parent, Strategy::PerCandidate)
}

/// [`recompute_facets`] with an explicitly chosen [`Strategy`] for resolving
/// the re-probed facets.
///
/// Prefer [`recompute_facets`], which uses the strategy that suits an
/// interactive navigation step; this entry point exists so an evaluation can
/// vary only the accelerator. The report does not depend on the strategy — only
/// the probe count does.
pub fn recompute_facets_with(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	parent: &FacetReport,
	strategy: Strategy,
) -> FacetReport {
	recompute_with(slv, candidates, base, parent, strategy)
}

/// The shared body of [`recompute_facets`] and the weigh path: carry over every
/// candidate's parent class, re-open only the parent's facets for active
/// probing under the tighter `base`, and resolve them with `strategy`. The
/// resulting report does not depend on `strategy`; only the probe count does.
///
/// The interactive `assert` recompute ([`recompute_facets`]) uses the plain
/// [`Strategy::PerCandidate`]. Weighing ([`weigh_facet`]) uses
/// [`Strategy::PhasedPerCandidate`]: a low-weight facet leaves a large child set,
/// and phase biasing settles it in far fewer probes while keeping each probe a
/// cheap single-assumption solve — the lever that pays off across the many
/// recomputations weighing performs.
fn recompute_with(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	parent: &FacetReport,
	strategy: Strategy,
) -> FacetReport {
	let mut modes = vec![Mode::Probe; candidates.len()];
	// Carry over every candidate's parent class, then re-open only the parent's
	// facets for active probing under the tighter base.
	for &(i, class) in &parent.classes {
		modes[i] = Mode::Carry(class);
	}
	for &i in &parent.facets {
		modes[i] = Mode::Probe;
	}
	Classifier::new(slv, candidates, base, &modes).run(strategy)
}

/// Weigh every facet in `report`: for each facet `f`, compute how many facets
/// asserting `f` would remove, `|facets(A)| − |facets(A ∪ {f})|`.
///
/// This is the naive implementation the paper starts from before Alg. 2: assert
/// `f` and recompute the facet set, once per facet, for `O(|F(I)|)` solver
/// calls per weight. [`weigh_facets_together`] computes the same weights from
/// one shared co-occurrence relation and is what a [`Session`] uses by default;
/// this path is kept as the baseline the evaluation measures against (and for
/// weighing a single facet, where there is nothing to share).
///
/// Where [`compute_facets`] reports *how much* freedom remains, a weight
/// reports *how much* asserting a particular facet would spend — the design's
/// more informative restrictiveness measure. It is opt-in because it is
/// expensive: each facet costs one incremental recompute (up to
/// `report.facets.len()` probes), so weighing the whole set is `O(|facets|²)`
/// probes in the worst case, whereas [`compute_facets`] and
/// [`recompute_facets`] stay cheap. The recompute is phase-biased to keep the
/// probe count down without making any probe harder (see the module
/// documentation).
///
/// `base` must be the assumptions under which `report` was computed (the same
/// `base` passed to the call that produced it); each facet is then weighed
/// under `base` extended with that facet's literal, reusing `report` as the
/// parent of the recomputation. The returned vector pairs every facet index
/// from [`report.facets`](FacetReport::facets), in the same order, with its
/// [`Weight`]; a facet whose recomputation is interrupted is reported
/// [`Weight::Unknown`] rather than guessed.
///
/// `value` selects the polarity to weigh: `true` weighs asserting each facet,
/// matching the interactive tool's `assert` default, and `false` weighs
/// asserting its negation. A facet is symmetric, but the freedom its two
/// polarities remove is not, so the two weights can differ.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{compute_facets, weigh_facets, Candidate, Weight},
/// # 	model::Model,
/// # 	solver::Solver,
/// # };
/// # let mut model = Model::default();
/// # let gpu = model.new_bool_decision();
/// # let battery = model.new_bool_decision();
/// # let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
/// let candidates = vec![
/// 	Candidate {
/// 		label: "gpu".to_owned(),
/// 		description: String::new(),
/// 		view: map.get(&mut solver, gpu),
/// 	},
/// 	Candidate {
/// 		label: "battery".to_owned(),
/// 		description: String::new(),
/// 		view: map.get(&mut solver, battery),
/// 	},
/// ];
///
/// let report = compute_facets(&mut solver, &candidates, &[]);
/// // Weigh asserting each facet true; pass `false` to weigh its negation.
/// for (i, weight) in weigh_facets(&mut solver, &candidates, &[], &report, true) {
/// 	match weight {
/// 		Weight::Exact(removed) => {
/// 			println!(
/// 				"{}: asserting it removes {removed} facets",
/// 				candidates[i].label
/// 			)
/// 		}
/// 		Weight::Unknown => println!("{}: weight unknown", candidates[i].label),
/// 	}
/// }
/// ```
pub fn weigh_facets(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	report: &FacetReport,
	value: bool,
) -> Vec<(usize, Weight)> {
	report
		.facets
		.iter()
		.map(|&i| (i, weigh_facet(slv, candidates, base, report, i, value)))
		.collect()
}

/// Weigh a single facet: how many facets asserting candidate `index` would
/// remove, `|facets(A)| − |facets(A ∪ {candidate})|`.
///
/// This is the per-facet primitive behind [`weigh_facets`]; call it directly to
/// weigh only a few candidates of interest without paying for the whole set
/// (each facet costs one phase-biased recompute). The same conventions apply:
/// `value` selects the polarity to assert (`true` for the facet, `false` for
/// its negation), `base` must be the assumptions under which `report` was
/// computed, and an interrupted recomputation yields [`Weight::Unknown`].
///
/// `index` must be a facet in `report` (a position listed in
/// [`report.facets`](FacetReport::facets)); the weight of a forced or absent
/// candidate is not meaningful.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{compute_facets, weigh_facet, Candidate, Weight},
/// # 	model::Model,
/// # 	solver::Solver,
/// # };
/// # let mut model = Model::default();
/// # let gpu = model.new_bool_decision();
/// # let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
/// let candidates = vec![Candidate {
/// 	label: "gpu".to_owned(),
/// 	description: String::new(),
/// 	view: map.get(&mut solver, gpu),
/// }];
///
/// let report = compute_facets(&mut solver, &candidates, &[]);
/// // A free Boolean is a facet; asserting it either way removes only itself.
/// assert_eq!(
/// 	weigh_facet(&mut solver, &candidates, &[], &report, 0, true),
/// 	Weight::Exact(1)
/// );
/// assert_eq!(
/// 	weigh_facet(&mut solver, &candidates, &[], &report, 0, false),
/// 	Weight::Exact(1)
/// );
/// ```
pub fn weigh_facet(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	report: &FacetReport,
	index: usize,
	value: bool,
) -> Weight {
	weigh_facet_probed(slv, candidates, base, report, index, value).0
}

/// As [`weigh_facet`], but also returning the number of oracle probes the
/// weighing took.
///
/// Weighing is the most expensive facet operation — one full recompute per
/// facet per polarity — so front-ends that report statistics need its cost,
/// which the [`Weight`] alone does not carry.
pub fn weigh_facet_probed(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	report: &FacetReport,
	index: usize,
	value: bool,
) -> (Weight, usize) {
	// Resolve with phase biasing: a low-weight facet leaves a large child set,
	// where steering witnesses toward the unseen polarities settles many
	// candidates per probe (see `recompute_with` and the module documentation).
	weigh_facet_probed_with(
		slv,
		candidates,
		base,
		report,
		index,
		value,
		Strategy::PhasedPerCandidate,
	)
}

/// As [`weigh_facet_probed`], but with an explicitly chosen [`Strategy`] for
/// the post-assertion recomputation.
///
/// Prefer [`weigh_facet_probed`], which uses the strategy weighing is tuned
/// for; this entry point exists so an evaluation can measure what the phase
/// biasing saves. The [`Weight`] does not depend on the strategy — only the
/// probe count does.
pub fn weigh_facet_probed_with(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	report: &FacetReport,
	index: usize,
	value: bool,
	strategy: Strategy,
) -> (Weight, usize) {
	debug_assert!(
		report.facets.contains(&index),
		"weigh_facet requires a current facet"
	);
	let literal = if value {
		candidates[index].view
	} else {
		!candidates[index].view
	};
	let mut extended = Vec::with_capacity(base.len() + 1);
	extended.extend_from_slice(base);
	extended.push(literal);
	let child = recompute_with(slv, candidates, &extended, report, strategy);
	(weight_of(report, &child), child.probes)
}

/// The weight implied by recomputing the facets after asserting one of them.
///
/// Only the parent's facets are re-probed by [`recompute_facets`], so they are
/// the only candidates an interrupted probe can leave [`Class::Undetermined`].
/// An undetermined facet could still be either a facet or forced under the
/// tighter base, so the post-assertion count — and thus the weight — is not yet
/// known; the weight is exact only when every re-probed facet was decided.
fn weight_of(parent: &FacetReport, child: &FacetReport) -> Weight {
	let undetermined = child
		.classes
		.iter()
		.any(|&(i, class)| class == Class::Undetermined && parent.facets.contains(&i));
	if undetermined {
		return Weight::Unknown;
	}
	// By monotonicity `child.facets ⊆ parent.facets`, so this never underflows;
	// the asserted facet is always forced, so at least one facet is removed.
	let removed = parent.facets.len() - child.facets.len();
	debug_assert!(
		removed >= 1,
		"asserting a facet must remove at least the facet itself"
	);
	Weight::Exact(removed)
}

/// The threshold encoding of an integer quantity `q`, explored by probing the
/// bounds `q <= t` directly.
///
/// This is how the paper's *interval facets* are represented: `q` is the
/// reified cost variable `x^z_c` of a partially satisfiable soft constraint
/// (Def. 12), and the band [`resolve_chain`] reports is its interval `[u, w]`
/// (Lemma 13). See the module documentation for the full terminology bridge.
///
/// A chain turns one integer quantity — e.g. the violation measure of a soft
/// constraint, where `0` means satisfied, or an objective in a near-optimal
/// band — into the ladder of thresholds `q <= t`. Each threshold is a facet
/// exactly when `vmin <= t <= vmax - 1`, where `[vmin, vmax]` is the reachable
/// range of `q`; because the thresholds are monotone (`q <= t` implies `q <= t
/// + 1`), [`resolve_chain`] recovers the whole band with two binary searches
/// for `vmin` and `vmax` rather than one probe per value.
///
/// Nothing is materialised: the searches mint the order-encoding literal for a
/// threshold `q <= t` on demand — exactly the mechanism the solver uses to
/// bound its own objective in branch-and-bound — and read `q`'s value from each
/// witness. The declared domain `[lb, ub]` bounds the search; it need only
/// contain the reachable range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Chain {
	/// A human-readable label for the quantity the chain encodes: the
	/// author-supplied name, or a FlatZinc identifier as a fallback.
	pub label: String,
	/// A human-readable description of the chain, or the empty string if none
	/// was supplied. Front-ends may show it alongside the label.
	pub description: String,
	/// The integer quantity the chain encodes. Bounds `q <= t` are minted from
	/// it on demand during resolution.
	pub q: View<IntVal>,
	/// The lower bound of `q`'s declared domain: the bottom of the search
	/// interval.
	pub lb: IntVal,
	/// The upper bound of `q`'s declared domain: the top of the search
	/// interval.
	pub ub: IntVal,
}

/// The resolution of a [`Chain`] under a set of base assumptions.
///
/// The rung `q <= t` is a facet exactly when `vmin <= t <= vmax - 1`, where
/// `[vmin, vmax]` is the reachable range of `q`; so [`band`](Self::band) — the
/// inclusive interval of threshold values whose rungs are facets — is
/// `[vmin, vmax - 1]`, and is empty exactly when `q` is determined
/// (`vmin == vmax`).
///
/// Those two outcomes are the two cases of the paper's Lemma 13: an empty band
/// is case (i), `x^z_c` cautiously fixed to a single value, and a non-empty one
/// is case (ii), an interval facet over `[u, w] = [vmin, vmax]` with `u < w`.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ChainReport {
	/// `false` if the model is unsatisfiable under the base assumptions.
	pub feasible: bool,
	/// The reachable range `[vmin, vmax]` of the encoded quantity, or `None` if
	/// the model is infeasible or a probe was interrupted before it was pinned.
	pub range: Option<(IntVal, IntVal)>,
	/// The inclusive band of threshold values `[vmin, vmax - 1]` whose rungs
	/// are facets, or `None` when that band is empty (the quantity is
	/// determined), the model is infeasible, or a probe was interrupted.
	pub band: Option<(IntVal, IntVal)>,
	/// `true` if a probe was interrupted, so the range and band could not be
	/// pinned and are reported `None` rather than guessed. The brackets in
	/// [`vmin_bounds`](Self::vmin_bounds) and
	/// [`vmax_bounds`](Self::vmax_bounds) remain sound and are the partial
	/// answer.
	pub interrupted: bool,
	/// A sound inclusive bracket on `vmin`: the smallest reachable value of the
	/// quantity is known to lie in this interval.
	///
	/// When resolution completes this is the degenerate `(vmin, vmin)`. When a
	/// probe is interrupted it is whatever the binary search had narrowed to —
	/// the searches maintain the bracket as an invariant, so a partial answer
	/// ("`vmin` is between 2 and 7") is always available. `None` only when
	/// nothing at all is known: the model is infeasible, the feasibility probe
	/// itself was interrupted, or the chain has no rungs.
	pub vmin_bounds: Option<(IntVal, IntVal)>,
	/// A sound inclusive bracket on `vmax`, the largest reachable value; see
	/// [`vmin_bounds`](Self::vmin_bounds).
	pub vmax_bounds: Option<(IntVal, IntVal)>,
	/// The number of oracle probes this resolution performed, including the
	/// initial feasibility probe. `O(log #rungs)` when it completes.
	pub probes: usize,
}

impl ChainReport {
	/// The thresholds whose rungs are *certainly* facets given what has been
	/// established so far, even if resolution was interrupted.
	///
	/// A rung `q <= t` is a facet exactly when `vmin <= t <= vmax - 1`. Taking
	/// the pessimistic end of each bracket — `t >= vmin_hi` guarantees
	/// `t >= vmin`, and `t <= vmax_lo - 1` guarantees `t <= vmax - 1` — gives
	/// the sub-band that holds for every `vmin`/`vmax` still consistent with
	/// the brackets. `None` if that interval is empty or nothing is known.
	///
	/// On a completed resolution this equals [`band`](Self::band).
	pub fn certain_band(&self) -> Option<(IntVal, IntVal)> {
		let (_, vmin_hi) = self.vmin_bounds?;
		let (vmax_lo, _) = self.vmax_bounds?;
		(vmin_hi < vmax_lo).then_some((vmin_hi, vmax_lo - 1))
	}

	/// The thresholds whose rungs *could* still be facets: the widest band
	/// consistent with the brackets. `None` if nothing is known.
	///
	/// On a completed resolution this equals [`band`](Self::band). Together
	/// with [`certain_band`](Self::certain_band) it brackets the answer an
	/// interrupted resolution was converging on.
	pub fn possible_band(&self) -> Option<(IntVal, IntVal)> {
		let (vmin_lo, _) = self.vmin_bounds?;
		let (_, vmax_hi) = self.vmax_bounds?;
		(vmin_lo < vmax_hi).then_some((vmin_lo, vmax_hi - 1))
	}
}

/// The outcome of one chain-resolution probe.
enum ChainProbe {
	/// Satisfiable; carries the value `q` took in the witness.
	Sat(IntVal),
	/// Proven unsatisfiable under the probed assumptions.
	Unsat,
	/// Interrupted before a result was reached.
	Unknown,
}

/// One oracle probe for chain resolution: solve `base` plus an optional `test`
/// bound on `q`, harvesting `q`'s value from the witness. The witness is only
/// valid inside the callback, so the value is read there.
fn chain_probe(
	slv: &mut Solver,
	base: &[View<bool>],
	q: View<IntVal>,
	test: Option<View<bool>>,
) -> ChainProbe {
	let mut witness = None;
	let status = slv.solve_assuming(
		base.iter().copied().chain(test),
		|sol| witness = Some(q.val(sol)),
		|_| {},
	);
	match status {
		Status::Satisfied => {
			ChainProbe::Sat(witness.expect("a satisfied probe must invoke the solution callback"))
		}
		Status::Unsatisfiable => ChainProbe::Unsat,
		Status::Unknown | Status::Complete => ChainProbe::Unknown,
	}
}

/// Resolve a [`Chain`] under the base assumptions `base`: find the reachable
/// range `[vmin, vmax]` of the encoded quantity and the band of threshold
/// values `t` for which `q <= t` is a facet.
///
/// Two binary searches — for the smallest reachable value `vmin` and the
/// largest `vmax` — each seeded by the feasibility witness, pin the whole band
/// in `O(log(ub - lb))` probes. Each probe mints the order-encoding literal for
/// its threshold `q <= t` on demand (nothing is pre-materialised) and reads
/// `q`'s value from the witness to leap toward the answer.
///
/// The `vmin` search is Alg. 3 `IntervalMin` line for line — including the
/// `hi ← r(x^z_c)` jump to the witness value, which is the harvesting of Alg. 1
/// applied to an integer quantity — and the `vmax` search is the mirror image
/// the paper describes right after it, asserting `q >= mid` and raising the
/// lower bracket to the witness. The paper additionally suggests seeding the
/// searches with values harvested by a preceding run of Alg. 1; that
/// cross-harvesting is *not* implemented — each resolution starts from its own
/// feasibility probe, which yields one value of `q` for free and is the
/// `hi ← r(x^z_c)` initialisation of Alg. 3.
///
/// `base` is the currently asserted literals, if any. An interrupted probe
/// surfaces as [`ChainReport::interrupted`] with no range or band, rather than
/// a guess; the [`vmin_bounds`](ChainReport::vmin_bounds)/
/// [`vmax_bounds`](ChainReport::vmax_bounds) brackets remain sound.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{resolve_chain, Chain},
/// # 	model::Model,
/// # 	solver::Solver,
/// # };
/// # let mut model = Model::default();
/// // A free integer `q` in 0..3; the chain probes the thresholds `q <= t`.
/// let q = model.new_int_decision(0..=3);
/// let (mut solver, map): (Solver, _) = model.lower().to_solver().unwrap();
/// let chain = Chain {
/// 	label: "q".to_owned(),
/// 	description: String::new(),
/// 	q: map.get(&mut solver, q),
/// 	lb: 0,
/// 	ub: 3,
/// };
///
/// let report = resolve_chain(&mut solver, &chain, &[]);
/// // `q` ranges over 0..3, so `q <= 0`, `q <= 1`, `q <= 2` are facets while
/// // `q <= 3` is forced true.
/// assert_eq!(report.range, Some((0, 3)));
/// assert_eq!(report.band, Some((0, 2)));
/// ```
pub fn resolve_chain(slv: &mut Solver, chain: &Chain, base: &[View<bool>]) -> ChainReport {
	let q = chain.q;
	let mut probes = 0;
	let mut probe = |slv: &mut Solver, test| {
		probes += 1;
		chain_probe(slv, base, q, test)
	};

	// Feasibility and the initial harvest: `q0` is a reachable value of `q`.
	let q0 = match probe(slv, None) {
		ChainProbe::Unsat => {
			return ChainReport {
				feasible: false,
				range: None,
				band: None,
				interrupted: false,
				vmin_bounds: None,
				vmax_bounds: None,
				probes,
			};
		}
		ChainProbe::Unknown => {
			return ChainReport {
				feasible: true,
				range: None,
				band: None,
				interrupted: true,
				vmin_bounds: None,
				vmax_bounds: None,
				probes,
			};
		}
		ChainProbe::Sat(v) => v,
	};

	// Lower endpoint: the smallest reachable value `vmin`, in `[lb, q0]`.
	// `[lo, hi]` brackets it throughout: UNSAT of `q <= mid` proves `vmin > mid`,
	// and a SAT witness reaching `w <= mid` proves `vmin <= w`. So on interrupt
	// the bracket is a sound partial answer. Until the upper search runs, the
	// feasibility witness alone bounds `vmax` in `[q0, ub]` (it reaches `q0`, and
	// `q <= ub` always holds).
	let mut lo = chain.lb;
	let mut hi = q0;
	let mut interrupted = false;
	while lo < hi {
		let mid = lo + (hi - lo) / 2;
		let test = q.lit(slv, IntLitMeaning::Less(mid + 1)); // q <= mid
		match probe(slv, Some(test)) {
			// The witness reaches a value `w <= mid`: jump straight to it.
			ChainProbe::Sat(w) => hi = w.min(mid),
			ChainProbe::Unsat => lo = mid + 1,
			ChainProbe::Unknown => {
				interrupted = true;
				break;
			}
		}
	}
	if interrupted {
		// Cut off mid-search: report the brackets rather than discarding the work.
		return ChainReport {
			feasible: true,
			range: None,
			band: None,
			interrupted: true,
			vmin_bounds: Some((lo, hi)),
			vmax_bounds: Some((q0, chain.ub)),
			probes,
		};
	}
	let vmin = lo;

	// Upper endpoint: the largest reachable value `vmax`, in `[q0, ub]`. A SAT
	// witness with `q > mid` (value `w >= mid + 1`) proves `vmax >= w`; UNSAT of
	// `q > mid` proves `vmax <= mid`.
	let mut lo = q0;
	let mut hi = chain.ub;
	while lo < hi {
		let mid = lo + (hi - lo) / 2;
		let test = q.lit(slv, IntLitMeaning::GreaterEq(mid + 1)); // q > mid
		match probe(slv, Some(test)) {
			ChainProbe::Sat(w) => lo = w.max(mid + 1),
			ChainProbe::Unsat => hi = mid,
			ChainProbe::Unknown => {
				interrupted = true;
				break;
			}
		}
	}
	if interrupted {
		// `vmin` was pinned before the interrupt; `vmax` is bracketed by `[lo, hi]`.
		return ChainReport {
			feasible: true,
			range: None,
			band: None,
			interrupted: true,
			vmin_bounds: Some((vmin, vmin)),
			vmax_bounds: Some((lo, hi)),
			probes,
		};
	}
	let vmax = lo;

	// `q <= t` is a facet exactly when `vmin <= t <= vmax - 1`; the band is empty
	// (the quantity is determined) exactly when `vmin == vmax`.
	let band = (vmin < vmax).then_some((vmin, vmax - 1));
	ChainReport {
		feasible: true,
		range: Some((vmin, vmax)),
		band,
		interrupted: false,
		vmin_bounds: Some((vmin, vmin)),
		vmax_bounds: Some((vmax, vmax)),
		probes,
	}
}

/// Run one oracle probe over `base` plus the given `tests` and read its result
/// in place.
///
/// On success the witnessed value of *every* candidate is returned — the
/// complete polarity vector the solution induces, in candidate order — and on
/// unsatisfiability the per-test failed-assumption core (aligned with `tests`).
/// The solution and the checker are only valid inside their callbacks, so both
/// are collected there.
///
/// This is the module's single oracle entry point for Boolean candidates:
/// [`Classifier::probe`] adds per-classification probe counting on top of it,
/// and the co-occurrence weigher ([`weigh_facets_together`]) reuses it to
/// harvest the same witnesses into its shared matrix.
fn probe_assuming(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	tests: &[View<bool>],
) -> Probe {
	let mut witness = None;
	let mut core = None;
	let status = slv.solve_assuming(
		base.iter().copied().chain(tests.iter().copied()),
		|sol| witness = Some(candidates.iter().map(|c| c.view.val(sol)).collect()),
		|chk| core = Some(tests.iter().map(|&t| chk.fail(t)).collect()),
	);
	match status {
		Status::Satisfied => {
			Probe::Sat(witness.expect("a satisfied probe must invoke the solution callback"))
		}
		Status::Unsatisfiable => {
			Probe::Unsat(core.expect("an unsatisfiable probe must invoke the failure callback"))
		}
		// `solve_assuming` only ever yields the three states above, but folding
		// `Complete` into `Unknown` keeps the match total and conservative.
		Status::Unknown | Status::Complete => Probe::Unknown,
	}
}

impl<'a> Classifier<'a> {
	/// Build a classifier over `candidates` under `base`, with default
	/// bookkeeping for every candidate and no probes performed yet.
	fn new(
		slv: &'a mut Solver,
		candidates: &'a [Candidate],
		base: &'a [View<bool>],
		modes: &'a [Mode],
	) -> Self {
		Self {
			slv,
			candidates,
			base,
			modes,
			track: vec![Tracking::default(); candidates.len()],
			probes: 0,
		}
	}

	/// Whether candidate `i` still needs an unseen-polarity probe: it is
	/// actively probed, not yet forced, not given up on, and witnessed in
	/// exactly one polarity so far.
	fn needs_probe(&self, i: usize) -> bool {
		matches!(self.modes[i], Mode::Probe)
			&& self.track[i].forced.is_none()
			&& !self.track[i].gave_up
			&& (self.track[i].seen_true ^ self.track[i].seen_false)
	}

	/// The literal that, if satisfiable, would witness the polarity candidate
	/// `i` has not been seen in yet. `i` must be witnessed in exactly one
	/// polarity.
	fn unseen_lit(&self, i: usize) -> View<bool> {
		if !self.track[i].seen_true {
			self.candidates[i].view
		} else {
			!self.candidates[i].view
		}
	}

	/// Force candidate `i` to the single polarity it has been witnessed in,
	/// because a probe proved its unseen polarity unreachable under the base.
	fn force_to_seen(&mut self, i: usize) {
		self.track[i].forced = Some(self.track[i].seen_true);
	}

	/// Run one [`probe_assuming`] over this classifier's base plus the given
	/// `tests`, counting it against this classification.
	fn probe(&mut self, tests: &[View<bool>]) -> Probe {
		self.probes += 1;
		probe_assuming(self.slv, self.candidates, self.base, tests)
	}

	/// Record the witnessed value of every actively probed, not-yet-forced
	/// candidate.
	fn harvest(&mut self, values: &[bool]) {
		for (i, &value) in values.iter().enumerate() {
			if matches!(self.modes[i], Mode::Probe) && self.track[i].forced.is_none() {
				if value {
					self.track[i].seen_true = true;
				} else {
					self.track[i].seen_false = true;
				}
			}
		}
	}

	/// Classify every candidate and assemble the report. The setup is shared
	/// across strategies — constants are forced, then the feasibility probe
	/// seeds the harvest — after which the one-sided candidates are resolved
	/// according to `strategy`.
	fn run(&mut self, strategy: Strategy) -> FacetReport {
		let n = self.candidates.len();

		// Constant candidates are forced without probing.
		for i in 0..n {
			if matches!(self.modes[i], Mode::Probe)
				&& let BoolView::Const(b) = self.candidates[i].view.0
			{
				self.track[i].forced = Some(b);
			}
		}

		// Feasibility and the initial harvest.
		match self.probe(&[]) {
			Probe::Unsat(_) => {
				return FacetReport {
					feasible: false,
					classes: Vec::new(),
					facets: Vec::new(),
					probes: self.probes,
				};
			}
			// No witness to harvest: every actively probed, non-constant candidate
			// stays undetermined.
			Probe::Unknown => return self.finalize(),
			Probe::Sat(values) => self.harvest(&values),
		}

		match strategy {
			Strategy::PerCandidate => self.resolve_per_candidate(),
			Strategy::PhasedPerCandidate => self.resolve_per_candidate_phased(),
			Strategy::Bundled => {
				let frontier: Vec<usize> = (0..n).filter(|&i| self.needs_probe(i)).collect();
				self.resolve_group(&frontier);
			}
		}

		self.finalize()
	}

	/// Resolve the one-sided candidates one at a time, probing each candidate's
	/// unseen polarity on its own (the baseline strategy). Each satisfiable
	/// probe also harvests the others, so a witness can settle several
	/// candidates at once and the loop shrinks faster than one candidate per
	/// probe.
	fn resolve_per_candidate(&mut self) {
		let n = self.candidates.len();
		while let Some(i) = (0..n).find(|&i| self.needs_probe(i)) {
			self.probe_one(i);
		}
	}

	/// Resolve the one-sided candidates like [`Self::resolve_per_candidate`],
	/// but before each probe bias every still-one-sided candidate toward its
	/// unseen polarity. The probe still assumes only the single literal it
	/// targets, so it stays a cheap single-assumption solve; the phase bias
	/// merely steers its witness to flip the *other* one-sided candidates too,
	/// so one witness harvests many of them and the loop needs far fewer
	/// probes. The bias is a heuristic hint, so the classification it reaches
	/// is identical to the plain per-candidate strategy.
	fn resolve_per_candidate_phased(&mut self) {
		let n = self.candidates.len();
		while let Some(i) = (0..n).find(|&i| self.needs_probe(i)) {
			// Re-bias every still-one-sided candidate each round: harvesting and the
			// solver's own phase saving move the targets between probes.
			for j in 0..n {
				if self.needs_probe(j) {
					let unseen = self.unseen_lit(j);
					self.slv.suggest_phase(unseen);
				}
			}
			self.probe_one(i);
		}
		// Leave the solver's phase selection as we found it for the next probe.
		for candidate in self.candidates {
			self.slv.clear_phase(candidate.view);
		}
	}

	/// Probe candidate `i`'s unseen polarity on its own and settle it: a
	/// satisfiable probe witnesses the polarity (making `i` a facet and
	/// harvesting the others), an unsatisfiable one forces `i`, and an
	/// interrupted one gives up on `i`.
	fn probe_one(&mut self, i: usize) {
		let test = self.unseen_lit(i);
		match self.probe(&[test]) {
			Probe::Sat(values) => self.harvest(&values),
			Probe::Unsat(_) => self.force_to_seen(i),
			Probe::Unknown => self.track[i].gave_up = true,
		}
	}

	/// Resolve a group of one-sided candidates with a single bundled probe of
	/// all their unseen polarities, recursing on the unsatisfiable core to
	/// localize the forced ones.
	///
	/// Every member of `group` that is still one-sided on entry is settled
	/// before this returns; a sibling branch's satisfiable witness may settle
	/// some early, which the entry filter then skips. Correctness never rests
	/// on the core: a candidate becomes a facet only by being witnessed in its
	/// unseen polarity, and forced only by a probe — either
	/// [`Self::probe_one`] or a *singleton* core, whose validity (`base`
	/// together with the core's unseen literal is unsatisfiable) the solver
	/// guarantees even when the core is not minimal. A non-minimal core
	/// therefore only ever costs extra probes.
	fn resolve_group(&mut self, group: &[usize]) {
		let pending: Vec<usize> = group
			.iter()
			.copied()
			.filter(|&i| self.needs_probe(i))
			.collect();
		match pending.as_slice() {
			[] => {}
			// One candidate left: a plain unseen-polarity probe, no bundle needed.
			[only] => self.probe_one(*only),
			_ => {
				let tests: Vec<View<bool>> = pending.iter().map(|&i| self.unseen_lit(i)).collect();
				match self.probe(&tests) {
					// The bundle is jointly satisfiable, so the witness flips every
					// member to its unseen polarity: all of `pending` are facets.
					Probe::Sat(values) => self.harvest(&values),
					Probe::Unknown => {
						for &i in &pending {
							self.track[i].gave_up = true;
						}
					}
					Probe::Unsat(core_flags) => {
						let core: Vec<usize> = pending
							.iter()
							.copied()
							.zip(core_flags)
							.filter_map(|(i, used)| used.then_some(i))
							.collect();
						if let [only] = core.as_slice() {
							// A singleton core proves this candidate's unseen
							// polarity unreachable, so it is forced; the rest of the
							// bundle were not implicated by this conflict.
							self.force_to_seen(*only);
							let rest: Vec<usize> =
								pending.iter().copied().filter(|&i| i != *only).collect();
							self.resolve_group(&rest);
						} else if core.is_empty() || core.len() == pending.len() {
							// The core gives no usable split (it implicates nothing
							// or everything), so bisect what was probed. Each half is
							// re-probed, so correctness does not depend on the core.
							let mid = pending.len() / 2;
							self.resolve_group(&pending[..mid]);
							self.resolve_group(&pending[mid..]);
						} else {
							// A strict, multi-candidate core is jointly
							// unsatisfiable: recurse into it to localize the forced
							// candidates, then resolve the rest, which this conflict
							// did not implicate.
							let rest: Vec<usize> = pending
								.iter()
								.copied()
								.filter(|i| !core.contains(i))
								.collect();
							self.resolve_group(&core);
							self.resolve_group(&rest);
						}
					}
				}
			}
		}
	}

	/// Assemble a feasible [`FacetReport`] from the bookkeeping, taking carried
	/// candidates' classes verbatim.
	fn finalize(&self) -> FacetReport {
		let mut classes = Vec::with_capacity(self.modes.len());
		let mut facets = Vec::new();
		for (i, mode) in self.modes.iter().enumerate() {
			let class = match *mode {
				Mode::Probe => self.track[i].class(),
				Mode::Carry(class) => class,
			};
			if class == Class::Facet {
				facets.push(i);
			}
			classes.push((i, class));
		}
		FacetReport {
			feasible: true,
			classes,
			facets,
			probes: self.probes,
		}
	}
}

#[cfg(test)]
mod tests {
	use pindakaas::constraint::propositional_logic::Formula;

	use crate::{
		IntVal,
		actions::IntDecisionActions,
		facet::{
			Candidate, Chain, ChainReport, Class, Classifier, FacetReport, Mode, Strategy, Weight,
			compute_facets, compute_facets_bundled, recompute_facets, recompute_with,
			resolve_chain, weigh_facet, weigh_facet_probed, weigh_facets, weigh_facets_together,
			weight_of,
		},
		model::{Model, view::View as ModelView},
		solver::{BoolView, IntLitMeaning, Solver, Status, TerminationSignal, View},
	};

	/// Build a candidate from a solver view and a label.
	fn candidate(view: View<bool>, label: &str) -> Candidate {
		Candidate {
			label: label.to_owned(),
			description: String::new(),
			view,
		}
	}

	/// The labels of the facets in a report, in candidate order.
	fn facet_labels<'a>(report: &FacetReport, candidates: &'a [Candidate]) -> Vec<&'a str> {
		report
			.facets
			.iter()
			.map(|&i| candidates[i].label.as_str())
			.collect()
	}

	/// Reference classifier: probe each candidate's two polarities
	/// independently. This is the slow, obviously correct oracle that the
	/// harvesting classifier must agree with.
	fn brute_force(slv: &mut Solver, candidates: &[Candidate], base: &[View<bool>]) -> Vec<Class> {
		let sat = |slv: &mut Solver, test: View<bool>| {
			matches!(
				slv.solve_assuming(base.iter().copied().chain([test]), |_| {}, |_| {}),
				Status::Satisfied
			)
		};
		candidates
			.iter()
			.map(|c| {
				if let BoolView::Const(b) = c.view.0 {
					return if b {
						Class::ForcedTrue
					} else {
						Class::ForcedFalse
					};
				}
				match (sat(slv, c.view), sat(slv, !c.view)) {
					(true, true) => Class::Facet,
					(true, false) => Class::ForcedTrue,
					(false, true) => Class::ForcedFalse,
					(false, false) => Class::Undetermined,
				}
			})
			.collect()
	}

	/// Reference weigher: assert each facet in the given polarity and recount
	/// the facets from scratch with a full [`compute_facets`]. The incremental
	/// [`weigh_facets`] must agree with this on models that solve to
	/// completion.
	fn brute_force_weights(
		slv: &mut Solver,
		candidates: &[Candidate],
		base: &[View<bool>],
		report: &FacetReport,
		value: bool,
	) -> Vec<(usize, Weight)> {
		report
			.facets
			.iter()
			.map(|&i| {
				let literal = if value {
					candidates[i].view
				} else {
					!candidates[i].view
				};
				let mut extended = base.to_vec();
				extended.push(literal);
				let child = compute_facets(slv, candidates, &extended);
				(i, Weight::Exact(report.facets.len() - child.facets.len()))
			})
			.collect()
	}

	/// Cross-check every weigher on one model: the shared co-occurrence
	/// relation ([`weigh_facets_together`]) must report exactly the weights the
	/// per-facet recomputation ([`weigh_facets`]) does, and both must equal the
	/// brute-force reference — in both polarities. This is what makes the
	/// method a pure accelerator, like [`check_strategies_agree`] for the
	/// classification strategies.
	fn check_weighers_agree(
		slv: &mut Solver,
		candidates: &[Candidate],
		base: &[View<bool>],
		what: &str,
	) {
		let report = compute_facets(slv, candidates, base);
		let reference_true = brute_force_weights(slv, candidates, base, &report, true);
		let reference_false = brute_force_weights(slv, candidates, base, &report, false);
		assert_eq!(
			weigh_facets(slv, candidates, base, &report, true),
			reference_true,
			"recomputed weights, asserting true: {what}"
		);
		assert_eq!(
			weigh_facets(slv, candidates, base, &report, false),
			reference_false,
			"recomputed weights, asserting false: {what}"
		);

		// Both polarities of every facet, in `report.facets` order.
		let expected: Vec<(usize, Weight, Weight)> = reference_true
			.iter()
			.zip(&reference_false)
			.map(|(&(i, assert_true), &(j, assert_false))| {
				assert_eq!(i, j, "the references must agree on the facet order");
				(i, assert_true, assert_false)
			})
			.collect();
		let (together, _) = weigh_facets_together(slv, candidates, base, &report, &[]);
		assert_eq!(together, expected, "co-occurrence weights: {what}");

		// Weighing a subset must give those facets the same weights, in the
		// order asked for.
		if let Some(&last) = report.facets.last() {
			let (subset, _) = weigh_facets_together(slv, candidates, base, &report, &[last]);
			let expected_last: Vec<_> = expected.iter().copied().filter(|e| e.0 == last).collect();
			assert_eq!(subset, expected_last, "co-occurrence subset: {what}");
		}
	}

	/// A free Boolean decision is a facet, while a clause `x ∨ y ∨ z` still
	/// leaves each of its literals free to be true or false.
	#[test]
	fn clause_makes_all_literals_facets() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		let z = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into(), z.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, y), "y"),
			candidate(map.get(&mut slv, z), "z"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert!(report.feasible);
		assert_eq!(report.facets, vec![0, 1, 2]);
		assert!(report.classes.iter().all(|&(_, c)| c == Class::Facet));
	}

	/// A unit clause forces its literal (never a facet) while an unconstrained
	/// decision beside it remains a facet.
	#[test]
	fn unit_clause_forces_literal() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Atom(x)).post().unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, y), "y"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert!(report.feasible);
		assert_eq!(report.classes[0], (0, Class::ForcedTrue));
		assert_eq!(report.classes[1], (1, Class::Facet));
		assert_eq!(report.facets, vec![1]);
	}

	/// Under an exactly-one constraint each member is a facet, and asserting
	/// one member collapses the whole facet set: the asserted member is forced
	/// true and the others forced false.
	#[test]
	fn exactly_one_collapses_on_assertion() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![a.into(), b.into(), c.into()]))
			.post()
			.unwrap();
		for (p, q) in [(a, b), (a, c), (b, c)] {
			prb.proposition(Formula::Or(vec![(!p).into(), (!q).into()]))
				.post()
				.unwrap();
		}
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let av = map.get(&mut slv, a);
		let candidates = [
			candidate(av, "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(report.facets, vec![0, 1, 2]);

		// Assert `a = true`; the new base extends the (empty) parent base.
		let report = recompute_facets(&mut slv, &candidates, &[av], &report);
		assert!(report.feasible);
		assert!(report.facets.is_empty());
		assert_eq!(
			report.classes,
			vec![
				(0, Class::ForcedTrue),
				(1, Class::ForcedFalse),
				(2, Class::ForcedFalse),
			]
		);
	}

	/// A base that contradicts the model leaves no solution to classify
	/// against, so the report is infeasible with no facets or classes.
	#[test]
	fn infeasible_base_reports_infeasible() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let xv = map.get(&mut slv, x);
		let yv = map.get(&mut slv, y);
		let candidates = [candidate(xv, "x"), candidate(yv, "y")];

		// Assuming `¬x ∧ ¬y` contradicts the clause `x ∨ y`.
		let report = compute_facets(&mut slv, &candidates, &[!xv, !yv]);
		assert!(!report.feasible);
		assert!(report.facets.is_empty());
		assert!(report.classes.is_empty());
	}

	/// Facets come in symmetric pairs: if a view is a facet, so is its
	/// negation.
	#[test]
	fn facets_are_polarity_symmetric() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let xv = map.get(&mut slv, x);
		let candidates = [candidate(xv, "x"), candidate(!xv, "not_x")];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(report.facets, vec![0, 1]);
	}

	/// The set of facets is independent of the order in which the candidates
	/// are listed.
	#[test]
	fn report_is_order_invariant() {
		let build = || {
			let mut prb = Model::default();
			let x = prb.new_bool_decision();
			let y = prb.new_bool_decision();
			let z = prb.new_bool_decision();
			// `x` is forced; `y` and `z` stay free.
			prb.proposition(Formula::Atom(x)).post().unwrap();
			let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
			let views = [
				("x", map.get(&mut slv, x)),
				("y", map.get(&mut slv, y)),
				("z", map.get(&mut slv, z)),
			];
			(slv, views)
		};

		let (mut slv, views) = build();
		let forward: Vec<_> = views
			.iter()
			.map(|&(label, view)| candidate(view, label))
			.collect();
		let report = compute_facets(&mut slv, &forward, &[]);
		let mut forward_facets = facet_labels(&report, &forward);
		forward_facets.sort_unstable();

		let (mut slv, views) = build();
		let reversed: Vec<_> = views
			.iter()
			.rev()
			.map(|&(label, view)| candidate(view, label))
			.collect();
		let report = compute_facets(&mut slv, &reversed, &[]);
		let mut reversed_facets = facet_labels(&report, &reversed);
		reversed_facets.sort_unstable();

		assert_eq!(forward_facets, reversed_facets);
		assert_eq!(forward_facets, vec!["y", "z"]);
	}

	/// Asserting a facet only ever shrinks the facet set (monotonicity).
	#[test]
	fn asserting_a_facet_shrinks_the_set() {
		let mut prb = Model::default();
		let vars: Vec<_> = (0..4).map(|_| prb.new_bool_decision()).collect();
		// `at least one of the four`, with no upper bound, so each is a facet.
		prb.proposition(Formula::Or(vars.iter().map(|&v| v.into()).collect()))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let labels = ["a", "b", "c", "d"];
		let candidates: Vec<_> = vars
			.iter()
			.zip(labels)
			.map(|(&v, label)| candidate(map.get(&mut slv, v), label))
			.collect();

		let parent = compute_facets(&mut slv, &candidates, &[]);
		let parent_facets: Vec<_> = facet_labels(&parent, &candidates);
		assert_eq!(parent_facets, vec!["a", "b", "c", "d"]);

		// Assert the first candidate true.
		let base = [candidates[0].view];
		let child = recompute_facets(&mut slv, &candidates, &base, &parent);
		let child_facets = facet_labels(&child, &candidates);

		assert!(child.feasible);
		// The asserted candidate is forced; the rest remain facets.
		assert_eq!(child.classes[0], (0, Class::ForcedTrue));
		assert_eq!(child_facets, vec!["b", "c", "d"]);
		assert!(child_facets.iter().all(|f| parent_facets.contains(f)));
	}

	/// Asserting any reported facet, in either polarity, leaves the model
	/// satisfiable (a current facet can never be asserted into infeasibility).
	#[test]
	fn asserting_any_facet_stays_satisfiable() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![a.into(), b.into(), c.into()]))
			.post()
			.unwrap();
		for (p, q) in [(a, b), (a, c), (b, c)] {
			prb.proposition(Formula::Or(vec![(!p).into(), (!q).into()]))
				.post()
				.unwrap();
		}
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		for &i in &report.facets {
			for polarity in [candidates[i].view, !candidates[i].view] {
				let asserted = compute_facets(&mut slv, &candidates, &[polarity]);
				assert!(
					asserted.feasible,
					"asserting facet {} ({polarity:?}) made the model infeasible",
					candidates[i].label,
				);
			}
		}
	}

	/// The harvesting classifier agrees with the per-literal brute-force
	/// oracle.
	#[test]
	fn harvest_matches_brute_force() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		let d = prb.new_bool_decision();
		// A mix of facets and forced literals: `a ∨ b`, `c` forced, `d` forced
		// false, with `c -> d` removed so the classes differ across candidates.
		prb.proposition(Formula::Or(vec![a.into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Atom(c)).post().unwrap();
		prb.proposition(Formula::Not(Box::new(Formula::Atom(d))))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
			candidate(map.get(&mut slv, d), "d"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		let harvested: Vec<_> = report.classes.iter().map(|&(_, c)| c).collect();
		let reference = brute_force(&mut slv, &candidates, &[]);
		assert_eq!(harvested, reference);
		assert_eq!(
			harvested,
			vec![
				Class::Facet,
				Class::Facet,
				Class::ForcedTrue,
				Class::ForcedFalse,
			]
		);
	}

	/// Incremental recomputation reuses the parent classification for
	/// non-facets, but must reach exactly the same report as a full computation
	/// under the extended base. The unit clause makes `x` a forced non-facet
	/// that is carried over rather than re-probed.
	#[test]
	fn recompute_matches_full_compute() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		let z = prb.new_bool_decision();
		prb.proposition(Formula::Atom(x)).post().unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let yv = map.get(&mut slv, y);
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(yv, "y"),
			candidate(map.get(&mut slv, z), "z"),
		];

		let parent = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(facet_labels(&parent, &candidates), vec!["y", "z"]);

		// Asserting `y` carries `x`'s forced class while re-probing `y` and `z`.
		let base = [yv];
		let incremental = recompute_facets(&mut slv, &candidates, &base, &parent);
		let full = compute_facets(&mut slv, &candidates, &base);
		assert_eq!(incremental, full);
	}

	/// The phase-biased recompute that backs the weigh path reaches exactly the
	/// same report as the plain per-candidate recompute and a full computation
	/// under the tighter base, including the carried non-facet classes. This is
	/// the correctness guarantee that lets `weigh_facet` resolve with phase
	/// biasing.
	#[test]
	fn phased_recompute_matches_per_candidate_and_full() {
		// `x` forced true; `a`, `b`, `c` free under `at least one`, so asserting one
		// of them leaves the other two facets — a large child set, the weigh case.
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let free: Vec<_> = (0..3).map(|_| prb.new_bool_decision()).collect();
		prb.proposition(Formula::Atom(x)).post().unwrap();
		prb.proposition(Formula::Or(free.iter().map(|&v| v.into()).collect()))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, free[0]), "a"),
			candidate(map.get(&mut slv, free[1]), "b"),
			candidate(map.get(&mut slv, free[2]), "c"),
		];

		let parent = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(facet_labels(&parent, &candidates), vec!["a", "b", "c"]);

		// Assert `a` true: a low-weight facet that removes only itself.
		let base = [candidates[1].view];
		let plain = recompute_with(
			&mut slv,
			&candidates,
			&base,
			&parent,
			Strategy::PerCandidate,
		);
		let phased = recompute_with(
			&mut slv,
			&candidates,
			&base,
			&parent,
			Strategy::PhasedPerCandidate,
		);
		let full = compute_facets(&mut slv, &candidates, &base);
		assert_report_agrees(&phased, &plain, "phased recompute vs per-candidate");
		assert_report_agrees(&phased, &full, "phased recompute vs full computation");
		// `x` stays carried forced-true, `a` is forced, `b` and `c` remain facets.
		assert_eq!(phased.classes[0], (0, Class::ForcedTrue));
		assert_eq!(facet_labels(&phased, &candidates), vec!["b", "c"]);
	}

	/// Phase biasing settles a large post-assertion facet set in fewer probes
	/// than the plain per-candidate recompute, while reaching the same report —
	/// the saving that motivates phase biasing the weigh path. Each strategy
	/// runs on its own solver so the probe counts are not skewed by clauses
	/// the other run learned.
	#[test]
	fn phased_recompute_uses_fewer_probes_when_weighing() {
		// Six independent free Booleans: asserting one leaves the other five
		// facets, a large child set. Biasing the five toward their unseen polarity
		// lets one witness flip them all, where plain probing fans out.
		let build = || {
			let mut prb = Model::default();
			let vars: Vec<_> = (0..6).map(|_| prb.new_bool_decision()).collect();
			let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
			let candidates: Vec<_> = vars
				.iter()
				.enumerate()
				.map(|(i, &v)| candidate(map.get(&mut slv, v), &format!("v{i}")))
				.collect();
			(slv, candidates)
		};
		// The weigh path's modes: carry every parent class, re-open the facets.
		let weigh_modes = |parent: &FacetReport, n: usize| {
			let mut modes = vec![Mode::Probe; n];
			for &(i, class) in &parent.classes {
				modes[i] = Mode::Carry(class);
			}
			for &i in &parent.facets {
				modes[i] = Mode::Probe;
			}
			modes
		};

		let (mut slv_plain, cands_plain) = build();
		let parent_plain = compute_facets(&mut slv_plain, &cands_plain, &[]);
		let base_plain = [cands_plain[0].view];
		let modes_plain = weigh_modes(&parent_plain, cands_plain.len());
		let mut plain = Classifier::new(&mut slv_plain, &cands_plain, &base_plain, &modes_plain);
		let report_plain = plain.run(Strategy::PerCandidate);
		let probes_plain = plain.probes;

		let (mut slv_ph, cands_ph) = build();
		let parent_ph = compute_facets(&mut slv_ph, &cands_ph, &[]);
		let base_ph = [cands_ph[0].view];
		let modes_ph = weigh_modes(&parent_ph, cands_ph.len());
		let mut phased = Classifier::new(&mut slv_ph, &cands_ph, &base_ph, &modes_ph);
		let report_ph = phased.run(Strategy::PhasedPerCandidate);
		let probes_ph = phased.probes;

		assert_report_agrees(&report_ph, &report_plain, "phased vs per-candidate");
		// Asserting v0 forces it and leaves v1..v5 facets.
		assert_eq!(report_ph.facets.len(), 5);
		assert!(
			probes_ph < probes_plain,
			"phased used {probes_ph} probes, per-candidate {probes_plain}"
		);
	}

	/// An interrupted probe is reported honestly as [`Class::Undetermined`]
	/// rather than guessed as feasible or infeasible.
	#[test]
	fn interrupted_probe_is_undetermined() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		let z = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into(), z.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, y), "y"),
			candidate(map.get(&mut slv, z), "z"),
		];

		// A callback that always asks to stop interrupts every probe.
		slv.set_terminate_callback(Some(|| TerminationSignal::Terminate));
		let report = compute_facets(&mut slv, &candidates, &[]);

		assert!(report.feasible);
		assert!(report.facets.is_empty());
		assert!(
			report
				.classes
				.iter()
				.all(|&(_, c)| c == Class::Undetermined)
		);
	}

	/// Weights are the per-facet restrictiveness number: along the chain
	/// `a -> b -> c`, asserting `a` forces `b` and `c` (weight 3), asserting
	/// `b` forces `c` but frees `a` (weight 2), and asserting `c` frees both
	/// (weight 1). The incremental weigher must match the from-scratch
	/// reference.
	#[test]
	fn weights_match_brute_force_on_implication_chain() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		// `a -> b` and `b -> c`, written as clauses, leaving every variable free
		// in at least one solution so all three are facets.
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(report.facets, vec![0, 1, 2]);

		let weights = weigh_facets(&mut slv, &candidates, &[], &report, true);
		assert_eq!(
			weights,
			vec![
				(0, Weight::Exact(3)),
				(1, Weight::Exact(2)),
				(2, Weight::Exact(1)),
			]
		);
		assert_eq!(
			weights,
			brute_force_weights(&mut slv, &candidates, &[], &report, true)
		);
	}

	/// The two polarities of a facet remove different amounts of freedom. Along
	/// `a -> b -> c`, asserting the *true* polarity forces the earlier links
	/// (weights 3, 2, 1), while asserting the *false* polarity forces the later
	/// links (weights 1, 2, 3) — the mirror image. Both must match the
	/// from-scratch reference.
	#[test]
	fn weights_differ_by_polarity_on_the_chain() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(report.facets, vec![0, 1, 2]);

		let asserting_true = weigh_facets(&mut slv, &candidates, &[], &report, true);
		assert_eq!(
			asserting_true,
			vec![
				(0, Weight::Exact(3)),
				(1, Weight::Exact(2)),
				(2, Weight::Exact(1)),
			]
		);
		assert_eq!(
			asserting_true,
			brute_force_weights(&mut slv, &candidates, &[], &report, true)
		);

		let asserting_false = weigh_facets(&mut slv, &candidates, &[], &report, false);
		assert_eq!(
			asserting_false,
			vec![
				(0, Weight::Exact(1)),
				(1, Weight::Exact(2)),
				(2, Weight::Exact(3)),
			]
		);
		assert_eq!(
			asserting_false,
			brute_force_weights(&mut slv, &candidates, &[], &report, false)
		);
	}

	/// Weighing a single facet agrees with the corresponding entry of weighing
	/// the whole set: the per-facet primitive and the bulk helper share the
	/// same recomputation.
	#[test]
	fn weigh_facet_matches_the_bulk_weigher() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		let bulk = weigh_facets(&mut slv, &candidates, &[], &report, true);
		// Weighing just the middle facet reproduces its bulk weight (2) without
		// touching the others.
		let single = weigh_facet(&mut slv, &candidates, &[], &report, 1, true);
		assert_eq!(single, Weight::Exact(2));
		assert_eq!(
			Some((1, single)),
			bulk.iter().copied().find(|&(i, _)| i == 1)
		);
	}

	/// Weights are taken relative to the current base, not the empty one. Along
	/// `a -> b -> c` with `c` already asserted, only `a` and `b` are facets;
	/// asserting `a` then forces `b` (weight 2) while asserting `b` leaves `a`
	/// free (weight 1).
	#[test]
	fn weights_respect_a_non_empty_base() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let cv = map.get(&mut slv, c);
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(cv, "c"),
		];

		// With `c` asserted, `c` is forced and only `a` and `b` remain facets.
		let base = [cv];
		let report = compute_facets(&mut slv, &candidates, &base);
		assert_eq!(report.facets, vec![0, 1]);

		let weights = weigh_facets(&mut slv, &candidates, &base, &report, true);
		assert_eq!(weights, vec![(0, Weight::Exact(2)), (1, Weight::Exact(1))]);
		assert_eq!(
			weights,
			brute_force_weights(&mut slv, &candidates, &base, &report, true)
		);
	}

	/// Under an exactly-one constraint asserting any member forces every other
	/// member off, so each facet collapses the whole set: every weight equals
	/// the number of facets.
	#[test]
	fn exactly_one_weights_equal_the_facet_count() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![a.into(), b.into(), c.into()]))
			.post()
			.unwrap();
		for (p, q) in [(a, b), (a, c), (b, c)] {
			prb.proposition(Formula::Or(vec![(!p).into(), (!q).into()]))
				.post()
				.unwrap();
		}
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(report.facets, vec![0, 1, 2]);
		let weights = weigh_facets(&mut slv, &candidates, &[], &report, true);
		assert!(weights.iter().all(|&(_, w)| w == Weight::Exact(3)));
		assert_eq!(
			weights,
			brute_force_weights(&mut slv, &candidates, &[], &report, true)
		);
	}

	/// Under a single `at least one` clause with no upper bound, asserting a
	/// member removes only that member, so every weight is one.
	#[test]
	fn at_least_one_weights_are_one() {
		let mut prb = Model::default();
		let vars: Vec<_> = (0..4).map(|_| prb.new_bool_decision()).collect();
		prb.proposition(Formula::Or(vars.iter().map(|&v| v.into()).collect()))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let labels = ["a", "b", "c", "d"];
		let candidates: Vec<_> = vars
			.iter()
			.zip(labels)
			.map(|(&v, label)| candidate(map.get(&mut slv, v), label))
			.collect();

		let report = compute_facets(&mut slv, &candidates, &[]);
		assert_eq!(report.facets, vec![0, 1, 2, 3]);
		let weights = weigh_facets(&mut slv, &candidates, &[], &report, true);
		assert!(weights.iter().all(|&(_, w)| w == Weight::Exact(1)));
	}

	/// The weight is [`Weight::Unknown`] exactly when an interrupted re-probe
	/// leaves one of the parent's facets [`Class::Undetermined`], and exact
	/// otherwise. Tested directly on [`weight_of`] so it does not depend on
	/// when the solver consults its terminate callback (which varies by
	/// strategy and by what assignment the solver has cached or been biased
	/// toward).
	#[test]
	fn weight_is_unknown_only_when_a_parent_facet_is_undetermined() {
		let parent = FacetReport {
			feasible: true,
			classes: vec![(0, Class::Facet), (1, Class::Facet)],
			facets: vec![0, 1],
			probes: 0,
		};
		// Facet 0 became forced, facet 1's re-probe was interrupted: the weight is
		// not yet known.
		let interrupted = FacetReport {
			feasible: true,
			classes: vec![(0, Class::ForcedTrue), (1, Class::Undetermined)],
			facets: vec![],
			probes: 0,
		};
		assert_eq!(weight_of(&parent, &interrupted), Weight::Unknown);
		// Both facets resolved (0 forced, 1 still a facet): asserting removed one.
		let resolved = FacetReport {
			feasible: true,
			classes: vec![(0, Class::ForcedTrue), (1, Class::Facet)],
			facets: vec![1],
			probes: 0,
		};
		assert_eq!(weight_of(&parent, &resolved), Weight::Exact(1));
	}

	/// Interruption is honest but never wrong: weighing under a
	/// terminate-everything callback returns, for each facet, either
	/// [`Weight::Unknown`] or exactly the weight a clean run would. This must
	/// hold for the phase-biased recompute the weigh path uses, whose hinted
	/// witnesses can complete a probe even under the callback (so not every
	/// interrupted weight collapses to `Unknown`).
	#[test]
	fn interrupted_weighing_is_never_wrong() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		// `a -> b -> c`: every variable free in some solution, so all are facets
		// with distinct clean weights (3, 2, 1) — exact, varied reference values.
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		let truth = weigh_facets(&mut slv, &candidates, &[], &report, true);

		slv.set_terminate_callback(Some(|| TerminationSignal::Terminate));
		let interrupted = weigh_facets(&mut slv, &candidates, &[], &report, true);

		assert_eq!(
			interrupted.iter().map(|&(i, _)| i).collect::<Vec<_>>(),
			truth.iter().map(|&(i, _)| i).collect::<Vec<_>>()
		);
		for (&(_, clean), &(_, maybe)) in truth.iter().zip(&interrupted) {
			match maybe {
				Weight::Unknown => {}
				Weight::Exact(_) => assert_eq!(
					maybe, clean,
					"an interrupted weight, if reported at all, must be the true weight"
				),
			}
		}
	}

	/// Along `a -> b -> c` the weights fall 3, 2, 1 asserting true and rise
	/// 1, 2, 3 asserting false — the sharpest asymmetry in the suite, and the
	/// shape the recompute weigher is pinned on.
	#[test]
	fn weighers_agree_on_an_implication_chain() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];
		check_weighers_agree(&mut slv, &candidates, &[], "implication chain");
	}

	/// Under an exactly-one constraint asserting any member collapses the whole
	/// set, so every row is all-incompatible; asserting one false removes only
	/// itself. The two extremes of the weight range in one model.
	#[test]
	fn weighers_agree_on_exactly_one() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![a.into(), b.into(), c.into()]))
			.post()
			.unwrap();
		for (p, q) in [(a, b), (a, c), (b, c)] {
			prb.proposition(Formula::Or(vec![(!p).into(), (!q).into()]))
				.post()
				.unwrap();
		}
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];
		check_weighers_agree(&mut slv, &candidates, &[], "exactly one");
	}

	/// The relation is built under the base the report was computed with, so a
	/// non-empty base must narrow it exactly as it narrows the recomputation.
	#[test]
	fn weighers_agree_under_a_non_empty_base() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let cv = map.get(&mut slv, c);
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(cv, "c"),
		];
		check_weighers_agree(&mut slv, &candidates, &[cv], "non-empty base");
	}

	/// Candidates that are exact negations of each other occupy two matrix
	/// positions whose literals coincide, so a witness folds the same literal
	/// into both. Each must still count the other as removed.
	#[test]
	fn weighers_agree_on_polarity_symmetric_candidates() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let xv = map.get(&mut slv, x);
		let candidates = [
			candidate(xv, "x"),
			candidate(!xv, "not_x"),
			candidate(map.get(&mut slv, y), "y"),
		];
		check_weighers_agree(&mut slv, &candidates, &[], "polarity-symmetric candidates");
	}

	/// The same view listed twice must be counted twice: the weight ranges over
	/// facet *positions*, not over distinct literals, so a duplicated candidate
	/// adds one to every weight that removes it.
	#[test]
	fn weighers_agree_on_duplicate_candidate_views() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let xv = map.get(&mut slv, x);
		let candidates = [
			candidate(xv, "x"),
			candidate(xv, "x_again"),
			candidate(map.get(&mut slv, y), "y"),
		];
		check_weighers_agree(&mut slv, &candidates, &[], "duplicate candidate views");
	}

	/// Two exactly-one groups, a free Boolean and a cross-group implication:
	/// rows that collapse entirely, rows that remove only themselves, and rows
	/// that partially overlap, all in one relation.
	#[test]
	fn weighers_agree_on_a_composite_model() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		let d = prb.new_bool_decision();
		let e = prb.new_bool_decision();
		let f = prb.new_bool_decision();
		let free = prb.new_bool_decision();
		for group in [[a, b, c], [d, e, f]] {
			prb.proposition(Formula::Or(group.iter().map(|&v| v.into()).collect()))
				.post()
				.unwrap();
			for i in 0..group.len() {
				for j in (i + 1)..group.len() {
					prb.proposition(Formula::Or(vec![(!group[i]).into(), (!group[j]).into()]))
						.post()
						.unwrap();
				}
			}
		}
		prb.proposition(Formula::Or(vec![(!a).into(), d.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates: Vec<_> = [
			("a", a),
			("b", b),
			("c", c),
			("d", d),
			("e", e),
			("f", f),
			("free", free),
		]
		.into_iter()
		.map(|(label, view)| candidate(map.get(&mut slv, view), label))
		.collect();
		check_weighers_agree(&mut slv, &candidates, &[], "composite model");
	}

	/// Randomised cross-check: on small random models every weigher must agree,
	/// in both polarities. Deterministic (a fixed-seed linear congruential
	/// generator) so a failure is reproducible.
	#[test]
	fn weighers_agree_on_random_models() {
		let mut seed: u64 = 0x5eed_1234_9876_abcd;
		let mut next = move || {
			seed = seed
				.wrapping_mul(6_364_136_223_846_793_005)
				.wrapping_add(1_442_695_040_888_963_407);
			seed >> 33
		};
		for round in 0..40 {
			let vars = 3 + (next() % 3) as usize;
			let mut prb = Model::default();
			let decisions: Vec<_> = (0..vars).map(|_| prb.new_bool_decision()).collect();
			// A handful of random clauses of width two or three.
			for _ in 0..(2 + next() % 4) {
				let width = 2 + (next() % 2) as usize;
				let literals: Vec<_> = (0..width)
					.map(|_| {
						let v = decisions[(next() as usize) % vars];
						if next() % 2 == 0 {
							v.into()
						} else {
							(!v).into()
						}
					})
					.collect();
				prb.proposition(Formula::Or(literals)).post().unwrap();
			}
			let Ok((mut slv, map)): Result<(Solver, _), _> = prb.lower().to_solver() else {
				continue; // The model simplified to unsatisfiable.
			};
			let candidates: Vec<_> = decisions
				.iter()
				.enumerate()
				.map(|(i, &v)| candidate(map.get(&mut slv, v), &format!("x{i}")))
				.collect();
			if !compute_facets(&mut slv, &candidates, &[]).feasible {
				continue;
			}
			check_weighers_agree(&mut slv, &candidates, &[], &format!("random model {round}"));
		}
	}

	/// Sharing one relation is what saves the probes: on independent Booleans
	/// every weight is one, and a single witness per polarity settles every row
	/// — where the per-facet recomputation pays a feasibility probe for each of
	/// the `2|F|` rows on its own. Separate solvers so learned clauses do not
	/// skew the counts.
	#[test]
	fn co_occurrence_weighing_uses_fewer_probes() {
		let build = || {
			let mut prb = Model::default();
			let decisions: Vec<_> = (0..6).map(|_| prb.new_bool_decision()).collect();
			let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
			let candidates: Vec<_> = decisions
				.iter()
				.enumerate()
				.map(|(i, &v)| candidate(map.get(&mut slv, v), &format!("x{i}")))
				.collect();
			(slv, candidates)
		};

		let (mut slv, candidates) = build();
		let report = compute_facets(&mut slv, &candidates, &[]);
		let (together, shared_probes) =
			weigh_facets_together(&mut slv, &candidates, &[], &report, &[]);

		let (mut slv, candidates) = build();
		let report = compute_facets(&mut slv, &candidates, &[]);
		let mut separate_probes = 0;
		for &i in &report.facets {
			for value in [true, false] {
				separate_probes +=
					weigh_facet_probed(&mut slv, &candidates, &[], &report, i, value).1;
			}
		}

		assert!(
			together
				.iter()
				.all(|&(_, t, f)| t == Weight::Exact(1) && f == Weight::Exact(1))
		);
		assert!(
			shared_probes < separate_probes,
			"sharing the relation must cost fewer probes: {shared_probes} vs {separate_probes}"
		);
	}

	/// Interruption is honest but never wrong for the shared relation too:
	/// compatibility and incompatibility are permanent facts about the base, so
	/// a weight read off resolved cells is the weight a clean run would report,
	/// however many probes were cut short. Mirrors
	/// [`interrupted_weighing_is_never_wrong`] for the recompute weigher.
	#[test]
	fn interrupted_co_occurrence_weighing_is_never_wrong() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];

		let report = compute_facets(&mut slv, &candidates, &[]);
		let (truth, _) = weigh_facets_together(&mut slv, &candidates, &[], &report, &[]);

		slv.set_terminate_callback(Some(|| TerminationSignal::Terminate));
		let (interrupted, _) = weigh_facets_together(&mut slv, &candidates, &[], &report, &[]);

		assert_eq!(interrupted.len(), truth.len());
		for (&(i, clean_true, clean_false), &(j, maybe_true, maybe_false)) in
			truth.iter().zip(&interrupted)
		{
			assert_eq!(i, j);
			for (clean, maybe) in [(clean_true, maybe_true), (clean_false, maybe_false)] {
				match maybe {
					Weight::Unknown => {}
					Weight::Exact(_) => assert_eq!(
						maybe, clean,
						"an interrupted weight, if reported at all, must be the true weight"
					),
				}
			}
		}
	}

	/// Every non-baseline strategy must reach exactly the same report as plain
	/// per-candidate probing, and per-candidate must agree with the per-literal
	/// brute-force oracle. This is the correctness guarantee that makes both
	/// bundling and phase biasing pure accelerators. Only valid for feasible
	/// models, where every candidate is classified.
	/// Assert two [`FacetReport`]s agree on the classification. The probe count
	/// is deliberately excluded: every resolution strategy must reach the
	/// *same* verdict, and differ only in how many probes it took to get there
	/// — that difference is the reason the accelerators exist.
	fn assert_report_agrees(actual: &FacetReport, expected: &FacetReport, what: &str) {
		assert_eq!(actual.feasible, expected.feasible, "{what}: feasibility");
		assert_eq!(actual.classes, expected.classes, "{what}: classes");
		assert_eq!(actual.facets, expected.facets, "{what}: facets");
	}

	fn check_strategies_agree(slv: &mut Solver, candidates: &[Candidate], base: &[View<bool>]) {
		let per_candidate = compute_facets(slv, candidates, base);
		let bundled = compute_facets_bundled(slv, candidates, base);
		assert_report_agrees(&bundled, &per_candidate, "bundled vs per-candidate");
		// Phase biasing only hints the solver's branching, so its report must match.
		let modes = vec![Mode::Probe; candidates.len()];
		let phased =
			Classifier::new(slv, candidates, base, &modes).run(Strategy::PhasedPerCandidate);
		assert_report_agrees(&phased, &per_candidate, "phased vs per-candidate");
		let reference = brute_force(slv, candidates, base);
		let per_candidate_classes: Vec<Class> =
			per_candidate.classes.iter().map(|&(_, c)| c).collect();
		assert_eq!(
			per_candidate_classes, reference,
			"per-candidate classes must equal the brute-force reference"
		);
	}

	/// A clause `x ∨ y ∨ z` leaves every literal a facet: assuming all three
	/// unseen polarities at once is satisfiable, so bundling settles them in
	/// one probe.
	#[test]
	fn bundled_matches_on_a_clause() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		let z = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into(), z.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, y), "y"),
			candidate(map.get(&mut slv, z), "z"),
		];
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// A unit clause forces `x`. Bundling learns it from a singleton core (only
	/// `x`'s flipped polarity is in the conflict), exercising the singleton
	/// arm.
	#[test]
	fn bundled_matches_on_a_unit_clause() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Atom(x)).post().unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, y), "y"),
		];
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// Under exactly-one over `{a, b, c}` the bundle of all unseen polarities
	/// is jointly unsatisfiable, so bundling must split on the core (a partial
	/// core followed by a bisection of the remainder) and still reach the
	/// all-facets report.
	#[test]
	fn bundled_matches_on_exactly_one() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![a.into(), b.into(), c.into()]))
			.post()
			.unwrap();
		for (p, q) in [(a, b), (a, c), (b, c)] {
			prb.proposition(Formula::Or(vec![(!p).into(), (!q).into()]))
				.post()
				.unwrap();
		}
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// An implication chain `a -> b -> c` keeps all three free in some
	/// solution, a mix of satisfiable and unsatisfiable sub-bundles.
	#[test]
	fn bundled_matches_on_an_implication_chain() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// A mix of facets and literals forced in both polarities, so bundling has
	/// to confirm facets, force a true, and force a false in one pass.
	#[test]
	fn bundled_matches_on_a_mixed_model() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		let d = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![a.into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Atom(c)).post().unwrap();
		prb.proposition(Formula::Not(Box::new(Formula::Atom(d))))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
			candidate(map.get(&mut slv, d), "d"),
		];
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// A richer model: two exactly-one groups, a free Boolean, and a
	/// cross-group implication. It interleaves satisfiable bundles with core
	/// splits and drives the recursion deeper than any single shape above.
	#[test]
	fn bundled_matches_on_a_composite_model() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		let d = prb.new_bool_decision();
		let e = prb.new_bool_decision();
		let f = prb.new_bool_decision();
		let free = prb.new_bool_decision();
		for group in [[a, b, c], [d, e, f]] {
			prb.proposition(Formula::Or(group.iter().map(|&v| v.into()).collect()))
				.post()
				.unwrap();
			for i in 0..group.len() {
				for j in (i + 1)..group.len() {
					prb.proposition(Formula::Or(vec![(!group[i]).into(), (!group[j]).into()]))
						.post()
						.unwrap();
				}
			}
		}
		// Link the two groups so a satisfiable bundle in one constrains the other.
		prb.proposition(Formula::Or(vec![(!a).into(), d.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates: Vec<_> = [
			("a", a),
			("b", b),
			("c", c),
			("d", d),
			("e", e),
			("f", f),
			("free", free),
		]
		.into_iter()
		.map(|(label, view)| candidate(map.get(&mut slv, view), label))
		.collect();
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// Candidates that are exact negations of each other share an unseen
	/// literal inside a bundle (a duplicated assumption). Bundling must still
	/// classify both as facets, exactly as the per-candidate strategy does.
	#[test]
	fn bundled_matches_on_polarity_symmetric_candidates() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let xv = map.get(&mut slv, x);
		let candidates = [candidate(xv, "x"), candidate(!xv, "not_x")];
		check_strategies_agree(&mut slv, &candidates, &[]);
	}

	/// Bundling must respect a non-empty base. Along `a -> b -> c` with `b`
	/// asserted, `b` and `c` are forced true while `a` stays a facet.
	#[test]
	fn bundled_matches_under_a_non_empty_base() {
		let mut prb = Model::default();
		let a = prb.new_bool_decision();
		let b = prb.new_bool_decision();
		let c = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![(!a).into(), b.into()]))
			.post()
			.unwrap();
		prb.proposition(Formula::Or(vec![(!b).into(), c.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let bv = map.get(&mut slv, b);
		let candidates = [
			candidate(map.get(&mut slv, a), "a"),
			candidate(bv, "b"),
			candidate(map.get(&mut slv, c), "c"),
		];
		check_strategies_agree(&mut slv, &candidates, &[bv]);
	}

	/// An infeasible base yields the same infeasible report from either
	/// strategy: no facets, no classes. (The brute-force helper classifies
	/// against an empty solution set differently, so it is not used here.)
	#[test]
	fn bundled_reports_infeasible_base() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let xv = map.get(&mut slv, x);
		let yv = map.get(&mut slv, y);
		let candidates = [candidate(xv, "x"), candidate(yv, "y")];

		let bundled = compute_facets_bundled(&mut slv, &candidates, &[!xv, !yv]);
		let per_candidate = compute_facets(&mut slv, &candidates, &[!xv, !yv]);
		assert_eq!(bundled, per_candidate);
		assert!(!bundled.feasible);
		assert!(bundled.facets.is_empty());
		assert!(bundled.classes.is_empty());
	}

	/// When the very first probe is interrupted, bundling reports every
	/// candidate as undetermined, exactly as the per-candidate strategy does.
	#[test]
	fn bundled_interrupted_is_undetermined() {
		let mut prb = Model::default();
		let x = prb.new_bool_decision();
		let y = prb.new_bool_decision();
		let z = prb.new_bool_decision();
		prb.proposition(Formula::Or(vec![x.into(), y.into(), z.into()]))
			.post()
			.unwrap();
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = [
			candidate(map.get(&mut slv, x), "x"),
			candidate(map.get(&mut slv, y), "y"),
			candidate(map.get(&mut slv, z), "z"),
		];

		slv.set_terminate_callback(Some(|| TerminationSignal::Terminate));
		let report = compute_facets_bundled(&mut slv, &candidates, &[]);
		assert!(report.feasible);
		assert!(report.facets.is_empty());
		assert!(
			report
				.classes
				.iter()
				.all(|&(_, c)| c == Class::Undetermined)
		);
	}

	/// Bundling resolves a facet-heavy candidate set in the fewest possible
	/// probes — one feasibility probe and one satisfiable bundle — where
	/// per-candidate probing fans out across the candidates. The report is
	/// identical either way; only the probe count differs.
	#[test]
	fn bundled_uses_fewer_probes_when_facets_dominate() {
		// Six independent free Booleans: every candidate is a facet, and assuming
		// all six unseen polarities at once is satisfiable.
		let build = || {
			let mut prb = Model::default();
			let vars: Vec<_> = (0..6).map(|_| prb.new_bool_decision()).collect();
			let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
			let candidates: Vec<_> = vars
				.iter()
				.enumerate()
				.map(|(i, &v)| candidate(map.get(&mut slv, v), &format!("v{i}")))
				.collect();
			(slv, candidates)
		};

		let (mut slv_pc, cands_pc) = build();
		let modes_pc = vec![Mode::Probe; cands_pc.len()];
		let mut per_candidate = Classifier::new(&mut slv_pc, &cands_pc, &[], &modes_pc);
		let report_pc = per_candidate.run(Strategy::PerCandidate);
		let probes_pc = per_candidate.probes;

		let (mut slv_b, cands_b) = build();
		let modes_b = vec![Mode::Probe; cands_b.len()];
		let mut bundled = Classifier::new(&mut slv_b, &cands_b, &[], &modes_b);
		let report_b = bundled.run(Strategy::Bundled);
		let probes_b = bundled.probes;

		assert_report_agrees(&report_b, &report_pc, "bundled vs per-candidate");
		assert_eq!(report_b.facets.len(), 6);
		// The theoretical minimum: feasibility probe plus one satisfiable bundle.
		assert_eq!(probes_b, 2);
		assert!(
			probes_b < probes_pc,
			"bundled used {probes_b} probes, per-candidate {probes_pc}"
		);
	}

	/// Reference chain resolver: probe every rung's two polarities
	/// independently and read off the reachable range and facet band, the
	/// obviously correct oracle that [`resolve_chain`]'s binary searches must
	/// agree with.
	/// Assert that a [`resolve_chain`] report agrees with the brute-force
	/// reference on everything semantic. The probe count is deliberately
	/// excluded — the whole point of the binary search is that it uses fewer
	/// probes than the reference — and the brackets are checked for
	/// consistency instead: a completed resolution must pin both endpoints
	/// exactly, which in turn makes `certain_band` and `possible_band`
	/// collapse onto `band`.
	fn assert_chain_agrees(actual: &ChainReport, expected: &ChainReport) {
		assert_eq!(actual.feasible, expected.feasible, "feasibility");
		assert_eq!(actual.range, expected.range, "range");
		assert_eq!(actual.band, expected.band, "band");
		assert_eq!(actual.interrupted, expected.interrupted, "interrupted");
		if let Some((vmin, vmax)) = actual.range {
			assert_eq!(actual.vmin_bounds, Some((vmin, vmin)), "vmin pinned");
			assert_eq!(actual.vmax_bounds, Some((vmax, vmax)), "vmax pinned");
			assert_eq!(actual.certain_band(), actual.band, "certain band");
			assert_eq!(actual.possible_band(), actual.band, "possible band");
		}
	}

	fn brute_force_chain(slv: &mut Solver, chain: &Chain, base: &[View<bool>]) -> ChainReport {
		let sat = |slv: &mut Solver, test: View<bool>| {
			matches!(
				slv.solve_assuming(base.iter().copied().chain([test]), |_| {}, |_| {}),
				Status::Satisfied
			)
		};
		if !matches!(
			slv.solve_assuming(base.iter().copied(), |_| {}, |_| {}),
			Status::Satisfied
		) {
			return ChainReport {
				feasible: false,
				range: None,
				band: None,
				interrupted: false,
				vmin_bounds: None,
				vmax_bounds: None,
				probes: 0,
			};
		}
		// Enumerate the reachable values of `q` one at a time.
		let mut reachable = Vec::new();
		for v in chain.lb..=chain.ub {
			let eq = chain.q.lit(slv, IntLitMeaning::Eq(v));
			if sat(slv, eq) {
				reachable.push(v);
			}
		}
		let Some(&vmin) = reachable.first() else {
			// No value reachable — cannot happen once `base` is satisfiable, but
			// report nothing to bound rather than panic.
			return ChainReport {
				feasible: true,
				range: None,
				band: None,
				interrupted: false,
				vmin_bounds: None,
				vmax_bounds: None,
				probes: 0,
			};
		};
		let vmax = *reachable.last().unwrap();
		let band = (vmin < vmax).then_some((vmin, vmax - 1));
		ChainReport {
			feasible: true,
			range: Some((vmin, vmax)),
			band,
			interrupted: false,
			vmin_bounds: Some((vmin, vmin)),
			vmax_bounds: Some((vmax, vmax)),
			probes: 0,
		}
	}

	/// Build a solver over a free integer quantity `q` with declared domain
	/// `lb..=ub` (the chain's search interval), after applying `setup` to
	/// constrain which values are reachable, together with a chain over `q`.
	fn int_chain(
		lb: IntVal,
		ub: IntVal,
		setup: impl FnOnce(&mut Model, ModelView<IntVal>),
	) -> (Solver, Chain) {
		let mut prb = Model::default();
		let q = prb.new_int_decision(lb..=ub);
		setup(&mut prb, q);
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let chain = Chain {
			label: "q".to_owned(),
			description: String::new(),
			q: map.get(&mut slv, q),
			lb,
			ub,
		};
		(slv, chain)
	}

	/// A free quantity `q in 0..3`: every interior threshold `q <= 0`, `q <=
	/// 1`, `q <= 2` is a facet, while `q <= 3` is forced true.
	#[test]
	fn free_chain_makes_interior_thresholds_facets() {
		let (mut slv, chain) = int_chain(0, 3, |_, _| {});
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert!(report.feasible);
		assert_eq!(report.range, Some((0, 3)));
		assert_eq!(report.band, Some((0, 2)));
		assert_chain_agrees(&report, &brute_force_chain(&mut slv, &chain, &[]));
	}

	/// A quantity whose domain does not start at zero: the range and band are
	/// reported in the quantity's own value terms.
	#[test]
	fn chain_over_a_shifted_domain_resolves() {
		let (mut slv, chain) = int_chain(5, 8, |_, _| {});
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert_eq!(report.range, Some((5, 8)));
		assert_eq!(report.band, Some((5, 7)));
		assert_chain_agrees(&report, &brute_force_chain(&mut slv, &chain, &[]));
	}

	/// When the lowest values are infeasible (e.g. a pigeonhole soft constraint
	/// where `q = 0` cannot be reached), the band starts above zero: the worked
	/// example with `vmin = 1`, `vmax = 3`, band `q <= 1 .. q <= 2`.
	#[test]
	fn pigeonhole_chain_softens_before_a_facet() {
		let (mut slv, chain) = int_chain(0, 3, |prb, q| {
			// `q <= 0` is unreachable: the quantity is at least 1.
			prb.linear(q).ge(1).post().unwrap();
		});
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert_eq!(report.range, Some((1, 3)));
		assert_eq!(report.band, Some((1, 2)));
		assert_chain_agrees(&report, &brute_force_chain(&mut slv, &chain, &[]));
	}

	/// A determined quantity (`vmin == vmax`) has an empty facet band: no
	/// threshold splits the solutions.
	#[test]
	fn determined_chain_has_no_facets() {
		let (mut slv, chain) = int_chain(0, 3, |prb, q| {
			// Pin the quantity to exactly 1.
			prb.linear(q).eq(1).post().unwrap();
		});
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert_eq!(report.range, Some((1, 1)));
		assert_eq!(report.band, None);
		assert_chain_agrees(&report, &brute_force_chain(&mut slv, &chain, &[]));
	}

	/// A base that makes the model infeasible reports an infeasible chain.
	#[test]
	fn infeasible_chain_reports_infeasible() {
		let (mut slv, chain) = int_chain(0, 3, |_, _| {});
		// Assume `q >= 4`, impossible for a 0..3 quantity, so the base is UNSAT.
		let impossible = chain.q.lit(&mut slv, IntLitMeaning::GreaterEq(4));
		let report = resolve_chain(&mut slv, &chain, &[impossible]);
		assert!(!report.feasible);
		assert_eq!(report.range, None);
		assert_eq!(report.band, None);
	}

	/// An interrupted probe is reported honestly with no range or band, rather
	/// than a guessed boundary.
	#[test]
	fn interrupted_chain_is_reported_honestly() {
		let (mut slv, chain) = int_chain(0, 3, |_, _| {});
		slv.set_terminate_callback(Some(|| TerminationSignal::Terminate));
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert!(report.interrupted);
		assert_eq!(report.range, None);
		assert_eq!(report.band, None);
	}

	/// An interrupted resolution still reports what it proved. The binary
	/// searches maintain a sound bracket on each endpoint, so however early the
	/// interrupt lands, the brackets must *contain* the true endpoints and the
	/// certain band must be a *subset* of the true band — a partial answer that
	/// is never wrong, only incomplete.
	///
	/// The terminate callback fires after a varying number of invocations,
	/// which cuts the search off at different points; the invariant is
	/// asserted at every one of them rather than pinning one particular
	/// bracket, since when the solver consults the callback is not part of its
	/// contract.
	#[test]
	fn an_interrupted_chain_reports_sound_partial_bounds() {
		// The reference answer, resolved without interference.
		let (mut slv, chain) = int_chain(0, 7, |_, _| {});
		let full = resolve_chain(&mut slv, &chain, &[]);
		let (vmin, vmax) = full.range.expect("the reference chain resolves");
		let (band_lo, band_hi) = full.band.expect("the reference chain has a band");

		for budget in 0..24 {
			let (mut slv, chain) = int_chain(0, 7, |_, _| {});
			let calls = std::cell::Cell::new(0_usize);
			slv.set_terminate_callback(Some(move || {
				calls.set(calls.get() + 1);
				if calls.get() > budget {
					TerminationSignal::Terminate
				} else {
					TerminationSignal::Continue
				}
			}));
			let report = resolve_chain(&mut slv, &chain, &[]);
			if !report.interrupted {
				// Enough budget to finish: the answer must be the exact one.
				assert_eq!(report.range, full.range, "budget {budget}: range");
				assert_eq!(report.band, full.band, "budget {budget}: band");
				continue;
			}
			// Interrupted: whatever it reports must bracket the truth.
			if let Some((lo, hi)) = report.vmin_bounds {
				assert!(
					lo <= vmin && vmin <= hi,
					"budget {budget}: vmin {vmin} outside reported bracket [{lo}, {hi}]"
				);
			}
			if let Some((lo, hi)) = report.vmax_bounds {
				assert!(
					lo <= vmax && vmax <= hi,
					"budget {budget}: vmax {vmax} outside reported bracket [{lo}, {hi}]"
				);
			}
			if let Some((lo, hi)) = report.certain_band() {
				assert!(
					band_lo <= lo && hi <= band_hi,
					"budget {budget}: certain band [{lo}, {hi}] escapes the true band \
					 [{band_lo}, {band_hi}]"
				);
			}
			if let Some((lo, hi)) = report.possible_band() {
				assert!(
					lo <= band_lo && band_hi <= hi,
					"budget {budget}: possible band [{lo}, {hi}] does not contain the true \
					 band [{band_lo}, {band_hi}]"
				);
			}
		}
	}

	/// The two binary searches resolve a wide domain in `O(log(ub - lb))`
	/// probes, far fewer than the one-probe-per-value a naive scan would need.
	#[test]
	fn a_chain_resolves_in_logarithmically_many_probes() {
		let (mut slv, chain) = int_chain(0, 63, |_, _| {});
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert_eq!(report.range, Some((0, 63)));
		// One feasibility probe plus two searches over 64 values: comfortably
		// under the 64 a value-by-value scan would take.
		assert!(
			report.probes <= 2 * 7 + 1,
			"resolving a 64-value domain took {} probes",
			report.probes
		);
	}

	/// The payoff of on-demand bounds: a wide-domain quantity resolves to its
	/// exact endpoints in a logarithmic number of probes, with nothing
	/// materialised — the old per-value rung encoding could not build this at
	/// all.
	#[test]
	fn wide_domain_chain_resolves_without_materialisation() {
		let (mut slv, chain) = int_chain(0, 1_000_000, |_, _| {});
		let report = resolve_chain(&mut slv, &chain, &[]);
		assert_eq!(report.range, Some((0, 1_000_000)));
		assert_eq!(report.band, Some((0, 999_999)));
		// Two binary searches over ~2^20 values: a few dozen probes, not a
		// million rungs.
		assert!(
			report.probes <= 2 * 21 + 1,
			"resolving a million-value domain took {} probes",
			report.probes
		);
	}

	/// Asserting a chain bound clamps the band from one end: pinning `q <= 1`
	/// collapses the band to the determined value, while pinning `q >= 1` only
	/// lifts its lower end. The bound literal is minted on demand, as the
	/// session does when a user asserts it.
	#[test]
	fn asserting_a_chain_bound_clamps_the_band() {
		let (mut slv, chain) = int_chain(0, 3, |_, _| {});
		// Pin q <= 1: vmax drops to 1, leaving the determined value 1.
		let upper_bound = chain.q.lit(&mut slv, IntLitMeaning::Less(2));
		let upper = resolve_chain(&mut slv, &chain, &[upper_bound]);
		assert_eq!(upper.range, Some((0, 1)));
		assert_eq!(upper.band, Some((0, 0)));
		// Pin q >= 1: vmin rises to 1.
		let lower_bound = chain.q.lit(&mut slv, IntLitMeaning::GreaterEq(1));
		let lower = resolve_chain(&mut slv, &chain, &[lower_bound]);
		assert_eq!(lower.range, Some((1, 3)));
		assert_eq!(lower.band, Some((1, 2)));
	}
}
