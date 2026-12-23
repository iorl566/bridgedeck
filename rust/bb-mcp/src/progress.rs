//! `tools/call` 进度通知（`mcp/progress.mjs` 的简化移植）：带 `_meta.progressToken` 时
//! 发送 `notifications/progress`（开始 + 结束两条）并在结果里附进度元数据。
//!
//! 与现有实现的差异：不做按 `intervalMs` 的周期心跳（工具调用是同步阻塞的，
//! 没有可插入心跳的事件循环），只发 start / final 两条；`skipped` 恒为 0。

use serde_json::{json, Value};

use crate::config::Runtime;
use crate::tools::Contract;

/// 进度档位预设（class / delays / max / label）。
#[derive(Debug, Clone)]
pub struct ProgressPolicy {
    /// 工具名。
    pub tool: String,
    /// 档位（stream / observe / interactive / fast）。
    pub class: String,
    /// 首个心跳延迟（毫秒；仅声明）。
    pub first_delay_ms: u64,
    /// 心跳间隔（毫秒；仅声明）。
    pub interval_ms: u64,
    /// 单次调用最多通知条数。
    pub max_notifications: u64,
    /// 档位中文标签（用于通知文案）。
    pub label: String,
}

fn label_for(class: &str) -> &'static str {
    match class {
        "stream" => "大任务",
        "observe" => "观察/读取",
        "interactive" => "交互动作",
        _ => "查询",
    }
}

/// 解析工具进度档位（来自冻结的 `tools/list` 条目 + 环境上限）。
pub fn policy_for(
    contract: &Contract,
    tool_name: &str,
    runtime: &Runtime,
) -> Option<ProgressPolicy> {
    let entry = contract
        .list_entries
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(tool_name))?;
    let meta = entry
        .get("_meta")
        .and_then(|meta| meta.get("browser-bridge/progress"))?;
    let class = meta.get("class").and_then(Value::as_str)?.to_string();
    let interval_ms = meta.get("intervalMs").and_then(Value::as_u64).unwrap_or(0);
    let first_delay_ms = meta
        .get("firstDelayMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let preset_max = meta
        .get("maxNotifications")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let max_notifications = preset_max.min(runtime.progress_max_notifications);
    Some(ProgressPolicy {
        tool: tool_name.to_string(),
        class,
        first_delay_ms,
        interval_ms,
        max_notifications,
        label: label_for(meta.get("class").and_then(Value::as_str).unwrap_or("fast")).to_string(),
    })
}

