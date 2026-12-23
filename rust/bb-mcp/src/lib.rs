// Existing style lints kept as-is to preserve byte-level behavior; gate runs clippy with -D warnings.
#![allow(
    clippy::chunks_exact_to_as_chunks,
    clippy::extra_unused_lifetimes,
    clippy::manual_range_contains,
    clippy::map_flatten,
    clippy::question_mark,
    clippy::redundant_closure_call,
    clippy::too_many_arguments
)]

//! bb-mcp：MCP server（stdio，newline-delimited JSON-RPC 2.0）。
//!
//! ## 职责
//! 把 BridgeDeck 的 100 个 MCP 工具与 resources / prompts / completion 暴露给 MCP
//! 客户端（stdio 传输）；`daemon.json` 发现复用 [`bb_client::discovery`]，HTTP 传输在
//! [`transport`] 中实现（支持 chunked），**不自动拉起 daemon**。
//!
//! ## 单一契约源（不手写工具表）
//! - `protocol/mcp-tools.json`（`tools/mcp-freeze.mjs` 冻结）：工具的顺序/名称/描述/
//!   `inputSchema`/协议方法/审批分级，编译期用 `include_str!` 嵌入（见 [`tools`]）；
//! - `protocol/methods.json` 的 `effectTable`：用于派生 tier；
//! - `protocol/errors.json` 的 `codes`/`aliases`/`recovery`：错误恢复建议（见 [`error`]）；
//! - `assets/initialize.json` / `assets/prompts.json` / `assets/protocol-summary.txt`：
//!   由 `tools/capture-surface.mjs` 从JS 服务端采集的能力面与提示词声明。
//!
//! ## 方法面
//! - `initialize`：能力面与JS 服务端一致（含 `resources` / `prompts` / `completions` /
//!   16 个 experimental 命名空间），运行时回填协议协商、快照目录/恢复计数、审批环境开关、
//!   进度/订阅上限、补全目录规模等动态字段；
//! - `tools/list` / `tools/call`：100 个工具；审批决策写哈希链账本、确认放行签发回执；
//!   调用前做会话注入与参数路由（snake_case→camelCase、设备预设、operation id 换算）；
//!   本地副作用：上传读文件、截图/PDF/长截图/下载落盘、HAR 重放读取、trace 输出、
//!   `browser_brief` 合并；视频与离线 HAR 工具转交本地 CLI（单可执行或 `BRIDGE_BIN`）；
//!   成功回填观察/证据/时间线快照并推送 `notifications/resources/updated`；失败带结构化
//!   错误与恢复建议；`notifications/cancelled` 停止等待、抑制响应并转发取消（并发读循环）；
//! - `resources/list`（过滤/排序/分页 + 索引/新鲜度/关系图/订阅覆盖）、
//!   `resources/templates/list`、`resources/read`（技能文档/更新状态/协议摘要/快照，
//!   支持 `?limit=&cursor=` 与 256 KiB 截断）、`resources/subscribe` / `unsubscribe`；
//! - `prompts/list` / `prompts/get`（9 个模板、版本协商、参数校验与渲染）；
//! - `completion/complete`（prompt 枚举/会话/HAR 来源/自由文本 + 资源模板变量，分页）。
//!
//! ## 已知边界（如实记录，见 `.ref/rust-port/audit/mcp-local.md`）
//! - `tools/call` 的进度通知只发 start / final 两条，不做按 `intervalMs` 的周期心跳；
//! - 多方法动作工具（settings / pair / window / dialog / rule_set 等）仍只透传 `method[0]`；
//! - 尚未覆盖的本地工具（安装技能、recipe、update、update_state、ledger、wait_ms、view、
//!   trace_summary、离线调试归档/证据/时间线、`video_stop` 带 `out`）返回
//!   `E_UNSUPPORTED_CAPABILITY`，不伪造成功；
//! - 视频与离线 HAR 工具转交本地 CLI：`bridge` 单可执行或 `BRIDGE_BIN` 指向的 CLI；单独构建的
//!   `bb-mcp` 或 CLI 子命令未实现时如实报错（E_UNSUPPORTED / CLI 错误码）；
//! - 快照持久化没有跨进程写锁与目录 sweep。
//!
//! ## 约束
//! - stdout **只**输出协议消息；日志/诊断一律走 stderr；
//! - `src/` 单文件建议 ≤ 400 行（`routing.rs` / `server.rs` / `local_effects.rs` 因路由、
//!   并发读循环与本地副作用超出，见审计文档）；
//! - 不引入新的外部依赖（serde_json + bb-client）。

pub mod approval;
pub mod args;
mod b64;
pub mod capabilities;
pub mod category;
pub mod completion;
pub mod config;
pub mod cursor;
pub mod entry;
pub mod error;
mod error_catalog;
pub mod freshness;
pub mod graph;
pub mod index;
pub mod inflight;
pub mod ledger;
mod local_effects;
pub mod persist;
pub mod progress;
pub mod prompts;
mod prompts_render;
pub mod recovery;
pub mod resource_read;
pub mod resources;
pub mod result;
mod retry;
mod routing;
pub mod rpc;
pub mod server;
pub mod sha256;
pub mod skill;
pub mod store;
pub mod subdiff;
pub mod subscriptions;
mod surface;
pub mod time;
pub mod tools;
pub mod transport;
pub mod uri;

pub use approval::ApprovalSettings;
pub use error::Failure;
pub use rpc::{decode_line, Decoded, Request};
pub use server::{serve, Outcome, Server};
pub use tools::{Contract, Tier, Tool};
pub use uri::ResourceError;

/// crate 名（供骨架自检/日志使用）。
pub const CRATE_NAME: &str = "bb-mcp";

/// MCP `serverInfo.name`（与JS 服务端一致）。
pub const SERVER_NAME: &str = "browser-bridge";

/// MCP `serverInfo.version`（与JS 服务端常量一致）。
pub const SERVER_VERSION: &str = "0.1.1";
