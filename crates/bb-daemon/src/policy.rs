//! 执行策略：
//!
//! 策略由**显式方法表 + 参数**派生（`protocol/methods.json` 不提供
//! deadline/outcome 元数据），得到三类 deadline
//! 与九类 outcome，并对「有副作用的动作」启用超时取消（cancel_at_deadline）。
//!
//! 用途：`bridge::forward` 按策略决定等待预算、超时是否向扩展发 cancel 帧、
//! 以及 outcome 语义（会话收尾/借用/请求人工/整页截图/文件传输）。

use serde_json::Value;

/// 等待预算类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deadline {
    /// 使用调用方 timeoutMs（默认 60s）。
    Standard,
    /// 整页截图/长截图：至少 120s。
    FullPage,
    /// 借用确认：至少 900s（用户可能很久才点）。
    BorrowConfirmation,
}

/// 结果语义类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ordinary,
    SessionStop,
    TabBorrow,
    RequestHelp,
    FullPageCapture,
    EffectAwareInput,
    EffectAwarePage,
    FileTransfer,
}

impl Outcome {
    pub fn is_effect_aware_action(self) -> bool {
        matches!(self, Self::EffectAwareInput | Self::EffectAwarePage)
    }
}

/// 一次命令的执行策略。
#[derive(Debug, Clone, Copy)]
pub struct ExecutionPolicy {
    pub deadline: Deadline,
    pub response_grace: bool,
    pub cancel_at_deadline: bool,
    pub outcome: Outcome,
}

/// 判定方法是否属于「有副作用输入类」（超时取消、效果感知）。
fn input_effect_method(method: &str) -> bool {
    matches!(
        method,
        "click"
            | "click-point"
            | "fill"
            | "press"
            | "select"
            | "hover"
            | "drag"
            | "wheel"
            | "scroll-to"
            | "focus"
            | "blur"
            | "upload"
            | "download"
            | "tab.close"
            | "window.resize"
            | "emulate"
            | "dialog.accept"
            | "dialog.dismiss"
            | "dialog.handle"
            | "request-help"
            | "cooperate.sync"
            | "cooperate.claim"
            | "cooperate.release"
    )
}

/// 判定方法是否属于「页面变更类」。
fn page_effect_method(method: &str) -> bool {
    matches!(
        method,
        "navigate"
            | "navigate-back"
            | "navigate-forward"
            | "reload"
            | "back"
            | "forward"
            | "tab.new"
            | "tab.borrow"
            | "tab.return"
            | "session.start"
            | "session.start_tracked"
            | "session.rebind"
            | "session.stop"
            | "session.stop_all"
            | "window.newAgent"
            | "window.close"
            | "evaluate"
            | "pdf"
            | "video.start"
            | "video.stop"
            | "record.start"
            | "record.stop"
    )
}

/// debug 的可变子动作。
fn debug_mutating(params: &Value) -> Option<bool> {
    let action = params.get("action").and_then(Value::as_str)?;
    Some(matches!(
        action,
        "replay" | "rule_add" | "rule_enable" | "rule_disable" | "rule_remove" | "rule_clear"
    ))
}

