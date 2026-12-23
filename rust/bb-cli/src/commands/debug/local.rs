//! Local aggregation for `debug`: request filters, analysis, journal, evidence,
//! archive budget/index and performance insights. Pure functions over
//! `JsValue` (no daemon, no clock except explicit `now` inputs).

use bb_trace::js::{format_number, js_number, js_string, JsValue};

use super::util::{
    array_of, is_object, map_object, now_ms, object, parse_time, round, s, text_or, text_or_empty,
    truncate_text, truthy,
};

// ---------------------------------------------------------------------------
// Filters (two distinct `requestKind` definitions, matching the two JS modules)
// ---------------------------------------------------------------------------

/// `requestKind` from `cli/main.mjs` (used by `debug requests`).
pub fn request_kind_main(entry: &JsValue) -> &'static str {
    let url = text_or(entry.get("url"), "");
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("chrome-extension:")
        || lower.starts_with("moz-extension:")
        || lower.starts_with("safari-extension:")
    {
        return "extension";
    }
    let kind = text_or(entry.get("type"), "").to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "script" | "stylesheet" | "image" | "font" | "media" | "css"
    ) {
        return "resource";
    }
    "business"
}

/// `requestKind` from `lib/debug-analysis.mjs` (used by `debug query` / archives).
pub fn request_kind_analysis(entry: &JsValue) -> &'static str {
    let url = text_or(entry.get("url"), "");
    let lower = url.to_ascii_lowercase();
    let initiator = text_or(entry.get("initiator"), "").to_ascii_lowercase();
    if lower.starts_with("chrome-extension:")
        || lower.starts_with("edge-extension:")
        || lower.starts_with("moz-extension:")
        || initiator.starts_with("chrome-extension://")
        || initiator.starts_with("edge-extension://")
        || initiator.starts_with("moz-extension://")
    {
        return "extension";
    }
    let kind = text_or(entry.get("type"), "");
    let method = text_or(entry.get("method"), "").to_ascii_uppercase();
    if matches!(kind.as_str(), "Fetch" | "XHR" | "Document")
        || !matches!(method.as_str(), "GET" | "HEAD")
    {
        return "business";
    }
    "resource"
}

/// Filters passed to `filterDebugEntries` (the `debug requests` path).
#[derive(Debug, Default, Clone)]
pub struct DebugFilters {
    /// `--url` or `--filter` substring.
    pub url: Option<String>,
    /// Method (case-insensitive).
    pub method: Option<String>,
    /// Resource type (case-insensitive exact match on `entry.type`).
    pub resource_type: Option<String>,
    /// Status compared as a string (`String(entry.status)`).
    pub status: Option<String>,
    /// Derived state: all|pending|complete|failed.
    pub state: Option<String>,
    /// all|business|resource|extension (main.mjs `requestKind`).
    pub kind: Option<String>,
    /// Offset to slice from.
    pub offset: Option<i64>,
    /// Limit to slice to.
    pub limit: Option<i64>,
    /// Comma-separated field projection.
    pub fields: Option<String>,
}

impl DebugFilters {
    /// `filterDebugEntries(entries, {...flags, offset: undefined, limit: undefined})`.
    pub fn without_paging(&self) -> Self {
        let mut copy = self.clone();
        copy.offset = None;
        copy.limit = None;
        copy
    }
}

/// `filterDebugEntries(entries, flags)` from `cli/main.mjs`.
pub fn filter_debug_entries(entries: &[JsValue], filters: &DebugFilters) -> Vec<JsValue> {
    let mut out: Vec<JsValue> = entries.to_vec();
    if let Some(url) = filters.url.as_deref().filter(|value| !value.is_empty()) {
        out.retain(|entry| text_or(entry.get("url"), "").contains(url));
    }
    if let Some(method) = filters.method.as_deref() {
        let upper = method.to_ascii_uppercase();
        out.retain(|entry| text_or(entry.get("method"), "").to_ascii_uppercase() == upper);
    }
    if let Some(resource_type) = filters.resource_type.as_deref() {
        let lower = resource_type.to_ascii_lowercase();
        out.retain(|entry| text_or(entry.get("type"), "").to_ascii_lowercase() == lower);
    }
    if let Some(status) = filters.status.as_deref() {
        out.retain(|entry| {
            let value = entry.get("status").cloned().unwrap_or(JsValue::Undefined);
            js_string(&value) == status
        });
    }
    if let Some(state) = filters.state.as_deref() {
        let state = state.to_ascii_lowercase();
        out.retain(|entry| {
            let status = js_number(entry.get("status").unwrap_or(&JsValue::Undefined));
            let status = if status.is_finite() { status } else { 0.0 };
            let derived = if truthy(entry.get("error")) {
                "failed"
            } else if status == 0.0 {
                "pending"
            } else if status >= 400.0 {
                "failed"
            } else {
                "complete"
            };
            derived == state
        });
    }
    if let Some(kind) = filters.kind.as_deref() {
        if kind != "all" {
            out.retain(|entry| request_kind_main(entry) == kind);
        }
    }
    let offset = filters.offset.unwrap_or(0).max(0) as usize;
    let limit = filters.limit.unwrap_or(0).max(0) as usize;
    if offset > 0 {
        let start = offset.min(out.len());
        out = out.split_off(start);
    }
    if limit > 0 && out.len() > limit {
        out.truncate(limit);
    }
    if let Some(fields) = filters.fields.as_deref() {
        let names: Vec<&str> = fields
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .collect();
        out = out
            .into_iter()
            .map(|entry| {
                let mut pairs: Vec<(String, JsValue)> = Vec::new();
                for field in &names {
                    if let Some(value) = entry.get(field) {
                        pairs.push(((*field).to_string(), value.clone()));
                    }
                }
                map_object(pairs)
            })
            .collect();
    }
    out
}

