//! Offline trace analysis: event counts, long tasks, span summary and diff.
//!
//! `summarize_trace` is the data behind `bridge trace summary`; the diff of two
//! summaries is the data behind `bridge trace diff`. Empty traces keep the
//! six-field shape (no span fields), exactly as the JavaScript analyzer does.

use crate::budget::{plan_span_export, DEFAULT_MAX_EVENTS};
use crate::js::{js_number, js_round, js_string, round_to, JsValue};
use crate::spans::{build_span_tree, query_spans, summarize_spans, QueryOptions, SpanOptions};

/// Options for [`summarize_trace`].
#[derive(Clone, Debug)]
pub struct SummaryOptions {
    /// Number of top entries (default 20).
    pub top: Option<f64>,
    /// Long-task threshold in milliseconds (default 50).
    pub long_task_ms: Option<f64>,
    /// Whether to compute the span summary (default true).
    pub spans: bool,
    /// Span export plan cap.
    pub max_export_spans: Option<f64>,
}

impl Default for SummaryOptions {
    fn default() -> Self {
        Self {
            top: None,
            long_task_ms: None,
            spans: true,
            max_export_spans: None,
        }
    }
}

fn array_of<'a>(value: &'a JsValue, key: &str) -> &'a [JsValue] {
    value.get(key).and_then(JsValue::as_array).unwrap_or(&[])
}

fn event_category(event: &JsValue) -> String {
    match event.get("cat") {
        Some(value) if value.truthy() => js_string(value),
        _ => String::new(),
    }
}

fn event_name(event: &JsValue) -> String {
    match event.get("name") {
        Some(value) if value.truthy() => js_string(value),
        _ => String::new(),
    }
}

/// `topOf(map)`: entries sorted by count, first-seen order breaking ties.
fn top_of(map: &[(String, f64)], top: f64) -> Vec<JsValue> {
    let mut list = map.to_vec();
    list.sort_by(|left, right| right.1.total_cmp(&left.1));
    let limit = {
        let chosen = if top.is_nan() || top == 0.0 {
            20.0
        } else {
            top
        };
        chosen.max(1.0) as usize
    };
    list.into_iter()
        .take(limit)
        .map(|(key, count)| {
            JsValue::object([
                ("key", JsValue::String(key)),
                ("count", JsValue::Number(count)),
            ])
        })
        .collect()
}

fn bump(map: &mut Vec<(String, f64)>, key: String) {
    match map.iter_mut().find(|(name, _)| *name == key) {
        Some((_, count)) => *count += 1.0,
        None => map.push((key, 1.0)),
    }
}

