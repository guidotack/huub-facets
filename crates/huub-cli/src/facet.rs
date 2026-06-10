//! The `facet` subcommand: interactive facet-based search-space exploration.
//!
//! A *facet* is a brave, non-cautious consequence of the model: a Boolean
//! condition that is true in some solution and false in some other. Candidates
//! are declared in the model with the `huub_facet` predicate and surface here
//! as [`Candidate`]s. This module owns the interactive session: an assumption
//! stack the user grows by asserting facets, a per-depth cache of the computed
//! [`FacetReport`]s, and the commands that drive them. All classification is
//! delegated to [`huub::facet`]; this module only wires it to a solver and a
//! terminal.

use std::{
	io::{BufRead, Write},
	sync::Arc,
	time::Instant,
};

use flatzinc_serde::FlatZinc;
use huub::{
	facet::{
		Candidate, Chain, ChainReport, Class, FacetReport, Weight, compute_facets_bundled,
		recompute_facets, resolve_chain, weigh_facet,
	},
	lower::Lowerer,
	model::deserialize::flatzinc::FznIdent,
	solver::{Solver, Status, TerminationSignal, View},
};

use crate::{FznVarMap, LoweredInstance, SolutionWrap, cli::FacetArgs, load_and_lower};

/// Marker printed before a solution emitted from the interactive session. A
/// MiniZinc frontend that drives the tool recognizes the marker pair and
/// renders the enclosed FlatZinc output through the model's output section.
const SOLUTION_BEGIN: &str = "%%%mzn-sol-begin";
/// Marker printed after a solution; see [`SOLUTION_BEGIN`].
const SOLUTION_END: &str = "%%%mzn-sol-end";

/// An interactive facet-exploration session over a single lowered model.
///
/// The session keeps one persistent [`Solver`] so its learned clauses are
/// reused across every probe. The assumption stack and the per-depth report
/// cache stay in lock-step: `reports[d]` holds the facets that hold after the
/// first `d` assertions on `stack`, so withdrawing an assertion is a cache pop
/// with no solving.
struct FacetSession {
	/// The persistent solver, reused incrementally across all probes.
	solver: Solver,
	/// The full candidate set, indexed by the positions used throughout.
	candidates: Vec<Candidate>,
	/// The facet chains (threshold encodings of integer quantities) declared
	/// with `huub_facet_chain`, indexed by the positions used throughout.
	chains: Vec<Chain>,
	/// The parsed FlatZinc instance, kept to render a solution's output
	/// variables for the `solution` command.
	fzn: Arc<FlatZinc<FznIdent>>,
	/// Mapping from FlatZinc identifiers to the solver views holding their
	/// values, used together with `fzn` to render a solution.
	var_map: FznVarMap,
	/// The asserted facets and chain bounds, in the order they were pushed.
	stack: Vec<StackEntry>,
	/// The cached facet report at each stack depth; `reports[d]` corresponds to
	/// the first `d` entries of `stack`. Always holds at least the empty-stack
	/// report, so `reports.last()` is the current report.
	reports: Vec<FacetReport>,
	/// The cached chain reports at each stack depth, parallel to `reports`:
	/// `chain_reports[d][c]` resolves chain `c` after the first `d` assertions.
	chain_reports: Vec<Vec<ChainReport>>,
}

/// A single assertion on the session stack: either a Boolean facet pinned to a
/// polarity, or a bound pinned on a chain's quantity.
#[derive(Clone, Copy)]
enum StackEntry {
	/// The candidate at this index was asserted to the given value.
	Facet {
		/// Index into [`FacetSession::candidates`].
		index: usize,
		/// The polarity the candidate was asserted to.
		value: bool,
	},
	/// A bound on chain `chain`'s quantity: `q <= threshold` when `le`, else
	/// `q >= threshold`. Lowers to (the negation of) the corresponding rung.
	ChainBound {
		/// Index into [`FacetSession::chains`].
		chain: usize,
		/// `true` for `q <= threshold`, `false` for `q >= threshold`.
		le: bool,
		/// The threshold value in the quantity's own terms.
		threshold: i64,
	},
}

/// The facets an assertion removed, partitioned by *why* each one left the set.
///
/// A facet stops being a facet for one of two definite reasons — it becomes
/// cautious (true in every remaining solution) or non-brave (false in every
/// remaining solution) — or, under a time limit, because its re-probe was
/// interrupted and the reason is genuinely unknown.
#[derive(Default)]
struct RemovalBreakdown {
	/// Facets now true in every remaining solution (a backbone literal).
	cautious: Vec<usize>,
	/// Facets now false in every remaining solution.
	non_brave: Vec<usize>,
	/// Facets a time-limited re-probe could not decide.
	undetermined: Vec<usize>,
}

impl RemovalBreakdown {
	/// The total number of facets removed.
	fn total(&self) -> usize {
		self.cautious.len() + self.non_brave.len() + self.undetermined.len()
	}
}

/// Run the `facet` subcommand: load the model, apply any preset assertions, and
/// either list the facets once (`--list`) or start the interactive prompt.
pub(crate) fn run(args: &FacetArgs, out: &mut dyn Write) -> Result<(), String> {
	let Some(mut session) = build_session(args, out)? else {
		return Ok(());
	};
	for preset in &args.assertions {
		session.apply_preset(preset, out)?;
	}

	if !args.weigh.is_empty() {
		let targets = session.resolve_facet_labels(&args.weigh)?;
		session.print_weights(&targets, out);
	} else if args.weights {
		session.print_weights(&[], out);
	} else if args.solution {
		session.print_solution(out);
	} else if args.list {
		session.print_facets(out);
	} else {
		let stdin = std::io::stdin();
		session.run_repl(stdin.lock(), out)?;
	}
	Ok(())
}

