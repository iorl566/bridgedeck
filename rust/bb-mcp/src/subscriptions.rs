//! 资源订阅集合（`mcp/subscriptions.mjs` 的纯 Rust 移植）。
//!
//! 有界、URI 级精确匹配；快照更新时推送 `notifications/resources/updated`。
//! 订阅集合不跨 stdio 会话：`shutdown`/`exit`/客户端断开时清空。

use serde_json::{json, Map, Value};

use crate::time::{iso8601, now_ms};
use crate::uri::json_string;

/// 资源更新通知方法名。
pub const RESOURCE_UPDATED_NOTIFICATION: &str = "notifications/resources/updated";

/// 订阅上限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionLimits {
    /// 推送是否开启（`BB_MCP_SUBSCRIPTIONS=off` 关闭）。
    pub enabled: bool,
    /// 最多同时保留的订阅数。
    pub max_subscriptions: usize,
    /// 单条 URI 长度上限。
    pub max_uri_length: usize,
    /// 一次快照更新最多通知多少条订阅。
    pub max_notifications_per_update: usize,
}

impl Default for SubscriptionLimits {
    fn default() -> Self {
        Self {
            enabled: true,
            max_subscriptions: 256,
            max_uri_length: 2048,
            max_notifications_per_update: 64,
        }
    }
}

impl SubscriptionLimits {
    /// 从环境变量解析（上限只能收紧）。
    pub fn from_env() -> Self {
        let defaults = Self::default();
        let requested_max = crate::config::positive_int(
            crate::config::env_value("BB_MCP_SUBSCRIPTIONS_MAX").as_deref(),
            defaults.max_subscriptions as u64,
        ) as usize;
        let requested_batch = crate::config::positive_int(
            crate::config::env_value("BB_MCP_SUBSCRIPTIONS_BATCH").as_deref(),
            defaults.max_notifications_per_update as u64,
        ) as usize;
        Self {
            enabled: !crate::config::subscription_disabled(
                crate::config::env_value("BB_MCP_SUBSCRIPTIONS").as_deref(),
            ),
            max_subscriptions: requested_max.min(defaults.max_subscriptions),
            max_uri_length: defaults.max_uri_length,
            max_notifications_per_update: requested_batch
                .min(defaults.max_notifications_per_update),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "maxSubscriptions": self.max_subscriptions,
            "maxUriLength": self.max_uri_length,
            "maxNotificationsPerUpdate": self.max_notifications_per_update,
        })
    }
}

/// 订阅错误（server 统一映射 -32602）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionError {
    /// 机器可读错误码（`E_BAD_ARG` / `E_ARG_RANGE`）。
    pub code: &'static str,
    /// 可读错误消息。
    pub message: String,
}

/// 一条订阅。
#[derive(Debug, Clone)]
pub struct SubscriptionEntry {
    /// 订阅的 URI。
    pub uri: String,
    /// 订阅时间（毫秒）。
    pub subscribed_at_ms: u64,
    /// 已推送通知数。
    pub notifications: u64,
    /// 最近一次通知时间（毫秒）。
    pub last_notified_at_ms: Option<u64>,
}

/// 订阅计数。
#[derive(Debug, Clone, Default)]
pub struct SubscriptionCounters {
    /// 成功订阅次数。
    pub subscribed: u64,
    /// 取消订阅次数。
    pub unsubscribed: u64,
    /// 上限淘汰次数。
    pub evicted: u64,
    /// 快照更新次数。
    pub updates: u64,
    /// 成功推送通知数。
    pub notifications: u64,
    /// 未订阅 URI 被跳过的次数。
    pub skipped_unsubscribed: u64,
    /// 单批上限截断的条数。
    pub capped: u64,
    /// 推送失败次数。
    pub failed: u64,
    /// 清理掉的订阅数。
    pub cleared: u64,
    /// 重复订阅次数。
    pub duplicate_subscribes: u64,
}

impl SubscriptionCounters {
    fn to_json(&self) -> Value {
        json!({
            "subscribed": self.subscribed,
            "unsubscribed": self.unsubscribed,
            "evicted": self.evicted,
            "updates": self.updates,
            "notifications": self.notifications,
            "skippedUnsubscribed": self.skipped_unsubscribed,
            "capped": self.capped,
            "failed": self.failed,
            "cleared": self.cleared,
            "duplicateSubscribes": self.duplicate_subscribes,
        })
    }
}

