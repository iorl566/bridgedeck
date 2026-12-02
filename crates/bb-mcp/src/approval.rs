//! 审批闸门：`mcp/tool-policy.mjs` 的 `APPROVAL_*` 常量与 `approvalGate()` 语义。
//!
//! 规则（与 Node 逐条一致）：
//! 1. 不需要审批的工具（read/mutate）→ 直接放行；
//! 2. 已在 `params._meta["browser-bridge/approval"]` 传 `"confirmed"`（或 `true`）→ 放行；
//! 3. 非 `approvalAlways` 且 `BB_MCP_APPROVAL` 未开启（默认）→ 放行（保持本地自动化行为）；
//! 4. 否则拦截：返回 `isError:true` 的 MCP result（不是 JSON-RPC error），带可执行的下一步。
//!
//! 差异（如实记录）：Node 的拦截文本里用 `TOOL_TITLES` 的中文标题；该表没有冻结进
//! `protocol/mcp-tools.json`，Rust 侧不手写工具名表，因此标题位置回落到工具名。

use serde_json::{json, Value};

use crate::tools::Tool;

/// 审批参数键：放在 MCP `tools/call` 的 `params._meta` 里（不污染工具入参 schema）。
pub const APPROVAL_META_KEY: &str = "browser-bridge/approval";

/// 审批确认值。
pub const APPROVAL_CONFIRMED: &str = "confirmed";

/// 环境变量：CI/自动化可开启（或关闭）审批闸门。
pub const APPROVAL_ENV: &str = "BB_MCP_APPROVAL";

/// 审批放行的 retry 建议。
pub const APPROVAL_RETRY: &str = "after-action";

/// `approvalAlways` 工具的审批理由（与 `policyFor` 的文本一致）。
const ALWAYS_REASON: &str = "该工具会替换/安装本地程序，必须人工确认";

/// destructive 工具的审批理由（与 `policyFor` 的文本一致）。
const DESTRUCTIVE_REASON: &str =
    "destructive 工具：可能关闭窗口、执行任意 JS、改全局设置或撤销配对";

/// 当前进程的审批闸门设置（启动时从环境变量读一次，避免运行中漂移）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalSettings {
    /// 是否显式开启强制审批（`BB_MCP_APPROVAL=on/required/strict/1/true/enabled`）。
    pub enforced: bool,
}

impl ApprovalSettings {
    /// 从进程环境变量读取。
    pub fn from_env() -> Self {
        Self::from_value(std::env::var(APPROVAL_ENV).ok().as_deref())
    }

    /// 从给定取值解析（纯函数，便于单测）。
    pub fn from_value(value: Option<&str>) -> Self {
        let text = value.unwrap_or("").trim().to_ascii_lowercase();
        Self {
            enforced: matches!(
                text.as_str(),
                "on" | "required" | "strict" | "1" | "true" | "enabled"
            ),
        }
    }
}

/// `BB_MCP_APPROVAL` 是否为"显式关闭"（off/0/false/disabled）。
pub fn is_disabled(value: Option<&str>) -> bool {
    let text = value.unwrap_or("").trim().to_ascii_lowercase();
    matches!(text.as_str(), "off" | "0" | "false" | "disabled")
}

/// 调用方是否已在 `params._meta` 里确认（`"confirmed"` 或 `true`）。
pub fn is_confirmed(params: &Value) -> bool {
    params
        .get("_meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get(APPROVAL_META_KEY))
        .map(|value| value.as_str() == Some(APPROVAL_CONFIRMED) || value.as_bool() == Some(true))
        .unwrap_or(false)
}

/// 该工具是否需要人工确认（与 Node `policy.approvalRequired` 一致）。
pub fn required(tool: &Tool) -> bool {
    tool.approval_required()
}

/// 这次调用是否被闸门拦下。
pub fn blocks(tool: &Tool, params: &Value, settings: &ApprovalSettings) -> bool {
    if !required(tool) {
        return false;
    }
    if is_confirmed(params) {
        return false;
    }
    tool.approval_always || settings.enforced
}

/// 需要拦截时返回 `isError:true` 的 MCP result（`None` 表示放行）。
pub fn gate_result(tool: &Tool, params: &Value, settings: &ApprovalSettings) -> Option<Value> {
    if !blocks(tool, params, settings) {
        return None;
    }
    let how = format!(
        "在 tools/call 的 params._meta 里传 \"{APPROVAL_META_KEY}\": \"{APPROVAL_CONFIRMED}\" 后重试"
    );
    let reason = if tool.approval_always {
        ALWAYS_REASON
    } else {
        DESTRUCTIVE_REASON
    };
    let tier = tool.tier_json();
    let text = format!(
        "E_HUMAN_GATE: {}（{}）属于 {} 级工具，需要人工确认。{}。{}",
        tool.name,
        tool.name,
        tier.as_str().unwrap_or("unknown"),
        how,
        reason
    );
    Some(json!({
        "isError": true,
        "content": [{"type": "text", "text": text}],
        "_meta": {
            APPROVAL_META_KEY: {"required": true, "tool": tool.name, "tier": tier},
            "browser-bridge/retry": APPROVAL_RETRY,
        },
    }))
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod tests;
