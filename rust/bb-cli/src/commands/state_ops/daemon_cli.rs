//! `bridge daemon ledger|transfer|queue|doctor` 的实现（取数 → 渲染 → 退出码）。
//!
//! RPC：`ledger.status` / `ledger.resolve` 与 `status` 的增量视图（transfers/queues/doctor）。
//! 人类输出逐段与 Node `cli/lib/daemon-views.mjs` 相同；`--json` 走 `bb.cli/1` 信封
//! （`schema` + `command:"daemon"`，与 Node `outputJsonBody` 一致）。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::format::{format_time, render_table, truncate_text};
use crate::output;

const LEDGER_OUTCOMES: [&str; 6] = [
    "confirmed",
    "not-applied",
    "reconciled",
    "abandoned",
    "applied",
    "none",
];
const LEDGER_USAGE: &str = "用法：bridge daemon ledger [status] | snapshot [--out <file>] | restore | reconcile <tabId>|--all [--outcome confirmed|not-applied|reconciled] [--dry-run]";

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", bytes as f64 / 1024.0);
    }
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// 毫秒时长（Node `formatDurationMs`：<1s 用 ms，<60s 用 x.x s，再往上用 m+s）。
fn format_duration_ms(ms: f64) -> String {
    let value = if ms.is_finite() && ms > 0.0 { ms } else { 0.0 };
    if value < 1000.0 {
        return format!("{}ms", value.round() as i64);
    }
    if value < 60_000.0 {
        return format!("{:.1}s", value / 1000.0);
    }
    let minutes = (value / 60_000.0).floor() as i64;
    let seconds = ((value % 60_000.0) / 1000.0).round() as i64;
    format!(
        "{minutes}m{}",
        if seconds > 0 {
            format!("{seconds}s")
        } else {
            String::new()
        }
    )
}

fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

fn number(value: Option<&Value>) -> f64 {
    value
        .and_then(|value| value.as_f64())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn array<'a>(value: Option<&'a Value>) -> &'a [Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn state_label(entry: &Value) -> String {
    let state = entry.get("state").and_then(Value::as_str).unwrap_or("?");
    let lock = if entry.get("replayBlocked").and_then(Value::as_bool) == Some(true) {
        " [blocked]"
    } else {
        ""
    };
    format!("{state}{lock}")
}

fn render_ledger_restore(restore: &Value) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if restore.get("exists").and_then(Value::as_bool) != Some(true) {
        lines.push(
            "恢复对账：没有历史快照（daemon 正常停止或 bridge daemon ledger snapshot 后生成）"
                .to_string(),
        );
        return lines;
    }
    if restore.get("ok").and_then(Value::as_bool) == Some(false) {
        let validation = restore
            .get("validation")
            .and_then(|value| value.get("errors"))
            .and_then(Value::as_array)
            .map(|errors| {
                errors
                    .iter()
                    .take(3)
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("；")
            })
            .unwrap_or_default();
        lines.push(format!(
            "恢复对账：快照不可用（{}）{}",
            text(restore.get("error")).chars().collect::<String>(),
            if validation.is_empty() {
                String::new()
            } else {
                format!("：{validation}")
            }
        ));
        return lines;
    }
    let drift = restore.get("drift");
    let counts = drift.and_then(|value| value.get("counts"));
    let current = restore.get("current");
    lines.push(format!(
        "恢复对账：快照 {}（{} 前，digest {}）",
        restore
            .get("snapshotAt")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        format_duration_ms(number(restore.get("ageMs"))),
        if restore.get("digestOk").and_then(Value::as_bool) == Some(true) {
            "ok"
        } else {
            "mismatch"
        }
    ));
    lines.push(format!(
        "  当前：pending {}，unknown {}，replayBlocked {}",
        number(current.and_then(|value| value.get("pending"))) as i64,
        number(current.and_then(|value| value.get("unknown"))) as i64,
        number(current.and_then(|value| value.get("replayBlocked"))) as i64
    ));
    if let Some(counts) = counts {
        lines.push(format!(
            "  漂移：快照后已结算 {} 条，新增未知 {} 条，仍阻断 {} 条",
            number(counts.get("resolvedSince")) as i64,
            number(counts.get("becameUnknown")) as i64,
            number(counts.get("stillBlocked")) as i64
        ));
        if number(counts.get("becameUnknown")) > 0.0 {
            lines.push(
                "  警告：新增未知意图不会被自动解锁，需显式 bridge daemon ledger reconcile"
                    .to_string(),
            );
        }
    } else if number(restore.get("blocked")) > 0.0 {
        lines.push(format!(
            "  仍阻断 {} 条",
            number(restore.get("blocked")) as i64
        ));
    }
    for (key, label) in [
        ("resolvedSince", "已结算"),
        ("becameUnknown", "新增未知"),
        ("stillBlocked", "仍阻断"),
    ] {
        let all = drift
            .and_then(|value| value.get(key))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if all.is_empty() {
            continue;
        }
        let shown: Vec<String> = all
            .iter()
            .take(5)
            .map(|item| {
                format!(
                    "{}@tab{}",
                    item.get("method").and_then(Value::as_str).unwrap_or("?"),
                    item.get("tabId")
                        .and_then(Value::as_u64)
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".to_string())
                )
            })
            .collect();
        lines.push(format!(
            "  {label}：{}{}",
            shown.join(", "),
            if all.len() > shown.len() { " …" } else { "" }
        ));
    }
    lines
}

