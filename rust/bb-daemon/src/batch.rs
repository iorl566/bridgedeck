//! 批处理会话 + 会话配额（`batch.plan|start|status|list|cancel|quota`）。
//!
//! 真实语义：批次先向配额池预约名额，逐条 `session.start` + 可选 `navigate`，
//! 成功后提交名额、失败释放；同 `batchId` 幂等复用；`onError=abort|rollback` 停调度/回收。
//! 结构与 `daemon/batch-sessions.js` / `daemon/session-quota.js` 相同（只增不改）。

use std::sync::Mutex;

use serde_json::{json, Value};

use crate::state::DaemonState;

pub const BATCH_SCHEMA: u64 = 1;
pub const BATCH_KIND: &str = "bridge/session-batch";
pub const BATCH_PLAN_KIND: &str = "bridge/session-batch-plan";

/// 参数/规格错误（RPC 层映射成 `E_BAD_ARG` 等业务错误）。
#[derive(Debug, Clone)]
pub struct BatchError {
    pub code: String,
    pub message: String,
}

impl BatchError {
    fn bad_arg(message: impl Into<String>) -> Self {
        Self {
            code: "E_BAD_ARG".to_string(),
            message: message.into(),
        }
    }
}

fn now_ms() -> i64 {
    crate::state::now_ms()
}

fn env_u64(name: &str, fallback: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(fallback)
}

/// 配额策略（默认值与 Node `SESSION_QUOTA_DEFAULTS` 一致）。
#[derive(Clone, Debug)]
pub struct QuotaPolicy {
    pub max_sessions: u64,
    pub max_per_batch: u64,
    pub max_concurrent_starts: u64,
    pub max_per_instance: u64,
    pub max_batch_items: u64,
    pub reservation_ttl_ms: u64,
}

impl QuotaPolicy {
    pub fn from_env() -> Self {
        Self {
            max_sessions: env_u64("BB_SESSION_QUOTA", 12),
            max_per_batch: env_u64("BB_BATCH_QUOTA", 4),
            max_concurrent_starts: env_u64("BB_BATCH_CONCURRENCY", 2),
            max_per_instance: env_u64("BB_INSTANCE_QUOTA", 8),
            max_batch_items: 50,
            reservation_ttl_ms: 120_000,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "maxSessions": self.max_sessions,
            "maxPerBatch": self.max_per_batch,
            "maxConcurrentStarts": self.max_concurrent_starts,
            "maxPerInstance": self.max_per_instance,
            "maxBatchItems": self.max_batch_items,
            "reservationTtlMs": self.reservation_ttl_ms,
        })
    }
}

#[derive(Default)]
struct Counters {
    started: u64,
    completed: u64,
    aborted: u64,
    cancelled: u64,
    rolled_back: u64,
    items_started: u64,
    items_succeeded: u64,
    items_failed: u64,
    retries: u64,
    quota_denied: u64,
}

impl Counters {
    fn to_json(&self) -> Value {
        json!({
            "started": self.started,
            "completed": self.completed,
            "aborted": self.aborted,
            "cancelled": self.cancelled,
            "rolledBack": self.rolled_back,
            "itemsStarted": self.items_started,
            "itemsSucceeded": self.items_succeeded,
            "itemsFailed": self.items_failed,
            "retries": self.retries,
            "quotaDenied": self.quota_denied,
        })
    }
}

#[derive(Clone)]
struct Reservation {
    batch_id: String,
    state: String,
    seq: u64,
    priority: i64,
    requested: u64,
    granted: u64,
    used: u64,
    released: u64,
    created_at: i64,
    updated_at: i64,
    expires_at: i64,
    finalized_at: i64,
    meta: Value,
}

impl Reservation {
    fn to_json(&self) -> Value {
        json!({
            "batchId": self.batch_id,
            "state": self.state,
            "seq": self.seq,
            "priority": self.priority,
            "requested": self.requested,
            "granted": self.granted,
            "used": self.used,
            "released": self.released,
            "waiting": self.requested.saturating_sub(self.used + self.granted),
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "expiresAt": self.expires_at,
            "finalizedAt": self.finalized_at,
            "meta": self.meta,
        })
    }
}

struct Inner {
    policy: QuotaPolicy,
    reservations: Vec<Reservation>,
    batches: Vec<Value>,
    counters: Counters,
    seq: u64,
}

/// 批处理存储（进程内）。
pub struct BatchStore {
    inner: Mutex<Inner>,
}

impl Default for BatchStore {
    fn default() -> Self {
        Self::new()
    }
}

