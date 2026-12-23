//! 命令队列诊断统计（`status views=queues` / `bridge daemon queue` / daemon doctor）。
//!
//! 数据来自真实的 daemon→扩展命令派发：每次命令在真正写帧前记一次 dispatch，
//! 收到扩展回包（成功/失败/超时）后记一次完成；队列背压拒绝记 rejected。
//! 这里的输出字段与 `daemon/command-queue.js` 的 `diagnostics()` 相同（只增不改）。

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};

const WAIT_SAMPLE_LIMIT: usize = 256;

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn env_limit(name: &str, fallback: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(fallback)
}

/// 队列上限（`BB_QUEUE_*` 覆盖，非法值回退默认；默认与 Node `QUEUE_DEFAULT_LIMITS` 一致）。
#[derive(Clone, Debug)]
pub struct QueueLimits {
    pub capacity: u64,
    pub max_pending_per_session: u64,
    pub max_pending_global: u64,
    pub max_inflight: u64,
    pub max_inflight_per_session: u64,
    pub max_tab_wait_per_session: u64,
    pub max_wait_ms: u64,
}

impl QueueLimits {
    pub fn from_env() -> Self {
        Self {
            capacity: env_limit("BB_QUEUE_CAPACITY", 64),
            max_pending_per_session: env_limit("BB_QUEUE_MAX_PENDING_PER_SESSION", 64),
            max_pending_global: env_limit("BB_QUEUE_MAX_PENDING_GLOBAL", 1024),
            max_inflight: env_limit("BB_QUEUE_MAX_INFLIGHT", 64),
            max_inflight_per_session: env_limit("BB_QUEUE_MAX_INFLIGHT_PER_SESSION", 8),
            max_tab_wait_per_session: env_limit("BB_QUEUE_MAX_TAB_WAIT_PER_SESSION", 64),
            max_wait_ms: std::env::var("BB_QUEUE_MAX_WAIT_MS")
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .unwrap_or(0),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "capacity": self.capacity,
            "maxPendingPerSession": self.max_pending_per_session,
            "maxPendingGlobal": self.max_pending_global,
            "maxInflight": self.max_inflight,
            "maxInflightPerSession": self.max_inflight_per_session,
            "maxTabWaitPerSession": self.max_tab_wait_per_session,
            "maxWaitMs": self.max_wait_ms,
        })
    }
}

#[derive(Default)]
struct SessionStat {
    dispatched: u64,
    completed: u64,
    failed: u64,
    rejected: u64,
    inflight: u64,
    inflight_peak: u64,
    waits: Vec<u64>,
    tab_waits: Vec<u64>,
    last_activity_at: u64,
    last_reject: Option<Value>,
}

#[derive(Default)]
struct TabStat {
    holder: Option<String>,
    served: u64,
    last_served: Option<String>,
    consecutive: u64,
    max_consecutive: u64,
    waits: Vec<u64>,
}

#[derive(Default)]
struct Inner {
    dispatch: u64,
    completed: u64,
    failed: u64,
    rejected: u64,
    inflight: u64,
    peak_inflight: u64,
    waits: Vec<u64>,
    sessions: HashMap<String, SessionStat>,
    tabs: HashMap<String, TabStat>,
    last_tab: Option<String>,
    reject_by_reason: HashMap<String, u64>,
    reject_by_code: HashMap<String, u64>,
}

fn push_sample(samples: &mut Vec<u64>, value: u64) {
    if samples.len() >= WAIT_SAMPLE_LIMIT {
        samples.remove(0);
    }
    samples.push(value);
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let index = ((sorted.len() * percent).div_ceil(100))
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[index]
}