/// Load and lower the model named by `args` into a ready [`FacetSession`].
///
/// Returns `Ok(None)` when the model is infeasible before any assertion; the
/// outcome is written to `out` in that case, so the caller can simply stop.
fn build_session(args: &FacetArgs, out: &mut dyn Write) -> Result<Option<FacetSession>, String> {
	let (mut solver, candidates, chains, fzn, var_map) = match load_and_lower(
		&args.path,
		args.int_eager_limit,
		Lowerer::DEFAULT_RESTART,
		&args.cadical,
	)? {
		LoweredInstance::Infeasible => {
			outputln!(out, "The model is infeasible.");
			outputln!(out, "%%%mzn-facets: []");
			return Ok(None);
		}
		LoweredInstance::Lowered { fzn, solver, meta } => {
			let candidates: Vec<Candidate> = meta
				.facets
				.into_iter()
				.map(|(label, view)| Candidate { label, view })
				.collect();
			let chains: Vec<Chain> = meta
				.facet_chains
				.into_iter()
				.map(|c| Chain {
					label: c.label,
					base: c.base,
					rungs: c.rungs,
				})
				.collect();
			(solver, candidates, chains, fzn, meta.names)
		}
	};

	// A time limit bounds every probe through a shared deadline; an interrupted
	// probe surfaces as an undetermined candidate rather than a guess.
	if let Some(limit) = args.time_limit {
		let deadline = Instant::now() + limit;
		solver.set_terminate_callback(Some(move || {
			if Instant::now() >= deadline {
				TerminationSignal::Terminate
			} else {
				TerminationSignal::Continue
			}
		}));
	}

	Ok(Some(FacetSession::new(
		solver, candidates, chains, fzn, var_map,
	)))
}

impl FacetSession {
	/// Build a session and compute the facets and chains under the empty stack.
	fn new(
		mut solver: Solver,
		candidates: Vec<Candidate>,
		chains: Vec<Chain>,
		fzn: Arc<FlatZinc<FznIdent>>,
		var_map: FznVarMap,
	) -> Self {
		// The initial classification is the largest one — the full candidate set,
		// where facets typically dominate — so it uses bundled probing. Every
		// later step goes through `recompute_facets` over a small, often collapsing
		// facet set, where per-candidate probing is the better fit.
		let report = compute_facets_bundled(&mut solver, &candidates, &[]);
		// Chains resolve in O(log #rungs) probes, so they are always recomputed
		// from scratch under the current base rather than incrementally.
		let chain_report = chains
			.iter()
			.map(|chain| resolve_chain(&mut solver, chain, &[]))
			.collect();
		Self {
			solver,
			candidates,
			chains,
			fzn,
			var_map,
			stack: Vec::new(),
			reports: vec![report],
			chain_reports: vec![chain_report],
		}
	}

	/// The report at the current stack depth.
	fn current(&self) -> &FacetReport {
		self.reports
			.last()
			.expect("the empty-stack report is always present")
	}

	/// The chain reports at the current stack depth.
	fn current_chains(&self) -> &[ChainReport] {
		self.chain_reports
			.last()
			.expect("the empty-stack chain reports are always present")
	}