impl BatchStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                policy: QuotaPolicy::from_env(),
                reservations: Vec::new(),
                batches: Vec::new(),
                counters: Counters::default(),
                seq: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn live_sessions(state: &DaemonState) -> usize {
        state.session_records().len()
    }

    fn instances(live: &[(String, String)]) -> Vec<Value> {
        let mut counts: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
        for (instance, _) in live {
            *counts.entry(instance.clone()).or_insert(0) += 1;
        }
        counts
            .into_iter()
            .map(|(instance_id, count)| json!({"instanceId": instance_id, "live": count}))
            .collect()
    }

    fn live_pairs(state: &DaemonState) -> Vec<(String, String)> {
        state
            .session_records()
            .into_iter()
            .map(|record| {
                (
                    record
                        .get("instanceId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    record
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                )
            })
            .collect()
    }

    fn outstanding(inner: &Inner) -> u64 {
        inner
            .reservations
            .iter()
            .filter(|reservation| reservation.state == "reserved")
            .map(|reservation| reservation.granted)
            .sum()
    }

    fn quota_snapshot_of(
        &self,
        inner: &Inner,
        live: usize,
        instances: Vec<Value>,
        limit: usize,
    ) -> Value {
        let reserved = Self::outstanding(inner);
        let used = live as u64 + reserved;
        let available = inner.policy.max_sessions.saturating_sub(used);
        let max = if limit == 0 { 50 } else { limit };
        let mut all: Vec<&Reservation> = inner.reservations.iter().collect();
        all.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.seq.cmp(&left.seq))
        });
        let batches: Vec<Value> = all.iter().take(max).map(|item| item.to_json()).collect();
        let totals = json!({
            "reservations": all.len(),
            "activeReservations": all.iter().filter(|item| item.state == "reserved").count(),
            "granted": all.iter().map(|item| item.granted).sum::<u64>(),
            "used": all.iter().map(|item| item.used).sum::<u64>(),
            "released": all.iter().map(|item| item.released).sum::<u64>(),
            "requested": all.iter().map(|item| item.requested).sum::<u64>(),
        });
        let at = now_ms();
        json!({
            "schema": 1,
            "kind": "bridge/session-quota",
            "at": at,
            "generatedAt": crate::intent_wal::iso_time(at),
            "policy": inner.policy.to_json(),
            "policyClamped": [],
            "live": live,
            "reserved": reserved,
            "used": used,
            "available": available,
            "usagePercent": if inner.policy.max_sessions > 0 { json!((used as f64 / inner.policy.max_sessions as f64 * 1000.0).round() / 10.0) } else { json!(0) },
            "instances": instances,
            "maxPerInstance": inner.policy.max_per_instance,
            "saturated": used >= inner.policy.max_sessions,
            "batches": batches,
            "truncated": all.len() > max,
            "totals": totals,
            "counters": {
                "reserveCalls": inner.counters.started,
                "deniedReservations": inner.counters.quota_denied,
                "partialReservations": 0,
                "commits": inner.counters.items_succeeded,
                "releases": inner.counters.items_failed,
                "expiredReservations": 0,
                "finalized": inner.counters.completed + inner.counters.aborted + inner.counters.cancelled + inner.counters.rolled_back,
            },
        })
    }

    /// `batch.quota`。
    pub fn quota(&self, state: &DaemonState, limit: usize) -> Value {
        let live = Self::live_sessions(state);
        let instances = Self::instances(&Self::live_pairs(state));
        let inner = self.lock();
        self.quota_snapshot_of(&inner, live, instances, limit)
    }

    /// `batch.plan`（dry-run：不预约、不启动）。
    pub fn plan(&self, state: &DaemonState, params: &Value) -> Result<Value, BatchError> {
        let live = Self::live_sessions(state);
        let inner = self.lock();
        let policy = inner.policy.clone();
        let spec = normalize_spec(params, &policy)?;
        let reserved = Self::outstanding(&inner);
        let available = policy.max_sessions.saturating_sub(live as u64 + reserved);
        let desired = spec.desired();
        let granted = desired.min(policy.max_per_batch).min(available);
        let denied = desired.saturating_sub(granted);
        let mut ordered: Vec<&BatchItem> = spec.items.iter().collect();
        ordered.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.index.cmp(&right.index))
        });
        let admitted: std::collections::HashSet<usize> = ordered
            .iter()
            .take(granted as usize)
            .map(|item| item.index)
            .collect();
        let items: Vec<Value> = spec
            .items
            .iter()
            .map(|item| {
                let admitted = admitted.contains(&item.index);
                let reason = if admitted {
                    "quota-granted"
                } else if granted == 0 {
                    "quota-exhausted"
                } else {
                    "quota-overflow"
                };
                json!({
                    "index": item.index,
                    "key": item.key,
                    "url": item.url,
                    "browser": item.browser,
                    "label": item.label,
                    "share": item.share,
                    "tab": item.tab,
                    "priority": item.priority,
                    "admission": if admitted { "admit" } else { "deny" },
                    "reason": reason,
                })
            })
            .collect();
        let mut warnings: Vec<String> = Vec::new();
        if denied > 0 {
            warnings.push(format!(
                "配额只允许 {granted}/{desired} 个条目启动，其余会被标记 denied（E_QUEUE_FULL）"
            ));
        }
        if spec.items.iter().any(|item| item.share) {
            warnings.push(
                "share=true 的条目会尝试复用已有 tab，若该 tab 无会话会失败（E_NO_SESSION）"
                    .to_string(),
            );
        }
        let at = now_ms();
        let admission = json!({
            "policy": policy.to_json(),
            "live": live,
            "reserved": reserved,
            "availableBefore": available,
            "availableAfter": available.saturating_sub(granted),
            "decisions": [{
                "batchId": spec.batch_id.clone().unwrap_or_else(|| "(dry-run)".to_string()),
                "index": 0,
                "priority": spec.priority,
                "requested": desired,
                "granted": granted,
                "deniedCount": denied,
                "waiting": denied > 0,
                "reason": if denied == 0 { if desired == 0 { "empty" } else { "granted" } } else if granted == 0 { "quota-exhausted" } else { "quota-partial" },
                "remainingAvailable": available.saturating_sub(granted),
            }],
            "totals": {
                "requests": 1,
                "requested": desired,
                "granted": granted,
                "denied": denied,
                "fullyGranted": if denied == 0 { 1 } else { 0 },
                "partiallyGranted": if granted > 0 && denied > 0 { 1 } else { 0 },
                "rejected": if granted == 0 && desired > 0 { 1 } else { 0 },
            },
        });
        Ok(json!({
            "schema": BATCH_SCHEMA,
            "kind": BATCH_PLAN_KIND,
            "dryRun": true,
            "plannedAt": at,
            "policy": policy.to_json(),
            "quota": admission,
            "spec": {
                "items": spec.items.len(),
                "desired": desired,
                "onError": spec.on_error,
                "concurrency": spec.concurrency,
                "retries": spec.retries,
                "timeoutMs": spec.timeout_ms,
                "max": spec.max,
                "priority": spec.priority,
                "batchId": spec.batch_id,
                "group": spec.group,
            },
            "items": items,
            "summary": {
                "total": spec.items.len(),
                "admissable": admitted.len(),
                "denied": spec.items.len() - admitted.len(),
                "estimatedStarts": admitted.len(),
                "concurrency": spec.concurrency,
                "maxParallelObserved": spec.concurrency.min(admitted.len() as u64),
                "policyMaxSessions": policy.max_sessions,
                "liveSessions": live,
                "reserved": reserved,
            },
            "warnings": warnings,
        }))
    }

    /// `batch.start`：真实启动批次并等待收尾。
    pub fn start(&self, state: &DaemonState, params: &Value) -> Result<Value, BatchError> {
        let policy = self.lock().policy.clone();
        let spec = normalize_spec(params, &policy)?;
        if spec.dry_run {
            let mut planned = self.plan(state, params)?;
            planned["reused"] = Value::Bool(false);
            return Ok(planned);
        }
        // 幂等：同 batchId 已存在 → 直接返回已有记录。
        if let Some(batch_id) = spec.batch_id.as_deref() {
            let inner = self.lock();
            if let Some(existing) = inner
                .batches
                .iter()
                .find(|item| item["batchId"] == batch_id)
            {
                let mut view = existing.clone();
                view["reused"] = Value::Bool(true);
                view["note"] = json!(if existing["state"] == "running" {
                    "batch-in-progress"
                } else {
                    "batch-already-finished"
                });
                return Ok(view);
            }
        }
        let at = now_ms();
        let batch_id = spec
            .batch_id
            .clone()
            .unwrap_or_else(|| format!("b{}-{}", at, state.pid()));
        let desired = spec.desired();
        let mut record = build_record(&spec, &batch_id, &policy, at);
        let live = Self::live_sessions(state);
        let granted;
        {
            let mut inner = self.lock();
            let reserved = Self::outstanding(&inner);
            let available = policy.max_sessions.saturating_sub(live as u64 + reserved);
            let grant = desired.min(policy.max_per_batch).min(available);
            inner.seq += 1;
            let seq = inner.seq;
            inner.counters.started += 1;
            inner.reservations.push(Reservation {
                batch_id: batch_id.clone(),
                state: "reserved".to_string(),
                seq,
                priority: spec.priority,
                requested: desired,
                granted: grant,
                used: 0,
                released: 0,
                created_at: at,
                updated_at: at,
                expires_at: at + policy.reservation_ttl_ms as i64,
                finalized_at: 0,
                meta: json!({"group": spec.group, "onError": spec.on_error}),
            });
            record["state"] = json!("running");
            record["startedAt"] = json!(at);
            record["quota"]["requested"] = json!(desired);
            record["quota"]["granted"] = json!(grant);
            record["quota"]["denied"] = json!(desired.saturating_sub(grant));
            // 准入：按优先级 + 原始顺序取前 granted 个；其余 denied。
            let mut ordered: Vec<usize> = (0..spec.items.len()).collect();
            ordered.sort_by(|left, right| {
                spec.items[*right]
                    .priority
                    .cmp(&spec.items[*left].priority)
                    .then_with(|| left.cmp(right))
            });
            let admitted: std::collections::HashSet<usize> = ordered
                .iter()
                .take(grant as usize)
                .map(|index| spec.items[*index].index)
                .collect();
            for item in record["items"].as_array_mut().into_iter().flatten() {
                let index = item["index"].as_u64().unwrap_or(0) as usize;
                if admitted.contains(&index) {
                    item["admission"] = json!("admitted");
                } else {
                    item["admission"] = json!("denied");
                    item["state"] = json!("denied");
                    item["error"] = json!({
                        "code": "E_QUEUE_FULL",
                        "message": format!("超出本批配额（granted={grant}，requested={desired}）"),
                        "data": {"requested": desired, "granted": grant, "policy": policy.to_json()},
                    });
                }
            }
            recompute_summary(&mut record);
            inner.batches.push(record.clone());
            granted = grant;
        }
        if granted == 0 {
            let mut inner = self.lock();
            inner.counters.quota_denied += 1;
            inner.counters.completed += 1;
            let finalized = finalize_reservation(&mut inner, &batch_id, "completed");
            if let Some(existing) = inner
                .batches
                .iter_mut()
                .find(|item| item["batchId"] == batch_id)
            {
                existing["state"] = json!("completed");
                existing["finishedAt"] = json!(now_ms());
                existing["durationMs"] = json!(now_ms() - at);
                existing["quota"]["finalized"] = finalized;
                recompute_summary(existing);
                existing["outcome"] = json!(classify_outcome(existing));
                record = existing.clone();
            }
            return Ok(record);
        }
        let result = run_batch(self, state, &spec, &mut record, &batch_id);
        let mut inner = self.lock();
        let finalized = finalize_reservation(&mut inner, &batch_id, result.as_str());
        if result == "completed" {
            inner.counters.completed += 1;
        } else if result == "aborted" {
            inner.counters.aborted += 1;
        } else if result == "cancelled" {
            inner.counters.cancelled += 1;
        } else if result == "rolled-back" {
            inner.counters.rolled_back += 1;
        }
        record["state"] = json!(result);
        record["quota"]["finalized"] = finalized;
        record["finishedAt"] = json!(now_ms());
        record["durationMs"] = json!((now_ms() - at).max(0));
        recompute_summary(&mut record);
        record["outcome"] = json!(classify_outcome(&record));
        if let Some(existing) = inner
            .batches
            .iter_mut()
            .find(|item| item["batchId"] == batch_id)
        {
            *existing = record.clone();
        }
        Ok(record)
    }

    /// `batch.status`；不存在返回 `None`。
    pub fn status(&self, batch_id: &str) -> Option<Value> {
        self.lock()
            .batches
            .iter()
            .find(|item| item["batchId"] == batch_id)
            .cloned()
    }

    /// `batch.list`：按创建时间倒序 + state 过滤 + limit。
    pub fn list(&self, state_filter: Option<&str>, limit: usize) -> Value {
        let inner = self.lock();
        let wanted = state_filter.map(|value| value.to_ascii_lowercase());
        let mut all: Vec<&Value> = inner
            .batches
            .iter()
            .filter(|item| {
                wanted
                    .as_deref()
                    .map(|state| item["state"].as_str() == Some(state))
                    .unwrap_or(true)
            })
            .collect();
        all.sort_by(|left, right| {
            right["createdAt"]
                .as_i64()
                .unwrap_or(0)
                .cmp(&left["createdAt"].as_i64().unwrap_or(0))
        });
        let max = if limit == 0 { 20 } else { limit };
        let batches: Vec<Value> = all
            .iter()
            .take(max)
            .map(|item| summary_view(item))
            .collect();
        let state_of = |name: &str| {
            all.iter()
                .filter(|item| item["state"].as_str() == Some(name))
                .count()
        };
        let sum = |key: &str| -> i64 {
            all.iter()
                .map(|item| {
                    item.pointer(&format!("/summary/{key}"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                })
                .sum()
        };
        json!({
            "schema": BATCH_SCHEMA,
            "kind": BATCH_KIND,
            "at": now_ms(),
            "batches": batches,
            "totals": {
                "batches": all.len(),
                "running": state_of("running"),
                "completed": state_of("completed"),
                "aborted": state_of("aborted"),
                "cancelled": state_of("cancelled"),
                "rolledBack": state_of("rolled-back"),
                "itemsSucceeded": sum("succeeded"),
                "itemsFailed": sum("failed"),
                "itemsDenied": sum("denied"),
            },
            "truncated": all.len() > max,
            "counters": inner.counters.to_json(),
        })
    }

    /// `batch.cancel`。
    pub fn cancel(&self, batch_id: &str) -> Value {
        let mut inner = self.lock();
        let Some(index) = inner
            .batches
            .iter()
            .position(|item| item["batchId"] == batch_id)
        else {
            return json!({"ok": false, "code": "E_NOT_FOUND", "batchId": batch_id, "message": "没有这个批次"});
        };
        let state = inner.batches[index]["state"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if state != "running" && state != "planning" {
            let outcome = inner.batches[index]["outcome"].clone();
            let state = inner.batches[index]["state"].clone();
            return json!({"ok": true, "cancelled": false, "batchId": batch_id, "state": state, "outcome": outcome, "reason": "already-finished"});
        }
        let record = &mut inner.batches[index];
        record["cancelled"] = Value::Bool(true);
        record["cancelledAt"] = json!(now_ms());
        if let Some(items) = record["items"].as_array_mut() {
            for item in items {
                if item["state"] == "pending" {
                    item["state"] = json!("cancelled");
                    item["error"] = json!({"code": "E_CANCELLED", "message": "批次已取消"});
                }
            }
        }
        recompute_summary(record);
        let cancelled_items = record["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item["state"] == "cancelled")
                    .count()
            })
            .unwrap_or(0);
        json!({
            "ok": true, "cancelled": true, "batchId": batch_id,
            "state": record["state"].clone(), "cancelledItems": cancelled_items,
        })
    }

    /// `status views=batch` 快照。
    pub fn snapshot(&self, state: &DaemonState, limit: usize) -> Value {
        let live = Self::live_sessions(state);
        let instances = Self::instances(&Self::live_pairs(state));
        let inner = self.lock();
        let max = if limit == 0 { 10 } else { limit };
        let mut recent: Vec<&Value> = inner.batches.iter().collect();
        recent.sort_by(|left, right| {
            right["createdAt"]
                .as_i64()
                .unwrap_or(0)
                .cmp(&left["createdAt"].as_i64().unwrap_or(0))
        });
        let running: Vec<Value> = inner
            .batches
            .iter()
            .filter(|item| item["state"] == "running")
            .map(|item| item["batchId"].clone())
            .collect();
        let sum = |key: &str| -> i64 {
            inner
                .batches
                .iter()
                .map(|item| {
                    item.pointer(&format!("/summary/{key}"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                })
                .sum()
        };
        let at = now_ms();
        json!({
            "schema": BATCH_SCHEMA,
            "kind": BATCH_KIND,
            "at": at,
            "generatedAt": crate::intent_wal::iso_time(at),
            "quota": self.quota_snapshot_of(&inner, live, instances, 20),
            "running": running,
            "recent": recent.iter().take(max).map(|item| summary_view(item)).collect::<Vec<_>>(),
            "totals": {
                "batches": inner.batches.len(),
                "running": running.len(),
                "succeeded": sum("succeeded"),
                "failed": sum("failed"),
                "denied": sum("denied"),
            },
            "counters": inner.counters.to_json(),
        })
    }
}

// ---------------------------------------------------------------------------
// 规格归一化
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct BatchItem {
    index: usize,
    key: Option<String>,
    url: Option<String>,
    browser: Option<String>,
    label: Option<String>,
    share: bool,
    tab: Option<u64>,
    priority: i64,
    retries: Option<u64>,
    timeout_ms: Option<u64>,
    group: Option<String>,
}

#[derive(Clone, Debug)]
struct BatchSpec {
    items: Vec<BatchItem>,
    on_error: String,
    concurrency: u64,
    retries: u64,
    timeout_ms: u64,
    max: Option<u64>,
    priority: i64,
    batch_id: Option<String>,
    group: Option<String>,
    dry_run: bool,
}

impl BatchSpec {
    fn desired(&self) -> u64 {
        match self.max {
            Some(max) => (self.items.len() as u64).min(max),
            None => self.items.len() as u64,
        }
    }
}

fn to_int(value: &Value, min: i64, max: i64) -> Option<i64> {
    let number = match value {
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer
            } else {
                let float = number.as_f64()?;
                if float.fract() != 0.0 || !float.is_finite() {
                    return None;
                }
                float as i64
            }
        }
        Value::String(text) => text.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    (number >= min && number <= max).then_some(number)
}

fn valid_batch_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 80
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-'))
}

fn normalize_url(raw: Option<&Value>) -> Result<Option<String>, BatchError> {
    let text = match raw {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Null) | None => return Ok(None),
        Some(other) => other.to_string(),
    };
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > 2048 {
        return Err(BatchError::bad_arg("batch 条目的 url 过长（>2048）"));
    }
    if text.chars().any(|ch| ch.is_control()) {
        return Err(BatchError::bad_arg("batch 条目的 url 含控制字符"));
    }
    let scheme_ok = text.find(':').is_some_and(|position| {
        position > 0
            && text[..position]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
            && text[..position]
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
    });
    if !scheme_ok {
        return Err(BatchError::bad_arg(
            "batch 条目的 url 需要带 scheme（http/https/about）",
        ));
    }
    Ok(Some(text))
}

