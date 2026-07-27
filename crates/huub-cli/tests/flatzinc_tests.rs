//! A collection of integration tests that open files containing FlatZinc JSON,
//! run the solver on the problem, and check the results.

mod helpers;

#[cfg(test)]
mod tests {
	use crate::helpers::{
		FZN_COMPLETE, FZN_UNSATISFIABLE, assert_all_optimal, assert_all_solutions, assert_core,
		assert_first_solution, assert_optimal, assert_search_order, assert_unsat,
	};

	assert_all_solutions!(array_var_int_element);
	assert_all_solutions!(circuit_global);
	assert_all_solutions!(cumulative_overlap);
	assert_all_solutions!(diffn_k_3d_regression);
	assert_all_solutions!(github_415);
	assert_all_solutions!(github_416);
	assert_all_solutions!(github_419);
	assert_all_solutions!(github_420);
	assert_all_solutions!(sudoku_p0);
	assert_all_solutions!(unification);
	assert_all_solutions!(unify_element_1);
	assert_all_solutions!(unify_element_2);
	assert_all_solutions!(unify_with_view_1);
	assert_all_solutions!(unify_with_view_2);
	assert_all_solutions!(unify_with_view_3);

	assert_all_optimal!(simple_sum);

	assert_core!(assume_basic_unsat, FZN_UNSATISFIABLE, &["a", "neg_a"]);
	assert_core!(assume_static_false, FZN_UNSATISFIABLE, &["false"]);
	assert_core!(assume_minimize_boundary, FZN_COMPLETE, &["a", "x < 2"]);

	/// Guards the full-reification requirement of the `huub_facet` predicate:
	/// it must not carry `::promise_ctx_monotone`, so that a `=`-defined
	/// candidate such as `budget_heavy = price >= 1800` flattens to a full
	/// reification (`int_lin_le_reif`, i.e. `b <-> C`) rather than a
	/// half-reification (`int_lin_le_imp`, i.e. only `b -> C`). A half-reified
	/// candidate would make the false-side facet probe (assuming `not b` to
	/// force `not C`) unsound.
	///
	/// The fixture is the MiniZinc round-trip output of
	/// `facet_laptop_config.mzn`; regenerating it after adding
	/// `::promise_ctx_monotone` would switch `budget_heavy` to
	/// `int_lin_le_imp` and trip this test.
	#[test]
	fn facet_candidates_are_fully_reified() {
		let source = std::fs::read_to_string("./corpus/facet_laptop_config.fzn.json")
			.expect("read facet corpus fixture");
		let fzn: flatzinc_serde::FlatZinc =
			serde_json::from_str(&source).expect("parse facet corpus fixture");
		let ids: Vec<&str> = fzn.constraints.iter().map(|c| c.id.as_str()).collect();

		assert_eq!(
			ids.iter().filter(|id| **id == "huub_facet").count(),
			1,
			"expected exactly one huub_facet constraint; constraints: {ids:?}"
		);
		assert!(
			ids.contains(&"int_lin_le_reif"),
			"budget_heavy must be fully reified (int_lin_le_reif); constraints: {ids:?}"
		);
		assert!(
			!ids.iter().any(|id| id.ends_with("_imp")),
			"no facet candidate may be half-reified (*_imp); constraints: {ids:?}"
		);
	}

