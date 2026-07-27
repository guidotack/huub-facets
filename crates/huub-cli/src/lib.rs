//! FlatZinc command line interface for the Huub solver.

/// Write a message to an output stream, similar to `print!`.
///
/// Note that this differs from `write!` in that it will panic if writing to the
/// stream fails.
macro_rules! output {
	($($arg:tt)*) => {
		write!($($arg)*).expect("unable to write to output stream")
	};
}

/// Write a message to an output stream with an added newline, similar to
/// `println!`.
///
/// Note that this differs from `write!` in that it will panic if writing to the
/// stream fails.
macro_rules! outputln {
	($($arg:tt)*) => {
		writeln!($($arg)*).expect("unable to write to output stream")
	};
}

mod cli;
mod facet;
mod trace;

use std::{
	cell::RefCell,
	fmt::{self, Debug, Display},
	io,
	path::Path,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	time::Instant,
};

use flatzinc_serde::{FlatZinc, Literal, Method, NamedRef, Variable, helpers::ArcKey};
use huub::{
	lower::{LoweringError, ReduceType},
	model::deserialize::{
		Goal,
		flatzinc::{FlatZincError, FlatZincSolverMeta, FznIdent, HuubFlatZinc},
	},
	solver::{
		AnyView, AssumptionChecker, SearchStrategy, Solution, Solver, Status, SwitchTrigger,
		TerminationSignal, Valuation, View,
	},
};
use mimalloc::MiMalloc;
use rustc_hash::FxHashMap;
use tracing::{subscriber::set_default, warn};

pub use crate::cli::Cli;
use crate::{
	cli::{CadicalOptions, CliReduceType, CliSearchStrategy, CliSearchTrigger, Command},
	trace::ReverseMap,
};

/// Status message to output when it is proven that no more/better solutions can
/// be found.
const FZN_COMPLETE: &str = "==========";
/// Separator to output between solutions.
const FZN_SEPARATOR: &str = "----------";
/// Status message to output when no solution is found within the time limit,
/// but the problem is not proven to be unsatisfiable.
const FZN_UNKNOWN: &str = "=====UNKNOWN=====";
/// Status message to output when a problem is proven to be unsatisfiable.
const FZN_UNSATISFIABLE: &str = "=====UNSATISFIABLE=====";

/// Use [`MiMalloc`] as the global allocator.
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

/// The result of lowering a FlatZinc instance to a solver.
enum LoweredInstance {
	/// The instance lowered to a solver, paired with its source and metadata.
	Lowered {
		/// The parsed FlatZinc instance.
		fzn: Arc<FlatZinc<FznIdent>>,
		/// The solver built from the instance.
		solver: Solver,
		/// The metadata produced while lowering the instance.
		meta: FlatZincSolverMeta,
	},
	/// The instance was proven unsatisfiable while lowering.
	Infeasible,
}

/// Open the FlatZinc JSON file at `path` and parse it.
fn load_fzn(path: &Path) -> Result<Arc<FlatZinc<FznIdent>>, String> {
	let rdr = io::BufReader::new(
		std::fs::File::open(path)
			.map_err(|_| format!("Unable to open file “{}”", path.display()))?,
	);
	let fzn: FlatZinc<FznIdent> = serde_json::from_reader(rdr)
		.map_err(|_| format!("Unable to parse file “{}” as FlatZinc JSON", path.display()))?;
	Ok(Arc::new(fzn))
}

/// Lower a parsed FlatZinc instance to a solver using the given lowering
/// configuration.
///
/// This is shared by the single-shot solve mode and the `facet` subcommand. A
/// model proven unsatisfiable during lowering is reported as
/// [`LoweredInstance::Infeasible`] rather than an error, so each caller can
/// render that outcome in its own format.
fn lower_instance(
	fzn: Arc<FlatZinc<FznIdent>>,
	int_eager_limit: usize,
	restart: bool,
	cadical: &CadicalOptions,
) -> Result<LoweredInstance, String> {
	match fzn
		.lower()
		.int_eager_limit(int_eager_limit)
		.preprocessing(cadical.preprocessing)
		.conditioning(cadical.conditioning)
		.inprocessing(cadical.inprocessing)
		.probing(cadical.probing)
		.reason_eager(cadical.reason_eager)
		.reduce_interval(cadical.reduce_interval)
		.reduce_type(cadical.reduce_type.into())
		.restart(restart)
		.subsumption(cadical.subsumption)
		.variable_elimination(cadical.variable_elimination)
		.vivification(cadical.vivification)
		.preprocessing_light(cadical.preprocessing_light)
		.to_solver()
	{
		Err(FlatZincError::ReformulationError(
			LoweringError::Simplification(_) | LoweringError::Lowering(_),
		)) => Ok(LoweredInstance::Infeasible),
		Err(err) => Err(err.to_string()),
		Ok((solver, meta)) => Ok(LoweredInstance::Lowered { fzn, solver, meta }),
	}
}

