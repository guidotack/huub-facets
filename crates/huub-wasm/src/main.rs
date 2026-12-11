//! WebAssembly bindings for Huub's facet exploration: a headless facet-session
//! API exposed over a small C ABI for the browser-based facet explorer
//! (`playground/README.md`) — the interface shown in Fig. 1 of *Faceted
//! Navigation for Constraint Programming*.
//!
//! The crate drives the shared [`huub::facet::Session`] state machine — the
//! same one the `huub facet` CLI uses — from JavaScript. Because the
//! WebAssembly boundary is single-threaded and cannot use `wasm-bindgen` on the
//! Emscripten target, the interface is deliberately minimal: there is **one**
//! global session, and three exported C functions move JSON strings across the
//! boundary.
//!
//! - [`huub_init`] takes a FlatZinc-JSON model, lowers it, and builds the
//!   global session, returning its initial classification.
//! - [`huub_command`] dispatches a JSON command (`list`, `weights`, `assert`,
//!   `assertChain`, `drop`, `truncate`, `withdraw`, `reset`, `solution`,
//!   `redirections`, `redirect`) against that session and returns the result as
//!   JSON.
//! - [`huub_free`] releases a string returned by either of the above.
//!
//! Every returned string is a heap-allocated C string the caller must release
//! with [`huub_free`]. Errors are returned in-band as `{"error": "…"}` rather
//! than through the C ABI, so the JavaScript side never has to inspect a return
//! code.
//!
//! ## Why a `bin` (not a `cdylib`)
//!
//! The crate is built as an **executable with an empty `main`** so Emscripten
//! emits its JavaScript loader (`huub_wasm.js`) next to the module
//! (`huub_wasm.wasm`); the session functions are reached through the exported C
//! ABI after the runtime initialises, not through `main`. Building as a
//! `cdylib` fails to link on `wasm32-unknown-emscripten` (the C runtime startup
//! expects a `main`), and a bare `.wasm` would not get the JS glue. See the
//! crate README for the full build recipe.

use std::{
	cell::RefCell,
	ffi::{CStr, CString},
	os::raw::c_char,
};

use flatzinc_serde::{FlatZinc, Literal, NamedRef, Variable, helpers::ArcKey};
use huub::{
	facet::{Candidate, Chain, Class, RemovalBreakdown, Session, StackEntry, TrackStep, Weight},
	model::deserialize::flatzinc::{FlatZincSolverMeta, FznIdent, HuubFlatZinc},
	solver::{AnyView, Solution, Solver, Status, Valuation, Value},
};
use rustc_hash::FxHashMap;
use serde_json::{Value as Json, json};

/// Mapping from FlatZinc identifiers to the solver views holding their values,
/// kept to read a solution's output variables. This is the type of
/// [`FlatZincSolverMeta::names`].
type Names = FxHashMap<ArcKey<Variable<FznIdent>>, AnyView>;

/// The global facet session plus the data needed to render solutions.
///
/// One instance lives behind [`SESSION`]; [`huub_init`] replaces it and every
/// command in [`huub_command`] reads or mutates it.
struct WasmSession {
	/// The shared headless state machine: solver, candidates, chains, and the
	/// per-depth report caches.
	inner: Session,
	/// The parsed FlatZinc instance, kept to render a solution's output
	/// variables.
	fzn: FlatZinc<FznIdent>,
	/// Mapping from FlatZinc identifiers to solver views, used with `fzn` to
	/// read a solution.
	names: Names,
	/// The example solution shown at each point of the track, once computed:
	/// `witnesses[k]` belongs to the first `k` steps. Kept so that rolling back
	/// to a point shows the same example as before.
	witnesses: Vec<Option<Json>>,
	/// Rotates which open facet the `another` solution request flips, so
	/// repeated requests vary.
	another: usize,
}

impl WasmSession {
	/// Keep the example-solution cache in step with the track after it
	/// changed: forget the examples of points that are no longer on it.
	fn sync_witnesses(&mut self) {
		let len = self.inner.track().len() + 1;
		self.witnesses.truncate(len);
		self.witnesses.resize(len, None);
	}
}

thread_local! {
	/// The single facet session. The WebAssembly boundary is single-threaded, so
	/// a thread-local cell is the whole of the concurrency story.
	static SESSION: RefCell<Option<WasmSession>> = const { RefCell::new(None) };
}

/// Entry point required so Emscripten emits its JavaScript loader; the session
/// API is reached through the exported C functions after the module has
/// initialised, not through `main`.
fn main() {}

/// Initialise (or replace) the global facet session from a FlatZinc-JSON model
/// and return its initial classification as a JSON string.
///
/// On success the returned object is the [`state`](state_json) of the session
/// under the empty stack, with an added `"ok": true`. A parse or lowering
/// failure returns `{"error": "…"}`. The returned pointer is owned by the
/// caller, who must release it with [`huub_free`].
///
/// # Safety
/// `fzn_json` must point to a valid, NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn huub_init(fzn_json: *const c_char) -> *mut c_char {
	// SAFETY: forwarded to the caller's contract on `fzn_json`.
	unsafe { json_response(fzn_json, init) }
}

/// Dispatch a JSON command against the global facet session and return the
/// result as a JSON string.
///
/// The command is an object with a `"cmd"` field; see [`dispatch`] for the
/// recognised commands and their shapes. The returned pointer is owned by the
/// caller, who must release it with [`huub_free`].
///
/// # Safety
/// `cmd_json` must point to a valid, NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn huub_command(cmd_json: *const c_char) -> *mut c_char {
	// SAFETY: forwarded to the caller's contract on `cmd_json`.
	unsafe { json_response(cmd_json, dispatch) }
}

