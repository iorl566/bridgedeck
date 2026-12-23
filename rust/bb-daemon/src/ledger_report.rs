//! 账本报告：结构化快照、持久化/恢复对账、崩溃恢复报告、人工 resolve 两段式。
//!
//! 数据源是 `IntentWal` 的真实 WAL 记录；本模块只读聚合 + 显式 resolve 写 WAL，
//! 绝不自动解锁未知意图（`summary.autoResolved` 恒为 0）。

use serde_json::{json, Value};

use crate::intent_wal::{iso_time, normalize_outcome, RESOLVE_OUTCOMES};
use crate::state::DaemonState;

const SNAPSHOT_FILE: &str = "ledger-snapshot.json";

fn now_ms() -> i64 {
    crate::state::now_ms()
}

fn snapshot_path(state: &DaemonState) -> std::path::PathBuf {
    state.home().join(SNAPSHOT_FILE)
}

/// 去 digest 后的规范 JSON → 16 位 hex 摘要。
fn snapshot_digest(snapshot: &Value) -> String {
    let mut value = snapshot.clone();
    if let Some(object) = value.as_object_mut() {
        object.remove("digest");
    }
    let text = serde_json::to_string(&value).unwrap_or_default();
    let hash = crate::crypto::sha256_hex(text.as_bytes());
    hash.chars().take(16).collect()
}

fn entry_counts(entries: &[Value]) -> Value {
    let count = |name: &str| {
        entries
            .iter()
            .filter(|entry| entry.get("state").and_then(Value::as_str) == Some(name))
            .count()
    };
    json!({
        "total": entries.len(),
        "active": count("active"),
        "stale": count("stale"),
        "unknown": count("unknown"),
        "resolved": count("resolved"),
        "done": count("done"),
        "failed": count("failed"),
        "replayBlocked": entries.iter().filter(|entry| entry.get("replayBlocked") == Some(&Value::Bool(true))).count(),
        "recovered": entries.iter().filter(|entry| entry.get("recovered") == Some(&Value::Bool(true))).count(),
    })
}

fn pending_tab_summaries(pending: &[Value]) -> Vec<Value> {
    let mut by_tab: std::collections::BTreeMap<u64, Vec<&Value>> =
        std::collections::BTreeMap::new();
    let mut no_tab: Vec<&Value> = Vec::new();
    for entry in pending {
        match entry.get("tabId").and_then(Value::as_u64) {
            Some(tab_id) => by_tab.entry(tab_id).or_default().push(entry),
            None => no_tab.push(entry),
        }
    }
    let mut rows: Vec<Value> = by_tab
        .into_iter()
        .map(|(tab_id, entries)| tab_summary(tab_id, &entries))
        .collect();
    if !no_tab.is_empty() {
        rows.push(tab_summary(0, &no_tab));
    }
    rows.sort_by(|left, right| {
        right["pending"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&left["pending"].as_u64().unwrap_or(0))
    });
    rows
}

fn tab_summary(tab_id: u64, entries: &[&Value]) -> Value {
    let count_state = |name: &str| {
        entries
            .iter()
            .filter(|entry| entry.get("state").and_then(Value::as_str) == Some(name))
            .count()
    };
    let mut sessions: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    sessions.sort();
    sessions.dedup();
    let mut methods: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    methods.sort();
    methods.dedup();
    json!({
        "tabId": if tab_id == 0 { Value::Null } else { json!(tab_id) },
        "pending": entries.len(),
        "unknown": count_state("unknown"),
        "stale": count_state("stale"),
        "active": count_state("active"),
        "replayBlocked": entries.iter().filter(|entry| entry.get("replayBlocked") == Some(&Value::Bool(true))).count(),
        "recovered": entries.iter().filter(|entry| entry.get("recovered") == Some(&Value::Bool(true))).count(),
        "sessions": sessions,
        "methods": methods,
        "oldestAgeMs": 0,
        "entries": entries,
    })
}