	/// The base assumption literals for the current stack, mapping each entry
	/// to the Boolean literal it pins.
	fn base(&self) -> Vec<View<bool>> {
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
			// `q <= threshold` is the rung at `threshold - base`; `q >= threshold`
			// is the negation of the rung at `threshold - 1 - base`.
			StackEntry::ChainBound {
				chain,
				le,
				threshold,
			} => {
				let chain = &self.chains[chain];
				let rung = |t: i64| chain.rungs[(t - chain.base) as usize];
				if le {
					rung(threshold)
				} else {
					!rung(threshold - 1)
				}
			}
		}
	}

	/// Find the candidate index for a label, preferring the first match.
	fn index_of(&self, label: &str) -> Option<usize> {
		self.candidates.iter().position(|c| c.label == label)
	}

	/// Find the chain index for a label, preferring the first match.
	fn index_of_chain(&self, label: &str) -> Option<usize> {
		self.chains.iter().position(|c| c.label == label)
	}

	/// A human-readable summary of chain `chain`'s current resolution: its
	/// brave range and the band of threshold values that are facets, or why it
	/// has none.
	fn chain_summary(&self, chain: usize) -> String {
		let label = &self.chains[chain].label;
		let report = &self.current_chains()[chain];
		if !report.feasible {
			return "infeasible".to_owned();
		}
		if report.interrupted {
			return "undetermined (probe interrupted)".to_owned();
		}
		match (report.range, report.band) {
			(Some((lo, hi)), Some((blo, bhi))) => format!(
				"brave range [{lo}, {hi}], facets {label} <= {blo} .. {label} <= {bhi} \
				 ({} facets)",
				bhi - blo + 1
			),
			// No band: the quantity is determined to a single value.
			(Some((v, _)), None) => format!("determined (= {v}), no facets"),
			_ => "no facets".to_owned(),
		}
	}

	/// The machine-readable entry for chain `chain`: `label=lo..hi` for a facet
	/// band, `label=det` when determined, `label=?` when undetermined.
	fn chain_machine(&self, chain: usize) -> String {
		let label = &self.chains[chain].label;
		let report = &self.current_chains()[chain];
		if report.interrupted {
			format!("{label}=?")
		} else if let Some((lo, hi)) = report.band {
			format!("{label}={lo}..{hi}")
		} else {
			format!("{label}=det")
		}
	}

	/// Recompute every chain from scratch under the given base.
	fn recompute_chains(&mut self, base: &[View<bool>]) -> Vec<ChainReport> {
		let solver = &mut self.solver;
		let chains = &self.chains;
		chains
			.iter()
			.map(|chain| resolve_chain(solver, chain, base))
			.collect()
	}

	/// Push a stack entry, recompute the facets (incrementally) and the chains
	/// (from scratch), and cache both at the new depth. The caller must have
	/// checked that `entry` keeps the model satisfiable.
	fn push_entry(&mut self, entry: StackEntry) {
		let parent = self.current().clone();
		self.stack.push(entry);
		let base = self.base();
		let report = recompute_facets(&mut self.solver, &self.candidates, &base, &parent);
		let chain_report = self.recompute_chains(&base);
		self.reports.push(report);
		self.chain_reports.push(chain_report);
	}

	/// Assert candidate `index` to `value` and recompute. The candidate must be
	/// a facet under the current stack, which keeps the model satisfiable.
	fn assert(&mut self, index: usize, value: bool) -> Result<(), String> {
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
	fn assert_chain(&mut self, label: &str, le: bool, value: i64) -> Result<(), String> {
		let chain = self
			.chains
			.iter()
			.position(|c| c.label == label)
			.ok_or_else(|| format!("no chain labelled “{label}”"))?;
		let op = if le { "<=" } else { ">=" };
		let Some((lo, hi)) = self.current_chains()[chain].band else {
			return Err(format!("{label} has no facets to bound"));
		};
		// `q <= value` pins the upper end (value must be a facet threshold in
		// `lo..=hi`); `q >= value` pins the lower end (its rung `value - 1` must be
		// a facet threshold, i.e. `value` in `lo+1..=hi+1`).
		let threshold_facet = if le { value } else { value - 1 };
		if threshold_facet < lo || threshold_facet > hi {
			return Err(format!(
				"{label} {op} {value} is not a current facet (band is {label} <= {lo} .. {label} <= {hi})"
			));
		}
		self.push_entry(StackEntry::ChainBound {
			chain,
			le,
			threshold: value,
		});
		Ok(())
	}

	/// Withdraw the most recent assertion, restoring the cached reports.
	fn withdraw(&mut self) -> Result<(), String> {
		if self.stack.is_empty() {
			return Err("the assumption stack is already empty".to_owned());
		}
		let _ = self.stack.pop();
		let _ = self.reports.pop();
		let _ = self.chain_reports.pop();
		Ok(())
	}

	/// Clear the whole assumption stack back to the empty-stack reports.
	fn reset(&mut self) {
		self.stack.clear();
		self.reports.truncate(1);
		self.chain_reports.truncate(1);
	}

	/// The report one level shallower than the current one — the facets that
	/// held before the most recent assertion — or `None` at the empty stack.
	fn parent_report(&self) -> Option<&FacetReport> {
		let len = self.reports.len();
		(len >= 2).then(|| &self.reports[len - 2])
	}

	/// Partition the facets the most recent assertion removed by *why* each one
	/// left the facet set, comparing the report before the assertion to the
	/// current one. Returns `None` at the empty stack, where nothing was
	/// removed.
	///
	/// The information is read straight from the classification — a removed
	/// facet is now `ForcedTrue` (cautious, true everywhere), `ForcedFalse`
	/// (non-brave, false everywhere), or `Undetermined` (an interrupted
	/// re-probe) — so it costs no extra solving.
	fn removal_breakdown(&self) -> Option<RemovalBreakdown> {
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

	/// A one-line summary of how the most recent assertion changed the facet
	/// count, e.g. "4 facets remain (3 removed: 1 forced true, 2 forced
	/// false)".
	fn facets_remaining_summary(&self) -> String {
		let after = self.current().facets.len();
		let breakdown = self
			.removal_breakdown()
			.expect("an assertion always leaves a parent report");
		format!("{after} facets remain ({})", describe_removal(&breakdown))
	}

	/// Apply a preset assertion. Accepts a facet form (`LABEL`, `LABEL=true`,
	/// `LABEL=false`; a bare `LABEL` asserts true) or a chain-bound form
	/// (`LABEL<=INT` or `LABEL>=INT`).
	fn apply_preset(&mut self, preset: &str, out: &mut dyn Write) -> Result<(), String> {
		if let Some((label, le, value)) = parse_chain_bound(preset) {
			let value = parse_int(value)?;
			self.assert_chain(label, le, value)?;
			let chain = self
				.index_of_chain(label)
				.expect("assert_chain validated it");
			outputln!(
				out,
				"Asserted {label} {} {value}: {}.",
				if le { "<=" } else { ">=" },
				self.chain_summary(chain)
			);
			return Ok(());
		}
		let (label, value) = match preset.split_once('=') {
			Some((label, value)) => (label, parse_bool(value)?),
			None => (preset, true),
		};
		let index = self
			.index_of(label)
			.ok_or_else(|| format!("no candidate labelled “{label}”"))?;
		self.assert(index, value)?;
		outputln!(
			out,
			"Asserted {label} = {value}: {}.",
			self.facets_remaining_summary()
		);
		Ok(())
	}

	/// Print the current facets: a human-readable, indexed listing followed by
	/// a machine-readable `%%%mzn-facets` line (analogous to `%%%mzn-core`).
	fn print_facets(&self, out: &mut dyn Write) {
		let report = self.current();
		if !report.feasible {
			outputln!(
				out,
				"The model is infeasible under the current assumptions."
			);
			outputln!(out, "%%%mzn-facets: []");
			return;
		}
		outputln!(out, "Facets ({}):", report.facets.len());
		for &index in &report.facets {
			outputln!(out, "  [{index}] {}", self.candidates[index].label);
		}
		let labels: Vec<&str> = report
			.facets
			.iter()
			.map(|&index| self.candidates[index].label.as_str())
			.collect();
		outputln!(out, "%%%mzn-facets: [{}]", labels.join(", "));
		self.print_chains(out);
	}

	/// Print the facet chains: a human-readable line per chain (brave range and
	/// facet band) followed by a machine-readable `%%%mzn-facet-chains` line.
	/// Emits nothing when the model declares no chains.
	fn print_chains(&self, out: &mut dyn Write) {
		if self.chains.is_empty() {
			return;
		}
		outputln!(out, "Facet chains ({}):", self.chains.len());
		for (chain, def) in self.chains.iter().enumerate() {
			outputln!(out, "  {}: {}", def.label, self.chain_summary(chain));
		}
		let entries: Vec<String> = (0..self.chains.len())
			.map(|chain| self.chain_machine(chain))
			.collect();
		outputln!(out, "%%%mzn-facet-chains: [{}]", entries.join(", "));
	}

	/// Resolve candidate labels to their indices, requiring each to be a
	/// current facet. Used by the non-interactive `--weigh` option; the error
	/// mirrors the one `assert` gives for a non-facet.
	fn resolve_facet_labels(&self, labels: &[String]) -> Result<Vec<usize>, String> {
		labels
			.iter()
			.map(|label| {
				let index = self
					.index_of(label)
					.ok_or_else(|| format!("no candidate labelled “{label}”"))?;
				if !self.current().facets.contains(&index) {
					return Err(format!(
						"candidate [{index}] {label} is not a current facet"
					));
				}
				Ok(index)
			})
			.collect()
	}

	/// Weigh the facets in `which` (or every current facet when `which` is
	/// empty) and print the result: a human-readable listing sorted by weight
	/// (most restrictive first) followed by a machine-readable
	/// `%%%mzn-facet-weights` line. Each facet is weighed in *both* polarities,
	/// since asserting a facet and asserting its negation can remove different
	/// amounts of freedom. Weighing costs one recomputation per facet per
	/// polarity, so it is only run on explicit request (`--weights`/`--weigh`
	/// or the `weights` command), and weighing a chosen subset is the cheaper
	/// way to compare a few candidates.
	///
	/// Every index in `which` must be a current facet; callers validate this
	/// (`resolve_facet_labels` or the REPL handler) before calling.
	fn print_weights(&mut self, which: &[usize], out: &mut dyn Write) {
		if !self.current().feasible {
			outputln!(
				out,
				"The model is infeasible under the current assumptions."
			);
			outputln!(out, "%%%mzn-facet-weights: []");
			return;
		}
		// Clone the current report so the solver can be borrowed mutably for the
		// recomputations; the cost is negligible beside the probing itself.
		let base = self.base();
		let report = self.current().clone();
		let targets: Vec<usize> = if which.is_empty() {
			report.facets.clone()
		} else {
			which.to_vec()
		};
		let mut weights: Vec<(usize, Weight, Weight)> = targets
			.iter()
			.map(|&index| {
				let assert_true = weigh_facet(
					&mut self.solver,
					&self.candidates,
					&base,
					&report,
					index,
					true,
				);
				let assert_false = weigh_facet(
					&mut self.solver,
					&self.candidates,
					&base,
					&report,
					index,
					false,
				);
				(index, assert_true, assert_false)
			})
			.collect();
		// Most restrictive first, ranked by the true-polarity weight (matching the
		// `assert` default); ties and unknown weights fall back to candidate order
		// so the output is reproducible.
		weights.sort_by(|&(ai, at, _), &(bi, bt, _)| {
			weight_rank(bt).cmp(&weight_rank(at)).then(ai.cmp(&bi))
		});

		let count = weights.len();
		outputln!(
			out,
			"Facet weights ({count} facets, up to {} probes; weight = facets removed):",
			2 * count * report.facets.len()
		);
		outputln!(out, "  true  false  facet");
		for &(index, assert_true, assert_false) in &weights {
			outputln!(
				out,
				"  {:>4}  {:>5}  [{index}] {}",
				weight_display(assert_true),
				weight_display(assert_false),
				self.candidates[index].label
			);
		}
		let entries: Vec<String> = weights
			.iter()
			.map(|&(index, assert_true, assert_false)| {
				format!(
					"{}={}/{}",
					self.candidates[index].label,
					weight_display(assert_true),
					weight_display(assert_false)
				)
			})
			.collect();
		outputln!(out, "%%%mzn-facet-weights: [{}]", entries.join(", "));
	}

	/// Describe a stack entry compactly, as the user typed it, e.g.
	/// `screen4k=true` or `viol<=2`. Used for the status line.
	fn describe_entry(&self, entry: StackEntry) -> String {
		match entry {
			StackEntry::Facet { index, value } => {
				format!("{}={value}", self.candidates[index].label)
			}
			StackEntry::ChainBound {
				chain,
				le,
				threshold,
			} => format!(
				"{}{}{threshold}",
				self.chains[chain].label,
				if le { "<=" } else { ">=" }
			),
		}
	}

	/// Describe a stack entry verbosely, with the candidate index for a facet,
	/// e.g. `[3] ssd2tb = true` or `viol <= 2`. Used in the `why` explanation.
	fn describe_entry_verbose(&self, entry: StackEntry) -> String {
		match entry {
			StackEntry::Facet { index, value } => {
				format!("[{index}] {} = {value}", self.candidates[index].label)
			}
			StackEntry::ChainBound {
				chain,
				le,
				threshold,
			} => format!(
				"{} {} {threshold}",
				self.chains[chain].label,
				if le { "<=" } else { ">=" }
			),
		}
	}

	/// Print the assumption stack and the current facet count.
	fn print_status(&self, out: &mut dyn Write) {
		if self.stack.is_empty() {
			outputln!(out, "Stack is empty.");
		} else {
			let entries: Vec<String> = self
				.stack
				.iter()
				.map(|&entry| self.describe_entry(entry))
				.collect();
			outputln!(
				out,
				"Stack (depth {}): {}",
				self.stack.len(),
				entries.join(", ")
			);
		}
		outputln!(out, "{} facets.", self.current().facets.len());
	}

	/// Print a representative solution under the current assumptions, wrapped
	/// in the MiniZinc solution markers so a frontend can render it through
	/// the model's output. The solution is whatever the solver finds — *a*
	/// valid configuration consistent with every assertion so far, not a
	/// canonical one.
	///
	/// The current stack is always feasible (every asserted facet is brave), so
	/// the solve is expected to succeed; an unexpected interruption (under a
	/// time limit) or infeasibility is reported instead of a solution.
	fn print_solution(&mut self, out: &mut dyn Write) {
		let base = self.base();
		// Borrow the rendering context out of `self` so the solution callback can
		// hold it while `self.solver` is borrowed mutably for the solve.
		let fzn = &self.fzn;
		let var_map = &self.var_map;
		let mut printed = false;
		let status = self.solver.solve_assuming(
			base.iter().copied(),
			|sol| {
				outputln!(out, "{SOLUTION_BEGIN}");
				output!(out, "{}", SolutionWrap { sol, fzn, var_map });
				outputln!(out, "{SOLUTION_END}");
				printed = true;
			},
			|_| {},
		);
		if !printed {
			match status {
				Status::Unsatisfiable => {
					outputln!(out, "No solution under the current assumptions.");
				}
				_ => outputln!(out, "The solution search was interrupted."),
			}
		}
	}

	/// Run the interactive read-eval-print loop until end of input or `quit`.
	fn run_repl(&mut self, mut input: impl BufRead, out: &mut dyn Write) -> Result<(), String> {
		outputln!(
			out,
			"Facet exploration: {} candidates, {} facets. Type 'help' for commands.",
			self.candidates.len(),
			self.current().facets.len()
		);
		let mut line = String::new();
		loop {
			output!(out, "facet> ");
			out.flush().expect("unable to flush output stream");
			line.clear();
			if input
				.read_line(&mut line)
				.map_err(|err| format!("failed to read input: {err}"))?
				== 0
			{
				// End of input behaves like `quit`.
				outputln!(out);
				break;
			}
			if !self.dispatch(line.trim(), out) {
				break;
			}
		}
		Ok(())
	}

	/// Execute a single REPL command. Returns `false` when the loop should
	/// stop.
	fn dispatch(&mut self, command: &str, out: &mut dyn Write) -> bool {
		let mut tokens = command.split_whitespace();
		match tokens.next() {
			None => {}
			Some("list") => self.print_facets(out),
			Some("weights") => self.dispatch_weights(tokens, out),
			Some("status") => self.print_status(out),
			Some("withdraw") => match self.withdraw() {
				Ok(()) => self.print_status(out),
				Err(err) => outputln!(out, "{err}"),
			},
			Some("reset") => {
				self.reset();
				self.print_status(out);
			}
			Some("assert") => self.dispatch_assert(tokens, out),
			Some("why") => self.print_removal(out),
			Some("solution" | "sol") => self.print_solution(out),
			Some("quit" | "exit") => return false,
			Some("help") => print_help(out),
			Some(other) => {
				outputln!(out, "unknown command “{other}”; type 'help' for commands.");
			}
		}
		true
	}

	/// Handle the `weights [<index>...]` command: with no indices, weigh every
	/// current facet; otherwise weigh only the listed candidates, each of which
	/// must be a current facet.
	fn dispatch_weights<'a>(&mut self, tokens: impl Iterator<Item = &'a str>, out: &mut dyn Write) {
		let mut targets = Vec::new();
		for token in tokens {
			let Ok(index) = token.parse::<usize>() else {
				outputln!(out, "expected a candidate index, got “{token}”.");
				return;
			};
			if index >= self.candidates.len() {
				outputln!(out, "no candidate with index {index}.");
				return;
			}
			if !self.current().facets.contains(&index) {
				outputln!(
					out,
					"candidate [{index}] {} is not a current facet.",
					self.candidates[index].label
				);
				return;
			}
			targets.push(index);
		}
		self.print_weights(&targets, out);
	}

	/// Handle the `assert` command: either `assert <index> [true|false]` for a
	/// facet, or `assert <chain> <= <int>` / `assert <chain> >= <int>` for a
	/// chain bound.
	fn dispatch_assert<'a>(&mut self, tokens: impl Iterator<Item = &'a str>, out: &mut dyn Write) {
		let parts: Vec<&str> = tokens.collect();
		// Chain bound: `<chain> <= <int>` or `<chain> >= <int>`, with or without
		// spaces around the operator (joining the tokens normalizes both forms).
		let joined = parts.join("");
		if let Some((label, le, value)) = parse_chain_bound(&joined) {
			let value = match parse_int(value) {
				Ok(value) => value,
				Err(err) => {
					outputln!(out, "{err}");
					return;
				}
			};
			match self.assert_chain(label, le, value) {
				Ok(()) => {
					let chain = self
						.index_of_chain(label)
						.expect("assert_chain validated it");
					outputln!(
						out,
						"Asserted {label} {} {value}: {}.",
						if le { "<=" } else { ">=" },
						self.chain_summary(chain)
					);
				}
				Err(err) => outputln!(out, "{err}"),
			}
			return;
		}
		let mut parts = parts.into_iter();
		let Some(index) = parts.next() else {
			outputln!(
				out,
				"usage: assert <index> [true|false]  or  assert <chain> <= <int>"
			);
			return;
		};
		let Ok(index) = index.parse::<usize>() else {
			outputln!(out, "expected a candidate index, got “{index}”.");
			return;
		};
		let value = match parts.next() {
			None => true,
			Some(token) => match parse_bool(token) {
				Ok(value) => value,
				Err(err) => {
					outputln!(out, "{err}");
					return;
				}
			},
		};
		match self.assert(index, value) {
			Ok(()) => {
				outputln!(
					out,
					"Asserted [{index}] {} = {value}: {}.",
					self.candidates[index].label,
					self.facets_remaining_summary()
				);
			}
			Err(err) => outputln!(out, "{err}"),
		}
	}

	/// Explain the most recent assertion: the facets it removed, grouped by why
	/// each one left the set (now cautious, now non-brave, or undetermined).
	fn print_removal(&self, out: &mut dyn Write) {
		let (Some(&entry), Some(breakdown)) = (self.stack.last(), self.removal_breakdown()) else {
			outputln!(out, "No assertion to explain; the stack is empty.");
			return;
		};
		outputln!(
			out,
			"Most recent assertion: {} ({} facets removed).",
			self.describe_entry_verbose(entry),
			breakdown.total()
		);
		self.print_removed_group(out, "now forced true (cautious)", &breakdown.cautious);
		self.print_removed_group(out, "now forced false (non-brave)", &breakdown.non_brave);
		self.print_removed_group(
			out,
			"undetermined (probe interrupted)",
			&breakdown.undetermined,
		);
	}

	/// Print one reason group of removed facets, with their labels, when it is
	/// non-empty.
	fn print_removed_group(&self, out: &mut dyn Write, reason: &str, indices: &[usize]) {
		if indices.is_empty() {
			return;
		}
		let labels: Vec<String> = indices
			.iter()
			.map(|&i| format!("[{i}] {}", self.candidates[i].label))
			.collect();
		outputln!(out, "  {reason}: {}", labels.join(", "));
	}
}

