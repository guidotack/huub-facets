//! A headless facet-exploration session: the pure state machine shared by every
//! front-end (the `huub facet` CLI and the WebAssembly bindings).
//!
//! [`Session`] owns one persistent [`Solver`] together with the candidate set,
//! the facet chains, an assumption stack the caller grows by asserting facets
//! or chain bounds, and a per-depth cache of the computed [`FacetReport`]s and
//! [`ChainReport`]s. Growing the stack recomputes the reports incrementally and
//! caches them at the new depth; withdrawing an assertion is a cache pop with
//! no solving. All classification is delegated to the functions in the parent
//! [`facet`](crate::facet) module; this type only sequences them and validates
//! the assertions a caller is allowed to make.
//!
//! # Relation to the paper
//!
//! The assumption stack is the *track* `δ = ⟨f_1, …, f_m⟩` of *Faceted
//! Navigation for Constraint Programming* (§"Facets for CSPs"), and the
//! instance it induces, `I^δ = I ∪ n(f_1) ∪ … ∪ n(f_m)`, is the model under
//! those assumptions. The correspondence runs through the whole type:
//!
//! - [`Session::assert`] and [`Session::assert_chain`] are navigation steps,
//!   extending `δ` to `⟨δ, f⟩`. Both refuse anything that is not a current
//!   facet, so by Thm. 7 (Thm. 14 for a chain bound) the new instance is
//!   satisfiable without a check: the stack only ever holds a *safe* track, one
//!   of the paper's `Δ_s^I`.
//! - [`Session::withdraw`] takes one step back along `δ`, and
//!   [`Session::reset`] returns to the empty track `ε`. A *redirection* — one
//!   of the paper's `R(δ, f)`, dropping earlier steps to make an unavailable
//!   facet available again — is a caller-level sequence of withdrawals; the
//!   session provides the primitive, not the search for which steps to undo.
//!   Both are cache pops that cost no solving, which is what makes revising a
//!   decision cheap.
//! - [`Session::weigh`] computes the facet-counting weight `ω_{#F}` (Def. 9,
//!   Def. 10) of the available facets under the current `δ`, in the
//!   candidate-counted convention of [`Weight`](super::Weight).
//!
//! The report cache is what keeps a step incremental: `reports[d]` holds the
//! facets of `I^δ` for the first `d` steps of `δ`, so a step re-probes only the
//! previous facet set (monotonicity) and a withdrawal re-probes nothing.
//!
//! The session deliberately carries *no* presentation state — no output stream,
//! no FlatZinc instance, no value formatting. A front-end pairs a `Session`
//! with whatever rendering context it needs (a terminal writer, a JSON
//! serializer) and reads the session's reports to display them. Solutions are
//! delivered through [`Session::solve_current`], which hands the caller a
//! [`Solution`] to read out however it likes.

use std::time::{Duration, Instant};

use super::{
	Candidate, Chain, ChainReport, Class, FacetReport, Strategy, WeighMethod, Weight,
	compute_facets_with, recompute_facets_with, resolve_chain, weigh_facet_probed_with,
	weigh_facets_together,
};
use crate::{
	IntVal,
	actions::IntDecisionActions,
	solver::{IntLitMeaning, Solution, Solver, Status, View},
};

/// A single assertion on the session stack: either a Boolean facet pinned to a
/// polarity, or a bound pinned on a chain's quantity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StackEntry {
	/// The candidate at this index was asserted to the given value.
	Facet {
		/// Index into [`Session::candidates`].
		index: usize,
		/// The polarity the candidate was asserted to.
		value: bool,
	},
	/// A bound on chain `chain`'s quantity: `q <= threshold` when `le`, else
	/// `q >= threshold`. The order-encoding literal for the bound is minted
	/// when the bound is asserted (see [`Session::assert_chain`]) and stored
	/// here, so lowering it to the assumption base is a plain read.
	ChainBound {
		/// Index into [`Session::chains`].
		chain: usize,
		/// `true` for `q <= threshold`, `false` for `q >= threshold`.
		le: bool,
		/// The threshold value in the quantity's own terms.
		threshold: IntVal,
		/// The minted order-encoding literal the bound pins.
		lit: View<bool>,
	},
}