/// 订阅集合。
#[derive(Debug, Clone)]
pub struct SubscriptionRegistry {
    /// 当前上限。
    pub limits: SubscriptionLimits,
    /// 订阅（按订阅时间升序）。
    pub entries: Vec<SubscriptionEntry>,
    /// 计数。
    pub counters: SubscriptionCounters,
    /// 最近一次通知时间（毫秒）。
    pub last_notified_at_ms: Option<u64>,
    /// 最近一次清理记录。
    pub last_clear: Option<Value>,
}

impl SubscriptionRegistry {
    /// 新建空集合。
    pub fn new(limits: SubscriptionLimits) -> Self {
        Self {
            limits,
            entries: Vec::new(),
            counters: SubscriptionCounters::default(),
            last_notified_at_ms: None,
            last_clear: None,
        }
    }

    /// 归一化订阅 URI（去空白、长度/控制字符校验）。
    pub fn normalize_uri(&self, uri: &str) -> Result<String, SubscriptionError> {
        let text = uri.trim();
        if text.is_empty() {
            return Err(SubscriptionError {
                code: "E_BAD_ARG",
                message: "订阅 URI 不能为空".to_string(),
            });
        }
        if text.chars().count() > self.limits.max_uri_length {
            return Err(SubscriptionError {
                code: "E_BAD_ARG",
                message: format!("订阅 URI 超过 {} 字符上限", self.limits.max_uri_length),
            });
        }
        if text.chars().any(|ch| ch <= '\u{1f}' || ch == '\u{7f}') {
            return Err(SubscriptionError {
                code: "E_BAD_ARG",
                message: "订阅 URI 含控制字符".to_string(),
            });
        }
        Ok(text.to_string())
    }

    /// 订阅一个 URI（已归一化）。重复订阅幂等；达到上限淘汰最早订阅的一条。
    pub fn subscribe(&mut self, uri: &str) -> Result<Value, SubscriptionError> {
        let key = self.normalize_uri(uri)?;
        if !self.limits.enabled {
            return Ok(json!({
                "uri": key,
                "added": false,
                "enabled": false,
                "count": self.entries.len(),
                "max": self.limits.max_subscriptions,
                "evicted": null,
            }));
        }
        if let Some(existing) = self.entries.iter().find(|entry| entry.uri == key) {
            self.counters.duplicate_subscribes += 1;
            return Ok(json!({
                "uri": key,
                "added": false,
                "enabled": true,
                "count": self.entries.len(),
                "max": self.limits.max_subscriptions,
                "evicted": null,
                "subscribedAt": iso8601(existing.subscribed_at_ms),
            }));
        }
        let mut evicted: Option<String> = None;
        while self.entries.len() >= self.limits.max_subscriptions {
            let oldest = self.entries.remove(0);
            self.counters.evicted += 1;
            evicted = Some(oldest.uri);
        }
        let now = now_ms();
        self.entries.push(SubscriptionEntry {
            uri: key.clone(),
            subscribed_at_ms: now,
            notifications: 0,
            last_notified_at_ms: None,
        });
        self.counters.subscribed += 1;
        Ok(json!({
            "uri": key,
            "added": true,
            "enabled": true,
            "count": self.entries.len(),
            "max": self.limits.max_subscriptions,
            "evicted": evicted,
            "subscribedAt": iso8601(now),
        }))
    }

    /// 取消订阅；未订阅过也按规范返回成功（`found:false`）。
    pub fn unsubscribe(&mut self, uri: &str) -> Result<Value, SubscriptionError> {
        let key = self.normalize_uri(uri)?;
        let before = self.entries.len();
        self.entries.retain(|entry| entry.uri != key);
        let found = self.entries.len() != before;
        if found {
            self.counters.unsubscribed += 1;
        }
        Ok(json!({
            "uri": key,
            "found": found,
            "removed": found,
            "count": self.entries.len(),
            "max": self.limits.max_subscriptions,
        }))
    }

    /// 订阅列表（只读快照；按订阅时间升序）。
    pub fn list(&self) -> Vec<Value> {
        let at = now_ms();
        self.entries
            .iter()
            .map(|entry| {
                json!({
                    "uri": entry.uri,
                    "subscribedAt": iso8601(entry.subscribed_at_ms),
                    "ageMs": at.saturating_sub(entry.subscribed_at_ms),
                    "notifications": entry.notifications,
                    "lastNotifiedAt": entry.last_notified_at_ms.map(iso8601),
                })
            })
            .collect()
    }

    /// 订阅数。
    pub fn size(&self) -> usize {
        self.entries.len()
    }

