mod cli;
mod roles;
mod units;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    // Constant-only cold-start fast path for the bare `--version` probe: print the embedded
    // version without entering the CLI router/help-data initialization.
    if argv.len() == 2
        && argv
            .get(1)
            .and_then(|argument| argument.to_str())
            .is_some_and(|argument| matches!(argument, "--version" | "-v" | "-V"))
    {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    // Version fast path before building the clap command: `--version` / `-v` / `-V` / `version`
    // (optionally with --json / --quiet) is handled by bb-cli's constant-only path.
    let version_words = ["--version", "-v", "-V", "version"];
    if argv
        .get(1)
        .and_then(|argument| argument.to_str())
        .is_some_and(|argument| version_words.contains(&argument))
        && argv[1..].iter().all(|argument| {
            argument
                .to_str()
                .is_some_and(|argument| version_words.contains(&argument) || argument == "--json" || argument == "--quiet")
        })
    {
        return bb_cli::entry::run_with(argv[1..].to_vec());
    }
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