/// The facets an assertion removed, partitioned by *why* each one left the set.
///
/// A facet stops being a facet for one of two definite reasons — it becomes
/// cautious (true in every remaining solution) or non-brave (false in every
/// remaining solution) — or, under a time limit, because its re-probe was
/// interrupted and the reason is genuinely unknown. The indices in each group
/// are positions in [`Session::candidates`], in ascending order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RemovalBreakdown {
	/// Facets now true in every remaining solution (a backbone literal).
	pub cautious: Vec<usize>,
	/// Facets now false in every remaining solution.
	pub non_brave: Vec<usize>,
	/// Facets a time-limited re-probe could not decide.
	pub undetermined: Vec<usize>,
}

impl RemovalBreakdown {
	/// The total number of facets removed.
	pub fn total(&self) -> usize {
		self.cautious.len() + self.non_brave.len() + self.undetermined.len()
	}
}

/// What one facet operation cost: the probes it issued, the wall-clock time it
/// took, and the search effort the solver spent inside those probes.
///
/// The solver counters are *deltas* taken across the operation, read from
/// [`Solver::solver_statistics`], so they attribute work to the operation that
/// caused it rather than to the session as a whole.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct OpStats {
	/// Oracle probes issued (calls to `solve_assuming`).
	pub probes: usize,
	/// Wall-clock time the operation took.
	pub time: Duration,
	/// Conflicts the solver encountered during the operation.
	pub conflicts: u64,
	/// Propagator invocations during the operation.
	pub propagations: u64,
}

impl OpStats {
	/// Fold another operation's cost into this one, for running totals.
	fn accumulate(&mut self, other: &OpStats) {
		self.probes += other.probes;
		self.time += other.time;
		self.conflicts += other.conflicts;
		self.propagations += other.propagations;
	}
}

/// The cost of the facet operations a [`Session`] has performed.
///
/// Front-ends surface this as solver statistics; the evaluation harness uses it
/// to separate the one-off classification cost from the per-step navigation
/// cost that determines whether exploration feels interactive.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct SessionStats {
	/// The initial classification performed by [`Session::new`], including the
	/// initial chain resolutions. Paid once.
	pub init: OpStats,
	/// The most recent navigation step (an `assert` or `assert_chain`), or the
	/// default if no assertion has been made. This is the latency that decides
	/// whether exploration feels interactive.
	pub last_step: OpStats,
	/// Every navigation step so far, accumulated.
	pub steps_total: OpStats,
	/// The number of navigation steps performed.
	pub steps: usize,
	/// The most recent [`Session::weigh`] call, or the default if none was
	/// made.
	pub last_weigh: OpStats,
	/// Every weighing call so far, accumulated.
	pub weigh_total: OpStats,
	/// The chain resolutions inside the most recent operation, counted
	/// separately because chains dominate cost when present.
	pub last_chains: OpStats,
}

impl SessionStats {
	/// Everything the session has spent: classification, navigation and
	/// weighing.
	pub fn total(&self) -> OpStats {
		let mut total = self.init;
		total.accumulate(&self.steps_total);
		total.accumulate(&self.weigh_total);
		total
	}
}

