mod original;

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
        // Single-file convention: the daemon shares the CLI's BB_HOME. Older harnesses set
        // BB_HOME_RS directly; keep it when present, otherwise mirror BB_HOME (the legacy
        // daemon home variable is honoured before its repo-local default).
        if std::env::var_os("BB_HOME_RS").is_none() {
            if let Some(home) = std::env::var_os("BB_HOME") {
                // SAFETY: set before any thread is spawned; this process only reads it afterwards.
                unsafe { std::env::set_var("BB_HOME_RS", home) };
            }
        }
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
    // Hidden remote-helper role: the TLS/fetch/verify half of `--daemon-url` and `update`.
    // It lives in this executable so a single `bridge.exe` needs no `bb-remote.exe` sibling.
    if first.as_deref() == Some("__remote") {
        let rest: Vec<String> = argv
            .iter()
            .skip(2)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        return ExitCode::from(u8::try_from(bb_remote::run_cli(&rest)).unwrap_or(1));
    }
    // All CLI roles are answered in Rust; no Node fallback remains here.
    original::report_fallbacks();
    bb_cli::entry::run_with(argv[1..].to_vec())
}
