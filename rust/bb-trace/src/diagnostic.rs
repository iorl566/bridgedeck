//! Diagnostic conclusions for `trace status` / `trace stop` / `trace summary`
//! / `trace diff`: findings, verdict, next steps and the human-readable lines
//! the CLI prints after its one-line summaries.

use crate::js::{format_number, js_number, js_round, js_string, round_to, JsValue};

/// Severity labels used by findings and verdicts.
pub const SEVERITY_OK: &str = "ok";
/// Informational finding.
pub const SEVERITY_NOTICE: &str = "notice";
/// Warning finding.
pub const SEVERITY_WARN: &str = "warn";
/// Error finding.
pub const SEVERITY_ERROR: &str = "error";

fn is_object(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::Object(_)))
}

/// `count(value)`: non-negative finite numbers floor; everything else is 0.
fn count(value: Option<&JsValue>) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() && number >= 0.0 {
        number.floor()
    } else {
        0.0
    }
}

fn list_of(value: Option<&JsValue>) -> &[JsValue] {
    value.and_then(JsValue::as_array).unwrap_or(&[])
}

/// Protocol phase code → human label.
pub fn phase_label(phase: &str) -> String {
    match phase {
        "X" => "完整事件",
        "B" => "嵌套开始",
        "E" => "嵌套结束",
        "b" => "异步开始",
        "e" => "异步结束",
        "n" => "异步瞬时",
        "M" => "元数据",
        "I" => "瞬时事件",
        "C" => "计数器",
        "O" => "对象快照",
        "P" => "采样",
        "" => "?",
        other => other,
    }
    .to_string()
}

fn finding(
    code: &str,
    severity: &str,
    label: impl Into<String>,
    detail: Option<String>,
) -> JsValue {
    let mut item = JsValue::object([
        ("code", JsValue::String(code.to_string())),
        ("severity", JsValue::String(severity.to_string())),
        ("label", JsValue::String(label.into())),
    ]);
    if let Some(detail) = detail {
        if !detail.is_empty() {
            item.insert("detail", JsValue::String(detail));
        }
    }
    item
}

fn severity_rank(severity: &str) -> u8 {
    match severity {
        "ok" => 0,
        "notice" => 1,
        "warn" => 2,
        "error" => 3,
        _ => 0,
    }
}

/// Highest-severity finding becomes the verdict; no findings means `ok`.
pub fn verdict_of(findings: &[JsValue]) -> JsValue {
    let list: Vec<&JsValue> = findings
        .iter()
        .filter(|item| {
            item.get("severity")
                .and_then(JsValue::as_str)
                .is_some_and(|severity| !severity.is_empty())
        })
        .collect();
    if list.is_empty() {
        return JsValue::object([
            ("code", JsValue::String("ok".to_string())),
            ("severity", JsValue::String(SEVERITY_OK.to_string())),
            ("label", JsValue::String("无异常".to_string())),
        ]);
    }
    let mut best = list[0];
    for item in &list[1..] {
        let item_rank = severity_rank(item.get("severity").and_then(JsValue::as_str).unwrap_or(""));
        let best_rank = severity_rank(best.get("severity").and_then(JsValue::as_str).unwrap_or(""));
        if item_rank > best_rank {
            best = item;
        }
    }
    JsValue::object([
        (
            "code",
            best.get("code")
                .cloned()
                .unwrap_or(JsValue::String("ok".to_string())),
        ),
        (
            "severity",
            best.get("severity")
                .cloned()
                .unwrap_or(JsValue::String(SEVERITY_OK.to_string())),
        ),
        (
            "label",
            best.get("label")
                .cloned()
                .unwrap_or(JsValue::String("无异常".to_string())),
        ),
    ])
}

fn trace_category_rows(categories: Option<&JsValue>) -> Vec<JsValue> {
    let mut rows: Vec<JsValue> = list_of(categories)
        .iter()
        .filter_map(|item| {
            if !item.is_object() {
                return None;
            }
            let key = ["category", "key"]
                .iter()
                .find_map(|name| item.get(name).filter(|value| !value.is_nullish()))?;
            Some(JsValue::object([
                ("key", JsValue::String(js_string(key))),
                ("count", JsValue::Number(count(item.get("count")))),
            ]))
        })
        .collect();
    rows.sort_by(|left, right| count(right.get("count")).total_cmp(&count(left.get("count"))));
    rows
}

fn trace_name_rows(names: Option<&JsValue>) -> Vec<JsValue> {
    let mut rows: Vec<JsValue> = list_of(names)
        .iter()
        .filter_map(|item| {
            if !item.is_object() {
                return None;
            }
            let key = ["name", "key"]
                .iter()
                .find_map(|name| item.get(name).filter(|value| !value.is_nullish()))?;
            Some(JsValue::object([
                ("key", JsValue::String(js_string(key))),
                ("count", JsValue::Number(count(item.get("count")))),
            ]))
        })
        .collect();
    rows.sort_by(|left, right| count(right.get("count")).total_cmp(&count(left.get("count"))));
    rows
}

