//! `bridge daemon batch plan|start|status|list|cancel|quota|schema`。
//!
//! 批处理规格在本地校验（不合法退出码 2、不触达 daemon）；RPC 结果按 Node
//! `renderBatchPlan` / `renderBatchReport` / `renderBatchList` / `renderQuota` 渲染；
//! `--strict` 用登记的 JSON schema 做必填字段自检。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::tables::{format_millis, format_percent, key_values, render, Col};

const USAGE: &str = "用法：bridge daemon batch plan|start [--file <spec.json>]... [--items <json>] [--url <url>] [--on-error continue|abort|rollback] [--concurrency N] [--retries N] [--max N] [--dry-run] [--json] [--strict] | status [<batchId>] [--json] [--strict] | list [--state <state>] [--limit N] [--json] | cancel <batchId> [--json] | quota [--json] [--limit N] | schema [<schemaId>] [--json]";
const BATCH_STATES: [&str; 7] = [
    "planning",
    "running",
    "completed",
    "aborted",
    "cancelled",
    "rolled-back",
    "failed",
];
const ON_ERROR: [&str; 3] = ["continue", "abort", "rollback"];

const SCHEMA_DATA: &str = include_str!("batch-schemas.json");

fn schema_data() -> Value {
    serde_json::from_str(SCHEMA_DATA)
        .unwrap_or_else(|_| json!({"list": [], "table": [], "schemas": {}}))
}

fn positive_int(args: &Args, name: &str, min: i64, max: i64) -> Result<Option<i64>, ArgError> {
    let Some(raw) = args.flags.text(name) else {
        return Ok(None);
    };
    let text = raw.trim();
    if text.is_empty() || !text.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(ArgError::new(format!("--{name} 需要整数，收到 \"{text}\"")));
    }
    let value_large = text.parse::<i64>().unwrap_or(i64::MAX);
    if value_large < min || value_large > max {
        return Err(ArgError::new(format!("--{name} 需要在 {min}..{max} 之间")));
    }
    Ok(Some(value_large))
}

fn normalize_item(value: &Value, index: usize) -> Result<Value, ArgError> {
    if let Some(text) = value.as_str() {
        return Ok(json!({"url": text}));
    }
    if !value.is_object() {
        return Err(ArgError::new("batch spec 的条目需要对象或 url 字符串"));
    }
    let _ = index;
    Ok(value.clone())
}

fn parse_items_flag(raw: &str) -> Result<Vec<Value>, ArgError> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(ArgError::new(
            "--items 需要 JSON（数组或 {\"items\":[...]}）",
        ));
    }
    let parsed: Value = serde_json::from_str(text)
        .map_err(|error| ArgError::new(format!("--items 不是合法 JSON：{error}")))?;
    match &parsed {
        Value::Array(items) => {
            let mut out = Vec::new();
            for (index, item) in items.iter().enumerate() {
                out.push(normalize_item(item, index)?);
            }
            Ok(out)
        }
        Value::Object(object) if object.get("items").is_some_and(Value::is_array) => {
            let mut out = Vec::new();
            for (index, item) in object["items"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                out.push(normalize_item(item, index)?);
            }
            Ok(out)
        }
        _ => Err(ArgError::new("--items 需要数组或 {\"items\":[...]}")),
    }
}

fn merge_spec_document(
    document: &Value,
    items: &mut Vec<Value>,
    params: &mut serde_json::Map<String, Value>,
) -> Result<(), ArgError> {
    if let Some(array) = document.as_array() {
        for (index, item) in array.iter().enumerate() {
            items.push(normalize_item(item, index)?);
        }
        return Ok(());
    }
    if !document.is_object() {
        return Err(ArgError::new("batch spec 需要对象或数组"));
    }
    if let Some(urls) = document.get("urls").and_then(Value::as_array) {
        for url in urls {
            items.push(if let Some(text) = url.as_str() {
                json!({"url": text})
            } else {
                url.clone()
            });
        }
    }
    if let Some(list) = document.get("items").and_then(Value::as_array) {
        for (index, item) in list.iter().enumerate() {
            items.push(normalize_item(item, index)?);
        }
    }
    for key in [
        "onError",
        "concurrency",
        "retries",
        "timeoutMs",
        "max",
        "priority",
        "batchId",
        "group",
        "quota",
    ] {
        if let Some(value) = document.get(key) {
            params.insert(key.to_string(), value.clone());
        }
    }
    Ok(())
}

