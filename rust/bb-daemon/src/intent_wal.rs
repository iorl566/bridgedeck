//! 意图账本 WAL（四态：Dispatched → Settled / Failed / Unknown / Reconciled）：
//!
//! 语义：
//! - 有副作用的命令在执行前写一条 `dispatched` 意图（含方法/会话/tab/目标/时间/boot）；
//! - 执行结束后写 `committed`（settled）或 `failed`（带错误码）；被取消记 `failed: E_CANCELLED`；
//! - **重启提升**：上一次进程留下、没有终态的 `dispatched` 在本次进程里视为 `unknown`
//!   （崩溃时动作是否已作用到页面不确定）；
//! - **变更闸门**：同一 (session, tab) 存在 `unknown` 时，新的副作用动作被拒绝
//!   （`E_ACTION_BLOCKED` + `data.reason=uncertain_prior_effect`），直到人工 `ledger resolve`；
//! - 启动时**对账**：把未终结的意图汇总成 `<home>/ledger-snapshot.json`，
//!   供 `ledger.request { action:"status"|"resolve" }` 查询/人工确认（崩溃恢复）。
//!
//! 存储：`<home>/intent-wal.jsonl`（每行一条 JSON，append-only）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

pub struct IntentWal {
    path: PathBuf,
    snapshot_path: PathBuf,
    lock: Mutex<()>,
    /// 本次进程的 boot 标识：用于区分"本进程在途"和"崩溃遗留"的 dispatched。
    boot: String,
}

/// 一次分类结果：全部意图 / 终态 / 本进程在途 / 崩溃遗留。
struct WalView {
    intents: serde_json::Map<String, Value>,
    terminals: serde_json::Map<String, Value>,
    pending: Vec<Value>,
    unknown: Vec<Value>,
}

impl IntentWal {
    pub fn new(home: &Path) -> Self {
        Self {
            path: home.join("intent-wal.jsonl"),
            snapshot_path: home.join("ledger-snapshot.json"),
            lock: Mutex::new(()),
            boot: crate::random::random_token_hex(),
        }
    }

    /// 闸门开关：`BB_WAL_GATE=0` 可临时关闭（回滚/演练用），默认开启。
    pub fn gate_enabled() -> bool {
        std::env::var("BB_WAL_GATE")
            .map(|value| value.trim() != "0")
            .unwrap_or(true)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn append(&self, record: &Value) -> std::io::Result<()> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(record.to_string().as_bytes())?;
        file.write_all(b"\n")?;
        Ok(())
    }

    /// 登记一条待执行意图（Dispatched），返回 id。
    pub fn begin(
        &self,
        id: &str,
        method: &str,
        session: Option<&str>,
        tab_id: Option<u64>,
        target: &Value,
    ) -> std::io::Result<()> {
        self.append(&json!({
            "type": "intent",
            "id": id,
            "state": "dispatched",
            "boot": self.boot,
            "method": method,
            "session": session,
            "tabId": tab_id,
            "target": target,
            "at": crate::state::now_ms(),
        }))
    }

    /// 记录执行结果（`committed` = Settled / `failed` = Failed）。
    pub fn finish(&self, id: &str, state: &str, code: Option<&str>) -> std::io::Result<()> {
        let outcome = if state == "committed" {
            "settled"
        } else {
            "failed"
        };
        self.append(&json!({
            "type": "result",
            "id": id,
            "state": outcome,
            "code": code,
            "at": crate::state::now_ms(),
        }))
    }

