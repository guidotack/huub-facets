//! Command-line argument definitions and parsing helpers.

use std::{
	ffi::OsString,
	fmt::{self, Debug, Write},
	fs::OpenOptions,
	io,
	path::PathBuf,
	sync::Arc,
	time::Duration,
};

use anstream::AutoStream;
use clap::{
	ArgAction, Args, ColorChoice, Parser, Subcommand, ValueEnum,
	builder::{BoolishValueParser, StyledStr, styling::Styles},
};
use huub::{
	facet::{Strategies, Strategy, WeighMethod},
	lower::{Lowerer, ReduceType},
};
use tracing_subscriber::fmt::writer::BoxMakeWriter;

/// Long description for the command-line interface.
const CLI_LONG_ABOUT: &str = r#"Create a Huub Solver instance tailored to a given FlatZinc JSON input file and solve the problem.

Huub is a Lazy Clause Generation (LCG) solver with a focus on modularity and maintainability in addition to speed. LCG solvers are a class of solvers that can be used to solve decision and optimization problems. They are characterized by their ability to dynamically add new Boolean variables and clauses to a Boolean Satisfiability (SAT) solver during the search process. This allows the solver to exploit the SAT solver's ability to learn from failures during the search process, without having to encode the full problem into Boolean variables and clauses.

Head to https://huub.solutions/ for more information about Huub."#;
/// Help heading used for behaviour flags.
const CLI_SECTION_BEHAVIOUR: &str = "Behaviour Options";
/// Help heading used for standard FlatZinc flags.
const CLI_SECTION_FLATZINC_STD: &str = "Standard FlatZinc Options";
/// Help heading used for initialization flags.
const CLI_SECTION_INIT: &str = "Initialization Options";
/// Help heading used for preprocessing and inprocessing flags.
const CLI_SECTION_PROCESSING: &str = "Preprocessing/Inprocessing Options";
/// Help heading used for search flags.
const CLI_SECTION_SEARCH: &str = "Search Options";

/// CaDiCaL-specific solver options.
///
/// These options configure preprocessing and inprocessing behaviour of the
/// CaDiCaL SAT solver. They have no effect when a different SAT backend is
/// used.
#[derive(Args, Debug)]
pub(crate) struct CadicalOptions {
	/// Control globally blocked clause elimination (conditioning).
	#[arg(long = "cadical-conditioning", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_CONDITIONING, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) conditioning: bool,
	/// Control SAT inprocessing during search.
	#[arg(long = "cadical-inprocessing", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_INPROCESSING, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) inprocessing: bool,
	/// Run the given number of SAT preprocessing rounds before search.
	#[arg(
		long = "cadical-preprocessing",
		value_name = "usize",
		default_value_t = Lowerer::DEFAULT_PREPROCESSING,
		help_heading = CLI_SECTION_PROCESSING
	)]
	pub(crate) preprocessing: usize,
	/// Whether to enable CaDiCaL's light preprocessing.
	#[arg(long = "cadical-preprocessing-light", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_PREPROCESSING_LIGHT, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) preprocessing_light: bool,
	/// Control failed-literal probing in the SAT solver.
	#[arg(long = "cadical-probing", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_PROBING, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) probing: bool,
	/// Request explanation clauses for all literals propagated at the conflict
	/// level.
	#[arg(long = "cadical-reason-eager", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_REASON_EAGER, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) reason_eager: bool,
	/// Set the interval (in conflicts) between clause-database reductions.
	#[arg(long = "cadical-reduce-interval", value_name = "usize", default_value_t = Lowerer::DEFAULT_REDUCE_INTERVAL, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) reduce_interval: usize,
	/// Set the function used to compute the target size of the learned clause
	/// database when it is reduced.
	#[arg(long = "cadical-reduce-type", value_enum, value_name = "type", default_value_t = CliReduceType::Sqrt, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) reduce_type: CliReduceType,
	/// Control global forward subsumption in the SAT solver.
	#[arg(long = "cadical-subsumption", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_SUBSUMPTION, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) subsumption: bool,
	/// Control bounded variable elimination in the SAT solver.
	#[arg(long = "cadical-variable-elimination", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_VARIABLE_ELIMINATION, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) variable_elimination: bool,
	/// Control clause vivification.
	#[arg(long = "cadical-vivify", action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_VIVIFICATION, help_heading = CLI_SECTION_PROCESSING)]
	pub(crate) vivification: bool,
}

