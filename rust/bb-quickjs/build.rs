//! Builds the vendored QuickJS C sources and the small C bridge.
//!
//! The engine bytes are compiled into the crate as a static archive: no system
//! QuickJS, no shared library, no bindgen. `EMSCRIPTEN=1` closes QuickJS'
//! optional Atomics path (the Windows GNU toolchain used for local builds has
//! no pthread headers) and matches the build configuration the Node sandbox
//! uses; `CONFIG_STACK_CHECK` keeps deep recursion inside a catchable engine
//! error instead of letting it run off the host stack.

fn main() {
    println!("cargo:rerun-if-changed=shim.c");
    println!("cargo:rerun-if-changed=vendor/quickjs");

    let mut build = cc::Build::new();
    build
        .files([
            "vendor/quickjs/quickjs.c",
            "vendor/quickjs/cutils.c",
            "vendor/quickjs/dtoa.c",
            "vendor/quickjs/libregexp.c",
            "vendor/quickjs/libunicode.c",
            "shim.c",
        ])
        .include("vendor/quickjs")
        .define("CONFIG_VERSION", "\"2025-09-13\"")
        .define("EMSCRIPTEN", "1")
        .define("CONFIG_STACK_CHECK", "1")
        .define("_GNU_SOURCE", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .flag_if_supported("-std=c11")
        .flag_if_supported("-Wno-array-bounds")
        .flag_if_supported("-Wno-sign-compare")
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-cast-function-type")
        .flag_if_supported("-Wno-enum-conversion")
        .flag_if_supported("-Wno-implicit-fallthrough")
        .flag_if_supported("-Wno-unterminated-string-initialization")
        .opt_level(2);
    build.compile("bb_quickjs_engine");
}
