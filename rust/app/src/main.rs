mod cli;
mod original;
mod units;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let first = argv.get(1).map(|arg| arg.to_string_lossy().into_owned());
    let has_early = argv.iter().skip(1).any(|arg| {
        matches!(
            arg.to_string_lossy().as_ref(),
            "--help" | "-h" | "--version" | "-v" | "version"
        )
    });
    // `bridge mcp` starts the MCP stdio server (the Node CLI spawns mcp/server.mjs for it).
    if first.as_deref() == Some("mcp") && !has_early {
        return bb_mcp::entry::run_stdio();
    }
    // Hidden daemon role for daemon auto-start in the single executable.
    if first.as_deref() == Some("__daemon") {
        let rest: Vec<String> = argv
            .iter()
            .skip(2)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        return match bb_daemon::entry::run_with(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        };
    }
    original::report_fallbacks();
    if std::env::var_os("RUST_ANYTHING_MODE").is_none_or(|mode| mode != "old")
        && let Ok(matches) = cli::command().try_get_matches_from(&argv)
    {
        let (command, sub) = matches.subcommand().unwrap_or((cli::ROOT, &matches));
        if let Some(code) = units::dispatch(command, sub) {
            return code;
        }
    }
    original::run(&argv[1..])
}