/// FlatZinc command line interface for the Huub solver
///
/// This interface is intended to connect Huub with MiniZinc.
#[derive(Parser)]
#[command(
	name = "huub",
	version,
	about = "Create a Huub Solver instance tailored to a given FlatZinc JSON input file and solve the problem.",
	long_about = CLI_LONG_ABOUT,
	after_help = cli_examples(),
	disable_help_flag = true,
	disable_version_flag = true,
	disable_help_subcommand = true,
	// Treat the default single-shot solve mode and the subcommands as mutually
	// exclusive: when a subcommand (e.g. `facet`) is given, the solve mode's
	// positional `FILE` and flags are neither required nor accepted.
	subcommand_negates_reqs = true,
	args_conflicts_with_subcommands = true,
)]
pub struct Cli<'a> {
	/// Subcommand to run instead of the default single-shot solve mode.
	#[command(subcommand)]
	pub(crate) command: Option<Command>,
	/// Path to the FlatZinc JSON input file.
	///
	/// Optional at the parser level so that a subcommand (which carries its own
	/// path) can be given instead; the single-shot solve mode requires it and
	/// reports a clear error when it is absent.
	#[arg(value_name = "FILE", required = false)]
	pub(crate) path: Option<PathBuf>,
	/// Output all (satisfiable) solutions.
	#[arg(short = 'a', long, help_heading = CLI_SECTION_FLATZINC_STD)]
	pub(crate) all_solutions: bool,
	/// Output all optimal solutions.
	///
	/// For MiniZinc compatibility, this option is also available under the
	/// (invalid short flag) alias `-a-o`.
	#[arg(long, help_heading = CLI_SECTION_FLATZINC_STD)]
	pub(crate) all_optimal: bool,
	/// Output intermediate solutions.
	#[arg(short = 'i', long, help_heading = CLI_SECTION_FLATZINC_STD)]
	pub(crate) intermediate_solutions: bool,
	/// Do not follow search annotations strictly, using Huub's determined
	/// search strategy instead.
	#[arg(short = 'f', long, help_heading = CLI_SECTION_FLATZINC_STD)]
	pub(crate) free_search: bool,
	/// Print MiniZinc-compatible solving statistics.
	#[arg(short = 's', long, help_heading = CLI_SECTION_FLATZINC_STD)]
	pub(crate) statistics: bool,
	/// Stop solving after the given time limit.
	#[arg(
		short = 't',
		long,
		value_parser = parse_time_limit,
		value_name = "duration",
		help_heading = CLI_SECTION_FLATZINC_STD
	)]
	pub(crate) time_limit: Option<Duration>,
	/// Increase tracing verbosity, repeat for more detail.
	#[arg(
		short = 'v',
		long,
		action = ArgAction::Count,
		help_heading = CLI_SECTION_FLATZINC_STD
	)]
	pub(crate) verbose: u8,

	/// Tracing targets enabled at the selected verbosity level.
	#[arg(long, value_name = "target", help_heading = CLI_SECTION_BEHAVIOUR)]
	pub(crate) trace_target: Vec<String>,
	/// Tracing targets disabled at the selected verbosity level.
	#[arg(long, value_name = "target", help_heading = CLI_SECTION_BEHAVIOUR)]
	pub(crate) no_trace_target: Vec<String>,
	/// Output log messages to a file instead of standard error.
	#[arg(long, value_name = "FILE", help_heading = CLI_SECTION_BEHAVIOUR)]
	pub(crate) log_file: Option<PathBuf>,
	/// Control ANSI color in tracing output.
	#[arg(
		long,
		value_name = "enum",
		default_value_t = ColorChoice::Auto,
		help_heading = CLI_SECTION_BEHAVIOUR
	)]
	pub(crate) color: ColorChoice,

	/// Maximum domain size for eagerly creating order literals.
	#[arg(long, value_name = "usize", default_value_t = Lowerer::DEFAULT_INT_EAGER_LIMIT, help_heading = CLI_SECTION_INIT)]
	pub(crate) int_eager_limit: usize,

	/// Control whether the solver may restart, overwritten by `-f`.
	#[arg(long, action = ArgAction::Set, value_parser = BoolishValueParser::new(), value_name = "bool", default_value_t = Lowerer::DEFAULT_RESTART, help_heading = CLI_SECTION_SEARCH)]
	pub(crate) restart: bool,
	/// Set the overarching search strategy used by the solver, overwritten by
	/// `-f`.
	#[arg(long, value_enum, value_name = "strategy", default_value_t = CliSearchStrategy::Branchers, help_heading = CLI_SECTION_SEARCH)]
	pub(crate) search_strategy: CliSearchStrategy,
	/// Set the search trigger used by the solver, required if
	/// `--search-strategy` is “transition” or “interleaved”.
	#[arg(long, value_enum, value_name = "trigger", default_value_t = CliSearchTrigger::Conflicts, hide_default_value = true, required_if_eq_any = [("search_strategy", "transition"), ("search_strategy", "interleaved")], help_heading = CLI_SECTION_SEARCH)]
	pub(crate) search_trigger: CliSearchTrigger,
	/// Set the required trigger interval (i.e. count) for search strategy
	/// “transition” or “interleaved”.
	///
	/// The interval is interpreted in units of the search trigger.
	/// For example, `--search-trigger conflicts --search-interval 100` triggers
	/// after/every 100 conflicts, while `--search-trigger restarts
	/// --search-interval 2` triggers after/every 2 restarts.
	#[arg(long, default_value_t = 1, value_name = "u64", hide_default_value = true, required_if_eq_any = [("search_strategy", "transition"), ("search_strategy", "interleaved")], help_heading = CLI_SECTION_SEARCH)]
	pub(crate) search_interval: u64,

	/// CaDiCaL-specific solver options.
	#[command(flatten)]
	pub(crate) cadical: CadicalOptions,

	// --- API options, not set through CLI ---
	/// Output stream for (intermediate) solutions and statistics.
	#[arg(skip = default_stdout())]
	pub(crate) stdout: Box<dyn io::Write + 'a>,

	// --- Standard Clap Flags (hidden from --help), handled by Clap ---
	/// Print help information.
	#[arg(short = 'h', long = "help", action = clap::ArgAction::Help, hide = true)]
	pub(crate) help: Option<bool>,
	/// Print version information.
	#[arg(short = 'V', long = "version", action = clap::ArgAction::Version, hide = true)]
	pub(crate) version: Option<bool>,
}