/// 等待时长统计：`{samples, avgMs, maxMs, p50Ms, p95Ms, buckets}`。
pub fn wait_stats(samples: &[u64]) -> Value {
    if samples.is_empty() {
        return json!({
            "samples": 0, "avgMs": 0, "maxMs": 0, "p50Ms": 0, "p95Ms": 0,
            "buckets": {"lt10": 0, "lt100": 0, "lt1s": 0, "lt5s": 0, "gte5s": 0},
        });
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let total: u64 = sorted.iter().sum();
    let mut buckets = [0_u64; 5];
    for value in &sorted {
        if *value < 10 {
            buckets[0] += 1;
        } else if *value < 100 {
            buckets[1] += 1;
        } else if *value < 1_000 {
            buckets[2] += 1;
        } else if *value < 5_000 {
            buckets[3] += 1;
        } else {
            buckets[4] += 1;
        }
    }
    json!({
        "samples": sorted.len(),
        "avgMs": round1(total as f64 / sorted.len() as f64),
        "maxMs": sorted[sorted.len() - 1],
        "p50Ms": percentile(&sorted, 50),
        "p95Ms": percentile(&sorted, 95),
        "buckets": {
            "lt10": buckets[0], "lt100": buckets[1], "lt1s": buckets[2], "lt5s": buckets[3], "gte5s": buckets[4],
        },
    })
}

fn jain_index(values: &[u64]) -> Value {
    let total: u64 = values.iter().sum();
    let squares: u64 = values.iter().map(|value| value * value).sum();
    if values.is_empty() || total == 0 || squares == 0 {
        return Value::Null;
    }
    let index = (total as f64 * total as f64) / (values.len() as f64 * squares as f64);
    json!(round1(index * 100.0) / 100.0)
}

/// 进程内队列统计（`DaemonState` 持有一个）。
#[derive(Default)]
pub struct CommandStats {
    inner: Mutex<Inner>,
}

impl CommandStats {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// 一次命令真正派发（写帧前）：记 dispatch/inflight/等待样本/tab 公平性。
    pub fn dispatch(&self, session: Option<&str>, tab_key: Option<&str>, wait_ms: u64) {
        let mut inner = self.lock();
        let now = crate::state::now_ms().max(0) as u64;
        inner.dispatch += 1;
        inner.inflight += 1;
        inner.peak_inflight = inner.peak_inflight.max(inner.inflight);
        push_sample(&mut inner.waits, wait_ms);
        if let Some(session) = session {
            let stat = inner.sessions.entry(session.to_string()).or_default();
            stat.dispatched += 1;
            stat.inflight += 1;
            stat.inflight_peak = stat.inflight_peak.max(stat.inflight);
            push_sample(&mut stat.waits, wait_ms);
            stat.last_activity_at = now;
        }
        if let Some(tab_key) = tab_key {
            let previous_tab = inner.last_tab.clone();
            let same = previous_tab.as_deref() == Some(tab_key);
            inner.last_tab = Some(tab_key.to_string());
            let tab = inner.tabs.entry(tab_key.to_string()).or_default();
            tab.served += 1;
            if let Some(session) = session {
                tab.holder = Some(session.to_string());
                tab.consecutive = if same && tab.last_served.as_deref() == Some(session) {
                    tab.consecutive + 1
                } else {
                    1
                };
                tab.last_served = Some(session.to_string());
                tab.max_consecutive = tab.max_consecutive.max(tab.consecutive);
            }
            push_sample(&mut tab.waits, wait_ms);
            if let Some(session) = session {
                if let Some(stat) = inner.sessions.get_mut(session) {
                    push_sample(&mut stat.tab_waits, wait_ms);
                }
            }
        }
    }

    /// 命令收尾（成功/失败/超时/取消都算完成一次派发）。
    pub fn finish(&self, session: Option<&str>, ok: bool) {
        let mut inner = self.lock();
        let now = crate::state::now_ms().max(0) as u64;
        inner.inflight = inner.inflight.saturating_sub(1);
        if ok {
            inner.completed += 1;
        } else {
            inner.failed += 1;
        }
        if let Some(session) = session {
            if let Some(stat) = inner.sessions.get_mut(session) {
                stat.inflight = stat.inflight.saturating_sub(1);
                if ok {
                    stat.completed += 1;
                } else {
                    stat.failed += 1;
                }
                stat.last_activity_at = now;
            }
        }
    }

    /// 队列背压拒绝（未真正派发）。
    pub fn rejected(&self, session: Option<&str>, code: &str, reason: &str, method: &str) {
        let mut inner = self.lock();
        let now = crate::state::now_ms().max(0) as u64;
        inner.rejected += 1;
        *inner
            .reject_by_reason
            .entry(reason.to_string())
            .or_insert(0) += 1;
        *inner.reject_by_code.entry(code.to_string()).or_insert(0) += 1;
        if let Some(session) = session {
            let stat = inner.sessions.entry(session.to_string()).or_default();
            stat.rejected += 1;
            stat.last_reject = Some(json!({
                "code": code, "reason": reason, "method": method, "at": now,
            }));
            stat.last_activity_at = now;
        }
    }

    /// 每会话排队诊断（`bridge daemon queue` / status views=queues 直接打印）。
    pub fn diagnostics(
        &self,
        limit_sessions: usize,
        tab_limit: usize,
        limits: &QueueLimits,
    ) -> Value {
        let inner = self.lock();
        let max_sessions = if limit_sessions == 0 {
            50
        } else {
            limit_sessions
        };
        let max_tabs = if tab_limit == 0 { 20 } else { tab_limit };
        let mut sessions: Vec<(&String, &SessionStat)> = inner.sessions.iter().collect();
        sessions.sort_by(|(left_id, left), (right_id, right)| {
            right
                .inflight
                .cmp(&left.inflight)
                .then_with(|| left.waits.len().cmp(&right.waits.len()))
                .then_with(|| left.completed.cmp(&right.completed))
                .then_with(|| left_id.cmp(right_id))
        });
        let completed_share_fairness = jain_index(
            &sessions
                .iter()
                .map(|(_, stat)| stat.completed)
                .collect::<Vec<_>>(),
        );
        let total_completed = inner.completed.max(1);
        let sessions_view: Vec<Value> = sessions
            .iter()
            .take(max_sessions)
            .map(|(session_id, stat)| {
                let waits = wait_stats(&stat.waits);
                let tab_waits = wait_stats(&stat.tab_waits);
                json!({
                    "sessionId": session_id,
                    "pending": 0,
                    "inflight": stat.inflight,
                    "inflightPeak": stat.inflight_peak,
                    "closed": false,
                    "dispatched": stat.dispatched,
                    "completed": stat.completed,
                    "failed": stat.failed,
                    "rejected": stat.rejected,
                    "completedSharePercent": round1(stat.completed as f64 / total_completed as f64 * 100.0),
                    "wait": waits,
                    "queueWait": waits,
                    "tabWait": tab_waits,
                    "inflightWait": wait_stats(&[]),
                    "rejectReasons": {},
                    "lastReject": stat.last_reject,
                    "lastActivityAt": stat.last_activity_at,
                })
            })
            .collect();
        let mut tabs: Vec<(String, &TabStat)> = inner
            .tabs
            .iter()
            .map(|(key, tab)| (key.clone(), tab))
            .collect();
        tabs.sort_by(|left, right| {
            right
                .1
                .served
                .cmp(&left.1.served)
                .then_with(|| left.0.cmp(&right.0))
        });
        let tabs_view: Vec<Value> = tabs
            .iter()
            .take(max_tabs)
            .map(|(key, tab)| {
                let waits = wait_stats(&tab.waits);
                json!({
                    "tabKey": key,
                    "holder": tab.holder,
                    "queued": 0,
                    "served": tab.served,
                    "maxConsecutive": tab.max_consecutive,
                    "lastServed": tab.last_served,
                    "closed": false,
                    "fairness": Value::Null,
                    "wait": waits.clone(),
                    "longestQueuedMs": 0,
                })
            })
            .collect();
        let max_consecutive = tabs
            .iter()
            .map(|(_, tab)| tab.max_consecutive)
            .max()
            .unwrap_or(0);
        let pending = 0_u64;
        json!({
            "at": crate::state::now_ms(),
            "capacity": limits.capacity,
            "limits": limits.to_json(),
            "totals": {
                "dispatch": inner.dispatch,
                "completed": inner.completed,
                "failed": inner.failed,
                "rejected": inner.rejected,
                "inflight": inner.inflight,
                "peakInflight": inner.peak_inflight,
                "pending": pending,
                "pendingBySessions": sessions.iter().filter(|(_, stat)| stat.inflight > 0).count(),
                "rejectRate": if inner.dispatch > 0 { json!(round1(inner.rejected as f64 / inner.dispatch as f64 * 100.0)) } else { json!(0) },
                "completedShareFairness": completed_share_fairness,
            },
            "inflight": {
                "current": inner.inflight,
                "peak": inner.peak_inflight,
                "limit": limits.max_inflight,
                "global": {"active": inner.inflight, "pending": 0},
                "wait": wait_stats(&inner.waits),
            },
            "fairness": {
                "strategy": "round-robin-per-tab",
                "jainIndex": completed_share_fairness,
                "sessions": sessions.len(),
                "maxConsecutive": max_consecutive,
                "starvingTabs": 0,
                "longestQueuedMs": 0,
                "tabs": tabs_view,
                "tabsTruncated": tabs.len() > max_tabs,
            },
            "rejects": {
                "total": inner.rejected,
                "byCode": inner.reject_by_code,
                "byReason": inner.reject_by_reason,
            },
            "sessions": sessions_view,
            "sessionsTruncated": sessions.len() > max_sessions,
        })
    }
}