/// 读取并合并 batch 规格；`None` 表示没有提供任何来源。
fn load_batch_params(args: &Args) -> Result<Option<Value>, ArgError> {
    let mut items: Vec<Value> = Vec::new();
    let mut merged = serde_json::Map::new();
    let mut sources = 0_usize;
    if let Some(file) = args.flags.text("file") {
        let target = std::path::Path::new(file);
        let text = std::fs::read_to_string(target).map_err(|error| {
            ArgError::new(format!(
                "读取 batch spec 失败：{}（{error}）",
                target.display()
            ))
        })?;
        let document: Value = serde_json::from_str(&text).map_err(|error| {
            ArgError::new(format!(
                "batch spec 不是合法 JSON：{}（{error}）",
                target.display()
            ))
        })?;
        merge_spec_document(&document, &mut items, &mut merged)?;
        sources += 1;
    }
    if let Some(raw) = args.flags.text("items") {
        let parsed = parse_items_flag(raw)?;
        items.extend(parsed);
        sources += 1;
    }
    if let Some(url) = args.flags.text("url").filter(|value| !value.is_empty()) {
        items.push(json!({"url": url}));
        sources += 1;
    }
    if sources == 0 {
        return Ok(None);
    }
    if items.is_empty() {
        return Err(ArgError::new(format!("{USAGE}（spec 里没有条目）")));
    }
    merged.insert("items".to_string(), Value::Array(items));
    if let Some(raw) = args.flags.text("on-error") {
        let value = raw.trim().to_ascii_lowercase();
        if !ON_ERROR.contains(&value.as_str()) {
            return Err(ArgError::new(format!(
                "--on-error 需要 {}",
                ON_ERROR.join("|")
            )));
        }
        merged.insert("onError".to_string(), json!(value));
    }
    if let Some(value) = positive_int(args, "concurrency", 1, 32)? {
        merged.insert("concurrency".to_string(), json!(value));
    }
    if let Some(value) = positive_int(args, "retries", 0, 3)? {
        merged.insert("retries".to_string(), json!(value));
    }
    if let Some(value) = positive_int(args, "max", 1, 100)? {
        merged.insert("max".to_string(), json!(value));
    }
    if let Some(value) = args.flags.text("batch-id") {
        merged.insert("batchId".to_string(), json!(value));
    }
    if let Some(value) = args.flags.text("group") {
        merged.insert("group".to_string(), json!(value));
    }
    if args.flags.enabled("dry-run") {
        merged.insert("dryRun".to_string(), Value::Bool(true));
    }
    Ok(Some(Value::Object(merged)))
}

fn num(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

fn s(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn batch_items_table(items: &[Value], limit: usize) -> String {
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            let url = if s(item.get("url")).is_empty() {
                if item.get("share").and_then(Value::as_bool) == Some(true) {
                    format!(
                        "(share tab {})",
                        item.get("tab")
                            .and_then(Value::as_u64)
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "?".to_string())
                    )
                } else {
                    String::new()
                }
            } else {
                s(item.get("url"))
            };
            let error = item
                .get("error")
                .and_then(|value| value.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            vec![
                s(item.get("index")),
                s(item.get("state")),
                s(item.get("admission")),
                s(item.get("attempts")),
                s(item.get("browser")),
                url,
                s(item.get("sessionId")),
                if item.get("durationMs").is_some() {
                    format_millis(num(item.get("durationMs")))
                } else {
                    String::new()
                },
                error,
            ]
        })
        .collect();
    render(
        &rows,
        &[
            Col::right("#"),
            Col::left("state", 14),
            Col::left("admission", 10),
            Col::right("try"),
            Col::left("browser", 12),
            Col::left("url", 42),
            Col::left("session", 14),
            Col::right("耗时"),
            Col::left("error", 28),
        ],
        "（没有条目）",
        limit,
    )
}

