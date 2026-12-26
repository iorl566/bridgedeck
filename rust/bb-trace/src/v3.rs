//! Trace v3 construction from a recording.
//!
//! A recording is the flat event list the browser records (`{events: [...]}`).
//! [`build_trace_v3`] turns it into the replayable Trace v3 document:
//! before/after state references, a cross-frame registry, explicit or
//! explicitly-inferred causal chains, and (when the recording carries CDP
//! `traceEvents`) the span summary, critical path and export budget evidence.

use std::collections::HashSet;

use crate::budget::{
    compact_trace, plan_to_js, plan_trace_export, sample_trace_events, PlanOptions, SampleOptions,
};
use crate::js::{js_number, js_string, to_pretty, utf16_slice_value, JsValue};
use crate::spans::{
    build_span_tree, critical_path, query_spans, summarize_spans, SpanOptions, SpanTree,
};

/// Trace schema version.
pub const TRACE_VERSION: f64 = 3.0;
/// Recorder VOM format version.
pub const VOM_FORMAT_VERSION: f64 = 1.0;
/// Default recorder CLI version written into `recorder.cli` when none is given.
pub const DEFAULT_CLI_VERSION: &str = "0.1.1";

/// Options for [`build_trace_v3`]; the CLI record export passes none.
#[derive(Clone, Debug, Default)]
pub struct BuildOptions {
    /// `recorder.cli` value.
    pub cli: Option<String>,
    /// Event cap for sampling `recording.traceEvents`.
    pub max_trace_events: Option<f64>,
    /// Span node cap while building the span tree.
    pub max_span_nodes: Option<f64>,
    /// Span export selection cap.
    pub max_export_spans: Option<f64>,
    /// Total byte budget for the exported trace.
    pub max_export_bytes: Option<f64>,
    /// Step cap for export compaction.
    pub max_export_steps: Option<f64>,
    /// Sampling strategy.
    pub sampling_strategy: Option<String>,
    /// Sampling seed.
    pub sampling_seed: Option<String>,
}

/// Current wall clock in milliseconds.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `Date.prototype.toISOString` of a time value, with JavaScript's TimeClip.
pub fn iso_from_ms(millis: f64) -> String {
    let millis = millis.trunc() as i64;
    let (days, in_day) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    let (year, month, day) = civil_from_days(days);
    let year_text = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    format!(
        "{year_text}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000
    )
}

/// The proleptic Gregorian date of a day since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_term = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_term + 2) / 5 + 1;
    let month = if month_term < 10 {
        month_term + 3
    } else {
        month_term - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// `iso(value)`: a valid positive timestamp becomes ISO text; anything else
/// (missing, zero, negative, non-numeric) falls back to the current time.
fn iso(value: Option<&JsValue>) -> String {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if !number.is_finite() || number <= 0.0 {
        return iso_from_ms(now_ms());
    }
    iso_from_ms(number)
}

fn truthy<'a>(value: Option<&'a JsValue>) -> Option<&'a JsValue> {
    value.filter(|item| item.truthy())
}

/// `Number(event.frameId)` is a positive integer, used as a frame key.
fn frame_id_of(value: Option<&JsValue>) -> Option<i64> {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() && number.fract() == 0.0 && number > 0.0 {
        Some(number as i64)
    } else {
        None
    }
}

/// `targetOf(event)`: target description in the field order the JSON uses.
fn target_of(event: &JsValue) -> JsValue {
    let mut target = JsValue::Object(Vec::new());
    if let Some(value) = truthy(event.get("ref")) {
        target.insert("ref", JsValue::String(js_string(value)));
    }
    if let Some(value) = truthy(event.get("selector")) {
        target.insert("selector", JsValue::String(js_string(value)));
    }
    if let Some(value) = truthy(event.get("role")) {
        target.insert("role", JsValue::String(js_string(value)));
    } else if let Some(value) = truthy(event.get("tag")) {
        target.insert("role", JsValue::String(js_string(value).to_lowercase()));
    }
    if let Some(value) = truthy(event.get("name")) {
        target.insert("name", JsValue::String(js_string(value)));
    } else if let Some(value) = truthy(event.get("text")) {
        target.insert("name", utf16_slice_value(&js_string(value), 0, 120));
    } else if let Some(value) = truthy(event.get("selector")) {
        target.insert("name", utf16_slice_value(&js_string(value), 0, 120));
    }
    if let Some(value) = truthy(event.get("ctx")) {
        target.insert("ctx", JsValue::String(js_string(value)));
    }
    target
}

