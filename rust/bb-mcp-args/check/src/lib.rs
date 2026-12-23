//! Pure-Rust harness for the `bb-mcp-args` port (no Node-API dependency).
//! The napi build needs MSVC on Windows; this crate compiles the same `port.rs`, `js.rs` and
//! `utf16.rs` on the local GNU toolchain so the recorded cases can be checked anywhere.

#[path = "../../src/js.rs"]
pub mod js;

#[path = "../../src/utf16.rs"]
pub mod utf16;

#[path = "../../src/port.rs"]
pub mod port;