/// Which [`Strategy`] each kind of session operation resolves its candidates
/// with.
///
/// The [`Default`] is what the session is tuned for and what every front-end
/// should use; each field is documented with why. The struct is public so an
/// evaluation can vary one accelerator at a time and measure what it saves —
/// the classification is identical either way, only the probe count differs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Strategies {
	/// The initial classification. This is the largest one — the full candidate
	/// set, where facets typically dominate — so a satisfiable bundle settles
	/// many candidates in one probe.
	pub init: Strategy,
	/// Each navigation step. [`recompute_facets`](super::recompute_facets)
	/// re-examines a small, often collapsing facet set, where bundling would
	/// tend to probe more, not less.
	pub step: Strategy,
	/// Each weighing recomputation. A low-weight facet leaves a large child
	/// set, which phase biasing settles in far fewer probes while keeping every
	/// probe a cheap single-assumption solve. Only consulted by
	/// [`WeighMethod::Recompute`]; the co-occurrence weigher does its own
	/// phase biasing.
	pub weigh: Strategy,
	/// How [`Session::weigh`] derives a whole set of weights. The default
	/// shares one co-occurrence relation across every facet and both
	/// polarities, which needs far fewer probes than weighing each facet on its
	/// own.
	pub weigh_method: WeighMethod,
}

impl Default for Strategies {
	fn default() -> Self {
		Self {
			init: Strategy::Bundled,
			step: Strategy::PerCandidate,
			weigh: Strategy::PhasedPerCandidate,
			weigh_method: WeighMethod::CoOccurrence,
		}
	}
}

/// A headless facet-exploration session over a single lowered model.
///
/// The session keeps one persistent [`Solver`] so its learned clauses are
/// reused across every probe. The assumption stack and the per-depth report
/// cache stay in lock-step: `reports[d]` holds the facets that hold after the
/// first `d` assertions on `stack`, so withdrawing an assertion is a cache pop
/// with no solving. `chain_reports[d]` is the parallel cache of the chain
/// resolutions at depth `d`.
#[derive(Debug)]
pub struct Session {
	/// The persistent solver, reused incrementally across all probes.
	solver: Solver,
	/// The full candidate set, indexed by the positions used throughout.
	candidates: Vec<Candidate>,
	/// The facet chains (threshold encodings of integer quantities) declared
	/// with `huub_facet_chain`, indexed by the positions used throughout.
	chains: Vec<Chain>,
	/// The asserted facets and chain bounds, in the order they were pushed.
	stack: Vec<StackEntry>,
	/// The cached facet report at each stack depth; `reports[d]` corresponds to
	/// the first `d` entries of `stack`. Always holds at least the empty-stack
	/// report, so `reports.last()` is the current report.
	reports: Vec<FacetReport>,
	/// The cached chain reports at each stack depth, parallel to `reports`:
	/// `chain_reports[d][c]` resolves chain `c` after the first `d` assertions.
	chain_reports: Vec<Vec<ChainReport>>,
	/// Which classification strategy each operation uses.
	strategies: Strategies,
	/// What every operation performed so far has cost.
	stats: SessionStats,
}

/// Time an operation and attribute the solver's search effort to it, pairing
/// the caller-supplied probe count with wall-clock time and the deltas of the
/// solver's own counters.
fn measure<T>(
	solver: &mut Solver,
	probes: impl Fn(&T) -> usize,
	op: impl FnOnce(&mut Solver) -> T,
) -> (T, OpStats) {
	let before = solver.solver_statistics();
	let start = Instant::now();
	let out = op(solver);
	let time = start.elapsed();
	let after = solver.solver_statistics();
	let stats = OpStats {
		probes: probes(&out),
		time,
		conflicts: after.conflicts.saturating_sub(before.conflicts),
		propagations: after
			.cp_propagator_calls
			.saturating_sub(before.cp_propagator_calls),
	};
	(out, stats)
}

impl Session {
	/// Build a session over `candidates` and `chains` and compute their
	/// classification under the empty stack.
	///
	/// The solver should already be lowered from the model (and may carry a
	/// terminate callback to bound every probe; see
	/// [`Solver::set_terminate_callback`]). The candidates should be the fully
	/// reified Boolean views of the model's `huub_facet` constraints and the
	/// chains its `huub_facet_chain` constraints; both are typically read from
	/// a
	/// [`FlatZincSolverMeta`](crate::model::deserialize::flatzinc::FlatZincSolverMeta).
	pub fn new(solver: Solver, candidates: Vec<Candidate>, chains: Vec<Chain>) -> Self {
		Self::with_strategies(solver, candidates, chains, Strategies::default())
	}

