mod cli;
mod roles;
mod units;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    // Hidden roles of the single executable: they take their arguments before the CLI parser.
    if let Some(code) = roles::hidden(&argv) {
        return code;
    }
    // This build makes no fallbacks; it still creates the journal file `app replay` names, so the
    // replay records a measured rate of zero instead of an unknown one.
    if let Some(path) = std::env::var_os("RUST_ANYTHING_FALLBACK_LOG") {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
    }
    if let Ok(matches) = cli::command().try_get_matches_from(&argv) {
        let (command, sub) = matches.subcommand().unwrap_or((cli::ROOT, &matches));
        if let Some(code) = units::dispatch(command, sub) {
            return code;
        }
    }
    // Whatever the router does not answer keeps the CLI's own handling of argv.
    bb_cli::entry::run_with(argv[1..].to_vec())
}
