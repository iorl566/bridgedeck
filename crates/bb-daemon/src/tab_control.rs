//! Tab 控制权与租约（P4：对齐 Node `daemon/tab-controls.js` + `control-ops.js`）。
//!
//! 语义（与 Node 一致）：
//! - 每个 tab 有一个控制权状态：`primary`（主会话）、`holder`（当前持有者，可为空）、
//!    `epoch`（每次转移自增，用于乐观并发）、`mode`（open/shared/exclusive）、`sessions`。
//! - `claim`：无人持有 → 获得（epoch+1）；自己已持有 → 续租；他人持有但自己是 primary →
//!    收回（preempted=旧持有者）；否则 `E_CONTROL_BUSY`；`expectEpoch` 不匹配 → `E_CONTROL_STALE`。
//! - `release`：仅持有者可释放；否则 `E_CONTROL_NOT_HELD`。
//! - 租约：`leaseMs > 0` 时到期自动回落到 primary（epoch+1，history 记 lease_expired）。
//! - `handoff`：持有者把控制权转交给同 tab 的其他会话。
//!
//! 错误码沿用协议 `protocol/errors.json`：E_CONTROL_BUSY / E_CONTROL_NOT_HELD / E_CONTROL_STALE / E_BAD_ARG。

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::state::now_ms;

#[derive(Clone, Debug)]
pub struct Waiter {
    pub session: String,
    pub lease_ms: i64,
    pub priority: u64,
    pub requested_at_ms: i64,
    /// 0 表示不超时；否则到期后惰性清理。
    pub expires_at_ms: i64,
}

/// 等待者最长排队时间（未显式指定 queueTimeoutMs 时）。
const WAITER_TTL_MS: i64 = 60_000;
/// 单次租约上限（防御异常大 leaseMs）。
const MAX_LEASE_MS: i64 = 30 * 60_000;

#[derive(Clone, Debug)]
pub struct TabControl {
    pub mode: String,
    pub epoch: u64,
    pub primary: String,
    pub holder: Option<String>,
    pub holder_priority: u64,
    pub lease_ms: i64,
    pub lease_until_ms: i64,
    pub lease_renewals: u32,
    pub sessions: Vec<String>,
    pub waiters: Vec<Waiter>,
    pub last_transition: Option<String>,
    pub history: Vec<Value>,
}

impl TabControl {
    fn new(primary: String) -> Self {
        Self {
            mode: "open".to_string(),
            epoch: 1,
            holder: Some(primary.clone()),
            primary,
            holder_priority: 0,
            lease_ms: 0,
            lease_until_ms: 0,
            lease_renewals: 0,
            sessions: Vec::new(),
            waiters: Vec::new(),
            last_transition: Some("created".to_string()),
            history: Vec::new(),
        }
    }

    fn push_history(&mut self, transition: &str, actor: &str, detail: Value) {
        self.last_transition = Some(transition.to_string());
        self.history.push(json!({
            "transition": transition,
            "actor": actor,
            "at": now_ms(),
            "epoch": self.epoch,
            "detail": detail,
        }));
        while self.history.len() > 20 {
            self.history.remove(0);
        }
    }

    fn expire(&mut self) {
        let now = now_ms();
        // 惰性清理超时等待者（显式 queueTimeoutMs 优先；否则默认 60s）。
        self.waiters.retain(|waiter| {
            if waiter.expires_at_ms > 0 {
                now < waiter.expires_at_ms
            } else {
                now.saturating_sub(waiter.requested_at_ms) < WAITER_TTL_MS
            }
        });
        if self.holder.is_some() && self.lease_until_ms > 0 && now >= self.lease_until_ms {
            let previous = self.holder.take();
            self.epoch += 1;
            self.lease_until_ms = 0;
            self.lease_renewals = 0;
            self.holder_priority = 0;
            let granted = self.grant_next_waiter("lease_expired");
            if !granted {
                self.holder = if self.sessions.contains(&self.primary) {
                    Some(self.primary.clone())
                } else {
                    self.sessions.last().cloned()
                };
            }
            self.push_history(
                "lease_expired",
                previous.as_deref().unwrap_or("unknown"),
                json!({"released": previous, "grantedTo": self.holder}),
            );
        }
    }

