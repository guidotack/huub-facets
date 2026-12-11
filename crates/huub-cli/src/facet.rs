//! The `facet` subcommand: interactive facet-based search-space exploration.
//!
//! A *facet* is a brave, non-cautious consequence of the model: a Boolean
//! condition that is true in some solution and false in some other. Candidates
//! are declared in the model with the `huub_facet` predicate and surface here
//! as [`Candidate`]s. This module owns the interactive *front-end*: it pairs
//! the shared headless [`Session`] state machine — the assumption stack, the
//! per-depth report cache, and the classification it delegates to
//! [`huub::facet`] — with a terminal, formatting the reports as human-readable
//! and machine-readable (`%%%mzn-…`) output and driving the session from REPL
//! commands and command-line flags.
//!
//! # Relation to the paper
//!
//! This is the interactive command-line interface reported in the
//! "Implementation and Evaluation" section of *Faceted Navigation for
//! Constraint Programming*, and the tool its experiments drive (the harness
//! runs the one-shot flags for classification and weighing, and the REPL for
//! navigation walks). Its commands are the paper's operations on a track `δ`:
//!
//! | Command | Paper |
//! |---|---|
//! | `list` | the facets `F(I^δ)`, plus the candidates cautiously forced either way |
//! | `assert <i> [bool]` | a navigation step, extending `δ` with an inclusive or exclusive facet |
//! | `assert <chain> <= <n>` | a navigation step on an interval facet (Thm. 14) |
//! | `withdraw` / `reset` | stepping back along `δ`, the primitive a redirection `δ' ∈ R(δ, f)` is built from |
//! | `weights` | the facet-counting weight `ω_{#F}` of each available facet, in both polarities |
//! | `why` | *beyond the paper*: which facets the last step removed, and whether each became cautious or non-brave |
//!
//! The `%%%mzn-stat` blocks each command emits are what the evaluation
//! measures: `facetProbes` is the number of oracle calls the paper's algorithms
//! count, and `facetTime` the wall-clock cost of a navigation step, i.e. the
//! interactivity claim.

use std::{
	fmt::Debug,
	io::{BufRead, Write},
	sync::Arc,
	time::{Duration, Instant},
};

use flatzinc_serde::FlatZinc;
use huub::{
	facet::{
		Candidate, Chain, ChainReport, FacetReport, OpStats, RemovalBreakdown, Session, StackEntry,
		Strategies, Strategy, TrackStep, WeighMethod, Weight,
	},
	lower::Lowerer,
	model::deserialize::flatzinc::FznIdent,
	solver::{SearchStrategy, Solver, Status, SwitchTrigger, TerminationSignal},
};

use crate::{
	FznVarMap, LoweredInstance, SolutionWrap,
	cli::{CliFacetStrategy, CliWeighMethod, FacetArgs},
	load_and_lower, print_statistics_block,
};

/// Marker printed before a solution emitted from the interactive session. A
/// MiniZinc frontend that drives the tool recognizes the marker pair and
/// renders the enclosed FlatZinc output through the model's output section.
const SOLUTION_BEGIN: &str = "%%%mzn-sol-begin";
/// Marker printed after a solution; see [`SOLUTION_BEGIN`].
const SOLUTION_END: &str = "%%%mzn-sol-end";

/// Which statistics block a REPL command should emit once it has run.
#[derive(Clone, Copy, Eq, PartialEq)]
enum StatKind {
	/// The command did no solving; report nothing.
	None,
	/// The command performed a navigation step.
	Step,
	/// The command weighed facets.
	Weigh,
}

/// Seconds as a float, the unit MiniZinc's statistics blocks use for times.
fn secs(time: Duration) -> f64 {
	time.as_secs_f64()
}

/// Emit one facet operation's cost as a MiniZinc statistics block: the four
/// figures every operation reports, plus whatever context the caller adds.
fn print_op_statistics(
	out: &mut dyn Write,
	block: &str,
	stats: &OpStats,
	extra: &[(&str, &dyn Debug)],
) {
	let time = secs(stats.time);
	let mut fields: Vec<(&str, &dyn Debug)> = vec![
		("facetProbes", &stats.probes),
		("facetTime", &time),
		("facetConflicts", &stats.conflicts),
		("facetPropagations", &stats.propagations),
	];
	fields.extend_from_slice(extra);
	print_statistics_block(out, block, &fields);
}

/// Render a bracket on an endpoint: a bare value when it is pinned, `lo..hi`
/// when the search was interrupted before pinning it.
fn fmt_bracket(lo: i64, hi: i64) -> String {
	if lo == hi {
		format!("{lo}")
	} else {
		format!("{lo}..{hi}")
	}
}