fn normalize_item(raw: &Value, index: usize) -> Result<BatchItem, BatchError> {
    let Some(object) = raw.as_object() else {
        return Err(BatchError::bad_arg(format!(
            "batch.items[{index}] 必须是对象"
        )));
    };
    let url = normalize_url(object.get("url"))?;
    let share = object.get("share").and_then(Value::as_bool) == Some(true);
    let tab = match object.get("tab") {
        Some(Value::Null) | None => None,
        Some(value) => match to_int(value, 0, i64::MAX) {
            Some(number) if number >= 0 => Some(number as u64),
            _ => {
                if share {
                    return Err(BatchError::bad_arg(format!(
                        "batch.items[{index}] share=true 需要整数 tab"
                    )));
                }
                None
            }
        },
    };
    if share && tab.is_none() {
        return Err(BatchError::bad_arg(format!(
            "batch.items[{index}] share=true 需要整数 tab"
        )));
    }
    if share && url.is_some() {
        return Err(BatchError::bad_arg(format!(
            "batch.items[{index}] share=true 不能同时指定 url（共享 tab 会沿用原页面）"
        )));
    }
    let browser = object
        .get("browser")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(40).collect::<String>());
    let label = object
        .get("label")
        .and_then(Value::as_str)
        .map(|value| value.chars().take(80).collect::<String>());
    let key = object
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if let Some(key) = key.as_deref() {
        if !valid_batch_id(key) {
            return Err(BatchError::bad_arg(format!(
                "batch.items[{index}] key 只能包含字母数字与 _.:-，长度 1-80"
            )));
        }
    }
    let priority = match object.get("priority") {
        None => 0,
        Some(value) => to_int(value, -10, 10).unwrap_or(0),
    };
    let retries = match object.get("retries") {
        None => None,
        Some(value) => match to_int(value, 0, 3) {
            Some(number) => Some(number as u64),
            None => {
                return Err(BatchError::bad_arg(format!(
                    "batch.items[{index}] retries 需要 0..3 的整数"
                )))
            }
        },
    };
    let timeout_ms = match object.get("timeoutMs") {
        None => None,
        Some(value) => match to_int(value, 1_000, 300_000) {
            Some(number) => Some(number as u64),
            None => {
                return Err(BatchError::bad_arg(format!(
                    "batch.items[{index}] timeoutMs 需要 1000..300000 的整数"
                )))
            }
        },
    };
    let group = object
        .get("group")
        .and_then(Value::as_str)
        .map(|value| value.chars().take(64).collect::<String>());
    Ok(BatchItem {
        index,
        key,
        url,
        browser,
        label,
        share,
        tab,
        priority,
        retries,
        timeout_ms,
        group,
    })
}