/// `trace status` summary: whether tracing is on, events collected, elapsed
/// recording time, and next steps. `now` is supplied by the caller so unit
/// tests stay deterministic.
pub fn summarize_trace_status(result: &JsValue, now: f64) -> JsValue {
    let empty = JsValue::Object(Vec::new());
    let source = if is_object(Some(result)) {
        result
    } else {
        &empty
    };
    let tracing = source.get("tracing").and_then(JsValue::as_bool) == Some(true);
    let started_at = match source.get("startedAt") {
        None => JsValue::Null,
        Some(value) if value.is_nullish() => JsValue::Null,
        Some(value) => JsValue::Number(js_number(value)),
    };
    let started_number = started_at.as_f64().unwrap_or(f64::NAN);
    let elapsed_ms = if tracing && started_number.is_finite() && started_number > 0.0 {
        JsValue::Number((now - started_number).max(0.0))
    } else {
        JsValue::Null
    };
    let events = count(source.get("events"));
    let mut findings: Vec<JsValue> = Vec::new();
    if tracing && events == 0.0 {
        findings.push(finding(
            "no-events-yet",
            SEVERITY_NOTICE,
            "录制中但还没有 trace 事件（先触发一次交互）",
            None,
        ));
    }
    let next_steps: Vec<JsValue> = if tracing {
        vec![
            JsValue::String("bridge trace stop --out trace.json：结束并保存 Trace v3".to_string()),
            JsValue::String("bridge trace status --json：把事件数交给自动化轮询".to_string()),
        ]
    } else {
        vec![
            JsValue::String("bridge trace start：开始一次性能追踪".to_string()),
            JsValue::String("bridge trace view <trace.json>：查看已有 trace".to_string()),
        ]
    };
    JsValue::object([
        ("tracing", JsValue::Bool(tracing)),
        (
            "tabId",
            match source.get("tabId") {
                None => JsValue::Null,
                Some(value) if value.is_nullish() => JsValue::Null,
                Some(value) => JsValue::Number(js_number(value)),
            },
        ),
        ("events", JsValue::Number(events)),
        (
            "categories",
            match source.get("categories") {
                None => JsValue::Null,
                Some(value) if value.is_nullish() => JsValue::Null,
                Some(value) => JsValue::String(js_string(value)),
            },
        ),
        ("startedAt", started_at),
        ("elapsedMs", elapsed_ms),
        ("findings", JsValue::Array(findings.clone())),
        ("verdict", verdict_of(&findings)),
        ("nextSteps", JsValue::Array(next_steps)),
    ])
}

/// `trace stop` summary: the extension's summary plus conclusions.
pub fn summarize_trace_stop(result: &JsValue) -> JsValue {
    let empty = JsValue::Object(Vec::new());
    let source = if is_object(Some(result)) {
        result
    } else {
        &empty
    };
    let summary = match source.get("summary") {
        Some(value) if value.is_object() => value.clone(),
        _ => JsValue::Object(Vec::new()),
    };
    let events = {
        let from_source = count(source.get("events"));
        if from_source != 0.0 {
            from_source
        } else {
            count(summary.get("events"))
        }
    };
    let duration_ms = count(source.get("durationMs"));
    let span_ms = match summary.get("spanMs") {
        None => JsValue::Null,
        Some(value) if value.is_nullish() => JsValue::Null,
        Some(value) => JsValue::Number(count(Some(value))),
    };
    let categories = trace_category_rows(summary.get("categories"));
    let top_names: Vec<JsValue> = trace_name_rows(summary.get("topNames"))
        .into_iter()
        .take(10)
        .collect();
    let mut findings: Vec<JsValue> = Vec::new();
    if events == 0.0 {
        findings.push(finding(
            "no-events",
            SEVERITY_WARN,
            "没有采集到 trace 事件（页面可能没有活动，或 tracing 启动后立即停止）",
            None,
        ));
    }
    let top_count = top_names
        .first()
        .map(|item| count(item.get("count")))
        .unwrap_or(0.0);
    if events > 0.0 && top_count / events >= 0.6 {
        let top_key = top_names
            .first()
            .and_then(|item| item.get("key"))
            .map(js_string)
            .unwrap_or_default();
        findings.push(finding(
            "event-skew",
            SEVERITY_NOTICE,
            format!(
                "单一事件类型占比 {}%（{}）",
                js_round(top_count / events * 100.0),
                top_key
            ),
            None,
        ));
    }
    let span_number = span_ms.as_f64();
    if span_number.is_some_and(|value| value > duration_ms * 1.5) && duration_ms > 0.0 {
        findings.push(finding(
            "clock-skew",
            SEVERITY_NOTICE,
            "trace 时间跨度大于录制时长：可能混入其它 clock domain",
            None,
        ));
    }
    if matches!(source.get("trace"), Some(JsValue::String(text)) if text.is_empty()) {
        findings.push(finding(
            "trace-empty-payload",
            SEVERITY_WARN,
            "返回的 trace JSON 为空，无法保存查看器",
            None,
        ));
    }
    let mut next_steps: Vec<JsValue> = vec![
        JsValue::String("bridge trace summary <trace.json>：看 span 树/关键路径".to_string()),
        JsValue::String("bridge trace view <trace.json>：离线 HTML 查看器".to_string()),
    ];
    if findings
        .iter()
        .any(|item| item.get("code").and_then(JsValue::as_str) == Some("no-events"))
    {
        next_steps.insert(
            0,
            JsValue::String(
                "bridge trace start → 操作页面 → trace stop：先产生事件再停止".to_string(),
            ),
        );
    }
    next_steps.truncate(3);
    JsValue::object([
        (
            "tabId",
            match source.get("tabId") {
                None => JsValue::Null,
                Some(value) if value.is_nullish() => JsValue::Null,
                Some(value) => JsValue::Number(js_number(value)),
            },
        ),
        ("events", JsValue::Number(events)),
        ("durationMs", JsValue::Number(duration_ms)),
        ("spanMs", span_ms),
        ("categories", JsValue::Array(categories)),
        ("topNames", JsValue::Array(top_names)),
        ("findings", JsValue::Array(findings.clone())),
        ("verdict", verdict_of(&findings)),
        ("nextSteps", JsValue::Array(next_steps)),
    ])
}

