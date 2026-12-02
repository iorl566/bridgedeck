//! bb-mcp：MCP server（stdio，newline-delimited JSON-RPC 2.0）—— Phase 2 实现。
//!
//! ## 职责
//! 把 BridgeDeck 的 95 个 MCP 工具暴露给 MCP 客户端（stdio 传输），协议/RPC 复用
//! [`bb_client`]（发现 `daemon.json` → `POST /rpc`），**不自动拉起 daemon**。
//!
//! ## 单一契约源（不手写工具表）
//! - `protocol/mcp-tools.json`（`tools/mcp-freeze.mjs` 冻结）：95 个工具的顺序/名称/描述/
//!    `inputSchema`/协议方法/审批分级，编译期用 `include_str!` 嵌入（见 [`tools`]）；
//! - `protocol/methods.json` 的 `effectTable`：用于派生与 Node `policyFor` 一致的 tier；
//! - `protocol/errors.json` 的 `codes`/`aliases`/`recovery`：错误恢复建议（见 [`error`]）。
//!
//! ## 对齐的 Node 实现
//! - `mcp/server.mjs`：initialize / tools/list / tools/call / ping / 通知 / 错误文案；
//! - `mcp/wire.mjs`：JSON-RPC 信封层、错误码、批量数组拒绝、协议版本协商；
//! - `mcp/tool-args.mjs`：入参校验（required/type/enum/range/additionalProperties）；
//! - `mcp/tool-policy.mjs` + `mcp/approval-grades.mjs`：tier 派生、审批闸门（E_HUMAN_GATE）；
//! - `mcp/error-map.mjs`：错误分类/重试建议/`_meta["browser-bridge/error"]` 记录。
//!
//! ## Phase 2 明确未实现（不假装支持，回答里如实列出）
//! - resources / prompts / completion / progress / cancellation 等 MCP 扩展面；
//! - 本地工具（`method` 为空）与多方法工具的动作路由（Phase 2 只用 `method[0]` 透传）；
//! - 审批哈希链账本/回执/风险评分（`mcp/approval-audit.mjs`）；
//! - 快照回填（`bridge://observation/*` 等 resources）。
//!
//! ## 约束
//! - stdout **只**输出协议消息；日志/诊断一律走 stderr；
//! - `src/` 单文件 ≤ 400 行；
//! - 不引入新的第三方依赖（serde_json + bb-client）。

pub mod approval;
pub mod args;
pub mod category;
pub mod entry;
pub mod error;
mod error_catalog;
pub mod recovery;
pub mod result;
mod retry;
pub mod rpc;
pub mod server;
pub mod tools;
pub mod transport;

pub use approval::ApprovalSettings;
pub use error::Failure;
pub use rpc::{decode_line, Decoded, Request};
pub use server::{serve, Outcome, Server};
pub use tools::{Contract, Tier, Tool};

/// crate 名（Phase 0 起供骨架自检/日志使用）。
pub const CRATE_NAME: &str = "bb-mcp";

/// MCP `serverInfo.name`（与 `mcp/server.mjs` 的 `serverInfo.name` 一致）。
pub const SERVER_NAME: &str = "browser-bridge";

/// MCP `serverInfo.version`（与 `mcp/server.mjs` 的 `VERSION` 常量一致）。
pub const SERVER_VERSION: &str = "0.1.1";
