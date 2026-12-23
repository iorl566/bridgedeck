//! Span tree reconstruction from CDP trace events.
//!
//! Supports complete events (`X`), nested begin/end (`B`/`E`), instants (`I`),
//! async start/step/end (`S`/`T`/`F`), nestable async begin/end (`b`/`e`) and
//! metadata (`M`: process/thread names). The output mirrors the JavaScript
//! analyzer: stable ordering, `round(value, 2)` timings, unfinished spans kept
//! with `dur = null` rather than disguised as zero-length, and self time that
//! excludes children.

use std::collections::{HashMap, HashSet};

use crate::js::{format_number, js_number, js_string, round_to, JsValue};

const US_PER_MS: f64 = 1000.0;
const DEFAULT_MAX_SPANS: f64 = 20000.0;

/// Frame attribution of a span or event.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRef {
    /// Frame id, stringified the way JavaScript does; `None` is `null`.
    pub frame_id: Option<String>,
    /// Document URL (possibly empty).
    pub url: String,
}

impl FrameRef {
    /// `{frameId, url}`.
    pub fn to_js(&self) -> JsValue {
        JsValue::object([
            (
                "frameId",
                self.frame_id
                    .clone()
                    .map(JsValue::String)
                    .unwrap_or(JsValue::Null),
            ),
            ("url", JsValue::String(self.url.clone())),
        ])
    }
}

/// One span in the tree.
#[derive(Clone, Debug, Default)]
pub struct Span {
    /// Stable id (`s1`, `s2`, ... in creation order).
    pub id: String,
    /// Event name (`(anonymous)` when empty).
    pub name: String,
    /// Category text.
    pub cat: String,
    /// Phase (`X`, `B`, `S`, ...).
    pub ph: String,
    /// Process id.
    pub pid: Option<f64>,
    /// Thread id.
    pub tid: Option<f64>,
    /// Raw timestamp in microseconds.
    pub ts: Option<f64>,
    /// Duration in microseconds (`None` = unfinished).
    pub dur: Option<f64>,
    /// Timestamp in milliseconds, rounded to 2 digits.
    pub ts_ms: Option<f64>,
    /// Duration in milliseconds, rounded to 2 digits.
    pub dur_ms: Option<f64>,
    /// Exclusive time in milliseconds, rounded to 2 digits.
    pub self_ms: Option<f64>,
    /// Parent span id.
    pub parent_id: Option<String>,
    /// Child span ids (sorted by start).
    pub children: Vec<String>,
    /// Nesting depth.
    pub depth: i64,
    /// Frame attribution, if any.
    pub frame: Option<FrameRef>,
    /// Frame URL.
    pub url: String,
    /// Thread name from `thread_name` metadata.
    pub thread: Option<String>,
    /// Process name from `process_name` metadata.
    pub process: Option<String>,
    /// Async group key for `S`/`b` spans.
    pub async_group: Option<String>,
}

impl Span {
    /// Full span shape (`{...span, children}`), as kept in `trace.spans` and
    /// in the tree's `byId` map.
    fn full_js(&self, children: &[String]) -> JsValue {
        JsValue::object([
            ("id", JsValue::String(self.id.clone())),
            ("name", JsValue::String(self.name.clone())),
            ("cat", JsValue::String(self.cat.clone())),
            ("ph", JsValue::String(self.ph.clone())),
            ("pid", opt_number(self.pid)),
            ("tid", opt_number(self.tid)),
            ("ts", opt_number(self.ts)),
            ("dur", opt_number(self.dur)),
            ("tsMs", opt_number(self.ts_ms)),
            ("durMs", opt_number(self.dur_ms)),
            ("selfMs", opt_number(self.self_ms)),
            (
                "parentId",
                self.parent_id
                    .clone()
                    .map(JsValue::String)
                    .unwrap_or(JsValue::Null),
            ),
            (
                "children",
                JsValue::array(children.iter().cloned().map(JsValue::String)),
            ),
            ("depth", JsValue::Number(self.depth as f64)),
            (
                "frame",
                self.frame
                    .as_ref()
                    .map(FrameRef::to_js)
                    .unwrap_or(JsValue::Null),
            ),
            ("url", JsValue::String(self.url.clone())),
            ("thread", opt_string(self.thread.as_deref())),
            ("process", opt_string(self.process.as_deref())),
            (
                "asyncGroup",
                self.async_group
                    .clone()
                    .map(JsValue::String)
                    .unwrap_or(JsValue::Null),
            ),
        ])
    }
}

fn opt_number(value: Option<f64>) -> JsValue {
    match value {
        Some(number) => JsValue::Number(number),
        None => JsValue::Null,
    }
}

fn opt_string(value: Option<&str>) -> JsValue {
    match value {
        Some(text) => JsValue::String(text.to_string()),
        None => JsValue::Null,
    }
}

/// Options for [`build_span_tree`].
#[derive(Clone, Debug, Default)]
pub struct SpanOptions {
    /// Drop spans shorter than this from the public list (children stay attached).
    pub min_duration_ms: f64,
    /// Hard cap on created spans; reaching it sets `truncated`.
    pub max_spans: Option<f64>,
}

/// The reconstructed span forest plus its statistics.
#[derive(Clone, Debug, Default)]
pub struct SpanTree {
    /// Number of input events.
    pub events: usize,
    /// Public spans (filtered by `min_duration_ms`), in creation order.
    pub spans: Vec<Span>,
    /// All spans by id (unfiltered, with unfiltered children).
    pub by_id: HashMap<String, Span>,
    /// Public roots.
    pub roots: Vec<String>,
    /// Per-frame aggregates sorted by total duration.
    pub frames: Vec<FrameAggregate>,
    /// Process names in JavaScript property order.
    pub processes: Vec<(String, String)>,
    /// Thread names in insertion order.
    pub threads: Vec<(String, String)>,
    /// Span of the trace in milliseconds.
    pub duration_ms: f64,
    /// Earliest timestamp (microseconds).
    pub min_ts: Option<f64>,
    /// Latest end timestamp (microseconds).
    pub max_ts: Option<f64>,
    /// `stats.spans`.
    pub stats_spans: usize,
    /// `stats.dropped`.
    pub dropped: usize,
    /// `stats.truncated`.
    pub truncated: bool,
    /// `stats.unfinished` (over all spans).
    pub stats_unfinished: usize,
    /// `stats.filtered`.
    pub filtered: usize,
}