fn render_batch_report(report: &Value, items_limit: usize) -> String {
    if report
        .get("batchId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return "（空批次报告）".to_string();
    }
    let summary = report.get("summary").cloned().unwrap_or_else(|| json!({}));
    let quota = report.get("quota").cloned().unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "批次 {}：{} / {}{}",
        s(report.get("batchId")),
        report.get("state").and_then(Value::as_str).unwrap_or("?"),
        report.get("outcome").and_then(Value::as_str).unwrap_or("?"),
        if report.get("reused").and_then(Value::as_bool) == Some(true) {
            "（幂等复用）"
        } else {
            ""
        }
    ));
    lines.push(key_values(&[
        (
            "条目",
            format!(
                "{}（准入 {}，配额拒绝 {}）",
                num(summary.get("total")) as i64,
                num(summary.get("admitted")) as i64,
                num(summary.get("denied")) as i64
            ),
        ),
        (
            "结果",
            format!(
                "成功 {}，失败 {}，取消 {}，跳过 {}，回滚 {}",
                num(summary.get("succeeded")) as i64,
                num(summary.get("failed")) as i64,
                num(summary.get("cancelled")) as i64,
                num(summary.get("skipped")) as i64,
                num(summary.get("rolledBack")) as i64
            ),
        ),
        (
            "策略",
            format!(
                "onError={}，并发 {}，重试上限 {}",
                report.get("onError").and_then(Value::as_str).unwrap_or("?"),
                report
                    .get("concurrency")
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                num(report.get("retries")) as i64
            ),
        ),
        (
            "配额",
            format!(
                "申请 {}，批准 {}，提交 {}，释放 {}，拒绝 {}",
                num(quota.get("requested")) as i64,
                num(quota.get("granted")) as i64,
                num(quota.get("committed")) as i64,
                num(quota.get("released")) as i64,
                num(quota.get("denied")) as i64
            ),
        ),
        (
            "耗时",
            format!(
                "{}{}",
                format_millis(num(report.get("durationMs"))),
                report
                    .get("group")
                    .and_then(Value::as_str)
                    .map(|value| format!("，组 {value}"))
                    .unwrap_or_default()
            ),
        ),
    ]));
    let warnings = report
        .get("warnings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !warnings.is_empty() {
        lines.push(String::new());
        lines.push("警告：".to_string());
        for warning in warnings {
            lines.push(format!("  - {}", s(Some(&warning))));
        }
    }
    if let Some(rollback) = report
        .get("rollback")
        .filter(|value| value.get("requested") == Some(&Value::Bool(true)))
    {
        let errors = rollback
            .get("errors")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| s(item.get("code")))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        lines.push(String::new());
        lines.push(format!(
            "回滚：尝试 {}，停止 {}，失败 {}{}",
            num(rollback.get("attempted")) as i64,
            num(rollback.get("stopped")) as i64,
            num(rollback.get("failed")) as i64,
            if errors.is_empty() {
                String::new()
            } else {
                format!("（{errors}）")
            }
        ));
    }
    let items = report
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    lines.push(String::new());
    lines.push("条目：".to_string());
    lines.push(batch_items_table(&items, items_limit));
    if items.len() > items_limit {
        lines.push("（条目已截断，用 --limit 调整）".to_string());
    }
    lines.join("\n")
}

