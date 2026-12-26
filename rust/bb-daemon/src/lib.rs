// Existing style lints kept as-is to preserve byte-level behavior; gate runs clippy with -D warnings.
#![allow(
    dead_code,
    clippy::derivable_impls,
    clippy::if_same_then_else,
    clippy::obfuscated_if_else,
    clippy::redundant_closure,
    clippy::too_many_arguments,
    clippy::type_complexity,
    clippy::unnecessary_sort_by,
    clippy::useless_format
)]

//! bb-daemon：daemon 组合根：组合 ipc/browser/transfer/audit/security/update（上游计划 §3）。
//!
//! ## 职责
//! daemon 组合根：装配 bb-ipc / bb-browser / bb-transfer / bb-audit / bb-security / bb-update，
//! 并自带会话内核（session/lease/queue/ledger），负责进程生命周期与配置加载。
//!
//! ## 上游角色
//! 对应 `docs/RUST-MIGRATION-PLAN.md` §3 目标架构：`bb-daemon (Rust)` 顶层，
//! 下挂 bb-ipc/bb-browser/bb-transfer/bb-audit/bb-security/bb-update。
//!
//! ## 阶段 3 首个切片（P3.2）
//! - [`cli`]：`--port <n>`、`--foreground`；状态目录只认 `BB_HOME_RS`；
//! - [`state`]：运行时状态 + `/health` / `/rpc status` 载荷 + `daemon.json` 生命周期；
//! - [`http`]：手写 `std::net::TcpStream` HTTP/1.1（`GET /health`、`POST /rpc`）；
//! - [`rpc`]：token 校验 + `status` / `daemon.stop` / `session.list` 三个方法；
//! - [`status_template`]：`status` 三块（auth / recovery / compatibility）的冻结模板回填；
//! - [`daemon`]：监听、接客、优雅退出、清理 `daemon.json`。
//!
//! 红线：不监听 Node 默认端口段 52900..52909；不读 `BB_HOME`；不写
//! `%USERPROFILE%\.browser-bridge`；不接扩展连接、不自动拉起。
//!
//! 约束：`src/` 单文件 ≤ 400 行。

pub mod auth;
pub mod batch;
pub mod bridge;
pub mod catalog;
pub mod cli;
pub mod firefox;
pub mod command_stats;
pub mod control_context;
pub mod crypto;
pub mod daemon;
pub mod doctor_report;
pub mod entry;
pub mod extension;
pub mod handover;
pub mod http;
pub mod intent_wal;
pub mod lease_ops;
pub mod ledger_report;
pub mod local_auth;
pub mod local_ops;
pub mod lockfile;
pub mod pairing;
pub mod policy;
pub mod random;
pub mod rate_limit;
pub mod reconcile;
pub mod remote;
pub mod rpc;
pub mod run_log;
pub mod session_queue;
pub mod start_journal;
pub mod state;
pub mod status_template;
pub mod tab_control;
pub mod tls;
pub mod transfer;
pub mod update_check;
pub mod views;
pub mod ws;
pub mod ws_crypto;

/// 服务名（与 Node daemon `/health.service` 一致）。
pub const SERVICE: &str = "browser-bridge";
/// 协议版本（`daemon/server.mjs` `PROTOCOL_VERSION`，`protocol/manifest.json` `protocolCurrent`）。
pub const PROTOCOL_VERSION: &str = "2.0";
/// Rust daemon 版本（本 crate 的 Cargo 版本；不是 Node 的 0.4.5）。
pub const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");
/// `daemon.json` 文件名（与 Node `writeDaemonJson()` 一致）。
pub const DAEMON_JSON_NAME: &str = "daemon.json";
/// 绑定地址（本切片固定回环明文）。
pub const BIND_ADDRESS: &str = "127.0.0.1";
/// Node daemon 默认端口段起点；本 daemon **绝不**监听该端口段（红线）。
pub const FORBIDDEN_NODE_DEFAULT_PORT: u16 = 52_900;
/// Node daemon 默认端口段终点（52900..=52909）。
pub const NODE_DEFAULT_PORT_END: u16 = 52_909;

/// `port` 是否落在 Node daemon 默认端口段（红线：本 daemon 绝不监听）。
pub fn is_forbidden_node_port(port: u16) -> bool {
    (FORBIDDEN_NODE_DEFAULT_PORT..=NODE_DEFAULT_PORT_END).contains(&port)
}

pub use cli::{parse_args, resolve_home, CliAction, CliError, HomeResolution, RunArgs};
pub use daemon::{serve, DaemonError, RunOptions};
pub use state::DaemonState;