/// Parse a Boolean token used by `assert` and `--assert`.
fn parse_bool(token: &str) -> Result<bool, String> {
	match token {
		"true" | "t" | "1" => Ok(true),
		"false" | "f" | "0" => Ok(false),
		other => Err(format!("expected 'true' or 'false', got “{other}”.")),
	}
}

/// Parse an integer bound used by chain assertions.
fn parse_int(token: &str) -> Result<i64, String> {
	token
		.parse::<i64>()
		.map_err(|_| format!("expected an integer bound, got “{token}”."))
}

/// Recognize a chain-bound assertion `LABEL<=INT` or `LABEL>=INT`, returning
/// the chain label, whether the bound is `<=` (vs `>=`), and the integer token.
/// Returns `None` when the input is not a chain bound (e.g. a facet assertion).
fn parse_chain_bound(input: &str) -> Option<(&str, bool, &str)> {
	if let Some((label, value)) = input.split_once("<=") {
		Some((label.trim(), true, value.trim()))
	} else if let Some((label, value)) = input.split_once(">=") {
		Some((label.trim(), false, value.trim()))
	} else {
		None
	}
}

/// Print the REPL command reference.
fn print_help(out: &mut dyn Write) {
	outputln!(out, "Commands:");
	outputln!(out, "  list                    show the current facets");
	outputln!(
		out,
		"  weights [<index>...]    weigh all facets, or only the listed ones, in both polarities (slow)"
	);
	outputln!(
		out,
		"  assert <index> [bool]   assert a facet (default true) and recompute"
	);
	outputln!(
		out,
		"  assert <chain> <= <n>   bound a chain (also >=); pins its quantity and recomputes"
	);
	outputln!(
		out,
		"  why                     explain why the last assertion removed each facet"
	);
	outputln!(
		out,
		"  solution                print a representative solution for the current assumptions"
	);
	outputln!(out, "  withdraw                undo the last assertion");
	outputln!(out, "  reset                   clear the assumption stack");
	outputln!(
		out,
		"  status                  show the stack and facet count"
	);
	outputln!(out, "  help                    show this message");
	outputln!(out, "  quit                    leave the session");
}

