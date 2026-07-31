//! Weighing a whole facet set from one shared co-occurrence relation.
//!
//! This module is Alg. 2 `WeightFacets` of *Faceted Navigation for Constraint
//! Programming*: it fills the paper's `compat` matrix over the `2|F|` candidate
//! literals, probing only the pairs no witness has settled, and reads every
//! facet's weight off the finished matrix. See the parent
//! [`facet`](super) module's "Relation to the paper" for the shared vocabulary,
//! and [`Weight`](super::Weight) for the factor of two between the weights
//! reported here (counted over candidates) and the paper's `ω` (counted over
//! literals).
//!
//! The weight of a facet is a *pairwise* property of the solution space. Write
//! `compat(x, y)` for "`A ∪ {x, y}` is satisfiable", where `A` is the base the
//! facets were computed under. A candidate `c` is still a facet after asserting
//! a literal `ℓ` exactly when both of its polarities survive `ℓ`, so
//!
//! ```text
//! weight(ℓ) = |{ c ∈ F : ¬compat(ℓ, c) or ¬compat(ℓ, ¬c) }|
//! ```
//!
//! — the candidates asserting `ℓ` *forces*, which is what
//! [`Weight`](super::Weight) counts. Weighing therefore reduces to deciding,
//! for pairs of candidate literals, whether the two can hold together.
//!
//! # Why one matrix beats many recomputations
//!
//! [`weigh_facet`](super::weigh_facet) answers that question for one row at a
//! time and throws the answers away: it recomputes the facet set under
//! `A ∪ {ℓ}` from a fresh classifier, so nothing a witness reveals about other
//! facets — or about the *other* polarity of the same facet — survives the
//! call. This module keeps the answers in a three-valued matrix over the `2|F|`
//! candidate literals: a pair is *compatible* once a solution witnessing both
//! has been seen, *incompatible* once a probe over the two has been refuted,
//! and *unknown* otherwise. Four things follow, none of which depends on how
//! well witnesses happen to cover:
//!
//! - `compat` is symmetric, so every unknown pair is probed once rather than
//!   once per row.
//! - Every satisfiable probe returns a complete assignment
//!   ([`probe_assuming`](super::probe_assuming)), which witnesses one literal
//!   per candidate and so settles a whole clique of pairs — spread over every
//!   row it satisfies, not just the row being weighed.
//! - The two polarities of a facet read the same matrix, where today they share
//!   nothing.
//! - A row whose literal some pooled witness already satisfies needs no
//!   feasibility probe, so the hard floor of one such probe per row disappears.
//!
//! Only the remaining unknown cells need a probe of their own, and each of
//! those establishes a forced consequence rather than merely a bound.
//!
//! # What stays the same
//!
//! Each probe assumes `A ∪ {ℓ}` as its base and one test literal on top, the
//! same shape (and the same stable assumption prefix) as the recomputation it
//! replaces, and rows are filled one at a time so that prefix churns as rarely
//! as it does today. Within a row the solver's phase is biased toward the
//! polarities that are still unknown, exactly as
//! [`Strategy::PhasedPerCandidate`](super::Strategy::PhasedPerCandidate) does,
//! so one witness settles many cells at once.
//!
//! Under a time limit a weight is reported [`Weight::Exact`](super::Weight)
//! only when every candidate is *settled* in its row — refuted on one side, or
//! witnessed on both. One refutation is enough to settle a candidate, since
//! both compatibility and incompatibility are permanent facts about `A` rather
//! than artefacts of the search: every reported weight is therefore the weight
//! an uninterrupted run would report. Because the matrix is shared, *which*
//! weights come back [`Weight::Unknown`](super::Weight) can differ from the
//! per-facet recomputation, which resolves each row in isolation.

use super::{Candidate, FacetReport, Probe, Weight, probe_assuming, weigh_facet_probed};
use crate::solver::{Solver, View};