/// Open the FlatZinc JSON file at `path`, parse it, and lower it to a solver.
fn load_and_lower(
	path: &Path,
	int_eager_limit: usize,
	restart: bool,
	cadical: &CadicalOptions,
) -> Result<LoweredInstance, String> {
	lower_instance(load_fzn(path)?, int_eager_limit, restart, cadical)
}

/// Mapping from FlatZinc identifiers to the solver views holding their values,
/// used to render a [`Solution`] as FlatZinc output. This is the type of
/// [`FlatZincSolverMeta::names`].
pub(crate) type FznVarMap = FxHashMap<ArcKey<Variable<FznIdent>>, AnyView>;

/// Solution struct to display the results of the solver
pub(crate) struct SolutionWrap<'a> {
	/// FlatZinc instance
	pub(crate) fzn: &'a FlatZinc<FznIdent>,
	/// Mapping from solver views to solution values
	pub(crate) sol: Solution<'a>,
	/// Mapping from FlatZinc identifiers to solver views
	pub(crate) var_map: &'a FznVarMap,
}

/// Print a statistics block formulated for MiniZinc
pub(crate) fn print_statistics_block<W: io::Write + ?Sized>(
	stream: &mut W,
	name: &str,
	stats: &[(&str, &dyn Debug)],
) {
	outputln!(stream, "%%%mzn-stat: blockType={:?}", name);
	for stat in stats {
		outputln!(stream, "%%%mzn-stat: {}={:?}", stat.0, stat.1);
	}
	outputln!(stream, "%%%mzn-stat-end");
}