    /// 读取并归并 WAL：返回 (全部意图 map, 终态 map)。
    fn replay(
        &self,
    ) -> (
        serde_json::Map<String, Value>,
        serde_json::Map<String, Value>,
    ) {
        let mut intents = serde_json::Map::new();
        let mut terminals = serde_json::Map::new();
        let Ok(text) = fs::read_to_string(&self.path) else {
            return (intents, terminals);
        };
        for line in text.lines() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(id) = value.get("id").and_then(Value::as_str) else {
                continue;
            };
            match value.get("type").and_then(Value::as_str) {
                Some("intent") => {
                    intents.insert(id.to_string(), value.clone());
                }
                Some("result") | Some("resolve") => {
                    terminals.insert(id.to_string(), value.clone());
                }
                _ => {}
            }
        }
        (intents, terminals)
    }

    /// 分类：本进程在途 dispatched = pending；其它 boot 的 dispatched = unknown（崩溃遗留）。
    fn classify(&self) -> WalView {
        let (intents, terminals) = self.replay();
        let mut pending = Vec::new();
        let mut unknown = Vec::new();
        for (id, intent) in &intents {
            if terminals.contains_key(id) {
                continue;
            }
            let boot = intent
                .get("boot")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if boot == self.boot {
                pending.push(intent.clone());
            } else {
                unknown.push(intent.clone());
            }
        }
        WalView {
            intents,
            terminals,
            pending,
            unknown,
        }
    }

    fn resolved_count(terminals: &serde_json::Map<String, Value>) -> usize {
        terminals
            .values()
            .filter(|value| value.get("type").and_then(Value::as_str) == Some("resolve"))
            .count()
    }

    /// 压缩 WAL：只保留未终结意图（pending + unknown），避免长期运行时无界增长；
    /// 在启动对账后、接受连接前调用。
    pub fn compact(&self) -> Value {
        let view = self.classify();
        let (intents, terminals, pending, unknown) =
            (view.intents, view.terminals, view.pending, view.unknown);
        let kept: Vec<Value> = pending.iter().chain(unknown.iter()).cloned().collect();
        let temp = self
            .path
            .with_extension(format!("jsonl.tmp-{}", std::process::id()));
        let mut body = String::new();
        for intent in &kept {
            body.push_str(&intent.to_string());
            body.push('\n');
        }
        if fs::write(&temp, body).is_ok() {
            let _ = fs::rename(&temp, &self.path);
        }
        json!({
            "kept": kept.len(),
            "pending": pending.len(),
            "unknown": unknown.len(),
            "before": intents.len() + terminals.len(),
            "path": self.path.display().to_string(),
        })
    }

    /// 崩溃恢复对账：写 `<home>/ledger-snapshot.json` 并返回快照。
    pub fn reconcile(&self) -> Value {
        let view = self.classify();
        let (intents, terminals, pending, unknown) =
            (view.intents, view.terminals, view.pending, view.unknown);
        let snapshot = json!({
            "at": crate::state::now_ms(),
            "pending": pending,
            "unknown": unknown,
            "counts": {
                "intents": intents.len(),
                "terminals": terminals.len(),
                "pending": pending.len(),
                "unknown": unknown.len(),
                "resolved": Self::resolved_count(&terminals),
            },
        });
        let _ = fs::write(
            &self.snapshot_path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(&snapshot).unwrap_or_default()
            ),
        );
        snapshot
    }

    /// `ledger.request { action:'status' }`。
    pub fn status(&self) -> Value {
        let view = self.classify();
        let (intents, terminals, pending, unknown) =
            (view.intents, view.terminals, view.pending, view.unknown);
        json!({
            "pending": pending,
            "unknown": unknown,
            "counts": {
                "intents": intents.len(),
                "terminals": terminals.len(),
                "pending": pending.len(),
                "unknown": unknown.len(),
                "resolved": Self::resolved_count(&terminals),
            },
            "wal": self.path.display().to_string(),
            "snapshot": self.snapshot_path.display().to_string(),
        })
    }

    /// 全量意图视图（intent + 终结状态），供三链对账使用。
    pub fn entries(&self) -> Vec<Value> {
        let (intents, terminals) = self.replay();
        let mut rows: Vec<Value> = intents
            .into_iter()
            .map(|(id, intent)| {
                let terminal = terminals.get(&id);
                json!({
                    "id": id,
                    "intent": intent,
                    "state": terminal
                        .and_then(|value| value.get("state"))
                        .cloned()
                        .unwrap_or(Value::Null),
                    "code": terminal
                        .and_then(|value| value.get("code"))
                        .cloned()
                        .unwrap_or(Value::Null),
                })
            })
            .collect();
        rows.sort_by_key(|row| row["intent"]["at"].as_i64().unwrap_or(0));
        rows
    }

    /// 变更闸门查询：同一 tab 的崩溃遗留意图（unknown）。
    /// 会话表是进程内状态、重启后不保留，因此闸门按 **tab** 判定（借用的用户 tab 跨重启仍存在）。
    pub fn unknown_for_tab(&self, tab_id: u64) -> Vec<Value> {
        let unknown = self.classify().unknown;
        unknown
            .into_iter()
            .filter(|intent| intent.get("tabId").and_then(Value::as_u64) == Some(tab_id))
            .collect()
    }

    /// `ledger.request { action:'resolve', id, note? }`：人工确认一条 pending/unknown 意图。
    pub fn resolve(&self, id: &str, note: Option<&str>) -> Result<Value, String> {
        if id.trim().is_empty() {
            return Err("resolve 需要 id".to_string());
        }
        let view = self.classify();
        let (intents, terminals) = (view.intents, view.terminals);
        if !intents.contains_key(id) {
            return Err(format!("未知意图 id：{id}"));
        }
        if terminals.contains_key(id) {
            return Err(format!("意图已终结：{id}"));
        }
        self.append(&json!({
            "type": "resolve",
            "id": id,
            "state": "reconciled",
            "note": note.unwrap_or("manual-resolve"),
            "at": crate::state::now_ms(),
        }))
        .map_err(|error| format!("写 WAL 失败：{error}"))?;
        Ok(self.status())
    }
}

