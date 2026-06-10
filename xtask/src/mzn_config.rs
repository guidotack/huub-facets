//! MiniZinc solver configuration generation for the Huub CLI.

use std::{fs, path::PathBuf};

use clap::{Arg, ArgAction, Command, CommandFactory, Parser};
use serde::Serialize;
use serde_json::Value;

use crate::{cli::Cli, default_stage_dir};

/// Serialized MiniZinc solver executable: either a single path, or a path
/// followed by fixed leading arguments (e.g. a subcommand). MiniZinc accepts
/// both a string and an array here.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum Executable {
	/// A single executable path, serialized as a JSON string.
	Path(PathBuf),
	/// An executable path with fixed leading arguments, serialized as a JSON
	/// array (e.g. `["../../../bin/huub", "facet"]`).
	Command(Vec<String>),
}

/// Serialized MiniZinc extra flag entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct ExtraFlag(String, String, String, Value);

/// Which Huub mode the generated solver configuration targets.
#[derive(Clone, Copy)]
enum Mode {
	/// Single-shot solving: the default `huub` invocation.
	Solve,
	/// Facet exploration: the `huub facet` subcommand.
	Facet,
}

/// Arguments for MiniZinc solver configuration generation.
#[derive(Parser)]
pub(crate) struct MznConfigArgs {
	/// Default output path for the generated MiniZinc solver config.
	#[arg(long, value_name = "FILE", default_value_os_t = default_config_path())]
	pub(crate) output_path: PathBuf,
	/// Whether to add the `-dev` prefix to the solver name.
	#[arg(long)]
	pub(crate) dev: bool,
	/// Generate the configuration for the `facet` subcommand instead of the
	/// default solving mode.
	#[arg(long)]
	pub(crate) facet: bool,
	/// The solver executable path. For the facet mode this is the base `huub`
	/// binary; the `facet` subcommand is appended automatically.
	#[arg(long, value_name = "PATH")]
	pub(crate) executable: Option<PathBuf>,
}

/// Serialized MiniZinc solver configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SolverConfig {
	/// Display name of the solver.
	name: String,
	/// Human-readable description, omitted when absent.
	#[serde(skip_serializing_if = "Option::is_none")]
	description: Option<&'static str>,
	/// Solver version string.
	version: &'static str,
	/// Stable MiniZinc solver identifier.
	id: String,
	/// Solver capability tags.
	tags: &'static [&'static str],
	/// Input format accepted by the solver.
	input_type: &'static str,
	/// Relative path to the solver executable, optionally with fixed leading
	/// arguments.
	executable: Executable,
	/// Relative path to the solver MiniZinc library.
	mznlib: &'static str,
	/// Whether MiniZinc should post-process the solver's output through the
	/// solution separator. Omitted (MiniZinc default) unless set; `false` for
	/// the facet tool, whose output is not a stream of FlatZinc solutions.
	#[serde(skip_serializing_if = "Option::is_none")]
	needs_solns2_out: Option<bool>,
	/// Whether the solver runs an interactive session that must inherit the
	/// terminal's standard input. Omitted (MiniZinc default) unless set; `true`
	/// for the facet tool's REPL. Requires a MiniZinc that recognizes the flag.
	#[serde(skip_serializing_if = "Option::is_none")]
	is_interactive: Option<bool>,
	/// Standard FlatZinc flags exposed by MiniZinc.
	std_flags: Vec<String>,
	/// Additional solver-specific flags exposed by MiniZinc.
	extra_flags: Vec<ExtraFlag>,
}

/// Return the repository root as the default output prefix.
fn default_config_path() -> PathBuf {
	default_stage_dir()
		.join("share")
		.join("minizinc")
		.join("solvers")
		.join("huub.msc")
}

/// Parse the Clap default value into the corresponding JSON representation.
fn default_value_or(arg: &Arg, fallback: Value) -> Value {
	if arg.is_hide_default_value_set() {
		return fallback;
	}
	let Some(def) = arg
		.get_default_values()
		.first()
		.and_then(|value| value.to_str())
	else {
		return fallback;
	};
	if let Ok(x) = def.parse::<bool>() {
		return Value::Bool(x);
	}
	if let Ok(x) = def.parse::<i64>() {
		return Value::Number(x.into());
	}
	Value::String(def.to_owned())
}

/// Convert a Clap argument into a MiniZinc extra flag entry.
fn extra_flag(arg: &Arg) -> ExtraFlag {
	let long = arg.get_long().expect("All flags must have a long form");
	let flag = format!("--{long}");

	let (ty, def) = flag_type(arg);

	let help = arg
		.get_help()
		.or_else(|| arg.get_long_help())
		.map(ToString::to_string)
		.unwrap_or_default();

	ExtraFlag(flag, help, ty, def)
}

