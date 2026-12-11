//! Linker settings for the WebAssembly build.
//!
//! When targeting Emscripten, the `huub_wasm` binary is linked into a
//! JavaScript-loadable module with the settings below, so that a plain
//! `cargo build -p huub-wasm --target wasm32-unknown-emscripten --release`
//! produces the module the browser demo loads. Other targets are unaffected.

/// The Emscripten settings passed to the linker.
const EMSCRIPTEN_LINK_ARGS: &[&str] = &[
	// The C ABI the JavaScript side calls, plus the allocator it uses to pass
	// strings in and out.
	"-sEXPORTED_FUNCTIONS=_huub_init,_huub_command,_huub_free,_malloc,_free",
	"-sEXPORTED_RUNTIME_METHODS=ccall,cwrap,UTF8ToString,stringToNewUTF8,lengthBytesUTF8",
	"-sALLOW_MEMORY_GROWTH=1",
	// Emit a factory function (`createHuub`) rather than a global module.
	"-sMODULARIZE=1",
	"-sEXPORT_NAME=createHuub",
	// rustc links through `emcc`, which in newer Emscripten versions (6.0.8,
	// but not 6.0.1) no longer adds the C++ standard library by default.
	// CaDiCaL, inside pindakaas, is C++.
	"-sDEFAULT_TO_CXX=1",
];

fn main() {
	println!("cargo::rerun-if-changed=build.rs");
	if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("emscripten") {
		for arg in EMSCRIPTEN_LINK_ARGS {
			println!("cargo::rustc-link-arg-bins={arg}");
		}
	}
}