fn render_ledger_status(result: &Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    let pending = array(result.get("pending"));
    let wal = result.get("wal").filter(|value| value.is_object());
    let durability = result.get("durability").filter(|value| value.is_object());
    let recovery = result.get("recovery").filter(|value| value.is_object());
    lines.push(format!(
        "账本：待确认 {} 条，stale 阈值 {}",
        pending.len(),
        match result.get("staleMs").and_then(Value::as_i64) {
            Some(value) => format!("{value}ms"),
            None => "?".to_string(),
        }
    ));
    if pending.is_empty() {
        lines.push("  （没有待确认的变异操作）".to_string());
    } else {
        let rows: Vec<Vec<String>> = pending
            .iter()
            .map(|entry| {
                vec![
                    entry
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .to_string(),
                    entry
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .to_string(),
                    entry
                        .get("tabId")
                        .and_then(Value::as_u64)
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                    entry
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .to_string(),
                    state_label(entry),
                    entry
                        .get("at")
                        .map(|value| match value {
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        })
                        .unwrap_or_else(|| "-".to_string()),
                ]
            })
            .collect();
        lines.push(render_table(
            &["id", "method", "tab", "session", "state", "since"],
            &rows,
        ));
        let blocked = pending
            .iter()
            .filter(|entry| entry.get("replayBlocked").and_then(Value::as_bool) == Some(true))
            .count();
        if blocked > 0 {
            lines.push(format!(
                "  其中 {blocked} 条 replayBlocked：确认页面状态后 bridge daemon ledger reconcile <tabId> --outcome confirmed|not-applied"
            ));
        }
    }
    let recent: Vec<&Value> = array(result.get("recent")).iter().take(8).collect();
    if !recent.is_empty() {
        lines.push(String::new());
        lines.push("最近记录：".to_string());
        for entry in recent {
            let outcome = entry
                .get("outcome")
                .and_then(Value::as_str)
                .map(|value| format!(" → {value}"))
                .unwrap_or_default();
            lines.push(format!(
                "  {}  {}  {}{}  {}",
                entry.get("id").and_then(Value::as_str).unwrap_or("-"),
                entry.get("method").and_then(Value::as_str).unwrap_or("-"),
                entry.get("state").and_then(Value::as_str).unwrap_or("?"),
                outcome,
                entry
                    .get("at")
                    .map(|value| match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
            ));
        }
    }
    if let Some(wal) = wal {
        lines.push(String::new());
        lines.push(format!(
            "WAL：解析 {}/{} 行，损坏 {}{}{}{}",
            number(wal.get("parsed")) as i64,
            number(wal.get("lines")) as i64,
            number(wal.get("corrupted")) as i64,
            if wal.get("tornTail").and_then(Value::as_bool) == Some(true) {
                "，尾部撕裂"
            } else {
                ""
            },
            if number(wal.get("duplicates")) > 0.0 {
                format!("，重复 {}", number(wal.get("duplicates")) as i64)
            } else {
                String::new()
            },
            if number(wal.get("outOfOrder")) > 0.0 {
                format!("，乱序 {}", number(wal.get("outOfOrder")) as i64)
            } else {
                String::new()
            }
        ));
    }
    if let Some(durability) = durability {
        lines.push(format!(
            "持久化：fsync {}，appends {}{}",
            if durability.get("fsync").and_then(Value::as_bool) == Some(true) {
                "on"
            } else {
                "off"
            },
            number(durability.get("appends")) as i64,
            if durability.get("degraded").and_then(Value::as_bool) == Some(true) {
                "，降级："
            } else {
                ""
            }
        ));
    }
    if let Some(recovery) = recovery {
        let detail = if recovery.get("ok").and_then(Value::as_bool) == Some(false) {
            format!(
                "降级（{}）",
                recovery.get("error").and_then(Value::as_str).unwrap_or("?")
            )
        } else {
            format!(
                "pending→unknown {}，replayBlocked {}",
                number(recovery.get("recovered")) as i64,
                number(recovery.get("replayBlocked")) as i64
            )
        };
        let reason = recovery
            .get("reason")
            .and_then(Value::as_str)
            .map(|value| format!("（{value}）"))
            .unwrap_or_default();
        lines.push(format!("启动恢复：{detail}{reason}"));
    }
    if let Some(snapshot) = result.get("snapshot").filter(|value| value.is_object()) {
        lines.push(format!(
            "快照 digest：{}，pending {}",
            snapshot
                .get("digest")
                .and_then(Value::as_str)
                .unwrap_or("-"),
            number(snapshot.pointer("/counts/pending")) as i64
        ));
    }
    if let Some(persisted) = result.get("persisted").filter(|value| value.is_object()) {
        if persisted.get("ok").and_then(Value::as_bool) == Some(true) {
            lines.push(format!(
                "对账快照已写入：{}（{}，digest {}）",
                persisted.get("path").and_then(Value::as_str).unwrap_or("?"),
                format_bytes(number(persisted.get("bytes")) as u64),
                persisted
                    .get("digest")
                    .and_then(Value::as_str)
                    .unwrap_or("-")
            ));
        } else {
            lines.push(format!(
                "对账快照写入失败：{} {}",
                persisted
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("?"),
                persisted
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            ));
        }
    }
    if let Some(restore) = result.get("restore").filter(|value| value.is_object()) {
        lines.extend(render_ledger_restore(restore));
    }
    lines.join("\n")
}

fn render_ledger_snapshot(result: &Value) -> String {
    let Some(snapshot) = result.get("snapshot").filter(|value| value.is_object()) else {
        return render_ledger_status(result);
    };
    let counts = snapshot.get("counts").cloned().unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "账本快照 schema={} at={} digest={}",
        snapshot.get("schema").and_then(Value::as_u64).unwrap_or(0),
        snapshot.get("at").and_then(Value::as_str).unwrap_or("?"),
        snapshot
            .get("digest")
            .and_then(Value::as_str)
            .unwrap_or("-")
    ));
    lines.push(format!(
        "  pending {}（unknown {}，stale {}，active {}），replayBlocked {}，tabs {}，总条目 {}",
        number(counts.get("pending")) as i64,
        number(counts.get("pendingUnknown")) as i64,
        number(counts.get("pendingStale")) as i64,
        number(counts.get("pendingActive")) as i64,
        number(counts.get("replayBlocked")) as i64,
        number(counts.get("tabs")) as i64,
        number(counts.get("total")) as i64
    ));
    if snapshot.get("pendingTruncated").and_then(Value::as_bool) == Some(true) {
        lines.push(format!(
            "  （pending 列表已截断，省略 {} 条）",
            number(snapshot.get("pendingTruncatedCount")) as i64
        ));
    }
    let tabs = array(snapshot.get("tabs"));
    if !tabs.is_empty() {
        lines.push(String::new());
        let rows: Vec<Vec<String>> = tabs
            .iter()
            .take(20)
            .map(|tab| {
                vec![
                    tab.get("tabId")
                        .and_then(Value::as_u64)
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                    number(tab.get("pending")).to_string(),
                    number(tab.get("unknown")).to_string(),
                    number(tab.get("stale")).to_string(),
                    number(tab.get("active")).to_string(),
                    number(tab.get("replayBlocked")).to_string(),
                    format_duration_ms(number(tab.get("oldestAgeMs"))),
                ]
            })
            .collect();
        lines.push(render_table(
            &[
                "tab", "pending", "unknown", "stale", "active", "blocked", "oldest",
            ],
            &rows,
        ));
    }
    if let Some(persisted) = result.get("persisted").filter(|value| value.is_object()) {
        lines.push(String::new());
        if persisted.get("ok").and_then(Value::as_bool) == Some(true) {
            lines.push(format!(
                "对账快照已写入：{}（{}）",
                persisted.get("path").and_then(Value::as_str).unwrap_or("?"),
                format_bytes(number(persisted.get("bytes")) as u64)
            ));
        } else {
            lines.push(format!(
                "对账快照写入失败：{} {}",
                persisted
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("?"),
                persisted
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            ));
        }
    }
    if let Some(restore) = result.get("restore").filter(|value| value.is_object()) {
        lines.push(String::new());
        lines.extend(render_ledger_restore(restore));
    }
    lines.join("\n")
}