fn normalize_spec(params: &Value, policy: &QuotaPolicy) -> Result<BatchSpec, BatchError> {
    let Some(object) = params.as_object() else {
        return Err(BatchError::bad_arg("batch 参数必须是对象"));
    };
    let raw_items = object
        .get("items")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| BatchError::bad_arg("batch.items 需要至少 1 个条目"))?;
    if raw_items.len() as u64 > policy.max_batch_items {
        return Err(BatchError::bad_arg(format!(
            "batch.items 最多 {} 个（收到 {}）",
            policy.max_batch_items,
            raw_items.len()
        )));
    }
    let mut items = Vec::new();
    let mut keys = std::collections::HashSet::new();
    for (index, raw) in raw_items.iter().enumerate() {
        let item = normalize_item(raw, index)?;
        if let Some(key) = &item.key {
            if !keys.insert(key.clone()) {
                return Err(BatchError::bad_arg(format!(
                    "batch.items 的 key 重复：{key}"
                )));
            }
        }
        items.push(item);
    }
    let on_error = match object.get("onError") {
        None | Some(Value::Null) => "continue".to_string(),
        Some(Value::String(text)) => text.trim().to_ascii_lowercase(),
        Some(value) => value.to_string().trim().to_ascii_lowercase(),
    };
    if !matches!(on_error.as_str(), "continue" | "abort" | "rollback") {
        return Err(BatchError::bad_arg(
            "batch.onError 需要 continue|abort|rollback",
        ));
    }
    let concurrency = match object.get("concurrency") {
        None | Some(Value::Null) => policy.max_concurrent_starts,
        Some(value) => {
            let number = to_int(value, 1, 32)
                .ok_or_else(|| BatchError::bad_arg("batch.concurrency 需要 1..32 的整数"))?;
            (number as u64).min(policy.max_concurrent_starts)
        }
    };
    let retries = match object.get("retries") {
        None | Some(Value::Null) => 0,
        Some(value) => to_int(value, 0, 3)
            .ok_or_else(|| BatchError::bad_arg("batch.retries 需要 0..3 的整数"))?
            as u64,
    };
    let timeout_ms = match object.get("timeoutMs") {
        None | Some(Value::Null) => 60_000,
        Some(value) => to_int(value, 1_000, 300_000)
            .ok_or_else(|| BatchError::bad_arg("batch.timeoutMs 需要 1000..300000 的整数"))?
            as u64,
    };
    let max = match object.get("max") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            to_int(value, 1, policy.max_per_batch as i64).ok_or_else(|| {
                BatchError::bad_arg(format!("batch.max 需要 1..{} 的整数", policy.max_per_batch))
            })? as u64,
        ),
    };
    let priority = match object.get("priority") {
        None | Some(Value::Null) => 0,
        Some(value) => to_int(value, -10, 10)
            .ok_or_else(|| BatchError::bad_arg("batch.priority 需要 -10..10 的整数"))?,
    };
    let batch_id = match object.get("batchId") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) => {
            let text = text.trim().to_string();
            if !valid_batch_id(&text) {
                return Err(BatchError::bad_arg(
                    "batch.batchId 只能包含字母数字与 _.:-，长度 1-80",
                ));
            }
            Some(text)
        }
        Some(value) => {
            let text = value.to_string().trim().to_string();
            if !valid_batch_id(&text) {
                return Err(BatchError::bad_arg(
                    "batch.batchId 只能包含字母数字与 _.:-，长度 1-80",
                ));
            }
            Some(text)
        }
    };
    let group = object
        .get("group")
        .and_then(Value::as_str)
        .map(|value| value.chars().take(64).collect::<String>());
    Ok(BatchSpec {
        items,
        on_error,
        concurrency,
        retries,
        timeout_ms,
        max,
        priority,
        batch_id,
        group,
        dry_run: object.get("dryRun").and_then(Value::as_bool) == Some(true),
    })
}