/// Clause-database reduction target functions exposed through the CLI.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CliReduceType {
	/// Percentage-based reduction target.
	Prct,
	/// Square-root-based reduction target.
	Sqrt,
	/// Logarithmic reduction target.
	Log,
}

/// Facet classification strategies exposed through the CLI, mapping onto
/// [`Strategy`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CliFacetStrategy {
	/// Probe each one-sided candidate's unseen polarity on its own.
	PerCandidate,
	/// As “per-candidate”, but bias the solver's phases toward the unseen
	/// polarities first, so one witness settles many candidates at once.
	Phased,
	/// Probe many candidates' unseen polarities in one assumption solve,
	/// splitting on the unsatisfiable core to localize the forced ones.
	Bundled,
}

impl From<CliFacetStrategy> for Strategy {
	fn from(value: CliFacetStrategy) -> Self {
		match value {
			CliFacetStrategy::PerCandidate => Strategy::PerCandidate,
			CliFacetStrategy::Phased => Strategy::PhasedPerCandidate,
			CliFacetStrategy::Bundled => Strategy::Bundled,
		}
	}
}

/// Facet weighing methods exposed through the CLI, mirroring [`WeighMethod`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CliWeighMethod {
	/// Weigh each facet on its own, recomputing the facet set under it.
	Recompute,
	/// Weigh every facet from one shared co-occurrence relation, so a probe
	/// answered for one facet counts for all of them.
	CoOccurrence,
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

/// Search strategy options exposed through the CLI.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CliSearchStrategy {
	/// Use the user provided branchers for all search decisions until they are
	/// exhausted, and only then defer to the SAT solver to make search
	/// decisions.
	Branchers,
	/// Always defer to the SAT solver to make search decisions, ignoring any
	/// user provided branchers.
	Sat,
	/// Transition from “branchers” to “sat” when the given trigger condition is
	/// met.
	Transition,
	/// Interleave “branchers” and “sat” search strategies, switching between
	/// them each time the trigger condition is met.
	Interleaved,
}