impl<'a> Cli<'a> {
	/// Run the Huub solver in accordance to the given command line arguments.
	pub fn run(&mut self) -> Result<(), String> {
		let (trace_writer, ansi_color) = self.trace_writer()?;
		let trace_targets = self.trace_targets();

		// Dispatch to a subcommand if one was given; otherwise fall through to
		// the default single-shot solve mode below. The inner match stays
		// exhaustive so a future subcommand cannot be silently ignored here.
		// Subcommands load their own instance, so their trace output is not
		// annotated with FlatZinc names.
		if let Some(command) = self.command.take() {
			let map = ReverseMap::new();
			let subscriber = trace::create_subscriber(
				self.verbose,
				&trace_targets,
				trace_writer,
				ansi_color,
				&map,
				Arc::default(),
			);
			let _guard = set_default(subscriber);
			return match command {
				Command::Facet(args) => facet::run(&args, &mut self.stdout),
			};
		}

		let path = self
			.path
			.as_deref()
			.ok_or_else(|| "no input FlatZinc file was provided".to_owned())?;
		let fzn = load_fzn(path)?;

		let map = ReverseMap::new();
		let subscriber = trace::create_subscriber(
			self.verbose,
			&trace_targets,
			trace_writer,
			ansi_color,
			&map,
			Arc::clone(&fzn),
		);
		let _guard = set_default(subscriber);

		let start = Instant::now();
		let deadline = self.time_limit.map(|t| start + t);

		let (mut slv, meta) = match lower_instance(
			Arc::clone(&fzn),
			self.int_eager_limit,
			self.free_search || self.restart,
			&self.cadical,
		)? {
			LoweredInstance::Infeasible => {
				outputln!(self.stdout, "{}", FZN_UNSATISFIABLE);
				return Ok(());
			}
			LoweredInstance::Lowered { solver, meta, .. } => (solver, meta),
		};

		if self.statistics {
			let stats = slv.init_statistics();
			print_statistics_block(
				&mut self.stdout,
				"init",
				&[
					("boolDecisions", &stats.bool_decisions),
					("intDecisions", &stats.int_decisions),
					("propagators", &stats.propagators),
					("extractedViews", &meta.stats.extracted_views),
					("initTime", &start.elapsed().as_secs_f64()),
				],
			);
		}

		let trigger = match self.search_trigger {
			CliSearchTrigger::Conflicts => SwitchTrigger::Conflicts,
			CliSearchTrigger::Restarts => SwitchTrigger::Restarts,
		};
		let trigger = trigger(self.search_interval);
		let strategy = match self.search_strategy {
			_ if self.free_search => SearchStrategy::Transition(SwitchTrigger::Conflicts(1000)),
			CliSearchStrategy::Branchers => SearchStrategy::Branchers,
			CliSearchStrategy::Sat => SearchStrategy::Sat,
			CliSearchStrategy::Transition => SearchStrategy::Transition(trigger),
			CliSearchStrategy::Interleaved => SearchStrategy::Interleaved(trigger),
		};
		slv.set_search_strategy(strategy);

		let start_solve = Instant::now();
		let interrupt_handling = meta.goal.is_some() && !self.intermediate_solutions;
		let interrupted = Arc::new(AtomicBool::new(false));
		match (interrupt_handling, deadline) {
			(true, Some(deadline)) => {
				let interrupted = Arc::clone(&interrupted);
				slv.set_terminate_callback(Some(move || {
					if interrupted.load(Ordering::SeqCst) || Instant::now() >= deadline {
						TerminationSignal::Terminate
					} else {
						TerminationSignal::Continue
					}
				}));
			}
			(true, None) => {
				let interrupted = Arc::clone(&interrupted);
				slv.set_terminate_callback(Some(move || {
					if interrupted.load(Ordering::SeqCst) {
						TerminationSignal::Terminate
					} else {
						TerminationSignal::Continue
					}
				}));
			}
			(false, Some(deadline)) => {
				slv.set_terminate_callback(Some(move || {
					if Instant::now() >= deadline {
						TerminationSignal::Terminate
					} else {
						TerminationSignal::Continue
					}
				}));
			}
			_ => {}
		};

		let output_vars: Vec<_> = fzn
			.output
			.iter()
			.flat_map(|named_ref| match named_ref {
				NamedRef::Variable(var) => vec![meta.names[&var.cloned_key()]],
				NamedRef::Array(arr) => arr
					.contents
					.iter()
					.filter_map(|lit| {
						if let Literal::Variable(var) = lit {
							Some(meta.names[&var.cloned_key()])
						} else {
							None
						}
					})
					.collect(),
			})
			.collect();

		// Assumption interface: every `huub_assume` constraint in the FlatZinc
		// instance contributes its array elements to `meta.assumptions`. The
		// CLI forwards them to the solver via `.assuming(...)` and prints the
		// failing subset (the "core") as a `%%%mzn-core` line when the solver
		// reports UNSAT or proves optimality.
		let assumption_views: Vec<View<bool>> = meta.assumptions.iter().map(|(_, v)| *v).collect();
		let has_assumptions = !assumption_views.is_empty();
		// FlatZinc identifier of the objective decision, used to label the
		// boundary literal that appears in the core on `Status::Complete`.
		let obj_name: Option<&str> = match &fzn.solve.method {
			Method::Minimize(Literal::Variable(v)) | Method::Maximize(Literal::Variable(v)) => {
				Some(&v.name)
			}
			_ => None,
		};
		// Populated from inside the `on_failure` callback with the labels of
		// the user assumptions that the solver attributed to the failure.
		let unsat_core: RefCell<Option<Vec<String>>> = RefCell::default();
		let make_on_failure = || {
			|checker: &dyn AssumptionChecker| {
				*unsat_core.borrow_mut() = Some(
					meta.assumptions
						.iter()
						.filter(|(_, view)| checker.fail(*view))
						.map(|(label, _)| label.clone())
						.collect(),
				);
			}
		};

		let (status, obj_val) = match meta.goal {
			Some(goal) => {
				if self.all_solutions {
					warn!(
						target: "solver",
						"ignore --all-solutions when optimizing; use --intermediate-solutions or --all-optimal instead"
					);
				}
				if self.intermediate_solutions {
					let solve = slv
						.solve()
						.bind_using_clauses(true)
						.on_solution(|sol| {
							output!(
								self.stdout,
								"{}",
								SolutionWrap {
									sol,
									fzn: &fzn,
									var_map: &meta.names
								}
							);
						})
						.assuming(assumption_views)
						.maybe_on_failure(has_assumptions.then(|| make_on_failure()))
						.maybe_all_solutions(self.all_optimal.then(|| output_vars.clone()));
					match goal {
						Goal::Minimize(obj) => solve.minimize(obj),
						Goal::Maximize(obj) => solve.maximize(obj),
						_ => panic!("unknown optimization goal"),
					}
				} else {
					if let Err(err) = ctrlc::set_handler(move || {
						interrupted.store(true, Ordering::SeqCst);
					}) {
						warn!(target: "solver", error = %err, "unable to set ctrl-c handler");
					}

					let obj_dcn = match goal {
						Goal::Minimize(obj) | Goal::Maximize(obj) => obj,
						_ => panic!("unknown optimization goal"),
					};
					let mut last_obj = None;
					let mut last_sol = String::new();
					let solve = slv
						.solve()
						.bind_using_clauses(!self.all_optimal)
						.on_solution(|sol| {
							if last_obj == Some(obj_dcn.val(sol)) {
								if !last_sol.is_empty() {
									output!(self.stdout, "{}", last_sol);
									last_sol = String::new();
								}
								output!(
									self.stdout,
									"{}",
									SolutionWrap {
										sol,
										fzn: &fzn,
										var_map: &meta.names
									}
								);
							} else {
								last_sol = SolutionWrap {
									sol,
									fzn: &fzn,
									var_map: &meta.names,
								}
								.to_string();
								last_obj = Some(obj_dcn.val(sol));
							}
						})
						.assuming(assumption_views)
						.maybe_on_failure(has_assumptions.then(|| make_on_failure()))
						.maybe_all_solutions(self.all_optimal.then(|| output_vars.clone()));
					let ret = match goal {
						Goal::Minimize(obj) => solve.minimize(obj),
						Goal::Maximize(obj) => solve.maximize(obj),
						_ => panic!("unknown optimization goal"),
					};
					if !last_sol.is_empty() {
						output!(self.stdout, "{}", last_sol);
					}
					ret
				}
			}
			None => {
				let status = slv
					.solve()
					.bind_using_clauses(true)
					.on_solution(|sol| {
						output!(
							self.stdout,
							"{}",
							SolutionWrap {
								sol,
								fzn: &fzn,
								var_map: &meta.names
							}
						);
					})
					.assuming(assumption_views)
					.maybe_on_failure(has_assumptions.then(|| make_on_failure()))
					.maybe_all_solutions(self.all_solutions.then(|| output_vars.clone()))
					.satisfy();
				(status, None)
			}
		};
		if self.statistics {
			let stats = slv.solver_statistics();
			let solve_time = start_solve.elapsed().as_secs_f64();
			let mut block: Vec<(&str, &dyn Debug)> = vec![
				("solveTime", &solve_time),
				("failures", &stats.conflicts),
				("restarts", &stats.restarts),
				("peakDepth", &stats.peak_depth),
				("cpPropagatorCalls", &stats.cp_propagator_calls),
				("satSearchDirectives", &stats.sat_search_directives),
				("userSearchDirectives", &stats.user_search_directives),
				("eagerLiterals", &stats.eager_literals),
				("lazyLiterals", &stats.lazy_literals),
			];
			if let Some(objective) = &obj_val {
				block.push(("internalObjective", objective));
			}
			print_statistics_block(&mut self.stdout, "complete", &block);
		}
		if let Some(mut core) = unsat_core.into_inner() {
			// If `Status::Complete` for an optimisation problem we annotate
			// the core with the objective literal.
			if status == Status::Complete {
				let (name, val) = (obj_name.unwrap_or("objective"), obj_val.unwrap());
				let bound_label = match &fzn.solve.method {
					Method::Minimize(_) => format!("{name} < {val}"),
					Method::Maximize(_) => format!("{name} >= {}", val + 1),
					Method::Satisfy => unreachable!(),
				};
				core.push(bound_label);
			}
			outputln!(self.stdout, "%%%mzn-core: [{}]", core.join(", "));
		}
		match status {
			Status::Satisfied => {}
			Status::Unsatisfiable => outputln!(self.stdout, "{}", FZN_UNSATISFIABLE),
			Status::Unknown => outputln!(self.stdout, "{}", FZN_UNKNOWN),
			Status::Complete => outputln!(self.stdout, "{}", FZN_COMPLETE),
		}
		Ok(())
	}
}