/// Analyze a trace: event counts, duration, long tasks and the span summary.
pub fn summarize_trace(trace: &JsValue, options: &SummaryOptions) -> JsValue {
    let top = options
        .top
        .filter(|value| value.is_finite())
        .unwrap_or(20.0);
    let long_task_ms = options
        .long_task_ms
        .filter(|value| value.is_finite())
        .unwrap_or(50.0);
    let events: Vec<&JsValue> = array_of(trace, "traceEvents")
        .iter()
        .filter(|event| event.is_object() || event.is_array())
        .collect();
    let mut categories: Vec<(String, f64)> = Vec::new();
    let mut names: Vec<(String, f64)> = Vec::new();
    let mut min_ts: Option<f64> = None;
    let mut max_ts: Option<f64> = None;
    let mut long_tasks: Vec<(f64, JsValue)> = Vec::new();
    for event in &events {
        let category = event_category(event);
        bump(&mut categories, category.clone());
        let name = event_name(event);
        bump(&mut names, name.clone());
        let ts = js_number(event.get("ts").unwrap_or(&JsValue::Undefined));
        let dur = js_number(event.get("dur").unwrap_or(&JsValue::Undefined));
        if ts.is_finite() && ts > 0.0 {
            if min_ts.is_none() || ts < min_ts.unwrap() {
                min_ts = Some(ts);
            }
            if max_ts.is_none() || ts > max_ts.unwrap() {
                max_ts = Some(ts);
            }
        }
        if dur.is_finite() && dur / 1000.0 >= long_task_ms {
            let duration_ms = js_round(dur / 1000.0);
            let mut task = JsValue::object([
                ("name", JsValue::String(name)),
                ("category", JsValue::String(category)),
                ("durationMs", JsValue::Number(duration_ms)),
            ]);
            if ts.is_finite() {
                task.insert("at", JsValue::Number(js_round(ts)));
            }
            let url = event
                .get("args")
                .and_then(|args| args.get("data"))
                .and_then(|data| data.get("url"))
                .filter(|value| value.truthy())
                .map(js_string);
            if let Some(url) = url {
                task.insert("url", JsValue::String(url));
            }
            long_tasks.push((duration_ms, task));
        }
    }
    long_tasks.sort_by(|left, right| right.0.total_cmp(&left.0));
    let long_task_limit = {
        let chosen = if top.is_nan() || top == 0.0 {
            20.0
        } else {
            top
        };
        chosen.max(1.0) as usize
    };
    let span = match (min_ts, max_ts) {
        (Some(min), Some(max)) => (max - min) / 1000.0,
        _ => 0.0,
    };
    let mut summary = JsValue::object([
        ("events", JsValue::Number(events.len() as f64)),
        ("durationMs", JsValue::Number(js_round(span))),
        ("topCategories", JsValue::Array(top_of(&categories, top))),
        ("topNames", JsValue::Array(top_of(&names, top))),
        (
            "longTasks",
            JsValue::array(
                long_tasks
                    .iter()
                    .take(long_task_limit)
                    .map(|(_, task)| task.clone()),
            ),
        ),
        ("longTaskCount", JsValue::Number(long_tasks.len() as f64)),
    ]);
    if !events.is_empty() && options.spans {
        let tree = build_span_tree(
            &events
                .iter()
                .map(|event| (*event).clone())
                .collect::<Vec<_>>(),
            &SpanOptions {
                min_duration_ms: 0.0,
                max_spans: Some(8000.0),
            },
        );
        let span_summary = summarize_spans(&tree, Some(top), None);
        let key_limit = {
            let chosen = if top.is_nan() || top == 0.0 {
                20.0
            } else {
                top
            };
            chosen.max(1.0).min(100.0)
        };
        let key_path = query_spans(
            &tree,
            &QueryOptions {
                order: Some("duration".to_string()),
                limit: Some(key_limit),
                ..QueryOptions::default()
            },
        );
        let pick = |key: &str| span_summary.get(key).cloned().unwrap_or(JsValue::Null);
        summary.insert(
            "spanSummary",
            JsValue::object([
                ("spans", pick("spans")),
                ("roots", pick("roots")),
                ("unfinished", pick("unfinished")),
                ("truncated", pick("truncated")),
                ("dropped", pick("dropped")),
                ("selfTotalMs", pick("selfTotalMs")),
                ("byPhase", pick("byPhase")),
                ("byCategory", pick("byCategory")),
                ("byName", pick("byName")),
                ("frames", pick("byFrame")),
                ("criticalPath", pick("criticalPath")),
                (
                    "topSpans",
                    key_path
                        .get("spans")
                        .cloned()
                        .unwrap_or_else(|| JsValue::Array(Vec::new())),
                ),
                ("processCount", pick("processCount")),
                ("threadCount", pick("threadCount")),
            ]),
        );
        summary.insert(
            "spanExport",
            plan_span_export(&tree, options.max_export_spans),
        );
        let exceeds = (events.len() as f64) > DEFAULT_MAX_EVENTS;
        summary.insert(
            "sampling",
            JsValue::object([
                ("events", JsValue::Number(events.len() as f64)),
                ("maxEvents", JsValue::Number(DEFAULT_MAX_EVENTS)),
                ("exceeds", JsValue::Bool(exceeds)),
                (
                    "note",
                    JsValue::String(if exceeds {
                        "事件数超过默认导出上限，导出请用 trace-budget.sampleTraceEvents（结构安全采样）而不是直接截断。".to_string()
                    } else {
                        String::new()
                    }),
                ),
            ]),
        );
    }
    summary
}