/// Trigger counters that can drive search-strategy transitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum CliSearchTrigger {
	/// Switch after the given number of conflicts have been encountered.
	Conflicts,
	/// Switch after the given number of restarts have been encountered.
	Restarts,
}

/// Subcommands that select an alternative mode to the default single-shot
/// solve.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
	/// Interactively explore the model's facets.
	///
	/// A facet is a brave, non-cautious consequence: a Boolean condition that
	/// is true in some solution and false in some other. Candidates are
	/// declared in the model with the `huub_facet` predicate.
	Facet(FacetArgs),
}

/// Arguments for the `facet` subcommand.
#[derive(Args, Debug)]
pub(crate) struct FacetArgs {
	/// Path to the FlatZinc JSON input file.
	#[arg(value_name = "FILE")]
	pub(crate) path: PathBuf,
	/// Compute the facets once, print them, and exit instead of starting the
	/// interactive prompt.
	#[arg(short = 'l', long)]
	pub(crate) list: bool,
	/// Compute each facet's weight — how many facets asserting it would remove
	/// — print the facets sorted by weight, and exit. Implies `--list`.
	///
	/// Weighing is opt-in because it is expensive: it costs up to one solver
	/// recomputation per facet (`O(|facets|²)` probes in the worst case). To
	/// weigh only a few candidates of interest, use `--weigh` instead.
	#[arg(short = 'w', long)]
	pub(crate) weights: bool,
	/// Print a representative solution for the current assumptions and exit,
	/// instead of starting the interactive prompt. The solution is wrapped in
	/// `%%%mzn-sol-begin`/`%%%mzn-sol-end` markers so MiniZinc can render it.
	#[arg(long)]
	pub(crate) solution: bool,
	/// Weigh only the named candidate, then exit (repeatable): like `--weights`
	/// but restricted to the candidates you ask for, which is far cheaper than
	/// weighing the whole set. Each must be a facet at this point. Implies
	/// `--list`.
	#[arg(long = "weigh", value_name = "LABEL")]
	pub(crate) weigh: Vec<String>,
	/// Assert a candidate before exploring (repeatable): `LABEL` or
	/// `LABEL=true` asserts the candidate true, `LABEL=false` asserts it
	/// false.
	///
	/// Each asserted candidate must be a facet at the point it is applied.
	#[arg(long = "assert", value_name = "LABEL[=bool]")]
	pub(crate) assertions: Vec<String>,
	/// Abandon a facet computation after the given time limit, reporting any
	/// candidates left undecided rather than guessing.
	#[arg(
		short = 't',
		long,
		value_parser = parse_time_limit,
		value_name = "duration"
	)]
	pub(crate) time_limit: Option<Duration>,
	/// Ignore the model's programmed search annotation and let the solver
	/// choose freely.
	///
	/// Facet probing asks a different question from the one the model's search
	/// was written for — each probe is a satisfiability query under
	/// assumptions, not an optimisation — so a hand-tuned `seq_search` is often
	/// far slower here than letting the solver follow its own activity
	/// heuristics.
	#[arg(short = 'f', long)]
	pub(crate) free_search: bool,
	/// Print solver statistics for every facet operation: the probes it issued,
	/// the time it took, and the search effort it cost.
	///
	/// A block is emitted after the initial classification and after each
	/// interactive command that solves, so a scripted session yields per-step
	/// timings rather than one total.
	#[arg(long)]
	pub(crate) statistics: bool,
	/// Resolve the initial classification with this strategy instead of the
	/// default (“bundled”).
	///
	/// Every strategy reaches the same classification; they differ only in how
	/// many probes it takes. This is a measurement knob — use it with
	/// `--statistics` to quantify what the accelerator saves.
	#[arg(long, value_enum, value_name = "strategy")]
	pub(crate) strategy: Option<CliFacetStrategy>,
	/// Resolve each navigation step with this strategy instead of the default
	/// (“per-candidate”). See `--strategy`.
	#[arg(long, value_enum, value_name = "strategy")]
	pub(crate) step_strategy: Option<CliFacetStrategy>,
	/// Resolve each weighing recomputation with this strategy instead of the
	/// default (“phased”). See `--strategy`. Only consulted by
	/// `--weigh-method recompute`.
	#[arg(long, value_enum, value_name = "strategy")]
	pub(crate) weigh_strategy: Option<CliFacetStrategy>,
	/// Derive the weights with this method instead of the default
	/// (“co-occurrence”).
	///
	/// Both methods report the same weights; they differ only in how many
	/// probes it takes. This is a measurement knob — use it with `--statistics`
	/// to quantify what the shared co-occurrence relation saves.
	#[arg(long, value_enum, value_name = "method")]
	pub(crate) weigh_method: Option<CliWeighMethod>,
	/// Maximum domain size for eagerly creating order literals.
	#[arg(long, default_value_t = Lowerer::DEFAULT_INT_EAGER_LIMIT)]
	pub(crate) int_eager_limit: usize,
	/// CaDiCaL-specific solver options.
	#[command(flatten)]
	pub(crate) cadical: CadicalOptions,
}

