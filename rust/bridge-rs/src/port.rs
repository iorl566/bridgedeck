//! Entry points the front door's glue calls.
//!
//! Each function answers one role of `bridge.exe`; they are thin on purpose, because the
//! behavior lives in `bb-cli` and `bb-mcp`, which keep their own recorded cases and tests.

use std::ffi::OsString;
use std::process::ExitCode;

/// Answers a CLI command: `args` are the arguments after the program name.
pub fn cli(args: Vec<OsString>) -> ExitCode {
    bb_cli::entry::run_with(args)
}

/// Runs the MCP stdio server until the client closes the stream.
pub fn mcp() -> ExitCode {
    bb_mcp::entry::run_stdio()
}
