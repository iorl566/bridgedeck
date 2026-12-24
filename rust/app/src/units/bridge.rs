//! Glue from the front door to `bridge-rs`: every routed command keeps its exact argv for the
//! Rust CLI; `mcp` without help or version starts the MCP stdio server instead.

use std::ffi::OsString;
use std::process::ExitCode;

use clap::ArgMatches;

/// Words that make `bridge mcp ...` the CLI's help/version handling rather than the server.
const EARLY: [&str; 5] = ["--help", "-h", "--version", "-v", "version"];

/// The arguments after the program name, exactly as the CLI would receive them.
fn argv(command: &str, matches: &ArgMatches) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    if command != crate::cli::ROOT {
        args.push(OsString::from(command));
    }
    args.extend(
        matches
            .get_many::<OsString>("args")
            .into_iter()
            .flatten()
            .cloned(),
    );
    args
}

pub fn run(command: &str, matches: &ArgMatches) -> ExitCode {
    let args = argv(command, matches);
    if command == "mcp" {
        let early = args
            .iter()
            .any(|arg| EARLY.contains(&arg.to_string_lossy().as_ref()));
        if !early {
            return bridge_rs::port::mcp();
        }
    }
    bridge_rs::port::cli(args)
}