/// `trace summary` report: conclusions on top of `summarizeTrace`'s fields.
pub fn summarize_trace_report(summary: &JsValue) -> JsValue {
    let empty = JsValue::Object(Vec::new());
    let source = if is_object(Some(summary)) {
        summary
    } else {
        &empty
    };
    let events = count(source.get("events"));
    let duration_ms = count(source.get("durationMs"));
    let long_tasks = list_of(source.get("longTasks"));
    let long_task_count = count(source.get("longTaskCount"));
    let longest = long_tasks
        .first()
        .map(|item| count(item.get("durationMs")))
        .unwrap_or(0.0);
    let spans = match source.get("spanSummary") {
        Some(value) if value.is_object() => Some(value),
        _ => None,
    };
    let critical_path = spans.and_then(|value| match value.get("criticalPath") {
        Some(path) if path.is_object() => Some(path),
        _ => None,
    });
    let critical_path_ms = critical_path
        .map(|path| {
            let number = js_number(path.get("totalMs").unwrap_or(&JsValue::Undefined));
            if number.is_finite() {
                number
            } else {
                0.0
            }
        })
        .unwrap_or(0.0);
    let frames = spans
        .map(|value| list_of(value.get("frames")))
        .unwrap_or(&[]);
    let top_phases: Vec<JsValue> = spans
        .map(|value| list_of(value.get("byPhase")))
        .unwrap_or(&[])
        .iter()
        .take(5)
        .map(|item| {
            let key = item
                .get("key")
                .filter(|value| value.truthy())
                .map(js_string);
            let phase = key.clone().unwrap_or_else(|| "?".to_string());
            let label = phase_label(key.as_deref().unwrap_or(""));
            let self_ms = {
                let number = js_number(item.get("selfMs").unwrap_or(&JsValue::Undefined));
                if number.is_finite() {
                    number
                } else {
                    0.0
                }
            };
            JsValue::object([
                ("phase", JsValue::String(phase)),
                ("label", JsValue::String(label)),
                ("count", JsValue::Number(count(item.get("count")))),
                ("selfMs", JsValue::Number(self_ms)),
            ])
        })
        .collect();
    let mut findings: Vec<JsValue> = Vec::new();
    if events == 0.0 {
        findings.push(finding(
            "no-events",
            SEVERITY_NOTICE,
            "trace 里没有事件",
            None,
        ));
    }
    if long_task_count > 0.0 {
        findings.push(finding(
            "long-tasks",
            SEVERITY_WARN,
            format!(
                "长任务 {} 个，最长 {}ms",
                format_number(long_task_count),
                format_number(longest)
            ),
            None,
        ));
    }
    if let Some(spans) = spans {
        let unfinished = count(spans.get("unfinished"));
        let dropped = count(spans.get("dropped"));
        let truncated = spans.get("truncated").and_then(JsValue::as_bool) == Some(true);
        if unfinished > 0.0 || dropped > 0.0 || truncated {
            findings.push(finding(
                "incomplete-capture",
                SEVERITY_WARN,
                format!(
                    "span 树不完整（unfinished={} dropped={} truncated={}）",
                    format_number(unfinished),
                    format_number(dropped),
                    if truncated { "true" } else { "false" }
                ),
                None,
            ));
        }
    }
    if duration_ms >= 100.0 && critical_path_ms / duration_ms >= 0.6 {
        findings.push(finding(
            "critical-path-dominant",
            SEVERITY_NOTICE,
            format!(
                "关键路径占时长 {}%（{}ms）",
                js_round(critical_path_ms / duration_ms * 100.0),
                js_round(critical_path_ms)
            ),
            None,
        ));
    }
    if frames.len() > 1 {
        findings.push(finding(
            "cross-frame",
            SEVERITY_NOTICE,
            format!("跨 {} 个 frame 有 span", frames.len()),
            None,
        ));
    }
    let mut next_steps: Vec<JsValue> = Vec::new();
    if long_task_count > 0.0 {
        next_steps.push(JsValue::String(
            "bridge trace view <trace.json>：看长任务 span 的因果链与关键路径".to_string(),
        ));
    }
    if spans.is_some() {
        next_steps.push(JsValue::String(
            "bridge debug performance --insight：把页面指标与 trace 对照".to_string(),
        ));
    }
    next_steps.push(JsValue::String(
        "bridge trace diff <base.json> <head.json>：改前后对比关键路径".to_string(),
    ));
    next_steps.truncate(3);
    let spans_report = match spans {
        None => JsValue::Null,
        Some(spans) => {
            let critical_report = match critical_path {
                None => JsValue::Null,
                Some(path) => JsValue::object([
                    ("totalMs", JsValue::Number(round_to(critical_path_ms, 2))),
                    ("spanCount", JsValue::Number(count(path.get("spanCount")))),
                    (
                        "metric",
                        match path.get("metric") {
                            None => JsValue::Null,
                            Some(value) if value.is_nullish() => JsValue::Null,
                            Some(value) => JsValue::String(js_string(value)),
                        },
                    ),
                    (
                        "share",
                        if duration_ms > 0.0 {
                            JsValue::Number(round_to(critical_path_ms / duration_ms, 3))
                        } else {
                            JsValue::Null
                        },
                    ),
                ]),
            };
            JsValue::object([
                ("total", JsValue::Number(count(spans.get("spans")))),
                ("roots", JsValue::Number(count(spans.get("roots")))),
                (
                    "unfinished",
                    JsValue::Number(count(spans.get("unfinished"))),
                ),
                (
                    "truncated",
                    JsValue::Bool(spans.get("truncated").and_then(JsValue::as_bool) == Some(true)),
                ),
                ("dropped", JsValue::Number(count(spans.get("dropped")))),
                (
                    "selfTotalMs",
                    JsValue::Number({
                        let number =
                            js_number(spans.get("selfTotalMs").unwrap_or(&JsValue::Undefined));
                        if number.is_finite() {
                            number
                        } else {
                            0.0
                        }
                    }),
                ),
                (
                    "processCount",
                    JsValue::Number(count(spans.get("processCount"))),
                ),
                (
                    "threadCount",
                    JsValue::Number(count(spans.get("threadCount"))),
                ),
                ("topPhases", JsValue::Array(top_phases)),
                ("frames", JsValue::array(frames.iter().take(5).cloned())),
                ("criticalPath", critical_report),
            ])
        }
    };
    JsValue::object([
        ("events", JsValue::Number(events)),
        ("durationMs", JsValue::Number(duration_ms)),
        ("longTaskCount", JsValue::Number(long_task_count)),
        ("longestTaskMs", JsValue::Number(longest)),
        ("spans", spans_report),
        ("findings", JsValue::Array(findings.clone())),
        ("verdict", verdict_of(&findings)),
        ("nextSteps", JsValue::Array(next_steps)),
    ])
}

