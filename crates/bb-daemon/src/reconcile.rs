//! 三链对账（`ledger.reconcile`）：审计行 ↔ WAL 意图 ↔ 会话运行日志。
//!
//! 目的：一次调用回答"三条记录链是否互相对得上"，并给出孤儿清单：
//! - `walWithoutAudit`：WAL 已终结（settled/failed）但审计里找不到对应行（审计丢写）；
//! - `auditWithoutWal`：副作用类方法的审计行在 WAL 里没有意图（WAL 漏写/绕过）；
//! - `runLogWithoutAudit`：运行日志里的动作条目在审计里没有对应行；
//! - `unknown`：崩溃遗留、尚未对账的意图（变更闸门依赖）。
//!
//! 匹配口径（显式、可解释）：方法名相同 + 审计 ts 落在意图 at 之后 120s 内（允许 100ms 时钟抖动前移）
//! + `ok` 一致 + 失败时错误码一致；一行审计最多匹配一条意图（贪心）。
//! `auditHash` 是审计文件的 sha256 指纹，用于跨报告比对"同一份审计"。

use std::path::Path;

use serde_json::{json, Value};

fn read_audit(home: &Path) -> Vec<Value> {
    let dir = home.join("audit");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut files: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                rows.push(value);
            }
        }
    }
    rows
}

fn audit_hash(home: &Path) -> String {
    let dir = home.join("audit");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return String::new();
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    let mut joined = Vec::new();
    for file in files {
        if let Ok(bytes) = std::fs::read(&file) {
            joined.extend_from_slice(&bytes);
        }
    }
    crate::crypto::sha256_hex(&joined)
}

fn effect_aware(method: &str) -> bool {
    crate::policy::execution_policy(method, &json!({}))
        .outcome
        .is_effect_aware_action()
}

pub fn run(
    home: &Path,
    wal: &crate::intent_wal::IntentWal,
    run_log: &crate::run_log::RunLog,
) -> Value {
    let audit_rows = read_audit(home);
    let wal_rows = wal.entries();
    let status = wal.status();
    let unknown = status
        .get("unknown")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut used = vec![false; audit_rows.len()];
    let mut matched = 0_usize;
    let mut wal_without_audit: Vec<Value> = Vec::new();

    for row in &wal_rows {
        let intent = &row["intent"];
        let method = intent.get("method").and_then(Value::as_str).unwrap_or("");
        let at = intent.get("at").and_then(Value::as_i64).unwrap_or(0);
        let state = row.get("state").and_then(Value::as_str).unwrap_or("");
        if state != "settled" && state != "failed" {
            continue; // dispatched（在途）或崩溃遗留：归 unknown，不在本项匹配
        }
        let expected_ok = state == "settled";
        let code = row.get("code").and_then(Value::as_str);
        let found = audit_rows.iter().enumerate().position(|(index, audit)| {
            if used[index] {
                return false;
            }
            let same_method = audit.get("method").and_then(Value::as_str) == Some(method);
            let ts = audit.get("ts").and_then(Value::as_i64).unwrap_or(0);
            let in_window = ts >= at - 100 && ts <= at + 120_000;
            let same_ok = audit.get("ok").and_then(Value::as_bool) == Some(expected_ok);
            let same_code = expected_ok || audit.get("code").and_then(Value::as_str) == code;
            same_method && in_window && same_ok && same_code
        });
        if let Some(index) = found {
            used[index] = true;
            matched += 1;
        } else {
            wal_without_audit.push(json!({
                "id": row["id"],
                "method": method,
                "state": state,
                "at": at,
            }));
        }
    }

    // 审计里副作用类方法的行必须能在 WAL 里找到意图（在途/已终结都算）。
    let wal_methods: std::collections::HashSet<&str> = wal_rows
        .iter()
        .filter_map(|row| row["intent"].get("method").and_then(Value::as_str))
        .collect();
    let mut audit_without_wal: Vec<Value> = Vec::new();
    for (index, row) in audit_rows.iter().enumerate() {
        if used[index] {
            continue;
        }
        let method = row.get("method").and_then(Value::as_str).unwrap_or("");
        if effect_aware(method) && !wal_methods.contains(method) {
            audit_without_wal.push(json!({
                "method": method,
                "ts": row.get("ts").cloned().unwrap_or(Value::Null),
                "ok": row.get("ok").cloned().unwrap_or(Value::Null),
            }));
        }
    }

    // run_log 的动作条目 → 审计行（同方法 + 时间窗）。
    let mut runlog_without_audit: Vec<Value> = Vec::new();
    let mut runlog_entries = 0_usize;
    let mut sessions = run_log.sessions();
    if sessions.is_empty() {
        sessions = status_session_names(&wal_rows);
    }
    for session in &sessions {
        for entry in run_log.list(session, 10_000) {
            runlog_entries += 1;
            let method = entry.get("method").and_then(Value::as_str).unwrap_or("");
            let at = entry.get("at").and_then(Value::as_i64).unwrap_or(0);
            let ok = entry.get("ok").and_then(Value::as_bool).unwrap_or(true);
            let found = audit_rows.iter().any(|audit| {
                let same_method = audit.get("method").and_then(Value::as_str) == Some(method);
                let ts = audit.get("ts").and_then(Value::as_i64).unwrap_or(0);
                let same_ok = audit.get("ok").and_then(Value::as_bool) == Some(ok);
                same_method && same_ok && ts >= at - 100 && ts <= at + 120_000
            });
            if !found {
                runlog_without_audit.push(json!({
                    "session": session,
                    "method": method,
                    "at": at,
                    "ok": ok,
                }));
            }
        }
    }

    let counts = json!({
        "auditRows": audit_rows.len(),
        "walIntents": wal_rows.len(),
        "walMatched": matched,
        "runLogEntries": runlog_entries,
        "unknown": unknown.len(),
    });
    let all_ok = wal_without_audit.is_empty()
        && audit_without_wal.is_empty()
        && runlog_without_audit.is_empty()
        && unknown.is_empty();

    json!({
        "counts": counts,
        "matched": matched,
        "walWithoutAudit": cap(wal_without_audit),
        "auditWithoutWal": cap(audit_without_wal),
        "runLogWithoutAudit": cap(runlog_without_audit),
        "unknown": unknown,
        "auditHash": audit_hash(home),
        "allOk": all_ok,
        "note": "匹配口径：方法 + 审计 ts∈[at-100ms, at+120s] + ok/错误码一致；一行审计最多匹配一条意图",
    })
}

fn cap(mut rows: Vec<Value>) -> Vec<Value> {
    if rows.len() > 50 {
        rows.truncate(50);
    }
    rows
}

fn status_session_names(wal_rows: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = wal_rows
        .iter()
        .filter_map(|row| {
            row["intent"]
                .get("session")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    names.sort();
    names.dedup();
    names
}
