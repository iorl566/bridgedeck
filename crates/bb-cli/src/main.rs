//! `bb-cli` 可执行入口：全部逻辑在 [`bb_cli::entry`]（multicall `bb` 复用同一份实现）。

use std::process::ExitCode;

fn main() -> ExitCode {
    bb_cli::entry::run()
}