	/// Build a session like [`Session::new`], but resolving each operation's
	/// candidates with the given [`Strategies`] instead of the defaults.
	///
	/// The strategies change only how many probes each operation takes, never
	/// what it reports (see [`Strategy`]), so this is for measuring the
	/// accelerators, not for changing behaviour.
	pub fn with_strategies(
		mut solver: Solver,
		candidates: Vec<Candidate>,
		chains: Vec<Chain>,
		strategies: Strategies,
	) -> Self {
		let (report, mut init) = measure(
			&mut solver,
			|r: &FacetReport| r.probes,
			|slv| compute_facets_with(slv, &candidates, &[], strategies.init),
		);
		// Chains resolve in O(log #rungs) probes, so they are always recomputed
		// from scratch under the current base rather than incrementally.
		let (chain_report, chain_stats) = measure(
			&mut solver,
			|rs: &Vec<ChainReport>| rs.iter().map(|r| r.probes).sum(),
			|slv| {
				chains
					.iter()
					.map(|chain| resolve_chain(slv, chain, &[]))
					.collect()
			},
		);
		init.accumulate(&chain_stats);
		Self {
			solver,
			candidates,
			chains,
			stack: Vec::new(),
			reports: vec![report],
			chain_reports: vec![chain_report],
			strategies,
			stats: SessionStats {
				init,
				last_chains: chain_stats,
				..SessionStats::default()
			},
		}
	}

	/// What every facet operation on this session has cost so far.
	pub fn stats(&self) -> &SessionStats {
		&self.stats
	}

	/// Which classification strategy each operation on this session uses.
	pub fn strategies(&self) -> Strategies {
		self.strategies
	}

	/// The full candidate set, indexed by the positions used throughout.
	pub fn candidates(&self) -> &[Candidate] {
		&self.candidates
	}

	/// The facet chains declared in the model, indexed by the positions used
	/// throughout.
	pub fn chains(&self) -> &[Chain] {
		&self.chains
	}

	/// The assumption stack, in the order entries were pushed.
	pub fn stack(&self) -> &[StackEntry] {
		&self.stack
	}

	/// A mutable borrow of the persistent solver, for front-ends that need to
	/// configure it (e.g. install a terminate callback) or run their own
	/// probes.
	pub fn solver_mut(&mut self) -> &mut Solver {
		&mut self.solver
	}

	/// The facet report at the current stack depth.
	pub fn current(&self) -> &FacetReport {
		self.reports
			.last()
			.expect("the empty-stack report is always present")
	}

	/// The chain reports at the current stack depth.
	pub fn current_chains(&self) -> &[ChainReport] {
		self.chain_reports
			.last()
			.expect("the empty-stack chain reports are always present")
	}

	/// The report one level shallower than the current one — the facets that
	/// held before the most recent assertion — or `None` at the empty stack.
	pub fn parent_report(&self) -> Option<&FacetReport> {
		let len = self.reports.len();
		(len >= 2).then(|| &self.reports[len - 2])
	}

	/// The base assumption literals for the current stack, mapping each entry
	/// to the Boolean literal it pins.
	pub fn base(&self) -> Vec<View<bool>> {
		self.stack
			.iter()
			.map(|&entry| self.literal(entry))
			.collect()
	}

	/// The Boolean literal a stack entry pins.
	fn literal(&self, entry: StackEntry) -> View<bool> {
		match entry {
			StackEntry::Facet { index, value } => {
				let view = self.candidates[index].view;
				if value { view } else { !view }
			}
			// The bound literal was minted and stored when the bound was asserted.
			StackEntry::ChainBound { lit, .. } => lit,
		}
	}

	/// Find the candidate index for a label, preferring the first match.
	pub fn index_of(&self, label: &str) -> Option<usize> {
		self.candidates.iter().position(|c| c.label == label)
	}

