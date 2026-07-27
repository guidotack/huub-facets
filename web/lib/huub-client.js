// Main-thread client for the facet worker.
//
// Wraps the worker's { id, method, args } message protocol into async methods
// (one Promise per request, keyed by id). The methods mirror the huub-wasm JSON
// API one-for-one; each resolves with the engine's result object verbatim. A
// successful mutating command returns { ok: true, removed?, state }, while an
// engine-level failure (e.g. asserting a non-facet) comes back as an in-band
// { error } object — callers inspect `.error`. Only worker/infrastructure
// failures reject the Promise.

export class HuubClient {
  constructor() {
    // A classic worker (see worker.js for why it must not be a module worker).
    this.worker = new Worker(new URL("../worker.js", import.meta.url));
    this.pending = new Map();
    this.nextId = 1;

    this.worker.onmessage = (e) => {
      const { id, ok, result, error } = e.data;
      const p = this.pending.get(id);
      if (!p) return;
      this.pending.delete(id);
      if (ok) p.resolve(result);
      else p.reject(new Error(error));
    };

    this.worker.onerror = (e) => {
      // A worker-level failure fails every outstanding call.
      const err = new Error(e.message || "worker error");
      for (const p of this.pending.values()) p.reject(err);
      this.pending.clear();
    };
  }

  #call(method, args) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.worker.postMessage({ id, method, args });
    });
  }

  /** Load a FlatZinc-JSON model. -> { ok, feasible, candidates, facets, forced, chains } */
  init(fzn) {
    return this.#call("init", [fzn]);
  }

  /** Current classification. -> state */
  list() {
    return this.#call("list", []);
  }

  /** Both-polarity weights, optionally for a subset of facet indices. -> { facets } */
  weights(which) {
    return this.#call("weights", [which]);
  }

  /** Assert a facet by candidate index. -> { ok, removed, state } | { error } */
  assert(index, value = true) {
    return this.#call("assert", [index, value]);
  }

  /** Bound a chain quantity (le: true = "<=", false = ">="). -> { ok, removed, state } | { error } */
  assertChain(label, le, threshold) {
    return this.#call("assertChain", [label, le, threshold]);
  }

  /** Undo the last assertion. -> { ok, state } | { error } */
  withdraw() {
    return this.#call("withdraw", []);
  }

  /** Clear the whole assumption stack. -> { ok, state } */
  reset() {
    return this.#call("reset", []);
  }

  /** A representative solution under the current stack. -> { feasible, outputs } | { error } */
  solution() {
    return this.#call("solution", []);
  }
}