/// The largest facet set weighed from a materialised matrix.
///
/// The matrix holds `(2|F|)²` two-bit cells, so it costs `(2|F|)² / 4` bytes:
/// a kilobyte at 32 facets, a megabyte at a thousand, and 17 MB at the cap.
/// Beyond it [`weigh_facets_together`] falls back to per-facet recomputation
/// rather than allocating. The cap is a memory guard, not a working limit —
/// weighing a facet set anywhere near this size costs millions of solves, so
/// nothing that completes in practice reaches it.
const MAX_MATRIX_FACETS: usize = 4096;

/// The known relationship between two candidate literals under the base.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cell {
	/// No solution witnessing both has been seen, and no probe has refuted
	/// them. Non-terminal: any later witness or probe may settle it.
	Unknown,
	/// A solution of the base satisfying both literals has been seen.
	Compat,
	/// The base together with both literals was proven unsatisfiable.
	Incompat,
}

/// A three-valued co-occurrence relation over the `2|F|` literals of a facet
/// set, under one fixed base: the paper's `compat` matrix, with the third value
/// distinguishing "no probe yet" from "refuted".
///
/// Literals are indexed by facet position: `2k` is facet `k` asserted true and
/// `2k + 1` its negation, so [`flip`] toggles a polarity. Both relations are
/// symmetric and stored as row-major bitsets.
#[derive(Debug)]
struct CoMatrix {
	/// The number of literals, `2|F|`.
	lits: usize,
	/// The `u64`s per row, `⌈lits / 64⌉`.
	words: usize,
	/// Pairs a witness has shown can hold together.
	compat: Vec<u64>,
	/// Pairs a probe has refuted.
	incompat: Vec<u64>,
}

/// The literal index of facet position `pos` asserted to `value`.
const fn lit(pos: usize, value: bool) -> usize {
	2 * pos + if value { 0 } else { 1 }
}

/// The opposite polarity of a literal index.
const fn flip(l: usize) -> usize {
	l ^ 1
}

impl CoMatrix {
	/// An empty relation over `facets` facets, with each candidate already
	/// known to be incompatible with its own negation.
	fn new(facets: usize) -> Self {
		let lits = 2 * facets;
		let words = lits.div_ceil(64);
		let mut matrix = Self {
			lits,
			words,
			compat: vec![0; lits * words],
			incompat: vec![0; lits * words],
		};
		// A candidate and its negation never hold together, whatever the base.
		// Recording this rather than probing for it is what guarantees a facet's
		// weight counts itself, and keeps an interrupted probe from ever
		// unsettling that.
		for k in 0..facets {
			matrix.set_incompat(lit(k, true), lit(k, false));
		}
		matrix
	}

	/// Whether `table` holds the pair `(row, col)`.
	fn holds(table: &[u64], words: usize, row: usize, col: usize) -> bool {
		table[row * words + col / 64] & (1 << (col % 64)) != 0
	}

	/// What is known about the pair `(row, col)`.
	fn cell(&self, row: usize, col: usize) -> Cell {
		if Self::holds(&self.incompat, self.words, row, col) {
			Cell::Incompat
		} else if Self::holds(&self.compat, self.words, row, col) {
			Cell::Compat
		} else {
			Cell::Unknown
		}
	}

	/// Record that `a` and `b` cannot hold together under the base.
	fn set_incompat(&mut self, a: usize, b: usize) {
		debug_assert!(
			!Self::holds(&self.compat, self.words, a, b),
			"a witnessed pair cannot be refuted"
		);
		self.incompat[a * self.words + b / 64] |= 1 << (b % 64);
		self.incompat[b * self.words + a / 64] |= 1 << (a % 64);
	}