fn render_batch_plan(plan: &Value, items_limit: usize) -> String {
    if plan.get("dryRun").and_then(Value::as_bool) != Some(true) {
        return render_batch_report(plan, items_limit);
    }
    let summary = plan.get("summary").cloned().unwrap_or_else(|| json!({}));
    let quota = plan.get("quota").cloned().unwrap_or_else(|| json!({}));
    let totals = quota.get("totals").cloned().unwrap_or_else(|| json!({}));
    let spec = plan.get("spec").cloned().unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "批处理计划（dry-run）：{} 个条目，可启动 {}，配额拒绝 {}",
        num(summary.get("total")) as i64,
        num(summary.get("admissable")) as i64,
        num(summary.get("denied")) as i64
    ));
    lines.push(key_values(&[
        (
            "配额",
            format!(
                "存活 {} / 上限 {}，已预约 {}，可用 {}",
                num(quota.get("live")) as i64,
                quota
                    .pointer("/policy/maxSessions")
                    .and_then(Value::as_u64)
                    .or_else(|| summary.get("policyMaxSessions").and_then(Value::as_u64))
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                num(quota.get("reserved")) as i64,
                quota
                    .get("availableBefore")
                    .or_else(|| quota.get("availableAfter"))
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string())
            ),
        ),
        (
            "分配",
            format!(
                "请求 {}，批准 {}，拒绝 {}",
                num(totals.get("requested")) as i64,
                num(totals.get("granted")) as i64,
                num(totals.get("denied")) as i64
            ),
        ),
        (
            "策略",
            format!(
                "onError={}，并发 {}，重试上限 {}",
                spec.get("onError").and_then(Value::as_str).unwrap_or("?"),
                spec.get("concurrency")
                    .and_then(Value::as_u64)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                num(spec.get("retries")) as i64
            ),
        ),
        (
            "预计",
            format!(
                "启动 {} 个，并行度 {}",
                num(summary.get("estimatedStarts")) as i64,
                num(summary.get("maxParallelObserved")) as i64
            ),
        ),
    ]));
    let warnings = plan
        .get("warnings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !warnings.is_empty() {
        lines.push(String::new());
        lines.push("警告：".to_string());
        for warning in warnings {
            lines.push(format!("  - {}", s(Some(&warning))));
        }
    }
    let items = plan
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            vec![
                s(item.get("index")),
                s(item.get("admission")),
                s(item.get("reason")),
                s(item.get("url")),
                s(item.get("key")),
            ]
        })
        .collect();
    lines.push(String::new());
    lines.push("准入：".to_string());
    lines.push(render(
        &rows,
        &[
            Col::right("#"),
            Col::left("admission", 10),
            Col::left("reason", 20),
            Col::left("url", 48),
            Col::left("key", 16),
        ],
        "（没有条目）",
        items_limit,
    ));
    lines.join("\n")
}

