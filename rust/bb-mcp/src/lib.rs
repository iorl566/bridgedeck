//! bb-mcp：MCP server（stdio，newline-delimited JSON-RPC 2.0）。
//!
//! ## 职责
//! 把 BridgeDeck 的 100 个 MCP 工具与 resources / prompts / completion 暴露给 MCP
//! 客户端（stdio 传输）；协议/RPC 复用 [`bb_client`]（发现 `daemon.json` → `POST /rpc`），
//! **不自动拉起 daemon**。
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
//! - `tools/list` / `tools/call`：100 个工具；成功调用回填观察/证据/时间线快照并推送
//!   `notifications/resources/updated`；失败带结构化错误与恢复建议；
//! - `resources/list`（过滤/排序/分页 + 索引/新鲜度/关系图/订阅覆盖）、
//!   `resources/templates/list`、`resources/read`（技能文档/更新状态/协议摘要/快照，
//!   支持 `?limit=&cursor=` 与 256 KiB 截断）、`resources/subscribe` / `unsubscribe`；
//! - `prompts/list` / `prompts/get`（9 个模板、版本协商、参数校验与渲染）；
//! - `completion/complete`（prompt 枚举/会话/HAR 来源/自由文本 + 资源模板变量，分页）。
//!
//! ## 已知边界（如实记录，见 `.ref/rust-port/audit/mcp-surface.md`）
//! - `notifications/cancelled` 不会中断在途调用（工具调用是同步阻塞的），仅静默接受；
//! - `tools/call` 的进度通知只发 start / final 两条，不做按 `intervalMs` 的周期心跳；
//! - 审批哈希链账本/回执（`approval-audit`）未实现，`initialize` 的账本字段回填为空态；
//! - 本地工具（无协议方法映射）与多方法工具的动作路由仍未实现；
//! - 快照持久化未实现跨进程写锁与目录 sweep。
//!
//! ## 约束
//! - stdout **只**输出协议消息；日志/诊断一律走 stderr；
//! - `src/` 单文件 ≤ 400 行；
//! - 不引入新的第三方依赖（serde_json + bb-client）。

pub mod approval;
pub mod args;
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
pub mod persist;
pub mod progress;
pub mod prompts;
mod prompts_render;
pub mod recovery;
pub mod resource_read;
pub mod resources;
pub mod result;
mod retry;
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