/// An interactive facet-exploration session over a single lowered model.
///
/// The state machine — the persistent solver, the candidate and chain sets, the
/// assumption stack, and the per-depth report caches — lives in the shared
/// [`Session`]. This wrapper adds only what the command-line front-end needs on
/// top of it: the parsed FlatZinc instance and the variable map used to render
/// a representative solution.
struct FacetSession {
	/// The shared headless state machine: solver, candidates, chains, and the
	/// per-depth facet and chain report caches.
	inner: Session,
	/// The parsed FlatZinc instance, kept to render a solution's output
	/// variables for the `solution` command.
	fzn: Arc<FlatZinc<FznIdent>>,
	/// Mapping from FlatZinc identifiers to the solver views holding their
	/// values, used together with `fzn` to render a solution.
	var_map: FznVarMap,
}

/// Run the `facet` subcommand: load the model, apply any preset assertions, and
/// either list the facets once (`--list`) or start the interactive prompt.
pub(crate) fn run(args: &FacetArgs, out: &mut dyn Write) -> Result<(), String> {
	let Some(mut session) = build_session(args, out)? else {
		return Ok(());
	};
	// The initial classification has already run inside `build_session`, so its
	// cost is available before anything else happens.
	if args.statistics {
		session.print_init_statistics(out);
	}
	for preset in &args.assertions {
		session.apply_preset(preset, out)?;
		if args.statistics {
			session.print_step_statistics(out);
		}
	}

	if !args.weigh.is_empty() {
		let targets = session.resolve_facet_labels(&args.weigh)?;
		session.print_weights(&targets, out);
		if args.statistics {
			session.print_weigh_statistics(out);
		}
	} else if args.weights {
		session.print_weights(&[], out);
		if args.statistics {
			session.print_weigh_statistics(out);
		}
	} else if args.solution {
		session.print_solution(out);
	} else if args.list {
		session.print_facets(out);
	} else {
		let stdin = std::io::stdin();
		session.run_repl(stdin.lock(), args.statistics, out)?;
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
		args.free_search || Lowerer::DEFAULT_RESTART,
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
				.map(|f| Candidate {
					label: f.label,
					description: f.description,
					view: f.view,
				})
				.collect();
			let chains: Vec<Chain> = meta
				.facet_chains
				.into_iter()
				.map(|c| Chain {
					label: c.label,
					description: c.description,
					q: c.q,
					lb: c.lb,
					ub: c.ub,
				})
				.collect();
			(solver, candidates, chains, fzn, meta.names)
		}
	};

	// Free search: drop the model's programmed search in favour of the solver's
	// own heuristics, transitioning to them after a short warm-up. Mirrors the
	// solve path's `--free-search`. Every probe is a satisfiability query under
	// assumptions, which a search annotation written for optimisation rarely
	// suits.
	if args.free_search {
		solver.set_search_strategy(SearchStrategy::Transition(SwitchTrigger::Conflicts(1000)));
	}

	// A time limit bounds every probe through a shared deadline; an interrupted
	// probe surfaces as an undetermined candidate rather than a guess. The
	// callback is installed before the session's initial classification so that
	// classification is bounded too.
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
		solver,
		candidates,
		chains,
		fzn,
		var_map,
		args.strategies(),
	)))
}

impl FacetSession {
	/// Build a session and compute the facets and chains under the empty stack.
	fn new(
		solver: Solver,
		candidates: Vec<Candidate>,
		chains: Vec<Chain>,
		fzn: Arc<FlatZinc<FznIdent>>,
		var_map: FznVarMap,
		strategies: Strategies,
	) -> Self {
		Self {
			inner: Session::with_strategies(solver, candidates, chains, strategies),
			fzn,
			var_map,
		}
	}

	/// The facet report at the current stack depth.
	fn current(&self) -> &FacetReport {
		self.inner.current()
	}

	/// The chain reports at the current stack depth.
	fn current_chains(&self) -> &[ChainReport] {
		self.inner.current_chains()
	}