    /// 把控制权按优先级（高者先）→ 请求时间（FIFO）交给下一个等待者。
    fn grant_next_waiter(&mut self, reason: &str) -> bool {
        if self.waiters.is_empty() {
            return false;
        }
        self.waiters.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then(left.requested_at_ms.cmp(&right.requested_at_ms))
        });
        let waiter = self.waiters.remove(0);
        self.holder = Some(waiter.session.clone());
        self.holder_priority = waiter.priority;
        self.epoch += 1;
        self.lease_renewals = 0;
        let lease = waiter.lease_ms.clamp(0, MAX_LEASE_MS);
        self.lease_ms = lease;
        self.lease_until_ms = if lease > 0 { now_ms() + lease } else { 0 };
        self.push_history(
            "granted",
            &waiter.session,
            json!({"reason": reason, "fromQueue": true, "priority": waiter.priority}),
        );
        true
    }

    fn lease_remaining(&self) -> i64 {
        (self.lease_until_ms - now_ms()).max(0)
    }

    pub fn view(&self, tab_id: u64) -> Value {
        json!({
            "tabId": tab_id,
            "mode": self.mode,
            "epoch": self.epoch,
            "primary": self.primary,
            "holder": self.holder,
            "shared": self.sessions.len() > 1,
            "sessionCount": self.sessions.len(),
            "sessions": self.sessions,
            "waiters": self
                .waiters
                .iter()
                .enumerate()
                .map(|(index, waiter)| {
                    json!({
                        "session": waiter.session,
                        "priority": waiter.priority,
                        "position": index + 1,
                    })
                })
                .collect::<Vec<_>>(),
            "waiterCount": self.waiters.len(),
            "holderPriority": self.holder_priority,
            "leaseRenewals": self.lease_renewals,
            "leaseMs": self.lease_ms,
            "leaseExpiresAt": self.lease_until_ms,
            "leaseRemainingMs": self.lease_remaining(),
            "lastTransition": self.last_transition,
            "history": self.history,
        })
    }
}

pub struct ControlRegistry {
    controls: Mutex<HashMap<u64, TabControl>>,
}

impl Default for ControlRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlRegistry {
    pub fn new() -> Self {
        Self {
            controls: Mutex::new(HashMap::new()),
        }
    }

    fn with_control<R>(
        &self,
        tab_id: u64,
        session: &str,
        body: impl FnOnce(&mut TabControl) -> R,
    ) -> R {
        let mut controls = self
            .controls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let control = controls
            .entry(tab_id)
            .or_insert_with(|| TabControl::new(session.to_string()));
        if !control.sessions.iter().any(|value| value == session) {
            control.sessions.push(session.to_string());
        }
        if control.primary.is_empty() {
            control.primary = session.to_string();
        }
        control.expire();
        body(control)
    }

    /// 当前 tab 控制权 epoch（不存在时按新 tab 建立，返回 1）。
    pub fn epoch(&self, tab_id: u64, session: &str) -> u64 {
        self.with_control(tab_id, session, |control| control.epoch)
    }

    /// 会话加入 tab 时登记（幂等）。
    pub fn register(&self, tab_id: u64, session: &str) {
        self.with_control(tab_id, session, |_control| {});
    }

    /// 会话退出时解绑（holder 回落到 primary 或剩余会话；无人则删除 tab 状态）。
    pub fn detach_session(&self, tab_id: u64, session: &str) {
        let mut controls = self
            .controls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(control) = controls.get_mut(&tab_id) else {
            return;
        };
        control.sessions.retain(|value| value != session);
        control.waiters.retain(|waiter| waiter.session != session);
        let was_holder = control.holder.as_deref() == Some(session);
        if was_holder {
            control.holder = None;
        }
        if control.sessions.is_empty() {
            controls.remove(&tab_id);
            return;
        }
        if control.primary == session {
            control.primary = control.sessions[0].clone();
        }
        if control.holder.is_none() && !control.grant_next_waiter("holder_detached") {
            control.holder = Some(control.primary.clone());
            control.holder_priority = 0;
            control.lease_renewals = 0;
            control.epoch += 1;
        }
        control.push_history(
            "session_detached",
            session,
            json!({"wasHolder": was_holder}),
        );
    }

    /// `session.control_status`
    pub fn status(&self, tab_id: u64, session: &str) -> Value {
        self.with_control(tab_id, session, |control| {
            let view = control.view(tab_id);
            let holds = control.holder.as_deref() == Some(session);
            json!({
                "sessionId": session,
                "tabId": tab_id,
                "control": view,
                "mode": control.mode,
                "epoch": control.epoch,
                "primary": control.primary,
                "holder": control.holder,
                "shared": control.sessions.len() > 1,
                "sessionCount": control.sessions.len(),
                "sessions": control.sessions,
                "leaseRemainingMs": control.lease_remaining(),
                "holdsControl": holds,
            })
        })
    }