fn number_or_zero(value: Option<&JsValue>) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `Number(value) || 0`.
fn nonzero(value: Option<&JsValue>) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() && number != 0.0 {
        number
    } else {
        0.0
    }
}

fn top_name_map(summary: &JsValue) -> Vec<(String, f64)> {
    array_of(summary, "topNames")
        .iter()
        .filter_map(|item| {
            let key = item.get("key").and_then(JsValue::as_str)?;
            let count = js_number(item.get("count").unwrap_or(&JsValue::Undefined));
            Some((key.to_string(), if count.is_finite() { count } else { 0.0 }))
        })
        .collect()
}

/// Compare two trace summaries: event counts, duration, long tasks and top
/// names, plus critical path / span export changes when both sides have them.
pub fn diff_trace_summary(base: &JsValue, head: &JsValue, top: Option<f64>) -> JsValue {
    let base_names = top_name_map(base);
    let head_names = top_name_map(head);
    let mut keys: Vec<String> = Vec::new();
    for (key, _) in &base_names {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    for (key, _) in &head_names {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    let lookup = |map: &[(String, f64)], key: &str| -> f64 {
        map.iter()
            .find(|(name, _)| name == key)
            .map(|(_, count)| *count)
            .unwrap_or(0.0)
    };
    let mut changes: Vec<(f64, JsValue)> = keys
        .iter()
        .map(|key| {
            let base_count = lookup(&base_names, key);
            let head_count = lookup(&head_names, key);
            let delta = head_count - base_count;
            (
                delta.abs(),
                JsValue::object([
                    ("key", JsValue::String(key.clone())),
                    ("base", JsValue::Number(base_count)),
                    ("head", JsValue::Number(head_count)),
                    ("delta", JsValue::Number(delta)),
                ]),
            )
        })
        .collect();
    changes.sort_by(|left, right| right.0.total_cmp(&left.0));
    let limit = {
        let chosen = top.filter(|value| value.is_finite()).unwrap_or(10.0);
        if chosen.is_nan() || chosen == 0.0 {
            10.0
        } else {
            chosen
        }
    };
    let top_changes: Vec<JsValue> = changes
        .into_iter()
        .take(limit.max(1.0) as usize)
        .map(|(_, change)| change)
        .collect();
    let base_events = number_or_zero(base.get("events"));
    let head_events = number_or_zero(head.get("events"));
    let base_duration = number_or_zero(base.get("durationMs"));
    let head_duration = number_or_zero(head.get("durationMs"));
    let base_long = number_or_zero(base.get("longTaskCount"));
    let head_long = number_or_zero(head.get("longTaskCount"));
    let mut diff = JsValue::object([
        (
            "events",
            JsValue::object([
                ("base", JsValue::Number(base_events)),
                ("head", JsValue::Number(head_events)),
                ("delta", JsValue::Number(head_events - base_events)),
            ]),
        ),
        (
            "durationMs",
            JsValue::object([
                ("base", JsValue::Number(base_duration)),
                ("head", JsValue::Number(head_duration)),
                ("delta", JsValue::Number(head_duration - base_duration)),
            ]),
        ),
        (
            "longTaskCount",
            JsValue::object([
                ("base", JsValue::Number(base_long)),
                ("head", JsValue::Number(head_long)),
                ("delta", JsValue::Number(head_long - base_long)),
            ]),
        ),
        ("topChanges", JsValue::Array(top_changes)),
    ]);
    let base_spans = base.get("spanSummary").filter(|value| value.truthy());
    let head_spans = head.get("spanSummary").filter(|value| value.truthy());
    if let (Some(base_spans), Some(head_spans)) = (base_spans, head_spans) {
        let before = base_spans
            .get("criticalPath")
            .filter(|value| value.truthy())
            .map(|path| nonzero(path.get("totalMs")))
            .unwrap_or(0.0);
        let after = head_spans
            .get("criticalPath")
            .filter(|value| value.truthy())
            .map(|path| nonzero(path.get("totalMs")))
            .unwrap_or(0.0);
        let delta = round_to(after - before, 2);
        let base_path_spans = base_spans
            .get("criticalPath")
            .filter(|value| value.truthy())
            .map(|path| number_or_zero(path.get("spanCount")))
            .unwrap_or(0.0);
        let head_path_spans = head_spans
            .get("criticalPath")
            .filter(|value| value.truthy())
            .map(|path| number_or_zero(path.get("spanCount")))
            .unwrap_or(0.0);
        diff.insert(
            "criticalPath",
            JsValue::object([
                ("base", JsValue::Number(before)),
                ("head", JsValue::Number(after)),
                ("delta", JsValue::Number(delta)),
                ("baseSpans", JsValue::Number(base_path_spans)),
                ("headSpans", JsValue::Number(head_path_spans)),
            ]),
        );
        diff.insert(
            "spanCount",
            JsValue::object([
                (
                    "base",
                    JsValue::Number(number_or_zero(base_spans.get("spans"))),
                ),
                (
                    "head",
                    JsValue::Number(number_or_zero(head_spans.get("spans"))),
                ),
            ]),
        );
    }
    let base_export = base.get("spanExport").filter(|value| value.truthy());
    let head_export = head.get("spanExport").filter(|value| value.truthy());
    if base_export.is_some() || head_export.is_some() {
        let empty = JsValue::Object(Vec::new());
        let before = base_export.unwrap_or(&empty);
        let after = head_export.unwrap_or(&empty);
        let side = |value: &JsValue| -> JsValue {
            JsValue::object([
                ("total", JsValue::Number(number_or_zero(value.get("total")))),
                ("keep", JsValue::Number(number_or_zero(value.get("keep")))),
                (
                    "dropped",
                    JsValue::Number(number_or_zero(value.get("dropped"))),
                ),
                (
                    "strategy",
                    match value.get("strategy") {
                        Some(strategy) if strategy.truthy() => strategy.clone(),
                        _ => JsValue::Null,
                    },
                ),
            ])
        };
        let before_keep = number_or_zero(before.get("keep"));
        let after_keep = number_or_zero(after.get("keep"));
        let before_dropped = number_or_zero(before.get("dropped"));
        let after_dropped = number_or_zero(after.get("dropped"));
        diff.insert(
            "spanExport",
            JsValue::object([
                ("base", side(before)),
                ("head", side(after)),
                ("deltaKept", JsValue::Number(after_keep - before_keep)),
                (
                    "deltaDropped",
                    JsValue::Number(after_dropped - before_dropped),
                ),
            ]),
        );
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_trace_keeps_six_fields() {
        let trace = JsValue::from_json(&serde_json::json!({"traceEvents": []}));
        let summary = summarize_trace(&trace, &SummaryOptions::default());
        let keys: Vec<&str> = summary
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "events",
                "durationMs",
                "topCategories",
                "topNames",
                "longTasks",
                "longTaskCount"
            ]
        );
    }

    #[test]
    fn small_trace_reports_span_summary() {
        let trace = JsValue::from_json(&serde_json::json!({
            "traceEvents": [
                {"ph": "X", "name": "Task", "cat": "toplevel", "pid": 1, "tid": 1, "ts": 1_000_000, "dur": 30_000},
                {"ph": "X", "name": "Paint", "cat": "devtools.timeline", "pid": 1, "tid": 1, "ts": 1_010_000, "dur": 2_000}
            ]
        }));
        let summary = summarize_trace(&trace, &SummaryOptions::default());
        assert_eq!(summary.get("events").and_then(JsValue::as_f64), Some(2.0));
        assert_eq!(
            summary.get("durationMs").and_then(JsValue::as_f64),
            Some(10.0)
        );
        let spans = summary.get("spanSummary").unwrap();
        assert_eq!(spans.get("spans").and_then(JsValue::as_f64), Some(2.0));
        assert_eq!(spans.get("roots").and_then(JsValue::as_f64), Some(2.0));
        let sampling = summary.get("sampling").unwrap();
        assert_eq!(
            sampling.get("exceeds").and_then(JsValue::as_bool),
            Some(false)
        );
    }
}