/// 构造结构化账本快照（`schema=1`、16 位 digest）。
pub fn build_snapshot(state: &DaemonState) -> Value {
    let status = state.intent_wal().node_status(500);
    let entries = state.intent_wal().node_entries();
    let pending = status
        .get("pending")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let recent = status
        .get("recent")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tabs = pending_tab_summaries(&pending);
    let mut counts = entry_counts(&entries);
    if counts["total"].as_u64().unwrap_or(0) == 0 {
        counts["total"] = json!(pending.len());
    }
    counts["pending"] = json!(pending.len());
    counts["pendingUnknown"] = json!(pending
        .iter()
        .filter(|entry| entry.get("state").and_then(Value::as_str) == Some("unknown"))
        .count());
    counts["pendingStale"] = json!(pending
        .iter()
        .filter(|entry| entry.get("state").and_then(Value::as_str) == Some("stale"))
        .count());
    counts["pendingActive"] = json!(pending
        .iter()
        .filter(|entry| entry.get("state").and_then(Value::as_str) == Some("active"))
        .count());
    counts["replayBlocked"] = json!(pending
        .iter()
        .filter(|entry| entry.get("replayBlocked") == Some(&Value::Bool(true)))
        .count());
    counts["tabs"] = json!(tabs.len());
    let at = now_ms();
    let mut snapshot = json!({
        "schema": 1,
        "kind": "bridge/ledger-snapshot",
        "at": iso_time(at),
        "generatedAtMs": at,
        "staleMs": status["staleMs"],
        "counts": counts,
        "tabs": tabs,
        "pending": pending,
        "pendingTruncated": false,
        "pendingTruncatedCount": 0,
        "recent": recent.into_iter().take(20).collect::<Vec<_>>(),
        "wal": status["wal"],
        "durability": status["durability"],
        "recovery": state.intent_wal().node_status(1)["recovery"],
    });
    let digest = snapshot_digest(&snapshot);
    snapshot["digest"] = json!(digest);
    snapshot
}

/// 写对账快照（`persist=true` / `ledger snapshot --out` 的 daemon 侧持久化）。
pub fn persist_snapshot(state: &DaemonState, snapshot: &Value) -> Value {
    let path = snapshot_path(state);
    let text = serde_json::to_string_pretty(snapshot).unwrap_or_default();
    match std::fs::write(&path, &text) {
        Ok(()) => json!({
            "ok": true,
            "path": path.display().to_string(),
            "bytes": text.len(),
            "at": iso_time(now_ms()),
            "digest": snapshot["digest"],
            "counts": snapshot["counts"],
            "snapshotAt": snapshot["at"],
        }),
        Err(error) => json!({
            "ok": false,
            "error": "E_LEDGER_IO",
            "reason": "write-failed",
            "message": format!("写入快照失败：{error}"),
        }),
    }
}

fn current_counts(state: &DaemonState) -> Value {
    let snapshot = build_snapshot(state);
    json!({
        "pending": snapshot["counts"]["pending"],
        "unknown": snapshot["counts"]["pendingUnknown"],
        "stale": snapshot["counts"]["pendingStale"],
        "replayBlocked": snapshot["counts"]["replayBlocked"],
    })
}

fn compare_snapshots(previous: &Value, current: &Value) -> Value {
    let blank = Vec::new();
    let before: std::collections::HashMap<String, &Value> = previous
        .get("pending")
        .and_then(Value::as_array)
        .unwrap_or(&blank)
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), entry))
        })
        .collect();
    let after: std::collections::HashMap<String, &Value> = current
        .get("pending")
        .and_then(Value::as_array)
        .unwrap_or(&blank)
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), entry))
        })
        .collect();
    let mut resolved_since: Vec<Value> = Vec::new();
    let mut still_blocked: Vec<Value> = Vec::new();
    let mut became_unknown: Vec<Value> = Vec::new();
    for (id, entry) in &before {
        let Some(now) = after.get(id) else {
            resolved_since.push(json!({
                "id": id, "tabId": entry["tabId"], "method": entry["method"], "state": entry["state"],
            }));
            continue;
        };
        let state = now.get("state").and_then(Value::as_str).unwrap_or("");
        if state == "unknown"
            || state == "stale"
            || now.get("replayBlocked") == Some(&Value::Bool(true))
        {
            still_blocked.push(json!({
                "id": id, "tabId": now["tabId"], "method": now["method"], "state": now["state"],
                "recovered": now["recovered"],
            }));
        }
    }
    for (id, entry) in &after {
        if !before.contains_key(id) {
            became_unknown.push(json!({
                "id": id, "tabId": entry["tabId"], "method": entry["method"], "state": entry["state"],
            }));
        }
    }
    let drift = !resolved_since.is_empty() || !became_unknown.is_empty();
    json!({
        "ok": true,
        "drift": drift,
        "stable": !drift,
        "resolvedSince": resolved_since,
        "becameUnknown": became_unknown,
        "stillBlocked": still_blocked,
        "counts": {
            "previousPending": before.len(),
            "currentPending": after.len(),
            "resolvedSince": resolved_since.len(),
            "stillBlocked": still_blocked.len(),
            "becameUnknown": became_unknown.len(),
        },
    })
}

