//! MCP stdio 入口（`bb-mcp` bin 与 multicall `bb` 共用）：newline-delimited JSON-RPC 2.0。
//!
//! stdout 只写协议消息、诊断一律 stderr；读循环遇到 EOF / `shutdown` / `exit` 正常退出。

use std::process::ExitCode;

use crate::approval::ApprovalSettings;
use crate::transport::DaemonTransport;
use crate::{serve, tools, Server};

/// 启动 stdio MCP server（阻塞到输入结束或收到 shutdown）。
pub fn run_stdio() -> ExitCode {
    let transport = DaemonTransport::from_env();
    let server = Server::new(tools::contract(), &transport, ApprovalSettings::from_env());
    let stdin = std::io::stdin();
    // 用 `Stdout`（Send）而不是 `StdoutLock`：`serve` 会把写操作放进工作线程，
    // 每帧在互斥锁内一次写完；`Stdout` 自身的行缓冲锁保证并发安全。
    let stdout = std::io::stdout();
    match serve(stdin.lock(), stdout, &server) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bb-mcp: stdio 读写失败：{error}");
            ExitCode::from(1)
        }
    }
}