/// Summarize a removal breakdown as a parenthetical body like
/// "3 removed: 1 forced true, 2 forced false", listing only the non-empty
/// reasons. The total always matches the drop in the facet count.
fn describe_removal(breakdown: &RemovalBreakdown) -> String {
	let mut parts = Vec::new();
	if !breakdown.cautious.is_empty() {
		parts.push(format!("{} forced true", breakdown.cautious.len()));
	}
	if !breakdown.non_brave.is_empty() {
		parts.push(format!("{} forced false", breakdown.non_brave.len()));
	}
	if !breakdown.undetermined.is_empty() {
		parts.push(format!("{} undetermined", breakdown.undetermined.len()));
	}
	if parts.is_empty() {
		format!("{} removed", breakdown.total())
	} else {
		format!("{} removed: {}", breakdown.total(), parts.join(", "))
	}
}

/// Render a [`Weight`] for display, as its number or `?` when unknown.
fn weight_display(weight: Weight) -> String {
	match weight {
		Weight::Exact(removed) => removed.to_string(),
		Weight::Unknown => "?".to_owned(),
	}
}

/// The sort key for a [`Weight`]: a known weight ranks by its value; an unknown
/// weight ranks lowest, so unweighable facets trail the ranked ones.
fn weight_rank(weight: Weight) -> usize {
	match weight {
		Weight::Exact(removed) => removed,
		Weight::Unknown => 0,
	}
}