	/// A human-readable summary of chain `chain`'s current resolution: its
	/// brave range and the band of threshold values that are facets, or why it
	/// has none.
	fn chain_summary(&self, chain: usize) -> String {
		let label = &self.inner.chains()[chain].label;
		let report = &self.current_chains()[chain];
		if !report.feasible {
			return "infeasible".to_owned();
		}
		if report.interrupted {
			// The binary searches keep a sound bracket on each endpoint, so an
			// interrupted resolution still has a partial answer to report: how far
			// the range was narrowed, and which thresholds are already known to be
			// facets.
			let Some((vmin_lo, vmin_hi)) = report.vmin_bounds else {
				return "undetermined (interrupted before any bound)".to_owned();
			};
			let range = match report.vmax_bounds {
				Some((vmax_lo, vmax_hi)) => format!(
					"brave range [{}, {}] (partial: interrupted)",
					fmt_bracket(vmin_lo, vmin_hi),
					fmt_bracket(vmax_lo, vmax_hi)
				),
				None => format!(
					"vmin in {} (partial: interrupted)",
					fmt_bracket(vmin_lo, vmin_hi)
				),
			};
			return match (report.certain_band(), report.possible_band()) {
				(Some((clo, chi)), _) => {
					format!("{range}, at least {label} <= {clo} .. {label} <= {chi} are facets")
				}
				(None, Some((plo, phi))) => {
					format!("{range}, at most {label} <= {plo} .. {label} <= {phi} are facets")
				}
				(None, None) => range,
			};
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
		let label = &self.inner.chains()[chain].label;
		let report = &self.current_chains()[chain];
		if report.interrupted {
			// A partial resolution reports the band it has proven so far, marked
			// with a trailing `?` so a frontend can tell it apart from a complete
			// one; `?` alone means nothing was established.
			match report.certain_band() {
				Some((lo, hi)) => format!("{label}={lo}..{hi}?"),
				None => format!("{label}=?"),
			}
		} else if let Some((lo, hi)) = report.band {
			format!("{label}={lo}..{hi}")
		} else {
			format!("{label}=det")
		}
	}

	/// Emit the cost of the initial classification as a MiniZinc statistics
	/// block, together with the shape of the problem it classified.
	fn print_init_statistics(&self, out: &mut dyn Write) {
		let stats = self.inner.stats();
		let report = self.current();
		print_op_statistics(
			out,
			"facetInit",
			&stats.init,
			&[
				("facetCandidates", &self.inner.candidates().len()),
				("facetChains", &self.inner.chains().len()),
				("facetCount", &report.facets.len()),
				("facetChainProbes", &stats.last_chains.probes),
				("facetChainTime", &secs(stats.last_chains.time)),
			],
		);
	}

	/// Emit the cost of the most recent navigation step — the latency that
	/// decides whether exploration feels interactive.
	fn print_step_statistics(&self, out: &mut dyn Write) {
		let stats = self.inner.stats();
		print_op_statistics(
			out,
			"facetStep",
			&stats.last_step,
			&[
				("facetStackDepth", &self.inner.stack().len()),
				("facetCount", &self.current().facets.len()),
				("facetChainProbes", &stats.last_chains.probes),
				("facetSteps", &stats.steps),
			],
		);
	}

	/// Emit the cost of the most recent weighing call.
	fn print_weigh_statistics(&self, out: &mut dyn Write) {
		let stats = self.inner.stats();
		print_op_statistics(
			out,
			"facetWeigh",
			&stats.last_weigh,
			&[("facetCount", &self.current().facets.len())],
		);
	}

	/// Assert candidate `index` to `value` and recompute. The candidate must be
	/// a facet under the current stack, which keeps the model satisfiable.
	fn assert(&mut self, index: usize, value: bool) -> Result<(), String> {
		self.inner.assert(index, value)
	}

	/// Assert a bound on a chain's quantity — `q <= value` when `le`, else
	/// `q >= value` — and recompute. The bound must split the current facet
	/// band.
	fn assert_chain(&mut self, label: &str, le: bool, value: i64) -> Result<(), String> {
		self.inner.assert_chain(label, le, value)
	}

	/// Withdraw the most recent step (an activation or a drop), restoring the
	/// cached reports.
	fn withdraw(&mut self) -> Result<(), String> {
		self.inner.withdraw()
	}

	/// The track position of the active step named `target`: a candidate index
	/// for an activated facet, or a chain label for a chain bound.
	fn active_step_named(&self, target: &str) -> Option<usize> {
		let track = self.inner.track();
		self.inner
			.active_steps(track.len())
			.into_iter()
			.find(|&step| match track[step] {
				TrackStep::Activate(StackEntry::Facet { index, .. }) => {
					target.parse::<usize>().ok() == Some(index)
				}
				TrackStep::Activate(StackEntry::ChainBound { chain, .. }) => {
					self.inner.chains()[chain].label == target
				}
				TrackStep::Drop { .. } => false,
			})
	}

	/// Clear the whole assumption stack back to the empty-stack reports.
	fn reset(&mut self) {
		self.inner.reset();
	}

	/// A one-line summary of how the most recent assertion changed the facet
	/// count, e.g. "4 facets remain (3 removed: 1 forced true, 2 forced
	/// false)".
	fn facets_remaining_summary(&self) -> String {
		let after = self.current().facets.len();
		let breakdown = self
			.inner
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
				.inner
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
			.inner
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
			let candidate = &self.inner.candidates()[index];
			if candidate.description.is_empty() {
				outputln!(out, "  [{index}] {}", candidate.label);
			} else {
				outputln!(
					out,
					"  [{index}] {} — {}",
					candidate.label,
					candidate.description
				);
			}
		}
		let labels: Vec<&str> = report
			.facets
			.iter()
			.map(|&index| self.inner.candidates()[index].label.as_str())
			.collect();
		outputln!(out, "%%%mzn-facets: [{}]", labels.join(", "));
		self.print_chains(out);
	}

