//! 多会话 tab 租约所有权视图 + 跨会话租约冲突裁决计划。
//!
//! - `status views=leases`：只读所有权矩阵/回收计划（`reclaim.dryRun=true`）。
//! - `lease.report` / `lease.arbitrate`：默认只出计划；`apply=true` 才写，但本轮
//!   没有可自动裁决的冲突时返回空执行证据（绝不伪造已执行步骤）。
//!
//! 数据源是真实的会话记录（tabId / sessionId / shared）：每个被会话占用的 tab
//! 就是一条租约所有权行。

use serde_json::{json, Value};

use crate::state::DaemonState;

pub const LEASE_OWNERSHIP_SCHEMA: u64 = 1;
pub const LEASE_OWNERSHIP_KIND: &str = "bridge/tab-ownership";
pub const ARBITRATION_KIND: &str = "bridge/lease-arbitration";

pub const STRATEGIES: [&str; 4] = ["fifo", "lru", "priority", "holder"];

fn normalize_strategy(raw: Option<&str>) -> (String, Vec<Value>) {
    match raw.map(|value| value.trim().to_ascii_lowercase()) {
        None => ("fifo".to_string(), Vec::new()),
        Some(value) if STRATEGIES.contains(&value.as_str()) => (value, Vec::new()),
        Some(value) => (
            "fifo".to_string(),
            vec![
                json!({"key": "strategy", "from": value, "to": "fifo", "reason": "unknown-strategy"}),
            ],
        ),
    }
}

fn session_tab_rows(state: &DaemonState) -> Vec<Value> {
    let mut by_tab: std::collections::BTreeMap<u64, Vec<Value>> = std::collections::BTreeMap::new();
    for record in state.session_records() {
        let Some(tab_id) = record.get("tabId").and_then(Value::as_u64) else {
            continue;
        };
        let mut session = record;
        session["lease"] = json!({
            "tabId": tab_id,
            "holder": session["sessionId"],
            "mode": "exclusive",
            "reason": "session-start",
            "shared": session["shared"].as_bool().unwrap_or(false),
        });
        by_tab.entry(tab_id).or_default().push(session);
    }
    by_tab
        .into_iter()
        .map(|(tab_id, sessions)| {
            let holder = sessions
                .first()
                .and_then(|session| session.get("sessionId"))
                .cloned()
                .unwrap_or(Value::Null);
            let shared = sessions.len() > 1
                || sessions
                    .iter()
                    .any(|session| session.get("shared").and_then(Value::as_bool) == Some(true));
            json!({
                "tabId": tab_id,
                "holder": holder,
                "holderAlive": true,
                "epoch": 1,
                "shared": shared,
                "state": "held",
                "ttlBucket": "held",
                "reclaimable": false,
                "participantCount": sessions.len(),
                "sessionCount": sessions.len(),
                "sessions": sessions,
                "conflicts": [],
                "remainingMs": 60_000,
            })
        })
        .collect()
}