/// 恢复对账：读持久化快照并与当前账本比较（只产证据，不自动解锁）。
pub fn restore(state: &DaemonState) -> Value {
    let path = snapshot_path(state);
    let current = build_snapshot(state);
    let current_counts = json!({
        "pending": current["counts"]["pending"],
        "unknown": current["counts"]["pendingUnknown"],
        "replayBlocked": current["counts"]["replayBlocked"],
    });
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return json!({
                "ok": true, "exists": false, "at": iso_time(now_ms()),
                "path": path.display().to_string(), "restored": 0, "snapshot": Value::Null,
                "current": current_counts, "drift": Value::Null, "blocked": current["counts"]["replayBlocked"],
            });
        }
        Err(error) => {
            return json!({
                "ok": false, "exists": true, "at": iso_time(now_ms()),
                "path": path.display().to_string(), "error": "E_LEDGER_IO", "reason": "read-failed",
                "message": format!("读取快照失败：{error}"), "current": current_counts,
                "drift": Value::Null, "blocked": current["counts"]["replayBlocked"],
            });
        }
    };
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return json!({
                "ok": false, "exists": true, "at": iso_time(now_ms()),
                "path": path.display().to_string(), "error": "E_LEDGER_IO", "reason": "invalid-json",
                "message": format!("JSON 解析失败：{error}"), "validation": {"ok": false, "errors": ["invalid-json"], "digestOk": false},
                "current": current_counts, "drift": Value::Null, "blocked": current["counts"]["replayBlocked"],
            });
        }
    };
    let mut errors: Vec<String> = Vec::new();
    if parsed.get("schema").and_then(Value::as_u64) != Some(1) {
        errors.push("schema 不是 1".to_string());
    }
    if parsed.get("kind").and_then(Value::as_str) != Some("bridge/ledger-snapshot") {
        errors.push("kind 不是 bridge/ledger-snapshot".to_string());
    }
    if !parsed.get("counts").is_some_and(Value::is_object) {
        errors.push("counts 缺失".to_string());
    }
    if !parsed.get("pending").is_some_and(Value::is_array) {
        errors.push("pending 不是数组".to_string());
    }
    if !parsed.get("tabs").is_some_and(Value::is_array) {
        errors.push("tabs 不是数组".to_string());
    }
    let expected = snapshot_digest(&parsed);
    let digest_ok = parsed.get("digest").and_then(Value::as_str) == Some(expected.as_str());
    if !digest_ok {
        errors.push("digest 不一致（快照被改写或损坏）".to_string());
    }
    let validation = json!({"ok": errors.is_empty(), "errors": errors, "digestOk": digest_ok});
    if !errors.is_empty() {
        return json!({
            "ok": false, "exists": true, "at": iso_time(now_ms()),
            "path": path.display().to_string(),
            "error": "E_LEDGER_IO",
            "reason": if digest_ok { "invalid-schema" } else { "digest-mismatch" },
            "validation": validation,
            "message": errors.join("；"),
            "current": current_counts, "drift": Value::Null, "blocked": current["counts"]["replayBlocked"],
        });
    }
    let drift = compare_snapshots(&parsed, &current);
    let age_ms = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| now_ms().saturating_sub(duration.as_millis() as i64))
        .unwrap_or(0);
    json!({
        "ok": true,
        "exists": true,
        "at": iso_time(now_ms()),
        "path": path.display().to_string(),
        "ageMs": age_ms,
        "snapshotAt": parsed["at"],
        "digestOk": digest_ok,
        "snapshotCounts": parsed["counts"],
        "current": {
            "pending": current["counts"]["pending"],
            "unknown": current["counts"]["pendingUnknown"],
            "stale": current["counts"]["pendingStale"],
            "replayBlocked": current["counts"]["replayBlocked"],
        },
        "drift": drift,
        "blocked": drift["stillBlocked"].as_array().map(Vec::len).unwrap_or(0),
        "restored": drift["stillBlocked"].as_array().map(Vec::len).unwrap_or(0),
    })
}

