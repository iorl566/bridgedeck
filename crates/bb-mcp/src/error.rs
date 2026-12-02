//! 错误映射：分类 / 重试建议 / `_meta["browser-bridge/error"]` 结构化记录。
//!
//! 对齐 `mcp/error-map.mjs` + `lib/error-codes.mjs`。模块拆分：
//! - [`crate::error_catalog`]：冻结的 `protocol/errors.json`（错误码/别名/恢复建议）；
//! - [`crate::category`]：10 条分类规则（与 `CATEGORY_RULES` 一一对应，顺序敏感）；
//! - [`crate::retry`]：`RETRY_POLICY` / 退避算法 / 重试计划；
//! - 本文件：`Failure` / `classify()` / JSON-RPC 映射 / 错误信封 / 能力快照。

use serde_json::{json, Value};

pub use crate::category;
pub use crate::error_catalog::{recovery_hint, Recovery};
pub use crate::retry::{
    is_retryable, needs_action_before_retry, retry_delay_ms, retry_plan, retry_policy, RetryPlan,
};

/// 兜底错误码（未知异常）。
pub const E_INTERNAL: &str = "E_INTERNAL";

/// 明确不可重试（重试只会再撞同一堵墙）——与 `NON_RETRYABLE_CODES` 同值。
pub const NON_RETRYABLE_CODES: [&str; 17] = [
    "E_DAEMON",
    "E_DISCONNECTED",
    "E_ENV",
    "E_NO_SESSION",
    "E_SESSION_STOPPED",
    "E_HUMAN_GATE",
    "E_UNSUPPORTED_CAPABILITY",
    "E_UNKNOWN_METHOD",
    "E_PROTOCOL_UNSUPPORTED",
    "E_CANCELLED",
    "E_REQUEST_CANCELLED",
    "E_SNAPSHOT_DISABLED",
    "E_ARG_MISSING",
    "E_ARG_TYPE",
    "E_ARG_ENUM",
    "E_ARG_UNEXPECTED",
    "E_TARGET_DETACHED",
];

/// 终端错误：会话/连接已不可继续 —— 与 `TERMINAL_CODES` 同值。
pub const TERMINAL_CODES: [&str; 5] = [
    "E_DAEMON",
    "E_DISCONNECTED",
    "E_ENV",
    "E_SESSION_STOPPED",
    "E_NO_SESSION",
];

/// 协议错误码 → JSON-RPC 错误码（与 `PROTOCOL_TO_JSONRPC` 同值，共 18 条）。
pub const PROTOCOL_TO_JSONRPC: [(&str, i64); 18] = [
    ("E_BAD_ARG", -32602),
    ("E_ARG_MISSING", -32602),
    ("E_ARG_TYPE", -32602),
    ("E_ARG_ENUM", -32602),
    ("E_ARG_CONFLICT", -32602),
    ("E_ARG_REQUIRES", -32602),
    ("E_ARG_RANGE", -32602),
    ("E_ARG_UNEXPECTED", -32602),
    ("E_ARG_USAGE", -32602),
    ("E_UNKNOWN_FLAG", -32602),
    ("E_UNKNOWN_METHOD", -32601),
    ("E_UNSUPPORTED", -32601),
    ("E_UNSUPPORTED_CAPABILITY", -32601),
    ("E_NOT_FOUND", -32002),
    ("E_STALE_REF", -32002),
    ("E_CURSOR_STALE", -32002),
    ("E_OBSERVATION_STALE", -32002),
    ("E_RESOURCE_NOT_FOUND", -32002),
];

/// 一次失败（daemon 业务错误码原样透传；传输层错误由 bb-client 映射）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// 稳定错误码。
    pub code: String,
    /// 人类可读消息。
    pub message: String,
}

impl Failure {
    /// 构造一次失败。
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// 归一化错误码（空串 → `E_INTERNAL`）。
    pub fn normalized_code(&self) -> &str {
        if self.code.trim().is_empty() {
            E_INTERNAL
        } else {
            self.code.as_str()
        }
    }
}