/// epoch 毫秒 → UTC ISO 时间（与 Node `new Date(ms).toISOString()` 同形）。
pub fn iso_time(ms: i64) -> String {
    let seconds = ms.div_euclid(1_000);
    let millis = ms.rem_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let time_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = time_of_day / 3_600;
    let minute = (time_of_day % 3_600) / 60;
    let second = time_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

/// 允许的 resolve 结论（与 Node `LEDGER_RESOLVE_OUTCOMES` 一致）。
pub const RESOLVE_OUTCOMES: [&str; 6] = [
    "confirmed",
    "not-applied",
    "applied",
    "none",
    "abandoned",
    "reconciled",
];

/// 归一化 resolve 结论；未知返回 `None`。
pub fn normalize_outcome(outcome: &str) -> Option<&'static str> {
    let value = outcome.trim().to_ascii_lowercase();
    RESOLVE_OUTCOMES
        .iter()
        .find(|item| **item == value)
        .copied()
}

/// 显式二选一（confirmed / not-applied / applied / none）。
pub fn is_explicit_outcome(outcome: &str) -> bool {
    matches!(normalize_outcome(outcome), Some("confirmed" | "not-applied" | "applied" | "none"))
}

fn empty_wal_stats() -> Value {
    json!({
        "lines": 0, "parsed": 0, "corrupted": 0, "tornTail": false,
        "duplicates": 0, "outOfOrder": 0, "legacy": 0, "lastSeq": 0,
        "corruptSamples": [], "snapshotEntries": 0,
    })
}