/// Per-frame aggregate used by the viewer's cross-frame section.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameAggregate {
    /// Frame id string.
    pub frame_id: String,
    /// Document URL.
    pub url: String,
    /// Number of spans attributed to the frame.
    pub count: usize,
    /// Sum of span durations.
    pub total_ms: f64,
}

/// Event metadata extracted from a `M` event.
struct Metadata {
    kind: &'static str,
    pid: f64,
    tid: f64,
    name: String,
}

/// `phaseOf`: `String(event.ph || event.phase).trim()`.
fn phase_of(event: &JsValue) -> String {
    let raw = match event.get("ph") {
        Some(value) if value.truthy() => value,
        _ => match event.get("phase") {
            Some(value) => value,
            None => &JsValue::Undefined,
        },
    };
    match raw {
        JsValue::Undefined | JsValue::Null => String::new(),
        other => js_string(other).trim().to_string(),
    }
}

fn metadata_of(event: &JsValue) -> Option<Metadata> {
    let phase = event
        .get("ph")
        .map(js_string)
        .unwrap_or_else(|| "undefined".to_string());
    if phase != "M" {
        return None;
    }
    let name = event.get("name").map(js_string).unwrap_or_default();
    let args = match event.get("args") {
        Some(value) if value.is_object() => value,
        _ => return None,
    };
    let arg_name = args
        .get("name")
        .filter(|value| value.truthy())
        .map(js_string);
    let Some(arg_name) = arg_name else {
        return None;
    };
    let pid = js_number(event.get("pid").unwrap_or(&JsValue::Undefined));
    let tid = js_number(event.get("tid").unwrap_or(&JsValue::Undefined));
    match name.as_str() {
        "process_name" => Some(Metadata {
            kind: "process",
            pid,
            tid,
            name: arg_name,
        }),
        "thread_name" => Some(Metadata {
            kind: "thread",
            pid,
            tid,
            name: arg_name,
        }),
        _ => None,
    }
}

/// `frameOfEvent`: extract frame attribution from the places different CDP
/// events put it.
pub fn frame_of_event(event: &JsValue) -> Option<FrameRef> {
    let empty = JsValue::Object(Vec::new());
    let args = match event.get("args") {
        Some(value) if value.is_object() => value,
        _ => &empty,
    };
    let data = match args.get("data") {
        Some(value) if value.is_object() => value,
        _ => args,
    };
    let frame_id = data
        .get("frame")
        .filter(|value| !value.is_nullish())
        .or_else(|| data.get("frameId").filter(|value| !value.is_nullish()))
        .or_else(|| data.get("frame_id").filter(|value| !value.is_nullish()))
        .or_else(|| args.get("frame").filter(|value| !value.is_nullish()));
    let url_text = ["url", "documentURL", "requestUrl"]
        .iter()
        .find_map(|key| data.get(key).filter(|value| value.truthy()))
        .map(js_string)
        .unwrap_or_default();
    let url_text = if url_text.is_empty() {
        args.get("url")
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_default()
    } else {
        url_text
    };
    if frame_id.is_none() && url_text.is_empty() {
        return None;
    }
    Some(FrameRef {
        frame_id: frame_id.map(js_string),
        url: url_text,
    })
}

fn number_or_null(event: &JsValue, key: &str) -> Option<f64> {
    let number = js_number(event.get(key).unwrap_or(&JsValue::Undefined));
    number.is_finite().then_some(number)
}

fn key_of_thread(pid: Option<f64>, tid: Option<f64>) -> String {
    let left = pid.map(format_number).unwrap_or_else(|| "null".to_string());
    let right = tid.map(format_number).unwrap_or_else(|| "null".to_string());
    format!("{left}:{right}")
}

fn key_of_async_from_cat(cat: &str, event: &JsValue) -> String {
    let id = event.get("id").map(js_array_join).unwrap_or_default();
    let id2 = match event.get("id2") {
        Some(value) if !value.is_nullish() => js_array_join(value),
        _ => String::new(),
    };
    format!("{cat}:{id}:{id2}")
}

