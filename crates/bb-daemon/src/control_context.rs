//! 协作上下文（P7 深度）：记录 `cooperate.sync` 发放的 `context_id`，并在后续动作
//! 携带 `context` 参数时做 daemon 侧校验。
//!
//! 语义：
//! - `cooperate.sync` 成功后，daemon 记录 `context_id → (tab, session, epoch, issuedAt)`；
//! - 动作带 `context` 时校验：未知 / 会话不匹配 / tab 不匹配 / **epoch 已变化（控制权转移后
//!    上下文失效）** → `E_CONTROL_CONTEXT_INVALID`；
//! - 会话结束时清理；控制权变动通过 epoch 比较自然失效，不需要显式广播。
//!
//! 不做完整 scope 仲裁，只做上下文签发与失效。

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::state::now_ms;

#[derive(Clone, Debug)]
pub struct ContextRecord {
    pub tab_id: u64,
    pub session: String,
    pub epoch: u64,
    pub issued_at: i64,
}

#[derive(Default)]
pub struct ContextRegistry {
    contexts: Mutex<HashMap<String, ContextRecord>>,
    /// `cooperate.sync` 发放的一次性基线令牌（observation）。
    observations: Mutex<HashMap<String, ObservationRecord>>,
}

#[derive(Clone, Debug)]
pub struct ObservationRecord {
    pub tab_id: u64,
    pub session: String,
    pub epoch: u64,
    pub issued_at: i64,
    pub used: bool,
}

impl ContextRegistry {
    pub fn new() -> Self {
        Self {
            contexts: Mutex::new(HashMap::new()),
            observations: Mutex::new(HashMap::new()),
        }
    }

    /// 记录一次 sync 发放的 context。
    pub fn record(&self, context_id: &str, tab_id: u64, session: &str, epoch: u64) {
        let mut contexts = self
            .contexts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        contexts.insert(
            context_id.to_string(),
            ContextRecord {
                tab_id,
                session: session.to_string(),
                epoch,
                issued_at: now_ms(),
            },
        );
    }