	/// Record a witness: `lits` holds one literal per facet, and every pair of
	/// them is compatible, so each of their rows gains all of them at once.
	///
	/// This is the whole point of the shared matrix — one probe fills a clique
	/// spread over `|F|` rows instead of one row's worth of bookkeeping.
	fn fold_witness(&mut self, lits: &[usize], mask: &mut [u64]) {
		debug_assert_eq!(mask.len(), self.words);
		mask.fill(0);
		for &l in lits {
			mask[l / 64] |= 1 << (l % 64);
		}
		for &l in lits {
			debug_assert!(
				self.incompat[l * self.words..(l + 1) * self.words]
					.iter()
					.zip(mask.iter())
					.all(|(refuted, bits)| refuted & bits == 0),
				"a refuted pair cannot be witnessed"
			);
			let row = &mut self.compat[l * self.words..(l + 1) * self.words];
			for (cell, bits) in row.iter_mut().zip(mask.iter()) {
				*cell |= *bits;
			}
		}
	}

	/// Mark `row` incompatible with every literal, because the base together
	/// with `row` alone is unsatisfiable.
	fn refute_row(&mut self, row: usize) {
		for col in 0..self.lits {
			if self.cell(row, col) != Cell::Incompat {
				self.set_incompat(row, col);
			}
		}
	}

	/// Whether some pooled witness already satisfies `row`.
	///
	/// A witness folds its own literals into their rows, so a literal is
	/// compatible with itself exactly when it has been witnessed — which is
	/// also when every facet has one polarity settled in that row.
	fn row_is_seeded(&self, row: usize) -> bool {
		Self::holds(&self.compat, self.words, row, row)
	}
}

/// The weight of `row`, read off the matrix.
///
/// A facet is *settled* in this row when it is refuted on one side (asserting
/// the row's literal forces it) or witnessed on both (it survives). Anything
/// else leaves the count open, and an open count is reported
/// [`Weight::Unknown`] rather than guessed.
fn row_weight(matrix: &CoMatrix, row: usize) -> Weight {
	let mut removed = 0;
	for k in 0..matrix.lits / 2 {
		match (
			matrix.cell(row, lit(k, true)),
			matrix.cell(row, lit(k, false)),
		) {
			(Cell::Incompat, _) | (_, Cell::Incompat) => removed += 1,
			(Cell::Compat, Cell::Compat) => {}
			_ => return Weight::Unknown,
		}
	}
	debug_assert!(
		removed >= 1,
		"asserting a facet must remove at least the facet itself"
	);
	Weight::Exact(removed)
}

/// One weighing pass: the solver, the facet set being weighed, and the shared
/// relation the probes fill in.
struct Weigher<'a> {
	/// The solver every probe runs against, reused incrementally.
	slv: &'a mut Solver,
	/// The full candidate list, indexed by the positions used throughout.
	candidates: &'a [Candidate],
	/// The base assumptions the facets were computed under.
	base: &'a [View<bool>],
	/// The facets being weighed, as candidate indices; matrix position `k` is
	/// candidate `facets[k]`.
	facets: &'a [usize],
	/// Candidate index to matrix position, for the targets.
	position: Vec<Option<usize>>,
	/// What is known about every pair of facet literals.
	matrix: CoMatrix,
	/// Scratch buffer holding the literals a witness satisfies, reused across
	/// probes so the hot loop does not allocate.
	witness_lits: Vec<usize>,
	/// Scratch buffer holding those literals as a bitset row, likewise reused.
	mask: Vec<u64>,
	/// The number of oracle probes performed so far.
	probes: usize,
}

impl<'a> Weigher<'a> {
	/// Build a weigher over the facets of `report`.
	fn new(
		slv: &'a mut Solver,
		candidates: &'a [Candidate],
		base: &'a [View<bool>],
		facets: &'a [usize],
	) -> Self {
		let mut position = vec![None; candidates.len()];
		for (k, &i) in facets.iter().enumerate() {
			position[i] = Some(k);
		}
		Self {
			slv,
			candidates,
			base,
			facets,
			position,
			matrix: CoMatrix::new(facets.len()),
			witness_lits: Vec::with_capacity(facets.len()),
			mask: vec![0; (2 * facets.len()).div_ceil(64)],
			probes: 0,
		}
	}