#[cfg(test)]
mod tests {
	use std::io::Cursor;

	use crate::{Cli, cli::Command, facet::FacetSession};

	/// Indices of the worked-example candidates, in declaration order.
	const GPU: usize = 0;
	const SCREEN4K: usize = 2;
	const SSD2TB: usize = 3;

	/// Build a session over the worked-example fixture, where every one of the
	/// seven candidates is a facet under the empty stack.
	fn laptop_session() -> FacetSession {
		let cli = Cli::try_parse_from(["huub", "facet", "./corpus/facet_laptop_config.fzn.json"])
			.expect("parse facet arguments");
		let Some(Command::Facet(args)) = cli.command else {
			panic!("expected the facet subcommand");
		};
		let mut sink = Vec::new();
		super::build_session(&args, &mut sink)
			.expect("load the session")
			.expect("the worked-example model is feasible")
	}

	#[test]
	fn empty_stack_reports_every_candidate() {
		let session = laptop_session();
		assert_eq!(session.current().facets.len(), 7);
	}

	#[test]
	fn asserting_a_high_weight_facet_collapses_the_rest() {
		// Asserting the 4K screen forces the whole configuration (doc §12).
		let mut session = laptop_session();
		session.assert(SCREEN4K, true).unwrap();
		assert!(session.current().facets.is_empty());
	}

	#[test]
	fn asserting_a_low_weight_facet_keeps_others() {
		// Asserting the 2 TB SSD only rules out the 4K screen and the premium
		// bundle; four candidates stay facets (doc §12).
		let mut session = laptop_session();
		session.assert(SSD2TB, true).unwrap();
		assert_eq!(session.current().facets.len(), 4);
	}

	#[test]
	fn withdraw_restores_the_previous_report_exactly() {
		let mut session = laptop_session();
		let before = session.current().facets.clone();
		session.assert(SSD2TB, true).unwrap();
		assert_eq!(session.current().facets.len(), 4);
		session.withdraw().unwrap();
		assert_eq!(session.current().facets, before);
		assert!(session.stack.is_empty());
	}