/// Infer the MiniZinc type and default value for a Clap flag.
fn flag_type(arg: &Arg) -> (String, Value) {
	// A flag that toggles a Boolean takes no value, even though Clap reports
	// `true`/`false` as its possible values. It must be a switch (`bool`), not a
	// value-taking flag (`bool:true:false`), or MiniZinc would consume the
	// following argument — e.g. the model file — as its value.
	if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
		return (
			"bool".to_owned(),
			default_value_or(
				arg,
				Value::Bool(matches!(arg.get_action(), ArgAction::SetFalse)),
			),
		);
	}

	let possible_values = arg
		.get_possible_values()
		.into_iter()
		.filter_map(|value| (!value.is_hide_set()).then(|| value.get_name().to_owned()))
		.collect::<Vec<_>>();

	if !possible_values.is_empty() {
		if possible_values == ["true", "false"] {
			return (
				"bool:true:false".to_owned(),
				default_value_or(arg, Value::Bool(false)),
			);
		}
		let type_name = format!("opt:{}", possible_values.join(":"));
		let def = default_value_or(arg, Value::Null);
		return (type_name, def);
	}

	match arg.get_action() {
		ArgAction::Set | ArgAction::Append => {
			let type_name = if let Some(def) = arg
				.get_default_values()
				.first()
				.and_then(|value| value.to_str())
			{
				if def.parse::<bool>().is_ok() {
					"bool"
				} else if def.parse::<i64>().is_ok() {
					"int"
				} else {
					"string"
				}
			} else {
				"string"
			};
			(type_name.to_owned(), default_value_or(arg, Value::Null))
		}
		_ => unreachable!(),
	}
}

/// Iterate over the public non-positional CLI arguments.
fn public_args(command: &Command) -> impl Iterator<Item = &Arg> {
	command
		.get_arguments()
		.filter(|arg| !arg.is_hide_set() && !arg.is_positional())
}

/// Build the MiniZinc solver configuration for `mode` from the Clap command
/// metadata, using `base_executable` as the path to the `huub` binary.
fn solver_config(mode: Mode, base_executable: &str) -> SolverConfig {
	let command = Cli::<'static>::command();
	// Solving derives its flags from the top-level command; facet exploration
	// from the `facet` subcommand.
	let flag_source = match mode {
		Mode::Solve => &command,
		Mode::Facet => command
			.find_subcommand("facet")
			.expect("the facet subcommand must exist"),
	};
	let (name, id, description, executable, needs_solns2_out, is_interactive) = match mode {
		Mode::Solve => (
			"Huub",
			"solutions.huub",
			None,
			Executable::Path(base_executable.into()),
			None,
			None,
		),
		Mode::Facet => (
			"Huub Facet",
			"solutions.huub-facet",
			Some("Interactive facet-based search-space exploration with Huub"),
			Executable::Command(vec![base_executable.to_owned(), "facet".to_owned()]),
			// Facet output is facet listings and weights, not a stream of FlatZinc
			// solutions, so MiniZinc must not run it through the solution separator.
			Some(false),
			// The facet tool's default mode is an interactive REPL, so MiniZinc must
			// hand it the terminal's standard input rather than detaching it.
			Some(true),
		),
	};
	SolverConfig {
		name: name.to_owned(),
		description,
		version: env!("CARGO_PKG_VERSION"),
		id: id.to_owned(),
		tags: &["int", "bool", "sat", "lcg"],
		input_type: "JSON",
		executable,
		mznlib: "../huub",
		needs_solns2_out,
		is_interactive,
		std_flags: public_args(flag_source)
			.filter(|arg| std_flag(arg))
			.map(|arg| match arg.get_long() {
				Some("all-optimal") => "-a-o".to_owned(),
				_ => {
					let flag = arg
						.get_short()
						.expect("FlatZinc flags (included in stdFlags) must have a short form");
					format!("-{}", flag)
				}
			})
			.collect(),
		extra_flags: public_args(flag_source)
			.filter(|arg| !std_flag(arg))
			.map(extra_flag)
			.collect(),
	}
}

/// Return whether a Clap argument belongs in `stdFlags`.
fn std_flag(arg: &Arg) -> bool {
	arg.get_help_heading() == Some("Standard FlatZinc Options")
}

impl MznConfigArgs {
	/// Generate the MiniZinc solver configuration file for the Huub CLI.
	pub(crate) fn run(self) {
		let parent = self
			.output_path
			.parent()
			.expect("MiniZinc solver config path must have a parent");
		fs::create_dir_all(parent).unwrap_or_else(|err| {
			panic!("failed to create directory '{}': {err}", parent.display())
		});

		let mode = if self.facet { Mode::Facet } else { Mode::Solve };
		let base = self
			.executable
			.as_deref()
			.map(|path| path.to_string_lossy().into_owned())
			.unwrap_or_else(|| "../../../bin/huub".to_owned());
		let mut msc = solver_config(mode, &base);
		if self.dev {
			msc.name = format!("{} (dev)", msc.name);
			msc.id = format!("{}-dev", msc.id);
		}

		let mut file = fs::File::create(&self.output_path).unwrap_or_else(|err| {
			panic!(
				"failed to create file '{}': {err}",
				self.output_path.display()
			)
		});
		serde_json::to_writer_pretty(&mut file, &msc).unwrap_or_else(|err| {
			panic!("unable to serialize solver config:\n{msc:?}\nerror: {err}")
		});
		println!("{}", self.output_path.display());
	}
}