	/// The solver view a literal index stands for.
	fn view(&self, l: usize) -> View<bool> {
		let view = self.candidates[self.facets[l / 2]].view;
		if l.is_multiple_of(2) { view } else { !view }
	}

	/// Run one probe over `assumptions` plus `tests`, counting it.
	fn probe(&mut self, assumptions: &[View<bool>], tests: &[View<bool>]) -> Probe {
		self.probes += 1;
		probe_assuming(self.slv, self.candidates, assumptions, tests)
	}

	/// Fold a satisfying probe's complete polarity vector into the matrix: it
	/// witnesses one literal per facet, all pairwise compatible.
	fn fold(&mut self, values: &[bool]) {
		self.witness_lits.clear();
		for (k, &i) in self.facets.iter().enumerate() {
			self.witness_lits.push(lit(k, values[i]));
		}
		self.matrix.fold_witness(&self.witness_lits, &mut self.mask);
	}

	/// The polarity of facet `k` still to be probed in `row`, or `None` when
	/// the facet is already settled there.
	fn unsettled_side(&self, row: usize, k: usize) -> Option<usize> {
		let seen = lit(k, true);
		match (
			self.matrix.cell(row, seen),
			self.matrix.cell(row, flip(seen)),
		) {
			// One refutation is enough: asserting the row's literal forces the
			// facet, whatever the other side would have said.
			(Cell::Incompat, _) | (_, Cell::Incompat) => None,
			// Witnessed both ways, so the facet survives the row's literal.
			(Cell::Compat, Cell::Compat) => None,
			// Probe the side no witness has taken. Once the row has a witness
			// every facet has exactly one compatible side, so this is the unseen
			// polarity the per-candidate strategies target.
			(Cell::Compat, _) => Some(flip(seen)),
			_ => Some(seen),
		}
	}

	/// The next facet not yet settled in `row`, with the polarity to probe.
	fn next_unsettled(&self, row: usize) -> Option<usize> {
		(0..self.facets.len()).find_map(|k| self.unsettled_side(row, k))
	}

	/// Bias the solver's phase toward the unknown side of every facet still
	/// unsettled in `row`, so this probe's witness settles as many of them as
	/// it can. A phase suggestion is a hint, never a constraint, so it can only
	/// change how many probes the row takes.
	fn bias(&mut self, row: usize) {
		for k in 0..self.facets.len() {
			if let Some(unseen) = self.unsettled_side(row, k) {
				let view = self.view(unseen);
				self.slv.suggest_phase(view);
			}
		}
	}

	/// Weigh one row: how many facets asserting candidate `target` to `value`
	/// would remove.
	fn weigh_row(&mut self, target: usize, value: bool) -> Weight {
		let position = self.position[target].expect("a weighed candidate must be a facet");
		let row = lit(position, value);
		let mut assumptions = Vec::with_capacity(self.base.len() + 1);
		assumptions.extend_from_slice(self.base);
		assumptions.push(self.view(row));

		// A row with no witness yet needs one before its unseen polarities are
		// defined; this is the feasibility probe of the recomputation it
		// replaces, and pooled witnesses often make it unnecessary.
		if !self.matrix.row_is_seeded(row) {
			self.bias(row);
			match self.probe(&assumptions, &[]) {
				Probe::Sat(values) => self.fold(&values),
				// The base together with this literal is unsatisfiable, so it is
				// incompatible with everything: the row is settled outright.
				Probe::Unsat(_) => self.matrix.refute_row(row),
				Probe::Unknown => return Weight::Unknown,
			}
		}

		while let Some(unseen) = self.next_unsettled(row) {
			self.bias(row);
			let test = self.view(unseen);
			match self.probe(&assumptions, &[test]) {
				// Settles this cell and, through the rest of the witness, cells
				// in every other row the witness satisfies.
				Probe::Sat(values) => self.fold(&values),
				// Settles this cell in both its rows, by symmetry.
				Probe::Unsat(_) => self.matrix.set_incompat(row, unseen),
				// Interrupted: the cell stays unknown, and so does this row's
				// weight. A later row may still settle the cell.
				Probe::Unknown => break,
			}
		}

		row_weight(&self.matrix, row)
	}

