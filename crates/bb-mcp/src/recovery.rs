//! 结构化恢复剧本：只做**查表**，规则表由 `tools/recovery-freeze.mjs` 从 Node 冻结而来。
//!
//! ## 为什么查表而不是移植规则
//! Node 的 `mcp/recovery-playbook.mjs` 有 40KB 规则（按错误码 + 类别 + 前缀族匹配，再与重试策略
//! 组合成多步计划）。把它手工移植成 Rust 有两个问题：
//! 1. 规则一改就静默漂移，而它同时被 CLI/MCP 使用，属于共享资产；
//! 2. 同样的事实写两遍，必然有一边过期。
//!
//! 因此这里只嵌入 `protocol/recovery-playbook.json`（161 个错误码的实际产出 + 未知码兜底模板），
//! 运行时按码查表。Node 改规则 → `node tools/recovery-freeze.mjs --check` 立刻红。
//!
//! ## 已知边界
//! 冻结的是 `planRecovery({code, attempt: 1})`，即"第一次失败"的形态。Node 会按客户端本地重试
//! 次数递增 `attempt`/`retry`；Rust Phase 2 不维护该状态，因此多次失败后 `attempt` 不会递增
//! （见 `docs/PHASE2-REPORT.md` 的已知差异）。

use std::sync::LazyLock;

use serde_json::{Map, Value};

/// 冻结的恢复剧本（`tools/recovery-freeze.mjs` 生成，只读）。
pub const RECOVERY_JSON: &str = include_str!("../../../protocol/recovery-playbook.json");

/// 查表结构：按码的冻结计划 + 未知码兜底模板。
struct Table {
    codes: Map<String, Value>,
    unknown: Value,
}

fn table() -> &'static Table {
    static TABLE: LazyLock<Table> = LazyLock::new(|| {
        let root: Value = serde_json::from_str(RECOVERY_JSON)
            .unwrap_or_else(|err| panic!("冻结的恢复剧本损坏：{err}"));
        let codes = root
            .get("codes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let unknown = root.get("unknownTemplate").cloned().unwrap_or(Value::Null);
        Table { codes, unknown }
    });
    &TABLE
}

/// 按错误码取恢复计划；未知码回兜底模板（并把 `code` 换成实际码）。
pub fn plan(code: &str) -> Value {
    let table = table();
    if let Some(planned) = table.codes.get(code) {
        return planned.clone();
    }
    let mut fallback = table.unknown.clone();
    if let Value::Object(map) = &mut fallback {
        map.insert("code".to_string(), Value::String(code.to_string()));
    }
    fallback
}

/// 已冻结的错误码数量（用于 initialize 能力快照与自检）。
pub fn frozen_code_count() -> usize {
    table().codes.len()
}

/// 按错误码取恢复计划，并注入**当前工具名**（Node 的 `planRecovery({code, tool})` 会带 `tool` 字段）。
///
/// 冻结表里不含 `tool`（同一错误码被多个工具共享，冻结就会爆炸），
/// 因此由调用方在运行时注入——语义与 Node 一致。
pub fn plan_for(code: &str, tool: Option<&str>) -> Value {
    let mut planned = plan(code);
    if let (Some(name), Value::Object(map)) = (tool, &mut planned) {
        map.insert("tool".to_string(), Value::String(name.to_string()));
    }
    planned
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