/// Free a C string previously returned by [`huub_init`] or [`huub_command`].
///
/// # Safety
/// `ptr` must be a pointer returned by one of those functions, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn huub_free(ptr: *mut c_char) {
	if !ptr.is_null() {
		// SAFETY: `ptr` was produced by `CString::into_raw` in `json_response`.
		drop(unsafe { CString::from_raw(ptr) });
	}
}

/// Read a C string input, run `build` over it, and return its JSON result as a
/// freshly allocated C string. The shared marshalling behind both exported
/// entry points.
///
/// # Safety
/// `input` must point to a valid, NUL-terminated UTF-8 C string.
unsafe fn json_response(input: *const c_char, build: impl FnOnce(&str) -> Json) -> *mut c_char {
	// SAFETY: the caller guarantees `input` is a valid NUL-terminated string.
	let input = unsafe { CStr::from_ptr(input) }
		.to_string_lossy()
		.into_owned();
	let out = build(&input).to_string();
	CString::new(out)
		.unwrap_or_else(|_| CString::new(r#"{"error":"nul byte in output"}"#).unwrap())
		.into_raw()
}

/// Parse a FlatZinc-JSON model, lower it, build the global session, and return
/// its initial state (plus `"ok": true`).
fn init(fzn_json: &str) -> Json {
	let fzn: FlatZinc<FznIdent> = match serde_json::from_str(fzn_json) {
		Ok(fzn) => fzn,
		Err(err) => return json!({ "error": format!("invalid FlatZinc JSON: {err}") }),
	};
	let (solver, meta): (Solver, FlatZincSolverMeta) = match fzn.lower().to_solver() {
		Ok(pair) => pair,
		Err(err) => return json!({ "error": err.to_string() }),
	};
	let FlatZincSolverMeta {
		facets,
		facet_chains,
		names,
		..
	} = meta;
	let candidates: Vec<Candidate> = facets
		.into_iter()
		.map(|f| Candidate {
			label: f.label,
			description: f.description,
			view: f.view,
		})
		.collect();
	let chains: Vec<Chain> = facet_chains
		.into_iter()
		.map(|c| Chain {
			label: c.label,
			description: c.description,
			q: c.q,
			lb: c.lb,
			ub: c.ub,
		})
		.collect();
	let wasm = WasmSession {
		inner: Session::new(solver, candidates, chains),
		fzn,
		names,
		witnesses: vec![None],
		another: 0,
	};
	let mut state = state_json(&wasm, 0);
	state["ok"] = json!(true);
	SESSION.with(|cell| *cell.borrow_mut() = Some(wasm));
	state
}

/// Dispatch a JSON command against the global session.
///
/// Recognised commands (`{"cmd": …}` with the listed extra fields):
/// - `list` with optional `"at": int` — the [`state`](state_json) after the
///   first `at` steps of the track (default: the whole track).
/// - `weights` with optional `"which": [index, …]` — both-polarity facet
///   weights, sorted most-restrictive first.
/// - `assert` with `"index": int` and optional `"value": bool` (default `true`)
///   — activate a facet; on success returns `{"ok", "removed", "state"}`.
/// - `assertChain` with `"label": string`, `"le": bool`, `"threshold": int` —
///   bound a chain's quantity; returns `{"ok", "removed", "state"}`.
/// - `drop` with `"step": int` — drop the activation at that track position;
///   returns `{"ok", "removed", "state"}` (`removed.reopened` lists the facets
///   it reopened).
/// - `truncate` with `"length": int` — drop all steps after the first `length`;
///   returns `{"ok", "state"}`.
/// - `withdraw` / `reset` — remove the last step / clear the track; returns
///   `{"ok", "state"}`.
/// - `solution` with optional `"at": int` and `"another": bool` — an example
///   solution after the first `at` steps (the same one each time it is asked
///   for, unless `another` asks for a different one).
/// - `redirections` with `"index": int`, `"value": bool` — the minimal sets of
///   active steps to drop so the literal becomes possible.
/// - `redirect` with `"drops": [step, …]`, `"index": int`, `"value": bool` —
///   drop those steps, then activate the literal; returns `{"ok", "state"}`.
fn dispatch(cmd_json: &str) -> Json {
	let cmd: Json = match serde_json::from_str(cmd_json) {
		Ok(cmd) => cmd,
		Err(err) => return json!({ "error": format!("invalid command JSON: {err}") }),
	};
	let name = cmd.get("cmd").and_then(Json::as_str).unwrap_or_default();
	SESSION.with(|cell| {
		let mut guard = cell.borrow_mut();
		let Some(session) = guard.as_mut() else {
			return json!({ "error": "no session; call init first" });
		};
		let result = run_command(session, name, &cmd);
		session.sync_witnesses();
		result
	})
}

/// Run one command of [`dispatch`] against the session.
fn run_command(session: &mut WasmSession, name: &str, cmd: &Json) -> Json {
	let end = session.inner.track().len();
	match name {
		"list" => match parse_at(session, cmd) {
			Ok(at) => state_json(session, at),
			Err(err) => json!({ "error": err }),
		},
		"weights" => match parse_indices(cmd) {
			Ok(which) => weights_json(session, &which),
			Err(err) => json!({ "error": err }),
		},
		"assert" => {
			let Some(index) = cmd.get("index").and_then(Json::as_u64) else {
				return json!({ "error": "assert requires an integer \"index\"" });
			};
			let value = cmd.get("value").and_then(Json::as_bool).unwrap_or(true);
			let result = session.inner.assert(index as usize, value);
			step_result(session, result)
		}
		"assertChain" => {
			let label = cmd.get("label").and_then(Json::as_str);
			let le = cmd.get("le").and_then(Json::as_bool);
			let threshold = cmd.get("threshold").and_then(Json::as_i64);
			let (Some(label), Some(le), Some(threshold)) = (label, le, threshold) else {
				return json!({
					"error": "assertChain requires \"label\" (string), \"le\" (bool), and \"threshold\" (int)"
				});
			};
			let result = session.inner.assert_chain(label, le, threshold);
			step_result(session, result)
		}
		"drop" => {
			let Some(step) = cmd.get("step").and_then(Json::as_u64) else {
				return json!({ "error": "drop requires an integer \"step\"" });
			};
			let result = session.inner.drop_step(step as usize);
			step_result(session, result)
		}
		"truncate" => {
			let Some(length) = cmd.get("length").and_then(Json::as_u64) else {
				return json!({ "error": "truncate requires an integer \"length\"" });
			};
			match session.inner.truncate(length as usize) {
				Ok(()) => json!({ "ok": true, "state": state_json(session, length as usize) }),
				Err(err) => json!({ "error": err }),
			}
		}
		"withdraw" => match session.inner.withdraw() {
			Ok(()) => json!({ "ok": true, "state": state_json(session, end - 1) }),
			Err(err) => json!({ "error": err }),
		},
		"reset" => {
			session.inner.reset();
			json!({ "ok": true, "state": state_json(session, 0) })
		}
		"solution" => match parse_at(session, cmd) {
			Ok(at) => {
				let another = cmd.get("another").and_then(Json::as_bool).unwrap_or(false);
				solution_json(session, at, another)
			}
			Err(err) => json!({ "error": err }),
		},
		"redirections" => match parse_literal(cmd) {
			Ok((index, value)) => redirections_json(session, index, value),
			Err(err) => json!({ "error": err }),
		},
		"redirect" => {
			let (index, value) = match parse_literal(cmd) {
				Ok(literal) => literal,
				Err(err) => return json!({ "error": err }),
			};
			let drops: Option<Vec<usize>> = cmd
				.get("drops")
				.and_then(Json::as_array)
				.and_then(|a| a.iter().map(|v| v.as_u64().map(|i| i as usize)).collect());
			let Some(drops) = drops else {
				return json!({ "error": "redirect requires \"drops\": an array of track steps" });
			};
			match session.inner.redirect(&drops, index, value) {
				Ok(()) => {
					let end = session.inner.track().len();
					json!({ "ok": true, "state": state_json(session, end) })
				}
				Err(err) => json!({ "error": err }),
			}
		}
		other => json!({ "error": format!("unknown command \"{other}\"") }),
	}
}

/// The response to a step that extends the track: on success, what the step
/// changed and the new state.
fn step_result(session: &WasmSession, result: Result<(), String>) -> Json {
	match result {
		Ok(()) => {
			let end = session.inner.track().len();
			json!({
				"ok": true,
				"removed": changes_json(session, end - 1),
				"state": state_json(session, end),
			})
		}
		Err(err) => json!({ "error": err }),
	}
}

/// Read the optional `"at"` track position of a command: the number of steps
/// of the track it concerns, defaulting to the whole track.
fn parse_at(session: &WasmSession, cmd: &Json) -> Result<usize, String> {
	let len = session.inner.track().len();
	match cmd.get("at") {
		None | Some(Json::Null) => Ok(len),
		Some(v) => {
			let at =
				v.as_u64()
					.ok_or_else(|| "\"at\" must be a non-negative integer".to_owned())? as usize;
			if at > len {
				Err(format!("the track has only {len} steps"))
			} else {
				Ok(at)
			}
		}
	}
}

/// Read the `"index"` and `"value"` of a command naming a candidate literal.
fn parse_literal(cmd: &Json) -> Result<(usize, bool), String> {
	let index = cmd
		.get("index")
		.and_then(Json::as_u64)
		.ok_or_else(|| "an integer \"index\" is required".to_owned())?;
	let value = cmd
		.get("value")
		.and_then(Json::as_bool)
		.ok_or_else(|| "a Boolean \"value\" is required".to_owned())?;
	Ok((index as usize, value))
}

/// Read an optional `"which": [index, …]` array of candidate indices from a
/// command, defaulting to an empty list. Rejects non-array or non-integer
/// entries.
fn parse_indices(cmd: &Json) -> Result<Vec<usize>, String> {
	let Some(which) = cmd.get("which") else {
		return Ok(Vec::new());
	};
	let array = which
		.as_array()
		.ok_or_else(|| "\"which\" must be an array of candidate indices".to_owned())?;
	array
		.iter()
		.map(|v| {
			v.as_u64()
				.map(|i| i as usize)
				.ok_or_else(|| "\"which\" entries must be non-negative integers".to_owned())
		})
		.collect()
}

/// The classification after the first `at` steps of the track, as a JSON
/// object: the facets, the candidates forced or undetermined (with their
/// class), and the chains' ranges and facet bands. It also describes the whole
/// track (`"track"`, see [`track_json`]), its `"length"`, and the point `"at"`
/// the classification belongs to.
fn state_json(session: &WasmSession, at: usize) -> Json {
	let report = session.inner.report_at(at);
	let candidates = session.inner.candidates();
	let facets: Vec<Json> = report
		.facets
		.iter()
		.map(|&i| {
			json!({ "index": i, "label": candidates[i].label, "description": candidates[i].description })
		})
		.collect();
	// Every non-facet candidate, paired with why it is not a facet.
	let forced: Vec<Json> = report
		.classes
		.iter()
		.filter(|&&(_, class)| class != Class::Facet)
		.map(|&(i, class)| {
			json!({ "index": i, "label": candidates[i].label, "description": candidates[i].description, "class": class_name(class) })
		})
		.collect();
	let chains: Vec<Json> = session
		.inner
		.chains()
		.iter()
		.enumerate()
		.map(|(c, def)| {
			let report = &session.inner.chain_reports_at(at)[c];
			json!({
				"label": def.label,
				"description": def.description,
				"feasible": report.feasible,
				"interrupted": report.interrupted,
				"range": report.range.map(|(lo, hi)| [lo, hi]),
				"band": report.band.map(|(lo, hi)| [lo, hi]),
				// The quantity is pinned to one value: a feasible chain with a known
				// range but no facet band.
				"determined": report.feasible
					&& !report.interrupted
					&& report.range.is_some()
					&& report.band.is_none(),
			})
		})
		.collect();
	json!({
		"feasible": report.feasible,
		"candidates": candidates.len(),
		"facets": facets,
		"forced": forced,
		"chains": chains,
		"at": at,
		"length": session.inner.track().len(),
		"track": track_json(session),
	})
}

/// A candidate as JSON: its index, label and description.
fn candidate_json(session: &WasmSession, index: usize) -> Json {
	let c = &session.inner.candidates()[index];
	json!({ "index": index, "label": c.label, "description": c.description })
}

/// An activation as JSON: a facet with its value, or a bound on a chain.
fn entry_json(session: &WasmSession, entry: StackEntry) -> Json {
	match entry {
		StackEntry::Facet { index, value } => {
			let mut e = candidate_json(session, index);
			e["kind"] = json!("activate");
			e["value"] = json!(value);
			e
		}
		StackEntry::ChainBound {
			chain,
			le,
			threshold,
			..
		} => {
			let c = &session.inner.chains()[chain];
			json!({
				"kind": "bound",
				"chain": c.label,
				"description": c.description,
				"le": le,
				"threshold": threshold,
			})
		}
	}
}

/// The whole track as JSON, one object per step in order. Every step has its
/// position (`"step"`), its `"kind"` (`activate`, `bound` or `drop`) and what
/// it changed (`"changes"`, see [`changes_json`]). An activation also says
/// whether it is still `"active"` at the end of the track and, if not, which
/// later step dropped it (`"droppedBy"`); a drop names the activation it
/// dropped (`"target"`, the step) and describes it (`"of"`).
fn track_json(session: &WasmSession) -> Json {
	let track = session.inner.track();
	let active = session.inner.active_steps(track.len());
	let steps: Vec<Json> = track
		.iter()
		.enumerate()
		.map(|(k, step)| {
			let mut e = match *step {
				TrackStep::Activate(entry) => {
					let mut e = entry_json(session, entry);
					e["active"] = json!(active.contains(&k));
					e["droppedBy"] = json!(
						track
							.iter()
							.position(|s| matches!(s, TrackStep::Drop { step } if *step == k))
					);
					e
				}
				TrackStep::Drop { step: target } => {
					let TrackStep::Activate(entry) = track[target] else {
						unreachable!("a drop always targets an activation")
					};
					json!({ "kind": "drop", "target": target, "of": entry_json(session, entry) })
				}
			};
			e["step"] = json!(k);
			e["changes"] = changes_json(session, k);
			e
		})
		.collect();
	Json::Array(steps)
}

/// What track step `step` changed, as JSON: the facets it removed, grouped by
/// why each one left the set, and the facets it reopened (only a drop can).
fn changes_json(session: &WasmSession, step: usize) -> Json {
	let group = |indices: &[usize]| -> Vec<Json> {
		indices
			.iter()
			.map(|&i| candidate_json(session, i))
			.collect()
	};
	let RemovalBreakdown {
		cautious,
		non_brave,
		undetermined,
		reopened,
	} = session.inner.step_changes(step);
	json!({
		"cautious": group(&cautious),
		"nonBrave": group(&non_brave),
		"undetermined": group(&undetermined),
		"reopened": group(&reopened),
	})
}

/// The redirections for a literal, as JSON: `"options"` lists each minimal set
/// of active steps to drop (their positions in `"drops"`, and the activations
/// as `"steps"`). `"possible"` is true when nothing needs dropping, and
/// `"impossible"` when the model rules the literal out whatever is dropped.
fn redirections_json(session: &mut WasmSession, index: usize, value: bool) -> Json {
	let sets = match session.inner.redirections(index, value) {
		Ok(sets) => sets,
		Err(err) => return json!({ "error": err }),
	};
	let track = session.inner.track();
	let options: Vec<Json> = sets
		.iter()
		.map(|drops| {
			let steps: Vec<Json> = drops
				.iter()
				.map(|&k| {
					let TrackStep::Activate(entry) = track[k] else {
						unreachable!("only activations are dropped")
					};
					let mut e = entry_json(session, entry);
					e["step"] = json!(k);
					e
				})
				.collect();
			json!({ "drops": drops, "steps": steps })
		})
		.collect();
	json!({
		"options": options,
		"possible": sets.len() == 1 && sets[0].is_empty(),
		"impossible": sets.is_empty(),
	})
}

/// Weigh the facets in `which` (or every current facet when empty) in both
/// polarities and return them sorted most-restrictive first. Validates that
/// each requested index is a current facet, mirroring the CLI's error messages.
fn weights_json(session: &mut WasmSession, which: &[usize]) -> Json {
	if !session.inner.current().feasible {
		return json!({ "error": "the model is infeasible under the current assumptions" });
	}
	for &index in which {
		if index >= session.inner.candidates().len() {
			return json!({ "error": format!("no candidate with index {index}") });
		}
		if !session.inner.current().facets.contains(&index) {
			let label = &session.inner.candidates()[index].label;
			return json!({ "error": format!("candidate [{index}] {label} is not a current facet") });
		}
	}
	let mut weights = session.inner.weigh(which);
	// Most restrictive first, ranked by the true-polarity weight; ties fall back
	// to candidate order so the output is reproducible (matching the CLI).
	weights.sort_by(|&(ai, at, _), &(bi, bt, _)| {
		weight_rank(bt).cmp(&weight_rank(at)).then(ai.cmp(&bi))
	});
	let candidates = session.inner.candidates();
	let facets: Vec<Json> = weights
		.iter()
		.map(|&(index, assert_true, assert_false)| {
			json!({
				"index": index,
				"label": candidates[index].label,
				"description": candidates[index].description,
				"true": weight_json(assert_true),
				"false": weight_json(assert_false),
			})
		})
		.collect();
	json!({ "facets": facets })
}

/// The example solution after the first `at` steps of the track.
///
/// The example is cached per point of the track, so asking again (e.g. after
/// rolling back) returns the same one. With `another`, a different example is
/// found instead and replaces the cached one: it differs in the value of an
/// open facet (or, if there is none, of a chain quantity), flipping a different
/// one on each request. If no example differs in any of them, the cached one is
/// returned with `"noOther": true`.
fn solution_json(session: &mut WasmSession, at: usize, another: bool) -> Json {
	let cached = session.witnesses.get(at).cloned().flatten();
	if !another {
		if let Some(cached) = cached {
			return cached;
		}
		let witness = solve_witness(session, at, &[]);
		if witness["feasible"] == json!(true) {
			session.witnesses[at] = Some(witness.clone());
		}
		return witness;
	}
	let shown = match cached {
		Some(shown) => shown,
		None => solve_witness(session, at, &[]),
	};
	let Some(flip) = different_example_literal(session, at, &shown) else {
		let mut same = shown;
		same["noOther"] = json!(true);
		return same;
	};
	let witness = solve_witness(session, at, &[flip]);
	if witness["feasible"] == json!(true) {
		session.witnesses[at] = Some(witness.clone());
		witness
	} else {
		let mut same = shown;
		same["noOther"] = json!(true);
		same
	}
}

/// A literal that rules out the example `shown` after `at` steps while keeping
/// the state: the opposite value of one open facet, rotating through them on
/// each request, or failing that a bound moving one chain quantity away from
/// its value. `None` if the state has neither.
fn different_example_literal(
	session: &mut WasmSession,
	at: usize,
	shown: &Json,
) -> Option<huub::solver::View<bool>> {
	let facets = session.inner.report_at(at).facets.clone();
	if !facets.is_empty() {
		let index = facets[session.another % facets.len()];
		session.another += 1;
		let value = shown["facetValues"][index].as_bool()?;
		let view = session.inner.candidates()[index].view;
		return Some(if value { !view } else { view });
	}
	let chains: Vec<Option<(i64, i64)>> = session
		.inner
		.chain_reports_at(at)
		.iter()
		.map(|r| if r.band.is_some() { r.range } else { None })
		.collect();
	for (c, range) in chains.into_iter().enumerate() {
		let (Some((lo, hi)), Some(value)) = (range, shown["chainValues"][c].as_i64()) else {
			continue;
		};
		if value > lo {
			return Some(session.inner.chain_bound_literal(c, true, value - 1));
		}
		if value < hi {
			return Some(session.inner.chain_bound_literal(c, false, value + 1));
		}
	}
	None
}

/// Solve for an example solution after the first `at` steps of the track,
/// additionally assuming `extra`, as JSON: an object mapping each output
/// variable or array to its value(s). Returns `{"feasible": false}` when
/// unsatisfiable or `{"error": …}` when interrupted.
///
/// Alongside the outputs, `"facetValues"` gives the value of every candidate in
/// the solution (in candidate order) and `"chainValues"` the value of every
/// chain's quantity (in chain order), so a front-end can show which way the
/// solution resolves each open facet.
fn solve_witness(session: &mut WasmSession, at: usize, extra: &[huub::solver::View<bool>]) -> Json {
	// Copy the views to evaluate out of the session, so the solution callback
	// can read them while the solver is borrowed mutably for the solve.
	let candidate_views: Vec<_> = session.inner.candidates().iter().map(|c| c.view).collect();
	let chain_views: Vec<_> = session.inner.chains().iter().map(|c| c.q).collect();
	let mut facet_values: Vec<bool> = Vec::new();
	let mut chain_values: Vec<i64> = Vec::new();
	// Borrow the rendering context out of the session so the solution callback
	// can hold it while the solver is borrowed mutably for the solve.
	let fzn = &session.fzn;
	let names = &session.names;
	let mut outputs = serde_json::Map::new();
	// Also render the solution as a standard FlatZinc solution stream
	// (`name = value;` lines terminated by `----------`), so a frontend can feed
	// it to MiniZinc's `solns2out` (`--ozn-file`) to render the model's output
	// items and `ide/vis.mzn` visualisations. Mirrors huub-cli's `SolutionWrap`.
	let mut fzn_text = String::new();
	let status = session.inner.solve_at(at, extra, |sol| {
		facet_values = candidate_views.iter().map(|v| v.val(sol)).collect();
		chain_values = chain_views.iter().map(|q| q.val(sol)).collect();
		for named in &fzn.output {
			match named {
				NamedRef::Variable(var) => {
					let value = names[&var.cloned_key()].val(sol);
					fzn_text.push_str(&format!("{} = {};\n", var.name, value));
					let _ = outputs.insert(var.name.clone(), value_to_json(value));
				}
				NamedRef::Array(arr) => {
					let values: Vec<Json> = arr
						.contents
						.iter()
						.map(|lit| literal_to_json(lit, names, sol))
						.collect();
					let _ = outputs.insert(arr.name.clone(), Json::Array(values));
					let rendered: Vec<String> = arr
						.contents
						.iter()
						.map(|lit| literal_to_fzn(lit, names, sol))
						.collect();
					fzn_text.push_str(&format!("{} = [{}];\n", arr.name, rendered.join(",")));
				}
			}
		}
		fzn_text.push_str("----------\n");
	});
	match status {
		Status::Satisfied => json!({
			"feasible": true,
			"outputs": outputs,
			"fzn": fzn_text,
			"facetValues": facet_values,
			"chainValues": chain_values,
		}),
		Status::Unsatisfiable => {
			json!({ "feasible": false, "error": "no solution under the current assumptions" })
		}
		Status::Unknown | Status::Complete => {
			json!({ "error": "the solution search was interrupted" })
		}
	}
}

/// Convert a solver [`Value`] to its JSON form.
fn value_to_json(value: Value) -> Json {
	match value {
		Value::Bool(b) => json!(b),
		Value::Int(i) => json!(i),
	}
}

/// Convert a FlatZinc output literal to its JSON value, resolving a variable
/// against the solution. Constants pass through; the rarer set and string
/// literals (which the demo's numeric outputs never produce) are rendered as
/// strings.
fn literal_to_json(lit: &Literal<FznIdent>, names: &Names, sol: Solution<'_>) -> Json {
	match lit {
		Literal::Int(i) => json!(i),
		Literal::Float(f) => json!(f),
		Literal::Bool(b) => json!(b),
		Literal::Variable(var) => value_to_json(names[&var.cloned_key()].val(sol)),
		Literal::IntSet(is) => json!(
			is.into_iter()
				.map(|r| format!("{}..{}", r.start(), r.end()))
				.collect::<Vec<_>>()
				.join(" union ")
		),
		Literal::FloatSet(fs) => json!(
			fs.into_iter()
				.map(|r| format!("{}..{}", r.start(), r.end()))
				.collect::<Vec<_>>()
				.join(" union ")
		),
		Literal::String(s) => json!(s),
	}
}

/// Render a FlatZinc output literal as FlatZinc solution-stream text, resolving
/// a variable against the solution. Mirrors huub-cli's
/// `SolutionWrap::print_lit`.
fn literal_to_fzn(lit: &Literal<FznIdent>, names: &Names, sol: Solution<'_>) -> String {
	match lit {
		Literal::Int(i) => format!("{i}"),
		Literal::Float(f) => format!("{f}"),
		Literal::Bool(b) => format!("{b}"),
		Literal::Variable(var) => format!("{}", names[&var.cloned_key()].val(sol)),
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

/// Render a [`Weight`] as JSON: its number, or `null` when unknown.
fn weight_json(weight: Weight) -> Json {
	match weight {
		Weight::Exact(removed) => json!(removed),
		Weight::Unknown => Json::Null,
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

/// The JSON name of a candidate [`Class`].
fn class_name(class: Class) -> &'static str {
	match class {
		Class::Facet => "Facet",
		Class::ForcedTrue => "ForcedTrue",
		Class::ForcedFalse => "ForcedFalse",
		Class::Undetermined => "Undetermined",
	}
}

#[cfg(test)]
mod tests {
	use serde_json::{Value as Json, json};

	use super::{dispatch, init};

	/// Initialise the global session over the VRP fixture (the same instance
	/// the `examples/vrp-facets` demo and the native `huub facet` transcripts
	/// use).
	fn init_vrp() -> Json {
		init(include_str!("../tests/vrp.fzn.json"))
	}

	/// The labels in a `facets`/`forced` array, in order.
	fn labels(array: &Json) -> Vec<String> {
		array
			.as_array()
			.unwrap()
			.iter()
			.map(|e| e["label"].as_str().unwrap().to_owned())
			.collect()
	}

	#[test]
	fn init_classifies_the_vrp_facets() {
		let state = init_vrp();
		assert_eq!(state["ok"], json!(true));
		assert_eq!(state["feasible"], json!(true));
		assert_eq!(state["candidates"], json!(8));
		// The seven facets match the native `huub facet --list` transcript.
		assert_eq!(
			labels(&state["facets"]),
			[
				"use_v3",
				"same_14",
				"same_36",
				"heavy_by_v1",
				"cross_16",
				"early_5",
				"first_2"
			]
		);
		// The author-supplied descriptions cross the C-ABI alongside the labels.
		let facets = state["facets"].as_array().unwrap();
		let use_v3 = facets.iter().find(|f| f["label"] == "use_v3").unwrap();
		assert_eq!(use_v3["description"], json!("the small van is used at all"));
		// `same_25` is forced true (the synchronisation makes it cautious), and its
		// description rides along on the forced entry too.
		let forced = &state["forced"];
		assert!(forced.as_array().unwrap().iter().any(|e| {
			e["label"] == json!("same_25")
				&& e["class"] == json!("ForcedTrue")
				&& e["description"] == json!("the parcel's two ends share a van")
		}));
		// The two chains and their bands.
		let chains = state["chains"].as_array().unwrap();
		let dist = chains
			.iter()
			.find(|c| c["label"] == "total_distance")
			.unwrap();
		assert_eq!(dist["range"], json!([42, 84]));
		assert_eq!(dist["band"], json!([42, 83]));
		assert_eq!(
			dist["description"],
			json!("total Manhattan travel distance")
		);
		let veh = chains
			.iter()
			.find(|c| c["label"] == "vehicles_used")
			.unwrap();
		assert_eq!(veh["range"], json!([2, 3]));
	}

	#[test]
	fn weights_match_the_native_transcript() {
		let _ = init_vrp();
		let weights = dispatch(r#"{"cmd":"weights"}"#);
		let facets = weights["facets"].as_array().unwrap();
		// `same_36` is the dominant knob (3 true / 1 false) and heads the sorted
		// list; `cross_16` is asymmetric (1 true / 3 false).
		assert_eq!(facets[0]["label"], json!("same_36"));
		assert_eq!(facets[0]["true"], json!(3));
		assert_eq!(facets[0]["false"], json!(1));
		let cross = facets.iter().find(|f| f["label"] == "cross_16").unwrap();
		assert_eq!(cross["true"], json!(1));
		assert_eq!(cross["false"], json!(3));
	}

	#[test]
	fn asserting_same_36_cascades() {
		let _ = init_vrp();
		// `same_36` is candidate [2]; asserting it forces heavy_by_v1 and cross_16.
		let result = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		assert_eq!(result["ok"], json!(true));
		assert_eq!(
			labels(&result["removed"]["cautious"]),
			["same_36", "heavy_by_v1", "cross_16"]
		);
		// Four facets remain, and the distance band tightens to [42, 61].
		assert_eq!(result["state"]["facets"].as_array().unwrap().len(), 4);
		let chains = result["state"]["chains"].as_array().unwrap();
		let dist = chains
			.iter()
			.find(|c| c["label"] == "total_distance")
			.unwrap();
		assert_eq!(dist["band"], json!([42, 61]));
	}

	#[test]
	fn asserting_a_non_facet_is_rejected() {
		let _ = init_vrp();
		// Collapse the set, then any further assertion is refused with the CLI's
		// error message.
		let _ = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		let result = dispatch(r#"{"cmd":"assert","index":4,"value":true}"#);
		assert!(
			result["error"]
				.as_str()
				.unwrap()
				.contains("is not a current facet"),
			"{result}"
		);
	}

	#[test]
	fn chain_bound_then_solution() {
		let _ = init_vrp();
		let result =
			dispatch(r#"{"cmd":"assertChain","label":"total_distance","le":true,"threshold":46}"#);
		assert_eq!(result["ok"], json!(true));
		let chains = result["state"]["chains"].as_array().unwrap();
		let dist = chains
			.iter()
			.find(|c| c["label"] == "total_distance")
			.unwrap();
		assert_eq!(dist["band"], json!([42, 45]));
		// Demanding a cheap plan determines the fleet size to two vans.
		let veh = chains
			.iter()
			.find(|c| c["label"] == "vehicles_used")
			.unwrap();
		assert_eq!(veh["determined"], json!(true));

		// A concrete plan honours the bound: the solver returns the decision
		// arrays for the map.
		let solution = dispatch(r#"{"cmd":"solution"}"#);
		assert_eq!(solution["feasible"], json!(true));
		let outputs = &solution["outputs"];
		for key in ["succ", "veh", "arr", "load"] {
			assert!(outputs[key].is_array(), "missing {key}: {solution}");
		}
		// Nine tour nodes (six customers + three depot copies).
		assert_eq!(outputs["succ"].as_array().unwrap().len(), 9);
		assert_eq!(outputs["veh"].as_array().unwrap().len(), 9);

		// The FlatZinc solution stream (for solns2out rendering) carries every
		// output variable/array and ends with the FlatZinc separator.
		let fzn = solution["fzn"].as_str().unwrap();
		for key in ["succ", "veh", "arr", "load"] {
			assert!(
				fzn.contains(&format!("{key} = [")),
				"missing {key} in: {fzn}"
			);
		}
		assert!(fzn.trim_end().ends_with("----------"), "{fzn}");
	}

	#[test]
	fn solution_reports_facet_and_chain_values() {
		let state = init_vrp();
		let candidates = state["candidates"].as_u64().unwrap() as usize;
		let _ = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		let state = dispatch(r#"{"cmd":"list"}"#);
		let solution = dispatch(r#"{"cmd":"solution"}"#);
		let values = solution["facetValues"].as_array().unwrap();
		assert_eq!(values.len(), candidates, "{solution}");
		// The witness satisfies the asserted facet and every forced candidate.
		assert_eq!(values[2], json!(true));
		for forced in state["forced"].as_array().unwrap() {
			let index = forced["index"].as_u64().unwrap() as usize;
			match forced["class"].as_str().unwrap() {
				"ForcedTrue" => assert_eq!(values[index], json!(true), "{forced}"),
				"ForcedFalse" => assert_eq!(values[index], json!(false), "{forced}"),
				_ => {}
			}
		}
		// Each chain's quantity lies within its reachable range.
		let chains = state["chains"].as_array().unwrap();
		let chain_values = solution["chainValues"].as_array().unwrap();
		assert_eq!(chain_values.len(), chains.len());
		for (chain, value) in chains.iter().zip(chain_values) {
			let range = chain["range"].as_array().unwrap();
			let v = value.as_i64().unwrap();
			assert!(
				range[0].as_i64().unwrap() <= v && v <= range[1].as_i64().unwrap(),
				"{chain} {v}"
			);
		}
	}

	/// The index of the candidate with this label in a state.
	fn index_of(state: &Json, label: &str) -> u64 {
		state["facets"]
			.as_array()
			.unwrap()
			.iter()
			.chain(state["forced"].as_array().unwrap())
			.find(|e| e["label"] == label)
			.unwrap()["index"]
			.as_u64()
			.unwrap()
	}

	#[test]
	fn dropping_an_earlier_step_appends_to_the_track() {
		let _ = init_vrp();
		let first = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		let next = first["state"]["facets"][0]["index"].as_u64().unwrap();
		let _ = dispatch(&format!(
			r#"{{"cmd":"assert","index":{next},"value":true}}"#
		));
		let dropped = dispatch(r#"{"cmd":"drop","step":0}"#);
		assert_eq!(dropped["ok"], json!(true), "{dropped}");
		let track = dropped["state"]["track"].as_array().unwrap();
		assert_eq!(track.len(), 3);
		assert_eq!(track[0]["active"], json!(false));
		assert_eq!(track[0]["droppedBy"], json!(2));
		assert_eq!(track[1]["active"], json!(true));
		assert_eq!(track[2]["kind"], json!("drop"));
		assert_eq!(track[2]["target"], json!(0));
		assert_eq!(track[2]["of"]["label"], json!("same_36"));
		assert!(!labels(&track[2]["changes"]["reopened"]).is_empty());
		// The earlier points of the track can still be inspected.
		let at1 = dispatch(r#"{"cmd":"list","at":1}"#);
		assert_eq!(at1["facets"], first["state"]["facets"]);
		assert_eq!(at1["at"], json!(1));
		assert_eq!(at1["length"], json!(3));
		// Truncating drops all later steps.
		let truncated = dispatch(r#"{"cmd":"truncate","length":1}"#);
		assert_eq!(truncated["state"]["length"], json!(1));
		assert_eq!(truncated["state"]["facets"], first["state"]["facets"]);
	}

	#[test]
	fn redirection_drops_the_blocking_step() {
		let _ = init_vrp();
		let first = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		// same_36 forced cross_16 true; wanting it false needs a redirection.
		let cross = index_of(&first["state"], "cross_16");
		let options = dispatch(&format!(
			r#"{{"cmd":"redirections","index":{cross},"value":false}}"#
		));
		assert_eq!(options["impossible"], json!(false), "{options}");
		assert_eq!(options["options"][0]["drops"], json!([0]));
		assert_eq!(options["options"][0]["steps"][0]["label"], json!("same_36"));
		let result = dispatch(&format!(
			r#"{{"cmd":"redirect","drops":[0],"index":{cross},"value":false}}"#
		));
		assert_eq!(result["ok"], json!(true), "{result}");
		let track = result["state"]["track"].as_array().unwrap();
		assert_eq!(track.len(), 3);
		assert_eq!(track[1]["kind"], json!("drop"));
		assert_eq!(track[2]["label"], json!("cross_16"));
		assert_eq!(track[2]["value"], json!(false));
	}

	#[test]
	fn example_solutions_are_cached_per_point_and_can_be_varied() {
		let _ = init_vrp();
		let initial = dispatch(r#"{"cmd":"solution"}"#);
		assert_eq!(dispatch(r#"{"cmd":"solution"}"#), initial);
		let other = dispatch(r#"{"cmd":"solution","another":true}"#);
		assert_eq!(other["feasible"], json!(true), "{other}");
		assert_ne!(other["facetValues"], initial["facetValues"]);
		// The new example replaces the cached one at this point.
		assert_eq!(dispatch(r#"{"cmd":"solution"}"#), other);
		// After a step, the empty track's example is still the one shown there.
		let _ = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		assert_eq!(dispatch(r#"{"cmd":"solution","at":0}"#), other);
	}

	#[test]
	fn withdraw_and_reset_restore_the_state() {
		let _ = init_vrp();
		let _ = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		let withdrawn = dispatch(r#"{"cmd":"withdraw"}"#);
		assert_eq!(
			withdrawn["state"]["facets"].as_array().unwrap().len(),
			7,
			"{withdrawn}"
		);
		let _ = dispatch(r#"{"cmd":"assert","index":2,"value":true}"#);
		let reset = dispatch(r#"{"cmd":"reset"}"#);
		assert_eq!(reset["state"]["facets"].as_array().unwrap().len(), 7);
	}

	#[test]
	fn command_before_init_errors() {
		// A pristine thread has no session; the first command must say so. (This
		// test relies on running before any init on its own thread.)
		let result = dispatch(r#"{"cmd":"list"}"#);
		assert!(result["error"].as_str().unwrap().contains("no session"));
	}
}