    /// `session.claim_control`
    ///
    /// 深度（P7 续）：`queue` 为 true 时，他人持有时进入 FIFO 等待队列（释放/交接/过期后自动授予）；
    /// `preempt` 为 true 时允许显式抢占（默认仅 primary 可抢占）。
    /// `session.claim_control`
    ///
    /// 仲裁 v2（P7 深度）：
    /// - `queue`：他人持有时进入等待队列；按 `priority` 高者优先、同优先级 FIFO；
    /// - `queueTimeoutMs`：排队超时（0/缺省 = 60s）；
    /// - `priority`：请求者优先级（0 最低）；`preempt` 允许抢占，但非 primary 必须优先级更高；
    /// - 租约 `leaseMs` 上限 30 分钟；续租计入 `leaseRenewals`。
    #[allow(clippy::too_many_arguments)]
    pub fn claim(
        &self,
        tab_id: u64,
        session: &str,
        lease_ms: Option<u64>,
        expect_epoch: Option<u64>,
        queue: bool,
        queue_timeout_ms: Option<u64>,
        priority: u64,
        preempt: bool,
    ) -> Result<Value, (&'static str, String)> {
        self.with_control(tab_id, session, |control| {
            if let Some(expected) = expect_epoch {
                if expected != control.epoch {
                    return Err((
                        "E_CONTROL_STALE",
                        format!("epoch 已变化（期望 {expected}，当前 {}）", control.epoch),
                    ));
                }
            }
            let mut renewed = false;
            let mut acquired = false;
            let mut preempted: Option<String> = None;
            let mut queued = false;
            match control.holder.clone() {
                Some(holder) if holder == session => renewed = true,
                None => acquired = true,
                Some(holder) => {
                    let allowed_preempt = control.primary == session
                        || (preempt && priority > control.holder_priority);
                    if allowed_preempt {
                        preempted = Some(holder);
                        acquired = true;
                    } else if queue {
                        control.waiters.retain(|waiter| waiter.session != session);
                        let now = now_ms();
                        let timeout = queue_timeout_ms
                            .map(|value| i64::try_from(value).unwrap_or(WAITER_TTL_MS))
                            .filter(|value| *value > 0)
                            .unwrap_or(WAITER_TTL_MS);
                        control.waiters.push(Waiter {
                            session: session.to_string(),
                            lease_ms: lease_ms
                                .filter(|value| *value > 0)
                                .and_then(|value| i64::try_from(value).ok())
                                .unwrap_or(0)
                                .min(MAX_LEASE_MS),
                            priority,
                            requested_at_ms: now,
                            expires_at_ms: now.saturating_add(timeout),
                        });
                        control.waiters.sort_by(|left, right| {
                            right
                                .priority
                                .cmp(&left.priority)
                                .then(left.requested_at_ms.cmp(&right.requested_at_ms))
                        });
                        queued = true;
                    } else {
                        return Err((
                            "E_CONTROL_BUSY",
                            format!(
                                "tab {tab_id} 的控制权被 {} 持有（priority={}，leaseRemainingMs={}）",
                                control.holder.clone().unwrap_or_default(),
                                control.holder_priority,
                                control.lease_remaining()
                            ),
                        ));
                    }
                }
            }
            if queued {
                let position = control
                    .waiters
                    .iter()
                    .position(|waiter| waiter.session == session)
                    .map(|index| index + 1);
                control.push_history(
                    "queued",
                    session,
                    json!({"holder": control.holder, "position": position, "priority": priority}),
                );
            } else if acquired || renewed {
                control.waiters.retain(|waiter| waiter.session != session);
                control.holder = Some(session.to_string());
                control.holder_priority = priority;
                control.epoch += 1;
                if renewed {
                    control.lease_renewals = control.lease_renewals.saturating_add(1);
                } else {
                    control.lease_renewals = 0;
                }
                if let Some(lease) = lease_ms.filter(|value| *value > 0) {
                    let lease = i64::try_from(lease).unwrap_or(MAX_LEASE_MS).min(MAX_LEASE_MS);
                    control.lease_ms = lease;
                    control.lease_until_ms = now_ms() + lease;
                }
                let transition = if renewed {
                    "renewed"
                } else if preempted.is_some() {
                    "preempted"
                } else {
                    "acquired"
                };
                control.push_history(
                    transition,
                    session,
                    json!({"preempted": preempted, "priority": priority}),
                );
            }
            let view = control.view(tab_id);
            let position = control
                .waiters
                .iter()
                .position(|waiter| waiter.session == session)
                .map(|index| index + 1);
            Ok(json!({
                "sessionId": session,
                "tabId": tab_id,
                "control": view,
                "epoch": control.epoch,
                "holder": control.holder,
                "holderPriority": control.holder_priority,
                "leaseRenewals": control.lease_renewals,
                "acquired": acquired,
                "renewed": renewed,
                "preempted": preempted,
                "queued": queued,
                "queuePosition": position,
                "priority": priority,
                "holdsControl": control.holder.as_deref() == Some(session),
            }))
        })
    }

