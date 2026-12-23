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
//!
//! 本文件还实现 `decideApproval` 的决策/记账/回执部分（账本本体见 [`crate::ledger`]）：
//! 需要审批的调用（无论放行/拦截/未强制而放行）都进账本；确认放行签发回执；
//! read/mutate 工具不记账（保持结果里没有审批噪声字段）。

use serde_json::{json, Value};

use crate::ledger::{params_digest, AppendInput, ApprovalLedger};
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

/// 冻结的 `tools/list` 条目里 `_meta["browser-bridge/policy"]` 的派生视图。
#[derive(Debug, Clone, Default)]
pub struct PolicyView {
    /// 审批分级（none / confirm / mandatory）。
    pub grade: Option<String>,
    /// 风险等级（low / medium / high / critical）。
    pub risk_band: Option<String>,
    /// 风险分（0..100）。
    pub risk_score: Option<Value>,
    /// 升级策略（none / confirm / manual-review / mandatory）。
    pub escalation: Option<String>,
    /// 是否要求操作者说明理由。
    pub requires_reason: bool,
}

impl PolicyView {
    /// 从 `tools/list` 条目的策略元数据读取（没有则全为缺省）。
    pub fn from_meta(policy: Option<&Value>) -> Self {
        let Some(policy) = policy else {
            return Self::default();
        };
        Self {
            grade: policy
                .get("approvalGrade")
                .and_then(Value::as_str)
                .map(str::to_string),
            risk_band: policy
                .get("approvalRiskBand")
                .and_then(Value::as_str)
                .map(str::to_string),
            risk_score: policy.get("approvalRiskScore").cloned(),
            escalation: policy
                .get("approvalEscalation")
                .and_then(Value::as_str)
                .map(str::to_string),
            requires_reason: policy
                .get("approvalRequiresReason")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

/// 一次 `tools/call` 的审批决策结果。
#[derive(Debug, Clone)]
pub struct Decision {
    /// 是否放行（被拦截时为 false）。
    pub allowed: bool,
    /// 拦截时回给客户端的 gate 负载（带 `browser-bridge/approval-audit`）。
    pub gate: Option<Value>,
    /// 审批审计记录（`browser-bridge/approval-audit`）。
    pub record: Value,
    /// 确认放行时的回执（`browser-bridge/approval-receipt`）。
    pub receipt: Option<Value>,
    /// 是否需要审批（read/mutate 为 false，不往结果里加审计字段）。
    pub required: bool,
}

/// 审批决策主入口：复用 [`gate_result`] 决定是否拦截，并把需要审批的决策写入账本。
///
/// 与现有实现一致：
/// - 需要审批且被拦截 → `denied`；`approvalAlways` 或 mandatory 升级 → `denied-mandatory`，
///   其余 → `denied-enforced`；
/// - 已确认且恒审批 → `mandatory-approved`；已确认 → `approved`；未强制拦截 → `bypassed`；
/// - 只有 approved / mandatory-approved 签发回执；回执不含参数明文。
pub fn decide(
    tool: &Tool,
    params: &Value,
    settings: &ApprovalSettings,
    ledger: &mut ApprovalLedger,
    policy: &PolicyView,
) -> Decision {
    let gate = gate_result(tool, params, settings);
    let required = required(tool);
    let confirmed = required && gate.is_none() && is_confirmed(params);
    let always = tool.approval_always;
    let (decision, reason) = if !required {
        ("not-required", "not-required")
    } else if gate.is_some() {
        if always || policy.escalation.as_deref() == Some("mandatory") {
            ("denied", "denied-mandatory")
        } else {
            ("denied", "denied-enforced")
        }
    } else if confirmed && always {
        ("mandatory-approved", "approved-mandatory")
    } else if confirmed {
        ("approved", "approved-confirmed")
    } else {
        ("bypassed", "bypassed-not-enforced")
    };
    let entry = if required {
        ledger.append(AppendInput {
            tool: tool.name.clone(),
            grade: policy.grade.clone().unwrap_or_else(|| "none".to_string()),
            decision: decision.to_string(),
            reason_code: reason.to_string(),
            tier: tool.tier.map(|tier| tier.as_str().to_string()),
            risk_band: policy.risk_band.clone(),
            params_digest: Some(params_digest(params)),
        })
    } else {
        None
    };
    let receipt = entry.as_ref().and_then(|entry| {
        if decision == "approved" || decision == "mandatory-approved" {
            Some(entry.receipt())
        } else {
            None
        }
    });
    let record = json!({
        "tool": tool.name,
        "grade": policy.grade.clone(),
        "decision": decision,
        "reasonCode": reason,
        "enforced": gate.is_some(),
        "escalation": policy.escalation.clone(),
        "requiresReason": policy.requires_reason,
        "riskBand": policy.risk_band.clone(),
        "riskScore": policy.risk_score.clone(),
        "receiptId": receipt.as_ref().map(|value| value["id"].clone()),
        "ledgerSeq": entry.as_ref().map(|entry| entry.seq),
        "chainHead": entry.as_ref().map(|entry| entry.hash.clone()),
        "confirmed": confirmed,
    });
    let mut gate = gate;
    if let Some(value) = gate.as_mut() {
        if let Some(meta) = value.get_mut("_meta").and_then(Value::as_object_mut) {
            meta.insert("browser-bridge/approval-audit".to_string(), record.clone());
        }
    }
    Decision {
        allowed: gate.is_none(),
        gate,
        record,
        receipt,
        required,
    }
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod tests;