fn list_time(value: Option<&Value>) -> String {
    let Some(ms) = value.and_then(Value::as_i64) else {
        return "—".to_string();
    };
    // epoch ms → HH:MM:SS（与 Node `toISOString().slice(11,19)` 的稳定 UTC 口径一致）
    let seconds = ms.div_euclid(1000).rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

fn render_batch_list(list: &Value, limit: usize) -> String {
    let batches = list
        .get("batches")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let totals = list.get("totals").cloned().unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "批处理：{} 个（运行中 {}，完成 {}，取消 {}，回滚 {}），条目成功 {} / 失败 {} / 配额拒绝 {}",
        totals
            .get("batches")
            .and_then(Value::as_u64)
            .unwrap_or(batches.len() as u64),
        num(totals.get("running")) as i64,
        num(totals.get("completed")) as i64,
        num(totals.get("cancelled")) as i64,
        num(totals.get("rolledBack")) as i64,
        num(totals.get("itemsSucceeded")) as i64,
        num(totals.get("itemsFailed")) as i64,
        num(totals.get("itemsDenied")) as i64
    ));
    lines.push(String::new());
    let rows: Vec<Vec<String>> = batches
        .iter()
        .map(|item| {
            let summary = item.get("summary").cloned().unwrap_or_else(|| json!({}));
            vec![
                s(item.get("batchId")),
                s(item.get("state")),
                s(item.get("outcome")),
                s(summary.get("total")),
                s(summary.get("succeeded")),
                s(summary.get("failed")),
                s(summary.get("denied")),
                list_time(item.get("createdAt")),
                format_millis(num(item.get("durationMs"))),
            ]
        })
        .collect();
    lines.push(render(
        &rows,
        &[
            Col::left("batch", 20),
            Col::left("state", 14),
            Col::left("outcome", 14),
            Col::right("total"),
            Col::right("ok"),
            Col::right("fail"),
            Col::right("denied"),
            Col::right("created"),
            Col::right("耗时"),
        ],
        "（还没有批处理记录）",
        limit,
    ));
    lines.join("\n")
}

fn render_quota(snapshot: &Value) -> String {
    let policy = snapshot.get("policy").cloned().unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "会话配额：存活 {}/{}，预约 {}，可用 {}（用量 {}{}）",
        num(snapshot.get("live")) as i64,
        policy
            .get("maxSessions")
            .and_then(Value::as_u64)
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string()),
        num(snapshot.get("reserved")) as i64,
        num(snapshot.get("available")) as i64,
        format_percent(num(snapshot.get("usagePercent")), 1),
        if snapshot.get("saturated").and_then(Value::as_bool) == Some(true) {
            "，已饱和"
        } else {
            ""
        }
    ));
    lines.push(key_values(&[
        (
            "单批上限",
            policy
                .get("maxPerBatch")
                .and_then(Value::as_u64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string()),
        ),
        (
            "启动并发",
            policy
                .get("maxConcurrentStarts")
                .and_then(Value::as_u64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string()),
        ),
        (
            "单实例上限",
            policy
                .get("maxPerInstance")
                .and_then(Value::as_u64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string()),
        ),
        (
            "预约 TTL",
            format_millis(num(policy.get("reservationTtlMs"))),
        ),
    ]));
    let instances = snapshot
        .get("instances")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !instances.is_empty() {
        lines.push(String::new());
        lines.push("按实例：".to_string());
        let rows: Vec<Vec<String>> = instances
            .iter()
            .map(|item| vec![s(item.get("instanceId")), s(item.get("live"))])
            .collect();
        lines.push(render(
            &rows,
            &[Col::left("instance", 20), Col::right("live")],
            "（无实例）",
            0,
        ));
    }
    let batches = snapshot
        .get("batches")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    lines.push(String::new());
    if batches.is_empty() {
        lines.push("（没有配额预约）".to_string());
    } else {
        lines.push("预约：".to_string());
        let rows: Vec<Vec<String>> = batches
            .iter()
            .map(|item| {
                vec![
                    s(item.get("batchId")),
                    s(item.get("state")),
                    s(item.get("requested")),
                    s(item.get("granted")),
                    s(item.get("used")),
                    s(item.get("released")),
                    s(item.get("waiting")),
                    list_time(item.get("expiresAt")),
                ]
            })
            .collect();
        lines.push(render(
            &rows,
            &[
                Col::left("batch", 20),
                Col::left("state", 12),
                Col::right("req"),
                Col::right("grant"),
                Col::right("used"),
                Col::right("rel"),
                Col::right("wait"),
                Col::right("expires"),
            ],
            "（没有预约）",
            0,
        ));
    }
    lines.join("\n")
}

fn outcome_exit(outcome: &str) -> i32 {
    match outcome {
        "ok" => 0,
        "partial" => 3,
        "quota-denied" => 4,
        "cancelled" | "rolled-back" => 5,
        "failed" => 1,
        _ => 1,
    }
}

