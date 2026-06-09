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
	time::Instant,
};

use huub::{
	facet::{
		Candidate, FacetReport, Weight, compute_facets_bundled, recompute_facets, weigh_facet,
	},
	lower::Lowerer,
	solver::{Solver, TerminationSignal, View},
};

use crate::{LoweredInstance, cli::FacetArgs, load_and_lower};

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
	/// The asserted facets, each a `(candidate index, asserted value)` pair.
	stack: Vec<(usize, bool)>,
	/// The cached report at each stack depth; `reports[d]` corresponds to the
	/// first `d` entries of `stack`. Always holds at least the empty-stack
	/// report, so `reports.last()` is the current report.
	reports: Vec<FacetReport>,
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
	let (mut solver, candidates) = match load_and_lower(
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
		LoweredInstance::Lowered { solver, meta, .. } => {
			let candidates: Vec<Candidate> = meta
				.facets
				.into_iter()
				.map(|(label, view)| Candidate { label, view })
				.collect();
			(solver, candidates)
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

	Ok(Some(FacetSession::new(solver, candidates)))
}

impl FacetSession {
	/// Build a session and compute the facets under the empty assumption stack.
	fn new(mut solver: Solver, candidates: Vec<Candidate>) -> Self {
		// The initial classification is the largest one — the full candidate set,
		// where facets typically dominate — so it uses bundled probing. Every
		// later step goes through `recompute_facets` over a small, often collapsing
		// facet set, where per-candidate probing is the better fit.
		let report = compute_facets_bundled(&mut solver, &candidates, &[]);
		Self {
			solver,
			candidates,
			stack: Vec::new(),
			reports: vec![report],
		}
	}

	/// The report at the current stack depth.
	fn current(&self) -> &FacetReport {
		self.reports
			.last()
			.expect("the empty-stack report is always present")
	}

	/// The base assumption literals for the current stack, each candidate's
	/// view taken in its asserted polarity.
	fn base(&self) -> Vec<View<bool>> {
		self.stack
			.iter()
			.map(|&(index, value)| {
				let view = self.candidates[index].view;
				if value { view } else { !view }
			})
			.collect()
	}

	/// Find the candidate index for a label, preferring the first match.
	fn index_of(&self, label: &str) -> Option<usize> {
		self.candidates.iter().position(|c| c.label == label)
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
		let parent = self.current().clone();
		self.stack.push((index, value));
		let base = self.base();
		let report = recompute_facets(&mut self.solver, &self.candidates, &base, &parent);
		self.reports.push(report);
		Ok(())
	}

	/// Withdraw the most recent assertion, restoring the cached report.
	fn withdraw(&mut self) -> Result<(), String> {
		if self.stack.is_empty() {
			return Err("the assumption stack is already empty".to_owned());
		}
		let _ = self.stack.pop();
		let _ = self.reports.pop();
		Ok(())
	}

	/// Clear the whole assumption stack back to the empty-stack report.
	fn reset(&mut self) {
		self.stack.clear();
		self.reports.truncate(1);
	}

	/// Apply a preset assertion of the form `LABEL`, `LABEL=true`, or
	/// `LABEL=false` (a bare `LABEL` asserts true).
	fn apply_preset(&mut self, preset: &str, out: &mut dyn Write) -> Result<(), String> {
		let (label, value) = match preset.split_once('=') {
			Some((label, value)) => (label, parse_bool(value)?),
			None => (preset, true),
		};
		let index = self
			.index_of(label)
			.ok_or_else(|| format!("no candidate labelled “{label}”"))?;
		let before = self.current().facets.len();
		self.assert(index, value)?;
		let after = self.current().facets.len();
		outputln!(
			out,
			"Asserted {label} = {value}: {after} facets remain ({} removed).",
			before - after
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
	/// `%%%mzn-facet-weights` line. Weighing costs one recomputation per
	/// facet, so it is only run on explicit request (`--weights`/`--weigh` or
	/// the `weights` command), and weighing a chosen subset is the cheaper way
	/// to compare a few candidates.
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
		let mut weights: Vec<(usize, Weight)> = targets
			.iter()
			.map(|&index| {
				(
					index,
					weigh_facet(&mut self.solver, &self.candidates, &base, &report, index),
				)
			})
			.collect();
		// Most restrictive first; ties and unknown weights fall back to candidate
		// order so the output is reproducible.
		weights.sort_by(|&(ai, aw), &(bi, bw)| {
			weight_rank(bw).cmp(&weight_rank(aw)).then(ai.cmp(&bi))
		});

		let count = weights.len();
		outputln!(
			out,
			"Facet weights ({count} facets, up to {} probes; weight = facets removed):",
			count * report.facets.len()
		);
		for &(index, weight) in &weights {
			outputln!(
				out,
				"  {:>3}  [{index}] {}",
				weight_display(weight),
				self.candidates[index].label
			);
		}
		let entries: Vec<String> = weights
			.iter()
			.map(|&(index, weight)| {
				format!(
					"{}={}",
					self.candidates[index].label,
					weight_display(weight)
				)
			})
			.collect();
		outputln!(out, "%%%mzn-facet-weights: [{}]", entries.join(", "));
	}

	/// Print the assumption stack and the current facet count.
	fn print_status(&self, out: &mut dyn Write) {
		if self.stack.is_empty() {
			outputln!(out, "Stack is empty.");
		} else {
			let entries: Vec<String> = self
				.stack
				.iter()
				.map(|&(index, value)| format!("{}={value}", self.candidates[index].label))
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

	/// Handle the `assert <index> [true|false]` command.
	fn dispatch_assert<'a>(
		&mut self,
		mut tokens: impl Iterator<Item = &'a str>,
		out: &mut dyn Write,
	) {
		let Some(index) = tokens.next() else {
			outputln!(out, "usage: assert <index> [true|false]");
			return;
		};
		let Ok(index) = index.parse::<usize>() else {
			outputln!(out, "expected a candidate index, got “{index}”.");
			return;
		};
		let value = match tokens.next() {
			None => true,
			Some(token) => match parse_bool(token) {
				Ok(value) => value,
				Err(err) => {
					outputln!(out, "{err}");
					return;
				}
			},
		};
		let before = self.current().facets.len();
		match self.assert(index, value) {
			Ok(()) => {
				let after = self.current().facets.len();
				outputln!(
					out,
					"Asserted [{index}] {} = {value}: {after} facets remain ({} removed).",
					self.candidates[index].label,
					before - after
				);
			}
			Err(err) => outputln!(out, "{err}"),
		}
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

/// Print the REPL command reference.
fn print_help(out: &mut dyn Write) {
	outputln!(out, "Commands:");
	outputln!(out, "  list                    show the current facets");
	outputln!(
		out,
		"  weights [<index>...]    weigh all facets, or only the listed ones (slow)"
	);
	outputln!(
		out,
		"  assert <index> [bool]   assert a facet (default true) and recompute"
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
			out.contains("Asserted [3] ssd2tb = true: 4 facets remain (3 removed)."),
			"{out}"
		);
		// After withdrawing, asserting the 4K screen collapses all seven.
		assert!(
			out.contains("Asserted [2] screen4k = true: 0 facets remain (7 removed)."),
			"{out}"
		);
		assert!(out.contains("Stack (depth 1): screen4k=true"), "{out}");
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
	fn weights_match_the_worked_example() {
		use huub::facet::{Weight, weigh_facets};

		let mut session = laptop_session();
		let base = session.base();
		let report = session.current().clone();
		let weights = weigh_facets(&mut session.solver, &session.candidates, &base, &report);
		let weight_of = |index: usize| weights.iter().find(|&&(i, _)| i == index).map(|&(_, w)| w);

		// Asserting the 4K screen collapses the whole configuration (weight 7),
		// while the 2 TB SSD removes only three facets (doc §12).
		assert_eq!(weight_of(SCREEN4K), Some(Weight::Exact(7)));
		assert_eq!(weight_of(SSD2TB), Some(Weight::Exact(3)));
		// Every facet at least removes itself, so no weight is below one.
		assert!(
			weights
				.iter()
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
		// The 4K screen is the lowest-indexed maximum-weight facet, so it heads
		// both the human listing and the machine line.
		assert!(out.contains("%%%mzn-facet-weights: [screen4k=7"), "{out}");
		assert!(out.contains("ssd2tb=3"), "{out}");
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

		// Exactly the two requested facets are weighed, sorted by weight.
		assert!(out.contains("Facet weights (2 facets"), "{out}");
		assert_eq!(out.matches("%%%mzn-facet-weights:").count(), 1, "{out}");
		assert!(
			out.contains("%%%mzn-facet-weights: [ssd2tb=3, gpu=2]"),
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
			out.contains("%%%mzn-facet-weights: [ssd2tb=3, gpu=2]"),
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
}