    /// `session.release_control`
    pub fn release(
        &self,
        tab_id: u64,
        session: &str,
        expect_epoch: Option<u64>,
    ) -> Result<Value, (&'static str, String)> {
        self.with_control(tab_id, session, |control| {
            if let Some(expected) = expect_epoch {
                if expected != control.epoch {
                    return Err((
                        "E_CONTROL_STALE",
                        format!("epoch 已变化（期望 {expected}，当前 {}）", control.epoch),
                    ));
                }
            }
            if control.holder.as_deref() != Some(session) {
                return Err((
                    "E_CONTROL_NOT_HELD",
                    format!("会话 {session} 未持有 tab {tab_id} 的控制权"),
                ));
            }
            control.holder = None;
            control.holder_priority = 0;
            control.lease_renewals = 0;
            control.lease_until_ms = 0;
            control.epoch += 1;
            let granted = control.grant_next_waiter("released");
            control.push_history(
                "released",
                session,
                json!({"grantedTo": if granted { control.holder.clone() } else { None }}),
            );
            let view = control.view(tab_id);
            Ok(json!({
                "sessionId": session,
                "tabId": tab_id,
                "control": view,
                "epoch": control.epoch,
                "holder": control.holder,
                "grantedTo": if granted { control.holder.clone() } else { None },
                "holdsControl": false,
            }))
        })
    }

    /// `session.control_mode`
    pub fn set_mode(
        &self,
        tab_id: u64,
        session: &str,
        mode: &str,
    ) -> Result<Value, (&'static str, String)> {
        const MODES: [&str; 3] = ["open", "shared", "exclusive"];
        if !MODES.contains(&mode) {
            return Err((
                "E_BAD_ARG",
                format!("control_mode 只支持 {}；收到 '{mode}'", MODES.join("|")),
            ));
        }
        self.with_control(tab_id, session, |control| {
            control.mode = mode.to_string();
            control.epoch += 1;
            control.push_history("mode_changed", session, json!({"mode": mode}));
            let view = control.view(tab_id);
            Ok(json!({
                "sessionId": session,
                "tabId": tab_id,
                "control": view,
                "mode": mode,
                "epoch": control.epoch,
            }))
        })
    }

    /// `session.handoff`
    pub fn handoff(
        &self,
        tab_id: u64,
        session: &str,
        target_session: &str,
    ) -> Result<Value, (&'static str, String)> {
        self.with_control(tab_id, session, |control| {
            if control.holder.as_deref() != Some(session) {
                return Err((
                    "E_CONTROL_NOT_HELD",
                    format!("会话 {session} 未持有 tab {tab_id} 的控制权"),
                ));
            }
            if !control.sessions.iter().any(|value| value == target_session) {
                return Err((
                    "E_BAD_ARG",
                    format!("目标会话 {target_session} 不在 tab {tab_id} 上"),
                ));
            }
            control.holder = Some(target_session.to_string());
            control.holder_priority = 0;
            control.lease_renewals = 0;
            // 交接后新 holder 不继承旧租约；目标若在等待队列里必须出队（否则违反 I3 不变量）。
            control.lease_ms = 0;
            control.lease_until_ms = 0;
            control
                .waiters
                .retain(|waiter| waiter.session != target_session);
            control.epoch += 1;
            control.push_history(
                "handoff",
                session,
                json!({"from": session, "to": target_session}),
            );
            let view = control.view(tab_id);
            Ok(json!({
                "sessionId": session,
                "tabId": tab_id,
                "control": view,
                "epoch": control.epoch,
                "holder": target_session,
                "from": session,
                "to": target_session,
                "holdsControl": false,
            }))
        })
    }