/// `trace diff` report: turns the diff into a regression verdict.
pub fn summarize_trace_diff(diff: &JsValue) -> JsValue {
    let empty = JsValue::Object(Vec::new());
    let source = if is_object(Some(diff)) { diff } else { &empty };
    let events = match source.get("events") {
        Some(value) if value.is_object() => value,
        _ => &empty,
    };
    let duration = match source.get("durationMs") {
        Some(value) if value.is_object() => value,
        _ => &empty,
    };
    let long_tasks = match source.get("longTaskCount") {
        Some(value) if value.is_object() => value,
        _ => &empty,
    };
    let span_count = match source.get("spanCount") {
        Some(value) if value.is_object() => Some(value),
        _ => None,
    };
    let critical_path = match source.get("criticalPath") {
        Some(value) if value.is_object() => Some(value),
        _ => None,
    };
    let mut findings: Vec<JsValue> = Vec::new();
    let duration_base = count(duration.get("base"));
    let duration_delta = {
        let number = js_number(duration.get("delta").unwrap_or(&JsValue::Undefined));
        if number.is_finite() {
            number
        } else {
            0.0
        }
    };
    let events_delta = js_number(events.get("delta").unwrap_or(&JsValue::Undefined));
    if events_delta == 0.0 && duration_delta == 0.0 {
        findings.push(finding(
            "no-change",
            SEVERITY_NOTICE,
            "事件数与时长都没有变化",
            None,
        ));
    }
    if duration_base >= 50.0 && duration_delta / duration_base >= 0.2 {
        findings.push(finding(
            "duration-regression",
            SEVERITY_WARN,
            format!(
                "时长增加 {}%（+{}ms）",
                js_round(duration_delta / duration_base * 100.0),
                js_round(duration_delta)
            ),
            None,
        ));
    } else if duration_base >= 50.0 && duration_delta / duration_base <= -0.2 {
        findings.push(finding(
            "duration-improvement",
            SEVERITY_OK,
            format!(
                "时长减少 {}%（{}ms）",
                js_round(duration_delta.abs() / duration_base * 100.0),
                js_round(duration_delta)
            ),
            None,
        ));
    }
    if count(long_tasks.get("delta")) > 0.0 {
        findings.push(finding(
            "more-long-tasks",
            SEVERITY_WARN,
            format!(
                "长任务增加 {} 个",
                format_number(count(long_tasks.get("delta")))
            ),
            None,
        ));
    }
    if let Some(critical_path) = critical_path {
        let delta = js_number(critical_path.get("delta").unwrap_or(&JsValue::Undefined));
        if delta.is_finite() && delta >= 20.0 {
            findings.push(finding(
                "critical-path-regression",
                SEVERITY_WARN,
                format!(
                    "关键路径 {}ms → {}ms（+{}ms）",
                    critical_path.get("base").map(js_string).unwrap_or_default(),
                    critical_path.get("head").map(js_string).unwrap_or_default(),
                    js_round(delta)
                ),
                None,
            ));
        }
    }
    if let Some(span_count) = span_count {
        if count(span_count.get("head")) > count(span_count.get("base")) {
            findings.push(finding(
                "span-growth",
                SEVERITY_NOTICE,
                format!(
                    "span 数 {} → {}（新增异步/嵌套工作）",
                    span_count.get("base").map(js_string).unwrap_or_default(),
                    span_count.get("head").map(js_string).unwrap_or_default()
                ),
                None,
            ));
        }
    }
    let next_steps = vec![
        JsValue::String("bridge trace view <head.json>：在查看器里定位新增的慢 span".to_string()),
        JsValue::String("bridge trace summary <head.json>：看关键路径与 frame 分布".to_string()),
    ];
    JsValue::object([
        (
            "events",
            JsValue::object([
                ("base", JsValue::Number(count(events.get("base")))),
                ("head", JsValue::Number(count(events.get("head")))),
                (
                    "delta",
                    JsValue::Number(if events_delta.is_finite() {
                        events_delta
                    } else {
                        0.0
                    }),
                ),
            ]),
        ),
        (
            "durationMs",
            JsValue::object([
                ("base", JsValue::Number(duration_base)),
                ("head", JsValue::Number(count(duration.get("head")))),
                ("delta", JsValue::Number(duration_delta)),
            ]),
        ),
        (
            "longTaskCount",
            JsValue::object([
                ("base", JsValue::Number(count(long_tasks.get("base")))),
                ("head", JsValue::Number(count(long_tasks.get("head")))),
                (
                    "delta",
                    JsValue::Number({
                        let number =
                            js_number(long_tasks.get("delta").unwrap_or(&JsValue::Undefined));
                        if number.is_finite() {
                            number
                        } else {
                            0.0
                        }
                    }),
                ),
            ]),
        ),
        ("findings", JsValue::Array(findings.clone())),
        ("verdict", verdict_of(&findings)),
        ("nextSteps", JsValue::Array(next_steps)),
    ])
}