	/// Print the facet chains: a human-readable line per chain (brave range and
	/// facet band) followed by a machine-readable `%%%mzn-facet-chains` line.
	/// Emits nothing when the model declares no chains.
	fn print_chains(&self, out: &mut dyn Write) {
		let chains = self.inner.chains();
		if chains.is_empty() {
			return;
		}
		outputln!(out, "Facet chains ({}):", chains.len());
		for (chain, def) in chains.iter().enumerate() {
			let summary = self.chain_summary(chain);
			if def.description.is_empty() {
				outputln!(out, "  {}: {}", def.label, summary);
			} else {
				outputln!(out, "  {}: {} — {}", def.label, summary, def.description);
			}
		}
		let entries: Vec<String> = (0..chains.len())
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
					.inner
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
	/// `%%%mzn-facet-weights` line. Each facet is weighed in *both*
	/// polarities, since asserting a facet and asserting its negation can
	/// remove different amounts of freedom. Weighing costs one recomputation
	/// per facet per polarity, so it is only run on explicit request
	/// (`--weights`/`--weigh` or the `weights` command), and weighing a chosen
	/// subset is the cheaper way to compare a few candidates.
	///
	/// Every index in `which` must be a current facet; callers validate this
	/// (`resolve_facet_labels` or the REPL handler) before calling.
	/// Returns whether any weighing was performed; an infeasible base has
	/// nothing to weigh and so has no statistics to report.
	fn print_weights(&mut self, which: &[usize], out: &mut dyn Write) -> bool {
		if !self.current().feasible {
			outputln!(
				out,
				"The model is infeasible under the current assumptions."
			);
			outputln!(out, "%%%mzn-facet-weights: []");
			return false;
		}
		// The probe bound is reported against the full current facet set, the
		// number of facets each recomputation re-probes.
		let facet_count = self.current().facets.len();
		let mut weights = self.inner.weigh(which);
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
			2 * count * facet_count
		);
		outputln!(out, "  true  false  facet");
		for &(index, assert_true, assert_false) in &weights {
			outputln!(
				out,
				"  {:>4}  {:>5}  [{index}] {}",
				weight_display(assert_true),
				weight_display(assert_false),
				self.inner.candidates()[index].label
			);
		}
		let entries: Vec<String> = weights
			.iter()
			.map(|&(index, assert_true, assert_false)| {
				format!(
					"{}={}/{}",
					self.inner.candidates()[index].label,
					weight_display(assert_true),
					weight_display(assert_false)
				)
			})
			.collect();
		outputln!(out, "%%%mzn-facet-weights: [{}]", entries.join(", "));
		true
	}

	/// Describe a stack entry compactly, as the user typed it, e.g.
	/// `screen4k=true` or `viol<=2`. Used for the status line.
	fn describe_entry(&self, entry: StackEntry) -> String {
		match entry {
			StackEntry::Facet { index, value } => {
				format!("{}={value}", self.inner.candidates()[index].label)
			}
			StackEntry::ChainBound {
				chain,
				le,
				threshold,
				..
			} => format!(
				"{}{}{threshold}",
				self.inner.chains()[chain].label,
				if le { "<=" } else { ">=" }
			),
		}
	}

	/// Describe a stack entry verbosely, with the candidate index for a facet,
	/// e.g. `[3] ssd2tb = true` or `viol <= 2`. Used in the `why` explanation.
	fn describe_entry_verbose(&self, entry: StackEntry) -> String {
		match entry {
			StackEntry::Facet { index, value } => {
				format!(
					"[{index}] {} = {value}",
					self.inner.candidates()[index].label
				)
			}
			StackEntry::ChainBound {
				chain,
				le,
				threshold,
				..
			} => format!(
				"{} {} {threshold}",
				self.inner.chains()[chain].label,
				if le { "<=" } else { ">=" }
			),
		}
	}