fn build_record(spec: &BatchSpec, batch_id: &str, policy: &QuotaPolicy, at: i64) -> Value {
    let items: Vec<Value> = spec
        .items
        .iter()
        .map(|item| {
            json!({
                "index": item.index,
                "key": item.key,
                "url": item.url,
                "browser": item.browser,
                "label": item.label,
                "share": item.share,
                "tab": item.tab,
                "priority": item.priority,
                "group": item.group,
                "retries": item.retries,
                "timeoutMs": item.timeout_ms,
                "state": "pending",
                "admission": "unknown",
                "attempts": 0,
                "sessionId": Value::Null,
                "navigated": false,
                "cleanup": Value::Null,
                "startedAt": 0,
                "finishedAt": 0,
                "durationMs": 0,
                "error": Value::Null,
            })
        })
        .collect();
    json!({
        "schema": BATCH_SCHEMA,
        "kind": BATCH_KIND,
        "batchId": batch_id,
        "state": "planning",
        "outcome": Value::Null,
        "createdAt": at,
        "startedAt": 0,
        "finishedAt": 0,
        "durationMs": 0,
        "group": spec.group,
        "onError": spec.on_error,
        "concurrency": spec.concurrency,
        "retries": spec.retries,
        "timeoutMs": spec.timeout_ms,
        "max": spec.max,
        "priority": spec.priority,
        "policy": policy.to_json(),
        "quota": {
            "requested": 0, "granted": 0, "committed": 0, "released": 0,
            "denied": 0, "reused": false,
        },
        "summary": {
            "total": spec.items.len(), "admitted": 0, "denied": 0, "attempted": 0,
            "pending": spec.items.len(), "starting": 0, "succeeded": 0,
            "failed": 0, "cancelled": 0, "skipped": 0, "rolledBack": 0,
            "retried": 0, "sessionsCreated": 0, "navigated": 0,
        },
        "items": items,
        "cancelled": false,
        "cancelledAt": 0,
        "abortReason": Value::Null,
        "rollback": Value::Null,
        "warnings": [],
        "meta": if spec.batch_id.is_some() { json!({"requestedBatchId": spec.batch_id}) } else { Value::Null },
    })
}