// ---------------------------------------------------------------------------
// Human-readable lines
// ---------------------------------------------------------------------------

fn push_findings(lines: &mut Vec<String>, findings: &[JsValue], limit: usize) {
    if findings.is_empty() {
        return;
    }
    lines.push("  发现：".to_string());
    for finding in findings.iter().take(limit) {
        let severity = finding.get("severity").map(js_string).unwrap_or_default();
        let label = finding.get("label").map(js_string).unwrap_or_default();
        let detail = finding
            .get("detail")
            .filter(|value| value.truthy())
            .map(js_string);
        lines.push(format!(
            "    - [{severity}] {label}{}",
            detail
                .map(|detail| format!("：{detail}"))
                .unwrap_or_default()
        ));
    }
}

fn push_next_steps(lines: &mut Vec<String>, steps: &[JsValue], limit: usize) {
    if steps.is_empty() {
        return;
    }
    lines.push("  下一步：".to_string());
    for step in steps.iter().take(limit) {
        lines.push(format!("    - {}", js_string(step)));
    }
}

/// `trace status` text lines.
pub fn format_trace_status_lines(result: &JsValue, now: f64) -> Vec<String> {
    let summary = summarize_trace_status(result, now);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "trace 摘要：{}（{}）",
        verdict.get("label").map(js_string).unwrap_or_default(),
        verdict.get("severity").map(js_string).unwrap_or_default()
    )];
    if summary.get("tracing").and_then(JsValue::as_bool) == Some(true) {
        let events = summary.get("events").map(js_string).unwrap_or_default();
        let elapsed = summary
            .get("elapsedMs")
            .filter(|value| !value.is_nullish())
            .map(|value| format!("，已录 {}ms", js_string(value)))
            .unwrap_or_default();
        let categories = summary
            .get("categories")
            .filter(|value| value.truthy())
            .map(|value| format!("，类别 {}", js_string(value)))
            .unwrap_or_default();
        lines.push(format!("  录制中：{events} 事件{elapsed}{categories}"));
    }
    let findings = summary
        .get("findings")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_findings(&mut lines, findings, 6);
    let next_steps = summary
        .get("nextSteps")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_next_steps(&mut lines, next_steps, 2);
    lines
}