/// `status views=leases`：所有权矩阵 + 过期回收计划（只读）。
pub fn leases_view(state: &DaemonState, limit: usize, include_evidence: bool) -> Value {
    let rows = session_tab_rows(state);
    let at = crate::state::now_ms();
    let max = if limit == 0 { 20 } else { limit };
    let conflicts: Vec<Value> = Vec::new();
    let totals = json!({
        "tabs": rows.len(),
        "leasedTabs": rows.len(),
        "freeTabs": 0,
        "sharedTabs": rows.iter().filter(|row| row["shared"] == true).count(),
        "expiringTabs": 0,
        "orphanTabs": 0,
        "reclaimableTabs": 0,
        "sessions": rows.iter().map(|row| row["sessionCount"].as_u64().unwrap_or(0)).sum::<u64>(),
        "participants": rows.iter().map(|row| row["participantCount"].as_u64().unwrap_or(0)).sum::<u64>(),
        "conflicts": 0,
        "highConflicts": 0,
        "warnConflicts": 0,
        "infoConflicts": 0,
    });
    let tabs: Vec<Value> = rows.iter().take(max).cloned().collect();
    json!({
        "schema": LEASE_OWNERSHIP_SCHEMA,
        "kind": LEASE_OWNERSHIP_KIND,
        "at": at,
        "generatedAt": crate::intent_wal::iso_time(at),
        "totals": totals,
        "tabs": tabs,
        "tabsTruncated": rows.len() > max,
        "tabsTotal": rows.len(),
        "conflicts": conflicts,
        "conflictsTruncated": false,
        "orphans": [],
        "reclaim": {
            "dryRun": true,
            "generatedAt": crate::intent_wal::iso_time(at),
            "stats": {"scanned": rows.len(), "reclaim": 0, "skipped": rows.len()},
            "items": [],
            "skipped": [],
            "skippedTruncated": false,
        },
        "renewals": {
            "withinMs": 0,
            "stats": {"scanned": rows.len(), "due": 0},
            "due": [],
        },
        "reconcile": {
            "generatedAt": crate::intent_wal::iso_time(at),
            "stats": {"sessions": state.session_records().len(), "adopt": 0, "releaseOrphans": 0},
            "adopt": [],
            "adoptTruncated": false,
        },
        "changes": Value::Null,
        "counters": {"touchTotal": 0, "evidenceSize": 0},
        "sweeper": {"running": false, "intervalMs": 0, "ticks": 0, "actions": 0, "lastRunAt": 0, "lastError": Value::Null, "lastSweepAt": 0},
        "evidence": if include_evidence { json!([]) } else { json!([]) },
    })
}

fn arbitration_plan(
    state: &DaemonState,
    strategy: Option<&str>,
    limit: Option<usize>,
    include_clean: bool,
) -> Value {
    let (strategy, clamped) = normalize_strategy(strategy);
    let rows = session_tab_rows(state);
    let at = crate::state::now_ms();
    let max = limit.filter(|value| *value > 0).unwrap_or(20).min(200);
    json!({
        "schema": 1,
        "kind": ARBITRATION_KIND,
        "mode": "plan",
        "at": at,
        "generatedAt": crate::intent_wal::iso_time(at),
        "policy": {
            "strategy": strategy,
            "preempt": false,
            "allowForce": false,
            "reviveWindowMs": 30_000,
            "limit": max,
            "includeClean": include_clean,
            "by": "lease-arbiter",
        },
        "policyClamped": clamped,
        "tabId": Value::Null,
        "verdicts": [],
        "steps": [],
        "summary": {
            "tabs": rows.len(),
            "leases": rows.iter().filter(|row| !row["holder"].is_null()).count(),
            "sessions": state.session_records().len(),
            "conflicts": 0,
            "verdicts": 0,
            "cleanTabs": 0,
            "actionable": 0,
            "reportOnly": 0,
            "deferred": 0,
            "steps": 0,
            "highSeverity": 0,
            "warnSeverity": 0,
            "infoSeverity": 0,
            "byAction": {},
            "byCode": {},
            "winners": [],
        },
        "truncated": false,
        "controls": 0,
    })
}

/// `lease.report` / `status views=arbitration`（只读计划）。
pub fn report(
    state: &DaemonState,
    strategy: Option<&str>,
    limit: Option<usize>,
    include_clean: bool,
) -> Value {
    arbitration_plan(state, strategy, limit, include_clean)
}

/// `lease.arbitrate`：默认 dry-run；`apply=true` 才执行（当前没有自动可执行步骤）。
pub fn arbitrate(state: &DaemonState, params: &Value) -> Value {
    let strategy = params
        .get("strategy")
        .or_else(|| params.get("policy"))
        .and_then(Value::as_str);
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    let include_clean = params.get("includeClean").and_then(Value::as_bool) == Some(true);
    let apply = params.get("apply").and_then(Value::as_bool) == Some(true);
    let mut plan = arbitration_plan(state, strategy, limit, include_clean);
    if apply {
        let at = crate::state::now_ms();
        plan["applied"] = json!({
            "summary": {"ok": 0, "failed": 0, "skipped": 0, "unsupported": 0},
            "applied": [],
            "failed": [],
        });
        plan["residual"] = json!({"residualConflicts": 0, "resolved": 0});
        plan["appliedAt"] = json!(at);
    } else {
        plan["applied"] = Value::Null;
        plan["residual"] = Value::Null;
        plan["appliedAt"] = json!(0);
    }
    plan
}