fn recompute_summary(record: &mut Value) {
    let Some(items) = record.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut summary = json!({
        "total": items.len(), "admitted": 0, "denied": 0, "attempted": 0,
        "pending": 0, "starting": 0, "succeeded": 0, "failed": 0,
        "cancelled": 0, "skipped": 0, "rolledBack": 0, "retried": 0,
        "sessionsCreated": 0, "navigated": 0,
    });
    for item in items {
        let state = item["state"].as_str().unwrap_or("");
        let key = match state {
            "pending" => "pending",
            "starting" => "starting",
            "succeeded" => "succeeded",
            "failed" => "failed",
            "cancelled" => "cancelled",
            "skipped" => "skipped",
            "rolled-back" => "rolledBack",
            _ => "",
        };
        if !key.is_empty() {
            let current = summary[key].as_u64().unwrap_or(0);
            summary[key] = json!(current + 1);
        }
        if state == "denied" {
            let current = summary["denied"].as_u64().unwrap_or(0);
            summary["denied"] = json!(current + 1);
        }
        let attempts = item["attempts"].as_u64().unwrap_or(0);
        if attempts > 0 {
            let current = summary["attempted"].as_u64().unwrap_or(0);
            summary["attempted"] = json!(current + 1);
        }
        if attempts > 1 {
            let current = summary["retried"].as_u64().unwrap_or(0);
            summary["retried"] = json!(current + attempts - 1);
        }
        if item["sessionId"].is_string() {
            let current = summary["sessionsCreated"].as_u64().unwrap_or(0);
            summary["sessionsCreated"] = json!(current + 1);
        }
        if item["navigated"] == true {
            let current = summary["navigated"].as_u64().unwrap_or(0);
            summary["navigated"] = json!(current + 1);
        }
        if item["admission"] == "admitted" {
            let current = summary["admitted"].as_u64().unwrap_or(0);
            summary["admitted"] = json!(current + 1);
        }
    }
    record["summary"] = summary;
}

fn classify_outcome(record: &Value) -> &'static str {
    let state = record["state"].as_str().unwrap_or("");
    let summary = &record["summary"];
    let total = summary["total"].as_u64().unwrap_or(0);
    let denied = summary["denied"].as_u64().unwrap_or(0);
    let succeeded = summary["succeeded"].as_u64().unwrap_or(0);
    let failed = summary["failed"].as_u64().unwrap_or(0);
    let cancelled = summary["cancelled"].as_u64().unwrap_or(0);
    if state == "cancelled" || (cancelled > 0 && succeeded == 0 && failed == 0) {
        return "cancelled";
    }
    if state == "rolled-back" {
        return "rolled-back";
    }
    if total > 0 && denied >= total {
        return "quota-denied";
    }
    if failed > 0 {
        return if succeeded > 0 { "partial" } else { "failed" };
    }
    if denied > 0 && succeeded > 0 {
        return "partial";
    }
    if succeeded > 0 {
        return "ok";
    }
    if total == 0 {
        "ok"
    } else {
        "failed"
    }
}