fn strict_required(schema_id: &str) -> &'static [&'static str] {
    match schema_id {
        "bb.session-batch/1" => &["batchId", "state", "items", "summary", "quota"],
        "bb.session-batch-plan/1" => &["dryRun", "items", "summary", "quota"],
        "bb.session-quota/1" => &["policy", "live", "reserved", "available"],
        "bb.lease-arbitration/1" => &["kind", "verdicts", "steps", "summary"],
        _ => &[],
    }
}

fn strict_check(args: &Args, schema_id: &str, value: &Value) -> Option<i32> {
    let problems: Vec<String> = strict_required(schema_id)
        .iter()
        .filter(|key| value.get(**key).is_none())
        .map(|key| format!("缺少必填字段 {key}"))
        .collect();
    if problems.is_empty() {
        return None;
    }
    let body = json!({
        "ok": false,
        "error": {
            "code": "E_INTERNAL",
            "message": format!("daemon 返回的 JSON 不符合 {schema_id}"),
            "problems": problems,
        }
    });
    if args.json {
        output::emit_daemon_failure("daemon", &body);
    } else {
        eprintln!("schema 校验失败（{schema_id}）：");
        for problem in &problems {
            eprintln!("  - {problem}");
        }
    }
    Some(1)
}

fn emit(args: &Args, body: &Value) {
    if args.json {
        output::emit_page_success("daemon", body);
    }
}

fn print(args: &Args, text: String) {
    if !args.quiet {
        println!("{text}");
    }
}