fn is_full_page(params: &Value) -> bool {
    let full_page = params
        .get("fullPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mode = params.get("mode").and_then(Value::as_str).unwrap_or("");
    let long = params
        .get("longshot")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    full_page || long || matches!(mode, "full" | "longshot" | "fullpage")
}

/// 计算一次命令的执行策略。
pub fn execution_policy(method: &str, params: &Value) -> ExecutionPolicy {
    let (outcome, deadline) = match method {
        "session.stop" | "session.stop_all" => (Outcome::SessionStop, Deadline::Standard),
        "tab.borrow" => (Outcome::TabBorrow, Deadline::BorrowConfirmation),
        "request-help" => (Outcome::RequestHelp, Deadline::Standard),
        "screenshot" if is_full_page(params) => (Outcome::FullPageCapture, Deadline::FullPage),
        "longshot.start" | "longshot.capture" => (Outcome::FullPageCapture, Deadline::FullPage),
        "download" | "upload" | "transfer.begin" | "transfer.chunk" | "transfer.finish"
        | "transfer.read" => (Outcome::FileTransfer, Deadline::Standard),
        "debug" => match debug_mutating(params) {
            Some(true) => (Outcome::EffectAwarePage, Deadline::Standard),
            _ => (Outcome::Ordinary, Deadline::Standard),
        },
        other if input_effect_method(other) => (Outcome::EffectAwareInput, Deadline::Standard),
        other if page_effect_method(other) => (Outcome::EffectAwarePage, Deadline::Standard),
        _ => (Outcome::Ordinary, Deadline::Standard),
    };
    ExecutionPolicy {
        deadline,
        // 给扩展一次「自己先返回 E_TIMEOUT」的宽限（Node CMD_TIMEOUT_GRACE_MS 同口径）。
        response_grace: true,
        cancel_at_deadline: outcome.is_effect_aware_action()
            || matches!(outcome, Outcome::FullPageCapture),
        outcome,
    }
}

/// 按策略计算实际等待预算（毫秒）。
pub fn deadline_ms(policy: &ExecutionPolicy, requested_ms: u64) -> u64 {
    match policy.deadline {
        Deadline::Standard => requested_ms,
        Deadline::FullPage => requested_ms.max(120_000),
        Deadline::BorrowConfirmation => requested_ms.max(900_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mutating_window_emulate_and_tab_close_keep_effect_aware_policy() {
        for method in ["window.resize", "emulate", "tab.close"] {
            let policy = execution_policy(method, &Value::Null);
            assert_eq!(policy.outcome, Outcome::EffectAwareInput, "{method}");
            assert!(policy.outcome.is_effect_aware_action(), "{method}");
            assert!(policy.cancel_at_deadline, "{method}");
        }
    }

    #[test]
    fn mutating_debug_subactions_are_effect_aware_page_but_reads_are_ordinary() {
        for action in [
            "replay",
            "rule_add",
            "rule_enable",
            "rule_disable",
            "rule_remove",
        ] {
            let policy = execution_policy("debug", &json!({"action": action}));
            assert_eq!(policy.outcome, Outcome::EffectAwarePage, "{action}");
            assert!(policy.cancel_at_deadline, "{action}");
        }
        let read = execution_policy("debug", &json!({"action": "request"}));
        assert_eq!(read.outcome, Outcome::Ordinary);
        assert!(!read.cancel_at_deadline);
    }

    #[test]
    fn full_page_and_borrow_get_bigger_deadlines() {
        let full = execution_policy("screenshot", &json!({"fullPage": true}));
        assert_eq!(full.outcome, Outcome::FullPageCapture);
        assert_eq!(deadline_ms(&full, 5_000), 120_000);
        let borrow = execution_policy("tab.borrow", &Value::Null);
        assert_eq!(borrow.deadline, Deadline::BorrowConfirmation);
        assert_eq!(deadline_ms(&borrow, 5_000), 900_000);
    }

    #[test]
    fn classify_common_outcomes() {
        assert_eq!(
            execution_policy("session.stop", &Value::Null).outcome,
            Outcome::SessionStop
        );
        assert_eq!(
            execution_policy("request-help", &Value::Null).outcome,
            Outcome::RequestHelp
        );
        assert_eq!(
            execution_policy("download", &Value::Null).outcome,
            Outcome::FileTransfer
        );
        assert_eq!(
            execution_policy("observe", &Value::Null).outcome,
            Outcome::Ordinary
        );
        assert_eq!(
            execution_policy("navigate", &Value::Null).outcome,
            Outcome::EffectAwarePage
        );
        assert_eq!(
            execution_policy("click", &Value::Null).outcome,
            Outcome::EffectAwareInput
        );
    }
}