/// 错误分类结果（与 `classifyErrorCode()` 返回对象同义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// 错误大类。
    pub category: &'static str,
    /// recovery.retry。
    pub retry: String,
    /// recovery.hint。
    pub hint: String,
    /// 是否终端错误。
    pub terminal: bool,
    /// 是否不可重试。
    pub non_retryable: bool,
    /// 同一条错误在 resources/prompts 路径应回的 JSON-RPC code。
    pub json_rpc_code: i64,
    /// 是否已登记的错误族。
    pub known_family: bool,
}

/// 错误码分类（顺序匹配 10 条规则；未登记 → unknown）。
pub fn classify(code: &str) -> Classification {
    let value = if code.trim().is_empty() {
        E_INTERNAL
    } else {
        code.trim()
    };
    let rule_category = crate::category::category_of(value);
    let category = rule_category.unwrap_or(if value == E_INTERNAL {
        category::INTERNAL
    } else {
        category::UNKNOWN
    });
    let advice = recovery_hint(value);
    Classification {
        category,
        retry: advice.retry,
        hint: advice.hint,
        terminal: TERMINAL_CODES.contains(&value),
        non_retryable: NON_RETRYABLE_CODES.contains(&value),
        json_rpc_code: json_rpc_code_for(value),
        known_family: rule_category.is_some() || value == E_INTERNAL,
    }
}

/// 协议错误码 → JSON-RPC code（未登记 → -32603）。
pub fn json_rpc_code_for(code: &str) -> i64 {
    PROTOCOL_TO_JSONRPC
        .iter()
        .find(|(candidate, _)| *candidate == code)
        .map(|(_, rpc_code)| *rpc_code)
        .unwrap_or(-32603)
}

/// 错误信封：可读文本（与 Node 逐字节同格式）+ 结构化记录。
#[derive(Debug, Clone)]
pub struct Envelope {
    /// `<code>: <message>` + 可选 `\n下一步（<retry>）：<hint>`。
    pub text: String,
    /// `_meta["browser-bridge/error"]` 的记录。
    pub record: Value,
}

/// 把一次失败映射成 tools/call 的错误文本与结构化记录。
pub fn envelope(failure: &Failure, tool: &str, tier: &Value, elapsed_ms: u64) -> Envelope {
    let code = failure.normalized_code();
    let classification = classify(code);
    let plan = retry_plan(code);
    let text = format!(
        "{code}: {}{}",
        failure.message,
        if classification.hint.is_empty() {
            String::new()
        } else {
            format!(
                "\n下一步（{}）：{}",
                classification.retry, classification.hint
            )
        }
    );
    let record = json!({
        "code": code,
        "category": classification.category,
        "retry": classification.retry,
        "hint": classification.hint,
        "terminal": classification.terminal,
        "nonRetryable": classification.non_retryable,
        "jsonRpcCode": classification.json_rpc_code,
        "tool": tool,
        "tier": tier,
        "elapsedMs": elapsed_ms,
        "attempt": plan.attempt,
        "retryable": plan.retryable,
        "retryDelayMs": plan.delay_ms,
        "retryReason": plan.reason,
    });
    Envelope { text, record }
}

/// 错误映射能力快照（initialize 的 `experimental["browser-bridge/error-map"]`）。
pub fn error_map_snapshot() -> Value {
    json!({
        "categories": [
            category::VALIDATION,
            category::SESSION,
            category::TRANSPORT,
            category::CANCELLATION,
            category::TIMEOUT,
            category::RESOURCE,
            category::APPROVAL,
            category::PROTOCOL,
            category::LEDGER,
            category::INTERNAL,
            category::UNKNOWN,
        ],
        "rules": crate::category::CATEGORY_RULES_COUNT,
        "retryPolicy": {
            "maxAttempts": retry_policy::MAX_ATTEMPTS,
            "baseDelayMs": retry_policy::BASE_DELAY_MS,
            "maxDelayMs": retry_policy::MAX_DELAY_MS,
            "jitter": retry_policy::JITTER,
            "retryableRetryModes": retry_policy::RETRYABLE_RETRY_MODES,
            "actionRetryModes": retry_policy::ACTION_RETRY_MODES,
        },
        "nonRetryable": NON_RETRYABLE_CODES,
        "terminal": TERMINAL_CODES,
        "metaKey": "browser-bridge/error",
        "recoverySource": "lib/error-codes.mjs",
    })
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