fn rpc_or_exit(args: &Args, method: &str, params: &Value, timeout: u64) -> Result<Value, i32> {
    match crate::rpc::call(method, params, timeout) {
        Ok(body) => {
            if body.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(body)
            } else {
                if args.json {
                    output::emit_daemon_failure("daemon", &body);
                } else {
                    output::print_daemon_failure(&body);
                }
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

/// 入口：`bridge daemon batch ...`。
pub fn run(args: &Args) -> Result<i32, ArgError> {
    let action = args
        .command_args()
        .get(1)
        .map(String::as_str)
        .unwrap_or("list");
    let timeout = args.timeout_ms()?.max(60_000);
    match action {
        "plan" => {
            let params = load_batch_params(args)?.ok_or_else(|| ArgError::new(USAGE))?;
            let body = match rpc_or_exit(args, "batch.plan", &params, timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            if args.flags.enabled("strict") {
                if let Some(code) = strict_check(
                    args,
                    "bb.session-batch-plan/1",
                    body.get("result").unwrap_or(&Value::Null),
                ) {
                    return Ok(code);
                }
            }
            if args.json {
                emit(args, &body);
            } else {
                print(
                    args,
                    render_batch_plan(body.get("result").unwrap_or(&Value::Null), 50),
                );
                let on_error = params
                    .get("onError")
                    .and_then(Value::as_str)
                    .unwrap_or("continue");
                if on_error == "rollback" || on_error == "abort" {
                    print(
                        args,
                        "（dry-run 不修改 daemon；实际启动请去掉 --dry-run 或使用 batch start）"
                            .to_string(),
                    );
                }
            }
            Ok(0)
        }
        "start" => {
            let params = load_batch_params(args)?.ok_or_else(|| ArgError::new(USAGE))?;
            let body = match rpc_or_exit(args, "batch.start", &params, timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
            if args.flags.enabled("strict") {
                let schema = if result.get("dryRun").and_then(Value::as_bool) == Some(true)
                    || result.get("kind").and_then(Value::as_str)
                        == Some("bridge/session-batch-plan")
                {
                    "bb.session-batch-plan/1"
                } else {
                    "bb.session-batch/1"
                };
                if let Some(code) = strict_check(args, schema, &result) {
                    return Ok(code);
                }
            }
            let dry_run = result.get("dryRun").and_then(Value::as_bool) == Some(true)
                || result.get("kind").and_then(Value::as_str) == Some("bridge/session-batch-plan");
            if args.json {
                emit(args, &body);
            } else if dry_run {
                print(args, render_batch_plan(&result, 50));
            } else {
                print(args, render_batch_report(&result, 50));
            }
            if dry_run {
                return Ok(0);
            }
            let outcome = result.get("outcome").and_then(Value::as_str).unwrap_or("");
            let code = if !outcome.is_empty() {
                outcome_exit(outcome)
            } else {
                // 回落到 summary 判定（与 exitCodeForBatch 一致）。
                let summary = result.get("summary").cloned().unwrap_or_else(|| json!({}));
                let succeeded = num(summary.get("succeeded")) as i64;
                let failed = num(summary.get("failed")) as i64;
                let denied = num(summary.get("denied")) as i64;
                let total = num(summary.get("total")) as i64;
                if total == 0 {
                    0
                } else if denied >= total && succeeded == 0 {
                    4
                } else if (failed > 0 || denied > 0) && succeeded > 0 {
                    3
                } else if failed > 0 {
                    1
                } else {
                    0
                }
            };
            if !args.json && code != 0 {
                eprintln!(
                    "（{}；明细见 result.items）",
                    match code {
                        3 => "部分成功",
                        4 => "配额拒绝",
                        5 => "取消或回滚",
                        _ => "批处理失败",
                    }
                );
            }
            Ok(code)
        }
        "status" => {
            let batch_id = args
                .command_args()
                .get(2)
                .cloned()
                .or_else(|| args.flags.text("batch-id").map(str::to_string))
                .unwrap_or_default();
            if batch_id.is_empty() {
                return list(args, timeout);
            }
            let body =
                match rpc_or_exit(args, "batch.status", &json!({"batchId": batch_id}), timeout) {
                    Ok(body) => body,
                    Err(code) => return Ok(code),
                };
            if args.flags.enabled("strict") {
                if let Some(code) = strict_check(
                    args,
                    "bb.session-batch/1",
                    body.get("result").unwrap_or(&Value::Null),
                ) {
                    return Ok(code);
                }
            }
            if args.json {
                emit(args, &body);
            } else {
                print(
                    args,
                    render_batch_report(body.get("result").unwrap_or(&Value::Null), 50),
                );
            }
            Ok(0)
        }
        "list" => list(args, timeout),
        "cancel" => {
            let batch_id = args
                .command_args()
                .get(2)
                .cloned()
                .or_else(|| args.flags.text("batch-id").map(str::to_string))
                .unwrap_or_default();
            if batch_id.is_empty() {
                return Err(ArgError::new(format!("{USAGE}（cancel 需要 batchId）")));
            }
            let body =
                match rpc_or_exit(args, "batch.cancel", &json!({"batchId": batch_id}), timeout) {
                    Ok(body) => body,
                    Err(code) => return Ok(code),
                };
            let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
            if args.json {
                emit(args, &body);
            } else if result.get("cancelled").and_then(Value::as_bool) == Some(true) {
                print(
                    args,
                    format!(
                        "已取消批次 {}（取消条目 {}）",
                        s(result.get("batchId")),
                        num(result.get("cancelledItems")) as i64
                    ),
                );
            } else {
                print(
                    args,
                    format!(
                        "批次 {} 已结束（state={}），无需取消",
                        result
                            .get("batchId")
                            .and_then(Value::as_str)
                            .unwrap_or(&batch_id),
                        result.get("state").and_then(Value::as_str).unwrap_or("?")
                    ),
                );
            }
            Ok(0)
        }
        "quota" => {
            let limit = positive_int(args, "limit", 1, 500)?.unwrap_or(50);
            let body = match rpc_or_exit(args, "batch.quota", &json!({"limit": limit}), timeout) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            if args.flags.enabled("strict") {
                if let Some(code) = strict_check(
                    args,
                    "bb.session-quota/1",
                    body.get("result").unwrap_or(&Value::Null),
                ) {
                    return Ok(code);
                }
            }
            if args.json {
                emit(args, &body);
            } else {
                print(
                    args,
                    render_quota(body.get("result").unwrap_or(&Value::Null)),
                );
            }
            Ok(0)
        }
        "schema" => {
            let data = schema_data();
            let schema_id = args.command_args().get(2).cloned().unwrap_or_default();
            if !schema_id.is_empty() {
                let Some(entry) = data
                    .pointer(&format!("/schemas/{schema_id}"))
                    .cloned()
                    .or_else(|| {
                        data.get("schemas")
                            .and_then(|schemas| schemas.get(&schema_id))
                            .cloned()
                    })
                else {
                    let ids = data
                        .get("list")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.get("id").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    return Err(ArgError::new(format!(
                        "未知 schema id：{schema_id}（可用：{ids}）"
                    )));
                };
                let result = json!({
                    "id": entry.get("id"),
                    "title": entry.get("title"),
                    "schema": entry.get("schema"),
                });
                let body = json!({"ok": true, "result": result});
                if args.json {
                    output::emit_page_success("daemon", &body);
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&result)
                            .unwrap_or_else(|_| "null".to_string())
                    );
                }
                return Ok(0);
            }
            let result = json!({
                "schemas": data.get("list").cloned().unwrap_or_else(|| json!([])),
                "table": data.get("table").cloned().unwrap_or_else(|| json!([])),
            });
            let body = json!({"ok": true, "result": result});
            if args.json {
                output::emit_page_success("daemon", &body);
            } else {
                println!("登记的 JSON schema（cli/lib/json-schema.mjs）：");
                for row in data
                    .get("table")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    println!("  {:<26}  {}", s(row.get("id")), s(row.get("title")));
                    if let Some(required) = row.get("required").and_then(Value::as_str) {
                        if !required.is_empty() {
                            println!("    required: {required}");
                        }
                    }
                }
            }
            Ok(0)
        }
        other => Err(ArgError::new(format!(
            "未知 batch 子命令：{other}\n{USAGE}"
        ))),
    }
}

fn list(args: &Args, timeout: u64) -> Result<i32, ArgError> {
    let state = args
        .flags
        .text("state")
        .map(|value| value.trim().to_ascii_lowercase());
    if let Some(state) = state.as_deref() {
        if !BATCH_STATES.contains(&state) {
            return Err(ArgError::new(format!(
                "--state 需要 {}",
                BATCH_STATES.join("|")
            )));
        }
    }
    let limit = positive_int(args, "limit", 1, 200)?.unwrap_or(20);
    let mut params = serde_json::Map::new();
    params.insert(
        "state".to_string(),
        state.map(Value::String).unwrap_or(Value::Null),
    );
    params.insert("limit".to_string(), json!(limit));
    let body = match rpc_or_exit(args, "batch.list", &Value::Object(params), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit(args, &body);
    } else {
        print(
            args,
            render_batch_list(body.get("result").unwrap_or(&Value::Null), limit as usize),
        );
    }
    Ok(0)
}

/// 给 lease_cli 复用的 schema 列表。
pub fn schema_listing() -> Value {
    let data = schema_data();
    json!({
        "schemas": data.get("list").cloned().unwrap_or_else(|| json!([])),
        "table": data.get("table").cloned().unwrap_or_else(|| json!([])),
    })
}

/// 给 lease_cli 复用的 schema 描述。
pub fn schema_describe(schema_id: &str) -> Option<Value> {
    let data = schema_data();
    let entry = data
        .get("schemas")
        .and_then(|schemas| schemas.get(schema_id))?;
    Some(json!({"id": entry.get("id"), "title": entry.get("title"), "schema": entry.get("schema")}))
}
