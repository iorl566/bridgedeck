//! bb-schema：协议生成代码：由 protocol/ 冻结契约生成 Rust 类型（上游计划 §3）。
//!
//! ## 职责
//! 把 `protocol/` 的冻结契约（方法/工具/错误码/feature 的 JSON Schema）单向生成 Rust 类型与常量，供 bb-client、bb-cli、bb-mcp、bb-daemon 复用；生成器只读单一源，`protocol/ → bb-schema` 不允许反向依赖。
//!
//! ## 上游角色
//! 对应 `docs/RUST-MIGRATION-PLAN.md` §3 目标架构：`bridge (Rust, tiny CLI) ├─ bb-schema 生成代码`，同时被 bb-daemon/bb-mcp 复用。
//!
//! ## Phase 0 状态
//! 仅骨架：本文件只放模块级文档与占位常量，不含任何业务逻辑。
//! 契约冻结见 WP0.2（`protocol/`），业务实现从 Phase 1 起逐 crate 落地。
//! 约束：`src/` 单文件 ≤ 400 行；Phase 0 不引入外部依赖。

/// 占位：crate 名（Phase 0 唯一导出项，供骨架自检/日志使用）。
pub const CRATE_NAME: &str = "bb-schema";