/// `ledger.status`：默认载荷 + 显式 `snapshot` / `persist` / `compare` / `recovery`。
pub fn status(state: &DaemonState, params: &Value) -> Value {
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .unwrap_or(20) as usize;
    let mut result = state.intent_wal().node_status(limit);
    let wants = ["snapshot", "compare", "persist", "recovery"]
        .iter()
        .any(|key| params.get(*key).and_then(Value::as_bool) == Some(true));
    if !wants {
        return result;
    }
    let snapshot = build_snapshot(state);
    result["snapshot"] = snapshot.clone();
    if params.get("persist").and_then(Value::as_bool) == Some(true) {
        result["persisted"] = persist_snapshot(state, &snapshot);
    }
    if params.get("compare").and_then(Value::as_bool) == Some(true) {
        result["restore"] = restore(state);
    }
    if params.get("recovery").and_then(Value::as_bool) == Some(true) {
        result["recoveryReport"] = recovery_report(state, limit);
    }
    result
}

/// 供 status views=ledger 的精简摘要。
pub fn summary(state: &DaemonState) -> Value {
    let status = state.intent_wal().node_status(1);
    let pending = status
        .get("pending")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tabs = pending_tab_summaries(&pending);
    let restored = restore(state);
    json!({
        "at": iso_time(now_ms()),
        "staleMs": status["staleMs"],
        "pending": pending.len(),
        "unknown": pending.iter().filter(|entry| entry["state"] == "unknown").count(),
        "stale": pending.iter().filter(|entry| entry["state"] == "stale").count(),
        "active": pending.iter().filter(|entry| entry["state"] == "active").count(),
        "replayBlocked": pending.iter().filter(|entry| entry["replayBlocked"] == true).count(),
        "tabs": tabs.len(),
        "wal": status["wal"],
        "durability": status["durability"],
        "recovery": status["recovery"],
        "snapshot": {
            "path": snapshot_path(state).display().to_string(),
            "lastPersisted": Value::Null,
            "restore": {
                "ok": restored["ok"],
                "exists": restored["exists"],
                "at": restored["at"],
                "blocked": restored["blocked"],
                "drift": restored["drift"].is_null().then_some(Value::Null).unwrap_or_else(|| json!({
                    "drift": restored["drift"]["drift"],
                    "counts": restored["drift"]["counts"],
                })),
            },
        },
    })
}