impl From<CliReduceType> for ReduceType {
	fn from(value: CliReduceType) -> Self {
		match value {
			CliReduceType::Prct => ReduceType::Percent,
			CliReduceType::Sqrt => ReduceType::Sqrt,
			CliReduceType::Log => ReduceType::Log,
		}
	}
}

impl SolutionWrap<'_> {
	/// Method used to print a literal that is part of a solution.
	fn print_lit(&self, lit: &Literal<FznIdent>) -> String {
		match lit {
			Literal::Int(i) => format!("{i}"),
			Literal::Float(f) => format!("{f}"),
			Literal::Variable(var) => {
				format!("{}", self.var_map[&var.cloned_key()].val(self.sol))
			}
			Literal::Bool(b) => format!("{b}"),
			Literal::IntSet(is) => is
				.into_iter()
				.map(|r| format!("{}..{}", r.start(), r.end()))
				.collect::<Vec<_>>()
				.join(" union "),
			Literal::FloatSet(fs) => fs
				.into_iter()
				.map(|r| format!("{}..{}", r.start(), r.end()))
				.collect::<Vec<_>>()
				.join(" union "),
			Literal::String(s) => s.clone(),
		}
	}
}

impl Display for SolutionWrap<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		for named_ref in &self.fzn.output {
			match named_ref {
				NamedRef::Variable(var) => writeln!(
					f,
					"{} = {};",
					var.name,
					self.var_map[&var.cloned_key()].val(self.sol)
				)?,
				NamedRef::Array(arr) => writeln!(
					f,
					"{} = [{}];",
					arr.name,
					arr.contents
						.iter()
						.map(|lit| self.print_lit(lit))
						.collect::<Vec<_>>()
						.join(",")
				)?,
			}
		}
		writeln!(f, "{FZN_SEPARATOR}")
	}
}