    /// 校验动作携带的 context；失败返回稳定原因（映射到 E_CONTROL_CONTEXT_INVALID）。
    pub fn validate(
        &self,
        context_id: &str,
        tab_id: u64,
        session: &str,
        current_epoch: u64,
    ) -> Result<(), &'static str> {
        let contexts = self
            .contexts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(record) = contexts.get(context_id) else {
            return Err("unknown_context");
        };
        if record.session != session {
            return Err("session_mismatch");
        }
        if record.tab_id != tab_id {
            return Err("tab_mismatch");
        }
        if record.epoch != current_epoch {
            return Err("control_context_invalid");
        }
        Ok(())
    }

    /// 记录一次 sync 发放的 observation；同一 (session, tab) 的旧 observation 立即失效。
    pub fn record_observation(&self, observation_id: &str, tab_id: u64, session: &str, epoch: u64) {
        let mut observations = self
            .observations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for record in observations.values_mut() {
            if record.tab_id == tab_id && record.session == session {
                record.used = true;
            }
        }
        observations.insert(
            observation_id.to_string(),
            ObservationRecord {
                tab_id,
                session: session.to_string(),
                epoch,
                issued_at: now_ms(),
                used: false,
            },
        );
    }

    /// 消费 observation（一次性）。失败返回稳定原因（映射到 E_CONTROL_CONTEXT_INVALID）。
    pub fn consume_observation(
        &self,
        observation_id: &str,
        tab_id: u64,
        session: &str,
        current_epoch: u64,
    ) -> Result<(), &'static str> {
        let mut observations = self
            .observations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(record) = observations.get_mut(observation_id) else {
            return Err("observation_unknown");
        };
        if record.used {
            return Err("observation_consumed");
        }
        if record.session != session {
            return Err("session_mismatch");
        }
        if record.tab_id != tab_id {
            return Err("tab_mismatch");
        }
        if record.epoch != current_epoch {
            return Err("control_context_invalid");
        }
        record.used = true;
        Ok(())
    }

    /// observation 是否由本 daemon 发放过（`depends_on` 校验用）。
    pub fn observation_known(&self, observation_id: &str) -> bool {
        self.observations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains_key(observation_id)
    }

    /// 从 `cooperate.sync` 的响应里提取 observation_id。
    pub fn extract_sync_observation(value: &Value) -> Option<String> {
        value
            .pointer("/result/observation_id")
            .or_else(|| value.pointer("/observation_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    pub fn remove_session(&self, session: &str) {
        let mut contexts = self
            .contexts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        contexts.retain(|_, record| record.session != session);
        let mut observations = self
            .observations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        observations.retain(|_, record| record.session != session);
    }

    pub fn len(&self) -> usize {
        self.contexts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 从 `cooperate.sync` 的响应里提取 context_id（`result.context_id`）。
    pub fn extract_sync_context(value: &Value) -> Option<String> {
        value
            .pointer("/result/context_id")
            .or_else(|| value.pointer("/context_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    /// 错误信封（与其它控制类错误同形）。
    pub fn error_response(reason: &str) -> Value {
        json!({
            "ok": false,
            "error": {
                "code": "E_CONTROL_CONTEXT_INVALID",
                "message": "控制权上下文无效或已过期，请重新 cooperate sync",
                "data": {"reason": reason},
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_validates_context() {
        let registry = ContextRegistry::new();
        registry.record("ctx1", 42, "s1", 7);
        assert!(registry.validate("ctx1", 42, "s1", 7).is_ok());
        assert_eq!(
            registry.validate("ctx1", 42, "s2", 7).expect_err("session"),
            "session_mismatch"
        );
        assert_eq!(
            registry.validate("ctx1", 43, "s1", 7).expect_err("tab"),
            "tab_mismatch"
        );
        assert_eq!(
            registry.validate("ctx1", 42, "s1", 8).expect_err("epoch"),
            "control_context_invalid"
        );
        assert_eq!(
            registry.validate("nope", 42, "s1", 7).expect_err("unknown"),
            "unknown_context"
        );
    }

    #[test]
    fn extracts_and_clears_session() {
        let value = json!({"ok": true, "result": {"context_id": "ctx9"}});
        assert_eq!(
            ContextRegistry::extract_sync_context(&value),
            Some("ctx9".to_string())
        );
        assert_eq!(ContextRegistry::extract_sync_context(&json!({})), None);
        let registry = ContextRegistry::new();
        registry.record("ctx1", 1, "s1", 1);
        registry.record("ctx2", 1, "s2", 1);
        registry.remove_session("s1");
        assert_eq!(registry.len(), 1);
        assert!(registry.validate("ctx1", 1, "s1", 1).is_err());
    }

    #[test]
    fn observation_is_single_use_and_rotated_by_sync() {
        let registry = ContextRegistry::new();
        registry.record_observation("o1", 42, "s1", 7);
        assert!(registry.observation_known("o1"));
        assert!(registry.consume_observation("o1", 42, "s1", 7).is_ok());
        assert_eq!(
            registry
                .consume_observation("o1", 42, "s1", 7)
                .expect_err("used"),
            "observation_consumed"
        );
        // 新 sync 让同 tab 的旧 observation 失效。
        registry.record_observation("o2", 42, "s1", 7);
        assert_eq!(
            registry
                .consume_observation("o1", 42, "s1", 7)
                .expect_err("old"),
            "observation_consumed"
        );
        assert!(registry.consume_observation("o2", 42, "s1", 7).is_ok());
        registry.record_observation("o3", 42, "s1", 7);
        registry.remove_session("s1");
        assert!(
            !registry.observation_known("o3"),
            "会话结束后 observation 必须清理"
        );
    }

    #[test]
    fn observation_rejects_unknown_session_tab_epoch() {
        let registry = ContextRegistry::new();
        assert_eq!(
            registry
                .consume_observation("nope", 1, "s1", 1)
                .expect_err("unknown"),
            "observation_unknown"
        );
        registry.record_observation("o1", 1, "s1", 1);
        assert_eq!(
            registry
                .consume_observation("o1", 1, "s2", 1)
                .expect_err("session"),
            "session_mismatch"
        );
        assert_eq!(
            registry
                .consume_observation("o1", 2, "s1", 1)
                .expect_err("tab"),
            "tab_mismatch"
        );
        assert_eq!(
            registry
                .consume_observation("o1", 1, "s1", 2)
                .expect_err("epoch"),
            "control_context_invalid"
        );
        let value = json!({"ok": true, "result": {"observation_id": "o9"}});
        assert_eq!(
            ContextRegistry::extract_sync_observation(&value),
            Some("o9".to_string())
        );
        assert_eq!(ContextRegistry::extract_sync_observation(&json!({})), None);
    }
}