/// 崩溃恢复报告（`ledger.status recovery=true`）。
pub fn recovery_report(state: &DaemonState, _limit: usize) -> Value {
    let status = state.intent_wal().node_status(500);
    let pending = status
        .get("pending")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut entries: Vec<Value> = Vec::new();
    let mut required: Vec<Value> = Vec::new();
    let mut candidates: Vec<Value> = Vec::new();
    let mut still_active: Vec<Value> = Vec::new();
    let mut manual_required = 0_u64;
    let mut explicit_only = 0_u64;
    let mut reconcile_eligible = 0_u64;
    for entry in &pending {
        let entry_state = entry["state"].as_str().unwrap_or("");
        let recovered = entry["recovered"] == true;
        let non_idempotent = entry["nonIdempotent"] == true;
        let replay_blocked = entry["replayBlocked"] == true;
        let explicit = recovered && non_idempotent;
        let class = if entry_state == "active" {
            "still-active"
        } else if explicit {
            "manual-required"
        } else if entry_state == "unknown" || entry_state == "stale" || replay_blocked {
            "manual-required"
        } else {
            "reconcile-eligible"
        };
        let mut row = entry.clone();
        row["class"] = json!(class);
        row["manualRequired"] = json!(class == "manual-required");
        row["autoResolvable"] = json!(false);
        row["explicitOnly"] = json!(explicit);
        row["recommendation"] = json!(if entry_state == "active" {
            "wait-for-completion"
        } else if explicit {
            "ask-human-confirmed-or-not-applied"
        } else {
            "manual-resolve-or-reconcile"
        });
        if class == "manual-required" {
            manual_required += 1;
            if explicit {
                explicit_only += 1;
                required.push(row.clone());
            } else {
                candidates.push(row.clone());
            }
        } else if class == "reconcile-eligible" {
            reconcile_eligible += 1;
            candidates.push(row.clone());
        } else {
            still_active.push(row.clone());
        }
        entries.push(row);
    }
    let at = now_ms();
    json!({
        "schema": 1,
        "kind": "bridge/recovery-report",
        "at": at,
        "generatedAt": iso_time(at),
        "summary": {
            "autoResolved": 0,
            "manualRequired": manual_required,
            "explicitOnly": explicit_only,
            "reconcileEligible": reconcile_eligible,
            "stillActive": still_active.len(),
            "replayBlocked": pending.iter().filter(|entry| entry["replayBlocked"] == true).count(),
            "recovered": pending.iter().filter(|entry| entry["recovered"] == true).count(),
            "leaseConflicts": {"total": 0, "high": 0, "warn": 0, "info": 0},
            "policy": "never-auto-resolve",
        },
        "ledger": {
            "pending": pending.len(),
            "unknown": pending.iter().filter(|entry| entry["state"] == "unknown").count(),
            "stale": pending.iter().filter(|entry| entry["state"] == "stale").count(),
            "active": pending.iter().filter(|entry| entry["state"] == "active").count(),
            "replayBlocked": pending.iter().filter(|entry| entry["replayBlocked"] == true).count(),
            "staleMs": status["staleMs"],
            "wal": status["wal"],
            "durability": status["durability"],
        },
        "sessions": {"plan": Value::Null, "recovery": Value::Null},
        "leases": {"totals": Value::Null, "orphans": 0, "reclaim": Value::Null, "conflicts": {"total": 0, "high": 0, "warn": 0, "info": 0}},
        "manualResolve": {
            "policy": {
                "autoResolve": false,
                "explicitOutcomes": ["confirmed", "not-applied"],
                "legacyOutcomes": ["abandoned", "reconciled"],
                "requireExplicitForRecoveredNonIdempotent": true,
                "allowResolveActive": false,
                "allowResolveMissing": false,
                "note": "崩溃恢复不自动 resolve；非幂等未知动作必须人工确认 confirmed 或 not-applied",
            },
            "required": required,
            "candidates": candidates,
            "stillActive": still_active,
            "blocked": manual_required,
        },
        "tabs": [],
        "methods": [],
        "entries": entries,
        "entriesTruncated": false,
        "recommendations": [],
        "invariants": [
            {"code": "never-auto-resolve", "ok": true, "detail": "恢复只产证据；autoResolved 恒为 0"},
            {"code": "explicit-outcome-for-non-idempotent", "ok": true, "detail": "非幂等恢复意图只接受 confirmed|not-applied"},
            {"code": "active-not-resolved", "ok": true, "detail": "active 意图不进入可 resolve 列表"},
        ],
        "checklist": [],
    })
}

/// 人工 resolve 参数错误（RPC 层映射成 E_BAD_ARG + data）。
#[derive(Debug)]
pub struct ResolveError {
    pub code: String,
    pub message: String,
    pub data: Option<Value>,
}

impl ResolveError {
    fn bad_arg(message: impl Into<String>) -> Self {
        Self {
            code: "E_BAD_ARG".to_string(),
            message: message.into(),
            data: None,
        }
    }
}