	/// Print the assumption stack and the current facet count.
	fn print_status(&self, out: &mut dyn Write) {
		let stack = self.inner.stack();
		if stack.is_empty() {
			outputln!(out, "Stack is empty.");
		} else {
			let entries: Vec<String> = stack
				.iter()
				.map(|&entry| self.describe_entry(entry))
				.collect();
			outputln!(out, "Stack (depth {}): {}", stack.len(), entries.join(", "));
		}
		// Once something has been dropped, the active assumptions no longer
		// show the whole history, so print the track as well.
		let track = self.inner.track();
		if track
			.iter()
			.any(|step| matches!(step, TrackStep::Drop { .. }))
		{
			let steps: Vec<String> = track
				.iter()
				.map(|&step| match step {
					TrackStep::Activate(entry) => self.describe_entry(entry),
					TrackStep::Drop { step } => match track[step] {
						TrackStep::Activate(entry) => {
							format!("drop {}", self.describe_entry(entry))
						}
						TrackStep::Drop { .. } => {
							unreachable!("a drop always targets an activation")
						}
					},
				})
				.collect();
			outputln!(out, "Track ({} steps): {}", track.len(), steps.join(", "));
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
		// Borrow the rendering context out of `self` so the solution callback can
		// hold it while `self.inner` is borrowed mutably for the solve.
		let fzn = &self.fzn;
		let var_map = &self.var_map;
		let mut printed = false;
		let status = self.inner.solve_current(|sol| {
			outputln!(out, "{SOLUTION_BEGIN}");
			output!(out, "{}", SolutionWrap { sol, fzn, var_map });
			outputln!(out, "{SOLUTION_END}");
			printed = true;
		});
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
	fn run_repl(
		&mut self,
		mut input: impl BufRead,
		statistics: bool,
		out: &mut dyn Write,
	) -> Result<(), String> {
		outputln!(
			out,
			"Facet exploration: {} candidates, {} facets. Type 'help' for commands.",
			self.inner.candidates().len(),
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
			if !self.dispatch(line.trim(), statistics, out) {
				break;
			}
		}
		Ok(())
	}

	/// Execute a single REPL command. Returns `false` when the loop should
	/// stop.
	fn dispatch(&mut self, command: &str, statistics: bool, out: &mut dyn Write) -> bool {
		let mut tokens = command.split_whitespace();
		// Which kind of statistics block, if any, this command should report:
		// commands that solve report their cost, the rest report nothing.
		let mut report = StatKind::None;
		match tokens.next() {
			None => {}
			Some("list") => self.print_facets(out),
			Some("weights") => {
				// Only a command that actually solved has statistics to report.
				// Reporting a rejected one would reprint the *previous*
				// operation's numbers, which reads as a second, free operation.
				if self.dispatch_weights(tokens, out) {
					report = StatKind::Weigh;
				}
			}
			Some("status") => self.print_status(out),
			Some("withdraw") => match self.withdraw() {
				Ok(()) => self.print_status(out),
				Err(err) => outputln!(out, "{err}"),
			},
			Some("reset") => {
				self.reset();
				self.print_status(out);
			}
			Some("assert") => {
				if self.dispatch_assert(tokens, out) {
					report = StatKind::Step;
				}
			}
			Some("drop") => {
				if self.dispatch_drop(tokens, out) {
					report = StatKind::Step;
				}
			}
			Some("why") => self.print_removal(out),
			Some("solution" | "sol") => self.print_solution(out),
			Some("quit" | "exit") => return false,
			Some("help") => print_help(out),
			Some(other) => {
				outputln!(out, "unknown command “{other}”; type 'help' for commands.");
			}
		}
		if statistics {
			match report {
				StatKind::None => {}
				StatKind::Step => self.print_step_statistics(out),
				StatKind::Weigh => self.print_weigh_statistics(out),
			}
		}
		true
	}

	/// Handle the `drop <index>` / `drop <chain>` command: drop an active
	/// facet or chain bound from the assumptions, appending a drop step to the
	/// track. Unlike `withdraw`, any active step can be dropped, not only the
	/// most recent one.
	///
	/// Returns whether the drop was applied, so the caller only reports
	/// statistics for a step that actually recomputed.
	fn dispatch_drop<'a>(
		&mut self,
		mut tokens: impl Iterator<Item = &'a str>,
		out: &mut dyn Write,
	) -> bool {
		let Some(target) = tokens.next() else {
			outputln!(out, "usage: drop <index> or drop <chain>");
			return false;
		};
		let Some(step) = self.active_step_named(target) else {
			outputln!(out, "“{target}” is not an active step; see 'status'.");
			return false;
		};
		let TrackStep::Activate(entry) = self.inner.track()[step] else {
			unreachable!("only activations are active steps")
		};
		match self.inner.drop_step(step) {
			Ok(()) => {
				let reopened = self
					.inner
					.removal_breakdown()
					.map_or(0, |changes| changes.reopened.len());
				outputln!(
					out,
					"Dropped {}: {} facets now ({reopened} reopened).",
					self.describe_entry_verbose(entry),
					self.current().facets.len()
				);
				true
			}
			Err(err) => {
				outputln!(out, "{err}");
				false
			}
		}
	}

	/// Handle the `weights [<index>...]` command: with no indices, weigh every
	/// current facet; otherwise weigh only the listed candidates, each of which
	/// must be a current facet.
	///
	/// Returns whether weighing actually ran, so the caller only reports
	/// statistics for a command that did the work.
	fn dispatch_weights<'a>(
		&mut self,
		tokens: impl Iterator<Item = &'a str>,
		out: &mut dyn Write,
	) -> bool {
		let mut targets = Vec::new();
		for token in tokens {
			let Ok(index) = token.parse::<usize>() else {
				outputln!(out, "expected a candidate index, got “{token}”.");
				return false;
			};
			if index >= self.inner.candidates().len() {
				outputln!(out, "no candidate with index {index}.");
				return false;
			}
			if !self.current().facets.contains(&index) {
				outputln!(
					out,
					"candidate [{index}] {} is not a current facet.",
					self.inner.candidates()[index].label
				);
				return false;
			}
			targets.push(index);
		}
		self.print_weights(&targets, out)
	}