	/// Lowering the worked-example fixture all the way to a solver threads the
	/// seven declared candidates through `meta.facets`, in FlatZinc order and
	/// labelled by their identifiers. This exercises the model-to-solver
	/// mapping in `lower.rs` that the `huub`-crate unit tests (which stop at
	/// `to_model`) do not reach, including the reified
	/// `premium`/`budget_heavy` candidates.
	#[test]
	fn facet_candidates_lowered_to_solver() {
		use huub::{
			model::deserialize::flatzinc::{FznIdent, HuubFlatZinc},
			solver::Solver,
		};

		let source = std::fs::read_to_string("./corpus/facet_laptop_config.fzn.json")
			.expect("read facet corpus fixture");
		let fzn: flatzinc_serde::FlatZinc<FznIdent> =
			serde_json::from_str(&source).expect("parse facet corpus fixture");
		let (_slv, meta): (Solver, _) = fzn.lower().to_solver().expect("lowering succeeds");

		let labels: Vec<&str> = meta.facets.iter().map(|e| e.label.as_str()).collect();
		assert_eq!(
			labels,
			[
				"gpu",
				"battery",
				"screen4k",
				"ssd2tb",
				"cellular",
				"premium",
				"budget_heavy",
			]
		);
	}

	/// Run `huub facet --list [extra...] <laptop fixture>` and capture stdout.
	fn facet_list_output(extra: &[&str]) -> String {
		use std::ffi::OsString;

		let mut args: Vec<OsString> = vec!["huub".into(), "facet".into(), "--list".into()];
		args.extend(extra.iter().map(|&s| OsString::from(s)));
		args.push("./corpus/facet_laptop_config.fzn.json".into());
		let cli = huub_cli::Cli::try_parse_from(args).expect("parse facet arguments");
		let mut out = Vec::new();
		let mut cli = cli.with_stdout(&mut out);
		cli.run().expect("facet subcommand failed");
		drop(cli);
		String::from_utf8(out).expect("solver produced non-UTF-8 output")
	}

