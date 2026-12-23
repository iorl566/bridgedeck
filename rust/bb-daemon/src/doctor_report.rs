//! daemon 侧结构化自检（`bridge daemon doctor` / `bridge doctor` 的 daemon 项）。
//!
//! 10 项检查覆盖 ledger / transfer / queue / recovery / storage / runtime；
//! 全部来自真实运行态（WAL、传输 staging、命令队列计数、BB_HOME 可写性、进程运行时间）。

use serde_json::{json, Value};

use crate::command_stats::QueueLimits;
use crate::state::DaemonState;

fn format_duration(ms: i64) -> String {
    let total = (ms.max(0) / 1000) as u64;
    if total < 60 {
        return format!("{total}s");
    }
    let minutes = total / 60;
    let seconds = total % 60;
    if minutes < 60 {
        return format!(
            "{minutes}m{}",
            if seconds > 0 {
                format!("{seconds}s")
            } else {
                String::new()
            }
        );
    }
    let hours = minutes / 60;
    format!("{hours}h{}m", minutes % 60)
}

fn make_check(area: &str, id: &str, status: &str, detail: String, data: Value) -> Value {
    json!({"id": id, "area": area, "status": status, "detail": detail, "data": data})
}

fn aggregate_status(checks: &[Value]) -> &'static str {
    if checks.iter().any(|check| check["status"] == "fail") {
        "fail"
    } else if checks.iter().any(|check| check["status"] == "warn") {
        "warn"
    } else {
        "ok"
    }
}

fn summarize(checks: &[Value]) -> Value {
    let mut summary = json!({
        "total": checks.len(), "ok": 0, "warn": 0, "fail": 0, "skipped": 0, "areas": {},
    });
    for check in checks {
        let status = check["status"].as_str().unwrap_or("ok");
        let key = match status {
            "fail" => "fail",
            "warn" => "warn",
            _ => "ok",
        };
        summary[key] = json!(summary[key].as_u64().unwrap_or(0) + 1);
        let area = check["area"].as_str().unwrap_or("other");
        let areas = summary["areas"].as_object_mut();
        if let Some(areas) = areas {
            let entry = areas
                .entry(area.to_string())
                .or_insert_with(|| json!({"ok": 0, "warn": 0, "fail": 0}));
            entry[key] = json!(entry[key].as_u64().unwrap_or(0) + 1);
        }
    }
    summary
}