fn summary_view(record: &Value) -> Value {
    json!({
        "batchId": record["batchId"],
        "state": record["state"],
        "outcome": record["outcome"],
        "createdAt": record["createdAt"],
        "startedAt": record["startedAt"],
        "finishedAt": record["finishedAt"],
        "durationMs": record["durationMs"],
        "group": record["group"],
        "onError": record["onError"],
        "concurrency": record["concurrency"],
        "quota": record["quota"],
        "summary": record["summary"],
        "rollback": record["rollback"].is_null().then_some(Value::Null).unwrap_or_else(|| json!({
            "attempted": record["rollback"]["attempted"],
            "stopped": record["rollback"]["stopped"],
            "failed": record["rollback"]["failed"],
        })),
    })
}

fn finalize_reservation(inner: &mut Inner, batch_id: &str, state: &str) -> Value {
    let Some(reservation) = inner
        .reservations
        .iter_mut()
        .find(|item| item.batch_id == batch_id)
    else {
        return json!({"ok": false, "code": "E_INTERNAL", "batchId": batch_id});
    };
    if reservation.state != "reserved" {
        return json!({
            "ok": true, "batchId": reservation.batch_id, "state": reservation.state,
            "released": 0, "alreadyFinalized": true,
        });
    }
    let released = reservation.granted;
    reservation.granted = 0;
    reservation.released += released;
    reservation.state = state.to_string();
    reservation.updated_at = now_ms();
    reservation.finalized_at = reservation.updated_at;
    json!({
        "ok": true, "batchId": reservation.batch_id, "state": reservation.state,
        "released": released, "used": reservation.used,
    })
}

fn commit_quota(inner: &mut Inner, batch_id: &str, amount: u64) -> bool {
    let Some(reservation) = inner
        .reservations
        .iter_mut()
        .find(|item| item.batch_id == batch_id && item.state == "reserved")
    else {
        return false;
    };
    let amount = amount.min(reservation.granted);
    reservation.granted -= amount;
    reservation.used += amount;
    reservation.updated_at = now_ms();
    true
}

fn release_quota(inner: &mut Inner, batch_id: &str, amount: u64) -> bool {
    let Some(reservation) = inner
        .reservations
        .iter_mut()
        .find(|item| item.batch_id == batch_id && item.state == "reserved")
    else {
        return false;
    };
    let amount = amount.min(reservation.granted);
    reservation.granted -= amount;
    reservation.released += amount;
    reservation.updated_at = now_ms();
    true
}