/// `Array.prototype.join` conversion of one element: nullish becomes empty,
/// arrays recurse, everything else uses `String(value)`.
fn js_array_join(value: &JsValue) -> String {
    match value {
        JsValue::Undefined | JsValue::Null => String::new(),
        JsValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsValue::Undefined | JsValue::Null => String::new(),
                other => js_array_join(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => js_string(other),
    }
}

fn round_ms(value: f64) -> f64 {
    round_to(value, 2)
}

/// Build the span forest from a list of trace events.
pub fn build_span_tree(events: &[JsValue], options: &SpanOptions) -> SpanTree {
    let min_duration_ms = {
        let raw = options.min_duration_ms;
        if raw.is_nan() || raw == 0.0 {
            0.0
        } else if raw > 0.0 {
            raw
        } else {
            0.0
        }
    };
    let max_spans = match options.max_spans {
        Some(value) if value.is_finite() && value != 0.0 => value.max(1.0),
        _ => DEFAULT_MAX_SPANS,
    };
    let mut spans: Vec<Span> = Vec::new();
    let mut stacks: HashMap<String, Vec<usize>> = HashMap::new();
    let mut async_open: HashMap<String, Vec<usize>> = HashMap::new();
    let mut processes: Vec<(String, String)> = Vec::new();
    let mut threads: Vec<(String, String)> = Vec::new();
    let mut dropped = 0usize;
    let mut truncated = false;
    let mut min_ts: Option<f64> = None;
    let mut max_ts: Option<f64> = None;

    let thread_name =
        |threads: &[(String, String)], pid: Option<f64>, tid: Option<f64>| -> Option<String> {
            if tid.is_none() {
                return None;
            }
            let key = key_of_thread(pid, tid);
            threads
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.clone())
        };
    let process_name = |processes: &[(String, String)], pid: Option<f64>| -> Option<String> {
        let pid = pid?;
        let key = format_number(pid);
        processes
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.clone())
    };

    let create_span = |spans: &mut Vec<Span>,
                       truncated: &mut bool,
                       min_ts: &mut Option<f64>,
                       max_ts: &mut Option<f64>,
                       event: &JsValue,
                       processes: &[(String, String)],
                       threads: &[(String, String)]|
     -> Option<usize> {
        if spans.len() as f64 >= max_spans {
            *truncated = true;
            return None;
        }
        let ts = number_or_null(event, "ts");
        let dur = number_or_null(event, "dur");
        let pid = number_or_null(event, "pid");
        let tid = number_or_null(event, "tid");
        let frame = frame_of_event(event);
        let name = match event.get("name") {
            Some(value) if value.truthy() => js_string(value),
            _ => "(anonymous)".to_string(),
        };
        let cat = event
            .get("cat")
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_default();
        let span = Span {
            id: format!("s{}", spans.len() + 1),
            name,
            cat,
            ph: phase_of(event),
            pid,
            tid,
            ts,
            dur,
            ts_ms: ts.map(|value| round_ms(value / US_PER_MS)),
            dur_ms: dur.map(|value| round_ms(value / US_PER_MS)),
            self_ms: None,
            parent_id: None,
            children: Vec::new(),
            depth: 0,
            url: frame
                .as_ref()
                .map(|item| item.url.clone())
                .unwrap_or_default(),
            frame,
            thread: thread_name(threads, pid, tid),
            process: process_name(processes, pid),
            async_group: None,
        };
        spans.push(span);
        if let Some(ts) = ts {
            if min_ts.is_none() || ts < min_ts.unwrap() {
                *min_ts = Some(ts);
            }
            let end = dur.map(|value| ts + value).unwrap_or(ts);
            if max_ts.is_none() || end > max_ts.unwrap() {
                *max_ts = Some(end);
            }
        }
        Some(spans.len() - 1)
    };

    for event in events {
        if !event.is_object() && !event.is_array() {
            continue;
        }
        if let Some(meta) = metadata_of(event) {
            if meta.kind == "process" && meta.pid.is_finite() {
                let key = format_number(meta.pid);
                match processes.iter_mut().find(|(name, _)| *name == key) {
                    Some((_, value)) => *value = meta.name.clone(),
                    None => processes.push((key, meta.name.clone())),
                }
            }
            if meta.kind == "thread" && meta.pid.is_finite() && meta.tid.is_finite() {
                let key = format!("{}:{}", format_number(meta.pid), format_number(meta.tid));
                match threads.iter_mut().find(|(name, _)| *name == key) {
                    Some((_, value)) => *value = meta.name.clone(),
                    None => threads.push((key, meta.name)),
                }
            }
            continue;
        }
        let phase = phase_of(event);
        if phase.is_empty() {
            continue;
        }
        let ts = number_or_null(event, "ts");
        let pid = number_or_null(event, "pid");
        let tid = number_or_null(event, "tid");
        let thread_key = key_of_thread(pid, tid);
        let stack_index = {
            let stack = stacks.get(&thread_key);
            stack.and_then(|items| items.last().copied())
        };
        let parent_at_top = |spans: &[Span]| -> Option<(String, Option<String>)> {
            stack_index.map(|index| (spans[index].id.clone(), spans[index].async_group.clone()))
        };

        if phase == "X" {
            let Some(index) = create_span(
                &mut spans,
                &mut truncated,
                &mut min_ts,
                &mut max_ts,
                event,
                &processes,
                &threads,
            ) else {
                continue;
            };
            if spans[index].dur.is_none() {
                spans[index].dur = Some(0.0);
            }
            if let Some((parent_id, group)) = parent_at_top(&spans) {
                spans[index].parent_id = Some(parent_id);
                spans[index].async_group = group;
            }
            continue;
        }
        if phase == "B" {
            let Some(index) = create_span(
                &mut spans,
                &mut truncated,
                &mut min_ts,
                &mut max_ts,
                event,
                &processes,
                &threads,
            ) else {
                continue;
            };
            if let Some((parent_id, group)) = parent_at_top(&spans) {
                spans[index].parent_id = Some(parent_id);
                spans[index].async_group = group;
            }
            stacks.entry(thread_key).or_default().push(index);
            continue;
        }
        if phase == "E" {
            let open = stacks.get_mut(&thread_key).and_then(Vec::pop);
            let Some(open_index) = open else {
                dropped += 1;
                continue;
            };
            if let Some(span) = spans.get_mut(open_index) {
                if span.dur.is_none() {
                    if let (Some(end), Some(start)) = (ts, span.ts) {
                        span.dur = Some((end - start).max(0.0));
                    }
                }
            }
            continue;
        }
        if phase == "I" {
            let Some(index) = create_span(
                &mut spans,
                &mut truncated,
                &mut min_ts,
                &mut max_ts,
                event,
                &processes,
                &threads,
            ) else {
                continue;
            };
            spans[index].dur = Some(0.0);
            if let Some((parent_id, _)) = parent_at_top(&spans) {
                spans[index].parent_id = Some(parent_id);
            }
            continue;
        }
        if phase == "S" {
            let Some(index) = create_span(
                &mut spans,
                &mut truncated,
                &mut min_ts,
                &mut max_ts,
                event,
                &processes,
                &threads,
            ) else {
                continue;
            };
            let key = key_of_async_from_cat(&spans[index].cat, event);
            async_open.entry(key.clone()).or_default().push(index);
            spans[index].async_group = Some(key);
            let stack_pid = stack_index.and_then(|open| spans[open].pid);
            if let Some((parent_id, _)) = parent_at_top(&spans) {
                if stack_pid == spans[index].pid {
                    spans[index].parent_id = Some(parent_id);
                }
            }
            continue;
        }
        if phase == "T" {
            let cat = event
                .get("cat")
                .map(|value| match value {
                    JsValue::Undefined | JsValue::Null => String::new(),
                    other => js_string(other),
                })
                .unwrap_or_default();
            let key = key_of_async_from_cat(&cat, event);
            let Some(open) = async_open.get(&key).and_then(|group| group.last().copied()) else {
                dropped += 1;
                continue;
            };
            if let Some(span) = spans.get_mut(open) {
                if span.dur.is_none() {
                    if let (Some(end), Some(start)) = (ts, span.ts) {
                        span.dur = Some((end - start).max(0.0));
                    }
                }
            }
            continue;
        }
        if phase == "F" {
            let cat = event
                .get("cat")
                .map(|value| match value {
                    JsValue::Undefined | JsValue::Null => String::new(),
                    other => js_string(other),
                })
                .unwrap_or_default();
            let key = key_of_async_from_cat(&cat, event);
            let Some(open) = async_open.get_mut(&key).and_then(Vec::pop) else {
                dropped += 1;
                continue;
            };
            if let Some(span) = spans.get_mut(open) {
                if span.dur.is_none() {
                    if let (Some(end), Some(start)) = (ts, span.ts) {
                        span.dur = Some((end - start).max(0.0));
                    }
                }
            }
            if async_open.get(&key).is_some_and(Vec::is_empty) {
                async_open.remove(&key);
            }
            continue;
        }
        if phase == "b" {
            let Some(index) = create_span(
                &mut spans,
                &mut truncated,
                &mut min_ts,
                &mut max_ts,
                event,
                &processes,
                &threads,
            ) else {
                continue;
            };
            spans[index].dur = Some(0.0);
            let key = key_of_async_from_cat(&spans[index].cat, event);
            async_open.entry(key.clone()).or_default().push(index);
            spans[index].async_group = Some(key);
            if let Some((parent_id, _)) = parent_at_top(&spans) {
                spans[index].parent_id = Some(parent_id);
            }
            continue;
        }
        if phase == "e" {
            let cat = event
                .get("cat")
                .map(|value| match value {
                    JsValue::Undefined | JsValue::Null => String::new(),
                    other => js_string(other),
                })
                .unwrap_or_default();
            let key = key_of_async_from_cat(&cat, event);
            let Some(open) = async_open.get_mut(&key).and_then(Vec::pop) else {
                dropped += 1;
                continue;
            };
            if let Some(span) = spans.get_mut(open) {
                if let (Some(end), Some(start)) = (ts, span.ts) {
                    let previous = span.dur.unwrap_or(0.0);
                    span.dur = Some(previous.max(end - start));
                }
            }
            if async_open.get(&key).is_some_and(Vec::is_empty) {
                async_open.remove(&key);
            }
            continue;
        }
        dropped += 1;
    }

    // Parent links, roots and children (children sorted by start time).
    let mut roots: Vec<String> = Vec::new();
    let mut child_map: HashMap<String, Vec<String>> = HashMap::new();
    let known_ids: HashSet<String> = spans.iter().map(|span| span.id.clone()).collect();
    for span in &spans {
        match &span.parent_id {
            Some(parent_id) if known_ids.contains(parent_id) => {
                child_map
                    .entry(parent_id.clone())
                    .or_default()
                    .push(span.id.clone());
            }
            _ => roots.push(span.id.clone()),
        }
    }
    for (_, children) in child_map.iter_mut() {
        children.sort_by(|left, right| {
            let ts_of = |id: &str| -> f64 {
                spans
                    .iter()
                    .find(|span| span.id == id)
                    .and_then(|span| span.ts)
                    .unwrap_or(0.0)
            };
            let left_ts = ts_of(left);
            let right_ts = ts_of(right);
            left_ts.total_cmp(&right_ts)
        });
    }
    for span in &mut spans {
        span.children = child_map.get(&span.id).cloned().unwrap_or_default();
    }

    // Depth and self time; unfinished spans contribute zero duration.
    fn visit(
        id: &str,
        depth: i64,
        spans: &mut [Span],
        index: &HashMap<String, usize>,
        child_map: &HashMap<String, Vec<String>>,
    ) -> f64 {
        let Some(position) = index.get(id).copied() else {
            return 0.0;
        };
        spans[position].depth = depth;
        let children = child_map.get(id).cloned().unwrap_or_default();
        let mut child_duration = 0.0;
        for child in &children {
            child_duration += visit(child, depth + 1, spans, index, child_map);
        }
        let duration = spans[position].dur.unwrap_or(0.0);
        spans[position].dur_ms = spans[position].dur.map(|value| round_ms(value / US_PER_MS));
        spans[position].self_ms = Some(round_ms((duration - child_duration).max(0.0) / US_PER_MS));
        duration
    }
    let span_index: HashMap<String, usize> = spans
        .iter()
        .enumerate()
        .map(|(position, span)| (span.id.clone(), position))
        .collect();
    for root in &roots {
        visit(root, 0, &mut spans, &span_index, &child_map);
    }
    // `byId` holds the same span objects as the list, so it is built after
    // depth/self time are known.
    let by_id: HashMap<String, Span> = spans
        .iter()
        .map(|span| (span.id.clone(), span.clone()))
        .collect();

    // Duration filter (public list only; parent/child relations stay).
    let include = |span: &Span| -> bool {
        if min_duration_ms > 0.0 {
            if let Some(duration) = span.dur {
                if duration / US_PER_MS < min_duration_ms {
                    return false;
                }
            }
        }
        true
    };
    let include_ids: HashSet<String> = spans
        .iter()
        .filter(|span| include(span))
        .map(|span| span.id.clone())
        .collect();
    let public_spans: Vec<Span> = spans
        .iter()
        .filter(|span| include_ids.contains(&span.id))
        .map(|span| {
            let mut clone = span.clone();
            clone.children = span
                .children
                .iter()
                .filter(|id| include_ids.contains(*id))
                .cloned()
                .collect();
            clone
        })
        .collect();

    // Cross-frame aggregates.
    let mut frame_map: Vec<FrameAggregate> = Vec::new();
    for span in &public_spans {
        let Some(frame) = &span.frame else {
            continue;
        };
        let Some(frame_id) = &frame.frame_id else {
            continue;
        };
        if frame_id.is_empty() {
            continue;
        }
        let position = match frame_map.iter().position(|item| item.frame_id == *frame_id) {
            Some(position) => position,
            None => {
                frame_map.push(FrameAggregate {
                    frame_id: frame_id.clone(),
                    url: frame.url.clone(),
                    count: 0,
                    total_ms: 0.0,
                });
                frame_map.len() - 1
            }
        };
        let record = &mut frame_map[position];
        record.count += 1;
        record.total_ms = round_ms(record.total_ms + span.dur_ms.unwrap_or(0.0));
        if record.url.is_empty() && !frame.url.is_empty() {
            record.url = frame.url.clone();
        }
    }
    frame_map.sort_by(|left, right| right.total_ms.total_cmp(&left.total_ms));

    let duration_ms = match (min_ts, max_ts) {
        (Some(min), Some(max)) => round_ms((max - min) / US_PER_MS),
        _ => 0.0,
    };
    let unfinished = spans.iter().filter(|span| span.dur.is_none()).count();
    let filtered = spans.len() - public_spans.len();
    let stats_spans = public_spans.len();
    let public_roots: Vec<String> = roots
        .iter()
        .filter(|id| include_ids.contains(*id))
        .cloned()
        .collect();

    // Processes in JavaScript property order (integer-like keys ascending).
    let mut process_order: Vec<(String, String)> = processes.clone();
    process_order.sort_by(|left, right| {
        let left_index = array_index_key(&left.0);
        let right_index = array_index_key(&right.0);
        match (left_index, right_index) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
    SpanTree {
        events: events.len(),
        spans: public_spans,
        by_id,
        roots: public_roots,
        frames: frame_map,
        processes: process_order,
        threads,
        duration_ms,
        min_ts,
        max_ts,
        stats_spans,
        dropped,
        truncated,
        stats_unfinished: unfinished,
        filtered,
    }
}

fn array_index_key(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value: u64 = key.parse().ok()?;
    if value > 4_294_967_294 {
        return None;
    }
    u32::try_from(value).ok()
}

/// `publicSpan`: the compact span shape used by lists, critical paths and
/// query results (`phase` instead of `ph`, `children` as a count).
pub fn public_span(span: &Span, tree: &SpanTree) -> JsValue {
    let parent = span.parent_id.as_ref().and_then(|id| tree.by_id.get(id));
    JsValue::object([
        ("id", JsValue::String(span.id.clone())),
        ("name", JsValue::String(span.name.clone())),
        ("cat", JsValue::String(span.cat.clone())),
        ("phase", JsValue::String(span.ph.clone())),
        ("tsMs", opt_number(span.ts_ms)),
        ("durMs", opt_number(span.dur_ms)),
        ("selfMs", opt_number(span.self_ms)),
        ("depth", JsValue::Number(span.depth as f64)),
        (
            "parentId",
            span.parent_id
                .clone()
                .map(JsValue::String)
                .unwrap_or(JsValue::Null),
        ),
        (
            "parentName",
            parent
                .map(|item| JsValue::String(item.name.clone()))
                .unwrap_or(JsValue::Null),
        ),
        ("children", JsValue::Number(span.children.len() as f64)),
        (
            "frame",
            span.frame
                .as_ref()
                .map(FrameRef::to_js)
                .unwrap_or(JsValue::Null),
        ),
        ("url", JsValue::String(span.url.clone())),
        ("thread", opt_string(span.thread.as_deref())),
        ("process", opt_string(span.process.as_deref())),
        ("unfinished", JsValue::Bool(span.dur.is_none())),
    ])
}

/// `{...span, children}`: the internal span shape that `trace.spans` stores
/// (children listed by id) and that `selectSpansForExport` maps back.
pub fn full_span(span: &Span) -> JsValue {
    span.full_js(&span.children)
}

/// Query options; default order is `duration`, limit 200, offset 0.
#[derive(Clone, Debug, Default)]
pub struct QueryOptions {
    /// Exact name match.
    pub name: Option<String>,
    /// Case-insensitive name substring.
    pub name_includes: Option<String>,
    /// Case-insensitive category substring.
    pub category: Option<String>,
    /// Exact phase (case-insensitive).
    pub phase: Option<String>,
    /// Frame id match.
    pub frame_id: Option<String>,
    /// URL substring.
    pub url_contains: Option<String>,
    /// Process name substring.
    pub process_name: Option<String>,
    /// Thread name substring.
    pub thread_name: Option<String>,
    /// Minimum duration in milliseconds.
    pub min_duration_ms: Option<f64>,
    /// Maximum duration in milliseconds.
    pub max_duration_ms: Option<f64>,
    /// Only unfinished spans.
    pub unfinished: bool,
    /// `start` | `duration` | `self` | `depth`.
    pub order: Option<String>,
    /// Page size (1..=5000).
    pub limit: Option<f64>,
    /// Offset into the matched list.
    pub offset: Option<f64>,
}

/// Query spans: filter, sort and paginate.
pub fn query_spans(tree: &SpanTree, options: &QueryOptions) -> JsValue {
    let limit = {
        let raw = options.limit.unwrap_or(0.0);
        let chosen = if raw.is_nan() || raw == 0.0 {
            200.0
        } else {
            raw
        };
        chosen.clamp(1.0, 5000.0)
    };
    let offset = {
        let raw = options.offset.unwrap_or(0.0);
        if raw.is_nan() || raw < 0.0 {
            0.0
        } else {
            raw
        }
    };
    let order = match options.order.as_deref() {
        Some("start") => "start",
        Some("self") => "self",
        Some("depth") => "depth",
        _ => "duration",
    };
    let needle = options.name.clone().unwrap_or_default();
    let includes = options
        .name_includes
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let category = options
        .category
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let phase = options.phase.as_deref().unwrap_or_default().to_uppercase();
    let frame_id = options.frame_id.clone().unwrap_or_default();
    let url_needle = options.url_contains.clone().unwrap_or_default();
    let process_name = options.process_name.clone().unwrap_or_default();
    let thread_name = options.thread_name.clone().unwrap_or_default();
    let min_duration = options.min_duration_ms;
    let max_duration = options.max_duration_ms;

    let mut matched: Vec<&Span> = Vec::new();
    for span in &tree.spans {
        if !needle.is_empty() && span.name != needle {
            continue;
        }
        if !includes.is_empty() && !span.name.to_lowercase().contains(&includes) {
            continue;
        }
        if !category.is_empty() && !span.cat.to_lowercase().contains(&category) {
            continue;
        }
        if !phase.is_empty() && span.ph.to_uppercase() != phase {
            continue;
        }
        if !frame_id.is_empty()
            && !span
                .frame
                .as_ref()
                .and_then(|frame| frame.frame_id.as_deref())
                .is_some_and(|id| id == frame_id)
        {
            continue;
        }
        if !url_needle.is_empty() && !span.url.contains(&url_needle) {
            continue;
        }
        if !process_name.is_empty()
            && !span
                .process
                .as_deref()
                .unwrap_or_default()
                .contains(&process_name)
        {
            continue;
        }
        if !thread_name.is_empty()
            && !span
                .thread
                .as_deref()
                .unwrap_or_default()
                .contains(&thread_name)
        {
            continue;
        }
        if options.unfinished && span.dur.is_some() {
            continue;
        }
        if let Some(minimum) = min_duration {
            if minimum.is_finite() && span.dur_ms.is_none_or(|value| value < minimum) {
                continue;
            }
        }
        if let Some(maximum) = max_duration {
            if maximum.is_finite() && span.dur_ms.unwrap_or(0.0) > maximum {
                continue;
            }
        }
        matched.push(span);
    }
    matched.sort_by(|left, right| match order {
        "start" => left.ts.unwrap_or(0.0).total_cmp(&right.ts.unwrap_or(0.0)),
        "self" => right
            .self_ms
            .unwrap_or(0.0)
            .total_cmp(&left.self_ms.unwrap_or(0.0)),
        "depth" => right.depth.cmp(&left.depth),
        _ => right
            .dur_ms
            .unwrap_or(0.0)
            .total_cmp(&left.dur_ms.unwrap_or(0.0)),
    });
    let total = matched.len();
    let start = offset as usize;
    let end = (offset + limit).min(total as f64) as usize;
    let page: Vec<&Span> = if start >= total {
        Vec::new()
    } else {
        matched[start..end].iter().copied().collect()
    };
    let page_len = page.len();
    let has_more = offset + (page_len as f64) < total as f64;
    JsValue::object([
        (
            "spans",
            JsValue::array(page.iter().map(|span| public_span(span, tree))),
        ),
        ("total", JsValue::Number(total as f64)),
        ("offset", JsValue::Number(offset)),
        ("limit", JsValue::Number(limit)),
        ("hasMore", JsValue::Bool(has_more)),
        (
            "nextOffset",
            if has_more {
                JsValue::Number(offset + page_len as f64)
            } else {
                JsValue::Null
            },
        ),
        ("truncated", JsValue::Bool(total > page_len)),
        ("scanned", JsValue::Number(tree.spans.len() as f64)),
    ])
}

/// `criticalPath`: the longest root-to-leaf chain.
///
/// `metric = "self"` sums exclusive times; `metric = "duration"` follows the
/// largest duration child at each level.
pub fn critical_path(tree: &SpanTree, metric: Option<&str>) -> JsValue {
    let metric = if metric == Some("duration") {
        "duration"
    } else {
        "self"
    };
    if tree.spans.is_empty() {
        return JsValue::object([
            ("spans", JsValue::Array(Vec::new())),
            ("totalMs", JsValue::Number(0.0)),
            ("spanCount", JsValue::Number(0.0)),
            ("metric", JsValue::String(metric.to_string())),
            ("framePath", JsValue::Array(Vec::new())),
        ]);
    }
    let weight_of = |span: &Span| -> f64 {
        let raw = span.self_ms.unwrap_or(0.0);
        if raw.is_nan() || raw < 0.0 {
            0.0
        } else {
            raw
        }
    };
    let duration_of = |span: &Span| -> f64 {
        let raw = span.dur_ms.unwrap_or(0.0);
        if raw.is_nan() || raw < 0.0 {
            0.0
        } else {
            raw
        }
    };
    let mut ids: Vec<String> = Vec::new();
    let mut total_ms = 0.0f64;
    if metric == "duration" {
        let mut root: Option<&Span> = None;
        for root_id in &tree.roots {
            let Some(span) = tree.by_id.get(root_id) else {
                continue;
            };
            if root.is_none() || duration_of(span) > duration_of(root.unwrap()) {
                root = Some(span);
            }
        }
        let mut cursor = root;
        while let Some(span) = cursor {
            ids.push(span.id.clone());
            let mut best: Option<&Span> = None;
            for child_id in &span.children {
                let Some(child) = tree.by_id.get(child_id) else {
                    continue;
                };
                if best.is_none() || duration_of(child) > duration_of(best.unwrap()) {
                    best = Some(child);
                }
            }
            cursor = best;
        }
        total_ms = root.map(duration_of).unwrap_or(0.0);
    } else {
        // Memoized longest-self chain, deepest choice winning ties by first child.
        let mut best: HashMap<String, (f64, Vec<String>)> = HashMap::new();
        fn score(
            id: &str,
            tree: &SpanTree,
            best: &mut HashMap<String, (f64, Vec<String>)>,
            weight_of: &dyn Fn(&Span) -> f64,
        ) -> (f64, Vec<String>) {
            if let Some(cached) = best.get(id) {
                return cached.clone();
            }
            let Some(span) = tree.by_id.get(id) else {
                best.insert(id.to_string(), (0.0, Vec::new()));
                return (0.0, Vec::new());
            };
            let mut best_child: Option<(f64, Vec<String>)> = None;
            for child_id in &span.children {
                let candidate = score(child_id, tree, best, weight_of);
                if best_child
                    .as_ref()
                    .is_none_or(|current| candidate.0 > current.0)
                {
                    best_child = Some(candidate);
                }
            }
            let mut path = vec![id.to_string()];
            let mut total = weight_of(span);
            if let Some((child_score, child_path)) = &best_child {
                path.extend(child_path.iter().cloned());
                total += child_score;
            }
            best.insert(id.to_string(), (total, path.clone()));
            (total, path)
        }
        let mut winner: Option<(f64, Vec<String>)> = None;
        for root_id in &tree.roots {
            let candidate = score(root_id, tree, &mut best, &weight_of);
            if winner
                .as_ref()
                .is_none_or(|current| candidate.0 > current.0)
            {
                winner = Some(candidate);
            }
        }
        if let Some((total, path)) = winner {
            ids = path;
            total_ms = total;
        }
    }
    let spans: Vec<JsValue> = ids
        .iter()
        .filter_map(|id| {
            let span = tree.by_id.get(id)?;
            Some(public_span(span, tree))
        })
        .collect();
    let mut frame_path: Vec<JsValue> = Vec::new();
    let mut seen_frames: HashSet<String> = HashSet::new();
    for id in &ids {
        let Some(span) = tree.by_id.get(id) else {
            continue;
        };
        let Some(frame_id) = span
            .frame
            .as_ref()
            .and_then(|frame| frame.frame_id.as_deref())
        else {
            continue;
        };
        if frame_id.is_empty() || !seen_frames.insert(frame_id.to_string()) {
            continue;
        }
        frame_path.push(JsValue::String(frame_id.to_string()));
    }
    JsValue::object([
        ("spans", JsValue::Array(spans.iter().cloned().collect())),
        ("totalMs", JsValue::Number(round_ms(total_ms))),
        ("spanCount", JsValue::Number(spans.len() as f64)),
        ("metric", JsValue::String(metric.to_string())),
        ("framePath", JsValue::Array(frame_path)),
    ])
}

fn record_entry(map: &mut Vec<(String, (usize, f64, f64))>, key: &str, dur_ms: f64, self_ms: f64) {
    match map.iter_mut().find(|(name, _)| name == key) {
        Some((_, record)) => {
            record.0 += 1;
            record.1 = round_ms(record.1 + dur_ms);
            record.2 = round_ms(record.2 + self_ms);
        }
        None => map.push((key.to_string(), (1, round_ms(dur_ms), round_ms(self_ms)))),
    }
}

fn top_records(map: Vec<(String, (usize, f64, f64))>, top: usize) -> Vec<JsValue> {
    let mut list = map;
    list.sort_by(|left, right| {
        right
            .1
             .2
            .total_cmp(&left.1 .2)
            .then_with(|| right.1 .0.cmp(&left.1 .0))
    });
    list.into_iter()
        .take(top)
        .map(|(key, (count, total_ms, self_ms))| {
            JsValue::object([
                ("key", JsValue::String(key)),
                ("count", JsValue::Number(count as f64)),
                ("totalMs", JsValue::Number(total_ms)),
                ("selfMs", JsValue::Number(self_ms)),
            ])
        })
        .collect()
}

/// `summarizeSpans`: distributions, top spans and the critical path.
pub fn summarize_spans(tree: &SpanTree, top: Option<f64>, metric: Option<&str>) -> JsValue {
    let top = {
        let raw = top.unwrap_or(10.0);
        let chosen = if raw.is_nan() || raw == 0.0 {
            10.0
        } else {
            raw
        };
        chosen.clamp(1.0, 100.0) as usize
    };
    let mut by_name: Vec<(String, (usize, f64, f64))> = Vec::new();
    let mut by_category: Vec<(String, (usize, f64, f64))> = Vec::new();
    let mut by_phase: Vec<(String, (usize, f64, f64))> = Vec::new();
    let mut by_frame: Vec<(String, (usize, f64, f64))> = Vec::new();
    let mut self_total = 0.0f64;
    for span in &tree.spans {
        self_total += span.self_ms.unwrap_or(0.0);
        let name = span.name.clone();
        let category = if span.cat.is_empty() {
            "(none)".to_string()
        } else {
            span.cat.clone()
        };
        let phase = if span.ph.is_empty() {
            "?".to_string()
        } else {
            span.ph.clone()
        };
        let frame_key = span
            .frame
            .as_ref()
            .and_then(|frame| frame.frame_id.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "(none)".to_string());
        let dur = span.dur_ms.unwrap_or(0.0);
        let self_time = span.self_ms.unwrap_or(0.0);
        record_entry(&mut by_name, &name, dur, self_time);
        record_entry(&mut by_category, &category, dur, self_time);
        record_entry(&mut by_phase, &phase, dur, self_time);
        record_entry(&mut by_frame, &frame_key, dur, self_time);
    }
    let mut longest: Vec<&Span> = tree.spans.iter().collect();
    longest.sort_by(|left, right| {
        right
            .dur_ms
            .unwrap_or(0.0)
            .total_cmp(&left.dur_ms.unwrap_or(0.0))
    });
    let top_spans: Vec<JsValue> = longest
        .into_iter()
        .take(top)
        .map(|span| public_span(span, tree))
        .collect();
    let path = critical_path(tree, metric);
    let path_spans: Vec<JsValue> = path
        .get("spans")
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .map(|span| {
                    JsValue::object([
                        ("name", span.get("name").cloned().unwrap_or(JsValue::Null)),
                        ("cat", span.get("cat").cloned().unwrap_or(JsValue::Null)),
                        ("durMs", span.get("durMs").cloned().unwrap_or(JsValue::Null)),
                        (
                            "selfMs",
                            span.get("selfMs").cloned().unwrap_or(JsValue::Null),
                        ),
                        ("frame", span.get("frame").cloned().unwrap_or(JsValue::Null)),
                    ])
                })
                .collect()
        })
        .unwrap_or_default();
    JsValue::object([
        ("events", JsValue::Number(tree.events as f64)),
        ("spans", JsValue::Number(tree.stats_spans as f64)),
        ("roots", JsValue::Number(tree.roots.len() as f64)),
        ("durationMs", JsValue::Number(tree.duration_ms)),
        ("unfinished", JsValue::Number(tree.stats_unfinished as f64)),
        ("truncated", JsValue::Bool(tree.truncated)),
        ("dropped", JsValue::Number(tree.dropped as f64)),
        ("selfTotalMs", JsValue::Number(round_ms(self_total))),
        ("byName", JsValue::Array(top_records(by_name, top))),
        ("byCategory", JsValue::Array(top_records(by_category, top))),
        ("byPhase", JsValue::Array(top_records(by_phase, top))),
        ("byFrame", JsValue::Array(top_records(by_frame, top))),
        ("topSpans", JsValue::Array(top_spans)),
        (
            "criticalPath",
            JsValue::object([
                (
                    "totalMs",
                    path.get("totalMs").cloned().unwrap_or(JsValue::Number(0.0)),
                ),
                (
                    "spanCount",
                    path.get("spanCount")
                        .cloned()
                        .unwrap_or(JsValue::Number(0.0)),
                ),
                (
                    "metric",
                    path.get("metric").cloned().unwrap_or(JsValue::Null),
                ),
                (
                    "framePath",
                    path.get("framePath")
                        .cloned()
                        .unwrap_or(JsValue::Array(Vec::new())),
                ),
                ("path", JsValue::Array(path_spans)),
            ]),
        ),
        ("processCount", JsValue::Number(tree.processes.len() as f64)),
        ("threadCount", JsValue::Number(tree.threads.len() as f64)),
    ])
}

