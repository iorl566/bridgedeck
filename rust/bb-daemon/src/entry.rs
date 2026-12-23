//! daemon 入口（`bb-daemon` bin 与 multicall `bb` 共用）。
//!
//! 只做参数解析、状态目录解析、错误码映射；业务在 [`crate::serve`]。
//! 参数/状态目录错误退出码 2，启动/运行错误退出码 1（与 Node daemon 的 2/1 语义一致）。

use std::process::ExitCode;

use crate::{cli, parse_args, resolve_home, serve, CliAction, RunOptions};

/// bin 入口：读取进程 argv（跳过 argv[0]）。
pub fn run_cli() -> ExitCode {
    match run_with(std::env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

/// 供 multicall `bb` 复用：argv 已跳过 argv[0]，且角色词由上层剥离。
pub fn run_with(argv: impl IntoIterator<Item = String>) -> Result<(), u8> {
    let action = match parse_args(argv) {
        Ok(action) => action,
        Err(error) => {
            eprintln!("bb-daemon: {error}");
            eprint!("{}", cli::help_text());
            return Err(2);
        }
    };
    let args = match action {
        CliAction::Help => {
            print!("{}", cli::help_text());
            return Ok(());
        }
        CliAction::Run(args) => args,
    };
    let home = match resolve_home() {
        Ok(home) => home,
        Err(error) => {
            eprintln!("bb-daemon: {error}");
            return Err(2);
        }
    };
    eprintln!("bb-daemon: {}", home.note);
    let options = RunOptions {
        port: args.port,
        foreground: args.foreground,
        home: home.home,
    };
    match serve(options) {
        Ok(()) => Ok(()),
        Err(error) => {
            eprintln!("bb-daemon: {error}");
            Err(1)
        }
    }
}