/// Build the styled examples block shown after the generated help output.
fn cli_examples() -> StyledStr {
	let styles = Styles::default();
	let header = styles.get_header();
	let context = styles.get_context();
	let literal = styles.get_literal();
	let prompt = context.bold().dimmed();
	let mut styled = StyledStr::new();
	let _ = write!(
		styled,
		r#"{header}Examples:{header:#}

      {context}Solve with a ten-minute time limit.{context:#}
      {prompt}${prompt:#} {literal}huub --time-limit 10min inst3.fzn.json{literal:#}

      {context}Solve an instance and stream intermediate solutions into MiniZinc for formatting.{context:#}
      {prompt}${prompt:#} {literal}huub -i schedule.fzn.json | minizinc --ozn-file schedule.ozn{literal:#}"#
	);
	styled
}

/// Create the default stdout writer for the CLI.
fn default_stdout<'a>() -> Box<dyn io::Write + 'a> {
	Box::new(io::stdout())
}

/// Parse time duration for the time limit flag.
fn parse_time_limit(s: &str) -> Result<Duration, humantime::DurationError> {
	if let Ok(ms) = s.parse() {
		Ok(Duration::from_millis(ms))
	} else {
		humantime::parse_duration(s)
	}
}

impl<'a> Cli<'a> {
	/// Collect the active tracing targets after applying user overrides.
	pub(crate) fn trace_targets(&self) -> Vec<String> {
		let mut trace_targets = vec!["solver".to_owned(), "flatzinc".to_owned()];
		trace_targets.extend(self.trace_target.iter().cloned());
		for target in &self.no_trace_target {
			trace_targets.retain(|value| value != target);
		}
		trace_targets
	}

	/// Build the tracing writer and whether ANSI colors should be enabled.
	pub(crate) fn trace_writer(&self) -> Result<(BoxMakeWriter, bool), String> {
		match &self.log_file {
			Some(path) => {
				let file = OpenOptions::new()
					.create(true)
					.write(true)
					.truncate(true)
					.open(path)
					.map_err(|err| {
						format!("Unable to open log file “{}”: {err}", path.display())
					})?;
				Ok((BoxMakeWriter::new(Arc::new(file)), false))
			}
			None => Ok((
				BoxMakeWriter::new(io::stderr),
				match self.color {
					ColorChoice::Always => true,
					ColorChoice::Never => false,
					ColorChoice::Auto => !matches!(
						AutoStream::choice(&io::stderr()),
						anstream::ColorChoice::Never
					),
				},
			)),
		}
	}

	/// Set the writer that is used for the standard (solution) output.
	pub fn with_stdout<'new, W: io::Write + 'new>(self, stdout: W) -> Cli<'new> {
		Cli {
			command: self.command,
			help: self.help,
			version: self.version,
			path: self.path,
			all_solutions: self.all_solutions,
			all_optimal: self.all_optimal,
			intermediate_solutions: self.intermediate_solutions,
			free_search: self.free_search,
			statistics: self.statistics,
			time_limit: self.time_limit,
			verbose: self.verbose,
			trace_target: self.trace_target,
			no_trace_target: self.no_trace_target,
			int_eager_limit: self.int_eager_limit,
			restart: self.restart,
			search_strategy: self.search_strategy,
			search_trigger: self.search_trigger,
			search_interval: self.search_interval,
			cadical: self.cadical,
			log_file: self.log_file,
			color: self.color,
			stdout: Box::new(stdout),
		}
	}
}

impl Cli<'static> {
	/// Parse a CLI instance from command-line arguments.
	pub fn try_parse_from<I, T>(args: I) -> Result<Self, clap::Error>
	where
		I: IntoIterator<Item = T>,
		T: Into<OsString> + Clone,
	{
		let mut seen_double_dash = false;
		let args = args.into_iter().map(|arg| {
			let arg: OsString = arg.into();
			if seen_double_dash {
				return arg;
			}
			if arg == "--" {
				seen_double_dash = true;
				return arg;
			}
			if arg == "-a-o" {
				"--all-optimal".into()
			} else {
				arg
			}
		});
		<Self as Parser>::try_parse_from(args)
	}
}

impl Debug for Cli<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Cli")
			.field("command", &self.command)
			.field("path", &self.path)
			.field("all_solutions", &self.all_solutions)
			.field("all_optimal", &self.all_optimal)
			.field("intermediate_solutions", &self.intermediate_solutions)
			.field("free_search", &self.free_search)
			.field("statistics", &self.statistics)
			.field("time_limit", &self.time_limit)
			.field("verbose", &self.verbose)
			.field("trace_target", &self.trace_target)
			.field("no_trace_target", &self.no_trace_target)
			.field("int_eager_limit", &self.int_eager_limit)
			.field("restart", &self.restart)
			.field("search_strategy", &self.search_strategy)
			.field("search_trigger", &self.search_trigger)
			.field("search_interval", &self.search_interval)
			.field("cadical", &self.cadical)
			.field("log_file", &self.log_file)
			.field("color", &self.color)
			.finish_non_exhaustive()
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

#[cfg(test)]
mod tests {
	use std::{path::PathBuf, time::Duration};

	use clap::ColorChoice;
	use huub::lower::{Lowerer, ReduceType};

	use crate::cli::{Cli, CliReduceType, Command};

	#[test]
	fn bool_args() {
		let cli = Cli::try_parse_from([
			"huub",
			"--restart",
			"on",
			"--cadical-conditioning",
			"1",
			"--cadical-inprocessing",
			"false",
			"--cadical-reason-eager",
			"true",
			"--cadical-probing",
			"off",
			"--cadical-variable-elimination",
			"0",
			"--cadical-vivify",
			"1",
			"--cadical-subsumption",
			"on",
			"instance.fzn.json",
		])
		.unwrap();

		assert!(cli.restart);
		assert!(cli.cadical.conditioning);
		assert!(!cli.cadical.inprocessing);
		assert!(cli.cadical.reason_eager);
		assert!(!cli.cadical.probing);
		assert!(!cli.cadical.variable_elimination);
		assert!(cli.cadical.vivification);
		assert!(cli.cadical.subsumption);

		let err =
			Cli::try_parse_from(["huub", "--restart", "maybe", "instance.fzn.json"]).unwrap_err();
		let rendered = err.to_string();

		assert!(rendered.contains("invalid value 'maybe'"));
	}

	#[test]
	fn color_arg() {
		let cli = Cli::try_parse_from(["huub", "--color", "auto", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.color, ColorChoice::Auto);

		let cli = Cli::try_parse_from(["huub", "--color", "always", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.color, ColorChoice::Always);

		let cli = Cli::try_parse_from(["huub", "--color", "never", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.color, ColorChoice::Never);
	}

	#[test]
	fn duration_args() {
		let cli =
			Cli::try_parse_from(["huub", "--time-limit", "1500", "instance.fzn.json"]).unwrap();

		assert_eq!(cli.time_limit, Some(Duration::from_millis(1500)));

		let cli =
			Cli::try_parse_from(["huub", "--time-limit", "10min", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.time_limit, Some(Duration::from_mins(10)));

		let cli =
			Cli::try_parse_from(["huub", "--time-limit", "1h30min", "instance.fzn.json"]).unwrap();
		assert_eq!(
			cli.time_limit,
			Some(Duration::from_hours(1) + Duration::from_mins(30))
		);
	}

	#[test]
	fn facet_subcommand_parses() {
		let cli = Cli::try_parse_from([
			"huub",
			"facet",
			"--list",
			"--assert",
			"gpu=true",
			"--assert",
			"premium",
			"model.fzn.json",
		])
		.unwrap();
		assert!(cli.path.is_none());
		let Some(Command::Facet(args)) = &cli.command else {
			panic!("expected the facet subcommand");
		};
		assert!(args.list);
		assert!(!args.weights);
		assert_eq!(args.path, PathBuf::from("model.fzn.json"));
		assert_eq!(
			args.assertions,
			vec!["gpu=true".to_owned(), "premium".to_owned()]
		);
	}

	#[test]
	fn facet_weights_flag_parses() {
		for flag in ["--weights", "-w"] {
			let cli = Cli::try_parse_from(["huub", "facet", flag, "model.fzn.json"]).unwrap();
			let Some(Command::Facet(args)) = &cli.command else {
				panic!("expected the facet subcommand");
			};
			assert!(args.weights, "{flag} should set weights");
			assert!(!args.list);
			assert!(args.weigh.is_empty());
		}
	}

	#[test]
	fn facet_weigh_option_collects_labels() {
		let cli = Cli::try_parse_from([
			"huub",
			"facet",
			"--weigh",
			"gpu",
			"--weigh",
			"ssd2tb",
			"model.fzn.json",
		])
		.unwrap();
		let Some(Command::Facet(args)) = &cli.command else {
			panic!("expected the facet subcommand");
		};
		assert_eq!(args.weigh, vec!["gpu".to_owned(), "ssd2tb".to_owned()]);
		assert!(!args.weights);
	}

	#[test]
	fn solve_mode_has_no_subcommand() {
		let cli = Cli::try_parse_from(["huub", "model.fzn.json"]).unwrap();
		assert!(cli.command.is_none());
		assert_eq!(cli.path, Some(PathBuf::from("model.fzn.json")));
	}

	#[test]
	fn minizinc_all_optimal_alias() {
		let cli = Cli::try_parse_from(["huub", "-a-o", "instance.fzn.json"]).unwrap();
		assert!(cli.all_optimal);
		assert!(!cli.all_solutions);

		let cli = Cli::try_parse_from(["huub", "--", "-a-o"]).unwrap();
		assert_eq!(cli.path, Some(PathBuf::from("-a-o")));
		assert!(!cli.all_optimal);
		assert!(!cli.all_solutions);
	}

	#[test]
	fn reduce_args() {
		let cli = Cli::try_parse_from([
			"huub",
			"--cadical-reduce-type",
			"prct",
			"--cadical-reduce-interval",
			"250",
			"instance.fzn.json",
		])
		.unwrap();

		assert_eq!(cli.cadical.reduce_type, CliReduceType::Prct);
		assert_eq!(
			ReduceType::from(cli.cadical.reduce_type),
			ReduceType::Percent
		);
		assert_eq!(cli.cadical.reduce_interval, 250);

		for (input, expected) in [
			("prct", CliReduceType::Prct),
			("sqrt", CliReduceType::Sqrt),
			("log", CliReduceType::Log),
		] {
			let cli =
				Cli::try_parse_from(["huub", "--cadical-reduce-type", input, "instance.fzn.json"])
					.unwrap();
			assert_eq!(cli.cadical.reduce_type, expected);
		}

		let err = Cli::try_parse_from([
			"huub",
			"--cadical-reduce-type",
			"bogus",
			"instance.fzn.json",
		])
		.unwrap_err();
		assert!(err.to_string().contains("invalid value 'bogus'"));
	}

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

	#[test]
	fn string_args() {
		let cli = Cli::try_parse_from([
			"huub",
			"--trace-target",
			"brancher",
			"--no-trace-target",
			"solver",
			"--log-file",
			"huub.log",
			"instance.fzn.json",
		])
		.unwrap();

		assert_eq!(
			cli.trace_targets(),
			vec!["flatzinc".to_owned(), "brancher".to_owned()]
		);
		assert_eq!(cli.log_file.unwrap().to_string_lossy(), "huub.log");
	}

	#[test]
	fn verbose_count_arg() {
		let cli = Cli::try_parse_from(["huub", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.verbose, 0);

		let cli = Cli::try_parse_from(["huub", "-v", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.verbose, 1);

		let cli = Cli::try_parse_from(["huub", "-vv", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.verbose, 2);

		let cli = Cli::try_parse_from(["huub", "-v", "-v", "instance.fzn.json"]).unwrap();
		assert_eq!(cli.verbose, 2);
	}
}