fn manual_plan(
    state: &DaemonState,
    ids: &[String],
    outcome: &str,
    by: Option<&str>,
    dry_run: bool,
) -> Result<Value, ResolveError> {
    let Some(normalized) = normalize_outcome(outcome) else {
        return Err(ResolveError {
            code: "E_BAD_ARG".to_string(),
            message: format!(
                "未知的 resolve 结论：{outcome}（允许：{}）",
                RESOLVE_OUTCOMES.join("|")
            ),
            data: Some(json!({"allowedOutcomes": RESOLVE_OUTCOMES})),
        });
    };
    if ids.is_empty() {
        return Err(ResolveError::bad_arg("人工 resolve 需要至少一个账本 id"));
    }
    let status = state.intent_wal().node_status(500);
    let pending = status
        .get("pending")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let index: std::collections::HashMap<String, Value> = pending
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id.to_string(), entry.clone()))
        })
        .collect();
    let explicit = crate::intent_wal::is_explicit_outcome(normalized);
    let mut targets: Vec<Value> = Vec::new();
    let mut counts = (0_u64, 0_u64, 0_u64, 0_u64); // requested, eligible, protected, active, missing
    let mut missing = 0_u64;
    for id in ids {
        let Some(entry) = index.get(id) else {
            missing += 1;
            targets.push(json!({
                "id": id, "status": "missing", "resolvable": false, "reason": "not-pending",
                "message": "账本没有该 id 的 pending 记录（可能已结算或从未存在）",
            }));
            continue;
        };
        let entry_state = entry["state"].as_str().unwrap_or("");
        let recovered = entry["recovered"] == true;
        let non_idempotent = entry["nonIdempotent"] == true;
        let replay_blocked = entry["replayBlocked"] == true;
        let explicit_only = recovered && non_idempotent;
        if entry_state == "active" {
            counts.3 += 1;
            targets.push(json!({
                "id": id, "status": "active", "resolvable": false, "reason": "still-active",
                "classification": {"id": id, "state": entry_state, "method": entry["method"]},
                "message": "意图仍在执行中，不能 resolve",
            }));
        } else if (explicit_only || (replay_blocked && non_idempotent)) && !explicit {
            counts.2 += 1;
            let message = format!(
                "崩溃恢复的非幂等意图（{}）只接受 confirmed|not-applied，收到 \"{}\"",
                entry["method"].as_str().unwrap_or("?"),
                normalized
            );
            targets.push(json!({
                "id": id, "status": "protected", "resolvable": false,
                "reason": "explicit-outcome-required",
                "requiredOutcomes": ["confirmed", "not-applied"],
                "classification": {"id": id, "state": entry_state, "method": entry["method"]},
                "message": message,
            }));
        } else {
            counts.1 += 1;
            targets.push(json!({
                "id": id, "status": "eligible", "resolvable": true, "reason": "eligible",
                "classification": {"id": id, "state": entry_state, "method": entry["method"]},
            }));
        }
    }
    counts.0 = ids.len() as u64;
    let at = now_ms();
    let plan = json!({
        "ok": true,
        "at": at,
        "generatedAt": iso_time(at),
        "outcome": normalized,
        "effect": if explicit { if matches!(normalized, "not-applied" | "none") { "none" } else { "applied" } } else { "unknown" },
        "explicit": explicit,
        "by": by,
        "targets": targets,
        "counts": {
            "requested": counts.0, "eligible": counts.1, "protected": counts.2,
            "active": counts.3, "missing": missing,
        },
        "policy": {
            "autoResolve": false,
            "explicitRequired": counts.2 > 0,
            "allowResolveActive": false,
            "allowResolveMissing": false,
        },
    });
    if dry_run {
        let mut planned = plan;
        planned["dryRun"] = Value::Bool(true);
        return Ok(planned);
    }
    let mut resolved: Vec<Value> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    for target in plan["targets"].as_array().cloned().unwrap_or_default() {
        if target["status"] != "eligible" {
            continue;
        }
        let Some(id) = target["id"].as_str() else {
            continue;
        };
        match state.intent_wal().resolve_outcome(id, normalized, by) {
            Ok(entry) => resolved.push(json!({
                "id": id, "ok": true, "state": entry["state"], "outcome": entry["outcome"],
                "duplicate": entry.get("duplicate") == Some(&Value::Bool(true)),
                "method": target["classification"]["method"],
                "tabId": target["classification"]["tabId"],
            })),
            Err((code, message)) => {
                failed.push(json!({"id": id, "ok": false, "code": code, "message": message}))
            }
        }
    }
    let plan_counts = plan["counts"].clone();
    Ok(json!({
        "ok": failed.is_empty(),
        "at": at,
        "generatedAt": iso_time(at),
        "outcome": normalized,
        "by": by,
        "resolved": resolved,
        "failed": failed,
        "protected": plan["targets"].as_array().cloned().unwrap_or_default().iter().filter(|item| item["status"] == "protected").map(|item| json!({"id": item["id"], "reason": item["reason"], "requiredOutcomes": item["requiredOutcomes"]})).collect::<Vec<_>>(),
        "active": plan["targets"].as_array().cloned().unwrap_or_default().iter().filter(|item| item["status"] == "active").map(|item| item["id"].clone()).collect::<Vec<_>>(),
        "missing": plan["targets"].as_array().cloned().unwrap_or_default().iter().filter(|item| item["status"] == "missing").map(|item| item["id"].clone()).collect::<Vec<_>>(),
        "counts": {
            "requested": plan_counts["requested"], "eligible": plan_counts["eligible"],
            "protected": plan_counts["protected"], "active": plan_counts["active"],
            "missing": plan_counts["missing"],
            "resolved": resolved.len(), "failed": failed.len(),
            "skipped": plan_counts["requested"].as_u64().unwrap_or(0) - resolved.len() as u64 - failed.len() as u64,
        },
        "autoResolved": 0,
        "note": "人工 resolve：只处理 eligible；protected/active/missing 保持原状（不会被自动解锁）",
    }))
}

