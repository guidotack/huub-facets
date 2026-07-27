// Main-thread client for the huub facet worker (the engine that classifies
// facets and re-solves under the assumption stack). Mirrors web/lib/huub-client.js,
// but loads the worker as a *classic* worker from the static `public/huub/`
// directory (it uses importScripts to pull in the emscripten UMD loader, which a
// bundled module worker cannot do).
//
// Protocol: post { id, method, args }; receive { id, ok, result } | { id, ok:false, error }.
// `result` is the engine's JSON verbatim, including in-band { error } objects.

const WORKER_URL = `${import.meta.env.BASE_URL}huub/worker.js`;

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

    /** Current classification. -> state */
    list() {
        return this.#call('list', []);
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

    /** Undo the last assertion. -> { ok, state } | { error } */
    withdraw() {
        return this.#call('withdraw', []);
    }

    /** Clear the whole assumption stack. -> { ok, state } */
    reset() {
        return this.#call('reset', []);
    }

    /** A representative solution under the current stack. -> { feasible, outputs, fzn } | { error } */
    solution() {
        return this.#call('solution', []);
    }
}
