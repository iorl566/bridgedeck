//! bb-client：bridge daemon 的客户端底座（发现 → HTTP/1.1 JSON-RPC → 错误映射）。
//!
//! ## 职责
//! - [`discovery`]：解析 `BB_HOME` 与 `daemon.json`（pid/port/token/version/startedAt/tls），
//!    token 只以 `token_present` / `token_length` 形式对外可见。
//! - [`http`]：最小 HTTP/1.1 客户端，`GET /health`（无 token）与 `POST /rpc`（`x-bridge-token`）。
//! - [`error`]：稳定错误码 + 恢复建议（与 `lib/error-codes.mjs` 对齐）。
//!
//! ## 明确不支持的场景（报错而不是降级）
//! - `daemon.json` 里 `tls: true`：本客户端只支持明文 HTTP/1.1，拒绝静默降级。
//! - `Transfer-Encoding: chunked`：报 `E_UNSUPPORTED_CAPABILITY`，不猜着解析。
//!
//! 约束：`src/` 单文件 ≤ 400 行；token 绝不出现在任何输出/错误文本/Debug 里。

pub mod discovery;
pub mod error;
pub mod http;

pub use discovery::{
    daemon_json_path, parse_daemon_json, read_daemon_info, resolve_home, DaemonInfo,
};
pub use error::{code, recovery, ClientError, Recovery};
pub use http::{get_health, post_rpc, Response};

/// crate 名（Phase 0 起供骨架自检/日志使用）。
pub const CRATE_NAME: &str = "bb-client";
