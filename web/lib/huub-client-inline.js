// Main-thread HuubClient for the standalone single-file build.
//
// Same interface as lib/huub-client.js (the worker-backed client), but it drives
// the Emscripten module directly on the main thread — no Web Worker, because
// classic/blob workers are unreliable from a file:// page. The instances are tiny
// so the (synchronous) engine calls don't block the UI noticeably. The global
// `createHuub` factory is provided by the inlined single-file engine.

export class HuubClient {
  constructor() {
    this._M = null;
    this._ready = createHuub().then((M) => {
      this._M = M;
    });
  }

  // Copy a JSON string into the wasm heap, call the exported C function, read the
  // JSON result back, and free both buffers (mirrors the worker's marshalling).
  _call(M, rawFn, input) {
    const ptrIn = M.stringToNewUTF8(input);
    const ptrOut = rawFn(ptrIn);
    const out = M.UTF8ToString(ptrOut);
    M._free(ptrIn);
    M._huub_free(ptrOut);
    return JSON.parse(out);
  }

  async _command(obj) {
    await this._ready;
    return this._call(this._M, this._M._huub_command, JSON.stringify(obj));
  }

  async init(fzn) {
    await this._ready;
    return this._call(this._M, this._M._huub_init, fzn);
  }

  list() {
    return this._command({ cmd: "list" });
  }
  weights(which) {
    return this._command(which ? { cmd: "weights", which } : { cmd: "weights" });
  }
  assert(index, value = true) {
    return this._command({ cmd: "assert", index, value });
  }
  assertChain(label, le, threshold) {
    return this._command({ cmd: "assertChain", label, le, threshold });
  }
  withdraw() {
    return this._command({ cmd: "withdraw" });
  }
  reset() {
    return this._command({ cmd: "reset" });
  }
  solution() {
    return this._command({ cmd: "solution" });
  }
}
