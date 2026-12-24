//! Hidden roles of the single executable: `__daemon` (daemon auto-start) and `__remote` (the
//! TLS/fetch/verify helper the CLI and `update` call). They are not user commands and are answered
//! before the CLI parser sees argv.

use std::ffi::OsString;
use std::process::ExitCode;

fn words(argv: &[OsString], from: usize) -> Vec<String> {
    argv.iter()
        .skip(from)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

/// Answers a hidden role, or `None` when argv names no hidden role.
pub fn hidden(argv: &[OsString]) -> Option<ExitCode> {
    let first = argv.get(1).map(|arg| arg.to_string_lossy().into_owned());
    // Hidden daemon role for daemon auto-start in the single executable.
    if first.as_deref() == Some("__daemon") {
        // Single-file convention: the daemon shares the CLI's BB_HOME. Older harnesses set
        // BB_HOME_RS directly; keep it when present, otherwise mirror BB_HOME (the legacy
        // daemon home variable is honoured before its repo-local default).
        if std::env::var_os("BB_HOME_RS").is_none()
            && let Some(home) = std::env::var_os("BB_HOME")
        {
            // SAFETY: set before any thread is spawned; this process only reads it afterwards.
            unsafe { std::env::set_var("BB_HOME_RS", home) };
        }
        let rest = words(argv, 2);
        return Some(match bb_daemon::entry::run_with(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(code) => ExitCode::from(code),
        });
    }
    // Hidden remote-helper role: the TLS/fetch/verify half of `--daemon-url` and `update`.
    // It lives in this executable so a single `bridge.exe` needs no `bb-remote.exe` sibling.
    if first.as_deref() == Some("__remote") {
        let rest = words(argv, 2);
        return Some(ExitCode::from(
            u8::try_from(bb_remote::run_cli(&rest)).unwrap_or(1),
        ));
    }
    None
}