/// 运行全部检查，返回 Node `{schema, at, ok, status, checks, summary}` 形状。
pub fn run(state: &DaemonState) -> Value {
    let mut checks: Vec<Value> = Vec::new();
    let ledger_status = state.intent_wal().node_status(1);
    let durability = ledger_status["durability"].clone();
    let wal = ledger_status["wal"].clone();

    // 1) ledger.durability
    {
        let degraded = durability["degraded"] == true;
        let corrupted = wal["corrupted"].as_u64().unwrap_or(0);
        let torn = wal["tornTail"] == true;
        let mut problems: Vec<String> = Vec::new();
        if degraded {
            problems.push("持久化已降级".to_string());
        }
        if corrupted > 0 {
            problems.push(format!("WAL 损坏行 {corrupted}"));
        }
        if torn {
            problems.push("WAL 尾部撕裂（进程可能在写入中崩溃）".to_string());
        }
        if durability["fsync"] == false {
            problems.push("fsync 关闭（掉电可能丢最后几条意图）".to_string());
        }
        let status = if degraded || corrupted > 0 || torn {
            "fail"
        } else if !problems.is_empty() {
            "warn"
        } else {
            "ok"
        };
        let detail = if problems.is_empty() {
            format!(
                "WAL 健康（appends {}，fsync {}）",
                durability["appends"].as_u64().unwrap_or(0),
                if durability["fsync"] == true {
                    "on"
                } else {
                    "off"
                }
            )
        } else {
            problems.join("；")
        };
        checks.push(make_check(
            "ledger",
            "ledger.durability",
            status,
            detail,
            json!({"wal": wal, "durability": durability}),
        ));
    }

    // 2) ledger.pending
    {
        let pending = ledger_status["pending"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let unknown = pending
            .iter()
            .filter(|entry| entry["state"] == "unknown")
            .count();
        let stale = pending
            .iter()
            .filter(|entry| entry["state"] == "stale")
            .count();
        let blocked = pending
            .iter()
            .filter(|entry| entry["replayBlocked"] == true)
            .count();
        if pending.is_empty() {
            checks.push(make_check(
                "ledger",
                "ledger.pending",
                "ok",
                "没有待确认的变异意图".to_string(),
                json!({"pending": 0}),
            ));
        } else {
            let mut tabs: Vec<u64> = pending
                .iter()
                .filter_map(|entry| entry["tabId"].as_u64())
                .collect();
            tabs.sort_unstable();
            tabs.dedup();
            let tab_text = if tabs.is_empty() {
                "无".to_string()
            } else {
                tabs.iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            };
            checks.push(make_check(
                "ledger",
                "ledger.pending",
                "warn",
                format!("待确认 {} 条（unknown {}、stale {}、replayBlocked {}）；受影响 tab：{tab_text}", pending.len(), unknown, stale, blocked),
                json!({"pending": pending.len(), "unknown": unknown, "stale": stale, "replayBlocked": blocked, "tabs": tabs}),
            ));
        }
    }

    // 3) ledger.snapshot
    {
        let restored = crate::ledger_report::restore(state);
        if restored["exists"] == false {
            checks.push(make_check(
                "ledger",
                "ledger.snapshot",
                "ok",
                "还没有对账快照（daemon 正常停止/显式 snapshot 后生成）".to_string(),
                restored,
            ));
        } else if restored["ok"] == false {
            checks.push(make_check(
                "ledger",
                "ledger.snapshot",
                "warn",
                format!(
                    "对账快照不可用：{}",
                    restored["reason"].as_str().unwrap_or("invalid")
                ),
                restored,
            ));
        } else {
            let drift = &restored["drift"]["counts"];
            let became_unknown = drift["becameUnknown"].as_u64().unwrap_or(0);
            let blocked = restored["blocked"].as_u64().unwrap_or(0);
            let (status, detail) = if became_unknown > 0 {
                (
                    "warn",
                    format!("快照后新增未知意图 {became_unknown} 条（仍阻断 {blocked} 条）"),
                )
            } else {
                (
                    "ok",
                    format!(
                        "快照 {} 一致（仍阻断 {} 条，digest {}）",
                        restored["snapshotAt"].as_str().unwrap_or("?"),
                        blocked,
                        if restored["digestOk"] == true {
                            "ok"
                        } else {
                            "mismatch"
                        }
                    ),
                )
            };
            checks.push(make_check(
                "ledger",
                "ledger.snapshot",
                status,
                detail,
                restored,
            ));
        }
    }

    // 4/5) transfer
    {
        let snapshot = state.transfer().view(200);
        let quota = snapshot["quota"].clone();
        let usage_percent = quota["usagePercent"].as_f64().unwrap_or(0.0);
        let slots_percent = quota["slotsPercent"].as_f64().unwrap_or(0.0);
        let worst = usage_percent.max(slots_percent);
        let rejected = snapshot["counters"]["quotaRejected"].as_u64().unwrap_or(0);
        let status = if worst >= 100.0 {
            "fail"
        } else if worst >= 80.0 || rejected > 0 {
            "warn"
        } else {
            "ok"
        };
        let detail = format!(
            "并发 {}/{}（{}%），字节 {}/{}（{}%）{}",
            snapshot["counts"]["active"].as_u64().unwrap_or(0),
            quota["maxConcurrent"].as_u64().unwrap_or(0),
            slots_percent,
            snapshot["bytes"]["reserved"].as_u64().unwrap_or(0),
            quota["maxTotalBytes"].as_u64().unwrap_or(0),
            usage_percent,
            if rejected > 0 {
                format!("，已拒绝 {rejected} 次")
            } else {
                String::new()
            }
        );
        checks.push(make_check("transfer", "transfer.quota", status, detail, json!({"quota": quota, "counts": snapshot["counts"], "bytes": snapshot["bytes"], "rejected": rejected})));

        let idle_ttl = quota["idleTtlMs"].as_u64().unwrap_or(0);
        let unfinished: Vec<&Value> = snapshot["transfers"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item["finished"] != true)
                    .collect()
            })
            .unwrap_or_default();
        let threshold = if idle_ttl > 0 {
            idle_ttl / 2
        } else {
            5 * 60 * 1000
        };
        let stuck: Vec<&&Value> = unfinished
            .iter()
            .filter(|item| item["idleMs"].as_u64().unwrap_or(0) >= threshold)
            .collect();
        if stuck.is_empty() {
            checks.push(make_check(
                "transfer",
                "transfer.stuck",
                "ok",
                format!(
                    "进行中 {} 个，无长期空闲传输（清理 0 次）",
                    unfinished.len()
                ),
                json!({"unfinished": unfinished.len(), "stuck": 0}),
            ));
        } else {
            checks.push(make_check(
                "transfer",
                "transfer.stuck",
                "warn",
                format!(
                    "{} 个传输空闲超过 {}s（可能客户端已断开，sweep 会回收）",
                    stuck.len(),
                    threshold / 1000
                ),
                json!({"stuck": stuck.len()}),
            ));
        }
    }

    // 6/7) queue
    {
        let limits = QueueLimits::from_env();
        let diagnostics = state.command_stats().diagnostics(1, 20, &limits);
        let totals = &diagnostics["totals"];
        let inflight = &diagnostics["inflight"];
        let inflight_limit = inflight["limit"].as_u64().unwrap_or(0);
        let current = inflight["current"].as_u64().unwrap_or(0);
        let inflight_percent = if inflight_limit > 0 {
            (current as f64 / inflight_limit as f64 * 1000.0).round() / 10.0
        } else {
            0.0
        };
        let saturation = if totals["rejected"].as_u64().unwrap_or(0) > 0 || inflight_percent >= 90.0
        {
            "warn"
        } else {
            "ok"
        };
        let detail = format!(
            "排队 {}，执行中 {}/{}（峰值 {}），累计拒绝 {}",
            totals["pending"].as_u64().unwrap_or(0),
            current,
            inflight_limit,
            totals["peakInflight"].as_u64().unwrap_or(0),
            totals["rejected"].as_u64().unwrap_or(0),
        );
        checks.push(make_check(
            "queue",
            "queue.saturation",
            saturation,
            detail,
            json!({"totals": totals, "inflight": inflight}),
        ));
        let fairness = &diagnostics["fairness"];
        let jain = match fairness["jainIndex"].as_f64() {
            Some(value) => format!("{value:.2}"),
            None => "-".to_string(),
        };
        let long_queued = fairness["longestQueuedMs"].as_u64().unwrap_or(0);
        let starving = fairness["starvingTabs"].as_u64().unwrap_or(0);
        let fairness_status = if long_queued > 30_000 || starving > 0 {
            "warn"
        } else {
            "ok"
        };
        checks.push(make_check(
            "queue",
            "queue.fairness",
            fairness_status,
            format!(
                "策略 {}，Jain {}，最长连续 {}，最长排队 {}ms，饥饿 tab {}",
                fairness["strategy"].as_str().unwrap_or("?"),
                jain,
                fairness["maxConsecutive"].as_u64().unwrap_or(0),
                long_queued,
                starving
            ),
            json!({"fairness": fairness}),
        ));
    }

    // 8) recovery.sessions
    {
        let sessions = state.session_records().len();
        let unknown = ledger_status["pending"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|entry| entry["state"] == "unknown")
                    .count()
            })
            .unwrap_or(0);
        let mut tabs: Vec<u64> = state
            .session_records()
            .iter()
            .filter_map(|record| record["tabId"].as_u64())
            .collect();
        tabs.sort_unstable();
        tabs.dedup();
        checks.push(make_check(
            "recovery",
            "recovery.sessions",
            "ok",
            format!(
                "启动恢复：会话 {sessions}，账本 pending→unknown {unknown}，租约 {}",
                tabs.len()
            ),
            json!({"sessions": sessions, "ledger": {"unknown": unknown}, "leases": tabs.len()}),
        ));
    }

    // 9) storage.home
    {
        let home = state.home().to_path_buf();
        let probe = home.join(".doctor-probe");
        let writable = std::fs::create_dir_all(&home).is_ok()
            && std::fs::write(&probe, b"ok").is_ok()
            && std::fs::remove_file(&probe).is_ok();
        if writable {
            checks.push(make_check(
                "storage",
                "storage.home",
                "ok",
                format!("BB_HOME 可写（磁盘可用空间未知）"),
                json!({"home": home.display().to_string(), "freeBytes": Value::Null}),
            ));
        } else {
            checks.push(make_check(
                "storage",
                "storage.home",
                "fail",
                format!("BB_HOME({}) 不可写", home.display()),
                json!({"home": home.display().to_string()}),
            ));
        }
    }

    // 10) runtime.daemon
    {
        let uptime = state.uptime_ms();
        checks.push(make_check(
            "runtime",
            "runtime.daemon",
            "ok",
            format!(
                "v{}（protocol {}），运行 {}",
                crate::DAEMON_VERSION,
                crate::PROTOCOL_VERSION,
                format_duration(uptime as i64)
            ),
            json!({"version": crate::DAEMON_VERSION, "protocol": crate::PROTOCOL_VERSION, "uptimeMs": uptime}),
        ));
    }

    let status = aggregate_status(&checks);
    let at = crate::state::now_ms();
    let summary = summarize(&checks);
    json!({
        "schema": 1,
        "at": crate::intent_wal::iso_time(at),
        "ok": status != "fail",
        "status": status,
        "checks": checks,
        "summary": summary,
    })
}