	/// Leave the solver's phase selection as we found it, so a weighing does
	/// not steer the session's later probes.
	fn clear_bias(&mut self) {
		for candidate in self.candidates {
			self.slv.clear_phase(candidate.view);
		}
	}
}

/// Weigh several facets at once, sharing every probe between them.
///
/// This is Alg. 2 `WeightFacets`, and the bulk counterpart of
/// [`weigh_facet`](super::weigh_facet): it
/// answers the same question — how many facets asserting each target would
/// remove — but derives every weight, in *both* polarities, from a single
/// co-occurrence relation rather than from `2 · targets` independent
/// recomputations. Because compatibility is symmetric and every satisfiable
/// probe witnesses one polarity of every candidate, the relation fills far
/// faster than it is queried, so weighing a whole facet set costs a good deal
/// less than weighing each of its facets in turn. See the module documentation
/// for the identity this rests on.
///
/// `base` must be the assumptions under which `report` was computed, and every
/// index in `targets` must be one of [`report.facets`](FacetReport::facets)
/// (debug builds assert it); an empty `targets` weighs all of them. Each
/// returned tuple is `(index, assert_true, assert_false)` in the order the
/// targets were given, alongside the total number of oracle probes performed.
/// A facet whose count the probes left open is reported [`Weight::Unknown`]
/// rather than guessed.
///
/// ```
/// # extern crate huub;
/// # use huub::{
/// # 	facet::{compute_facets, weigh_facets_together, Candidate, Weight},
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
/// let (weights, _probes) = weigh_facets_together(&mut solver, &candidates, &[], &report, &[]);
/// // Two independent Booleans: asserting either one, in either polarity,
/// // removes only itself.
/// for (i, assert_true, assert_false) in weights {
/// 	assert_eq!(assert_true, Weight::Exact(1), "{}", candidates[i].label);
/// 	assert_eq!(assert_false, Weight::Exact(1), "{}", candidates[i].label);
/// }
/// ```
pub fn weigh_facets_together(
	slv: &mut Solver,
	candidates: &[Candidate],
	base: &[View<bool>],
	report: &FacetReport,
	targets: &[usize],
) -> (Vec<(usize, Weight, Weight)>, usize) {
	let chosen: &[usize] = if targets.is_empty() {
		&report.facets
	} else {
		targets
	};
	debug_assert!(
		chosen.iter().all(|i| report.facets.contains(i)),
		"weighing requires current facets"
	);
	if chosen.is_empty() {
		return (Vec::new(), 0);
	}
	// Past the cap the matrix would cost more memory than it can ever save;
	// weigh the targets one at a time instead.
	if report.facets.len() > MAX_MATRIX_FACETS {
		let mut probes = 0;
		let weights = chosen
			.iter()
			.map(|&index| {
				let (assert_true, true_probes) =
					weigh_facet_probed(slv, candidates, base, report, index, true);
				let (assert_false, false_probes) =
					weigh_facet_probed(slv, candidates, base, report, index, false);
				probes += true_probes + false_probes;
				(index, assert_true, assert_false)
			})
			.collect();
		return (weights, probes);
	}

	let mut weigher = Weigher::new(slv, candidates, base, &report.facets);
	let weights = chosen
		.iter()
		.map(|&index| {
			let assert_true = weigher.weigh_row(index, true);
			let assert_false = weigher.weigh_row(index, false);
			(index, assert_true, assert_false)
		})
		.collect();
	weigher.clear_bias();
	(weights, weigher.probes)
}

#[cfg(test)]
mod tests {
	use super::{Cell, CoMatrix, Weight, flip, lit, row_weight};