	/// Find the chain index for a label, preferring the first match.
	pub fn index_of_chain(&self, label: &str) -> Option<usize> {
		self.chains.iter().position(|c| c.label == label)
	}

	/// Push a stack entry, recompute the facets (incrementally) and the chains
	/// (from scratch), and cache both at the new depth. The caller must have
	/// checked that `entry` keeps the model satisfiable.
	fn push_entry(&mut self, entry: StackEntry) {
		let parent = self.current().clone();
		self.stack.push(entry);
		let base = self.base();
		let candidates = &self.candidates;
		let strategy = self.strategies.step;
		let (report, mut step) = measure(
			&mut self.solver,
			|r: &FacetReport| r.probes,
			|slv| recompute_facets_with(slv, candidates, &base, &parent, strategy),
		);
		let chains = &self.chains;
		let (chain_report, chain_stats) = measure(
			&mut self.solver,
			|rs: &Vec<ChainReport>| rs.iter().map(|r| r.probes).sum(),
			|slv| {
				chains
					.iter()
					.map(|chain| resolve_chain(slv, chain, &base))
					.collect()
			},
		);
		step.accumulate(&chain_stats);
		self.stats.last_step = step;
		self.stats.last_chains = chain_stats;
		self.stats.steps_total.accumulate(&step);
		self.stats.steps += 1;
		self.reports.push(report);
		self.chain_reports.push(chain_report);
	}

	/// Assert candidate `index` to `value` and recompute. The candidate must be
	/// a facet under the current stack, which keeps the model satisfiable.
	pub fn assert(&mut self, index: usize, value: bool) -> Result<(), String> {
		if index >= self.candidates.len() {
			return Err(format!("no candidate with index {index}"));
		}
		if !self.current().facets.contains(&index) {
			return Err(format!(
				"candidate [{index}] {} is not a current facet",
				self.candidates[index].label
			));
		}
		self.push_entry(StackEntry::Facet { index, value });
		Ok(())
	}

	/// Assert a bound on a chain's quantity — `q <= value` when `le`, else
	/// `q >= value` — and recompute. The bound must split the current facet
	/// band, which keeps the model satisfiable (the asserted threshold is a
	/// facet).
	pub fn assert_chain(&mut self, label: &str, le: bool, value: IntVal) -> Result<(), String> {
		let chain = self
			.index_of_chain(label)
			.ok_or_else(|| format!("no chain labelled “{label}”"))?;
		let op = if le { "<=" } else { ">=" };
		let Some((lo, hi)) = self.current_chains()[chain].band else {
			return Err(format!("{label} has no facets to bound"));
		};
		// `q <= value` pins the upper end (value must be a facet threshold in
		// `lo..=hi`); `q >= value` pins the lower end (its threshold `value - 1`
		// must be a facet, i.e. `value` in `lo+1..=hi+1`).
		let threshold_facet = if le { value } else { value - 1 };
		if threshold_facet < lo || threshold_facet > hi {
			return Err(format!(
				"{label} {op} {value} is not a current facet (band is {label} <= {lo} .. {label} <= {hi})"
			));
		}
		// Mint the order-encoding literal for the bound on demand: `q <= value` is
		// `q < value + 1`, and `q >= value` is `GreaterEq(value)`.
		let q = self.chains[chain].q;
		let lit = if le {
			q.lit(&mut self.solver, IntLitMeaning::Less(value + 1))
		} else {
			q.lit(&mut self.solver, IntLitMeaning::GreaterEq(value))
		};
		self.push_entry(StackEntry::ChainBound {
			chain,
			le,
			threshold: value,
			lit,
		});
		Ok(())
	}

	/// Withdraw the most recent assertion, restoring the cached reports.
	pub fn withdraw(&mut self) -> Result<(), String> {
		if self.stack.is_empty() {
			return Err("the assumption stack is already empty".to_owned());
		}
		let _ = self.stack.pop();
		let _ = self.reports.pop();
		let _ = self.chain_reports.pop();
		Ok(())
	}