#[cfg(test)]
mod tests {
	use huub::lower::{Lowerer, ReduceType};

	use crate::cli::{Cli, CliReduceType};

	#[test]
	fn reduce_type_conversion() {
		assert_eq!(ReduceType::from(CliReduceType::Prct), ReduceType::Percent);
		assert_eq!(ReduceType::from(CliReduceType::Sqrt), ReduceType::Sqrt);
		assert_eq!(ReduceType::from(CliReduceType::Log), ReduceType::Log);
	}

	/// The [`Cli`] defaults are spelled out in `cli.rs`, so that the module can
	/// be compiled without the `huub` library. This test is what keeps them
	/// from drifting away from the values that [`Lowerer`] uses.
	#[test]
	fn solver_backed_defaults() {
		let cli = Cli::try_parse_from(["huub", "instance.fzn.json"]).unwrap();

		assert_eq!(cli.int_eager_limit, Lowerer::DEFAULT_INT_EAGER_LIMIT);
		assert_eq!(cli.restart, Lowerer::DEFAULT_RESTART);
		assert_eq!(cli.cadical.conditioning, Lowerer::DEFAULT_CONDITIONING);
		assert_eq!(cli.cadical.inprocessing, Lowerer::DEFAULT_INPROCESSING);
		assert_eq!(cli.cadical.preprocessing, Lowerer::DEFAULT_PREPROCESSING);
		assert_eq!(
			cli.cadical.preprocessing_light,
			Lowerer::DEFAULT_PREPROCESSING_LIGHT
		);
		assert_eq!(cli.cadical.probing, Lowerer::DEFAULT_PROBING);
		assert_eq!(cli.cadical.reason_eager, Lowerer::DEFAULT_REASON_EAGER);
		assert_eq!(
			cli.cadical.reduce_interval,
			Lowerer::DEFAULT_REDUCE_INTERVAL
		);
		assert_eq!(
			ReduceType::from(cli.cadical.reduce_type),
			Lowerer::DEFAULT_REDUCE_TYPE
		);
		assert_eq!(cli.cadical.subsumption, Lowerer::DEFAULT_SUBSUMPTION);
		assert_eq!(
			cli.cadical.variable_elimination,
			Lowerer::DEFAULT_VARIABLE_ELIMINATION
		);
		assert_eq!(cli.cadical.vivification, Lowerer::DEFAULT_VIVIFICATION);
	}
}