    /// 快照更新后生成 `notifications/resources/updated` 消息（返回：消息列表 + 报告）。
    pub fn notify_updated(&mut self, uris: &[String], detail: &Value) -> (Vec<Value>, Value) {
        let mut report_uris: Vec<Value> = Vec::new();
        let mut skipped = 0u64;
        let mut messages = Vec::new();
        let active = self.entries.len();
        let enabled = self.limits.enabled;
        if !enabled {
            return (
                messages,
                json!({
                    "updated": 0, "uris": [], "skipped": 0, "capped": 0,
                    "active": active, "enabled": false,
                }),
            );
        }
        self.counters.updates += 1;
        let mut seen = std::collections::BTreeSet::new();
        let mut targets: Vec<usize> = Vec::new();
        for raw in uris {
            let key = match self.normalize_uri(raw) {
                Ok(key) => key,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            if !seen.insert(key.clone()) {
                continue;
            }
            match self.entries.iter().position(|entry| entry.uri == key) {
                Some(index) => targets.push(index),
                None => {
                    self.counters.skipped_unsubscribed += 1;
                    skipped += 1;
                }
            }
        }
        let batch_len = targets.len().min(self.limits.max_notifications_per_update);
        let capped = targets.len() - batch_len;
        self.counters.capped += capped as u64;
        let mut updated = 0usize;
        for index in targets.into_iter().take(batch_len) {
            self.counters.notifications += 1;
            let sequence = self.counters.notifications;
            let uri = self.entries[index].uri.clone();
            let message = updated_notification(&uri, detail, sequence);
            messages.push(message);
            self.entries[index].notifications += 1;
            let now = now_ms();
            self.entries[index].last_notified_at_ms = Some(now);
            self.last_notified_at_ms = Some(now);
            updated += 1;
            report_uris.push(Value::String(uri));
        }
        (
            messages,
            json!({
                "updated": updated,
                "uris": report_uris,
                "skipped": skipped,
                "capped": capped,
                "active": active,
                "enabled": true,
            }),
        )
    }

    /// 清理全部订阅（断开/shutdown）。
    pub fn clear(&mut self, reason: &str) -> Value {
        let cleared = self.entries.len();
        self.entries.clear();
        self.counters.cleared += cleared as u64;
        self.last_clear = Some(json!({
            "cleared": cleared,
            "reason": reason,
            "at": iso8601(now_ms()),
        }));
        json!({"cleared": cleared, "reason": reason, "count": self.entries.len()})
    }

    /// 只读统计（resources/list 与 initialize 用）。
    pub fn stats(&self) -> Value {
        let mut counters = self.counters.to_json();
        counters["failed"] = Value::from(self.counters.failed);
        json!({
            "enabled": self.limits.enabled,
            "active": self.entries.len(),
            "limits": self.limits.to_json(),
            "notification": RESOURCE_UPDATED_NOTIFICATION,
            "counters": counters,
            "lastError": null,
            "lastClear": self.last_clear,
            "lastNotifiedAt": self.last_notified_at_ms.map(iso8601),
        })
    }

    /// `subscriptionInfo()`（initialize / resources/list 的订阅状态单一来源）。
    pub fn info(&self) -> Value {
        json!({
            "notification": RESOURCE_UPDATED_NOTIFICATION,
            "uriScoped": true,
            "active": self.entries.len(),
            "maxSubscriptions": self.limits.max_subscriptions,
            "maxNotificationsPerUpdate": self.limits.max_notifications_per_update,
            "enabled": self.limits.enabled,
            "cleanupOnDisconnect": true,
            "counters": self.counters.to_json(),
        })
    }
}

/// 构造一条 `resources/updated` 通知（只带白名单元数据）。
pub fn updated_notification(uri: &str, detail: &Value, sequence: u64) -> Value {
    let mut meta = Map::new();
    for name in ["kind", "key", "action", "tool", "at"] {
        if let Some(value) = detail.get(name).and_then(Value::as_str) {
            if !value.is_empty() {
                meta.insert(name.to_string(), Value::String(value.to_string()));
            }
        }
    }
    if sequence <= i64::MAX as u64 {
        meta.insert("sequence".to_string(), Value::from(sequence));
    }
    json!({
        "jsonrpc": "2.0",
        "method": RESOURCE_UPDATED_NOTIFICATION,
        "params": {
            "uri": uri,
            "_meta": {"browser-bridge/resource-update": Value::Object(meta)},
        },
    })
}

/// 订阅错误 → JSON-RPC 错误消息（server 用）。
pub fn error_message(error: &SubscriptionError) -> String {
    format!("{}: {}", error.code, error.message)
}

/// JSON 字符串回显（错误消息用）。
pub fn quoted(text: &str) -> String {
    json_string(text)
}

#[cfg(test)]
#[path = "subscriptions_tests.rs"]
mod tests;