	/// `--statistics` reports what the initial classification cost, and a
	/// preset assertion adds a second block for the navigation step it
	/// performed. The facet listing itself must be unchanged by asking for
	/// statistics.
	#[test]
	fn facet_statistics_report_the_cost_of_each_operation() {
		let plain = facet_list_output(&[]);
		let out = facet_list_output(&["--statistics"]);
		assert!(
			out.contains(r#"%%%mzn-stat: blockType="facetInit""#),
			"missing the initial classification block:\n{out}"
		);
		// Seven candidates, all facets under the empty stack, and no chains.
		assert!(out.contains("%%%mzn-stat: facetCandidates=7"), "{out}");
		assert!(out.contains("%%%mzn-stat: facetCount=7"), "{out}");
		assert!(out.contains("%%%mzn-stat: facetChains=0"), "{out}");
		assert!(out.contains("%%%mzn-stat: facetProbes="), "{out}");
		assert!(out.contains("%%%mzn-stat: facetTime="), "{out}");
		assert!(out.contains("%%%mzn-stat-end"), "{out}");
		// Statistics are additive: the facet listing is untouched.
		for line in plain.lines() {
			assert!(
				out.contains(line),
				"statistics changed the listing; missing “{line}”"
			);
		}

		// A preset assertion is a navigation step, so it reports its own block.
		let stepped = facet_list_output(&["--statistics", "--assert", "ssd2tb=true"]);
		assert!(
			stepped.contains(r#"%%%mzn-stat: blockType="facetStep""#),
			"missing the navigation-step block:\n{stepped}"
		);
		assert!(
			stepped.contains("%%%mzn-stat: facetStackDepth=1"),
			"{stepped}"
		);
		assert!(stepped.contains("%%%mzn-stat: facetSteps=1"), "{stepped}");
	}

	/// Under the empty stack the worked example reports all seven candidates as
	/// facets, in declaration order.
	#[test]
	fn facet_list_reports_every_candidate() {
		let out = facet_list_output(&[]);
		assert!(
			out.contains(
				"%%%mzn-facets: [gpu, battery, screen4k, ssd2tb, cellular, premium, budget_heavy]"
			),
			"{out}"
		);
	}

	/// The human-readable listing shows each candidate's author-supplied
	/// description next to its label.
	#[test]
	fn facet_list_shows_descriptions() {
		let out = facet_list_output(&[]);
		assert!(out.contains("[0] gpu — discrete GPU (+600)"), "{out}");
		assert!(
			out.contains("[6] budget_heavy — configuration costs at least 1800"),
			"{out}"
		);
	}

	/// Asserting the 4K screen forces the entire configuration, so no facets
	/// remain (the maximum-weight choice from the design's worked example).
	#[test]
	fn facet_assert_high_weight_collapses_all() {
		let out = facet_list_output(&["--assert", "screen4k=true"]);
		assert!(out.contains("%%%mzn-facets: []"), "{out}");
	}

	/// Asserting the 2 TB SSD only rules out the 4K screen and the premium
	/// bundle; the remaining four candidates stay facets.
	#[test]
	fn facet_assert_low_weight_keeps_some() {
		let out = facet_list_output(&["--assert", "ssd2tb=true"]);
		assert!(
			out.contains("%%%mzn-facets: [gpu, battery, cellular, budget_heavy]"),
			"{out}"
		);
	}

	/// `huub facet --weights` weighs every facet end-to-end and emits the
	/// machine-readable weights line, sorted most-restrictive first: the 4K
	/// screen collapses the whole configuration (weight 7) while the 2 TB SSD
	/// removes only three facets.
	#[test]
	fn facet_weights_reports_restrictiveness() {
		use std::ffi::OsString;

		let args: Vec<OsString> = vec![
			"huub".into(),
			"facet".into(),
			"--weights".into(),
			"./corpus/facet_laptop_config.fzn.json".into(),
		];
		let cli = huub_cli::Cli::try_parse_from(args).expect("parse facet arguments");
		let mut out = Vec::new();
		let mut cli = cli.with_stdout(&mut out);
		cli.run().expect("facet subcommand failed");
		drop(cli);
		let out = String::from_utf8(out).expect("solver produced non-UTF-8 output");

		// Each facet is weighed in both polarities (asserting true / false).
		assert!(out.contains("%%%mzn-facet-weights: [screen4k=7/2"), "{out}");
		assert!(out.contains("ssd2tb=3/1"), "{out}");
	}

	/// `huub facet --weigh gpu --weigh ssd2tb` weighs only the two named
	/// candidates — far cheaper than the whole set — and omits the rest.
	#[test]
	fn facet_weigh_option_weighs_only_the_named_candidates() {
		use std::ffi::OsString;

		let args: Vec<OsString> = vec![
			"huub".into(),
			"facet".into(),
			"--weigh".into(),
			"gpu".into(),
			"--weigh".into(),
			"ssd2tb".into(),
			"./corpus/facet_laptop_config.fzn.json".into(),
		];
		let cli = huub_cli::Cli::try_parse_from(args).expect("parse facet arguments");
		let mut out = Vec::new();
		let mut cli = cli.with_stdout(&mut out);
		cli.run().expect("facet subcommand failed");
		drop(cli);
		let out = String::from_utf8(out).expect("solver produced non-UTF-8 output");

		assert!(
			out.contains("%%%mzn-facet-weights: [ssd2tb=3/1, gpu=2/4]"),
			"{out}"
		);
		assert!(!out.contains("screen4k"), "{out}");
	}

	/// `huub facet --solution` prints a representative solution for the current
	/// assumptions, wrapped in the MiniZinc solution markers. Asserting the 4K
	/// screen forces the whole configuration, so every output variable is fully
	/// determined: the chain screen4k -> gpu -> battery, and the budget then
	/// rules out the SSD and the modem.
	#[test]
	fn facet_solution_emits_a_marked_solution() {
		use std::ffi::OsString;

		let args: Vec<OsString> = vec![
			"huub".into(),
			"facet".into(),
			"--solution".into(),
			"--assert".into(),
			"screen4k=true".into(),
			"./corpus/facet_laptop_config.fzn.json".into(),
		];
		let cli = huub_cli::Cli::try_parse_from(args).expect("parse facet arguments");
		let mut out = Vec::new();
		let mut cli = cli.with_stdout(&mut out);
		cli.run().expect("facet subcommand failed");
		drop(cli);
		let out = String::from_utf8(out).expect("solver produced non-UTF-8 output");

		assert!(out.contains("%%%mzn-sol-begin"), "{out}");
		assert!(out.contains("%%%mzn-sol-end"), "{out}");
		assert!(out.contains("screen4k = true;"), "{out}");
		assert!(out.contains("gpu = true;"), "{out}");
		assert!(out.contains("battery = true;"), "{out}");
		assert!(out.contains("ssd2tb = false;"), "{out}");
		assert!(out.contains("cellular = false;"), "{out}");
	}

	assert_first_solution!(seq_search_1);
	assert_first_solution!(seq_search_2);
	assert_first_solution!(seq_search_3);
	assert_first_solution!(seq_search_4);
	assert_first_solution!(github_323);
	assert_first_solution!(github_329);
	assert_first_solution!(warm_start_fail);
	assert_first_solution!(warm_start_in_seq_search);
	assert_first_solution!(warm_start_success);

	assert_optimal!(unbounded);

	assert_search_order!(bool_indomain_max);
	assert_search_order!(bool_indomain_min);
	assert_search_order!(int_dom_w_deg_1);
	assert_search_order!(int_indomain_max_1);
	assert_search_order!(int_indomain_max_2);
	assert_search_order!(int_indomain_max_3);
	assert_search_order!(int_indomain_max_4);
	assert_search_order!(int_indomain_max_5);
	assert_search_order!(int_indomain_median_1);
	assert_search_order!(int_indomain_median_2);
	assert_search_order!(int_indomain_median_3);
	assert_search_order!(int_indomain_median_4);
	assert_search_order!(int_indomain_median_5);
	assert_search_order!(int_indomain_min_1);
	assert_search_order!(int_indomain_min_2);
	assert_search_order!(int_indomain_min_3);
	assert_search_order!(int_indomain_min_4);
	assert_search_order!(int_indomain_min_5);
	assert_search_order!(int_indomain_reverse_split_1);
	assert_search_order!(int_indomain_reverse_split_2);
	assert_search_order!(int_indomain_reverse_split_3);
	assert_search_order!(int_indomain_reverse_split_4);
	assert_search_order!(int_indomain_reverse_split_5);
	assert_search_order!(int_indomain_split_1);
	assert_search_order!(int_indomain_split_2);
	assert_search_order!(int_indomain_split_3);
	assert_search_order!(int_indomain_split_4);
	assert_search_order!(int_indomain_split_5);
	assert_search_order!(int_max_regret_1);
	assert_search_order!(int_most_constrained_1);
	assert_search_order!(int_occurrence_1);

	assert_unsat!(github_417);
	assert_unsat!(github_418);
	assert_unsat!(int_lin_eq_prop);

	// ../benches/fzn_huub_benchmarks
	assert_first_solution!(amaze3_2012_03_19);
	assert_first_solution!(steiner_t3_k4_N8);
	assert_first_solution!(steiner_t6_k6_N7);
	assert_first_solution!(sudoku_p48);

	assert_optimal!(ccmcp_3_20_0);
	assert_optimal!(rcpsp_01);
	assert_optimal!(rcpsp_02);
	assert_optimal!(rcpsp_03);
	assert_optimal!(mrcpsp_j10_10_1);
	assert_optimal!(mrcpsp_j10_10_2);
	assert_optimal!(mrcpsp_j10_10_3);
	assert_optimal!(jobshop_la02);
	assert_optimal!(jobshop_la03);
	assert_optimal!(jobshop_la04);
	assert_optimal!(jobshop_la05);
	assert_optimal!(jobshop_newspaper);
	assert_optimal!(peaceable_queens_n5_q3);
	assert_optimal!(portal_10_9_10);
	assert_optimal!(radiation_i6_9);
	assert_optimal!(radiation_i8_9);
	assert_optimal!(svrp_s4_v2_c3);
}