	/// Clear the whole assumption stack back to the empty-stack reports.
	pub fn reset(&mut self) {
		self.stack.clear();
		self.reports.truncate(1);
		self.chain_reports.truncate(1);
	}

	/// Partition the facets the most recent assertion removed by *why* each one
	/// left the facet set, comparing the report before the assertion to the
	/// current one. Returns `None` at the empty stack, where nothing was
	/// removed.
	///
	/// The information is read straight from the classification — a removed
	/// facet is now [`Class::ForcedTrue`] (cautious, true everywhere),
	/// [`Class::ForcedFalse`] (non-brave, false everywhere), or
	/// [`Class::Undetermined`] (an interrupted re-probe) — so it costs no extra
	/// solving.
	pub fn removal_breakdown(&self) -> Option<RemovalBreakdown> {
		let parent = self.parent_report()?;
		let current = self.current();
		let mut breakdown = RemovalBreakdown::default();
		for &i in &parent.facets {
			if current.facets.contains(&i) {
				continue; // Still a facet under the new stack.
			}
			// `classes` is in candidate order, so `classes[i]` is candidate `i`.
			debug_assert_eq!(
				current.classes[i].0, i,
				"classes must be in candidate order"
			);
			match current.classes[i].1 {
				Class::ForcedTrue => breakdown.cautious.push(i),
				Class::ForcedFalse => breakdown.non_brave.push(i),
				// An interrupted re-probe leaves the removal reason genuinely
				// unknown; `Facet` cannot occur here (it would still be a facet).
				Class::Facet | Class::Undetermined => breakdown.undetermined.push(i),
			}
		}
		Some(breakdown)
	}

	/// Weigh facets in *both* polarities: for each target, how many facets
	/// asserting it true, and asserting it false, would remove.
	///
	/// With an empty `which`, every current facet is weighed; otherwise only
	/// the listed candidates are, in the given order. Each returned tuple is
	/// `(index, assert_true, assert_false)`, unsorted — front-ends rank the
	/// result for display. Weighing costs one phase-biased recompute per facet
	/// per polarity, so it is only run on explicit request, and weighing a
	/// chosen subset is the cheaper way to compare a few candidates.
	///
	/// Every index in `which` must be a current facet; callers validate this
	/// before calling (debug builds assert it).
	pub fn weigh(&mut self, which: &[usize]) -> Vec<(usize, Weight, Weight)> {
		// Clone the current report so the solver can be borrowed mutably for the
		// recomputations; the cost is negligible beside the probing itself.
		let base = self.base();
		let report = self.current().clone();
		let targets: Vec<usize> = if which.is_empty() {
			report.facets.clone()
		} else {
			which.to_vec()
		};
		let candidates = &self.candidates;
		let strategy = self.strategies.weigh;
		let method = self.strategies.weigh_method;
		let (weights, stats) = measure(
			&mut self.solver,
			|out: &(Vec<(usize, Weight, Weight)>, usize)| out.1,
			|slv| match method {
				WeighMethod::CoOccurrence => {
					weigh_facets_together(slv, candidates, &base, &report, &targets)
				}
				WeighMethod::Recompute => {
					let mut probes = 0;
					let weights = targets
						.iter()
						.map(|&index| {
							debug_assert!(
								report.facets.contains(&index),
								"weigh requires a current facet"
							);
							let (assert_true, p_true) = weigh_facet_probed_with(
								slv, candidates, &base, &report, index, true, strategy,
							);
							let (assert_false, p_false) = weigh_facet_probed_with(
								slv, candidates, &base, &report, index, false, strategy,
							);
							probes += p_true + p_false;
							(index, assert_true, assert_false)
						})
						.collect();
					(weights, probes)
				}
			},
		);
		self.stats.last_weigh = stats;
		self.stats.weigh_total.accumulate(&stats);
		weights.0
	}