	/// A witness folds into the row of every literal it holds, so all of its
	/// pairs — including each literal with itself — become compatible, and
	/// nothing else does.
	#[test]
	fn a_witness_fills_the_clique_it_holds() {
		let mut matrix = CoMatrix::new(3);
		let mut mask = vec![0; matrix.words];
		// The witness sets facets 0 and 2 true, facet 1 false.
		let witness = [lit(0, true), lit(1, false), lit(2, true)];
		matrix.fold_witness(&witness, &mut mask);

		for &a in &witness {
			assert!(matrix.row_is_seeded(a));
			for &b in &witness {
				assert_eq!(matrix.cell(a, b), Cell::Compat, "{a} with {b}");
			}
			// The polarities the witness did not take stay open, bar the
			// preseeded diagonal.
			assert_eq!(matrix.cell(a, flip(a)), Cell::Incompat);
			assert!(!matrix.row_is_seeded(flip(a)));
		}
		assert_eq!(matrix.cell(lit(0, true), lit(1, true)), Cell::Unknown);
	}

	/// Refutations are symmetric: probing a pair in one row settles the same
	/// cell in the other, which is what halves the work.
	#[test]
	fn refuting_a_pair_settles_both_rows() {
		let mut matrix = CoMatrix::new(2);
		matrix.set_incompat(lit(0, true), lit(1, false));
		assert_eq!(matrix.cell(lit(1, false), lit(0, true)), Cell::Incompat);
		assert_eq!(matrix.cell(lit(1, true), lit(0, true)), Cell::Unknown);
	}

	/// Every candidate is born incompatible with its own negation, so a row
	/// always counts its own facet and no probe can unsettle that.
	#[test]
	fn a_facet_always_weighs_itself() {
		let matrix = CoMatrix::new(1);
		assert_eq!(row_weight(&matrix, lit(0, true)), Weight::Exact(1));
		assert_eq!(row_weight(&matrix, lit(0, false)), Weight::Exact(1));
	}

	/// One refutation settles a candidate: asserting the row's literal forces
	/// it, whatever the other side would have said. The weight is exact even
	/// though a cell is still unknown — the refinement that keeps an
	/// interrupted weighing useful.
	#[test]
	fn one_refuted_side_settles_a_candidate() {
		let mut matrix = CoMatrix::new(2);
		let row = lit(0, true);
		let mut mask = vec![0; matrix.words];
		matrix.fold_witness(&[row, lit(1, true)], &mut mask);
		// Facet 1 was witnessed true under the row; refuting its false side
		// forces it, so the count is settled without the pair ever being
		// witnessed both ways.
		matrix.set_incompat(row, lit(1, false));
		assert_eq!(matrix.cell(row, lit(1, false)), Cell::Incompat);
		assert_eq!(row_weight(&matrix, row), Weight::Exact(2));
	}

	/// A candidate witnessed on one side only, with the other side unprobed,
	/// leaves the count open — reported honestly rather than guessed.
	#[test]
	fn an_open_candidate_leaves_the_weight_unknown() {
		let mut matrix = CoMatrix::new(2);
		let row = lit(0, true);
		let mut mask = vec![0; matrix.words];
		matrix.fold_witness(&[row, lit(1, true)], &mut mask);
		assert_eq!(row_weight(&matrix, row), Weight::Unknown);

		// Witnessing the other side too proves facet 1 survives the assertion.
		matrix.fold_witness(&[row, lit(1, false)], &mut mask);
		assert_eq!(row_weight(&matrix, row), Weight::Exact(1));
	}

	/// A base that already refutes the row's literal makes every candidate
	/// incompatible with it, so the row removes the whole facet set.
	#[test]
	fn a_refuted_row_removes_every_facet() {
		let mut matrix = CoMatrix::new(3);
		let row = lit(1, false);
		matrix.refute_row(row);
		assert_eq!(row_weight(&matrix, row), Weight::Exact(3));
	}
}
