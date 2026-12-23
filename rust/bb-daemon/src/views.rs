//! `status` 增量视图（`views` / `doctor:true`）。
//!
//! 默认 `status` 载荷保持不变（由 [`DaemonState::status_payload_text`] 快路径返回）；
//! 只有调用方显式请求视图时才在这里叠加字段（ledger / transfers / queue / doctor /
//! leases / boundary / batch / arbitration / views / unknownViews）。

use serde_json::{json, Value};

use crate::command_stats::QueueLimits;
use crate::state::DaemonState;

pub const STATUS_VIEWS: [&str; 8] = [
    "ledger",
    "transfers",
    "queues",
    "doctor",
    "leases",
    "boundary",
    "batch",
    "arbitration",
];
const STATUS_MAX_LIMIT: u64 = 500;

fn int_param(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|value| *value > 0)
            .map(|value| value.min(STATUS_MAX_LIMIT)),
        Some(Value::String(text)) => text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|value| *value > 0)
            .map(|value| value.min(STATUS_MAX_LIMIT)),
        _ => None,
    }
}

/// 是否显式请求了视图（否则走默认 `status` 快路径）。
pub fn requested(params: &Value) -> bool {
    let doctor = params.get("doctor").and_then(Value::as_bool) == Some(true);
    let has_views = match params.get("views").or_else(|| params.get("view")) {
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::String(text)) => !text.trim().is_empty(),
        _ => false,
    };
    doctor || has_views
}

/// 解析视图请求：`{views, unknown, doctor, limit, sessionsLimit, strategy}`。
fn parse(params: &Value) -> (Vec<String>, Vec<String>, bool, Option<u64>, Option<u64>, Option<String>) {
    let mut views: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let name = raw.trim().to_ascii_lowercase();
        if name.is_empty() {
            return;
        }
        if name == "all" {
            for view in STATUS_VIEWS {
                if !views.iter().any(|item| item == view) {
                    views.push(view.to_string());
                }
            }
            return;
        }
        if STATUS_VIEWS.contains(&name.as_str()) {
            if !views.iter().any(|item| item == &name) {
                views.push(name);
            }
        } else {
            unknown.push(name);
        }
    };
    match params.get("views").or_else(|| params.get("view")) {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(text) = item.as_str() {
                    push(text);
                }
            }
        }
        Some(Value::String(text)) => {
            for part in text.split(',') {
                push(part);
            }
        }
        _ => {}
    }
    let doctor = params.get("doctor").and_then(Value::as_bool) == Some(true);
    if doctor && !views.iter().any(|item| item == "doctor") {
        views.push("doctor".to_string());
    }
    let limit = int_param(params.get("limit"));
    let sessions_limit = int_param(params.get("limitSessions"));
    let strategy = params
        .get("strategy")
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    (views, unknown, doctor, limit, sessions_limit, strategy)
}

fn boundary_view(limit: usize, state: &DaemonState) -> Value {
    let total = crate::catalog::len();
    let at = crate::state::now_ms();
    let max = if limit == 0 { 20 } else { limit };
    let stats = state.command_stats();
    let queue_limits = QueueLimits::from_env();
    let diagnostics = stats.diagnostics(1, 20, &queue_limits);
    json!({
        "schema": 1,
        "kind": "bridge/command-boundary",
        "at": at,
        "generatedAt": crate::intent_wal::iso_time(at),
        "counts": {
            "total": total,
            "known": total,
            "byIdempotency": {},
            "byTimeoutClass": {},
            "byEffect": {},
            "cancelAllowed": 0,
            "cancelBlocked": total,
            "requiresResolve": 0,
            "bypass": 0,
        },
        "timeoutClasses": {},
        "idempotencyClasses": [],
        "cancelReasons": [],
        "samples": {},
        "invariants": [],
        "invariantOk": true,
        "runtime": {
            "counters": {"classify": 0, "timeout": 0, "cancel": 0, "outcome": 0},
            "decisions": [],
            "decisionsTotal": 0,
        },
        "queue": {
            "dispatch": diagnostics["totals"]["dispatch"],
            "completed": diagnostics["totals"]["completed"],
            "failed": diagnostics["totals"]["failed"],
            "rejected": diagnostics["totals"]["rejected"],
        },
        "limit": max,
    })
}

/// 构造带增量视图的 `status` 结果（在默认 13 键基础上只增字段）。
pub fn build_status(state: &DaemonState, params: &Value) -> Value {
    let (views, unknown, _doctor, limit, sessions_limit, strategy) = parse(params);
    let mut result = state.status_payload();
    for view in &views {
        match view.as_str() {
            "ledger" => result["ledger"] = crate::ledger_report::summary(state),
            "transfers" => {
                result["transfers"] = state.transfer().view(limit.unwrap_or(20) as usize)
            }
            "queues" => {
                let limits = QueueLimits::from_env();
                result["queue"] = state.command_stats().diagnostics(
                    sessions_limit.unwrap_or(50) as usize,
                    limit.unwrap_or(20) as usize,
                    &limits,
                );
            }
            "doctor" => result["doctor"] = crate::doctor_report::run(state),
            "leases" => {
                result["leases"] = crate::lease_ops::leases_view(
                    state,
                    limit.unwrap_or(20) as usize,
                    true,
                )
            }
            "boundary" => {
                result["boundary"] = boundary_view(limit.unwrap_or(20) as usize, state)
            }
            "batch" => {
                result["batch"] = state.batch().snapshot(state, limit.unwrap_or(10) as usize)
            }
            "arbitration" => {
                result["arbitration"] = crate::lease_ops::report(
                    state,
                    strategy.as_deref(),
                    limit.map(|value| value as usize),
                    false,
                )
            }
            _ => {}
        }
    }
    result["views"] = json!(views);
    if !unknown.is_empty() {
        result["unknownViews"] = json!(unknown);
    }
    result
}