	/// Handle the `assert` command: either `assert <index> [true|false]` for a
	/// facet, or `assert <chain> <= <int>` / `assert <chain> >= <int>` for a
	/// chain bound.
	///
	/// Returns whether the assertion was applied. A rejected assertion — a
	/// malformed command, or a candidate that is not a facet under the current
	/// stack — pushes nothing and solves nothing, so the caller must not report
	/// a navigation step for it: the session's `last_step` still holds the
	/// *previous* step, and reprinting it would double-count that step at zero
	/// cost. (Measured: this inflated the evaluation's RQ3 step count by 21%.)
	fn dispatch_assert<'a>(
		&mut self,
		tokens: impl Iterator<Item = &'a str>,
		out: &mut dyn Write,
	) -> bool {
		let parts: Vec<&str> = tokens.collect();
		// Chain bound: `<chain> <= <int>` or `<chain> >= <int>`, with or without
		// spaces around the operator (joining the tokens normalizes both forms).
		let joined = parts.join("");
		if let Some((label, le, value)) = parse_chain_bound(&joined) {
			let value = match parse_int(value) {
				Ok(value) => value,
				Err(err) => {
					outputln!(out, "{err}");
					return false;
				}
			};
			match self.assert_chain(label, le, value) {
				Ok(()) => {
					let chain = self
						.inner
						.index_of_chain(label)
						.expect("assert_chain validated it");
					outputln!(
						out,
						"Asserted {label} {} {value}: {}.",
						if le { "<=" } else { ">=" },
						self.chain_summary(chain)
					);
				}
				Err(err) => {
					outputln!(out, "{err}");
					return false;
				}
			}
			return true;
		}
		let mut parts = parts.into_iter();
		let Some(index) = parts.next() else {
			outputln!(
				out,
				"usage: assert <index> [true|false]  or  assert <chain> <= <int>"
			);
			return false;
		};
		let Ok(index) = index.parse::<usize>() else {
			outputln!(out, "expected a candidate index, got “{index}”.");
			return false;
		};
		let value = match parts.next() {
			None => true,
			Some(token) => match parse_bool(token) {
				Ok(value) => value,
				Err(err) => {
					outputln!(out, "{err}");
					return false;
				}
			},
		};
		match self.assert(index, value) {
			Ok(()) => {
				outputln!(
					out,
					"Asserted [{index}] {} = {value}: {}.",
					self.inner.candidates()[index].label,
					self.facets_remaining_summary()
				);
			}
			Err(err) => {
				outputln!(out, "{err}");
				return false;
			}
		}
		true
	}

	/// Explain the most recent assertion: the facets it removed, grouped by why
	/// each one left the set (now cautious, now non-brave, or undetermined).
	fn print_removal(&self, out: &mut dyn Write) {
		let track = self.inner.track();
		if let (Some(&TrackStep::Drop { step }), Some(changes)) =
			(track.last(), self.inner.removal_breakdown())
		{
			let TrackStep::Activate(entry) = track[step] else {
				unreachable!("a drop always targets an activation")
			};
			outputln!(
				out,
				"Most recent step: drop {} ({} facets reopened).",
				self.describe_entry_verbose(entry),
				changes.reopened.len()
			);
			self.print_removed_group(out, "open again", &changes.reopened);
			return;
		}
		let (Some(&entry), Some(breakdown)) =
			(self.inner.stack().last(), self.inner.removal_breakdown())
		else {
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
			.map(|&i| format!("[{i}] {}", self.inner.candidates()[i].label))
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
	outputln!(
		out,
		"  drop <index|chain>      drop an active facet or chain bound (any step, not only the last)"
	);
	outputln!(
		out,
		"  withdraw                undo the last step (an assertion or a drop)"
	);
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

// The conversions from the CLI's facet options to the engine's types live
// here rather than in `cli.rs`, which `xtask` compiles without `huub`.
impl From<CliFacetStrategy> for Strategy {
	fn from(value: CliFacetStrategy) -> Self {
		match value {
			CliFacetStrategy::PerCandidate => Strategy::PerCandidate,
			CliFacetStrategy::Phased => Strategy::PhasedPerCandidate,
			CliFacetStrategy::Bundled => Strategy::Bundled,
		}
	}
}

impl From<CliWeighMethod> for WeighMethod {
	fn from(value: CliWeighMethod) -> Self {
		match value {
			CliWeighMethod::Recompute => WeighMethod::Recompute,
			CliWeighMethod::CoOccurrence => WeighMethod::CoOccurrence,
		}
	}
}

impl FacetArgs {
	/// The strategy each session operation should use: the default for every
	/// operation the caller did not override.
	pub(crate) fn strategies(&self) -> Strategies {
		let default = Strategies::default();
		Strategies {
			init: self.strategy.map_or(default.init, Into::into),
			step: self.step_strategy.map_or(default.step, Into::into),
			weigh: self.weigh_strategy.map_or(default.weigh, Into::into),
			weigh_method: self.weigh_method.map_or(default.weigh_method, Into::into),
		}
	}
}

#[cfg(test)]
mod tests {
	use std::io::Cursor;

	use huub::facet::Strategies;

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

	/// Build a session over the same fixture with extra command-line flags.
	fn laptop_session_with(flags: &[&str]) -> FacetSession {
		let cli = Cli::try_parse_from(
			["huub", "facet", "./corpus/facet_laptop_config.fzn.json"]
				.iter()
				.chain(flags)
				.copied(),
		)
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
	fn strategy_flag_changes_the_probe_count_not_the_classification() {
		let bundled = laptop_session();
		let per_candidate = laptop_session_with(&["--strategy", "per-candidate"]);

		// The accelerator is exactly that: the same answer, fewer probes.
		assert_eq!(
			bundled.current().facets,
			per_candidate.current().facets,
			"the strategy must not change the classification"
		);
		assert_eq!(bundled.current().classes, per_candidate.current().classes);
		assert!(
			bundled.inner.stats().init.probes < per_candidate.inner.stats().init.probes,
			"bundling should settle this facet-heavy set in fewer probes: {} vs {}",
			bundled.inner.stats().init.probes,
			per_candidate.inner.stats().init.probes
		);
		// Unspecified operations keep their defaults.
		assert_eq!(
			per_candidate.inner.strategies().weigh,
			Strategies::default().weigh
		);
	}

	#[test]
	fn asserting_a_high_weight_facet_collapses_the_rest() {
		// Asserting the 4K screen forces the whole configuration (the worked example in
		// `docs/src/modelling/facet-exploration.md`).
		let mut session = laptop_session();
		session.assert(SCREEN4K, true).unwrap();
		assert!(session.current().facets.is_empty());
	}

	#[test]
	fn asserting_a_low_weight_facet_keeps_others() {
		// Asserting the 2 TB SSD only rules out the 4K screen and the premium
		// bundle; four candidates stay facets (the worked example in
		// `docs/src/modelling/facet-exploration.md`).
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
		assert!(session.inner.stack().is_empty());
	}

	#[test]
	fn reset_clears_the_whole_stack() {
		let mut session = laptop_session();
		session.assert(SSD2TB, true).unwrap();
		session.assert(GPU, true).unwrap();
		session.reset();
		assert!(session.inner.stack().is_empty());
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
		session
			.run_repl(Cursor::new(script), false, &mut out)
			.unwrap();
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
	fn repl_reports_statistics_only_for_commands_that_solved() {
		let mut session = laptop_session();
		// Assert the 4K screen (a real step), then assert it again: the second
		// command is rejected, pushes nothing, and solves nothing.
		let script = "assert 2 true\nassert 2 true\nweights 2\nwithdraw\nquit\n";
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new(script), true, &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();

		// Exactly one step block: the rejected assert must not reprint the
		// previous step's statistics as though it were a second step. Likewise
		// the rejected `weights` (index 2 is no longer a facet) emits none.
		assert!(out.contains("is not a current facet"), "{out}");
		assert_eq!(
			out.matches(r#"blockType="facetStep""#).count(),
			1,
			"a rejected assert must not emit a step block: {out}"
		);
		assert_eq!(
			out.matches(r#"blockType="facetWeigh""#).count(),
			0,
			"a rejected weights must not emit a weigh block: {out}"
		);
		// `withdraw` costs no search and has never reported statistics, so the
		// one step block is the only block the whole script produces.
		assert_eq!(out.matches("%%%mzn-stat: blockType").count(), 1, "{out}");
	}

	#[test]
	fn repl_why_explains_why_each_facet_was_removed() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("assert 3 true\nwhy\nquit\n"), false, &mut out)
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
	fn repl_drop_removes_an_earlier_step() {
		let mut session = laptop_session();
		let script = "assert 3 true\nassert 0 true\ndrop 3\nwhy\nstatus\ndrop 3\nquit\n";
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new(script), false, &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();

		// Dropping the first assertion (not the last) reopens the 2 TB SSD.
		assert!(out.contains("Dropped [3] ssd2tb = true:"), "{out}");
		assert!(
			out.contains("Most recent step: drop [3] ssd2tb = true"),
			"{out}"
		);
		assert!(out.contains("open again: "), "{out}");
		assert!(out.contains("[3] ssd2tb"), "{out}");
		assert!(out.contains("Stack (depth 1): gpu=true"), "{out}");
		assert!(
			out.contains("Track (3 steps): ssd2tb=true, gpu=true, drop ssd2tb=true"),
			"{out}"
		);
		// A dropped step cannot be dropped again.
		assert!(out.contains("“3” is not an active step"), "{out}");
		assert!(session.current().facets.contains(&SSD2TB));
	}

	#[test]
	fn repl_why_on_an_empty_stack_explains_nothing() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("why\nquit\n"), false, &mut out)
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
		session
			.run_repl(Cursor::new("status\n"), false, &mut out)
			.unwrap();
		assert!(String::from_utf8(out).unwrap().contains("7 facets."));
	}

	#[test]
	fn repl_solution_prints_a_marked_solution() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("solution\nquit\n"), false, &mut out)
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
		// Asserting the 4K screen forces the whole configuration (the worked example in
		// `docs/src/modelling/facet-exploration.md`): the
		// printed solution must reflect the chain screen4k -> gpu -> battery.
		session.assert(SCREEN4K, true).unwrap();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("solution\nquit\n"), false, &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(out.contains("screen4k = true;"), "{out}");
		assert!(out.contains("gpu = true;"), "{out}");
		assert!(out.contains("battery = true;"), "{out}");
	}

	#[test]
	fn weights_match_the_worked_example() {
		use huub::facet::Weight;

		let mut session = laptop_session();
		// Weighing returns both polarities per facet, as `(index, true, false)`.
		let weights = session.inner.weigh(&[]);
		let polarities = |index: usize| {
			weights
				.iter()
				.find(|&&(i, _, _)| i == index)
				.map(|&(_, t, f)| (t, f))
		};

		// Asserting the 4K screen true collapses the whole configuration (weight
		// 7); asserting it false only rules out the premium bundle (weight 2). The
		// 2 TB SSD removes three facets true but only itself false (the worked example
		// in `docs/src/modelling/facet-exploration.md`).
		assert_eq!(
			polarities(SCREEN4K),
			Some((Weight::Exact(7), Weight::Exact(2)))
		);
		assert_eq!(
			polarities(SSD2TB),
			Some((Weight::Exact(3), Weight::Exact(1)))
		);
		// Every facet at least removes itself in either polarity.
		assert!(
			weights
				.iter()
				.all(|&(_, t, f)| matches!(t, Weight::Exact(n) if n >= 1)
					&& matches!(f, Weight::Exact(n) if n >= 1))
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
			.run_repl(Cursor::new("weights\nquit\n"), false, &mut out)
			.unwrap();
		let out = String::from_utf8(out).unwrap();
		assert!(out.contains("%%%mzn-facet-weights: [screen4k=7"), "{out}");
	}

	#[test]
	fn repl_weights_command_accepts_a_subset() {
		let mut session = laptop_session();
		let mut out = Vec::new();
		session
			.run_repl(Cursor::new("weights 0 3\nquit\n"), false, &mut out)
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
			.run_repl(Cursor::new("weights 0\nquit\n"), false, &mut out)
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
			.run_repl(
				Cursor::new("assert viol <= 2\nlist\nquit\n"),
				false,
				&mut out,
			)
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
			.run_repl(Cursor::new("assert viol >= 2\nquit\n"), false, &mut out)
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
				false,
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
		assert!(session.inner.stack().is_empty());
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
	}
}