/// `trace stop` text lines.
pub fn format_trace_stop_lines(result: &JsValue) -> Vec<String> {
    let summary = summarize_trace_stop(result);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "trace 摘要：{}（{}）",
        verdict.get("label").map(js_string).unwrap_or_default(),
        verdict.get("severity").map(js_string).unwrap_or_default()
    )];
    let span_suffix = summary
        .get("spanMs")
        .filter(|value| !value.is_nullish())
        .map(|value| format!(" / 跨度 {}ms", js_string(value)))
        .unwrap_or_default();
    lines.push(format!(
        "  事件 {} / 录制 {}ms{}",
        summary.get("events").map(js_string).unwrap_or_default(),
        summary.get("durationMs").map(js_string).unwrap_or_default(),
        span_suffix
    ));
    let categories = summary
        .get("categories")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    if !categories.is_empty() {
        lines.push(format!(
            "  类别：{}",
            categories
                .iter()
                .take(5)
                .map(|item| format!(
                    "{}×{}",
                    item.get("key").map(js_string).unwrap_or_default(),
                    item.get("count").map(js_string).unwrap_or_default()
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    let top_names = summary
        .get("topNames")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    if !top_names.is_empty() {
        lines.push(format!(
            "  热点：{}",
            top_names
                .iter()
                .take(5)
                .map(|item| format!(
                    "{}×{}",
                    item.get("key").map(js_string).unwrap_or_default(),
                    item.get("count").map(js_string).unwrap_or_default()
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    let findings = summary
        .get("findings")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_findings(&mut lines, findings, 6);
    let next_steps = summary
        .get("nextSteps")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_next_steps(&mut lines, next_steps, 2);
    lines
}

/// `trace summary` text lines (the conclusion block after the counters).
pub fn format_trace_summary_lines(summary: &JsValue) -> Vec<String> {
    let report = summarize_trace_report(summary);
    let verdict = report.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "trace 结论：{}（{}）",
        verdict.get("label").map(js_string).unwrap_or_default(),
        verdict.get("severity").map(js_string).unwrap_or_default()
    )];
    if let Some(spans) = report.get("spans").filter(|value| value.is_object()) {
        lines.push(format!(
            "  span 摘要：{} spans / self {}ms / 进程 {} / 线程 {}",
            spans.get("total").map(js_string).unwrap_or_default(),
            spans.get("selfTotalMs").map(js_string).unwrap_or_default(),
            spans.get("processCount").map(js_string).unwrap_or_default(),
            spans.get("threadCount").map(js_string).unwrap_or_default()
        ));
        let top_phases = spans
            .get("topPhases")
            .and_then(JsValue::as_array)
            .unwrap_or(&[]);
        if !top_phases.is_empty() {
            lines.push(format!(
                "  阶段分布：{}",
                top_phases
                    .iter()
                    .map(|item| format!(
                        "{}×{}({}ms)",
                        item.get("label").map(js_string).unwrap_or_default(),
                        item.get("count").map(js_string).unwrap_or_default(),
                        item.get("selfMs").map(js_string).unwrap_or_default()
                    ))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        if let Some(path) = spans.get("criticalPath").filter(|value| value.is_object()) {
            let share = path.get("share").and_then(JsValue::as_f64).unwrap_or(0.0);
            lines.push(format!(
                "  关键路径：{}ms（{} spans，占比 {}%）",
                path.get("totalMs").map(js_string).unwrap_or_default(),
                path.get("spanCount").map(js_string).unwrap_or_default(),
                js_round(share * 100.0)
            ));
        }
    }
    if let Some(long_task_count) = report.get("longTaskCount").filter(|value| value.truthy()) {
        lines.push(format!(
            "  长任务：{} 个，最长 {}ms",
            js_string(long_task_count),
            report
                .get("longestTaskMs")
                .map(js_string)
                .unwrap_or_default()
        ));
    }
    let findings = report
        .get("findings")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_findings(&mut lines, findings, 6);
    let next_steps = report
        .get("nextSteps")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_next_steps(&mut lines, next_steps, 3);
    lines
}

/// `trace diff` text lines (the conclusion block after the diff counters).
pub fn format_trace_diff_lines(diff: &JsValue) -> Vec<String> {
    let report = summarize_trace_diff(diff);
    let verdict = report.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "差分结论：{}（{}）",
        verdict.get("label").map(js_string).unwrap_or_default(),
        verdict.get("severity").map(js_string).unwrap_or_default()
    )];
    let findings = report
        .get("findings")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_findings(&mut lines, findings, 6);
    let next_steps = report
        .get("nextSteps")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    push_next_steps(&mut lines, next_steps, 2);
    lines
}

fn signed_delta(value: f64) -> String {
    format!(
        "{}{}",
        if value >= 0.0 { "+" } else { "" },
        format_number(value)
    )
}

/// Full stdout lines of `bridge trace summary <trace.json>` (counters +
/// conclusion block), without the trailing newline.
pub fn trace_summary_output_text(summary: &JsValue) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "events={} duration={}ms longTasks={}",
        summary.get("events").map(js_string).unwrap_or_default(),
        summary.get("durationMs").map(js_string).unwrap_or_default(),
        summary
            .get("longTaskCount")
            .map(js_string)
            .unwrap_or_default()
    ));
    let top_names = summary
        .get("topNames")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    for item in top_names.iter().take(10) {
        lines.push(format!(
            "  {} ×{}",
            item.get("key").map(js_string).unwrap_or_default(),
            item.get("count").map(js_string).unwrap_or_default()
        ));
    }
    if let Some(spans) = summary.get("spanSummary").filter(|value| value.is_object()) {
        lines.push(format!(
            "span={} roots={} unfinished={} truncated={} self={}ms",
            spans.get("spans").map(js_string).unwrap_or_default(),
            spans.get("roots").map(js_string).unwrap_or_default(),
            spans.get("unfinished").map(js_string).unwrap_or_default(),
            spans.get("truncated").map(js_string).unwrap_or_default(),
            spans.get("selfTotalMs").map(js_string).unwrap_or_default()
        ));
        if let Some(path) = spans.get("criticalPath").filter(|value| value.is_object()) {
            lines.push(format!(
                "关键路径={}ms（{} spans，{}）",
                path.get("totalMs").map(js_string).unwrap_or_default(),
                path.get("spanCount").map(js_string).unwrap_or_default(),
                path.get("metric")
                    .filter(|value| value.truthy())
                    .map(js_string)
                    .unwrap_or_else(|| "self".to_string())
            ));
        }
        let frames = spans
            .get("frames")
            .and_then(JsValue::as_array)
            .unwrap_or(&[]);
        for frame in frames.iter().take(5) {
            lines.push(format!(
                "  frame {}：{} spans / {}ms",
                frame.get("key").map(js_string).unwrap_or_default(),
                frame.get("count").map(js_string).unwrap_or_default(),
                frame.get("selfMs").map(js_string).unwrap_or_default()
            ));
        }
        let top_spans = spans
            .get("topSpans")
            .and_then(JsValue::as_array)
            .unwrap_or(&[]);
        for span in top_spans.iter().take(5) {
            lines.push(format!(
                "  {} {}ms（self {}ms）",
                span.get("name").map(js_string).unwrap_or_default(),
                span.get("durMs").map(js_string).unwrap_or_default(),
                span.get("selfMs").map(js_string).unwrap_or_default()
            ));
        }
    }
    lines.extend(format_trace_summary_lines(summary));
    lines
}

/// Full stdout lines of `bridge trace diff <base> <head>`.
pub fn trace_diff_output_text(diff: &JsValue) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let events = diff.get("events").cloned().unwrap_or(JsValue::Null);
    let duration = diff.get("durationMs").cloned().unwrap_or(JsValue::Null);
    let long_tasks = diff.get("longTaskCount").cloned().unwrap_or(JsValue::Null);
    let event_delta = events.get("delta").and_then(JsValue::as_f64).unwrap_or(0.0);
    lines.push(format!(
        "events {} → {}（{}）",
        events.get("base").map(js_string).unwrap_or_default(),
        events.get("head").map(js_string).unwrap_or_default(),
        signed_delta(event_delta)
    ));
    lines.push(format!(
        "duration {}ms → {}ms",
        duration.get("base").map(js_string).unwrap_or_default(),
        duration.get("head").map(js_string).unwrap_or_default()
    ));
    lines.push(format!(
        "longTasks {} → {}",
        long_tasks.get("base").map(js_string).unwrap_or_default(),
        long_tasks.get("head").map(js_string).unwrap_or_default()
    ));
    let changes = diff
        .get("topChanges")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    for change in changes {
        lines.push(format!(
            "  {} {} → {}",
            change.get("key").map(js_string).unwrap_or_default(),
            change.get("base").map(js_string).unwrap_or_default(),
            change.get("head").map(js_string).unwrap_or_default()
        ));
    }
    if let Some(path) = diff.get("criticalPath").filter(|value| value.is_object()) {
        lines.push(format!(
            "关键路径 {}ms → {}ms（{}ms）",
            path.get("base").map(js_string).unwrap_or_default(),
            path.get("head").map(js_string).unwrap_or_default(),
            signed_delta(path.get("delta").and_then(JsValue::as_f64).unwrap_or(0.0))
        ));
        lines.push(format!(
            "  路径 span {} → {}",
            path.get("baseSpans").map(js_string).unwrap_or_default(),
            path.get("headSpans").map(js_string).unwrap_or_default()
        ));
    }
    if let Some(span_count) = diff.get("spanCount").filter(|value| value.is_object()) {
        lines.push(format!(
            "span {} → {}",
            span_count.get("base").map(js_string).unwrap_or_default(),
            span_count.get("head").map(js_string).unwrap_or_default()
        ));
    }
    lines.extend(format_trace_diff_lines(diff));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_picks_highest_severity() {
        let findings = vec![
            finding("a", SEVERITY_NOTICE, "n", None),
            finding("b", SEVERITY_WARN, "w", Some("detail".to_string())),
            finding("c", SEVERITY_NOTICE, "n2", None),
        ];
        let verdict = verdict_of(&findings);
        assert_eq!(verdict.get("code").and_then(JsValue::as_str), Some("b"));
        assert_eq!(verdict.get("label").and_then(JsValue::as_str), Some("w"));
        let empty = verdict_of(&[]);
        assert_eq!(empty.get("severity").and_then(JsValue::as_str), Some("ok"));
    }

    #[test]
    fn status_summary_elapsed_and_findings() {
        let result = JsValue::from_json(&serde_json::json!({
            "tracing": true, "tabId": 8, "events": 0, "startedAt": 1000, "categories": 5
        }));
        let summary = summarize_trace_status(&result, 1500.0);
        assert_eq!(
            summary.get("elapsedMs").and_then(JsValue::as_f64),
            Some(500.0)
        );
        assert_eq!(
            summary.get("categories").and_then(JsValue::as_str),
            Some("5")
        );
        let findings = summary.get("findings").and_then(JsValue::as_array).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].get("code").and_then(JsValue::as_str),
            Some("no-events-yet")
        );
        let lines = format_trace_status_lines(&result, 1500.0);
        assert!(lines[0].starts_with("trace 摘要："));
        assert!(lines[1].contains("录制中：0 事件，已录 500ms，类别 5"));
    }

    #[test]
    fn stop_summary_findings() {
        let result = JsValue::from_json(&serde_json::json!({
            "tabId": 8,
            "events": 4,
            "durationMs": 200,
            "trace": "",
            "summary": {
                "events": 4,
                "spanMs": 300,
                "categories": [{"category": "devtools.timeline", "count": 3}, {"category": "blink", "count": 1}],
                "topNames": [{"name": "Task", "count": 3}, {"name": "Paint", "count": 1}]
            }
        }));
        let summary = summarize_trace_stop(&result);
        let findings = summary.get("findings").and_then(JsValue::as_array).unwrap();
        let codes: Vec<&str> = findings
            .iter()
            .filter_map(|item| item.get("code").and_then(JsValue::as_str))
            .collect();
        assert_eq!(codes, vec!["event-skew", "trace-empty-payload"]);
        let lines = format_trace_stop_lines(&result);
        assert!(lines
            .iter()
            .any(|line| line == "  事件 4 / 录制 200ms / 跨度 300ms"));
        assert!(lines
            .iter()
            .any(|line| line == "  类别：devtools.timeline×3 blink×1"));
    }
}