/// 同步运行批次（按优先级顺序；onError 控制停调度/回滚）。
fn run_batch(
    store: &BatchStore,
    state: &DaemonState,
    spec: &BatchSpec,
    record: &mut Value,
    batch_id: &str,
) -> String {
    let mut order: Vec<usize> = (0..spec.items.len()).collect();
    order.sort_by(|left, right| {
        spec.items[*right]
            .priority
            .cmp(&spec.items[*left].priority)
            .then_with(|| left.cmp(right))
    });
    let mut abort = false;
    let mut saw_failure = false;
    for index in order {
        let item_index = spec.items[index].index;
        let admitted = record["items"]
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item["index"].as_u64() == Some(item_index as u64))
            })
            .map(|item| item["admission"] == "admitted")
            .unwrap_or(false);
        if !admitted {
            continue;
        }
        let cancelled_now = record["cancelled"] == true;
        if abort || cancelled_now {
            if let Some(item) = record["items"].as_array_mut().and_then(|items| {
                items
                    .iter_mut()
                    .find(|item| item["index"].as_u64() == Some(item_index as u64))
            }) {
                if item["state"] == "pending" {
                    item["state"] = json!(if cancelled_now {
                        "cancelled"
                    } else {
                        "skipped"
                    });
                    item["error"] = json!({"code": "E_CANCELLED", "message": if cancelled_now { "批次已取消".to_string() } else { format!("批次按 onError={} 停止调度", spec.on_error) }});
                }
            }
            continue;
        }
        let started = now_ms();
        if let Some(item) = record["items"].as_array_mut().and_then(|items| {
            items
                .iter_mut()
                .find(|item| item["index"].as_u64() == Some(item_index as u64))
        }) {
            item["state"] = json!("starting");
            item["startedAt"] = json!(started);
            item["attempts"] = json!(1);
        }
        let item = &spec.items[index];
        let mut start_params = serde_json::Map::new();
        if let Some(url) = &item.url {
            start_params.insert("url".to_string(), json!(url));
        }
        if let Some(browser) = &item.browser {
            start_params.insert("browser".to_string(), json!(browser));
        }
        if item.share {
            start_params.insert("share".to_string(), json!(true));
        }
        if let Some(tab) = item.tab {
            start_params.insert("tab".to_string(), json!(tab));
        }
        if let Some(label) = &item.label {
            start_params.insert("label".to_string(), json!(label));
        }
        let start = crate::bridge::start_session(state, &Value::Object(start_params));
        let start_ok = start.payload.get("ok").and_then(Value::as_bool) == Some(true);
        let session_id = start
            .payload
            .pointer("/result/sessionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut failed: Option<(String, String)> = None;
        if !start_ok || session_id.is_none() {
            let code = start
                .payload
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("E_INTERNAL")
                .to_string();
            let message = start
                .payload
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("启动失败")
                .to_string();
            failed = Some((code, message));
        }
        let mut navigated = false;
        let mut cleanup_session: Option<String> = session_id.clone();
        if failed.is_none() {
            if let (Some(url), Some(session)) = (item.url.as_deref(), session_id.as_deref()) {
                let timeout = item.timeout_ms.unwrap_or(spec.timeout_ms);
                let response = crate::bridge::forward(
                    state,
                    "navigate",
                    &json!({"session": session, "url": url, "timeoutMs": timeout}),
                );
                if response.payload.get("ok").and_then(Value::as_bool) == Some(true) {
                    navigated = true;
                } else {
                    let code = response
                        .payload
                        .pointer("/error/code")
                        .and_then(Value::as_str)
                        .unwrap_or("E_INTERNAL")
                        .to_string();
                    let message = response
                        .payload
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("导航失败")
                        .to_string();
                    failed = Some((code, message));
                }
            }
        }
        let finished = now_ms();
        if let Some((code, message)) = failed {
            // 失败清理：已建立的会话先 stop，再释放名额。
            if let Some(session) = cleanup_session.take() {
                let _ = crate::bridge::stop_session(state, &json!({"session": session}), false);
                cleanup_session = None;
            }
            {
                let mut inner = store.lock();
                if release_quota(&mut inner, batch_id, 1) {
                    if let Some(existing) = inner
                        .batches
                        .iter_mut()
                        .find(|item| item["batchId"] == batch_id)
                    {
                        existing["quota"]["released"] =
                            json!(existing["quota"]["released"].as_u64().unwrap_or(0) + 1);
                    }
                }
                inner.counters.items_failed += 1;
            }
            record["quota"]["released"] =
                json!(record["quota"]["released"].as_u64().unwrap_or(0) + 1);
            if let Some(row) = record["items"].as_array_mut().and_then(|items| {
                items
                    .iter_mut()
                    .find(|item| item["index"].as_u64() == Some(item_index as u64))
            }) {
                row["state"] = json!("failed");
                row["sessionId"] = Value::Null;
                row["navigated"] = Value::Bool(false);
                row["cleanup"] = json!("stopped");
                row["finishedAt"] = json!(finished);
                row["durationMs"] = json!((finished - started).max(0));
                row["error"] = json!({"code": code, "message": message});
            }
            saw_failure = true;
            if spec.on_error == "abort" || spec.on_error == "rollback" {
                abort = true;
                record["abortReason"] =
                    json!({"index": item_index, "code": code, "policy": spec.on_error});
            }
        } else {
            let session = session_id.unwrap_or_default();
            {
                let mut inner = store.lock();
                let committed = commit_quota(&mut inner, batch_id, 1);
                if committed {
                    if let Some(existing) = inner
                        .batches
                        .iter_mut()
                        .find(|item| item["batchId"] == batch_id)
                    {
                        existing["quota"]["committed"] =
                            json!(existing["quota"]["committed"].as_u64().unwrap_or(0) + 1);
                    }
                }
                inner.counters.items_started += 1;
                inner.counters.items_succeeded += 1;
            }
            record["quota"]["committed"] =
                json!(record["quota"]["committed"].as_u64().unwrap_or(0) + 1);
            if let Some(row) = record["items"].as_array_mut().and_then(|items| {
                items
                    .iter_mut()
                    .find(|item| item["index"].as_u64() == Some(item_index as u64))
            }) {
                row["state"] = json!("succeeded");
                row["sessionId"] = json!(session);
                row["navigated"] = json!(navigated);
                row["finishedAt"] = json!(finished);
                row["durationMs"] = json!((finished - started).max(0));
                row["error"] = Value::Null;
            }
        }
        recompute_summary(record);
        record["outcome"] = json!(classify_outcome(record));
        // 中途同步进 store，`batch.status` 可看到运行中进度。
        let mut inner = store.lock();
        if let Some(existing) = inner
            .batches
            .iter_mut()
            .find(|item| item["batchId"] == batch_id)
        {
            *existing = record.clone();
        }
    }
    // 未调度的 pending：取消 / abort 分开标注。
    let cancelled_final = record["cancelled"] == true;
    if let Some(items) = record["items"].as_array_mut() {
        for item in items {
            if item["state"] != "pending" {
                continue;
            }
            if cancelled_final {
                item["state"] = json!("cancelled");
                item["error"] = json!({"code": "E_CANCELLED", "message": "批次已取消"});
            } else if abort {
                item["state"] = json!("skipped");
                item["error"] = json!({
                    "code": "E_CANCELLED",
                    "message": format!("批次按 onError={} 停止调度", spec.on_error),
                });
            }
        }
    }
    if saw_failure && spec.on_error == "rollback" {
        // 回收本批成功创建的会话。
        let created: Vec<(usize, String)> = record["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item["state"] == "succeeded")
                    .filter_map(|item| {
                        item["sessionId"].as_str().map(|session| {
                            (
                                item["index"].as_u64().unwrap_or(0) as usize,
                                session.to_string(),
                            )
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut stopped = 0_u64;
        let mut failed_rollback = 0_u64;
        let mut errors: Vec<Value> = Vec::new();
        for (index, session) in &created {
            let response = crate::bridge::stop_session(state, &json!({"session": session}), false);
            if response.payload.get("ok").and_then(Value::as_bool) == Some(true) {
                stopped += 1;
                if let Some(row) = record["items"].as_array_mut().and_then(|items| {
                    items
                        .iter_mut()
                        .find(|item| item["index"].as_u64() == Some(*index as u64))
                }) {
                    row["state"] = json!("rolled-back");
                    row["cleanup"] = json!("rolled-back");
                }
            } else {
                failed_rollback += 1;
                errors.push(json!({"index": index, "sessionId": session, "code": "E_INTERNAL", "message": "停止会话失败"}));
            }
        }
        record["rollback"] = json!({
            "requested": true, "attempted": created.len(), "stopped": stopped,
            "failed": failed_rollback, "errors": errors, "at": now_ms(),
        });
        recompute_summary(record);
        return "rolled-back".to_string();
    }
    if record["cancelled"] == true {
        return "cancelled".to_string();
    }
    if abort {
        return "aborted".to_string();
    }
    "completed".to_string()
}