	/// Find a representative solution under the current assumptions and hand it
	/// to `on_sol`, returning the solve [`Status`].
	///
	/// The current stack is always feasible (every asserted facet is brave), so
	/// a solution is expected; `on_sol` is not invoked when the solve is
	/// interrupted (under a terminate callback) — the returned status reflects
	/// that. The solution is whatever the solver finds, not a canonical one.
	pub fn solve_current(&mut self, on_sol: impl FnMut(Solution<'_>)) -> Status {
		let base = self.base();
		self.solver
			.solve_assuming(base.iter().copied(), on_sol, |_| {})
	}
}

#[cfg(test)]
mod tests {
	use pindakaas::constraint::propositional_logic::Formula;

	use super::{Session, StackEntry, Strategies};
	use crate::{
		facet::{Candidate, Chain, Strategy, WeighMethod, Weight},
		model::Model,
		solver::{Solver, Status, Valuation, View},
	};

	/// Build a candidate from a solver view and a label.
	fn candidate(view: View<bool>, label: &str) -> Candidate {
		Candidate {
			label: label.to_owned(),
			description: String::new(),
			view,
		}
	}

	/// A session over three Booleans `a`, `b`, `c` under an exactly-one
	/// constraint, plus a free integer quantity `q in 0..3` declared as a facet
	/// chain. Every Boolean is a facet, and the chain's facet band is
	/// `q <= 0 .. q <= 2`.
	fn exactly_one_session() -> Session {
		exactly_one_session_with(Strategies::default())
	}

	/// [`exactly_one_session`] resolved with the given strategies.
	fn exactly_one_session_with(strategies: Strategies) -> Session {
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
		let q = prb.new_int_decision(0..=3);
		let (mut slv, map): (Solver, _) = prb.lower().to_solver().unwrap();
		let candidates = vec![
			candidate(map.get(&mut slv, a), "a"),
			candidate(map.get(&mut slv, b), "b"),
			candidate(map.get(&mut slv, c), "c"),
		];
		let chain = Chain {
			label: "q".to_owned(),
			description: String::new(),
			q: map.get(&mut slv, q),
			lb: 0,
			ub: 3,
		};
		Session::with_strategies(slv, candidates, vec![chain], strategies)
	}

	#[test]
	fn strategies_change_the_probe_count_not_the_reports() {
		let default = exactly_one_session();
		// Resolve every operation per-candidate instead of the tuned defaults.
		let plain = Strategies {
			init: Strategy::PerCandidate,
			step: Strategy::PerCandidate,
			weigh: Strategy::PerCandidate,
			weigh_method: WeighMethod::Recompute,
		};
		let mut per_candidate = exactly_one_session_with(plain);

		assert_eq!(per_candidate.strategies(), plain);
		assert_eq!(default.current().facets, per_candidate.current().facets);
		assert_eq!(default.current().classes, per_candidate.current().classes);
		assert_eq!(
			default.current_chains()[0].band,
			per_candidate.current_chains()[0].band
		);
		// The strategy is an accelerator, so the work it takes may differ in
		// either direction — bundling wins on a facet-heavy set but loses on
		// this exactly-one fixture, where every bundle immediately conflicts —
		// while every later operation still agrees with the default session.
		let mut default = default;
		for session in [&mut default, &mut per_candidate] {
			session.assert(0, true).unwrap();
		}
		assert_eq!(default.current().classes, per_candidate.current().classes);
	}

	#[test]
	fn new_classifies_candidates_and_chain_under_the_empty_stack() {
		let session = exactly_one_session();
		assert_eq!(session.current().facets, vec![0, 1, 2]);
		assert!(session.stack().is_empty());
		let chain = &session.current_chains()[0];
		assert_eq!(chain.range, Some((0, 3)));
		assert_eq!(chain.band, Some((0, 2)));
	}

