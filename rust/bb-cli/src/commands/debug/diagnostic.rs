//! Conclusion summaries and human-readable lines for `debug` (port of the
//! debug half of `cli/lib/diagnostic-summary.mjs`): coverage, journal,
//! correlation, stop/status, analyze, evidence, archive and performance.

use bb_trace::js::{format_number, js_number, js_string, JsValue};

use super::util::{array_of, count, count_of, js_entries, list_of, map_object, object, s, text_or};

const SEVERITY_OK: &str = "ok";
const SEVERITY_NOTICE: &str = "notice";
const SEVERITY_WARN: &str = "warn";

fn finding(
    code: &str,
    severity: &str,
    label: impl Into<String>,
    detail: Option<String>,
) -> JsValue {
    let mut item = object(vec![
        ("code", s(code)),
        ("severity", s(severity)),
        ("label", s(label.into())),
    ]);
    if let Some(detail) = detail.filter(|text| !text.is_empty()) {
        item.insert("detail", s(detail));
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
        return object(vec![
            ("code", s("ok")),
            ("severity", s(SEVERITY_OK)),
            ("label", s("无异常")),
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
    object(vec![
        ("code", best.get("code").cloned().unwrap_or_else(|| s("ok"))),
        (
            "severity",
            best.get("severity")
                .cloned()
                .unwrap_or_else(|| s(SEVERITY_OK)),
        ),
        ("label", best.get("label").cloned().unwrap_or_else(|| s(""))),
    ])
}

// ---------------------------------------------------------------------------
// Gap classification (extension/src/lib/debug-coverage.js)
// ---------------------------------------------------------------------------

/// `classifyGapReason(reason)`.
pub fn classify_gap_reason(reason: &str) -> &'static str {
    match reason {
        "not-subscribed"
        | "bodies-not-enabled"
        | "console-not-hooked"
        | "frames-not-observed"
        | "tracing-not-started"
        | "screenshots-not-observed"
        | "websockets-not-observed"
        | "journal-not-attached" => "not-subscribed",
        "limit" | "buffer-limit" | "max-requests" | "max-console" | "max-bytes" | "truncated" => {
            "limit"
        }
        "dropped" | "evicted" | "buffer-overflow" | "ring-limit" => "dropped",
        "failed" | "request-failed" | "collect-failed" => "failed",
        "pending" | "still-open" | "no-data" | "incomplete" => "incomplete",
        "unsupported" => "unsupported",
        _ => "unsupported",
    }
}

fn gap_category_label(category: &str) -> &'static str {
    match category {
        "not-subscribed" => "未订阅（采集阶段没开）",
        "limit" => "超限截断（条数/字节上限）",
        "dropped" => "环形缓冲丢弃（被挤出）",
        "failed" => "采集失败",
        "incomplete" => "未完成（请求仍 pending 等）",
        "unsupported" => "不支持（能力缺失）",
        _ => "",
    }
}

/// `gapCountsByCategory(gaps)`.
fn gap_counts_by_category(gaps: &[JsValue]) -> JsValue {
    let mut counts: Vec<(String, JsValue)> = Vec::new();
    for gap in gaps {
        if !gap.truthy() {
            continue;
        }
        let category = match gap.get("category").filter(|value| value.truthy()) {
            Some(value) => js_string(value),
            None => {
                let reason = gap.get("reason").map(js_string).unwrap_or_default();
                classify_gap_reason(&reason).to_string()
            }
        };
        if let Some((_, value)) = counts.iter_mut().find(|(key, _)| *key == category) {
            if let JsValue::Number(number) = value {
                *number += 1.0;
            }
        } else {
            counts.push((category, JsValue::Number(1.0)));
        }
    }
    map_object(counts)
}

// ---------------------------------------------------------------------------
// Debug summaries
// ---------------------------------------------------------------------------

/// `summarizeDebugCoverage(result)`.
pub fn summarize_debug_coverage(result: &JsValue) -> JsValue {
    let source = if result.is_object() {
        result
    } else {
        &JsValue::Undefined
    };
    let coverage = source
        .get("coverage")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let gaps = array_of(source.get("gaps"));
    let categories = gap_counts_by_category(&gaps);
    let phases = coverage
        .get("phases")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let phase_keys: Vec<String> = js_entries(&phases)
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    let observed: Vec<String> = phase_keys
        .iter()
        .filter(|key| {
            phases
                .get(key)
                .and_then(|value| value.get("observed"))
                .map(|value| matches!(value, JsValue::Bool(true)))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    let subscribed: Vec<String> = phase_keys
        .iter()
        .filter(|key| {
            phases
                .get(key)
                .and_then(|value| value.get("subscribed"))
                .map(|value| matches!(value, JsValue::Bool(true)))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    let score = coverage
        .get("score")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or(JsValue::Null);
    let complete = matches!(source.get("complete"), Some(JsValue::Bool(true)))
        || matches!(coverage.get("complete"), Some(JsValue::Bool(true)));
    let coverage_counts = coverage
        .get("counts")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let requests_count = if coverage_counts
        .get("requests")
        .is_some_and(JsValue::is_object)
    {
        count(
            coverage_counts
                .get("requests")
                .and_then(|value| value.get("observed")),
        )
    } else {
        0.0
    };
    let console_count = if coverage_counts
        .get("console")
        .is_some_and(JsValue::is_object)
    {
        count(
            coverage_counts
                .get("console")
                .and_then(|value| value.get("observed")),
        )
    } else {
        0.0
    };
    let count_requests = if source.get("requests").is_some_and(JsValue::is_object) {
        count(source.get("requests").and_then(|value| value.get("total")))
    } else if requests_count != 0.0 {
        requests_count
    } else {
        count_of(source.get("requests"))
    };
    let count_console = if source.get("console").is_some_and(JsValue::is_object) {
        count(source.get("console").and_then(|value| value.get("total")))
    } else if console_count != 0.0 {
        console_count
    } else {
        count_of(source.get("console"))
    };
    let category_labels: Vec<JsValue> = js_entries(&categories)
        .into_iter()
        .map(|(category, value)| {
            let label = gap_category_label(&category);
            object(vec![
                ("category", s(category.clone())),
                (
                    "label",
                    s(if label.is_empty() {
                        category
                    } else {
                        label.to_string()
                    }),
                ),
                ("count", value),
            ])
        })
        .collect();
    object(vec![
        ("complete", JsValue::Bool(complete)),
        ("gaps", JsValue::Number(gaps.len() as f64)),
        ("categories", categories),
        ("categoryLabels", JsValue::Array(category_labels)),
        ("score", score),
        (
            "phases",
            object(vec![
                ("total", JsValue::Number(phase_keys.len() as f64)),
                (
                    "observed",
                    JsValue::Array(observed.into_iter().map(JsValue::String).collect()),
                ),
                (
                    "subscribed",
                    JsValue::Array(subscribed.into_iter().map(JsValue::String).collect()),
                ),
            ]),
        ),
        (
            "counts",
            object(vec![
                ("requests", JsValue::Number(count_requests)),
                ("console", JsValue::Number(count_console)),
                ("pinned", JsValue::Number(count(source.get("pinned")))),
            ]),
        ),
        (
            "bufferTruncated",
            JsValue::Bool(matches!(
                source.get("bufferTruncated"),
                Some(JsValue::Bool(true))
            )),
        ),
    ])
}

/// `summarizeDebugJournal(journal)`.
pub fn summarize_debug_journal(journal: &JsValue) -> JsValue {
    let source = if journal.is_object() {
        journal
    } else {
        &JsValue::Undefined
    };
    let events = array_of(source.get("events"));
    let explicit_counts = source.get("counts").filter(|value| value.is_object());
    let by_type = source
        .get("byType")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let counts = match explicit_counts {
        Some(explicit) => object(vec![
            ("total", JsValue::Number(count(explicit.get("total")))),
            ("debug", JsValue::Number(count(explicit.get("debug")))),
            (
                "operation",
                JsValue::Number(count(explicit.get("operation"))),
            ),
            ("request", JsValue::Number(count(explicit.get("request")))),
            ("console", JsValue::Number(count(explicit.get("console")))),
        ]),
        None => {
            let total_raw = count(source.get("count"));
            let total = if total_raw != 0.0 {
                total_raw
            } else {
                events.len() as f64
            };
            let request = count(by_type.get("request"));
            let console_entries = count(by_type.get("console"));
            let operation = count(by_type.get("operation"));
            let debug = (total - request - console_entries - operation).max(0.0);
            object(vec![
                ("total", JsValue::Number(total)),
                ("debug", JsValue::Number(debug)),
                ("operation", JsValue::Number(operation)),
                ("request", JsValue::Number(request)),
                ("console", JsValue::Number(console_entries)),
            ])
        }
    };
    let times: Vec<f64> = events
        .iter()
        .map(|event| js_number(event.get("at").unwrap_or(&JsValue::Undefined)))
        .filter(|at| at.is_finite() && *at > 0.0)
        .collect();
    let time_range = source.get("timeRange").filter(|value| value.is_object());
    let from = time_range
        .map(|range| js_number(range.get("from").unwrap_or(&JsValue::Undefined)))
        .filter(|value| value.is_finite() && *value > 0.0)
        .or_else(|| times.iter().cloned().reduce(f64::min));
    let to = time_range
        .map(|range| js_number(range.get("to").unwrap_or(&JsValue::Undefined)))
        .filter(|value| value.is_finite() && *value > 0.0)
        .or_else(|| times.iter().cloned().reduce(f64::max));
    let evictions = match source.get("evictions") {
        None => 0.0,
        Some(value) if value.is_object() => count(value.get("total")),
        Some(value) => count(Some(value)),
    };
    let bytes = match source.get("bytes") {
        None => JsValue::Null,
        Some(value) => JsValue::Number(count(Some(value))),
    };
    let seq = match source.get("seq") {
        None => JsValue::Null,
        Some(value) => JsValue::Number(js_number(value)),
    };
    let span_ms = match (from, to) {
        (Some(from), Some(to)) => JsValue::Number((to - from).max(0.0)),
        _ => JsValue::Null,
    };
    object(vec![
        (
            "total",
            counts.get("total").cloned().unwrap_or(JsValue::Null),
        ),
        ("counts", counts),
        (
            "truncated",
            JsValue::Bool(matches!(source.get("truncated"), Some(JsValue::Bool(true)))),
        ),
        ("evictions", JsValue::Number(evictions)),
        ("spanMs", span_ms),
        ("from", from.map(JsValue::Number).unwrap_or(JsValue::Null)),
        ("to", to.map(JsValue::Number).unwrap_or(JsValue::Null)),
        ("bytes", bytes),
        ("seq", seq),
    ])
}

/// `summarizeDebugCorrelation(correlation)`.
pub fn summarize_debug_correlation(correlation: &JsValue) -> JsValue {
    let source = if correlation.is_object() {
        correlation
    } else {
        &JsValue::Undefined
    };
    let by_method = source
        .get("byMethod")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let by_status = source
        .get("byStatus")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let slowest: Vec<JsValue> = list_of(source.get("slowest"))
        .iter()
        .take(3)
        .cloned()
        .collect();
    object(vec![
        (
            "timeAligned",
            JsValue::Bool(matches!(
                source.get("timeAligned"),
                Some(JsValue::Bool(true))
            )),
        ),
        ("requests", JsValue::Number(count(source.get("requests")))),
        ("linked", JsValue::Number(count(source.get("linked")))),
        ("unlinked", JsValue::Number(count(source.get("unlinked")))),
        (
            "traceEvents",
            JsValue::Number(count(source.get("traceEvents"))),
        ),
        (
            "orphanTraceEvents",
            JsValue::Number(count(source.get("orphanTraceEvents"))),
        ),
        (
            "screenshots",
            JsValue::Number(count(source.get("screenshots"))),
        ),
        (
            "linkedScreenshots",
            JsValue::Number(count(source.get("linkedScreenshots"))),
        ),
        (
            "journalEvents",
            JsValue::Number(count(source.get("journalEvents"))),
        ),
        ("byMethod", by_method),
        ("byStatus", by_status),
        ("slowest", JsValue::Array(slowest)),
    ])
}

/// `summarizeDebugJournalExport(journalExport)`.
pub fn summarize_debug_journal_export(journal_export: &JsValue) -> JsValue {
    let source = if journal_export.is_object() {
        journal_export
    } else {
        &JsValue::Undefined
    };
    object(vec![
        ("events", JsValue::Number(count(source.get("events")))),
        ("requests", JsValue::Number(count(source.get("requests")))),
        ("gaps", JsValue::Number(count(source.get("gaps")))),
        (
            "bytes",
            match source.get("bytes") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => JsValue::Number(count(Some(value))),
            },
        ),
        (
            "verified",
            JsValue::Bool(matches!(source.get("verified"), Some(JsValue::Bool(true)))),
        ),
        (
            "verifyReason",
            match source.get("verifyReason") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
        (
            "digest",
            match source.get("digest") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
    ])
}

fn coverage_findings(coverage: &JsValue) -> Vec<JsValue> {
    let mut findings: Vec<JsValue> = Vec::new();
    if count(coverage.get("gaps")) == 0.0 {
        return findings;
    }
    for entry in array_of(coverage.get("categoryLabels")) {
        let category = text_or(entry.get("category"), "");
        let severity = if category == "not-subscribed" || category == "unsupported" {
            SEVERITY_NOTICE
        } else {
            SEVERITY_WARN
        };
        findings.push(finding(
            &format!("coverage-gap-{category}"),
            severity,
            format!(
                "采集缺口：{} ×{}",
                text_or(entry.get("label"), ""),
                js_string(entry.get("count").unwrap_or(&JsValue::Null))
            ),
            None,
        ));
    }
    findings
}

/// `summarizeDebugStop(result)`.
pub fn summarize_debug_stop(result: &JsValue) -> JsValue {
    let source = if result.is_object() {
        result
    } else {
        &JsValue::Undefined
    };
    let coverage = summarize_debug_coverage(source);
    let correlation =
        summarize_debug_correlation(source.get("correlation").unwrap_or(&JsValue::Undefined));
    let journal_export =
        summarize_debug_journal_export(source.get("journalExport").unwrap_or(&JsValue::Undefined));
    let record = source
        .get("record")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let journal_source = source
        .get("journalSummary")
        .filter(|value| value.truthy())
        .or_else(|| record.get("journalSummary").filter(|value| value.truthy()))
        .or_else(|| record.get("journal").filter(|value| value.truthy()))
        .cloned()
        .unwrap_or(JsValue::Undefined);
    let journal = summarize_debug_journal(&journal_source);
    let requests_first = count_of(source.get("requests"));
    let requests = if requests_first != 0.0 {
        requests_first
    } else {
        count(record.get("requests"))
    };
    let console_first = count_of(source.get("console"));
    let console_entries = if console_first != 0.0 {
        console_first
    } else {
        count(record.get("console"))
    };
    let mut findings = coverage_findings(&coverage);
    if requests == 0.0 && console_entries == 0.0 {
        findings.push(finding(
            "empty-capture",
            SEVERITY_NOTICE,
            "本次采集没有请求/控制台记录",
            None,
        ));
    }
    if count(correlation.get("requests")) > 0.0 && count(correlation.get("linked")) == 0.0 {
        findings.push(finding(
            "correlation-unlinked",
            SEVERITY_NOTICE,
            "请求没有关联上 trace/截图/journal 事件",
            None,
        ));
    }
    if count(journal_export.get("events")) > 0.0
        && !matches!(journal_export.get("verified"), Some(JsValue::Bool(true)))
    {
        let reason = text_or(journal_export.get("verifyReason"), "unknown");
        findings.push(finding(
            "journal-export-unverified",
            SEVERITY_WARN,
            format!("journal 导出未通过校验（{reason}）"),
            None,
        ));
    }
    if count(journal.get("evictions")) > 0.0 {
        findings.push(finding(
            "journal-evicted",
            SEVERITY_WARN,
            format!(
                "journal 环形缓冲丢弃 {} 条事件",
                js_string(journal.get("evictions").unwrap_or(&JsValue::Null))
            ),
            None,
        ));
    }
    let verdict = verdict_of(&findings);
    let mut next_steps: Vec<String> = Vec::new();
    if count(coverage.get("gaps")) > 0.0 {
        next_steps.push("bridge debug coverage：查看缺口根因（--json 见 gaps）".to_string());
    }
    next_steps.push("bridge debug journal --merged：按时间线核对请求/操作/事件".to_string());
    if requests > 0.0 || console_entries > 0.0 {
        next_steps.push("bridge debug archive --output debug.json：归档为可校验证据".to_string());
    }
    next_steps.push("bridge debug analyze：按状态/分类/慢请求得出结论".to_string());
    next_steps.truncate(4);
    object(vec![
        (
            "id",
            match source.get("id") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
        ("requests", JsValue::Number(requests)),
        ("console", JsValue::Number(console_entries)),
        ("coverage", coverage),
        ("correlation", correlation),
        ("journal", journal),
        ("journalExport", journal_export),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        (
            "nextSteps",
            JsValue::Array(next_steps.into_iter().map(JsValue::String).collect()),
        ),
    ])
}

/// `summarizeDebugStatus(result)` (capture in progress).
pub fn summarize_debug_status(result: &JsValue) -> JsValue {
    let source = if result.is_object() {
        result
    } else {
        &JsValue::Undefined
    };
    let coverage = summarize_debug_coverage(source);
    let requests = array_of(source.get("requests"));
    let console_entries = array_of(source.get("console"));
    let correlation =
        summarize_debug_correlation(source.get("correlation").unwrap_or(&JsValue::Undefined));
    let journal_source = source
        .get("journalSummary")
        .filter(|value| value.truthy())
        .or_else(|| source.get("journal").filter(|value| value.truthy()))
        .cloned()
        .unwrap_or(JsValue::Undefined);
    let journal = summarize_debug_journal(&journal_source);
    let started_at = match source.get("startedAt") {
        None | Some(JsValue::Null) => JsValue::Null,
        Some(value) => JsValue::Number(js_number(value)),
    };
    let mut findings = coverage_findings(&coverage);
    if requests.is_empty() && console_entries.is_empty() {
        findings.push(finding(
            "empty-capture",
            SEVERITY_NOTICE,
            "采集中但还没有请求/控制台记录",
            None,
        ));
    }
    if count(journal.get("total")) == 0.0 {
        findings.push(finding(
            "journal-empty",
            SEVERITY_NOTICE,
            "journal 还没有事件（start/pin/rule 等动作会留痕）",
            None,
        ));
    }
    let slowest: Vec<JsValue> = if !array_of(source.get("timeline")).is_empty() {
        Vec::new()
    } else {
        array_of(correlation.get("slowest"))
    };
    let verdict = verdict_of(&findings);
    let mut next_steps: Vec<String> = vec![
        "bridge debug stop：结束采集并生成 coverage/journal 证据".to_string(),
        "bridge debug requests --filter <子串>：只看关心的请求".to_string(),
    ];
    if count(coverage.get("gaps")) > 0.0 {
        next_steps.insert(0, "bridge debug coverage：确认缺口是否影响结论".to_string());
    }
    next_steps.truncate(3);
    object(vec![
        (
            "active",
            JsValue::Bool(matches!(source.get("active"), Some(JsValue::Bool(true)))),
        ),
        (
            "tabId",
            match source.get("tabId") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => JsValue::Number(js_number(value)),
            },
        ),
        ("url", s(text_or(source.get("url"), ""))),
        ("title", s(text_or(source.get("title"), ""))),
        ("startedAt", started_at),
        ("requests", JsValue::Number(requests.len() as f64)),
        ("console", JsValue::Number(console_entries.len() as f64)),
        (
            "websockets",
            JsValue::Number(count_of(source.get("websockets"))),
        ),
        ("frames", JsValue::Number(count_of(source.get("frames")))),
        (
            "screenshots",
            JsValue::Number(count_of(source.get("screenshots"))),
        ),
        ("journal", journal),
        ("coverage", coverage),
        ("correlation", correlation),
        ("slowest", JsValue::Array(slowest)),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        (
            "nextSteps",
            JsValue::Array(next_steps.into_iter().map(JsValue::String).collect()),
        ),
    ])
}

/// `summarizeDebugHistory(history)`.
pub fn summarize_debug_history(history: &[JsValue]) -> JsValue {
    let latest = history.first().filter(|value| value.is_object());
    let latest_value = match latest {
        Some(latest) => object(vec![
            ("id", s(text_or(latest.get("id"), ""))),
            ("name", s(text_or(latest.get("name"), ""))),
            ("requests", JsValue::Number(count(latest.get("requests")))),
            ("console", JsValue::Number(count(latest.get("console")))),
            (
                "startedAt",
                match latest.get("startedAt") {
                    None | Some(JsValue::Null) => JsValue::Null,
                    Some(value) => JsValue::Number(js_number(value)),
                },
            ),
        ]),
        None => JsValue::Null,
    };
    let next_steps: Vec<&str> = if history.is_empty() {
        vec!["bridge debug start：开始采集请求/控制台/页面变化"]
    } else {
        vec![
            "bridge debug start：开始新的采集",
            "bridge debug journal：查看最近一次采集的时间线",
        ]
    };
    object(vec![
        ("available", JsValue::Number(history.len() as f64)),
        ("latest", latest_value),
        (
            "nextSteps",
            JsValue::Array(next_steps.into_iter().map(|step| s(step)).collect()),
        ),
    ])
}

/// `summarizeDebugAnalyze(analysis)`.
pub fn summarize_debug_analyze(analysis: &JsValue) -> JsValue {
    let source = if analysis.is_object() {
        analysis
    } else {
        &JsValue::Undefined
    };
    let errors = array_of(source.get("errors"));
    let duplicates = array_of(source.get("duplicates"));
    let slow = array_of(source.get("slow"));
    let counts = source
        .get("counts")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let status = source
        .get("status")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let kinds = source
        .get("kinds")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let mut findings: Vec<JsValue> = Vec::new();
    if !errors.is_empty() {
        findings.push(finding(
            "http-errors",
            SEVERITY_WARN,
            format!("请求失败 {} 条（status=0/error）", errors.len()),
            None,
        ));
    }
    if !duplicates.is_empty() {
        findings.push(finding(
            "duplicate-urls",
            SEVERITY_NOTICE,
            format!(
                "重复 URL {} 组（最高 ×{}）",
                duplicates.len(),
                js_string(duplicates[0].get("count").unwrap_or(&JsValue::Undefined))
            ),
            None,
        ));
    }
    if !slow.is_empty() {
        findings.push(finding(
            "slow-requests",
            SEVERITY_NOTICE,
            format!("慢请求 {} 条（可用 --min-duration 调整阈值）", slow.len()),
            None,
        ));
    }
    let pending = count(status.get("pending"));
    if pending != 0.0 {
        findings.push(finding(
            "pending-requests",
            SEVERITY_NOTICE,
            format!("仍有 {pending} 条 pending 请求（采集尚未结束？）"),
            None,
        ));
    }
    if findings.is_empty() {
        findings.push(finding(
            "analysis-ok",
            SEVERITY_OK,
            "请求/控制台分布无明显异常",
            None,
        ));
    }
    let mut next_steps: Vec<String> = Vec::new();
    if !errors.is_empty() {
        next_steps.push("bridge debug request <id>：看失败请求的响应与 timing".to_string());
    }
    if !duplicates.is_empty() {
        next_steps.push("bridge debug duplicates --window-ms 1000：确认是否重复调用".to_string());
    }
    if !slow.is_empty() {
        next_steps.push("bridge debug aggregate --slow-ms 500：按接口聚合慢请求".to_string());
    }
    next_steps.push("bridge debug archive --output debug.json：保存本次证据".to_string());
    next_steps.truncate(4);
    let verdict = verdict_of(&findings);
    object(vec![
        (
            "counts",
            object(vec![
                ("requests", JsValue::Number(count(counts.get("requests")))),
                ("console", JsValue::Number(count(counts.get("console")))),
            ]),
        ),
        ("status", status),
        ("kinds", kinds),
        ("slow", JsValue::Number(slow.len() as f64)),
        ("errors", JsValue::Number(errors.len() as f64)),
        ("duplicates", JsValue::Number(duplicates.len() as f64)),
        (
            "groups",
            JsValue::Number(array_of(source.get("groups")).len() as f64),
        ),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        (
            "nextSteps",
            JsValue::Array(next_steps.into_iter().map(JsValue::String).collect()),
        ),
    ])
}

/// `summarizeDebugEvidence(evidence)`.
pub fn summarize_debug_evidence(evidence: &JsValue) -> JsValue {
    let source = if evidence.is_object() {
        evidence
    } else {
        &JsValue::Undefined
    };
    let counts = source
        .get("counts")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let integrity = source
        .get("integrity")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let operations = array_of(source.get("operations"));
    let mut findings: Vec<JsValue> = Vec::new();
    if count(counts.get("requests")) == 0.0 && count(counts.get("console")) == 0.0 {
        findings.push(finding(
            "evidence-empty",
            SEVERITY_WARN,
            "证据包里没有请求/控制台记录",
            None,
        ));
    }
    let unlinked = operations
        .iter()
        .filter(|operation| {
            !operation
                .get("requestIds")
                .is_some_and(|value| value.is_array())
                || operation
                    .get("requestIds")
                    .and_then(JsValue::as_array)
                    .is_some_and(|items| items.is_empty())
        })
        .count();
    if !operations.is_empty() && unlinked > 0 {
        findings.push(finding(
            "operations-unlinked",
            SEVERITY_NOTICE,
            format!("{} 个操作中 {} 个没关联到请求", operations.len(), unlinked),
            None,
        ));
    }
    let has_integrity = [
        "requestsSha256",
        "consoleSha256",
        "performanceSha256",
        "operationsSha256",
    ]
    .iter()
    .all(|key| {
        integrity
            .get(key)
            .and_then(JsValue::as_str)
            .is_some_and(|text| text.len() == 64)
    });
    if !has_integrity {
        findings.push(finding(
            "integrity-missing",
            SEVERITY_WARN,
            "证据包缺少完整 sha256 摘要",
            None,
        ));
    }
    let verdict = verdict_of(&findings);
    let mut integrity_out: Vec<(String, JsValue)> = Vec::new();
    for key in ["requestsSha256", "consoleSha256"] {
        let value = match integrity.get(key) {
            None | Some(JsValue::Null) => JsValue::Null,
            Some(value) => {
                let text = js_string(value);
                let units: Vec<u16> = text.encode_utf16().take(16).collect();
                s(String::from_utf16_lossy(&units))
            }
        };
        integrity_out.push((key.to_string(), value));
    }
    integrity_out.push(("complete".to_string(), JsValue::Bool(has_integrity)));
    object(vec![
        (
            "generatedAt",
            match source.get("generatedAt") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
        (
            "counts",
            object(vec![
                ("requests", JsValue::Number(count(counts.get("requests")))),
                ("console", JsValue::Number(count(counts.get("console")))),
                (
                    "operations",
                    JsValue::Number(count(counts.get("operations"))),
                ),
            ]),
        ),
        ("integrity", map_object(integrity_out)),
        (
            "path",
            match source.get("path") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        (
            "nextSteps",
            JsValue::Array(vec![
                s("bridge debug archive --output debug.json：补一份可索引归档"),
                s("--output <file>：确保证据包落盘后再分享"),
            ]),
        ),
    ])
}

/// `summarizeDebugArchive(archive)`.
pub fn summarize_debug_archive(archive: &JsValue) -> JsValue {
    let source = if archive.is_object() {
        archive
    } else {
        &JsValue::Undefined
    };
    let summary = source
        .get("summary")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let coverage = source
        .get("coverage")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let budget = coverage
        .get("budget")
        .filter(|value| value.is_object())
        .cloned();
    let kept = coverage
        .get("kept")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let dropped = coverage
        .get("dropped")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let gaps = array_of(source.get("gaps"));
    let mut findings: Vec<JsValue> = Vec::new();
    let dropped_requests = count(dropped.get("requests"));
    let dropped_console = count(dropped.get("console"));
    if dropped_requests != 0.0 || dropped_console != 0.0 {
        findings.push(finding(
            "archive-trimmed",
            SEVERITY_WARN,
            format!(
                "预算截断：请求 {} / 控制台 {} 条未进入归档",
                js_string(&JsValue::Number(dropped_requests)),
                js_string(&JsValue::Number(dropped_console))
            ),
            None,
        ));
    }
    for gap in &gaps {
        let category = match gap.get("category").filter(|value| value.truthy()) {
            Some(value) => js_string(value),
            None => {
                let reason = gap.get("reason").map(js_string).unwrap_or_default();
                classify_gap_reason(&reason).to_string()
            }
        };
        let label = match gap.get("kind").filter(|value| value.truthy()) {
            Some(value) => js_string(value),
            None => match gap.get("reason").filter(|value| value.truthy()) {
                Some(value) => js_string(value),
                None => "unknown".to_string(),
            },
        };
        findings.push(finding(
            &format!("archive-gap-{category}"),
            SEVERITY_NOTICE,
            format!("归档缺口：{label}"),
            None,
        ));
    }
    if count(summary.get("requests")) == 0.0 && count(summary.get("console")) == 0.0 {
        findings.push(finding(
            "archive-empty",
            SEVERITY_WARN,
            "归档里没有请求/控制台记录",
            None,
        ));
    }
    let verdict = verdict_of(&findings);
    object(vec![
        ("id", s(text_or(source.get("id"), ""))),
        (
            "createdAt",
            match source.get("createdAt") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
        (
            "expiresAt",
            match source.get("expiresAt") {
                None | Some(JsValue::Null) => JsValue::Null,
                Some(value) => s(js_string(value)),
            },
        ),
        ("requests", JsValue::Number(count(summary.get("requests")))),
        ("console", JsValue::Number(count(summary.get("console")))),
        ("journal", JsValue::Number(count(summary.get("journal")))),
        ("bytes", JsValue::Number(count(summary.get("bytes")))),
        (
            "complete",
            JsValue::Bool(matches!(
                coverage.get("complete"),
                Some(JsValue::Bool(true))
            )),
        ),
        ("budget", budget.unwrap_or(JsValue::Null)),
        (
            "kept",
            object(vec![
                ("requests", JsValue::Number(count(kept.get("requests")))),
                ("console", JsValue::Number(count(kept.get("console")))),
            ]),
        ),
        ("gaps", JsValue::Number(gaps.len() as f64)),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        (
            "nextSteps",
            JsValue::Array(vec![
                s("bridge debug archives --dir <dir>：确认归档索引与过期时间"),
                s("bridge debug query --dir <dir> --filter <子串>：跨归档检索"),
            ]),
        ),
    ])
}

/// `summarizeDebugJournalResult(journal)`.
pub fn summarize_debug_journal_result(journal: &JsValue) -> JsValue {
    let summary = summarize_debug_journal(journal);
    let mut findings: Vec<JsValue> = Vec::new();
    let total = count(summary.get("total"));
    if total == 0.0 {
        findings.push(finding(
            "journal-empty",
            SEVERITY_NOTICE,
            "没有 journal 记录",
            None,
        ));
    }
    if matches!(summary.get("truncated"), Some(JsValue::Bool(true))) {
        findings.push(finding(
            "journal-truncated",
            SEVERITY_NOTICE,
            "事件超过 --limit，已截断",
            None,
        ));
    }
    let evictions = count(summary.get("evictions"));
    if evictions > 0.0 {
        findings.push(finding(
            "journal-evicted",
            SEVERITY_WARN,
            format!(
                "journal 丢弃 {} 条事件",
                js_string(&JsValue::Number(evictions))
            ),
            None,
        ));
    }
    if let Some(JsValue::Number(span)) = summary.get("spanMs") {
        if *span > 0.0 {
            findings.push(finding(
                "journal-span",
                SEVERITY_OK,
                format!("时间跨度 {}ms", format_number(*span)),
                None,
            ));
        }
    }
    let verdict = verdict_of(&findings);
    let next_steps: Vec<JsValue> = if total > 0.0 {
        vec![
            s("bridge debug stop：结束采集并固化 journal"),
            s("bridge debug export --output <file>：导出完整调试数据"),
        ]
    } else {
        vec![s("bridge debug start：先开始采集")]
    };
    let mut out = summary;
    out.insert("findings", JsValue::Array(findings));
    out.insert("verdict", verdict);
    out.insert("nextSteps", JsValue::Array(next_steps));
    out
}

/// `summarizeDebugArchives(entries, stats)`.
pub fn summarize_debug_archives(entries: &[JsValue], stats: &JsValue) -> JsValue {
    let source = if stats.is_object() {
        stats
    } else {
        &JsValue::Undefined
    };
    let incomplete = entries
        .iter()
        .filter(|entry| !matches!(entry.get("complete"), Some(JsValue::Bool(true))))
        .count();
    let sum_entries = |key: &str| -> f64 {
        entries
            .iter()
            .map(|entry| count(entry.get(key)))
            .sum::<f64>()
    };
    let total_bytes = if count(source.get("bytes")) != 0.0 {
        count(source.get("bytes"))
    } else {
        sum_entries("bytes")
    };
    let total_requests = if count(source.get("requests")) != 0.0 {
        count(source.get("requests"))
    } else {
        sum_entries("requests")
    };
    let mut findings: Vec<JsValue> = Vec::new();
    if entries.is_empty() {
        findings.push(finding(
            "archives-empty",
            SEVERITY_NOTICE,
            "目录里没有有效归档",
            None,
        ));
    }
    if incomplete > 0 {
        findings.push(finding(
            "archives-incomplete",
            SEVERITY_NOTICE,
            format!("{incomplete} 份归档覆盖不完整（gaps/预算截断）"),
            None,
        ));
    }
    let verdict = verdict_of(&findings);
    let live_raw = count(source.get("live"));
    let live = if live_raw != 0.0 {
        live_raw
    } else {
        entries.len() as f64
    };
    let next_steps: Vec<JsValue> = if entries.is_empty() {
        vec![s(
            "bridge debug archive --output <dir>/debug.json：先生成一份归档",
        )]
    } else {
        vec![
            s("bridge debug query --dir <dir> --filter <子串>：跨归档检索请求"),
            s("bridge debug archives --dir <dir> --prune：清理过期归档"),
        ]
    };
    object(vec![
        ("total", JsValue::Number(entries.len() as f64)),
        ("live", JsValue::Number(live)),
        ("incomplete", JsValue::Number(incomplete as f64)),
        ("requests", JsValue::Number(total_requests)),
        ("bytes", JsValue::Number(total_bytes)),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        ("nextSteps", JsValue::Array(next_steps)),
    ])
}

/// `summarizePerformanceInsights(insights)`.
pub fn summarize_performance_insights(insights: &[JsValue]) -> JsValue {
    let warnings: Vec<&JsValue> = insights
        .iter()
        .filter(|item| text_or(item.get("level"), "") == "warn")
        .collect();
    let infos: Vec<&JsValue> = insights
        .iter()
        .filter(|item| text_or(item.get("level"), "") == "info")
        .collect();
    let codes: Vec<String> = warnings
        .iter()
        .chain(infos.iter())
        .map(|item| text_or(item.get("code"), ""))
        .collect();
    let findings: Vec<JsValue> = insights
        .iter()
        .map(|item| {
            let level = text_or(item.get("level"), "");
            let severity = if level == "warn" {
                SEVERITY_WARN
            } else if level == "info" {
                SEVERITY_NOTICE
            } else {
                SEVERITY_OK
            };
            let code = text_or(item.get("code"), "unknown");
            finding(
                &format!("perf-{code}"),
                severity,
                {
                    let message = text_or(item.get("message"), "");
                    if message.is_empty() {
                        text_or(item.get("code"), "")
                    } else {
                        message
                    }
                },
                None,
            )
        })
        .collect();
    let mut next_steps: Vec<String> = Vec::new();
    if codes.iter().any(|code| code == "LONG_TASK") {
        next_steps
            .push("bridge trace start → 复现 → trace stop：看长任务落在哪个 span".to_string());
    }
    if codes
        .iter()
        .any(|code| matches!(code.as_str(), "LCP" | "DCL" | "LOAD"))
    {
        next_steps.push("bridge debug aggregate --slow-ms 500：找出拖慢首屏的接口".to_string());
    }
    if codes
        .iter()
        .any(|code| matches!(code.as_str(), "BYTES" | "REQUESTS"))
    {
        next_steps.push("bridge network list：核对资源体积/请求数".to_string());
    }
    next_steps.push("bridge debug performance --json：把原始指标交给调用方".to_string());
    next_steps.truncate(3);
    let verdict = verdict_of(&findings);
    object(vec![
        ("warnings", JsValue::Number(warnings.len() as f64)),
        ("infos", JsValue::Number(infos.len() as f64)),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
        (
            "nextSteps",
            JsValue::Array(next_steps.into_iter().map(JsValue::String).collect()),
        ),
    ])
}

/// `summarizeDebugRequests(allRequests, filtered, flags)`.
pub fn summarize_debug_requests(
    all_requests: &[JsValue],
    filtered: &[JsValue],
    limit: Option<f64>,
    offset: Option<f64>,
) -> JsValue {
    let all = all_requests;
    let shown = filtered;
    let count_number = |value: f64| -> f64 {
        if value.is_finite() && value >= 0.0 {
            value.floor()
        } else {
            0.0
        }
    };
    let limit_value = limit.map(count_number).unwrap_or(0.0);
    let offset_value = offset.map(count_number).unwrap_or(0.0);
    let mut by_status: Vec<(String, JsValue)> = Vec::new();
    let mut by_method: Vec<(String, JsValue)> = Vec::new();
    for entry in shown {
        if !entry.is_object() {
            continue;
        }
        let status = match entry.get("status") {
            None | Some(JsValue::Null) | Some(JsValue::Undefined) => "pending".to_string(),
            Some(value) => js_string(value),
        };
        if let Some((_, value)) = by_status.iter_mut().find(|(key, _)| *key == status) {
            if let JsValue::Number(number) = value {
                *number += 1.0;
            }
        } else {
            by_status.push((status, JsValue::Number(1.0)));
        }
        let method = text_or(entry.get("method"), "UNKNOWN").to_ascii_uppercase();
        if let Some((_, value)) = by_method.iter_mut().find(|(key, _)| *key == method) {
            if let JsValue::Number(number) = value {
                *number += 1.0;
            }
        } else {
            by_method.push((method, JsValue::Number(1.0)));
        }
    }
    let truncated = (offset_value + shown.len() as f64) < all.len() as f64;
    let mut findings: Vec<JsValue> = Vec::new();
    if shown.is_empty() {
        findings.push(finding(
            "requests-empty",
            SEVERITY_NOTICE,
            "没有匹配的请求",
            None,
        ));
    }
    let pending = count(
        by_status
            .iter()
            .find(|(key, _)| key == "pending")
            .map(|(_, value)| value),
    );
    let failed: f64 = by_status
        .iter()
        .filter(|(key, _)| {
            key == &"0".to_string()
                || key
                    .parse::<f64>()
                    .map(|value| value >= 400.0)
                    .unwrap_or(false)
        })
        .map(|(_, value)| count(Some(value)))
        .sum();
    if pending != 0.0 {
        findings.push(finding(
            "requests-pending",
            SEVERITY_NOTICE,
            format!("{pending} 条请求仍 pending"),
            None,
        ));
    }
    if failed != 0.0 {
        findings.push(finding(
            "requests-failed",
            SEVERITY_WARN,
            format!("{failed} 条请求失败（status>=400/0）"),
            None,
        ));
    }
    let verdict = verdict_of(&findings);
    let next_steps: Vec<JsValue> = if shown.is_empty() {
        vec![s("去掉 --filter/--status 再试：bridge debug requests")]
    } else {
        vec![
            s("bridge debug request <id> --part all：看单条请求的请求/响应/headers/timing"),
            s("bridge debug aggregate：按接口聚合慢请求"),
        ]
    };
    object(vec![
        ("total", JsValue::Number(all.len() as f64)),
        ("matched", JsValue::Number(shown.len() as f64)),
        ("truncated", JsValue::Bool(truncated)),
        ("offset", JsValue::Number(offset_value)),
        (
            "limit",
            if limit_value != 0.0 {
                JsValue::Number(limit_value)
            } else {
                JsValue::Null
            },
        ),
        ("byStatus", map_object(by_status)),
        ("byMethod", map_object(by_method)),
        ("findings", JsValue::Array(findings)),
        ("verdict", verdict),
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
        let mut line = format!(
            "    - [{}] {}",
            text_or(finding.get("severity"), ""),
            text_or(finding.get("label"), "")
        );
        if let Some(detail) = finding.get("detail").filter(|value| value.truthy()) {
            line.push('：');
            line.push_str(&js_string(detail));
        }
        lines.push(line);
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

fn category_text(categories: &JsValue) -> String {
    js_entries(categories)
        .into_iter()
        .map(|(key, value)| format!("{key}×{}", js_string(&value)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn slice_utf16(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

fn coverage_line(summary: &JsValue) -> String {
    let complete = matches!(summary.get("complete"), Some(JsValue::Bool(true)));
    let gaps = js_string(summary.get("gaps").unwrap_or(&JsValue::Null));
    let categories = summary.get("categories").unwrap_or(&JsValue::Null);
    let mut line = if complete {
        "  覆盖：complete=true".to_string()
    } else {
        format!("  覆盖：complete=false，缺口 {gaps} 条")
    };
    let text = category_text(categories);
    if !text.is_empty() {
        line.push_str(&format!("（{text}）"));
    }
    line
}

/// `formatDebugStopLines(result)`.
pub fn format_debug_stop_lines(result: &JsValue) -> Vec<String> {
    let summary = summarize_debug_stop(result);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "采集摘要：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    let journal = summary.get("journal").cloned().unwrap_or(JsValue::Null);
    let correlation = summary.get("correlation").cloned().unwrap_or(JsValue::Null);
    let journal_export = summary
        .get("journalExport")
        .cloned()
        .unwrap_or(JsValue::Null);
    lines.push(format!(
        "  记录：请求 {} / 控制台 {} / journal {}{} / 关联 {}/{}",
        js_string(summary.get("requests").unwrap_or(&JsValue::Null)),
        js_string(summary.get("console").unwrap_or(&JsValue::Null)),
        js_string(journal.get("total").unwrap_or(&JsValue::Null)),
        if matches!(journal.get("truncated"), Some(JsValue::Bool(true))) {
            "（已截断）"
        } else {
            ""
        },
        js_string(correlation.get("linked").unwrap_or(&JsValue::Null)),
        js_string(correlation.get("requests").unwrap_or(&JsValue::Null)),
    ));
    let coverage = summary.get("coverage").cloned().unwrap_or(JsValue::Null);
    lines.push(coverage_line(&coverage));
    if count(journal_export.get("events")) != 0.0 {
        let verified = matches!(journal_export.get("verified"), Some(JsValue::Bool(true)));
        let detail = if verified {
            "通过".to_string()
        } else {
            format!(
                "未通过（{}）",
                text_or(journal_export.get("verifyReason"), "unknown")
            )
        };
        lines.push(format!(
            "  journal 导出：{} 事件 / 校验 {detail}",
            js_string(journal_export.get("events").unwrap_or(&JsValue::Null))
        ));
    }
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 4);
    lines
}

/// `formatDebugStatusLines(result)`.
pub fn format_debug_status_lines(result: &JsValue) -> Vec<String> {
    let summary = summarize_debug_status(result);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "采集摘要：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    lines.push(format!(
        "  规模：请求 {} / 控制台 {} / websocket {} / frame {} / 截图 {}",
        js_string(summary.get("requests").unwrap_or(&JsValue::Null)),
        js_string(summary.get("console").unwrap_or(&JsValue::Null)),
        js_string(summary.get("websockets").unwrap_or(&JsValue::Null)),
        js_string(summary.get("frames").unwrap_or(&JsValue::Null)),
        js_string(summary.get("screenshots").unwrap_or(&JsValue::Null)),
    ));
    let journal = summary.get("journal").cloned().unwrap_or(JsValue::Null);
    let counts = journal.get("counts").cloned().unwrap_or(JsValue::Null);
    lines.push(format!(
        "  journal：{} 条（debug={} operation={} request={} console={}）",
        js_string(journal.get("total").unwrap_or(&JsValue::Null)),
        js_string(counts.get("debug").unwrap_or(&JsValue::Null)),
        js_string(counts.get("operation").unwrap_or(&JsValue::Null)),
        js_string(counts.get("request").unwrap_or(&JsValue::Null)),
        js_string(counts.get("console").unwrap_or(&JsValue::Null)),
    ));
    let coverage = summary.get("coverage").cloned().unwrap_or(JsValue::Null);
    lines.push(coverage_line(&coverage));
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 3);
    lines
}

/// `formatDebugHistoryLines(history)`.
pub fn format_debug_history_lines(history: &[JsValue]) -> Vec<String> {
    let summary = summarize_debug_history(history);
    let mut lines = vec![format!(
        "历史摘要：{} 条",
        js_string(summary.get("available").unwrap_or(&JsValue::Null))
    )];
    if let Some(latest) = summary.get("latest").filter(|value| !value.is_nullish()) {
        let id = slice_utf16(&text_or(latest.get("id"), ""), 0, 8);
        let name = text_or(latest.get("name"), "");
        lines.push(format!(
            "  最近：{id}{}，请求 {} / 控制台 {}",
            if name.is_empty() {
                String::new()
            } else {
                format!("({name})")
            },
            js_string(latest.get("requests").unwrap_or(&JsValue::Null)),
            js_string(latest.get("console").unwrap_or(&JsValue::Null)),
        ));
    }
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 2);
    lines
}

/// `formatDebugCoverageLines(result)`.
pub fn format_debug_coverage_lines(result: &JsValue) -> Vec<String> {
    let summary = summarize_debug_coverage(result);
    let score = summary
        .get("score")
        .filter(|value| value.is_object())
        .and_then(|value| value.get("overall"))
        .filter(|value| !value.is_nullish())
        .map(js_string);
    let complete = matches!(summary.get("complete"), Some(JsValue::Bool(true)));
    let mut lines = vec![format!(
        "覆盖摘要：{}（缺口 {} 条）{}",
        if complete {
            "complete=true"
        } else {
            "complete=false"
        },
        js_string(summary.get("gaps").unwrap_or(&JsValue::Null)),
        match score {
            Some(score) => format!("，综合分 {score}"),
            None => String::new(),
        }
    )];
    let categories = summary.get("categories").cloned().unwrap_or(JsValue::Null);
    if key_count(&categories) > 0 {
        let labels: Vec<String> = array_of(summary.get("categoryLabels"))
            .iter()
            .map(|item| {
                format!(
                    "{}×{}",
                    text_or(item.get("label"), ""),
                    js_string(item.get("count").unwrap_or(&JsValue::Null))
                )
            })
            .collect();
        lines.push(format!("  缺口分类：{}", labels.join("；")));
    }
    let phases = summary.get("phases").cloned().unwrap_or(JsValue::Null);
    let total = js_string(phases.get("total").unwrap_or(&JsValue::Null));
    let observed = array_of(phases.get("observed")).len();
    let subscribed = array_of(phases.get("subscribed")).len();
    lines.push(format!(
        "  阶段：观测 {observed}/{total}，订阅 {subscribed}/{total}"
    ));
    let summary_findings = coverage_findings(&summary);
    push_findings(&mut lines, &summary_findings, 6);
    lines
}

fn key_count(value: &JsValue) -> usize {
    value.as_object().map(|entries| entries.len()).unwrap_or(0)
}

/// `formatDebugAnalyzeLines(analysis)`.
pub fn format_debug_analyze_lines(analysis: &JsValue) -> Vec<String> {
    let summary = summarize_debug_analyze(analysis);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "分析结论：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 4);
    lines
}

/// `formatDebugEvidenceLines(evidence)`.
pub fn format_debug_evidence_lines(evidence: &JsValue) -> Vec<String> {
    let summary = summarize_debug_evidence(evidence);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "证据摘要：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    let complete = summary
        .get("integrity")
        .and_then(|value| value.get("complete"))
        .is_some_and(JsValue::truthy);
    lines.push(format!(
        "  完整性：{}",
        if complete {
            "sha256 齐全"
        } else {
            "缺 sha256 摘要"
        }
    ));
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 2);
    lines
}

/// `formatDebugRequestsLines(summary)`.
pub fn format_debug_requests_lines(summary: &JsValue) -> Vec<String> {
    let mut lines = vec![format!(
        "请求摘要：匹配 {} / 共 {}{}{}",
        js_string(summary.get("matched").unwrap_or(&JsValue::Null)),
        js_string(summary.get("total").unwrap_or(&JsValue::Null)),
        if matches!(summary.get("truncated"), Some(JsValue::Bool(true))) {
            "（已截断）"
        } else {
            ""
        },
        match summary.get("limit").filter(|value| value.truthy()) {
            Some(limit) => format!("，limit={}", js_string(limit)),
            None => String::new(),
        }
    )];
    let by_status = summary.get("byStatus").cloned().unwrap_or(JsValue::Null);
    let status_text = js_entries(&by_status)
        .into_iter()
        .map(|(key, value)| format!("{key}×{}", js_string(&value)))
        .collect::<Vec<_>>()
        .join(" ");
    if !status_text.is_empty() {
        lines.push(format!("  状态：{status_text}"));
    }
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 2);
    lines
}

/// `formatDebugArchiveLines(archive)`.
pub fn format_debug_archive_lines(archive: &JsValue) -> Vec<String> {
    let summary = summarize_debug_archive(archive);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "归档摘要：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    lines.push(format!(
        "  规模：请求 {} / 控制台 {} / journal {} / {} 字节",
        js_string(summary.get("requests").unwrap_or(&JsValue::Null)),
        js_string(summary.get("console").unwrap_or(&JsValue::Null)),
        js_string(summary.get("journal").unwrap_or(&JsValue::Null)),
        js_string(summary.get("bytes").unwrap_or(&JsValue::Null)),
    ));
    if let Some(budget) = summary.get("budget").filter(|value| value.is_object()) {
        let kept = summary.get("kept").cloned().unwrap_or(JsValue::Null);
        lines.push(format!(
            "  预算：requests≤{} / console≤{} / bytes≤{}（kept 请求 {} / 控制台 {}）",
            js_string(budget.get("maxRequests").unwrap_or(&JsValue::Null)),
            js_string(budget.get("maxConsole").unwrap_or(&JsValue::Null)),
            js_string(budget.get("maxBytes").unwrap_or(&JsValue::Null)),
            js_string(kept.get("requests").unwrap_or(&JsValue::Null)),
            js_string(kept.get("console").unwrap_or(&JsValue::Null)),
        ));
    }
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 2);
    lines
}

/// `formatDebugJournalLines(journal)`.
pub fn format_debug_journal_lines(journal: &JsValue) -> Vec<String> {
    let summary = summarize_debug_journal_result(journal);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "journal 摘要：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    let counts = summary.get("counts").cloned().unwrap_or(JsValue::Null);
    lines.push(format!(
        "  事件 {}（debug={} operation={} request={} console={}）{}{}",
        js_string(summary.get("total").unwrap_or(&JsValue::Null)),
        js_string(counts.get("debug").unwrap_or(&JsValue::Null)),
        js_string(counts.get("operation").unwrap_or(&JsValue::Null)),
        js_string(counts.get("request").unwrap_or(&JsValue::Null)),
        js_string(counts.get("console").unwrap_or(&JsValue::Null)),
        match summary.get("spanMs") {
            Some(JsValue::Number(span)) => format!("，跨度 {}ms", format_number(*span)),
            _ => String::new(),
        },
        if matches!(summary.get("truncated"), Some(JsValue::Bool(true))) {
            "，已截断"
        } else {
            ""
        }
    ));
    let findings = array_of(summary.get("findings"));
    push_findings(&mut lines, &findings, 6);
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 2);
    lines
}

/// `formatDebugArchivesLines(entries, stats)`.
pub fn format_debug_archives_lines(entries: &[JsValue], stats: &JsValue) -> Vec<String> {
    let summary = summarize_debug_archives(entries, stats);
    let incomplete = count(summary.get("incomplete"));
    let mut lines = vec![format!(
        "归档摘要：{} 份 / 请求 {} / 共 {} 字节{}",
        js_string(summary.get("total").unwrap_or(&JsValue::Null)),
        js_string(summary.get("requests").unwrap_or(&JsValue::Null)),
        js_string(summary.get("bytes").unwrap_or(&JsValue::Null)),
        if incomplete > 0.0 {
            format!(
                "（{} 份覆盖不完整）",
                js_string(&JsValue::Number(incomplete))
            )
        } else {
            String::new()
        }
    )];
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 2);
    lines
}

/// `formatDebugPerformanceLines(insights)`.
pub fn format_debug_performance_lines(insights: &[JsValue]) -> Vec<String> {
    let summary = summarize_performance_insights(insights);
    let verdict = summary.get("verdict").cloned().unwrap_or(JsValue::Null);
    let mut lines = vec![format!(
        "性能结论：{}（{}）",
        text_or(verdict.get("label"), ""),
        text_or(verdict.get("severity"), "")
    )];
    let steps = array_of(summary.get("nextSteps"));
    push_next_steps(&mut lines, &steps, 3);
    lines
}