    /// 测试/诊断：当前 tab 数。
    pub fn len(&self) -> usize {
        self.controls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_status_release_roundtrip() {
        let registry = ControlRegistry::new();
        let status = registry.status(42, "s1");
        assert_eq!(status["holdsControl"], true, "{status}");
        assert_eq!(status["epoch"], 1);

        let claim = registry
            .claim(42, "s1", Some(5_000), None, false, None, 0, false)
            .expect("claim");
        assert_eq!(claim["renewed"], true, "{claim}");
        assert!(claim["epoch"].as_u64().unwrap() > 1);

        let s2 = registry
            .claim(42, "s2", None, None, false, None, 0, false)
            .expect_err("他人持有");
        assert_eq!(s2.0, "E_CONTROL_BUSY");

        let stale = registry
            .claim(42, "s1", None, Some(1), false, None, 0, false)
            .expect_err("E_CONTROL_STALE");
        assert_eq!(stale.0, "E_CONTROL_STALE");

        registry.release(42, "s1", None).expect("release");
        let released = registry.status(42, "s1");
        assert_eq!(released["holder"], Value::Null);
        assert_eq!(released["holdsControl"], false);

        let acquired = registry
            .claim(42, "s2", None, None, false, None, 0, false)
            .expect("claim by s2");
        assert_eq!(acquired["acquired"], true, "{acquired}");
        assert_eq!(
            registry.release(42, "s1", None).expect_err("非持有者").0,
            "E_CONTROL_NOT_HELD"
        );
    }

    #[test]
    fn primary_can_preempt_and_handoff_transfers() {
        let registry = ControlRegistry::new();
        registry.status(7, "primary");
        registry
            .claim(7, "primary", None, None, false, None, 0, false)
            .expect("renew");
        // 让另一个会话加入同一 tab
        registry.status(7, "other");
        // other 不是 primary，抢占应失败
        assert_eq!(
            registry
                .claim(7, "other", None, None, false, None, 0, false)
                .expect_err("busy")
                .0,
            "E_CONTROL_BUSY"
        );
        registry.release(7, "primary", None).expect("release");
        registry
            .claim(7, "other", None, None, false, None, 0, false)
            .expect("now acquire");
        // other 持有后 primary 收回（preempted）
        let preempt = registry
            .claim(7, "primary", None, None, false, None, 0, false)
            .expect("preempt");
        assert_eq!(preempt["preempted"], "other", "{preempt}");
        // 非法目标（primary 仍持有）
        assert_eq!(
            registry
                .handoff(7, "primary", "ghost")
                .expect_err("非法目标")
                .0,
            "E_BAD_ARG"
        );
        // handoff 给 other
        let handoff = registry.handoff(7, "primary", "other").expect("handoff");
        assert_eq!(handoff["holder"], "other", "{handoff}");
        // 已不再是持有者
        assert_eq!(
            registry
                .handoff(7, "primary", "other")
                .expect_err("非持有者")
                .0,
            "E_CONTROL_NOT_HELD"
        );
    }

    #[test]
    fn lease_expiry_falls_back_to_primary() {
        let registry = ControlRegistry::new();
        registry.status(9, "primary");
        registry.status(9, "second");
        registry.release(9, "primary", None).expect("release");
        registry
            .claim(9, "second", Some(1), None, false, None, 0, false)
            .expect("short lease");
        std::thread::sleep(std::time::Duration::from_millis(5));
        let status = registry.status(9, "primary");
        assert_eq!(status["holder"], "primary", "{status}");
        assert!(
            status["control"]["lastTransition"]
                .as_str()
                .unwrap_or("")
                .contains("lease_expired")
                || status["control"]["history"]
                    .as_array()
                    .map(|rows| rows.iter().any(|row| row["transition"] == "lease_expired"))
                    .unwrap_or(false),
            "{status}"
        );
    }
}

#[test]
fn queued_waiter_gets_control_on_release() {
    let registry = ControlRegistry::new();
    registry
        .claim(42, "s1", None, None, false, None, 0, false)
        .expect("first claim");
    let queued = registry
        .claim(42, "s2", Some(1_000), None, true, None, 0, false)
        .expect("queue");
    assert_eq!(queued["queued"], true, "{queued}");
    assert_eq!(queued["queuePosition"], 1, "{queued}");

    let released = registry.release(42, "s1", None).expect("s1 release");
    assert_eq!(released["grantedTo"], "s2", "{released}");
    let status = registry.status(42, "s2");
    assert_eq!(status["holdsControl"], true, "{status}");
    assert_eq!(status["holder"], "s2", "{status}");
    assert_eq!(status["control"]["waiterCount"], 0, "{status}");
}

#[test]
fn explicit_preempt_works_for_non_primary() {
    let registry = ControlRegistry::new();
    registry
        .claim(7, "s1", None, None, false, None, 0, false)
        .expect("s1 claim");
    let preempt = registry
        .claim(7, "s2", None, None, false, None, 1, true)
        .expect("explicit preempt");
    assert_eq!(preempt["preempted"], "s1", "{preempt}");
    assert_eq!(preempt["holdsControl"], true, "{preempt}");
}

#[test]
fn detaching_holder_grants_next_waiter() {
    let registry = ControlRegistry::new();
    registry
        .claim(9, "s1", None, None, false, None, 0, false)
        .expect("s1 claim");
    registry
        .claim(9, "s2", None, None, true, None, 0, false)
        .expect("s2 queue");
    registry.detach_session(9, "s1");
    let status = registry.status(9, "s2");
    assert_eq!(status["holdsControl"], true, "{status}");
    assert_eq!(status["holder"], "s2", "{status}");
}

#[test]
fn priority_queue_grants_highest_priority() {
    let registry = ControlRegistry::new();
    registry
        .claim(50, "s1", None, None, false, None, 0, false)
        .expect("s1 claim");
    registry
        .claim(50, "s2", Some(500), None, true, None, 1, false)
        .expect("s2 queue");
    let s3 = registry
        .claim(50, "s3", Some(500), None, true, None, 5, false)
        .expect("s3 queue");
    assert_eq!(s3["queuePosition"], 1, "{s3}");
    let released = registry.release(50, "s1", None).expect("release");
    assert_eq!(released["grantedTo"], "s3", "{released}");
    let status = registry.status(50, "s2");
    assert_eq!(status["control"]["waiterCount"], 1, "{status}");
    assert_eq!(status["control"]["waiters"][0]["session"], "s2", "{status}");
}

#[test]
fn preempt_requires_higher_priority_for_non_primary() {
    let registry = ControlRegistry::new();
    registry
        .claim(51, "s1", None, None, false, None, 1, false)
        .expect("s1 claim");
    let denied = registry
        .claim(51, "s2", None, None, false, None, 0, true)
        .expect_err("低优先级不能抢占");
    assert_eq!(denied.0, "E_CONTROL_BUSY");
    let preempted = registry
        .claim(51, "s3", None, None, false, None, 5, true)
        .expect("高优先级可抢占");
    assert_eq!(preempted["preempted"], "s1", "{preempted}");
    assert_eq!(preempted["holderPriority"], 5, "{preempted}");
}

#[test]
fn queue_timeout_and_lease_renewal() {
    let registry = ControlRegistry::new();
    registry
        .claim(52, "s1", Some(1_000), None, false, None, 0, false)
        .expect("s1 claim");
    let renewed = registry
        .claim(52, "s1", Some(1_000), None, false, None, 0, false)
        .expect("renew");
    assert_eq!(renewed["renewed"], true, "{renewed}");
    assert!(
        renewed["leaseRenewals"].as_u64().unwrap_or(0) >= 1,
        "{renewed}"
    );
    registry
        .claim(52, "s2", None, None, true, Some(1), 0, false)
        .expect("s2 queue with timeout");
    std::thread::sleep(std::time::Duration::from_millis(5));
    let status = registry.status(52, "s2");
    assert_eq!(status["control"]["waiterCount"], 0, "{status}");
}

#[test]
fn lease_expiry_grants_waiter() {
    let registry = ControlRegistry::new();
    registry
        .claim(53, "s1", Some(20), None, false, None, 0, false)
        .expect("s1 claim");
    registry
        .claim(53, "s2", Some(1_000), None, true, None, 0, false)
        .expect("s2 queue");
    std::thread::sleep(std::time::Duration::from_millis(40));
    let status = registry.status(53, "s2");
    assert_eq!(status["holdsControl"], true, "{status}");
    assert_eq!(status["holder"], "s2", "{status}");
}