/// Maps a recorded event kind to a trace step operation.
fn op_for(kind: Option<&JsValue>) -> Option<&'static str> {
    let kind = match kind {
        Some(JsValue::String(text)) => text.as_str(),
        _ => return None,
    };
    match kind {
        "input" => Some("fill"),
        "press" => Some("press"),
        "tab-switch" | "window-switch" => Some("switch_tab"),
        "click" => Some("click"),
        "hover" => Some("hover"),
        "select" => Some("select"),
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct TraceFrame {
    frame_id: i64,
    parent_frame_id: Option<f64>,
    url: String,
    depth: f64,
    step_count: f64,
    state_count: f64,
}

impl TraceFrame {
    fn to_js(&self) -> JsValue {
        JsValue::object([
            ("frameId", JsValue::Number(self.frame_id as f64)),
            (
                "parentFrameId",
                match self.parent_frame_id {
                    Some(value) => JsValue::Number(value),
                    None => JsValue::Null,
                },
            ),
            ("url", JsValue::String(self.url.clone())),
            ("depth", JsValue::Number(self.depth)),
            ("stepCount", JsValue::Number(self.step_count)),
            ("stateCount", JsValue::Number(self.state_count)),
        ])
    }
}

struct FrameRegistry {
    frames: Vec<TraceFrame>,
}

impl FrameRegistry {
    fn new() -> Self {
        Self { frames: Vec::new() }
    }

    fn index_of(&self, frame_id: i64) -> Option<usize> {
        self.frames
            .iter()
            .position(|frame| frame.frame_id == frame_id)
    }

    fn ensure(&mut self, value: Option<&JsValue>) -> Option<usize> {
        let frame_id = frame_id_of(value)?;
        if let Some(index) = self.index_of(frame_id) {
            return Some(index);
        }
        self.frames.push(TraceFrame {
            frame_id,
            parent_frame_id: None,
            url: String::new(),
            depth: 0.0,
            step_count: 0.0,
            state_count: 0.0,
        });
        Some(self.frames.len() - 1)
    }

    fn has(&self, frame_id: i64) -> bool {
        self.index_of(frame_id).is_some()
    }

    fn get(&self, frame_id: i64) -> Option<&TraceFrame> {
        self.frames.iter().find(|frame| frame.frame_id == frame_id)
    }
}

/// Collect the cross-frame registry from recording frames, events and states.
fn collect_frames(recording: &JsValue, events: &[JsValue], states: &[JsValue]) -> FrameRegistry {
    let mut registry = FrameRegistry::new();
    let source_frames = recording
        .get("frames")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    for raw in source_frames {
        let frame_id = match raw.get("frameId") {
            Some(value) if !value.is_nullish() => Some(value),
            _ => raw.get("id"),
        };
        let Some(index) = registry.ensure(frame_id) else {
            continue;
        };
        let frame = &mut registry.frames[index];
        if let Some(parent) = raw.get("parentFrameId") {
            if !parent.is_nullish() {
                frame.parent_frame_id = Some(js_number(parent));
            }
        }
        if let Some(url) = truthy(raw.get("url")) {
            frame.url = js_string(url);
        }
        if let Some(depth) = raw.get("depth") {
            let number = js_number(depth);
            if number.is_finite() {
                frame.depth = number;
            }
        }
    }
    for event in events {
        let event_frame = event.get("frame").filter(|value| value.is_object());
        let candidates = [
            event.get("frameId"),
            event_frame.and_then(|frame| frame.get("frameId")),
        ];
        for candidate in candidates {
            let Some(index) = registry.ensure(candidate) else {
                continue;
            };
            let frame = &mut registry.frames[index];
            if let Some(url) = truthy(event_frame.and_then(|frame| frame.get("url"))) {
                if frame.url.is_empty() {
                    frame.url = js_string(url);
                }
            }
            if let Some(parent) = event_frame.and_then(|frame| frame.get("parentFrameId")) {
                if !parent.is_nullish() {
                    frame.parent_frame_id = Some(js_number(parent));
                }
            }
            frame.step_count += 1.0;
        }
    }
    for state in states {
        if let Some(index) = registry.ensure(state.get("frameId")) {
            registry.frames[index].state_count += 1.0;
        }
    }
    // Depth derives from the parent chain; a missing parent keeps depth 0.
    let snapshot: Vec<TraceFrame> = registry.frames.clone();
    for frame in &mut registry.frames {
        let mut depth = 0.0;
        let mut cursor = frame.clone();
        let mut seen: HashSet<i64> = HashSet::from([frame.frame_id]);
        while let Some(parent_id) = cursor.parent_frame_id {
            if !parent_id.is_finite() || parent_id.fract() != 0.0 {
                break;
            }
            let Some(parent) = snapshot
                .iter()
                .find(|item| item.frame_id == parent_id as i64)
            else {
                break;
            };
            if !seen.insert(parent.frame_id) {
                break;
            }
            depth += 1.0;
            cursor = parent.clone();
        }
        frame.depth = depth;
    }
    registry
}

/// Build causal chains from explicit `causedBy` edges, or one inferred chain.
fn build_causal_chains(steps: &[(i64, Vec<i64>)]) -> JsValue {
    let by_step: HashSet<i64> = steps.iter().map(|(id, _)| *id).collect();
    let mut edges: Vec<(i64, i64)> = Vec::new();
    for (id, causes) in steps {
        for cause in causes {
            if by_step.contains(cause) {
                edges.push((*cause, *id));
            }
        }
    }
    if edges.is_empty() {
        if steps.is_empty() {
            return JsValue::Array(Vec::new());
        }
        return JsValue::array([JsValue::object([
            ("id", JsValue::String("chain-linear".to_string())),
            (
                "steps",
                JsValue::array(steps.iter().map(|(id, _)| JsValue::Number(*id as f64))),
            ),
            ("inferred", JsValue::Bool(true)),
            (
                "reason",
                JsValue::String("no-explicit-causality".to_string()),
            ),
        ])]);
    }
    let mut consumed: HashSet<(i64, i64)> = HashSet::new();
    let mut merged: Vec<JsValue> = Vec::new();
    for edge in &edges {
        if consumed.contains(edge) {
            continue;
        }
        consumed.insert(*edge);
        let mut chain = vec![edge.0, edge.1];
        let mut extended = true;
        while extended {
            extended = false;
            let tail = *chain.last().unwrap_or(&0);
            for candidate in &edges {
                if consumed.contains(candidate) || candidate.0 != tail {
                    continue;
                }
                consumed.insert(*candidate);
                chain.push(candidate.1);
                extended = true;
            }
        }
        merged.push(JsValue::object([
            ("id", JsValue::String(format!("chain-{}", merged.len() + 1))),
            (
                "steps",
                JsValue::array(chain.iter().map(|id| JsValue::Number(*id as f64))),
            ),
            ("inferred", JsValue::Bool(false)),
        ]));
    }
    JsValue::Array(merged)
}

/// A state snapshot created while building the trace.
struct StateBuilder {
    states: Vec<JsValue>,
    seq: i64,
}

impl StateBuilder {
    fn new() -> Self {
        Self {
            states: Vec::new(),
            seq: 0,
        }
    }

    fn add(&mut self, event: &JsValue, recording_url: &JsValue, at: Option<&JsValue>) -> String {
        self.seq += 1;
        let id = format!("s{}", self.seq);
        let at_value = truthy(event.get("at"))
            .or_else(|| truthy(event.get("ts")))
            .or(at);
        let url_value = truthy(event.get("stateUrl"))
            .or_else(|| truthy(event.get("url")))
            .or_else(|| truthy(Some(recording_url)))
            .map(js_string)
            .unwrap_or_default();
        let mut state = JsValue::object([
            ("id", JsValue::String(id.clone())),
            ("at", JsValue::String(iso(at_value))),
            ("url", JsValue::String(url_value)),
        ]);
        if let Some(title) = event.get("title") {
            if !matches!(title, JsValue::Undefined) {
                state.insert("title", JsValue::String(js_string(title)));
            }
        }
        state.insert(
            "body",
            JsValue::String(
                truthy(event.get("observation"))
                    .map(js_string)
                    .unwrap_or_default(),
            ),
        );
        state.insert("truncated", JsValue::Bool(false));
        if let Some(frame_id) = frame_id_of(event.get("frameId")) {
            state.insert("frameId", JsValue::Number(frame_id as f64));
        }
        self.states.push(state);
        id
    }
}

fn is_data_image_step(value: Option<&JsValue>) -> bool {
    match value {
        Some(JsValue::String(text)) => text.starts_with("data:image/"),
        _ => false,
    }
}

/// Build a Trace v3 document from a recording.
pub fn build_trace_v3(recording: &JsValue, options: &BuildOptions) -> JsValue {
    let cli = options
        .cli
        .clone()
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| DEFAULT_CLI_VERSION.to_string());
    let events: Vec<JsValue> = recording
        .get("events")
        .and_then(JsValue::as_array)
        .unwrap_or(&[])
        .iter()
        .filter(|event| {
            event.truthy()
                && !matches!(event.get("kind"), Some(JsValue::String(kind)) if kind == "state")
        })
        .cloned()
        .collect();
    let recording_url = recording.get("url").cloned().unwrap_or(JsValue::Undefined);
    let mut states = StateBuilder::new();

    // Initial state: the recorded observation when present, otherwise an empty s1.
    let initial_id = match recording
        .get("initialObservation")
        .filter(|value| value.truthy())
        .and_then(|value| truthy(value.get("text")))
    {
        Some(text) => {
            let event = JsValue::object([
                (
                    "url",
                    recording.get("url").cloned().unwrap_or(JsValue::Undefined),
                ),
                (
                    "title",
                    recording
                        .get("title")
                        .cloned()
                        .unwrap_or(JsValue::Undefined),
                ),
                ("observation", text.clone()),
                (
                    "at",
                    recording
                        .get("startedAt")
                        .cloned()
                        .unwrap_or(JsValue::Undefined),
                ),
            ]);
            states.add(&event, &recording_url, None)
        }
        None => {
            states.seq += 1;
            let id = "s1".to_string();
            let title = truthy(recording.get("title")).map(js_string);
            let mut state = JsValue::object([
                ("id", JsValue::String(id.clone())),
                ("at", JsValue::String(iso(recording.get("startedAt")))),
                (
                    "url",
                    JsValue::String(
                        truthy(recording.get("url"))
                            .map(js_string)
                            .unwrap_or_default(),
                    ),
                ),
            ]);
            if let Some(title) = title {
                state.insert("title", JsValue::String(title));
            }
            state.insert("body", JsValue::String(String::new()));
            state.insert("truncated", JsValue::Bool(false));
            states.states.push(state);
            id
        }
    };

    let mut current = initial_id;
    let mut steps: Vec<JsValue> = Vec::new();
    let mut step_ids: Vec<(i64, Vec<i64>)> = Vec::new();
    let mut action_times: Vec<(f64, i64)> = Vec::new();
    let mut step_id: i64 = 0;
    for event in &events {
        let Some(op) = op_for(event.get("kind")) else {
            continue;
        };
        let before = current.clone();
        let after = if truthy(event.get("observation")).is_some() {
            states.add(event, &recording_url, None)
        } else {
            current.clone()
        };
        current = after.clone();
        step_id += 1;
        let mut step = JsValue::object([
            ("op", JsValue::String(op.to_string())),
            ("id", JsValue::Number(step_id as f64)),
            ("at", JsValue::String(iso(event.get("ts")))),
            ("state", JsValue::String(before)),
            (
                "result",
                JsValue::object([("state", JsValue::String(after))]),
            ),
        ]);
        if is_data_image_step(event.get("screenshot")) {
            if let Some(JsValue::String(text)) = event.get("screenshot") {
                step.insert("screenshot", JsValue::String(text.clone()));
            }
        }
        let frame_number = js_number(event.get("frameId").unwrap_or(&JsValue::Undefined));
        if frame_number > 0.0 {
            step.insert("frameId", JsValue::Number(frame_number));
        }
        let target = target_of(event);
        match op {
            "click" | "hover" | "select" => {
                step.insert("target", target);
                if op == "select" {
                    let value = truthy(event.get("value"))
                        .map(js_string)
                        .unwrap_or_default();
                    let mut selection = JsValue::object([("value", JsValue::String(value))]);
                    if let Some(label) = event.get("label") {
                        if !matches!(label, JsValue::Undefined) {
                            selection.insert("label", JsValue::String(js_string(label)));
                        }
                    }
                    step.insert("selection", JsValue::array([selection]));
                }
            }
            "fill" => {
                step.insert("target", target);
                let value = match event.get("value") {
                    None | Some(JsValue::Undefined) => String::new(),
                    Some(value) => js_string(value),
                };
                step.insert("value", JsValue::String(value));
                let commit = match event.get("commit") {
                    Some(JsValue::String(text)) if text == "enter" => "enter",
                    Some(JsValue::String(text)) if text == "suggestion" => "suggestion",
                    _ => "blur",
                };
                step.insert("commit", JsValue::String(commit.to_string()));
                step.insert(
                    "redacted",
                    JsValue::Bool(event.get("sensitive").and_then(JsValue::as_bool) == Some(true)),
                );
            }
            "switch_tab" => {}
            "press" => {
                let key = match event.get("key") {
                    None | Some(JsValue::Undefined) | Some(JsValue::Null) => String::new(),
                    Some(value) => js_string(value),
                };
                // `.slice(0, 32)` on UTF-16 units; a cut inside a surrogate
                // pair keeps the lone unit for exact JSON output.
                step.insert("key", utf16_slice_value(&key, 0, 32));
                step.insert("target", target);
                let modifiers: Vec<JsValue> = event
                    .get("modifiers")
                    .and_then(JsValue::as_array)
                    .map(|items| {
                        ["alt", "ctrl", "meta", "shift"]
                            .iter()
                            .filter(|name| {
                                items.iter().any(
                                    |item| matches!(item, JsValue::String(text) if text == *name),
                                )
                            })
                            .map(|name| JsValue::String((*name).to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !modifiers.is_empty() {
                    step.insert("modifiers", JsValue::Array(modifiers));
                }
                let expects_navigation = event.get("expects_navigation").and_then(JsValue::as_bool)
                    == Some(true)
                    || event.get("expectsNavigation").and_then(JsValue::as_bool) == Some(true)
                    || event
                        .get("recordStep")
                        .and_then(|record| record.get("expects_navigation"))
                        .and_then(JsValue::as_bool)
                        == Some(true);
                if expects_navigation {
                    step.insert("expects_navigation", JsValue::Bool(true));
                }
            }
            _ => {}
        }
        // Explicit causality: `causedBy` / `cause` / `causedBySeq` map to step ids.
        let explicit = ["causedBy", "cause", "causedBySeq"]
            .iter()
            .find_map(|key| event.get(key).filter(|value| !value.is_nullish()));
        let mut mapped: Vec<i64> = Vec::new();
        if let Some(explicit) = explicit {
            let list: Vec<&JsValue> = match explicit {
                JsValue::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            for cause in list {
                let numeric = js_number(cause);
                if !numeric.is_finite() || numeric.fract() != 0.0 {
                    continue;
                }
                let numeric = numeric as i64;
                if numeric > 0 && numeric < step_id {
                    mapped.push(numeric);
                }
            }
        }
        let mut deduped: Vec<i64> = Vec::new();
        for id in mapped {
            if !deduped.contains(&id) {
                deduped.push(id);
            }
        }
        if !deduped.is_empty() {
            step.insert(
                "causedBy",
                JsValue::array(deduped.iter().map(|id| JsValue::Number(*id as f64))),
            );
        }
        step_ids.push((step_id, deduped));
        steps.push(step);
        let action_ts = js_number(event.get("ts").unwrap_or(&JsValue::Undefined));
        if action_ts.is_finite() {
            action_times.push((action_ts, step_id));
        }
    }

    if let Some(final_observation) = recording
        .get("finalObservation")
        .filter(|value| value.truthy())
        .filter(|value| truthy(value.get("text")).is_some())
    {
        // addState receives {url, title, observation, at: final.at || endedAt, frameId}.
        let at = truthy(final_observation.get("at"))
            .cloned()
            .or_else(|| truthy(recording.get("endedAt")).cloned())
            .unwrap_or(JsValue::Undefined);
        let event = JsValue::object([
            (
                "url",
                final_observation
                    .get("url")
                    .cloned()
                    .unwrap_or(JsValue::Undefined),
            ),
            (
                "title",
                final_observation
                    .get("title")
                    .cloned()
                    .unwrap_or(JsValue::Undefined),
            ),
            (
                "observation",
                final_observation
                    .get("text")
                    .cloned()
                    .unwrap_or(JsValue::Undefined),
            ),
            ("at", at),
            (
                "frameId",
                final_observation
                    .get("frameId")
                    .cloned()
                    .unwrap_or(JsValue::Undefined),
            ),
        ]);
        let final_id = states.add(&event, &recording_url, None);
        if let Some(last) = steps.last_mut() {
            last.insert(
                "result",
                JsValue::object([("state", JsValue::String(final_id))]),
            );
        }
    }

    let frames = collect_frames(recording, &events, &states.states);
    for (index, step) in steps.iter_mut().enumerate() {
        let frame_number = js_number(step.get("frameId").unwrap_or(&JsValue::Undefined));
        if frame_number > 0.0 && frame_number.fract() == 0.0 && frames.has(frame_number as i64) {
            if let Some(frame) = frames.get(frame_number as i64) {
                step.insert("frame", frame.to_js());
            }
        }
        let _ = index;
    }

    let frames_js = JsValue::array(frames.frames.iter().map(TraceFrame::to_js));
    let stop_kind = match recording.get("stoppedBy") {
        Some(JsValue::String(text)) if text == "user_finish" => "user_finish",
        _ => "cli_stop",
    };
    // `recorded_at`: recording.endedAt || Date.now().
    let recorded_at = match truthy(recording.get("endedAt")) {
        Some(value) => iso(Some(value)),
        None => iso(Some(&JsValue::Number(now_ms()))),
    };
    // 录制网络采集（--capture-network）：按 500ms 窗口把请求关联到最近的前序动作步骤。
    let mut requests: Option<Vec<JsValue>> = None;
    let mut requests_dropped: i64 = 0;
    if let Some(items) = recording.get("requests").and_then(JsValue::as_array) {
        let mapped: Vec<JsValue> = items
            .iter()
            .map(|request| {
                let started_at = js_number(
                    request
                        .get("startedAt")
                        .or_else(|| request.get("started_at"))
                        .unwrap_or(&JsValue::Undefined),
                );
                let mut step_match: Option<i64> = None;
                let mut best = f64::NEG_INFINITY;
                if started_at.is_finite() {
                    for (action_ts, id) in &action_times {
                        if *action_ts <= started_at
                            && started_at - *action_ts <= 500.0
                            && *action_ts > best
                        {
                            best = *action_ts;
                            step_match = Some(*id);
                        }
                    }
                }
                let method: String = match request.get("method") {
                    Some(value) => js_string(value).chars().take(32).collect(),
                    None => String::new(),
                };
                let url = match request.get("url") {
                    Some(value) => js_string(value),
                    None => String::new(),
                };
                let status_raw = js_number(request.get("status").unwrap_or(&JsValue::Undefined));
                let status = if status_raw.is_finite() && status_raw.fract() == 0.0 {
                    JsValue::Number(status_raw)
                } else {
                    JsValue::Null
                };
                JsValue::object([
                    (
                        "step_id",
                        step_match
                            .map(|id| JsValue::Number(id as f64))
                            .unwrap_or(JsValue::Null),
                    ),
                    ("method", JsValue::String(method)),
                    ("url", JsValue::String(url)),
                    ("status", status),
                ])
            })
            .collect();
        requests_dropped = js_number(
            recording
                .get("requestsDropped")
                .or_else(|| recording.get("requests_dropped"))
                .unwrap_or(&JsValue::Undefined),
        ) as i64;
        requests = Some(mapped);
    }
    let mut trace = JsValue::object([
        ("version", JsValue::Number(TRACE_VERSION)),
        (
            "purpose",
            truthy(recording.get("purpose"))
                .or_else(|| truthy(recording.get("name")))
                .map(|value| JsValue::String(js_string(value)))
                .unwrap_or(JsValue::Undefined),
        ),
        (
            "started_at",
            JsValue::String(iso(recording.get("startedAt"))),
        ),
        ("recorded_at", JsValue::String(recorded_at)),
        ("stopped_by", JsValue::String(stop_kind.to_string())),
        ("entry", {
            let mut entry = JsValue::object([(
                "start_url",
                JsValue::String(
                    truthy(recording.get("url"))
                        .map(js_string)
                        .unwrap_or_default(),
                ),
            )]);
            if !frames.frames.is_empty() {
                entry.insert("frames", frames_js.clone());
            }
            entry
        }),
        (
            "recorder",
            JsValue::object([
                ("cli", JsValue::String(cli)),
                ("vom", JsValue::Number(VOM_FORMAT_VERSION)),
            ]),
        ),
        ("states", JsValue::Array(states.states.clone())),
        ("steps", JsValue::Array(steps.clone())),
    ]);
    if !frames.frames.is_empty() {
        trace.insert("frames", frames_js.clone());
    }
    trace.insert("causalChains", build_causal_chains(&step_ids));
    if let Some(requests) = requests {
        trace.insert("requests", JsValue::Array(requests));
    }
    if requests_dropped > 0 {
        trace.insert("requests_dropped", JsValue::Number(requests_dropped as f64));
    }

    // CDP traceEvents: attach the span depth view.
    let trace_events: Option<Vec<JsValue>> = recording
        .get("traceEvents")
        .and_then(JsValue::as_array)
        .filter(|items| !items.is_empty())
        .map(<[JsValue]>::to_vec);
    if let Some(trace_events) = trace_events {
        let sampling = sample_trace_events(
            &trace_events,
            &SampleOptions {
                max_events: options.max_trace_events,
                strategy: options.sampling_strategy.clone(),
                seed: options.sampling_seed.clone(),
            },
        );
        let tree = build_span_tree(
            &sampling.events,
            &SpanOptions {
                min_duration_ms: 0.0,
                max_spans: options.max_span_nodes,
            },
        );
        let span_summary = trace_v3_span_summary(&tree);
        let path = critical_path(&tree, None);
        let queried = query_spans(
            &tree,
            &crate::spans::QueryOptions {
                order: Some("duration".to_string()),
                limit: Some(100.0),
                ..crate::spans::QueryOptions::default()
            },
        );
        let spans: Vec<JsValue> = queried
            .get("spans")
            .and_then(JsValue::as_array)
            .map(<[JsValue]>::to_vec)
            .unwrap_or_default();
        trace.insert("spanSummary", span_summary);
        trace.insert("criticalPath", path);
        trace.insert("spans", JsValue::Array(spans));
        // Merge the recording's frames with the (identical) list; dedupe by id.
        let existing: Vec<JsValue> = trace
            .get("frames")
            .and_then(JsValue::as_array)
            .map(<[JsValue]>::to_vec)
            .unwrap_or_default();
        let mut merged: Vec<JsValue> = frames.frames.iter().map(TraceFrame::to_js).collect();
        merged.extend(existing);
        let mut seen: Vec<String> = Vec::new();
        let mut deduped: Vec<JsValue> = Vec::new();
        for frame in merged {
            let key = js_string(frame.get("frameId").unwrap_or(&JsValue::Undefined));
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            deduped.push(frame);
        }
        trace.insert("frames", JsValue::Array(deduped));
        trace.insert("sampling", sampling.summary());
        trace.insert(
            "spanExport",
            crate::budget::plan_span_export(&tree, options.max_export_spans),
        );
    }

    // Export byte budget: only degrade when the estimate exceeds the cap.
    let plan_options = PlanOptions {
        max_events: options.max_trace_events,
        max_spans: options.max_export_spans,
        max_bytes: options.max_export_bytes,
        max_steps: options.max_export_steps,
        strategy: options.sampling_strategy.clone(),
        ..PlanOptions::default()
    };
    let planned = plan_trace_export(&trace, &plan_options);
    if planned.degraded {
        let (mut compacted, plan) = compact_trace(&trace, &plan_options);
        compacted.insert("exportBudget", plan);
        return compacted;
    }
    trace.insert("exportBudget", plan_to_js(&planned));
    trace
}

/// `spanSummary` as the trace stores it (subset and order of `summarizeSpans`).
fn trace_v3_span_summary(tree: &SpanTree) -> JsValue {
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

/// `JSON.stringify(trace, null, 2) + '\n'`: the exact bytes written to
/// `trace.json`.
pub fn trace_json(trace: &JsValue) -> String {
    let mut text = to_pretty(trace);
    text.push('\n');
    text
}

/// Number of steps whose screenshot is a `data:image/` URL.
pub fn step_screenshot_count(trace: &JsValue) -> usize {
    trace
        .get("steps")
        .and_then(JsValue::as_array)
        .map(|steps| {
            steps
                .iter()
                .filter(|step| is_data_image_step(step.get("screenshot")))
                .count()
        })
        .unwrap_or(0)
}

/// `redactValues`: replace recorded form values with `[filled]`.
pub fn redact_trace_values(trace: &mut JsValue) {
    let Some(steps) = trace
        .get("steps")
        .and_then(JsValue::as_array)
        .map(<[JsValue]>::to_vec)
    else {
        return;
    };
    let mut redacted: Vec<JsValue> = Vec::with_capacity(steps.len());
    for mut step in steps {
        if step.get("value").is_some() {
            step.insert("value", JsValue::String("[filled]".to_string()));
        }
        if step.get("input").is_some() {
            step.insert("input", JsValue::String("[filled]".to_string()));
        }
        redacted.push(step);
    }
    trace.insert("steps", JsValue::Array(redacted));
}

/// Attach an export-time screenshot to the trace.
pub fn add_export_screenshot(trace: &mut JsValue, screenshot: JsValue) {
    trace.insert("screenshots", JsValue::array([screenshot]));
}

/// `states/<id>.txt` contents: `String(state.body || '')` per state.
pub fn state_files(trace: &JsValue) -> Vec<(String, String)> {
    trace
        .get("states")
        .and_then(JsValue::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(|state| {
            let id = state.get("id").and_then(JsValue::as_str)?;
            let body = truthy(state.get("body")).map(js_string).unwrap_or_default();
            Some((id.to_string(), body))
        })
        .collect()
}

/// `record export` result payload (field order matters).
pub fn export_result(
    trace: &JsValue,
    trace_path: &str,
    out_dir: &str,
    screenshot_count: usize,
    recording_id: Option<&str>,
) -> JsValue {
    let steps = trace
        .get("steps")
        .and_then(JsValue::as_array)
        .map(<[JsValue]>::to_vec)
        .unwrap_or_default();
    let states = trace
        .get("states")
        .and_then(JsValue::as_array)
        .map(|items| items.len())
        .unwrap_or(0);
    let mut result = JsValue::object([
        ("tracePath", JsValue::String(trace_path.to_string())),
        ("outDir", JsValue::String(out_dir.to_string())),
        (
            "traceVersion",
            trace
                .get("version")
                .cloned()
                .unwrap_or(JsValue::Number(TRACE_VERSION)),
        ),
        ("events", JsValue::Number(steps.len() as f64)),
        ("states", JsValue::Number(states as f64)),
        ("steps", JsValue::Number(steps.len() as f64)),
        ("screenshots", JsValue::Number(screenshot_count as f64)),
        (
            "stepScreenshots",
            JsValue::Number(step_screenshot_count(trace) as f64),
        ),
    ]);
    if let Some(id) = recording_id {
        result.insert("id", JsValue::String(id.to_string()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording() -> JsValue {
        JsValue::from_json(&serde_json::json!({
            "id": "r1",
            "url": "https://example.test/",
            "title": "Example",
            "startedAt": 1_700_000_000_000i64,
            "endedAt": 1_700_000_005_000i64,
            "events": [
                {"kind": "click", "seq": 1, "ts": 1_700_000_001_000i64, "selector": "#a", "tag": "button", "text": "Go", "observation": "button \"Go\" [@e1]"},
                {"kind": "input", "seq": 2, "ts": 1_700_000_002_000i64, "selector": "#kw", "tag": "input", "value": "hello", "observation": "textbox \"kw\" [@e2]"}
            ],
            "finalObservation": {"text": "button \"Done\" [@e3]", "url": "https://example.test/done", "at": 1_700_000_004_000i64}
        }))
    }

    #[test]
    fn envelope_and_state_references() {
        let trace = build_trace_v3(&recording(), &BuildOptions::default());
        assert_eq!(trace.get("version").and_then(JsValue::as_f64), Some(3.0));
        assert_eq!(
            trace
                .path(&["entry", "start_url"])
                .and_then(JsValue::as_str),
            Some("https://example.test/")
        );
        let steps = trace.get("steps").and_then(JsValue::as_array).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].get("op").and_then(JsValue::as_str), Some("click"));
        assert_eq!(steps[0].get("state").and_then(JsValue::as_str), Some("s1"));
        assert_eq!(
            steps[0]
                .path(&["result", "state"])
                .and_then(JsValue::as_str),
            Some("s2")
        );
        assert_eq!(steps[1].get("op").and_then(JsValue::as_str), Some("fill"));
        assert_eq!(
            steps[1].get("commit").and_then(JsValue::as_str),
            Some("blur")
        );
        let states = trace.get("states").and_then(JsValue::as_array).unwrap();
        assert_eq!(states.len(), 4);
        assert_eq!(
            steps[1]
                .path(&["result", "state"])
                .and_then(JsValue::as_str),
            states
                .last()
                .and_then(|state| state.get("id"))
                .and_then(JsValue::as_str)
        );
        // Root key order: version, purpose, started_at, ...
        let keys: Vec<&str> = trace
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "version",
                "purpose",
                "started_at",
                "recorded_at",
                "stopped_by",
                "entry",
                "recorder",
                "states",
                "steps",
                "causalChains",
                "exportBudget"
            ]
        );
    }

    #[test]
    fn press_modifiers_and_expects_navigation() {
        let trace = build_trace_v3(
            &JsValue::from_json(&serde_json::json!({
                "url": "https://example.test/",
                "startedAt": 1_700_000_000_000i64,
                "endedAt": 1_700_000_001_000i64,
                "events": [
                    {"kind": "press", "seq": 1, "ts": 1_700_000_000_500i64, "key": "Escape", "selector": "#city", "tag": "input", "name": "City", "modifiers": ["shift", "ctrl", "bogus"]},
                    {"kind": "press", "seq": 2, "ts": 1_700_000_000_600i64, "key": "Enter", "selector": "#city", "tag": "input", "name": "City", "expects_navigation": true}
                ]
            })),
            &BuildOptions::default(),
        );
        let steps = trace.get("steps").and_then(JsValue::as_array).unwrap();
        let escape = &steps[0];
        assert_eq!(escape.get("key").and_then(JsValue::as_str), Some("Escape"));
        assert_eq!(
            escape
                .get("modifiers")
                .and_then(JsValue::as_array)
                .map(|items| items.len()),
            Some(2)
        );
        assert_eq!(
            escape
                .get("modifiers")
                .and_then(JsValue::as_array)
                .map(|items| items[0].as_str()),
            Some(Some("ctrl"))
        );
        assert!(escape.get("expects_navigation").is_none());
        let enter = &steps[1];
        assert_eq!(
            enter.get("expects_navigation").and_then(JsValue::as_bool),
            Some(true)
        );
        assert!(enter.get("modifiers").is_none());
        // Key order: op, id, at, state, result, key, target, expects_navigation
        let keys: Vec<&str> = enter
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "op",
                "id",
                "at",
                "state",
                "result",
                "key",
                "target",
                "expects_navigation"
            ]
        );
    }

    #[test]
    fn iso_round_trips_known_timestamps() {
        assert_eq!(iso_from_ms(1_700_000_000_000.0), "2023-11-14T22:13:20.000Z");
        assert_eq!(iso_from_ms(1_700_000_001_500.0), "2023-11-14T22:13:21.500Z");
        assert_eq!(iso_from_ms(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(-1.0), "1969-12-31T23:59:59.999Z");
    }

    #[test]
    fn causal_chains_merge_edges_and_infer() {
        let chains = build_causal_chains(&[(1, vec![]), (2, vec![1]), (3, vec![2])]);
        let list = chains.as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].get("id").and_then(JsValue::as_str), Some("chain-1"));
        assert_eq!(
            list[0]
                .get("steps")
                .and_then(JsValue::as_array)
                .map(|items| items.iter().filter_map(JsValue::as_f64).collect::<Vec<_>>()),
            Some(vec![1.0, 2.0, 3.0])
        );
        let inferred = build_causal_chains(&[(1, vec![]), (2, vec![])]);
        let list = inferred.as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].get("inferred").and_then(JsValue::as_bool),
            Some(true)
        );
        assert_eq!(
            list[0].get("reason").and_then(JsValue::as_str),
            Some("no-explicit-causality")
        );
    }

    #[test]
    fn requests_map_to_preceding_action_within_window() {
        let recording = JsValue::from_json(&serde_json::json!({
            "id": "r-net",
            "url": "https://example.test/",
            "startedAt": 1_700_000_000_000i64,
            "endedAt": 1_700_000_005_000i64,
            "events": [
                {"kind": "click", "seq": 1, "ts": 1_700_000_001_000i64, "tag": "button", "text": "Go"},
                {"kind": "click", "seq": 2, "ts": 1_700_000_003_000i64, "tag": "button", "text": "Save"}
            ],
            "requests": [
                {"method": "GET", "url": "https://example.test/api?token=[redacted]", "status": 200, "startedAt": 1_700_000_001_200i64},
                {"method": "POST", "url": "https://example.test/save", "status": 500, "startedAt": 1_700_000_001_400i64},
                {"method": "POST", "url": "https://example.test/late", "status": null, "startedAt": 1_700_000_002_500i64},
                {"method": "POST", "url": "https://example.test/save2", "status": 204, "startedAt": 1_700_000_003_100i64}
            ],
            "requestsDropped": 2
        }));
        let trace = build_trace_v3(&recording, &BuildOptions::default());
        assert_eq!(
            trace.get("requests_dropped").and_then(JsValue::as_f64),
            Some(2.0)
        );
        let requests = trace.get("requests").and_then(JsValue::as_array).unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].get("step_id").and_then(JsValue::as_f64), Some(1.0));
        assert_eq!(requests[1].get("step_id").and_then(JsValue::as_f64), Some(1.0));
        assert!(requests[2].get("step_id").and_then(JsValue::as_f64).is_none());
        assert_eq!(requests[3].get("step_id").and_then(JsValue::as_f64), Some(2.0));
        assert_eq!(requests[0].get("status").and_then(JsValue::as_f64), Some(200.0));
    }
}