/// `spanSummary` as `buildTraceV3` stores it (a subset/reordering of
/// [`summarize_spans`]).
pub fn trace_v3_span_summary(tree: &SpanTree) -> JsValue {
    let summary = summarize_spans(tree, Some(10.0), None);
    let pick = |key: &str| summary.get(key).cloned().unwrap_or(JsValue::Null);
    JsValue::object([
        ("spans", pick("spans")),
        ("roots", pick("roots")),
        ("unfinished", pick("unfinished")),
        ("truncated", pick("truncated")),
        ("dropped", pick("dropped")),
        ("selfTotalMs", pick("selfTotalMs")),
        ("durationMs", pick("durationMs")),
        ("byPhase", pick("byPhase")),
        ("byFrame", pick("byFrame")),
        ("criticalPath", pick("criticalPath")),
    ])
}

/// `frameOfEvent` exposed for tests.
pub fn event_frames(event: &JsValue) -> Option<FrameRef> {
    frame_of_event(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(items: serde_json::Value) -> Vec<JsValue> {
        JsValue::from_json(&items)
            .as_array()
            .map(<[JsValue]>::to_vec)
            .unwrap_or_default()
    }

    #[test]
    fn nested_begin_end_builds_parent_links() {
        let tree = build_span_tree(
            &events(serde_json::json!([
                {"ph": "B", "name": "outer", "cat": "t", "pid": 1, "tid": 1, "ts": 1000},
                {"ph": "B", "name": "inner", "cat": "t", "pid": 1, "tid": 1, "ts": 2000},
                {"ph": "E", "name": "inner", "cat": "t", "pid": 1, "tid": 1, "ts": 3000},
                {"ph": "E", "name": "outer", "cat": "t", "pid": 1, "tid": 1, "ts": 5000},
                {"ph": "E", "name": "orphan", "cat": "t", "pid": 1, "tid": 1, "ts": 6000}
            ])),
            &SpanOptions::default(),
        );
        assert_eq!(tree.spans.len(), 2);
        assert_eq!(tree.dropped, 1);
        let outer = &tree.spans[0];
        assert_eq!(outer.dur, Some(4000.0));
        assert_eq!(outer.self_ms, Some(3.0));
        assert_eq!(outer.children, vec!["s2".to_string()]);
        let inner = &tree.spans[1];
        assert_eq!(inner.parent_id.as_deref(), Some("s1"));
        assert_eq!(inner.depth, 1);
    }

    #[test]
    fn async_pairs_and_metadata() {
        let tree = build_span_tree(
            &events(serde_json::json!([
                {"ph": "M", "name": "process_name", "pid": 7, "args": {"name": "Renderer"}},
                {"ph": "M", "name": "thread_name", "pid": 7, "tid": 2, "args": {"name": "Main"}},
                {"ph": "S", "name": "Async", "cat": "blink", "pid": 7, "tid": 2, "ts": 5000, "id": "a1"},
                {"ph": "F", "name": "Async", "cat": "blink", "pid": 7, "tid": 2, "ts": 9000, "id": "a1"}
            ])),
            &SpanOptions::default(),
        );
        assert_eq!(tree.spans.len(), 1);
        assert_eq!(tree.spans[0].dur, Some(4000.0));
        assert_eq!(tree.spans[0].process.as_deref(), Some("Renderer"));
        assert_eq!(tree.spans[0].thread.as_deref(), Some("Main"));
        assert_eq!(tree.spans[0].async_group.as_deref(), Some("blink:a1:"));
        assert_eq!(
            tree.processes,
            vec![("7".to_string(), "Renderer".to_string())]
        );
        assert_eq!(tree.threads, vec![("7:2".to_string(), "Main".to_string())]);
    }

    #[test]
    fn critical_path_prefers_exclusive_time() {
        let tree = build_span_tree(
            &events(serde_json::json!([
                {"ph": "X", "name": "Task", "cat": "toplevel", "pid": 1, "tid": 1, "ts": 1_000_000, "dur": 30_000},
                {"ph": "X", "name": "Paint", "cat": "devtools.timeline", "pid": 1, "tid": 1, "ts": 1_010_000, "dur": 2_000}
            ])),
            &SpanOptions::default(),
        );
        let path = critical_path(&tree, None);
        assert_eq!(path.get("totalMs").and_then(JsValue::as_f64), Some(30.0));
        let summary = summarize_spans(&tree, Some(10.0), None);
        assert_eq!(summary.get("spans").and_then(JsValue::as_f64), Some(2.0));
        assert_eq!(summary.get("roots").and_then(JsValue::as_f64), Some(2.0));
        let critical = summary.get("criticalPath").unwrap();
        assert_eq!(
            critical.get("totalMs").and_then(JsValue::as_f64),
            Some(30.0)
        );
    }
}