	#[test]
	fn reset_clears_the_whole_stack() {
		let mut session = laptop_session();
		session.assert(SSD2TB, true).unwrap();
		session.assert(GPU, true).unwrap();
		session.reset();
		assert!(session.stack.is_empty());
		assert_eq!(session.current().facets.len(), 7);
	}

	#[test]
	fn asserting_a_non_facet_is_rejected() {
		let mut session = laptop_session();
		// Collapse the facet set, then every assertion must be refused.
		session.assert(SCREEN4K, true).unwrap();
		let err = session.assert(GPU, true).unwrap_err();
		assert!(err.contains("not a current facet"), "{err}");
		// Withdrawing past the bottom of the stack is also refused.
		session.withdraw().unwrap();
		let err = session.withdraw().unwrap_err();
		assert!(err.contains("already empty"), "{err}");
	}

	#[test]
	fn repl_tracks_counts_across_assert_and_withdraw() {
		let mut session = laptop_session();
		let script = "list\nassert 3 true\nwithdraw\nassert 2\nstatus\nquit\n";
		let mut out = Vec::new();
		session.run_repl(Cursor::new(script), &mut out).unwrap();
		let out = String::from_utf8(out).unwrap();

		assert!(out.contains("Facets (7):"), "{out}");
		assert!(
			out.contains(
				"Asserted [3] ssd2tb = true: 4 facets remain (3 removed: 1 forced true, 2 forced false)."
			),
			"{out}"
		);
		// After withdrawing, asserting the 4K screen collapses all seven.
		assert!(
			out.contains(
				"Asserted [2] screen4k = true: 0 facets remain (7 removed: 5 forced true, 2 forced false)."
			),
			"{out}"
		);
		assert!(out.contains("Stack (depth 1): screen4k=true"), "{out}");
	}

	#[test]
	fn repl_why_explains_why_each_facet_was_removed() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("assert 3 true\nwhy\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();

		// Asserting the 2 TB SSD makes itself cautious and rules out the 4K screen
		// and the premium bundle (which become non-brave).
		assert!(
			out.contains("Most recent assertion: [3] ssd2tb = true (3 facets removed)."),
			"{out}"
		);
		assert!(
			out.contains("now forced true (cautious): [3] ssd2tb"),
			"{out}"
		);
		assert!(
			out.contains("now forced false (non-brave): [2] screen4k, [5] premium"),
			"{out}"
		);
	}

