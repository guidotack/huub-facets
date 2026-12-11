// Main-thread client for the huub facet worker (the engine that classifies
// facets and re-solves under the assumption stack). Mirrors web/lib/huub-client.js,
// but loads the worker as a *classic* worker from the static `public/huub/`
// directory (it uses importScripts to pull in the emscripten UMD loader, which a
// bundled module worker cannot do).
//
// Protocol: post { id, method, args }; receive { id, ok, result } | { id, ok:false, error }.
// `result` is the engine's JSON verbatim, including in-band { error } objects.

// The build ID makes every build load its own worker (and, through the worker,
// its own engine) rather than one a browser cached from an earlier build.
const WORKER_URL = `${import.meta.env.BASE_URL}huub/worker.js?v=${__BUILD_ID__}`;

export class HuubClient {
    constructor() {
        this.worker = new Worker(WORKER_URL); // classic worker (default type)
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
            const err = new Error(e.message || 'huub worker error');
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
        return this.#call('init', [fzn]);
    }

    /** Classification after the first `at` steps of the track (default: all). -> state */
    list(at = null) {
        return this.#call('list', [at]);
    }

    /** Both-polarity weights, optionally for a subset of facet indices. -> { facets } */
    weights(which) {
        return this.#call('weights', [which]);
    }

    /** Assert a facet by candidate index. -> { ok, removed, state } | { error } */
    assert(index, value = true) {
        return this.#call('assert', [index, value]);
    }

    /** Bound a chain quantity (le: true = "<=", false = ">="). -> { ok, removed, state } | { error } */
    assertChain(label, le, threshold) {
        return this.#call('assertChain', [label, le, threshold]);
    }

    /** Drop the activation at track position `step` (appends a drop step). -> { ok, removed, state } | { error } */
    drop(step) {
        return this.#call('drop', [step]);
    }

    /** Drop all steps after the first `length`. -> { ok, state } | { error } */
    truncate(length) {
        return this.#call('truncate', [length]);
    }

    /** Minimal sets of active steps to drop so that candidate `index` can be `value`. -> { options, possible, impossible } */
    redirections(index, value) {
        return this.#call('redirections', [index, value]);
    }

    /** Drop the steps in `drops`, then activate candidate `index` to `value`. -> { ok, state } | { error } */
    redirect(drops, index, value) {
        return this.#call('redirect', [drops, index, value]);
    }

    /** Undo the last assertion. -> { ok, state } | { error } */
    withdraw() {
        return this.#call('withdraw', []);
    }

    /** Clear the whole assumption stack. -> { ok, state } */
    reset() {
        return this.#call('reset', []);
    }

    /**
     * An example solution after the first `at` steps of the track (default: all),
     * or a different one if `another`. -> { feasible, outputs, fzn, facetValues, chainValues, noOther? } | { error }
     */
    solution(at = null, another = false) {
        return this.#call('solution', [at, another]);
    }
}
