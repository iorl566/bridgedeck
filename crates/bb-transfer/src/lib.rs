//! bb-transfer：文件传输/下载暂存（上游计划 §3）。
//!
//! ## 职责
//! 上传/下载与文件传输暂存：独立 writer task + bounded channel，背压可见。
//!
//! ## 上游角色
//! 对应 `docs/RUST-MIGRATION-PLAN.md` §3 目标架构：`bb-daemon ├─ bb-transfer 文件传输/下载暂存`。
//!
//! ## Phase 0 状态
//! 仅骨架：本文件只放模块级文档与占位常量，不含任何业务逻辑。
//! 契约冻结见 WP0.2（`protocol/`），业务实现从 Phase 1 起逐 crate 落地。
//! 约束：`src/` 单文件 ≤ 400 行；Phase 0 不引入外部依赖。

/// 占位：crate 名（Phase 0 唯一导出项，供骨架自检/日志使用）。
pub const CRATE_NAME: &str = "bb-transfer";