fn render_ledger_reconcile(report: &Value) -> String {
    if report.get("ok").and_then(Value::as_bool) == Some(false) {
        return format!(
            "和解失败：{}",
            report
                .get("message")
                .or_else(|| report.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
    }
    let requested = report
        .get("requested")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    let scope = if requested.get("all").and_then(Value::as_bool) == Some(true) {
        "全部 tab".to_string()
    } else {
        format!(
            "tab {}",
            requested
                .get("tabId")
                .and_then(Value::as_u64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string())
        )
    };
    lines.push(format!(
        "批量和解：{scope}，结论 {}{}{}{}",
        requested
            .get("outcome")
            .and_then(Value::as_str)
            .unwrap_or("reconciled"),
        if requested.get("explicit").and_then(Value::as_bool) == Some(true) {
            "（显式）"
        } else {
            ""
        },
        requested
            .get("by")
            .and_then(Value::as_str)
            .map(|value| format!("，by {value}"))
            .unwrap_or_default(),
        ""
    ));
    if report.get("dryRun").and_then(Value::as_bool) == Some(true) {
        lines.push(format!(
            "  dry-run：可和解 {} 条，跳过 {} 条",
            number(report.get("wouldResolve")) as i64,
            number(report.get("skipped")) as i64
        ));
    } else {
        lines.push(format!(
            "  候选 {} 条：已和解 {} 条，跳过 {} 条",
            number(report.get("candidates")) as i64,
            number(report.get("resolved")) as i64,
            number(report.get("skipped")) as i64
        ));
    }
    let protected = array(report.get("protected"));
    if !protected.is_empty() {
        lines.push(format!(
            "  受保护（崩溃恢复的非幂等动作，需 confirmed|not-applied）：{} 条",
            protected.len()
        ));
        for item in protected.iter().take(8) {
            lines.push(format!(
                "    {}  {}  tab={}  {}",
                item.get("id").and_then(Value::as_str).unwrap_or("-"),
                item.get("method").and_then(Value::as_str).unwrap_or("-"),
                item.get("tabId")
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                item.get("reason").and_then(Value::as_str).unwrap_or("")
            ));
        }
    }
    let active = array(report.get("active"));
    if !active.is_empty() {
        lines.push(format!(
            "  仍在执行（active，不能和解）：{} 条",
            active.len()
        ));
    }
    let per_tab = array(report.get("perTab"));
    if per_tab.len() > 1 {
        lines.push(format!(
            "  按 tab：{}",
            per_tab
                .iter()
                .map(|item| format!(
                    "tab{}={}",
                    item.get("tabId").and_then(Value::as_u64).unwrap_or(0),
                    item.get("resolved").and_then(Value::as_u64).unwrap_or(0)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(remaining) = report.get("remaining").filter(|value| value.is_object()) {
        lines.push(format!(
            "  剩余 pending {}（eligible {}，protected {}，active {}）",
            number(remaining.get("pending")) as i64,
            number(remaining.get("eligible")) as i64,
            number(remaining.get("protected")) as i64,
            number(remaining.get("active")) as i64
        ));
    }
    lines.join("\n")
}

fn render_transfer_status(view: &Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    let quota = view.get("quota").cloned().unwrap_or_else(|| json!({}));
    let counts = view.get("counts").cloned().unwrap_or_else(|| json!({}));
    let bytes = view.get("bytes").cloned().unwrap_or_else(|| json!({}));
    let counters = view.get("counters").cloned().unwrap_or_else(|| json!({}));
    lines.push(format!(
        "传输配额：并发 {}/{}（{}%），字节 {}/{}（{}%）",
        number(counts.get("active")) as i64,
        quota
            .get("maxConcurrent")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        number(quota.get("slotsPercent")) as i64,
        format_bytes(number(bytes.get("reserved")) as u64),
        format_bytes(number(quota.get("maxTotalBytes")) as u64),
        number(quota.get("usagePercent")) as i64
    ));
    lines.push(format!(
        "  单会话上限 {} 个 / {}，空闲回收 {}，已完成保留 {}",
        quota
            .get("maxPerSession")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        format_bytes(number(quota.get("maxSessionBytes")) as u64),
        format_duration_ms(number(quota.get("idleTtlMs"))),
        format_duration_ms(number(quota.get("finishedTtlMs")))
    ));
    lines.push(format!(
        "  总计 {}（upload {}，download {}，finished {}），已收 {}{}{}{}",
        number(counts.get("total")) as i64,
        number(counts.get("uploads")) as i64,
        number(counts.get("downloads")) as i64,
        number(counts.get("finished")) as i64,
        format_bytes(number(bytes.get("received")) as u64),
        if number(counters.get("quotaRejected")) > 0.0 {
            format!(
                "，配额拒绝 {}",
                number(counters.get("quotaRejected")) as i64
            )
        } else {
            String::new()
        },
        if number(counters.get("checksumFailed")) > 0.0 {
            format!(
                "，校验失败 {}",
                number(counters.get("checksumFailed")) as i64
            )
        } else {
            String::new()
        },
        if number(counters.get("sweepRemoved")) > 0.0 {
            format!("，清理 {}", number(counters.get("sweepRemoved")) as i64)
        } else {
            String::new()
        }
    ));
    let sessions = array(view.get("sessions"));
    if !sessions.is_empty() {
        lines.push(String::new());
        lines.push("按会话：".to_string());
        let rows: Vec<Vec<String>> = sessions
            .iter()
            .take(10)
            .map(|item| {
                vec![
                    item.get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    number(item.get("active")).to_string(),
                    format_bytes(number(item.get("reservedBytes")) as u64),
                    format_bytes(number(item.get("receivedBytes")) as u64),
                ]
            })
            .collect();
        lines.push(render_table(
            &["session", "active", "reserved", "received"],
            &rows,
        ));
    }
    let transfers = array(view.get("transfers"));
    lines.push(String::new());
    if transfers.is_empty() {
        lines.push("（没有进行中/暂存的传输）".to_string());
        return lines.join("\n");
    }
    let rows: Vec<Vec<String>> = transfers
        .iter()
        .map(|item| {
            vec![
                item.get("transferId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                item.get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("-")
                    .to_string(),
                truncate_text(item.get("name").and_then(Value::as_str).unwrap_or("-"), 24),
                item.get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("upload")
                    .to_string(),
                format!("{}%", number(item.get("percent"))),
                format!(
                    "{}/{}",
                    format_bytes(number(item.get("received")) as u64),
                    format_bytes(number(item.get("byteSize")) as u64)
                ),
                format_duration_ms(number(item.get("idleMs"))),
                if item.get("finished").and_then(Value::as_bool) == Some(true) {
                    if item.get("verified").and_then(Value::as_bool) == Some(true) {
                        "finished/verified".to_string()
                    } else {
                        "finished".to_string()
                    }
                } else {
                    "active".to_string()
                },
            ]
        })
        .collect();
    lines.push(render_table(
        &[
            "transferId",
            "session",
            "name",
            "direction",
            "progress",
            "bytes",
            "idle",
            "state",
        ],
        &rows,
    ));
    if view.get("truncated").and_then(Value::as_bool) == Some(true) {
        lines.push("（列表已截断，用 --limit 调整）".to_string());
    }
    lines.join("\n")
}

fn render_queue_status(view: &Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    let totals = view.get("totals").cloned().unwrap_or_else(|| json!({}));
    let inflight = view.get("inflight").cloned().unwrap_or_else(|| json!({}));
    let limits = view.get("limits").cloned().unwrap_or_else(|| json!({}));
    let fairness = view.get("fairness").cloned().unwrap_or_else(|| json!({}));
    lines.push(format!(
        "命令队列：容量 {}，上限 全局执行 {} / 会话执行 {} / 会话排队 {}",
        view.get("capacity")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        limits
            .get("maxInflight")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        limits
            .get("maxInflightPerSession")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        limits
            .get("maxPendingPerSession")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string())
    ));
    lines.push(format!(
        "  排队 {}，执行中 {}/{}（峰值 {}），累计 {}（完成 {}，失败 {}，拒绝 {}）",
        number(totals.get("pending")) as i64,
        number(inflight.get("current")) as i64,
        inflight
            .get("limit")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        number(inflight.get("peak")) as i64,
        number(totals.get("dispatch")) as i64,
        number(totals.get("completed")) as i64,
        number(totals.get("failed")) as i64,
        number(totals.get("rejected")) as i64
    ));
    lines.push(format!(
        "  公平性：{}，Jain {}，最长连续 {}，最长排队 {}",
        fairness
            .get("strategy")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        fairness
            .get("jainIndex")
            .and_then(Value::as_f64)
            .map(|value| format!("{value}"))
            .unwrap_or_else(|| "-".to_string()),
        number(fairness.get("maxConsecutive")) as i64,
        format_duration_ms(number(fairness.get("longestQueuedMs")))
    ));
    let rejects = view.get("rejects").cloned().unwrap_or_else(|| json!({}));
    if number(rejects.get("total")) > 0.0 {
        let by_reason = rejects
            .get("byReason")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .map(|(key, value)| format!("{key}={}", number(Some(value)) as i64))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        lines.push(format!("  拒绝原因：{by_reason}"));
    }
    let sessions = array(view.get("sessions"));
    lines.push(String::new());
    if sessions.is_empty() {
        lines.push("（还没有命令进入队列）".to_string());
    } else {
        let rows: Vec<Vec<String>> = sessions
            .iter()
            .map(|item| {
                let wait = item.get("wait");
                let tab_wait = item.get("tabWait");
                vec![
                    item.get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    number(item.get("pending")).to_string(),
                    number(item.get("inflight")).to_string(),
                    format!(
                        "{}/{}ms",
                        number(wait.and_then(|value| value.get("p50Ms"))) as i64,
                        number(wait.and_then(|value| value.get("p95Ms"))) as i64
                    ),
                    format!(
                        "{}ms",
                        number(tab_wait.and_then(|value| value.get("p95Ms"))) as i64
                    ),
                    number(item.get("completed")).to_string(),
                    format!("{}%", number(item.get("completedSharePercent"))),
                    number(item.get("rejected")).to_string(),
                ]
            })
            .collect();
        lines.push(render_table(
            &[
                "session",
                "pending",
                "inflight",
                "wait p50/p95",
                "tabWait p95",
                "completed",
                "share",
                "rejected",
            ],
            &rows,
        ));
    }
    let tabs = array(fairness.get("tabs"));
    if !tabs.is_empty() {
        lines.push(String::new());
        lines.push("tab 调度：".to_string());
        let rows: Vec<Vec<String>> = tabs
            .iter()
            .take(10)
            .map(|tab| {
                vec![
                    tab.get("tabKey")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    tab.get("holder")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .to_string(),
                    number(tab.get("queued")).to_string(),
                    number(tab.get("served")).to_string(),
                    number(tab.get("maxConsecutive")).to_string(),
                    format_duration_ms(number(tab.get("longestQueuedMs"))),
                    tab.get("fairness")
                        .and_then(Value::as_f64)
                        .map(|value| format!("{value}"))
                        .unwrap_or_else(|| "-".to_string()),
                ]
            })
            .collect();
        lines.push(render_table(
            &[
                "tab",
                "holder",
                "queued",
                "served",
                "maxSeq",
                "longestWait",
                "fairness",
            ],
            &rows,
        ));
    }
    let last_rejects: Vec<&Value> = sessions
        .iter()
        .filter(|item| item.get("lastReject").is_some_and(|value| !value.is_null()))
        .take(5)
        .collect();
    if !last_rejects.is_empty() {
        lines.push(String::new());
        lines.push("最近拒绝：".to_string());
        for item in last_rejects {
            let reject = item.get("lastReject").cloned().unwrap_or_else(|| json!({}));
            lines.push(format!(
                "  {}  {}  {}  {}  {}",
                item.get("sessionId").and_then(Value::as_str).unwrap_or(""),
                reject.get("code").and_then(Value::as_str).unwrap_or(""),
                reject.get("reason").and_then(Value::as_str).unwrap_or(""),
                reject.get("method").and_then(Value::as_str).unwrap_or(""),
                format_time(number(reject.get("at")) as i64)
            ));
        }
    }
    lines.join("\n")
}

fn render_doctor_report(report: &Value) -> String {
    let checks = array(report.get("checks"));
    let mut lines: Vec<String> = Vec::new();
    let summary = report.get("summary").cloned().unwrap_or_else(|| json!({}));
    lines.push(format!(
        "daemon 自检：{}（检查 {} 项，ok {}，warn {}，fail {}）  @{}",
        report.get("status").and_then(Value::as_str).unwrap_or("?"),
        summary
            .get("total")
            .and_then(Value::as_u64)
            .unwrap_or(checks.len() as u64),
        number(summary.get("ok")) as i64,
        number(summary.get("warn")) as i64,
        number(summary.get("fail")) as i64,
        report.get("at").and_then(Value::as_str).unwrap_or("")
    ));
    for check in checks {
        let label = match check.get("status").and_then(Value::as_str) {
            Some("ok") => "[ok]  ",
            Some("warn") => "[warn]",
            Some("fail") => "[fail]",
            _ => "[?]   ",
        };
        lines.push(format!(
            "{label} {} {}",
            format!(
                "{:<20}",
                check
                    .get("id")
                    .or_else(|| check.get("area"))
                    .and_then(Value::as_str)
                    .unwrap_or("?")
            ),
            check.get("detail").and_then(Value::as_str).unwrap_or("")
        ));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// 命令面
// ---------------------------------------------------------------------------

fn emit_failure(args: &Args, body: &Value) {
    if args.json {
        output::emit_daemon_failure("daemon", body);
    } else {
        output::print_daemon_failure(body);
    }
}

fn rpc_or_exit(args: &Args, method: &str, params: &Value, timeout: u64) -> Result<Value, i32> {
    match crate::rpc::call(method, params, timeout) {
        Ok(body) => {
            if body.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(body)
            } else {
                emit_failure(args, &body);
                Err(1)
            }
        }
        Err(error) => {
            if args.json {
                output::emit_client_failure("daemon", &error);
            } else {
                output::print_text_error(error.code(), &error.to_string());
            }
            Err(1)
        }
    }
}

fn emit_json(args: &Args, body: &Value) -> bool {
    if args.json {
        output::emit_page_success("daemon", body);
        true
    } else {
        false
    }
}

fn print_if(args: &Args, text: String) {
    if !args.quiet {
        println!("{text}");
    }
}

fn ledger_limit(args: &Args) -> Result<usize, ArgError> {
    let value = crate::args::int_flag(&args.flags, "limit", 1)?;
    Ok(value.unwrap_or(20) as usize)
}

fn ledger_outcome(args: &Args) -> Result<String, ArgError> {
    let raw = args.flags.text("outcome").unwrap_or("reconciled");
    let value = raw.trim().to_ascii_lowercase();
    if !LEDGER_OUTCOMES.contains(&value.as_str()) {
        return Err(ArgError::new(format!(
            "{LEDGER_USAGE}（--outcome 需要 {}）",
            LEDGER_OUTCOMES.join("|")
        )));
    }
    Ok(value)
}

/// `bridge daemon ledger [status|snapshot|restore|compare|reconcile]`。
pub fn ledger(args: &Args) -> Result<i32, ArgError> {
    let action = args
        .command_args()
        .get(1)
        .map(String::as_str)
        .unwrap_or("status");
    let limit = ledger_limit(args)?;
    let timeout = args.timeout_ms()?;
    match action {
        "status" => {
            let body = match rpc_or_exit(args, "ledger.status", &json!({"limit": limit}), timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            if !emit_json(args, &body) {
                print_if(
                    args,
                    render_ledger_status(body.get("result").unwrap_or(&Value::Null)),
                );
            }
            Ok(0)
        }
        "snapshot" => {
            let params = json!({
                "limit": limit, "snapshot": true, "persist": true,
                "compare": args.flags.enabled("compare"),
            });
            let mut body = match rpc_or_exit(args, "ledger.status", &params, timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            let out = args.flags.text("out").unwrap_or("").to_string();
            let mut local: Option<(String, u64)> = None;
            if !out.is_empty() {
                let target = std::path::Path::new(&out);
                let payload = body
                    .pointer("/result/snapshot")
                    .cloned()
                    .unwrap_or_else(|| body.get("result").cloned().unwrap_or(Value::Null));
                let text =
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "null".to_string());
                let result = (|| -> std::io::Result<()> {
                    if let Some(parent) = target.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    std::fs::write(target, &text)
                })();
                match result {
                    Ok(()) => {
                        let path = std::fs::canonicalize(target)
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(|_| target.display().to_string());
                        local = Some((path, text.len() as u64));
                    }
                    Err(error) => {
                        return Err(ArgError::new(format!("写入快照文件失败：{error}")));
                    }
                }
            }
            if let Some((path, bytes)) = &local {
                if let Some(object) = body.get_mut("result").and_then(Value::as_object_mut) {
                    object.insert(
                        "localFile".to_string(),
                        json!({"path": path, "bytes": bytes}),
                    );
                }
            }
            if !emit_json(args, &body) {
                print_if(
                    args,
                    render_ledger_snapshot(body.get("result").unwrap_or(&Value::Null)),
                );
                if let Some((path, bytes)) = &local {
                    print_if(args, format!("本地副本：{path}（{bytes} 字节）"));
                }
            }
            Ok(0)
        }
        "restore" | "compare" => {
            let params = json!({"limit": limit, "snapshot": true, "compare": true});
            let body = match rpc_or_exit(args, "ledger.status", &params, timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            if !emit_json(args, &body) {
                print_if(
                    args,
                    render_ledger_snapshot(body.get("result").unwrap_or(&Value::Null)),
                );
            }
            Ok(0)
        }
        "reconcile" => {
            let all = args.flags.enabled("all");
            let tab_raw = args
                .command_args()
                .get(2)
                .cloned()
                .or_else(|| args.flags.text("tab").map(str::to_string));
            if !all && tab_raw.as_deref().map(str::trim).unwrap_or("").is_empty() {
                return Err(ArgError::new(LEDGER_USAGE));
            }
            let mut params = serde_json::Map::new();
            if all {
                params.insert("all".to_string(), Value::Bool(true));
            } else {
                let raw = tab_raw.unwrap_or_default();
                let trimmed = raw.trim();
                let tab_id: u64 = trimmed
                    .parse()
                    .ok()
                    .filter(|_| {
                        !trimmed.is_empty() && trimmed.chars().all(|ch| ch.is_ascii_digit())
                    })
                    .ok_or_else(|| {
                        ArgError::new(format!("tabId 必须是 >= 0 的整数，收到 \"{trimmed}\""))
                    })?;
                params.insert("tabId".to_string(), json!(tab_id));
            }
            let outcome = ledger_outcome(args)?;
            params.insert("outcome".to_string(), json!(outcome));
            params.insert(
                "dryRun".to_string(),
                Value::Bool(args.flags.enabled("dry-run")),
            );
            params.insert("by".to_string(), json!("cli"));
            let body = match rpc_or_exit(args, "ledger.resolve", &Value::Object(params), timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            if !emit_json(args, &body) {
                print_if(
                    args,
                    render_ledger_reconcile(body.get("result").unwrap_or(&Value::Null)),
                );
            }
            Ok(
                if body.pointer("/result/ok").and_then(Value::as_bool) == Some(false) {
                    1
                } else {
                    0
                },
            )
        }
        _ => Err(ArgError::new(LEDGER_USAGE)),
    }
}

/// `bridge daemon transfer [--limit N]`。
pub fn transfer(args: &Args) -> Result<i32, ArgError> {
    let limit = crate::args::int_flag(&args.flags, "limit", 1)?.unwrap_or(20);
    let timeout = args.timeout_ms()?;
    let params = json!({"views": ["transfers"], "limit": limit});
    let body = match rpc_or_exit(args, "status", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if !emit_json(args, &body) {
        print_if(
            args,
            render_transfer_status(body.pointer("/result/transfers").unwrap_or(&Value::Null)),
        );
    }
    Ok(0)
}

/// `bridge daemon queue`。
pub fn queue(args: &Args) -> Result<i32, ArgError> {
    let timeout = args.timeout_ms()?;
    let params = json!({"views": ["queues"], "limitSessions": 50, "limit": 20});
    let body = match rpc_or_exit(args, "status", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if !emit_json(args, &body) {
        print_if(
            args,
            render_queue_status(body.pointer("/result/queue").unwrap_or(&Value::Null)),
        );
    }
    Ok(0)
}

fn render_section(title: &str, body: &str) -> String {
    let text = body.trim_end();
    if text.is_empty() {
        return String::new();
    }
    let indented: Vec<String> = text.lines().map(|line| format!("  {line}")).collect();
    format!("\n{title}\n{}", indented.join("\n"))
}

/// `status --views` 的人类输出追加段落（Node `renderStatusViews`）。
pub fn render_status_views(result: &Value) -> String {
    let views: Vec<&str> = result
        .get("views")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if views.is_empty() {
        return String::new();
    }
    let mut sections: Vec<String> = Vec::new();
    for view in &views {
        let value = result.get(if *view == "queues" { "queue" } else { *view });
        let Some(value) = value.filter(|value| !value.is_null()) else {
            continue;
        };
        let title = match *view {
            "ledger" => "账本：",
            "transfers" => "传输：",
            "queues" => "命令队列：",
            "doctor" => "daemon 自检：",
            "leases" => "租约所有权：",
            "boundary" => "命令边界：",
            "batch" => "批处理/配额：",
            "arbitration" => "租约裁决：",
            other => other,
        };
        let body = match *view {
            "ledger" => format!(
                "pending {}，WAL {}/{}，fsync {}",
                value
                    .pointer("/pending")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0),
                number(value.pointer("/wal/parsed")) as i64,
                number(value.pointer("/wal/lines")) as i64,
                if value.pointer("/durability/fsync").and_then(Value::as_bool) == Some(true) {
                    "on"
                } else {
                    "off"
                }
            ),
            "transfers" => format!(
                "并发 {}/{}，字节 {}/{}",
                number(value.pointer("/counts/active")) as i64,
                value
                    .pointer("/quota/maxConcurrent")
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                format_bytes(number(value.pointer("/bytes/reserved")) as u64),
                format_bytes(number(value.pointer("/quota/maxTotalBytes")) as u64)
            ),
            "queues" => format!(
                "排队 {}，执行中 {}/{}，公平性 {}",
                number(value.pointer("/totals/pending")) as i64,
                number(value.pointer("/inflight/current")) as i64,
                value
                    .pointer("/inflight/limit")
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                value
                    .pointer("/fairness/strategy")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
            ),
            "doctor" => format!(
                "{}（检查 {} 项）",
                value.get("status").and_then(Value::as_str).unwrap_or("?"),
                value
                    .pointer("/summary/total")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| value
                        .get("checks")
                        .and_then(Value::as_array)
                        .map(|items| items.len() as u64)
                        .unwrap_or(0))
            ),
            "leases" => format!(
                "tab {}，持有 {}，共享 {}，冲突 {}（高 {}）",
                number(value.pointer("/totals/tabs")) as i64,
                number(value.pointer("/totals/leasedTabs")) as i64,
                number(value.pointer("/totals/sharedTabs")) as i64,
                number(value.pointer("/totals/conflicts")) as i64,
                number(value.pointer("/totals/highConflicts")) as i64
            ),
            "boundary" => format!(
                "方法 {}，不变量 {}",
                number(value.pointer("/counts/total")) as i64,
                if value.get("invariantOk").and_then(Value::as_bool) == Some(true) {
                    "ok"
                } else {
                    "fail"
                }
            ),
            "batch" => format!(
                "存活 {}/{}，预约 {}，批次 {}（运行中 {}，成功 {}）",
                number(value.pointer("/quota/live")) as i64,
                value
                    .pointer("/quota/policy/maxSessions")
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                number(value.pointer("/quota/reserved")) as i64,
                number(value.pointer("/totals/batches")) as i64,
                number(value.pointer("/totals/running")) as i64,
                number(value.pointer("/totals/succeeded")) as i64
            ),
            "arbitration" => format!(
                "裁决 {} 个 tab，可执行 {}，仅报告 {}",
                number(value.pointer("/summary/verdicts")) as i64,
                number(value.pointer("/summary/actionable")) as i64,
                number(value.pointer("/summary/reportOnly")) as i64
            ),
            _ => serde_json::to_string(value)
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect(),
        };
        sections.push(render_section(title, &body));
    }
    if let Some(unknown) = result.get("unknownViews").and_then(Value::as_array) {
        if !unknown.is_empty() {
            let names: Vec<&str> = unknown.iter().filter_map(Value::as_str).collect();
            sections.push(render_section("未知视图：", &names.join(",")));
        }
    }
    sections.join("")
}

/// `bridge daemon doctor`：daemon 侧结构化自检；fail 退出 1。
pub fn doctor(args: &Args) -> Result<i32, ArgError> {
    let timeout = args.timeout_ms()?.max(15_000);
    let params = json!({"doctor": true, "views": ["ledger", "transfers", "queues"]});
    let body = match rpc_or_exit(args, "status", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let report = body
        .pointer("/result/doctor")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !emit_json(args, &body) {
        print_if(args, render_doctor_report(&report));
    }
    Ok(
        if report.get("status").and_then(Value::as_str) == Some("fail") {
            1
        } else {
            0
        },
    )
}