	#[test]
	fn asserting_a_facet_collapses_the_rest_and_records_why() {
		let mut session = exactly_one_session();
		session.assert(0, true).unwrap();
		// Exactly-one: asserting `a` forces `b` and `c` false, so no facet remains.
		assert!(session.current().facets.is_empty());
		let breakdown = session.removal_breakdown().unwrap();
		assert_eq!(breakdown.cautious, vec![0]); // a is now true everywhere
		assert_eq!(breakdown.non_brave, vec![1, 2]); // b, c now false everywhere
		assert!(breakdown.undetermined.is_empty());
		assert_eq!(breakdown.total(), 3);
		assert_eq!(
			session.stack(),
			&[StackEntry::Facet {
				index: 0,
				value: true
			}]
		);
	}

	#[test]
	fn withdraw_and_reset_restore_the_cached_reports() {
		let mut session = exactly_one_session();
		session.assert(0, true).unwrap();
		session.withdraw().unwrap();
		assert_eq!(session.current().facets, vec![0, 1, 2]);
		assert!(session.stack().is_empty());
		// Withdrawing past the bottom of the stack is refused.
		assert!(session.withdraw().unwrap_err().contains("already empty"));

		session.assert(1, true).unwrap();
		session.reset();
		assert!(session.stack().is_empty());
		assert_eq!(session.current().facets, vec![0, 1, 2]);
	}

	#[test]
	fn asserting_a_non_facet_is_rejected() {
		let mut session = exactly_one_session();
		session.assert(0, true).unwrap();
		// The set has collapsed, so every further assertion is refused.
		let err = session.assert(1, true).unwrap_err();
		assert!(err.contains("is not a current facet"), "{err}");
		let err = session.assert(9, true).unwrap_err();
		assert!(err.contains("no candidate with index 9"), "{err}");
	}

	#[test]
	fn weigh_reports_both_polarities() {
		let mut session = exactly_one_session();
		let weights = session.weigh(&[]);
		// Under exactly-one, asserting any member true removes all three facets,
		// while asserting it false removes only itself (the other two stay free).
		for &(_, assert_true, assert_false) in &weights {
			assert_eq!(assert_true, Weight::Exact(3));
			assert_eq!(assert_false, Weight::Exact(1));
		}
		// A subset is weighed in the requested order, ignoring the rest.
		let subset = session.weigh(&[2]);
		assert_eq!(subset, vec![(2, Weight::Exact(3), Weight::Exact(1))]);
	}

	#[test]
	fn assert_chain_validates_the_threshold_and_recomputes() {
		let mut session = exactly_one_session();
		assert!(session.index_of_chain("q").is_some());
		// A bound past the band is rejected, leaving the stack untouched.
		let err = session.assert_chain("q", true, 3).unwrap_err();
		assert!(
			err.contains("q <= 3 is not a current facet (band is q <= 0 .. q <= 2)"),
			"{err}"
		);
		assert!(
			session
				.assert_chain("nope", true, 1)
				.unwrap_err()
				.contains("no chain labelled")
		);
		assert!(session.stack().is_empty());

		// Pinning `q <= 1` determines the band to the single value `0..1`.
		session.assert_chain("q", true, 1).unwrap();
		assert_eq!(session.current_chains()[0].band, Some((0, 0)));
		session.withdraw().unwrap();
		assert_eq!(session.current_chains()[0].band, Some((0, 2)));
	}

	#[test]
	fn solve_current_yields_a_witness_respecting_the_stack() {
		let mut session = exactly_one_session();
		session.assert(0, true).unwrap();
		// Capture the views before the solve so the callback does not also borrow
		// the session that `solve_current` borrows mutably.
		let views: Vec<View<bool>> = session.candidates().iter().map(|c| c.view).collect();
		let mut seen = None;
		let status = session.solve_current(|sol| {
			seen = Some(views.iter().map(|v| v.val(sol)).collect::<Vec<bool>>());
		});
		assert_eq!(status, Status::Satisfied);
		// The witness honours the assertion: a is true, exactly one is true.
		let views = seen.unwrap();
		assert!(views[0]);
		assert_eq!(views.iter().filter(|&&v| v).count(), 1);
	}
}