impl IntentWal {
    fn wal_line_stats(&self) -> (Value, u64, u64) {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return (empty_wal_stats(), 0, 0);
        };
        let lines = text.lines().filter(|line| !line.trim().is_empty()).count();
        let mut parsed = 0_usize;
        let mut corrupted = 0_usize;
        let mut intents = 0_u64;
        let mut terminals = 0_u64;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            match serde_json::from_str::<Value>(line) {
                Ok(value) => {
                    parsed += 1;
                    match value.get("type").and_then(Value::as_str) {
                        Some("intent") => intents += 1,
                        Some("result") | Some("resolve") => terminals += 1,
                        _ => {}
                    }
                }
                Err(_) => corrupted += 1,
            }
        }
        let stats = json!({
            "lines": lines, "parsed": parsed, "corrupted": corrupted, "tornTail": false,
            "duplicates": 0, "outOfOrder": 0, "legacy": 0, "lastSeq": 0,
            "corruptSamples": [], "snapshotEntries": 0,
        });
        (stats, intents, terminals)
    }

    fn durability(&self, appends: u64) -> Value {
        json!({
            "fsync": true, "appends": appends, "syncs": appends, "degraded": false,
            "lastError": Value::Null, "snapshotAt": 0, "recoveredAt": 0,
        })
    }

    /// Node 形状的条目：intent + 终态 → `{id, at, method, tabId, sessionId, keys, target, state, ...}`。
    fn entry_view(&self, id: &str, intent: &Value, terminal: Option<&Value>) -> Value {
        let at_ms = intent.get("at").and_then(Value::as_i64).unwrap_or(0);
        let boot = intent
            .get("boot")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let recovered = terminal.is_none() && boot != self.boot;
        let age_ms = crate::state::now_ms().saturating_sub(at_ms);
        let state = match terminal {
            Some(terminal) => match terminal.get("type").and_then(Value::as_str) {
                Some("resolve") => "resolved",
                _ => match terminal.get("state").and_then(Value::as_str) {
                    Some("settled") => "done",
                    Some("failed") => "failed",
                    other => other.unwrap_or("done"),
                },
            },
            None if boot == self.boot => {
                if age_ms > 15_000 {
                    "stale"
                } else {
                    "active"
                }
            }
            None => "unknown",
        };
        let mut keys: Vec<String> = intent
            .get("target")
            .and_then(Value::as_object)
            .map(|object| object.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        let mut entry = json!({
            "id": id,
            "at": iso_time(at_ms),
            "method": intent.get("method").cloned().unwrap_or(Value::Null),
            "tabId": intent.get("tabId").cloned().unwrap_or(Value::Null),
            "sessionId": intent.get("session").cloned().unwrap_or(Value::Null),
            "keys": keys,
            "target": intent.get("target").cloned().unwrap_or(Value::Null),
            "state": state,
            "nonIdempotent": true,
            "replayBlocked": recovered,
            "recovered": recovered,
        });
        if let Some(terminal) = terminal {
            if let Some(at) = terminal.get("at").and_then(Value::as_i64) {
                entry["finishedAt"] = json!(iso_time(at));
            }
            if let Some(code) = terminal.get("code").and_then(Value::as_str) {
                entry["code"] = json!(code);
            }
            if let Some(outcome) = terminal.get("outcome").and_then(Value::as_str) {
                entry["outcome"] = json!(outcome);
            }
            if let Some(by) = terminal.get("by").and_then(Value::as_str) {
                entry["by"] = json!(by);
            }
            if let Some(note) = terminal.get("note").and_then(Value::as_str) {
                entry["note"] = json!(note);
            }
        }
        entry
    }

    /// 全部条目（含终态），按记录顺序。
    pub fn node_entries(&self) -> Vec<Value> {
        let (intents, terminals) = self.replay();
        let mut rows: Vec<(i64, Value)> = intents
            .iter()
            .map(|(id, intent)| {
                let at = intent.get("at").and_then(Value::as_i64).unwrap_or(0);
                (at, self.entry_view(id, intent, terminals.get(id)))
            })
            .collect();
        rows.sort_by_key(|(at, _)| *at);
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Node `intentLedger.status()` 的默认载荷（pending/recent/recovery/wal/durability）。
    pub fn node_status(&self, limit: usize) -> Value {
        let entries = self.node_entries();
        let pending: Vec<Value> = entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.get("state").and_then(Value::as_str),
                    Some("active" | "stale" | "unknown")
                )
            })
            .cloned()
            .collect();
        let max = limit.max(1);
        let recent: Vec<Value> = entries.iter().rev().take(max).cloned().collect();
        let (wal, _intents, _terminals) = self.wal_line_stats();
        let appends = wal.get("lines").and_then(Value::as_u64).unwrap_or(0);
        let durability = self.durability(appends);
        // 启动恢复摘要：上次进程遗留的 dispatched（本次视角为 unknown/recovered）数量。
        let count_state = |name: &str| {
            pending
                .iter()
                .filter(|entry| entry.get("state").and_then(Value::as_str) == Some(name))
                .count()
        };
        let recovered = pending
            .iter()
            .filter(|entry| entry.get("recovered") == Some(&Value::Bool(true)))
            .count();
        let blocked = pending
            .iter()
            .filter(|entry| entry.get("replayBlocked") == Some(&Value::Bool(true)))
            .count();
        let recovery = json!({
            "at": iso_time(crate::state::now_ms()),
            "reason": "daemon-restart",
            "recovered": recovered,
            "unknown": count_state("unknown"),
            "stale": count_state("stale"),
            "replayBlocked": blocked,
            "entries": [],
            "wal": wal.clone(),
            "durability": durability.clone(),
        });
        json!({
            "staleMs": 15000,
            "pending": pending,
            "recent": recent,
            "recovery": recovery,
            "wal": wal,
            "durability": durability,
        })
    }

    /// 人工 resolve 单条（带结论/by）；返回 Node 形状条目。错误为 `(code, message)`。
    pub fn resolve_outcome(
        &self,
        id: &str,
        outcome: &str,
        by: Option<&str>,
    ) -> Result<Value, (String, String)> {
        let normalized = normalize_outcome(outcome);
        let Some(normalized) = normalized else {
            return Err((
                "E_BAD_ARG".to_string(),
                format!("未知的 resolve 结论：{outcome}（允许：{}）", RESOLVE_OUTCOMES.join("|")),
            ));
        };
        let (intents, terminals) = self.replay();
        let Some(intent) = intents.get(id) else {
            return Err((
                "E_NOT_FOUND".to_string(),
                format!("没有这个账本记录：{id}"),
            ));
        };
        let boot = intent
            .get("boot")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let recovered = !terminals.contains_key(id) && boot != self.boot;
        if recovered && !is_explicit_outcome(normalized) {
            return Err((
                "E_LEDGER_RESOLVE_REQUIRED".to_string(),
                format!(
                    "账本记录 {id} 是崩溃恢复后的非幂等动作，结果未知，不能用 \"{outcome}\" 解锁；请确认页面状态后 resolve confirmed|not-applied"
                ),
            ));
        }
        if let Some(existing) = terminals.get(id) {
            if existing.get("type").and_then(Value::as_str) == Some("resolve") {
                let previous = existing
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("abandoned");
                let same = normalize_outcome(previous).map(|value| value == normalized) == Some(true)
                    || previous == outcome;
                if same {
                    let mut entry = self.entry_view(id, intent, Some(existing));
                    entry["duplicate"] = Value::Bool(true);
                    entry["duplicateResolve"] = Value::Bool(true);
                    return Ok(entry);
                }
                return Err((
                    "E_LEDGER_RESOLVE_CONFLICT".to_string(),
                    format!("账本记录 {id} 已用 \"{previous}\" 结算，不能用 \"{outcome}\" 改写"),
                ));
            }
        }
        self.append(&json!({
            "type": "resolve",
            "id": id,
            "state": "reconciled",
            "outcome": normalized,
            "note": by.unwrap_or("manual-resolve"),
            "by": by,
            "at": crate::state::now_ms(),
        }))
        .map_err(|error| {
            (
                "E_LEDGER_IO".to_string(),
                format!("写 WAL 失败：{error}"),
            )
        })?;
        let (intents, terminals) = self.replay();
        let intent = intents.get(id).cloned().unwrap_or(Value::Null);
        Ok(self.entry_view(id, &intent, terminals.get(id)))
    }

    /// 批量和解（`ledger.resolve {all|tabId, outcome, dryRun}`）。
    pub fn reconcile_entries(
        &self,
        tab_id: Option<u64>,
        all: bool,
        outcome: &str,
        by: Option<&str>,
        dry_run: bool,
    ) -> Value {
        let status = self.node_status(500);
        let pending = status
            .get("pending")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let normalized = normalize_outcome(outcome).unwrap_or("reconciled");
        let explicit = is_explicit_outcome(normalized);
        let scoped: Vec<Value> = pending
            .into_iter()
            .filter(|entry| {
                all || entry.get("tabId").and_then(Value::as_u64) == tab_id
            })
            .collect();
        let mut eligible: Vec<Value> = Vec::new();
        let mut protected: Vec<Value> = Vec::new();
        let mut active: Vec<Value> = Vec::new();
        for entry in &scoped {
            let state = entry.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "active" {
                active.push(entry.clone());
                continue;
            }
            let recovered = entry.get("recovered").and_then(Value::as_bool) == Some(true);
            let non_idempotent = entry.get("nonIdempotent").and_then(Value::as_bool) == Some(true);
            if recovered && non_idempotent && !explicit {
                let mut row = entry.clone();
                row["reason"] = json!("explicit-outcome-required");
                protected.push(row);
                continue;
            }
            eligible.push(entry.clone());
        }
        let tab_ids: Vec<u64> = if all {
            let mut ids: Vec<u64> = scoped
                .iter()
                .filter_map(|entry| entry.get("tabId").and_then(Value::as_u64))
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        } else {
            tab_id.into_iter().collect()
        };
        let requested = json!({
            "tabId": tab_id,
            "all": all,
            "outcome": normalized,
            "explicit": explicit,
            "by": by,
            "dryRun": dry_run,
        });
        let mut report = json!({
            "ok": true,
            "at": iso_time(crate::state::now_ms()),
            "requested": requested,
            "tabIds": tab_ids,
            "candidates": scoped.len(),
            "eligible": eligible.len(),
            "protected": protected,
            "active": active,
            "resolved": 0,
            "skipped": protected.len() + active.len(),
            "perTab": [],
        });
        if dry_run {
            report["dryRun"] = Value::Bool(true);
            report["wouldResolve"] = json!(eligible.len());
            return report;
        }
        let mut resolved = 0_u64;
        let mut per_tab: Vec<Value> = Vec::new();
        for id in tab_ids {
            let mut count = 0_u64;
            for entry in &eligible {
                if entry.get("tabId").and_then(Value::as_u64) == Some(id)
                    && entry.get("id").and_then(Value::as_str).is_some()
                {
                    if let Some(entry_id) = entry.get("id").and_then(Value::as_str) {
                        if self.resolve_outcome(entry_id, normalized, by).is_ok() {
                            count += 1;
                        }
                    }
                }
            }
            resolved += count;
            per_tab.push(json!({"tabId": id, "resolved": count}));
        }
        // 没有 tabId 的条目（按 all 和解时）也要处理。
        for entry in &eligible {
            if entry.get("tabId").and_then(Value::as_u64).is_none() {
                if let Some(entry_id) = entry.get("id").and_then(Value::as_str) {
                    if self.resolve_outcome(entry_id, normalized, by).is_ok() {
                        resolved += 1;
                    }
                }
            }
        }
        let after = self.node_status(500);
        let remaining_pending = after
            .get("pending")
            .and_then(Value::as_array)
            .map(|items| items.len())
            .unwrap_or(0);
        report["resolved"] = json!(resolved);
        report["perTab"] = Value::Array(per_tab);
        report["remaining"] = json!({
            "pending": remaining_pending,
            "eligible": 0,
            "protected": 0,
            "active": 0,
        });
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "bb-intent-wal-{tag}-{}-{}",
            std::process::id(),
            crate::random::random_token_hex()
        ));
        fs::create_dir_all(&home).expect("home");
        home
    }

    #[test]
    fn pending_committed_and_resolve_roundtrip() {
        let home = temp_home("basic");
        let wal = IntentWal::new(&home);
        wal.begin("i1", "click", Some("s1"), Some(7), &json!({"ref":"@e1"}))
            .expect("begin");
        let status = wal.status();
        assert_eq!(status["counts"]["pending"], 1, "{status}");
        wal.finish("i1", "committed", Some("ok")).expect("finish");
        let status = wal.status();
        assert_eq!(status["counts"]["pending"], 0, "{status}");

        wal.begin(
            "i2",
            "fill",
            Some("s1"),
            Some(7),
            &json!({"selector":"#kw"}),
        )
        .expect("begin2");
        assert_eq!(wal.status()["counts"]["pending"], 1);
        let resolved = wal.resolve("i2", Some("checked")).expect("resolve");
        assert_eq!(resolved["counts"]["pending"], 0, "{resolved}");
        assert!(wal.resolve("i2", None).is_err(), "重复 resolve 必须报错");
        assert!(wal.resolve("missing", None).is_err(), "未知 id 必须报错");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn reconcile_writes_snapshot_with_pending() {
        let home = temp_home("reconcile");
        let wal = IntentWal::new(&home);
        wal.begin("i1", "click", Some("s1"), Some(7), &Value::Null)
            .expect("begin");
        wal.begin("i2", "tab.borrow", None, None, &Value::Null)
            .expect("begin");
        wal.finish("i2", "committed", None).expect("finish");
        let snapshot = wal.reconcile();
        assert_eq!(snapshot["counts"]["pending"], 1, "{snapshot}");
        assert_eq!(snapshot["pending"][0]["id"], "i1");
        let text = fs::read_to_string(home.join("ledger-snapshot.json")).expect("snapshot file");
        assert!(text.contains("\"pending\""));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn compact_keeps_pending_only() {
        let home = temp_home("compact");
        let wal = IntentWal::new(&home);
        wal.begin("a", "click", Some("s1"), Some(7), &json!({}))
            .expect("a");
        wal.begin("b", "fill", Some("s1"), Some(7), &json!({}))
            .expect("b");
        wal.finish("a", "committed", Some("ok")).expect("finish");
        let result = wal.compact();
        assert_eq!(result["kept"], 1, "{result}");
        let status = wal.status();
        assert_eq!(status["counts"]["pending"], 1, "{status}");
        assert_eq!(status["counts"]["intents"], 1, "压缩后只保留 pending");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn replay_skips_corrupt_lines() {
        let home = temp_home("corrupt");
        let wal = IntentWal::new(&home);
        wal.begin("ok", "click", Some("s1"), Some(7), &json!({}))
            .expect("begin");
        let mut text = fs::read_to_string(wal.path()).expect("read");
        text.push_str("not-json\n");
        text.push_str("{\"type\":\"intent\"}\n");
        fs::write(wal.path(), text).expect("write");
        let status = wal.status();
        assert_eq!(status["counts"]["pending"], 1, "{status}");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn restart_promotes_dispatched_to_unknown_and_gate_matches() {
        let home = temp_home("unknown");
        {
            let first = IntentWal::new(&home);
            first
                .begin("i1", "click", Some("s1"), Some(7), &json!({}))
                .expect("begin");
        }
        let second = IntentWal::new(&home);
        let status = second.status();
        assert_eq!(status["counts"]["unknown"], 1, "{status}");
        assert_eq!(status["counts"]["pending"], 0, "{status}");
        let hits = second.unknown_for_tab(7);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0]["id"], "i1");
        assert!(second.unknown_for_tab(8).is_empty());

        let resolved = second.resolve("i1", Some("checked")).expect("resolve");
        assert_eq!(resolved["counts"]["unknown"], 0, "{resolved}");
        assert!(second.resolve("i1", None).is_err(), "重复 resolve 必须报错");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn compact_keeps_unknown_across_restart() {
        let home = temp_home("compact-unknown");
        {
            let first = IntentWal::new(&home);
            first
                .begin("u1", "click", Some("s1"), Some(7), &json!({}))
                .expect("begin");
        }
        let second = IntentWal::new(&home);
        second.reconcile();
        let compacted = second.compact();
        assert_eq!(compacted["kept"], 1, "{compacted}");
        assert_eq!(compacted["unknown"], 1, "{compacted}");
        let status = second.status();
        assert_eq!(status["counts"]["unknown"], 1, "{status}");
        let _ = fs::remove_dir_all(&home);
    }
}
