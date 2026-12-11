// Classic Web Worker wrapping the huub-wasm C ABI as a message API.
//
// It is a *classic* worker (not a module worker) on purpose: the emscripten
// loader in vendor/huub_wasm.js is a UMD/CommonJS factory, not an ES module, so
// it is pulled in with importScripts and used through the global `createHuub`.
// Running every engine call here keeps the (sometimes O(|facets|^2)) weighing
// and re-solving off the UI thread.
//
// Protocol: the main thread posts { id, method, args }; this worker replies with
// { id, ok: true, result } or { id, ok: false, error }. `result` is whatever the
// engine returned verbatim, including in-band { error } objects — the client
// decides how to surface those.

// The query string this worker was loaded with (a build ID, if any) is passed
// on to the engine files, so they are never taken from a cache of an earlier
// build either.
const VERSION = self.location.search;

importScripts("./vendor/huub_wasm.js" + VERSION); // defines the global factory `createHuub`

// Instantiate the module immediately. The .wasm lives next to its loader in
// vendor/, but the worker's base URL is web/, so point emscripten at vendor/.
const ready = createHuub({ locateFile: (path) => "./vendor/" + path + VERSION });

let M = null;
ready.then((mod) => {
  M = mod;
});

// Copy a JSON string into the wasm heap, call the exported C function, read the
// JSON result back, and free both buffers. Mirrors crates/huub-wasm/tests/smoke.cjs.
function call(rawFn, input) {
  const ptrIn = M.stringToNewUTF8(input);
  const ptrOut = rawFn(ptrIn);
  const out = M.UTF8ToString(ptrOut);
  M._free(ptrIn);
  M._huub_free(ptrOut);
  return JSON.parse(out);
}

const command = (obj) => call(M._huub_command, JSON.stringify(obj));

// Map one client method to either huub_init or a huub_command command object.
function handle(method, args) {
  switch (method) {
    case "init":
      return call(M._huub_init, args[0]);
    case "list":
      // args[0] is an optional track position (a rolled-back view).
      return command(args[0] == null ? { cmd: "list" } : { cmd: "list", at: args[0] });
    case "weights":
      // args[0] is an optional array of candidate indices ("which").
      return command(args[0] ? { cmd: "weights", which: args[0] } : { cmd: "weights" });
    case "assert":
      return command({ cmd: "assert", index: args[0], value: args[1] });
    case "assertChain":
      return command({ cmd: "assertChain", label: args[0], le: args[1], threshold: args[2] });
    case "drop":
      return command({ cmd: "drop", step: args[0] });
    case "truncate":
      return command({ cmd: "truncate", length: args[0] });
    case "redirections":
      return command({ cmd: "redirections", index: args[0], value: args[1] });
    case "redirect":
      return command({ cmd: "redirect", drops: args[0], index: args[1], value: args[2] });
    case "withdraw":
      return command({ cmd: "withdraw" });
    case "reset":
      return command({ cmd: "reset" });
    case "solution": {
      // args: optional track position, and whether to find a different example.
      const cmd = { cmd: "solution" };
      if (args[0] != null) cmd.at = args[0];
      if (args[1]) cmd.another = true;
      return command(cmd);
    }
    default:
      throw new Error("unknown method: " + method);
  }
}

self.onmessage = async (e) => {
  const { id, method, args } = e.data;
  try {
    await ready; // make sure the runtime is up before the first call
    // Each call() is synchronous, so requests cannot interleave once ready.
    const result = handle(method, args || []);
    self.postMessage({ id, ok: true, result });
  } catch (err) {
    self.postMessage({ id, ok: false, error: String((err && err.message) || err) });
  }
};