/// Filters for `filterDebugRequests` (the `debug query` / archive path).
#[derive(Debug, Clone)]
pub struct QueryFilters {
    /// URL substring.
    pub url: String,
    /// Uppercase method.
    pub method: String,
    /// Status compared numerically (null when absent).
    pub status: Option<f64>,
    /// Minimum duration (null when absent).
    pub min_duration: Option<f64>,
    /// business|resource|extension (debug-analysis `requestKind`).
    pub kind: String,
    /// Maximum results.
    pub limit: f64,
}

impl Default for QueryFilters {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: String::new(),
            status: None,
            min_duration: None,
            kind: String::new(),
            limit: 100.0,
        }
    }
}

/// `filterDebugRequests(requests, {...})` from `lib/debug-analysis.mjs`.
pub fn filter_debug_requests(requests: &[JsValue], filters: &QueryFilters) -> Vec<JsValue> {
    let needle = filters.url.as_str();
    let upper = filters.method.to_ascii_uppercase();
    let kind_filter = filters.kind.as_str();
    let max = (if filters.limit.is_finite() && filters.limit != 0.0 {
        filters.limit
    } else {
        100.0
    })
    .max(1.0);
    let mut out: Vec<JsValue> = Vec::new();
    for request in requests {
        if !needle.is_empty() && !text_or(request.get("url"), "").contains(needle) {
            continue;
        }
        if !upper.is_empty() && text_or(request.get("method"), "").to_ascii_uppercase() != upper {
            continue;
        }
        if let Some(status) = filters.status {
            let value = js_number(request.get("status").unwrap_or(&JsValue::Undefined));
            if value != status {
                continue;
            }
        }
        if let Some(min_duration) = filters.min_duration {
            let duration = js_number(
                request
                    .get("durationMs")
                    .filter(|value| value.truthy())
                    .unwrap_or(&JsValue::Number(0.0)),
            );
            if duration < min_duration {
                continue;
            }
        }
        if !kind_filter.is_empty() && request_kind_analysis(request) != kind_filter {
            continue;
        }
        out.push(request.clone());
        if out.len() as f64 >= max {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

fn increment(entries: &mut Vec<(String, JsValue)>, key: &str) {
    if let Some((_, value)) = entries.iter_mut().find(|(name, _)| name == key) {
        if let JsValue::Number(number) = value {
            *number += 1.0;
        }
    } else {
        entries.push((key.to_string(), JsValue::Number(1.0)));
    }
}

fn number_or_zero(value: Option<&JsValue>) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `analyzeDebugCapture(snapshot, {slowMs, top})` from `lib/debug-analysis.mjs`.
pub fn analyze_debug_capture(snapshot: &JsValue, slow_ms: f64, top: f64) -> JsValue {
    let requests = array_of(snapshot.get("requests"));
    let console_entries = array_of(snapshot.get("console"));
    let mut status: Vec<(String, JsValue)> = Vec::new();
    let mut methods: Vec<(String, JsValue)> = Vec::new();
    let mut kinds = [0.0f64; 3];
    let mut by_url: Vec<(String, f64)> = Vec::new();
    let mut slow: Vec<JsValue> = Vec::new();
    let mut errors: Vec<JsValue> = Vec::new();
    for request in &requests {
        let code = match request.get("status") {
            None | Some(JsValue::Null) | Some(JsValue::Undefined) => "pending".to_string(),
            Some(value) => js_string(value),
        };
        increment(&mut status, &code);
        let method = text_or(request.get("method"), "UNKNOWN").to_ascii_uppercase();
        increment(&mut methods, &method);
        match request_kind_analysis(request) {
            "business" => kinds[0] += 1.0,
            "resource" => kinds[1] += 1.0,
            _ => kinds[2] += 1.0,
        }
        let key = text_or(request.get("url"), "");
        if let Some((_, count)) = by_url.iter_mut().find(|(url, _)| *url == key) {
            *count += 1.0;
        } else {
            by_url.push((key, 1.0));
        }
        let duration = number_or_zero(Some(
            request.get("durationMs").unwrap_or(&JsValue::Undefined),
        ));
        if duration >= slow_ms {
            slow.push(request.clone());
        }
        let is_zero_status =
            matches!(request.get("status"), Some(JsValue::Number(value)) if *value == 0.0);
        if is_zero_status || truthy(request.get("error")) {
            errors.push(request.clone());
        }
    }
    let mut console_level: Vec<(String, JsValue)> = Vec::new();
    for entry in &console_entries {
        let level = text_or(entry.get("level"), "log");
        increment(&mut console_level, &level);
    }
    let mut duplicate_pairs: Vec<(String, f64)> = by_url
        .iter()
        .filter(|(_, count)| *count > 1.0)
        .cloned()
        .collect();
    duplicate_pairs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let duplicates: Vec<JsValue> = duplicate_pairs
        .into_iter()
        .take(top.max(0.0) as usize)
        .map(|(url, count)| object(vec![("url", s(url)), ("count", JsValue::Number(count))]))
        .collect();
    let mut by_command: Vec<(String, Vec<JsValue>)> = Vec::new();
    for request in &requests {
        let key = if truthy(request.get("commandId")) {
            js_string(request.get("commandId").unwrap_or(&JsValue::Undefined))
        } else {
            "(unattributed)".to_string()
        };
        if let Some((_, list)) = by_command.iter_mut().find(|(name, _)| *name == key) {
            list.push(request.clone());
        } else {
            by_command.push((key, vec![request.clone()]));
        }
    }
    let mut groups: Vec<(String, Vec<JsValue>)> = by_command;
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
    let groups: Vec<JsValue> = groups
        .into_iter()
        .take(top.max(0.0) as usize)
        .map(|(command_id, list)| {
            let urls: Vec<JsValue> = list
                .iter()
                .take(top.max(0.0) as usize)
                .map(|item| item.get("url").cloned().unwrap_or(JsValue::Null))
                .collect();
            object(vec![
                ("commandId", s(command_id)),
                ("count", JsValue::Number(list.len() as f64)),
                ("urls", JsValue::Array(urls)),
            ])
        })
        .collect();
    let take = top.max(0.0) as usize;
    object(vec![
        ("version", JsValue::Number(1.0)),
        (
            "counts",
            object(vec![
                ("requests", JsValue::Number(requests.len() as f64)),
                ("console", JsValue::Number(console_entries.len() as f64)),
            ]),
        ),
        ("status", map_object(status)),
        ("methods", map_object(methods)),
        (
            "kinds",
            object(vec![
                ("business", JsValue::Number(kinds[0])),
                ("resource", JsValue::Number(kinds[1])),
                ("extension", JsValue::Number(kinds[2])),
            ]),
        ),
        ("consoleLevel", map_object(console_level)),
        (
            "slow",
            JsValue::Array(slow.into_iter().take(take).collect::<Vec<_>>()),
        ),
        (
            "errors",
            JsValue::Array(errors.into_iter().take(take).collect::<Vec<_>>()),
        ),
        ("duplicates", JsValue::Array(duplicates)),
        ("groups", JsValue::Array(groups)),
    ])
}

/// `analyzePerformance(metrics)` from `lib/perf-insights.mjs`.
fn perf_finding(level: &str, code: &str, message: String) -> JsValue {
    object(vec![
        ("level", s(level)),
        ("code", s(code)),
        ("message", s(message)),
    ])
}

pub fn analyze_performance(metrics: &JsValue) -> Vec<JsValue> {
    let mut findings: Vec<JsValue> = Vec::new();
    let ttfb = number_or_zero(metrics.get("ttfb"));
    let dcl = number_or_zero(metrics.get("domContentLoaded"));
    let load = number_or_zero(metrics.get("load"));
    let lcp = number_or_zero(metrics.get("lcp"));
    let cls = number_or_zero(metrics.get("cls"));
    let long_tasks = metrics.get("longTasks");
    let long_count = number_or_zero(long_tasks.and_then(|value| value.get("count")));
    let long_max = number_or_zero(long_tasks.and_then(|value| value.get("maxMs")));
    let resources = metrics.get("resources");
    let bytes = number_or_zero(resources.and_then(|value| value.get("transferBytes")));
    let resource_count = number_or_zero(resources.and_then(|value| value.get("count")));
    if ttfb > 800.0 {
        findings.push(perf_finding(
            "warn",
            "TTFB",
            format!("TTFB {}ms，服务端/网络响应偏慢", format_number(round(ttfb))),
        ));
    }
    if dcl > 2000.0 {
        findings.push(perf_finding(
            "warn",
            "DCL",
            format!(
                "DOMContentLoaded {}ms，脚本阻塞或资源过多",
                format_number(round(dcl))
            ),
        ));
    }
    if load > 3000.0 {
        findings.push(perf_finding(
            "warn",
            "LOAD",
            format!("load {}ms，首屏完成偏慢", format_number(round(load))),
        ));
    }
    if lcp > 2500.0 {
        findings.push(perf_finding(
            "warn",
            "LCP",
            format!("LCP {}ms，最大内容绘制偏慢", format_number(round(lcp))),
        ));
    }
    if cls > 0.1 {
        findings.push(perf_finding(
            "warn",
            "CLS",
            format!("CLS {}，布局有可见抖动", js_string(&JsValue::Number(cls))),
        ));
    }
    if long_max > 50.0 || long_count >= 5.0 {
        findings.push(perf_finding(
            "warn",
            "LONG_TASK",
            format!(
                "长任务 {} 个，最长 {}ms",
                format_number(long_count),
                format_number(long_max)
            ),
        ));
    }
    if bytes > 2.0 * 1024.0 * 1024.0 {
        findings.push(perf_finding(
            "info",
            "BYTES",
            format!(
                "传输 {}MiB，资源体积偏大",
                format!("{:.1}", bytes / 1024.0 / 1024.0)
            ),
        ));
    }
    if resource_count > 150.0 {
        findings.push(perf_finding(
            "info",
            "REQUESTS",
            format!(
                "资源请求 {} 个，考虑合并/懒加载",
                format_number(resource_count)
            ),
        ));
    }
    if findings.is_empty() {
        findings.push(perf_finding("ok", "OK", "关键性能指标在阈值内".to_string()));
    }
    findings
}

// ---------------------------------------------------------------------------
// Journal
// ---------------------------------------------------------------------------

/// `buildDebugJournal(snapshot, {operations, limit})`.
pub fn build_debug_journal(snapshot: &JsValue, operations: &[JsValue], limit: f64) -> JsValue {
    let mut events: Vec<JsValue> = Vec::new();
    for request in array_of(snapshot.get("requests")) {
        let command_id = request
            .get("commandId")
            .filter(|value| value.truthy())
            .cloned()
            .unwrap_or(JsValue::Null);
        events.push(object(vec![
            (
                "at",
                JsValue::Number(number_or_zero(request.get("startedAt"))),
            ),
            ("type", s("request")),
            ("id", s(text_or_empty(request.get("id")))),
            ("method", s(text_or_empty(request.get("method")))),
            ("url", s(text_or_empty(request.get("url")))),
            (
                "status",
                match request.get("status") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                    Some(value) => JsValue::Number(js_number(value)),
                },
            ),
            (
                "durationMs",
                match request.get("durationMs") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                    Some(value) => JsValue::Number(js_number(value)),
                },
            ),
            ("commandId", command_id),
        ]));
    }
    for entry in array_of(snapshot.get("console")) {
        events.push(object(vec![
            ("at", JsValue::Number(number_or_zero(entry.get("at")))),
            ("type", s("console")),
            ("level", s(text_or(entry.get("level"), "log"))),
            ("text", s(text_or(entry.get("text"), ""))),
        ]));
    }
    for operation in operations {
        events.push(object(vec![
            ("at", JsValue::Number(number_or_zero(operation.get("ts")))),
            ("type", s("operation")),
            ("id", s(text_or(operation.get("id"), ""))),
            ("method", s(text_or(operation.get("method"), ""))),
            (
                "ok",
                JsValue::Bool(!matches!(operation.get("ok"), Some(JsValue::Bool(false)))),
            ),
            (
                "durationMs",
                match operation.get("durationMs") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                    Some(value) => JsValue::Number(js_number(value)),
                },
            ),
            (
                "commandId",
                operation
                    .get("commandId")
                    .filter(|value| value.truthy())
                    .cloned()
                    .unwrap_or(JsValue::Null),
            ),
        ]));
    }
    for event in array_of(snapshot.get("journal")) {
        let mut pairs: Vec<(String, JsValue)> = vec![
            (
                "at".to_string(),
                JsValue::Number(number_or_zero(event.get("at"))),
            ),
            ("type".to_string(), s("debug")),
            ("action".to_string(), s(text_or(event.get("type"), "event"))),
        ];
        if let Some(id) = event.get("id").filter(|value| !value.is_nullish()) {
            pairs.push(("id".to_string(), s(js_string(id))));
        }
        if truthy(event.get("pattern")) {
            pairs.push(("pattern".to_string(), s(text_or(event.get("pattern"), ""))));
        }
        if let Some(ok) = event.get("ok").filter(|value| !value.is_nullish()) {
            pairs.push((
                "ok".to_string(),
                JsValue::Bool(!matches!(ok, JsValue::Bool(false))),
            ));
        }
        if truthy(event.get("error")) {
            pairs.push(("error".to_string(), s(text_or(event.get("error"), ""))));
        }
        events.push(map_object(pairs));
    }
    events.sort_by(|a, b| {
        let left = number_or_zero(a.get("at"));
        let right = number_or_zero(b.get("at"));
        left.partial_cmp(&right)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let max = (if limit.is_finite() && limit != 0.0 {
        limit
    } else {
        200.0
    })
    .max(1.0) as usize;
    let total = events.len();
    let trimmed: Vec<JsValue> = if total > max {
        events[total - max..].to_vec()
    } else {
        events.clone()
    };
    let mut counts = [0usize; 5]; // total, request, console, operation, debug
    counts[0] = total;
    for event in &events {
        match text_or(event.get("type"), "").as_str() {
            "request" => counts[1] += 1,
            "console" => counts[2] += 1,
            "operation" => counts[3] += 1,
            "debug" => counts[4] += 1,
            _ => {}
        }
    }
    object(vec![
        ("version", JsValue::Number(1.0)),
        (
            "counts",
            object(vec![
                ("total", JsValue::Number(counts[0] as f64)),
                ("request", JsValue::Number(counts[1] as f64)),
                ("console", JsValue::Number(counts[2] as f64)),
                ("operation", JsValue::Number(counts[3] as f64)),
                ("debug", JsValue::Number(counts[4] as f64)),
            ]),
        ),
        ("truncated", JsValue::Bool(total > trimmed.len())),
        ("events", JsValue::Array(trimmed)),
    ])
}

/// `formatJournalEvent(event)`.
pub fn format_journal_event(event: &JsValue) -> String {
    let at = number_or_zero(event.get("at"));
    let time = if at != 0.0 {
        bb_trace::v3::iso_from_ms(at)
    } else {
        "-".to_string()
    };
    match text_or(event.get("type"), "").as_str() {
        "request" => {
            let status = match event.get("status") {
                None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                Some(value) => js_string(value),
            };
            format!(
                "{time} request {} {} {}",
                text_or(event.get("method"), ""),
                text_or(event.get("url"), ""),
                status
            )
            .trim()
            .to_string()
        }
        "console" => format!(
            "{time} console[{}] {}",
            text_or(event.get("level"), ""),
            text_or(event.get("text"), "")
        ),
        "debug" => {
            let mut text = format!("{time} debug {}", text_or(event.get("action"), "event"));
            if truthy(event.get("id")) {
                text.push_str(&format!(" id={}", text_or(event.get("id"), "")));
            }
            if truthy(event.get("pattern")) {
                text.push(' ');
                text.push_str(&text_or(event.get("pattern"), ""));
            }
            if matches!(event.get("ok"), Some(JsValue::Bool(false))) {
                text.push_str(" fail");
            }
            text
        }
        _ => {
            let mut text = format!(
                "{time} operation {} {}",
                text_or(event.get("method"), ""),
                if truthy(event.get("ok")) {
                    "ok"
                } else {
                    "fail"
                }
            );
            if truthy(event.get("commandId")) {
                text.push(' ');
                text.push_str(&text_or(event.get("commandId"), ""));
            }
            text
        }
    }
}

// ---------------------------------------------------------------------------
// Evidence
// ---------------------------------------------------------------------------

fn sha256_json(value: &JsValue) -> String {
    let text = bb_trace::js::to_compact(value);
    crate::sha256::sha256_hex(text.as_bytes())
}

/// `buildDebugEvidence(snapshot, {session, generatedAt, operations})`.
pub fn build_debug_evidence(
    snapshot: &JsValue,
    session: &str,
    generated_at: f64,
    operations: &[JsValue],
) -> JsValue {
    let requests = array_of(snapshot.get("requests"));
    let console_entries = array_of(snapshot.get("console"));
    let context = snapshot
        .get("context")
        .filter(|value| is_object(Some(value)));
    let url = context
        .and_then(|value| value.get("url"))
        .map(|value| text_or(Some(value), ""))
        .unwrap_or_default();
    let title = context
        .and_then(|value| value.get("title"))
        .map(|value| text_or(Some(value), ""))
        .unwrap_or_default();
    let performance = snapshot
        .get("performance")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or(JsValue::Null);
    let ops: Vec<JsValue> = operations
        .iter()
        .map(|operation| {
            let command_id = operation
                .get("commandId")
                .filter(|value| value.truthy())
                .map(js_string);
            let linked: Vec<JsValue> = match &command_id {
                Some(command_id) => requests
                    .iter()
                    .filter(|request| text_or(request.get("commandId"), "") == command_id.as_str())
                    .cloned()
                    .collect(),
                None => Vec::new(),
            };
            let request_ids: Vec<JsValue> = linked
                .iter()
                .map(|request| request.get("id").cloned().unwrap_or(JsValue::Null))
                .collect();
            object(vec![
                ("id", s(text_or(operation.get("id"), ""))),
                ("method", s(text_or(operation.get("method"), ""))),
                (
                    "commandId",
                    match command_id {
                        Some(text) => s(text),
                        None => JsValue::Null,
                    },
                ),
                (
                    "startedAt",
                    if truthy(operation.get("ts")) {
                        JsValue::Number(js_number(operation.get("ts").unwrap_or(&JsValue::Null)))
                    } else {
                        JsValue::Null
                    },
                ),
                (
                    "durationMs",
                    match operation.get("durationMs") {
                        None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                        Some(value) => JsValue::Number(js_number(value)),
                    },
                ),
                (
                    "ok",
                    JsValue::Bool(!matches!(operation.get("ok"), Some(JsValue::Bool(false)))),
                ),
                ("requestIds", JsValue::Array(request_ids)),
            ])
        })
        .collect();
    object(vec![
        ("version", JsValue::Number(1.0)),
        ("generatedAt", s(bb_trace::v3::iso_from_ms(generated_at))),
        ("session", s(session)),
        ("page", object(vec![("url", s(url)), ("title", s(title))])),
        (
            "counts",
            object(vec![
                ("requests", JsValue::Number(requests.len() as f64)),
                ("console", JsValue::Number(console_entries.len() as f64)),
                ("operations", JsValue::Number(ops.len() as f64)),
            ]),
        ),
        ("operations", JsValue::Array(ops.clone())),
        ("requests", JsValue::Array(requests.clone())),
        ("console", JsValue::Array(console_entries.clone())),
        ("performance", performance.clone()),
        (
            "integrity",
            object(vec![
                ("requestsSha256", s(sha256_json(&JsValue::Array(requests)))),
                (
                    "consoleSha256",
                    s(sha256_json(&JsValue::Array(console_entries))),
                ),
                ("performanceSha256", s(sha256_json(&performance))),
                ("operationsSha256", s(sha256_json(&JsValue::Array(ops)))),
            ]),
        ),
    ])
}

// ---------------------------------------------------------------------------
// Archive
// ---------------------------------------------------------------------------

/// `ARCHIVE_VERSION`.
pub const ARCHIVE_VERSION: f64 = 1.0;
/// `DEFAULT_ARCHIVE_TTL_MS` (30 days).
pub const DEFAULT_ARCHIVE_TTL_MS: f64 = 30.0 * 24.0 * 60.0 * 60.0 * 1000.0;
/// `DEFAULT_ARCHIVE_BUDGET`.
pub const DEFAULT_ARCHIVE_MAX_REQUESTS: f64 = 200.0;
/// Default console budget.
pub const DEFAULT_ARCHIVE_MAX_CONSOLE: f64 = 200.0;
/// Default byte budget.
pub const DEFAULT_ARCHIVE_MAX_BYTES: f64 = 512.0 * 1024.0;

fn json_bytes(value: &JsValue) -> f64 {
    bb_trace::js::to_compact(value).len() as f64
}

struct KeepResult {
    kept: Vec<JsValue>,
    bytes: f64,
    dropped: f64,
    limited_by_bytes: bool,
}

fn keep_within_budget(
    items: &[JsValue],
    max_count: f64,
    max_bytes: f64,
    used_bytes: f64,
) -> KeepResult {
    let mut kept: Vec<JsValue> = Vec::new();
    let mut bytes = 0.0f64;
    let mut limited_by_bytes = false;
    for item in items.iter().rev() {
        if kept.len() as f64 >= max_count {
            break;
        }
        let size = json_bytes(item);
        if used_bytes + bytes + size > max_bytes {
            limited_by_bytes = true;
            break;
        }
        kept.push(item.clone());
        bytes += size;
    }
    kept.reverse();
    let dropped = items.len() as f64 - kept.len() as f64;
    KeepResult {
        kept,
        bytes,
        dropped,
        limited_by_bytes,
    }
}

/// `applyArchiveBudget(archive, options)`.
pub fn apply_archive_budget(
    archive: &JsValue,
    max_requests: Option<f64>,
    max_console: Option<f64>,
    max_bytes: Option<f64>,
) -> JsValue {
    let pick = |value: Option<f64>, fallback: f64| -> f64 {
        match value {
            Some(number) if number > 0.0 => number,
            _ => fallback,
        }
    };
    let budget_requests = pick(max_requests, DEFAULT_ARCHIVE_MAX_REQUESTS);
    let budget_console = pick(max_console, DEFAULT_ARCHIVE_MAX_CONSOLE);
    let budget_bytes = pick(max_bytes, DEFAULT_ARCHIVE_MAX_BYTES);
    let requests = array_of(archive.get("requests"));
    let console_entries = array_of(archive.get("console"));
    let context = object(vec![
        (
            "page",
            archive.get("page").cloned().unwrap_or(JsValue::Undefined),
        ),
        (
            "performance",
            archive
                .get("performance")
                .cloned()
                .unwrap_or(JsValue::Undefined),
        ),
        (
            "session",
            archive
                .get("session")
                .cloned()
                .unwrap_or(JsValue::Undefined),
        ),
    ]);
    let context_bytes = json_bytes(&context);
    let request_part = keep_within_budget(&requests, budget_requests, budget_bytes, context_bytes);
    let used_after_requests = context_bytes + request_part.bytes;
    let console_part = keep_within_budget(
        &console_entries,
        budget_console,
        budget_bytes,
        used_after_requests,
    );
    let bytes = context_bytes + request_part.bytes + console_part.bytes;
    let kept_requests = request_part.kept.len() as f64;
    let kept_console = console_part.kept.len() as f64;
    let dropped_requests = request_part.dropped;
    let dropped_console = console_part.dropped;
    let mut gaps: Vec<JsValue> = Vec::new();
    if dropped_requests > 0.0 {
        gaps.push(object(vec![
            ("kind", s("archive-budget")),
            ("reason", s("max-requests")),
            ("count", JsValue::Number(dropped_requests)),
        ]));
    }
    if dropped_console > 0.0 {
        gaps.push(object(vec![
            ("kind", s("archive-budget")),
            ("reason", s("max-console")),
            ("count", JsValue::Number(dropped_console)),
        ]));
    }
    if request_part.limited_by_bytes || console_part.limited_by_bytes {
        gaps.push(object(vec![
            ("kind", s("archive-budget")),
            ("reason", s("max-bytes")),
            ("count", JsValue::Null),
        ]));
    }
    let mut summary = archive
        .get("summary")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    summary.insert("requests", JsValue::Number(kept_requests));
    summary.insert("console", JsValue::Number(kept_console));
    summary.insert("bytes", JsValue::Number(bytes));
    let complete = dropped_requests == 0.0 && dropped_console == 0.0 && bytes < budget_bytes;
    let mut out = archive.clone();
    out.insert("requests", JsValue::Array(request_part.kept));
    out.insert("console", JsValue::Array(console_part.kept));
    out.insert("summary", summary);
    out.insert(
        "coverage",
        object(vec![
            (
                "budget",
                object(vec![
                    ("maxRequests", JsValue::Number(budget_requests)),
                    ("maxConsole", JsValue::Number(budget_console)),
                    ("maxBytes", JsValue::Number(budget_bytes)),
                ]),
            ),
            ("bytes", JsValue::Number(bytes)),
            (
                "kept",
                object(vec![
                    ("requests", JsValue::Number(kept_requests)),
                    ("console", JsValue::Number(kept_console)),
                ]),
            ),
            (
                "dropped",
                object(vec![
                    ("requests", JsValue::Number(dropped_requests)),
                    ("console", JsValue::Number(dropped_console)),
                ]),
            ),
            ("complete", JsValue::Bool(complete)),
        ]),
    );
    out.insert("gaps", JsValue::Array(gaps));
    out
}

fn normalize_archive_request(request: &JsValue) -> JsValue {
    object(vec![
        (
            "id",
            request.get("id").cloned().unwrap_or(JsValue::Undefined),
        ),
        ("method", s(text_or(request.get("method"), ""))),
        ("url", s(text_or(request.get("url"), ""))),
        (
            "status",
            match request.get("status") {
                None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                Some(value) => JsValue::Number(js_number(value)),
            },
        ),
        ("type", s(text_or(request.get("type"), ""))),
        (
            "startedAt",
            match request.get("startedAt") {
                None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                Some(value) => JsValue::Number(js_number(value)),
            },
        ),
        (
            "durationMs",
            match request.get("durationMs") {
                None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                Some(value) => JsValue::Number(js_number(value)),
            },
        ),
        (
            "commandId",
            request
                .get("commandId")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "error",
            request
                .get("error")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
    ])
}

/// Options for `buildDebugArchive`.
#[derive(Debug, Default, Clone)]
pub struct ArchiveOptions {
    /// Archive id (`--name`); empty falls back to `debug-<now>`.
    pub id: String,
    /// Session id.
    pub session: String,
    /// Clock override.
    pub now: Option<f64>,
    /// Retention in ms.
    pub ttl_ms: Option<f64>,
    /// Request budget.
    pub max_requests: Option<f64>,
    /// Console budget.
    pub max_console: Option<f64>,
    /// Byte budget.
    pub max_bytes: Option<f64>,
}

/// `buildDebugArchive(snapshot, options)`.
pub fn build_debug_archive(snapshot: &JsValue, options: &ArchiveOptions) -> JsValue {
    let now = options.now.unwrap_or_else(now_ms);
    let ttl_ms = options.ttl_ms.unwrap_or(DEFAULT_ARCHIVE_TTL_MS);
    let context = snapshot
        .get("context")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let requests: Vec<JsValue> = array_of(snapshot.get("requests"))
        .iter()
        .map(normalize_archive_request)
        .collect();
    let console_entries: Vec<JsValue> = array_of(snapshot.get("console"))
        .iter()
        .map(|entry| {
            object(vec![
                ("level", s(text_or(entry.get("level"), "log"))),
                ("text", s(text_or(entry.get("text"), ""))),
                (
                    "at",
                    match entry.get("at") {
                        None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                        Some(value) => JsValue::Number(js_number(value)),
                    },
                ),
            ])
        })
        .collect();
    let archive_id = if options.id.is_empty() {
        format!("debug-{}", format_number(now))
    } else {
        options.id.clone()
    };
    let journal_source = array_of(snapshot.get("journal"));
    let journal: Vec<JsValue> = if journal_source.len() > 200 {
        journal_source[journal_source.len() - 200..].to_vec()
    } else {
        journal_source.clone()
    };
    let mut command_ids: Vec<String> = Vec::new();
    for request in &requests {
        if let Some(id) = request.get("commandId").filter(|value| value.truthy()) {
            let text = js_string(id);
            if !command_ids.contains(&text) {
                command_ids.push(text);
            }
        }
    }
    let archive = object(vec![
        ("version", JsValue::Number(ARCHIVE_VERSION)),
        ("id", s(archive_id)),
        ("session", s(options.session.clone())),
        ("createdAt", s(bb_trace::v3::iso_from_ms(now))),
        ("expiresAt", s(bb_trace::v3::iso_from_ms(now + ttl_ms))),
        (
            "page",
            object(vec![
                ("url", s(text_or(context.get("url"), ""))),
                ("title", s(text_or(context.get("title"), ""))),
            ]),
        ),
        ("requests", JsValue::Array(requests.clone())),
        ("console", JsValue::Array(console_entries.clone())),
        ("journal", JsValue::Array(journal.clone())),
        (
            "performance",
            snapshot
                .get("performance")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "summary",
            object(vec![
                ("requests", JsValue::Number(requests.len() as f64)),
                ("console", JsValue::Number(console_entries.len() as f64)),
                ("journal", JsValue::Number(journal.len() as f64)),
                ("commands", JsValue::Number(command_ids.len() as f64)),
            ]),
        ),
    ]);
    apply_archive_budget(
        &archive,
        options.max_requests,
        options.max_console,
        options.max_bytes,
    )
}

/// `queryArchive(archive, filters)`.
pub fn query_archive(archive: &JsValue, filters: &QueryFilters) -> Vec<JsValue> {
    filter_debug_requests(&array_of(archive.get("requests")), filters)
}

/// `archiveSummary(archive)`.
pub fn archive_summary(archive: &JsValue) -> JsValue {
    let summary = archive.get("summary");
    let number_of = |key: &str| -> JsValue {
        let value = summary.and_then(|value| value.get(key));
        let number = number_or_zero(value);
        JsValue::Number(number)
    };
    object(vec![
        ("id", s(text_or(archive.get("id"), ""))),
        (
            "createdAt",
            archive.get("createdAt").cloned().unwrap_or_else(|| s("")),
        ),
        (
            "expiresAt",
            archive.get("expiresAt").cloned().unwrap_or_else(|| s("")),
        ),
        ("requests", number_of("requests")),
        ("console", number_of("console")),
        ("journal", number_of("journal")),
        ("bytes", number_of("bytes")),
        (
            "complete",
            JsValue::Bool(
                archive
                    .get("coverage")
                    .and_then(|value| value.get("complete"))
                    .is_some_and(JsValue::truthy),
            ),
        ),
        (
            "url",
            s(archive
                .get("page")
                .map(|page| text_or(page.get("url"), ""))
                .unwrap_or_default()),
        ),
    ])
}

/// In-memory archive index (`createArchiveIndex` from `debug-archive-index.mjs`).
pub struct ArchiveIndex {
    entries: Vec<JsValue>,
    limit: usize,
}

impl ArchiveIndex {
    /// New index; `maxEntries` defaults to 200.
    pub fn new(max_entries: Option<f64>) -> Self {
        let limit = match max_entries {
            Some(value) if value.is_finite() && value >= 1.0 => value.floor() as usize,
            _ => 200,
        };
        Self {
            entries: Vec::new(),
            limit,
        }
    }

    /// `add(archive)`: replace by id, evict oldest while over the limit.
    pub fn add(&mut self, archive: &JsValue) {
        let Some(id) = archive.get("id").filter(|value| value.truthy()) else {
            return;
        };
        let id = js_string(id);
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|entry| entry.get("id").map(js_string).as_deref() == Some(id.as_str()))
        {
            *slot = archive.clone();
        } else {
            self.entries.push(archive.clone());
        }
        while self.entries.len() > self.limit {
            let mut oldest_index = 0usize;
            let mut oldest = created_at(&self.entries[0]);
            for (index, entry) in self.entries.iter().enumerate().skip(1) {
                let value = created_at(entry);
                if value < oldest {
                    oldest = value;
                    oldest_index = index;
                }
            }
            self.entries.remove(oldest_index);
        }
    }

    /// `list({now, includeExpired})`: live archives sorted by createdAt desc.
    pub fn list(&self, now: f64, include_expired: bool) -> Vec<JsValue> {
        let mut out: Vec<JsValue> = self
            .entries
            .iter()
            .filter(|archive| {
                include_expired
                    || match archive.get("expiresAt").filter(|value| value.truthy()) {
                        Some(expires) => parse_time(Some(expires))
                            .map(|at| at > now)
                            .unwrap_or(false),
                        None => true,
                    }
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            created_at(b)
                .partial_cmp(&created_at(a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }

    /// `prune(now)`: remove expired archives, returning how many were removed.
    pub fn prune(&mut self, now: f64) -> usize {
        let before = self.entries.len();
        // `if (archive.expiresAt && Date.parse(archive.expiresAt) <= now)`:
        // an unparsable date compares false, so such entries are kept.
        self.entries.retain(|archive| {
            match archive.get("expiresAt").filter(|value| value.truthy()) {
                Some(expires) => parse_time(Some(expires)).map(|at| at > now).unwrap_or(true),
                None => true,
            }
        });
        before - self.entries.len()
    }

    /// `stats(now)`.
    pub fn stats(&self, now: f64) -> JsValue {
        let live = self
            .entries
            .iter()
            .filter(
                |archive| match archive.get("expiresAt").filter(|value| value.truthy()) {
                    Some(expires) => parse_time(Some(expires))
                        .map(|at| at > now)
                        .unwrap_or(false),
                    None => true,
                },
            )
            .count();
        let requests: f64 = self
            .entries
            .iter()
            .map(|archive| {
                number_or_zero(
                    archive
                        .get("summary")
                        .and_then(|value| value.get("requests")),
                )
            })
            .sum();
        let bytes: f64 = self
            .entries
            .iter()
            .map(|archive| {
                number_or_zero(archive.get("summary").and_then(|value| value.get("bytes")))
            })
            .sum();
        object(vec![
            ("total", JsValue::Number(self.entries.len() as f64)),
            ("live", JsValue::Number(live as f64)),
            ("requests", JsValue::Number(requests)),
            ("bytes", JsValue::Number(bytes)),
        ])
    }
}

fn created_at(archive: &JsValue) -> f64 {
    parse_time(archive.get("createdAt")).unwrap_or(0.0)
}

/// `ARCHIVE_INDEX_FILE`.
pub const ARCHIVE_INDEX_FILE: &str = ".bb-debug-index.json";

/// `readArchiveIndex(dir)`: parse `.bb-debug-index.json`, tolerating any error.
pub fn read_archive_index(dir: &std::path::Path) -> Vec<JsValue> {
    let path = dir.join(ARCHIVE_INDEX_FILE);
    let Ok(text) = super::util::read_text(&path) else {
        return Vec::new();
    };
    let Ok(parsed) = super::util::parse_json(&text) else {
        return Vec::new();
    };
    array_of(parsed.get("entries"))
}

/// `updateArchiveIndex(dir, archive, {now, maxEntries})`.
pub fn update_archive_index(
    dir: &std::path::Path,
    archive: &JsValue,
    now: f64,
) -> Result<(), String> {
    let mut entries: Vec<JsValue> = read_archive_index(dir)
        .into_iter()
        .filter(|entry| {
            entry
                .get("expiresAt")
                .filter(|value| value.truthy())
                .and_then(|expires| parse_time(Some(expires)))
                .map(|at| at > now)
                .unwrap_or(false)
        })
        .collect();
    let summary = archive_summary(archive);
    let summary_id = summary.get("id").map(js_string).unwrap_or_default();
    entries.retain(|entry| entry.get("id").map(js_string).as_deref() != Some(summary_id.as_str()));
    entries.push(summary);
    entries.sort_by(|a, b| {
        created_at(b)
            .partial_cmp(&created_at(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    entries.truncate(200);
    if !dir.is_dir() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let payload = object(vec![
        ("version", JsValue::Number(1.0)),
        ("updatedAt", s(bb_trace::v3::iso_from_ms(now))),
        ("entries", JsValue::Array(entries)),
    ]);
    let mut text = bb_trace::js::to_pretty(&payload);
    text.push('\n');
    super::util::write_file_atomic(&dir.join(ARCHIVE_INDEX_FILE), &text)
        .map_err(|error| error.to_string())
}

/// Truncate text for the `debug requests` human table (`truncateText`).
pub fn request_row(entry: &JsValue) -> Vec<String> {
    vec![
        js_string(entry.get("id").unwrap_or(&JsValue::Undefined)),
        text_or(entry.get("method"), ""),
        match entry.get("status") {
            Some(value) if value.truthy() => js_string(value),
            _ => String::new(),
        },
        match entry.get("durationMs") {
            None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
            Some(value) => js_string(value),
        },
        text_or(entry.get("type"), ""),
        truncate_text(&text_or(entry.get("url"), ""), 64),
    ]
}
