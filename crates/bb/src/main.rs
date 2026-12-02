//! multicall 单可执行入口：`bb` 按角色分派 CLI / daemon / MCP。
//!
//! 目标形态（W1）：发布物只有一个 `bb`；daemon 自拉起 = `current_exe() + ["daemon"]`，
//! MCP 客户端配置 = `bb mcp`，远程入口 = `bb remote`（remote 在 W1.5 并入）。
//!
//! 冷启动约束：角色分派发生在任何重初始化之前；`--version` 只读编译期常量。
//! 所以这里只做一次 argv 迭代（不先收集 Vec<String> 再收集 Vec<OsString>）。

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut iter = std::env::args_os().skip(1);
    let Some(first) = iter.next() else {
        return bb_cli::entry::run_with(Vec::new());
    };

    match first.to_str() {
        Some("daemon") => {
            let rest: Vec<String> = iter.map(|arg| arg.to_string_lossy().into_owned()).collect();
            match bb_daemon::entry::run_with(rest) {
                Ok(()) => ExitCode::SUCCESS,
                Err(code) => ExitCode::from(code),
            }
        }
        Some("mcp") => bb_mcp::entry::run_stdio(),
        Some("remote") => {
            // W1.5 把 bb-remote 的 TLS 客户端并入后在这里分派；spike 阶段明确拒绝。
            eprintln!("bb: remote 角色尚未并入 multicall（W1.5）；暂时请用 bb-remote 二进制。");
            ExitCode::from(2)
        }
        _ => {
            let mut raw: Vec<OsString> = Vec::with_capacity(8);
            raw.push(first);
            raw.extend(iter);
            bb_cli::entry::run_with(raw)
        }
    }
}