	#[test]
	fn repl_why_on_an_empty_stack_explains_nothing() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("why\nquit\n"), &mut out)
			.unwrap();
		assert!(
			String::from_utf8(out)
				.unwrap()
				.contains("No assertion to explain; the stack is empty."),
		);
	}

	#[test]
	fn repl_stops_at_end_of_input() {
		let mut session = laptop_session();
		// No `quit`; the loop must still terminate at end of input.
		let mut out = Vec::new();
		session.run_repl(Cursor::new("status\n"), &mut out).unwrap();
		assert!(String::from_utf8(out).unwrap().contains("7 facets."));
	}

	#[test]
	fn repl_solution_prints_a_marked_solution() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("solution\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();

		// The solution is wrapped in the MiniZinc markers, with the output
		// variables in between as a FlatZinc assignment.
		assert!(out.contains("%%%mzn-sol-begin"), "{out}");
		assert!(out.contains("%%%mzn-sol-end"), "{out}");
		let begin = out.find("%%%mzn-sol-begin").unwrap();
		let end = out.find("%%%mzn-sol-end").unwrap();
		assert!(begin < end, "markers must be ordered: {out}");
		// Every output variable is assigned a Boolean value between the markers.
		for var in ["gpu", "battery", "screen4k", "ssd2tb", "cellular"] {
			let line = format!("{var} = ");
			let at = out[begin..end].find(&line);
			assert!(at.is_some(), "missing assignment for {var}: {out}");
		}
	}

	#[test]
	fn repl_solution_respects_the_current_assumptions() {
		let mut session = laptop_session();
		// Asserting the 4K screen forces the whole configuration (doc §12): the
		// printed solution must reflect the chain screen4k -> gpu -> battery.
		session.assert(SCREEN4K, true).unwrap();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("solution\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(out.contains("screen4k = true;"), "{out}");
		assert!(out.contains("gpu = true;"), "{out}");
		assert!(out.contains("battery = true;"), "{out}");
	}

	#[test]
	fn weights_match_the_worked_example() {
		use huub::facet::{Weight, weigh_facets};

		let mut session = laptop_session();
		let base = session.base();
		let report = session.current().clone();
		let asserting_true = weigh_facets(
			&mut session.solver,
			&session.candidates,
			&base,
			&report,
			true,
		);
		let asserting_false = weigh_facets(
			&mut session.solver,
			&session.candidates,
			&base,
			&report,
			false,
		);
		let weight_of = |weights: &[(usize, Weight)], index: usize| {
			weights.iter().find(|&&(i, _)| i == index).map(|&(_, w)| w)
		};

		// Asserting the 4K screen true collapses the whole configuration (weight
		// 7); asserting it false only rules out the premium bundle (weight 2). The
		// 2 TB SSD removes three facets true but only itself false (doc §12).
		assert_eq!(weight_of(&asserting_true, SCREEN4K), Some(Weight::Exact(7)));
		assert_eq!(
			weight_of(&asserting_false, SCREEN4K),
			Some(Weight::Exact(2))
		);
		assert_eq!(weight_of(&asserting_true, SSD2TB), Some(Weight::Exact(3)));
		assert_eq!(weight_of(&asserting_false, SSD2TB), Some(Weight::Exact(1)));
		// Every facet at least removes itself in either polarity.
		assert!(
			asserting_true
				.iter()
				.chain(&asserting_false)
				.all(|&(_, w)| matches!(w, Weight::Exact(n) if n >= 1))
		);
	}

	#[test]
	fn print_weights_sorts_by_weight_and_emits_machine_line() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		// An empty subset weighs every current facet.
		session.print_weights(&[], &mut out);
		let out = String::from_utf8(out).unwrap();

		assert!(out.contains("Facet weights (7 facets"), "{out}");
		// Both polarities are shown, headed by their columns.
		assert!(out.contains("true  false  facet"), "{out}");
		// The 4K screen is the lowest-indexed maximum-weight facet, so it heads
		// both the human listing and the machine line; its two polarities differ.
		assert!(out.contains("%%%mzn-facet-weights: [screen4k=7/2"), "{out}");
		assert!(out.contains("ssd2tb=3/1"), "{out}");
		let screen_row = out.find("[2] screen4k").expect("screen4k is listed");
		let ssd_row = out.find("[3] ssd2tb").expect("ssd2tb is listed");
		assert!(
			screen_row < ssd_row,
			"facets must be sorted by weight: {out}"
		);
	}

	#[test]
	fn print_weights_can_weigh_a_subset() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		// Weigh only the GPU and the 2 TB SSD, ignoring the other five facets.
		session.print_weights(&[GPU, SSD2TB], &mut out);
		let out = String::from_utf8(out).unwrap();

		// Exactly the two requested facets are weighed, sorted by weight, each in
		// both polarities.
		assert!(out.contains("Facet weights (2 facets"), "{out}");
		assert_eq!(out.matches("%%%mzn-facet-weights:").count(), 1, "{out}");
		assert!(
			out.contains("%%%mzn-facet-weights: [ssd2tb=3/1, gpu=2/4]"),
			"{out}"
		);
		assert!(!out.contains("screen4k"), "{out}");
	}

	#[test]
	fn repl_weights_command_reports_weights() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("weights\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(out.contains("%%%mzn-facet-weights: [screen4k=7"), "{out}");
	}

	#[test]
	fn repl_weights_command_accepts_a_subset() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("weights 0 3\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(
			out.contains("%%%mzn-facet-weights: [ssd2tb=3/1, gpu=2/4]"),
			"{out}"
		);
		assert!(!out.contains("screen4k"), "{out}");
	}

	#[test]
	fn repl_weights_rejects_a_non_facet_index() {
		let mut session = laptop_session();
		// Collapse the facet set, then weighing any index must be refused.
		session.assert(SCREEN4K, true).unwrap();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("weights 0\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(out.contains("is not a current facet"), "{out}");
		// No weights line is emitted for the rejected request.
		assert!(!out.contains("%%%mzn-facet-weights:"), "{out}");
	}

	/// Build a session over the soft-`all_different` chain fixture: three
	/// variables over a two-value domain, with a single `viol` chain.
	/// Pigeonhole forces at least one collision, so the brave range is 1..3
	/// and the facet band is `viol <= 1 .. viol <= 2`.
	fn soft_alldiff_session() -> FacetSession {
		let cli = Cli::try_parse_from(["huub", "facet", "./corpus/facet_soft_alldiff.fzn.json"])
			.expect("parse facet arguments");
		let Some(Command::Facet(args)) = cli.command else {
			panic!("expected the facet subcommand");
		};
		let mut sink = Vec::new();
		super::build_session(&args, &mut sink)
			.expect("load the session")
			.expect("the soft-all_different model is feasible")
	}

	#[test]
	fn chain_list_reports_brave_range_and_band() {
		let session = soft_alldiff_session();
		let mut out = Vec::new();
		session.print_facets(&mut out);
		let out = String::from_utf8(out).unwrap();

		assert!(out.contains("Facet chains (1):"), "{out}");
		assert!(
			out.contains("viol: brave range [1, 3], facets viol <= 1 .. viol <= 2 (2 facets)"),
			"{out}"
		);
		assert!(out.contains("%%%mzn-facet-chains: [viol=1..2]"), "{out}");
	}

	#[test]
	fn asserting_a_chain_upper_bound_recomputes_the_chain() {
		// `viol` is reachable only at 1 or 3 (equality is transitive, so two
		// colliding pairs force a third), so pinning `viol <= 2` determines it to
		// 1: the chain has no facets left.
		let mut session = soft_alldiff_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("assert viol <= 2\nlist\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(
			out.contains("Asserted viol <= 2: determined (= 1), no facets."),
			"{out}"
		);
		assert!(out.contains("%%%mzn-facet-chains: [viol=det]"), "{out}");
	}

	#[test]
	fn asserting_a_chain_lower_bound_recomputes_the_chain() {
		// Pinning `viol >= 2` determines `viol` to 3 (the only reachable value
		// above 1).
		let mut session = soft_alldiff_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("assert viol >= 2\nquit\n"), &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(
			out.contains("Asserted viol >= 2: determined (= 3), no facets."),
			"{out}"
		);
	}

	#[test]
	fn chain_bound_outside_the_band_is_rejected() {
		let mut session = soft_alldiff_session();
		let mut out = Vec::new();
		session
			.run_repl(
				Cursor::new("assert viol <= 0\nassert viol >= 9\nquit\n"),
				&mut out,
			)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(
			out.contains("viol <= 0 is not a current facet (band is viol <= 1 .. viol <= 2)"),
			"{out}"
		);
		assert!(out.contains("viol >= 9 is not a current facet"), "{out}");
		// A rejected bound leaves the stack and band untouched.
		assert!(session.stack.is_empty());
		assert_eq!(session.current_chains()[0].band, Some((1, 2)));
	}

	#[test]
	fn withdraw_restores_the_chain_band() {
		let mut session = soft_alldiff_session();
		assert_eq!(session.current_chains()[0].band, Some((1, 2)));
		session.assert_chain("viol", true, 2).unwrap();
		assert_eq!(session.current_chains()[0].band, None); // determined
		session.withdraw().unwrap();
		assert_eq!(session.current_chains()[0].band, Some((1, 2)));
		assert!(session.stack.is_empty());
	}
}