/// 从 `params._meta.progressToken` 取令牌（string 1..=128 / 有限数字）。
pub fn token_from(params: &Value) -> Option<Value> {
    let token = params.get("_meta")?.get("progressToken")?;
    match token {
        Value::Number(number) if number.as_f64().map(f64::is_finite).unwrap_or(false) => {
            Some(token.clone())
        }
        Value::String(text) => {
            let length = text.encode_utf16().count();
            if (1..=128).contains(&length) {
                Some(token.clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 一次调用的进度会话（只记录元数据；通知由调用方写入）。
#[derive(Debug, Clone)]
pub struct ProgressSession {
    /// 工具名。
    pub tool: String,
    /// 档位。
    pub class: String,
    /// 档位标签。
    pub label: String,
    /// 是否真正启用（令牌合法且未关闭）。
    pub enabled: bool,
    /// 令牌。
    pub token: Option<Value>,
    /// 已发通知数。
    pub emitted: u64,
    /// 最终阶段（done / error / cancelled）。
    pub final_phase: Option<&'static str>,
    /// 单次上限。
    pub max_notifications: u64,
    /// 首个心跳延迟。
    pub first_delay_ms: u64,
    /// 心跳间隔。
    pub interval_ms: u64,
}

impl ProgressSession {
    /// 创建会话；`token` 为 None 或进度关闭时 enabled=false（所有通知 no-op）。
    pub fn new(policy: &ProgressPolicy, token: Option<Value>, enabled: bool) -> Self {
        let usable = token.is_some() && enabled;
        Self {
            tool: policy.tool.clone(),
            class: policy.class.clone(),
            label: policy.label.clone(),
            enabled: usable,
            token,
            emitted: 0,
            final_phase: None,
            max_notifications: policy.max_notifications,
            first_delay_ms: policy.first_delay_ms,
            interval_ms: policy.interval_ms,
        }
    }

    /// 构造一条 `notifications/progress` 消息（不改变计数；调用方决定是否入队）。
    fn notification(&self, phase: &str, progress: u64, message: String, elapsed_ms: u64) -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": self.token,
                "progress": progress,
                "message": message,
                "_meta": {
                    "browser-bridge/progress": {
                        "tool": self.tool,
                        "class": self.class,
                        "phase": phase,
                        "elapsedMs": elapsed_ms,
                    }
                }
            }
        })
    }

    /// 开始：发出 progress=0 的通知。
    pub fn start(&mut self, elapsed_ms: u64) -> Option<Value> {
        if !self.enabled {
            return None;
        }
        let message = format!("{} 开始执行（{}）", self.tool, self.label);
        let notification = self.notification("start", 0, message, elapsed_ms);
        self.emitted += 1;
        Some(notification)
    }

    /// 完成：发出最终通知（progress = 已耗时毫秒）。
    pub fn finish(&mut self, elapsed_ms: u64) -> Option<Value> {
        if !self.enabled {
            return None;
        }
        self.final_phase = Some("done");
        let message = format!("{} 完成（{elapsed_ms}ms）", self.tool);
        let notification = self.notification("final", elapsed_ms, message, elapsed_ms);
        self.emitted += 1;
        Some(notification)
    }

    /// 失败：发出最终通知（阶段 error）。
    pub fn fail(&mut self, code: &str, elapsed_ms: u64) -> Option<Value> {
        if !self.enabled {
            return None;
        }
        self.final_phase = Some("error");
        let message = format!("{} 失败：{code}", self.tool);
        let notification = self.notification("final", elapsed_ms, message, elapsed_ms);
        self.emitted += 1;
        Some(notification)
    }

    /// `tools/call` 结果里的进度元数据（`progressResultMeta`）。
    pub fn result_meta(&self, elapsed_ms: u64) -> Value {
        json!({
            "enabled": self.enabled,
            "class": self.class,
            "emitted": self.emitted,
            "skipped": 0,
            "finalPhase": self.final_phase,
            "elapsedMs": elapsed_ms,
            "maxNotifications": self.max_notifications,
            "firstDelayMs": self.first_delay_ms,
            "intervalMs": self.interval_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::contract;

    #[test]
    fn token_shapes() {
        assert_eq!(
            token_from(&json!({"_meta": {"progressToken": "abc"}})),
            Some(json!("abc"))
        );
        assert_eq!(
            token_from(&json!({"_meta": {"progressToken": 7}})),
            Some(json!(7))
        );
        assert_eq!(token_from(&json!({"_meta": {"progressToken": ""}})), None);
        assert_eq!(
            token_from(&json!({"_meta": {"progressToken": "x".repeat(129)}})),
            None
        );
        assert_eq!(token_from(&json!({"_meta": {"progressToken": true}})), None);
        assert_eq!(token_from(&json!({})), None);
    }

    #[test]
    fn policy_comes_from_frozen_tool_entries() {
        let runtime = Runtime::for_home("target-test-home");
        let observe = policy_for(contract(), "browser_observe", &runtime).expect("observe policy");
        assert_eq!(observe.class, "observe");
        assert_eq!(observe.label, "观察/读取");
        assert_eq!(observe.max_notifications, 64);
        assert_eq!(observe.first_delay_ms, 400);
        let stream = policy_for(contract(), "browser_screenshot", &runtime).expect("stream policy");
        assert_eq!(stream.class, "stream");
        assert_eq!(stream.label, "大任务");
        assert_eq!(stream.max_notifications, 240);
        assert!(policy_for(contract(), "nope", &runtime).is_none());
    }

    #[test]
    fn session_emits_start_and_final_only_when_enabled() {
        let runtime = Runtime::for_home("target-test-home");
        let policy = policy_for(contract(), "browser_observe", &runtime).unwrap();
        let mut session = ProgressSession::new(&policy, Some(json!("tok")), true);
        assert_eq!(session.result_meta(5)["enabled"], true);
        assert_eq!(session.result_meta(5)["finalPhase"], Value::Null);
        let start = session.start(0).expect("start");
        assert_eq!(start["params"]["progress"], 0);
        assert_eq!(start["params"]["progressToken"], "tok");
        assert_eq!(
            start["params"]["message"],
            "browser_observe 开始执行（观察/读取）"
        );
        assert_eq!(
            start["params"]["_meta"]["browser-bridge/progress"]["phase"],
            "start"
        );
        let finish = session.finish(12).expect("finish");
        assert_eq!(finish["params"]["progress"], 12);
        assert_eq!(finish["params"]["message"], "browser_observe 完成（12ms）");
        assert_eq!(
            finish["params"]["_meta"]["browser-bridge/progress"]["phase"],
            "final"
        );
        let meta = session.result_meta(12);
        assert_eq!(meta["emitted"], 2);
        assert_eq!(meta["finalPhase"], "done");
        assert_eq!(meta["class"], "observe");

        let mut disabled = ProgressSession::new(&policy, None, true);
        assert!(disabled.start(0).is_none());
        assert!(disabled.finish(1).is_none());
        let meta = disabled.result_meta(1);
        assert_eq!(meta["enabled"], false);
        assert_eq!(meta["emitted"], 0);
        assert_eq!(meta["finalPhase"], Value::Null);
    }
}