/// `ledger.resolve`：单条 / dry-run / ids 两段式 / all|tabId 批量和解。
pub fn resolve(state: &DaemonState, params: &Value) -> Result<Value, ResolveError> {
    let outcome = params
        .get("outcome")
        .and_then(Value::as_str)
        .unwrap_or("abandoned");
    let by = params.get("by").and_then(Value::as_str);
    let dry_run = params.get("dryRun").and_then(Value::as_bool) == Some(true);
    if let Some(Value::Array(items)) = params.get("ids") {
        let ids: Vec<String> = items
            .iter()
            .filter_map(|value| {
                value
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
            .collect();
        return manual_plan(state, &ids, outcome, by, dry_run);
    }
    if let Some(id) = params.get("id").and_then(Value::as_str) {
        if dry_run {
            return manual_plan(state, &[id.to_string()], outcome, by, true);
        }
        let entry = state
            .intent_wal()
            .resolve_outcome(id, outcome, by.or(Some("rpc")))
            .map_err(|(code, message)| ResolveError {
                code,
                message,
                data: None,
            })?;
        return Ok(json!({"entry": entry}));
    }
    if params.get("tabId").is_some() || params.get("all").and_then(Value::as_bool) == Some(true) {
        let all = params.get("all").and_then(Value::as_bool) == Some(true);
        let tab_id = params.get("tabId").and_then(Value::as_u64);
        if !all && tab_id.is_none() {
            return Err(ResolveError::bad_arg(
                "ledger reconcile 需要 tabId 或 all=true",
            ));
        }
        return Ok(state.intent_wal().reconcile_entries(
            tab_id,
            all,
            outcome,
            by.or(Some("rpc-tab")),
            dry_run,
        ));
    }
    Err(ResolveError::bad_arg("ledger.resolve 需要 id"))
}

/// `ledger.request { action: status }`：Node 形状 + 旧嵌套兼容字段。
pub fn request_status(state: &DaemonState, params: &Value) -> Value {
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .unwrap_or(20) as usize;
    let mut node = state.intent_wal().node_status(limit);
    let pending = node
        .get("pending")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let frozen = pending.iter().any(|entry| {
        matches!(entry["state"].as_str(), Some("unknown" | "stale"))
            || entry["replayBlocked"] == true
    });
    let session_id = params
        .get("session_id")
        .or_else(|| params.get("sessionId"))
        .or_else(|| params.get("session"))
        .and_then(Value::as_str)
        .map(str::to_string);
    node["action"] = json!("status");
    node["session_id"] = session_id.map(Value::String).unwrap_or(Value::Null);
    node["frozen"] = json!(frozen);
    node["pending_unknown"] = node["pending"].clone();
    // 旧调用方（0.3.0 形状）兼容：顶层 counts + 嵌套 result。
    let legacy = state.intent_wal().status();
    node["counts"] = legacy["counts"].clone();
    node["result"] = legacy;
    node
}
