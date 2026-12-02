//! 重试建议：退避算法 / 重试计划 —— 对齐 `mcp/error-map.mjs` 的 `RETRY_POLICY`、
//! `retryDelayMs()`、`retryPlan()`。
//!
//! 约束：server **不自动重试**工具调用，只给客户端"建议"（retryable / delayMs / reason）。

use crate::error::classify;

/// 重试策略默认值（与 `RETRY_POLICY` 同值）。
pub mod retry_policy {
    /// 最大尝试次数。
    pub const MAX_ATTEMPTS: u64 = 3;
    /// 基础退避（毫秒）。
    pub const BASE_DELAY_MS: u64 = 250;
    /// 退避上限（毫秒）。
    pub const MAX_DELAY_MS: u64 = 4000;
    /// 是否加确定性抖动。
    pub const JITTER: bool = true;
    /// 可直接自动重试的 recovery.retry 取值。
    pub const RETRYABLE_RETRY_MODES: [&str; 2] = ["yes", "transient"];
    /// "先做动作再重试"的 recovery.retry 取值。
    pub const ACTION_RETRY_MODES: [&str; 2] = ["after-action", "after-fix"];
}

/// 是否值得自动重试（基于码；attempt 固定为 1，server 不自动重试）。
pub fn is_retryable(code: &str) -> bool {
    let classification = classify(code);
    if classification.non_retryable || classification.terminal {
        return false;
    }
    retry_policy::RETRYABLE_RETRY_MODES.contains(&classification.retry.as_str())
}

/// 该错误是否属于"先做动作再重试"（needs-action）。
pub fn needs_action_before_retry(code: &str) -> bool {
    retry_policy::ACTION_RETRY_MODES.contains(&classify(code).retry.as_str())
}

/// 指数退避 + 确定性抖动（与 Node `retryDelayMs` 同算法：同输入同输出，不引入随机源）。
pub fn retry_delay_ms(index: u64, code: &str) -> u64 {
    let raw = retry_policy::BASE_DELAY_MS
        .saturating_mul(1u64 << index.min(20))
        .min(retry_policy::MAX_DELAY_MS);
    if !retry_policy::JITTER {
        return raw;
    }
    let seed_text = format!("{code}:{index}");
    let mut seed: u32 = 0;
    for unit in seed_text.chars() {
        seed = seed.wrapping_mul(31).wrapping_add(unit as u32);
    }
    let factor = 0.85 + f64::from(seed % 300) / 1000.0;
    ((raw as f64 * factor).min(retry_policy::MAX_DELAY_MS as f64)).round() as u64
}

/// 重试计划（客户端可直接照做；server 只建议，不自动重试）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPlan {
    /// 是否可自动重试。
    pub retryable: bool,
    /// 当前尝试次数（固定 1）。
    pub attempt: u64,
    /// 最大尝试次数。
    pub max_attempts: u64,
    /// 建议退避（毫秒）。
    pub delay_ms: u64,
    /// 机器可读原因。
    pub reason: String,
    /// 是否"先做动作再重试"。
    pub needs_action: bool,
    /// 错误大类。
    pub category: &'static str,
}

/// 生成重试计划（attempt 固定为 1，与 Node `errorEnvelope` 的默认一致）。
pub fn retry_plan(code: &str) -> RetryPlan {
    let classification = classify(code);
    let retryable = is_retryable(code);
    let needs_action = !retryable && needs_action_before_retry(code);
    let reason = if !retryable && classification.non_retryable {
        "non-retryable-code".to_string()
    } else if needs_action {
        "needs-action".to_string()
    } else if !retryable {
        format!("recovery-mode-{}", classification.retry)
    } else {
        format!("retryable-{}", classification.retry)
    };
    RetryPlan {
        retryable,
        attempt: 1,
        max_attempts: retry_policy::MAX_ATTEMPTS,
        delay_ms: if retryable {
            retry_delay_ms(0, code)
        } else {
            0
        },
        reason,
        needs_action,
        category: classification.category,
    }
}
