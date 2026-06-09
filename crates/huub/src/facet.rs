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

use crate::solver::{BoolView, Solver, Status, Valuation, View};

/// A facet candidate: a fully reified Boolean view together with a
/// human-readable label used when reporting the candidate to a user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
	/// A human-readable label for the candidate (e.g. a FlatZinc identifier).
	pub label: String,
	/// The fully reified Boolean view that the candidate tracks.
	pub view: View<bool>,
}

/// The classification of a [`Candidate`] under a set of base assumptions.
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
	/// Proven unsatisfiable under the probed assumptions.
	Unsat,
	/// Interrupted before a result was reached.
	Unknown,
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
/// The candidates should be fully reified Boolean views (see the module
/// documentation); the `base` literals are the currently asserted facets, if
/// any. Indices in the returned [`FacetReport`] are positions in `candidates`.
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
/// 		view: map.get(&mut solver, gpu),
/// 	},
/// 	Candidate {
/// 		label: "battery".to_owned(),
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
	classify(slv, candidates, base, &vec![Mode::Probe; candidates.len()])
}

/// Recompute the facets after asserting a facet, reusing a cached `parent`
/// report computed under the previous base.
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
	let mut modes = vec![Mode::Probe; candidates.len()];
	// Carry over every candidate's parent class, then re-open only the parent's
	// facets for active probing under the tighter base.
	for &(i, class) in &parent.classes {
		modes[i] = Mode::Carry(class);
	}
	for &i in &parent.facets {
		modes[i] = Mode::Probe;
	}
	classify(slv, candidates, base, &modes)
}

/// Run one probe and, on success, harvest the value of every candidate from the
/// witness. The witness [`Solution`](crate::solver::Solution) is only valid
/// inside the callback, so the values are collected in place.
fn probe(
	slv: &mut Solver,
	base: &[View<bool>],
	test: Option<View<bool>>,
	candidates: &[Candidate],
) -> Probe {
	let mut witness = None;
	let status = slv.solve_assuming(
		base.iter().copied().chain(test),
		|sol| witness = Some(candidates.iter().map(|c| c.view.val(sol)).collect()),
		|_| {},
	);
	match status {
		Status::Satisfied => {
			Probe::Sat(witness.expect("a satisfied probe must invoke the solution callback"))
		}
		Status::Unsatisfiable => Probe::Unsat,
		// `solve_assuming` only ever yields the three states above, but folding
		// `Complete` into `Unknown` keeps the match total and conservative.
		Status::Unknown | Status::Complete => Probe::Unknown,
	}
}

/// The shared classification pass behind [`compute_facets`] and
/// [`recompute_facets`].
fn classify(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	modes: &[Mode],
) -> FacetReport {
	let n = candidates.len();
	let mut track = vec![Tracking::default(); n];

	// Constant candidates are forced without probing.
	for i in 0..n {
		if matches!(modes[i], Mode::Probe)
			&& let BoolView::Const(b) = candidates[i].view.0
		{
			track[i].forced = Some(b);
		}
	}

	// Feasibility and the initial harvest.
	match probe(slv, base, None, candidates) {
		Probe::Unsat => {
			return FacetReport {
				feasible: false,
				classes: Vec::new(),
				facets: Vec::new(),
			};
		}
		// No witness to harvest: every actively probed, non-constant candidate
		// stays undetermined.
		Probe::Unknown => return finalize(modes, &track),
		Probe::Sat(values) => harvest(&mut track, modes, &values),
	}

	// Resolve candidates witnessed in only one polarity so far by probing the
	// unseen polarity; each satisfiable probe also harvests the others.
	while let Some(i) = (0..n).find(|&i| {
		matches!(modes[i], Mode::Probe)
			&& track[i].forced.is_none()
			&& !track[i].gave_up
			&& (track[i].seen_true ^ track[i].seen_false)
	}) {
		let unseen_true = !track[i].seen_true;
		let test = if unseen_true {
			candidates[i].view
		} else {
			!candidates[i].view
		};
		match probe(slv, base, Some(test), candidates) {
			Probe::Sat(values) => harvest(&mut track, modes, &values),
			// The unseen polarity is unreachable, so the candidate is forced to
			// the polarity already seen.
			Probe::Unsat => track[i].forced = Some(!unseen_true),
			Probe::Unknown => track[i].gave_up = true,
		}
	}

	finalize(modes, &track)
}

/// Record the witnessed value of every actively probed, not-yet-forced
/// candidate.
fn harvest(track: &mut [Tracking], modes: &[Mode], values: &[bool]) {
	for (i, &value) in values.iter().enumerate() {
		if matches!(modes[i], Mode::Probe) && track[i].forced.is_none() {
			if value {
				track[i].seen_true = true;
			} else {
				track[i].seen_false = true;
			}
		}
	}
}

/// Assemble a feasible [`FacetReport`] from the bookkeeping, taking carried
/// candidates' classes verbatim.
fn finalize(modes: &[Mode], track: &[Tracking]) -> FacetReport {
	let mut classes = Vec::with_capacity(modes.len());
	let mut facets = Vec::new();
	for (i, mode) in modes.iter().enumerate() {
		let class = match *mode {
			Mode::Probe => track[i].class(),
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
	}
}

#[cfg(test)]
mod tests {
	use pindakaas::constraint::propositional_logic::Formula;

	use crate::{
		facet::{Candidate, Class, FacetReport, compute_facets, recompute_facets},
		model::Model,
		solver::{BoolView, Solver, Status, TerminationSignal, View},
	};

	/// Build a candidate from a solver view and a label.
	fn candidate(view: View<bool>, label: &str) -> Candidate {
		Candidate {
			label: label.to_owned(),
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
}
