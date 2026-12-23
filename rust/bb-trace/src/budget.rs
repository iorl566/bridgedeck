//! Budgets for traces: structure-safe event sampling, span export selection
//! and byte-budget compaction.
//!
//! Every decision is explicit: sampling/truncation/degradation record
//! `total`/`keep`/`dropped`/`strategy`/`notes`, unfinished spans are never
//! turned into completed ones, and `B`/`E`, `S`/`F`, `b`/`e` pairs are sampled
//! as a unit so a cut can never create a dangling span.

use std::collections::{HashMap, HashSet};

use crate::js::{
    byte_length, format_number, js_number, js_string, js_utf16_len, js_utf16_slice, round_to,
    to_compact, utf16_truncate_with_suffix, JsValue,
};
use crate::spans::{critical_path, SpanTree};

/// Budget schema version.
pub const TRACE_BUDGET_VERSION: f64 = 1.0;
/// Default event budget.
pub const DEFAULT_MAX_EVENTS: f64 = 20000.0;
/// Default exported span budget.
pub const DEFAULT_MAX_SPANS: f64 = 2500.0;
/// Default exported step budget.
pub const DEFAULT_MAX_STEPS: f64 = 1000.0;
/// Default state body character budget.
pub const DEFAULT_MAX_STATE_CHARS: f64 = 4000.0;
/// Default screenshot count budget.
pub const DEFAULT_MAX_SCREENSHOTS: f64 = 20.0;
/// Default per-screenshot byte budget.
pub const DEFAULT_MAX_SCREENSHOT_BYTES: f64 = 2.0 * 1024.0 * 1024.0;
/// Default exported trace byte budget.
pub const DEFAULT_MAX_EXPORT_BYTES: f64 = 4.0 * 1024.0 * 1024.0;

/// Sampling strategies accepted by [`sample_trace_events`].
pub const SAMPLING_STRATEGIES: [&str; 4] = ["duration-priority", "head-tail", "uniform", "none"];

fn array_field<'a>(value: &'a JsValue, key: &str) -> &'a [JsValue] {
    value.get(key).and_then(JsValue::as_array).unwrap_or(&[])
}

fn array_clone(value: &JsValue, key: &str) -> Vec<JsValue> {
    array_field(value, key).to_vec()
}

fn text_of(value: Option<&JsValue>) -> String {
    match value {
        None => String::new(),
        Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
        Some(other) => js_string(other),
    }
}

fn finite(value: Option<&JsValue>) -> Option<f64> {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    number.is_finite().then_some(number)
}

fn round4(value: f64) -> f64 {
    round_to(value, 4)
}

/// `estimateJsonBytes`: UTF-8 bytes of `JSON.stringify(value)`; `undefined`
/// is zero. (The JavaScript version returns `null` for values JSON cannot
/// serialize; the tree types here cannot form cycles or big integers.)
pub fn estimate_json_bytes(value: &JsValue) -> Option<f64> {
    if matches!(value, JsValue::Undefined) {
        return Some(0.0);
    }
    Some(byte_length(&to_compact(value)) as f64)
}

/// Event phase classification.
pub fn classify_trace_event(event: &JsValue) -> &'static str {
    if !event.is_object() && !event.is_array() {
        return "invalid";
    }
    let phase = match event.get("ph") {
        Some(value) if value.truthy() => text_of(Some(value)).trim().to_string(),
        _ => text_of(event.get("phase")).trim().to_string(),
    };
    match phase.as_str() {
        "M" | "m" => "metadata",
        "X" => "complete",
        "B" => "begin",
        "E" => "end",
        "S" | "b" => "async-begin",
        "T" => "async-step",
        "F" | "e" => "async-end",
        "I" => "instant",
        "" => "invalid",
        _ => "other",
    }
}

/// One indivisible sampling unit.
#[derive(Clone, Debug)]
pub struct TraceUnit {
    /// `complete` | `instant` | `begin-end` | `async`.
    pub kind: &'static str,
    /// Event indices belonging to the unit, in original order.
    pub indices: Vec<usize>,
    /// Original index where the unit starts.
    pub start_index: usize,
    /// Start timestamp.
    pub ts: Option<f64>,
    /// Duration in microseconds.
    pub dur_us: f64,
}

/// The result of splitting the event stream into units.
#[derive(Clone, Debug, Default)]
pub struct EventUnits {
    /// Metadata event indices.
    pub metadata: Vec<usize>,
    /// Units in start order.
    pub units: Vec<TraceUnit>,
    /// Unpaired event indices, sorted and deduplicated.
    pub unpaired: Vec<usize>,
}

fn event_thread_key(event: &JsValue) -> String {
    format!(
        "{}:{}",
        text_of(event.get("pid")),
        text_of(event.get("tid"))
    )
}

fn event_async_key(event: &JsValue) -> String {
    let id2 = match event.get("id2") {
        Some(value) if !value.is_nullish() => text_of(Some(value)),
        _ => String::new(),
    };
    format!(
        "{}:{}:{}",
        text_of(event.get("cat")),
        text_of(event.get("id")),
        id2
    )
}

/// Split the event stream into `B`/`E`, `S`/`T`/`F`, `b`/`e`, `X`, `I` and
/// metadata units. Unpaired events are kept as evidence of truncation.
pub fn build_trace_event_units(events: &[JsValue]) -> EventUnits {
    let mut metadata = Vec::new();
    let mut units: Vec<TraceUnit> = Vec::new();
    let mut unpaired: Vec<usize> = Vec::new();
    let mut stacks: Vec<(String, Vec<usize>)> = Vec::new();
    // Async stacks: key -> stack of {begin, steps}; insertion order of keys.
    let mut async_stacks: Vec<(String, Vec<(usize, Vec<usize>)>)> = Vec::new();

    let push_unpaired = |unpaired: &mut Vec<usize>, index: usize| {
        unpaired.push(index);
    };

    for (index, event) in events.iter().enumerate() {
        let kind = classify_trace_event(event);
        match kind {
            "metadata" => {
                metadata.push(index);
                continue;
            }
            "invalid" | "other" => {
                push_unpaired(&mut unpaired, index);
                continue;
            }
            _ => {}
        }
        if kind == "complete" {
            units.push(TraceUnit {
                kind: "complete",
                indices: vec![index],
                start_index: index,
                ts: finite(event.get("ts")),
                dur_us: finite(event.get("dur")).unwrap_or(0.0),
            });
            continue;
        }
        if kind == "instant" {
            units.push(TraceUnit {
                kind: "instant",
                indices: vec![index],
                start_index: index,
                ts: finite(event.get("ts")),
                dur_us: 0.0,
            });
            continue;
        }
        if kind == "begin" {
            let key = event_thread_key(event);
            match stacks.iter_mut().find(|(name, _)| *name == key) {
                Some((_, stack)) => stack.push(index),
                None => stacks.push((key, vec![index])),
            }
            continue;
        }
        if kind == "end" {
            let key = event_thread_key(event);
            let begin = stacks
                .iter_mut()
                .find(|(name, _)| *name == key)
                .and_then(|(_, stack)| stack.pop());
            let Some(begin_index) = begin else {
                push_unpaired(&mut unpaired, index);
                continue;
            };
            let begin_ts = finite(events[begin_index].get("ts"));
            let end_ts = finite(event.get("ts"));
            let dur_us = match (begin_ts, end_ts) {
                (Some(begin), Some(end)) => (end - begin).max(0.0),
                _ => 0.0,
            };
            units.push(TraceUnit {
                kind: "begin-end",
                indices: vec![begin_index, index],
                start_index: begin_index,
                ts: begin_ts,
                dur_us,
            });
            continue;
        }
        if kind == "async-begin" {
            let key = event_async_key(event);
            let entry = (index, Vec::new());
            match async_stacks.iter_mut().find(|(name, _)| *name == key) {
                Some((_, stack)) => stack.push(entry),
                None => async_stacks.push((key, vec![entry])),
            }
            continue;
        }
        if kind == "async-step" {
            let key = event_async_key(event);
            let mut placed = false;
            if let Some((_, stack)) = async_stacks.iter_mut().find(|(name, _)| *name == key) {
                if let Some((_, steps)) = stack.last_mut() {
                    steps.push(index);
                    placed = true;
                }
            }
            if !placed {
                push_unpaired(&mut unpaired, index);
            }
            continue;
        }
        if kind == "async-end" {
            let key = event_async_key(event);
            let entry = async_stacks
                .iter_mut()
                .find(|(name, _)| *name == key)
                .and_then(|(_, stack)| stack.pop());
            let Some((begin_index, steps)) = entry else {
                push_unpaired(&mut unpaired, index);
                continue;
            };
            let begin_ts = finite(events[begin_index].get("ts"));
            let end_ts = finite(event.get("ts"));
            let dur_us = match (begin_ts, end_ts) {
                (Some(begin), Some(end)) => (end - begin).max(0.0),
                _ => 0.0,
            };
            let mut indices = vec![begin_index];
            indices.extend(steps);
            indices.push(index);
            units.push(TraceUnit {
                kind: "async",
                indices,
                start_index: begin_index,
                ts: begin_ts,
                dur_us,
            });
        }
    }
    for (_, stack) in &stacks {
        for index in stack {
            unpaired.push(*index);
        }
    }
    for (_, stack) in &async_stacks {
        for (begin, steps) in stack {
            unpaired.push(*begin);
            unpaired.extend(steps.iter().copied());
        }
    }
    units.sort_by_key(|unit| unit.start_index);
    unpaired.sort_unstable();
    unpaired.dedup();
    EventUnits {
        metadata,
        units,
        unpaired,
    }
}

fn fnv1a(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

fn rank_units(units: &[TraceUnit], strategy: &str, seed: &str) -> Vec<TraceUnit> {
    let mut list = units.to_vec();
    if strategy == "none" {
        return list;
    }
    if strategy == "uniform" {
        list.sort_by(|left, right| {
            let left_key = fnv1a(&format!("{seed}#{}", left.start_index));
            let right_key = fnv1a(&format!("{seed}#{}", right.start_index));
            left_key
                .cmp(&right_key)
                .then(left.start_index.cmp(&right.start_index))
        });
        return list;
    }
    if strategy == "head-tail" {
        return list;
    }
    list.sort_by(|left, right| {
        right
            .dur_us
            .total_cmp(&left.dur_us)
            .then(left.start_index.cmp(&right.start_index))
    });
    list
}

fn choose_units(
    units: &[TraceUnit],
    budget_events: f64,
    strategy: &str,
    seed: &str,
) -> Vec<TraceUnit> {
    if budget_events <= 0.0 {
        return Vec::new();
    }
    if strategy == "head-tail" {
        let mut chosen: Vec<TraceUnit> = Vec::new();
        let mut picked: HashSet<usize> = HashSet::new();
        let mut used = 0.0f64;
        let take = |unit: &TraceUnit,
                    chosen: &mut Vec<TraceUnit>,
                    picked: &mut HashSet<usize>,
                    used: &mut f64|
         -> bool {
            if picked.contains(&unit.start_index) {
                return false;
            }
            let size = unit.indices.len() as f64;
            if *used + size > budget_events {
                return false;
            }
            chosen.push(unit.clone());
            picked.insert(unit.start_index);
            *used += size;
            true
        };
        let head_budget = (budget_events * 0.4).ceil().max(1.0);
        let mut head_used = 0.0f64;
        for unit in units {
            if head_used >= head_budget {
                break;
            }
            let before = used;
            if !take(unit, &mut chosen, &mut picked, &mut used) {
                continue;
            }
            head_used += used - before;
        }
        let tail_budget = (budget_events * 0.4).ceil().max(1.0);
        let mut tail_used = 0.0f64;
        let mut index = units.len() as i64 - 1;
        while index >= 0 && tail_used < tail_budget {
            let before = used;
            if !take(&units[index as usize], &mut chosen, &mut picked, &mut used) {
                index -= 1;
                continue;
            }
            tail_used += used - before;
            index -= 1;
        }
        let remaining: Vec<&TraceUnit> = units
            .iter()
            .filter(|unit| !picked.contains(&unit.start_index))
            .collect();
        if !remaining.is_empty() && used < budget_events {
            let need = budget_events - used;
            let stride = (remaining.len() as f64 / need.max(1.0)).floor().max(1.0) as usize;
            let mut cursor = 0usize;
            while cursor < remaining.len() && used < budget_events {
                take(remaining[cursor], &mut chosen, &mut picked, &mut used);
                cursor += stride;
            }
            for unit in &remaining {
                if used >= budget_events {
                    break;
                }
                take(unit, &mut chosen, &mut picked, &mut used);
            }
        }
        return chosen;
    }
    let order = if strategy == "none" {
        units.to_vec()
    } else {
        rank_units(units, strategy, seed)
    };
    let mut chosen: Vec<TraceUnit> = Vec::new();
    let mut used = 0.0f64;
    for unit in order {
        let size = unit.indices.len() as f64;
        if used + size > budget_events {
            continue;
        }
        chosen.push(unit);
        used += size;
        if used >= budget_events {
            break;
        }
    }
    chosen
}

/// Options for [`sample_trace_events`].
#[derive(Clone, Debug, Default)]
pub struct SampleOptions {
    /// Target event count (default 20000; `<= 0` disables sampling).
    pub max_events: Option<f64>,
    /// `duration-priority` (default) | `head-tail` | `uniform` | `none`.
    pub strategy: Option<String>,
    /// Deterministic seed for `uniform`.
    pub seed: Option<String>,
}

/// The outcome of structure-safe sampling.
#[derive(Clone, Debug)]
pub struct Sampling {
    /// Sampling strategy actually used (`none` when nothing was dropped).
    pub strategy: String,
    /// Seed.
    pub seed: String,
    /// Total input events.
    pub total: usize,
    /// Kept events.
    pub kept: usize,
    /// Dropped events.
    pub dropped: usize,
    /// Kept/total ratio, rounded to 4 digits.
    pub ratio: f64,
    /// Events kept, in original order.
    pub events: Vec<JsValue>,
    /// Unit statistics summary.
    pub units: JsValue,
    /// Pairing evidence.
    pub pairing: JsValue,
    /// Human-readable notes.
    pub notes: Vec<String>,
}

impl Sampling {
    /// `summarizeTraceSampling(sampling)`: the compact evidence stored in
    /// `trace.sampling`.
    pub fn summary(&self) -> JsValue {
        JsValue::object([
            ("version", JsValue::Number(TRACE_BUDGET_VERSION)),
            ("strategy", JsValue::String(self.strategy.clone())),
            ("seed", JsValue::String(self.seed.clone())),
            ("total", JsValue::Number(self.total as f64)),
            ("kept", JsValue::Number(self.kept as f64)),
            ("dropped", JsValue::Number(self.dropped as f64)),
            ("ratio", JsValue::Number(self.ratio)),
            ("units", self.units.clone()),
            ("pairing", self.pairing.clone()),
            (
                "notes",
                JsValue::array(self.notes.iter().take(5).cloned().map(JsValue::String)),
            ),
            ("honest", JsValue::Bool(true)),
        ])
    }
}

fn empty_units() -> JsValue {
    JsValue::object([
        ("total", JsValue::Number(0.0)),
        ("kept", JsValue::Number(0.0)),
        ("dropped", JsValue::Number(0.0)),
        ("metadata", JsValue::Number(0.0)),
        ("unpaired", JsValue::Number(0.0)),
        ("byKind", JsValue::Object(Vec::new())),
    ])
}

fn intact_pairing(kept_units: usize, dropped_units: usize) -> JsValue {
    JsValue::object([
        ("intact", JsValue::Bool(true)),
        ("keptUnits", JsValue::Number(kept_units as f64)),
        ("droppedUnits", JsValue::Number(dropped_units as f64)),
    ])
}

/// Structure-safe sampling of `traceEvents`.
pub fn sample_trace_events(events: &[JsValue], options: &SampleOptions) -> Sampling {
    let list: Vec<JsValue> = events
        .iter()
        .filter(|event| event.is_object() || event.is_array())
        .cloned()
        .collect();
    let strategy = options
        .strategy
        .as_deref()
        .filter(|name| SAMPLING_STRATEGIES.contains(name))
        .unwrap_or("duration-priority")
        .to_string();
    let seed = options
        .seed
        .clone()
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "bb-trace".to_string());
    let max_events = options
        .max_events
        .filter(|number| number.is_finite())
        .unwrap_or(DEFAULT_MAX_EVENTS)
        .floor();
    let total = list.len();
    if max_events <= 0.0 || total as f64 <= max_events {
        let notes = if max_events <= 0.0 && total > 0 {
            vec!["maxEvents<=0：不限制事件数，未做采样。".to_string()]
        } else {
            Vec::new()
        };
        return Sampling {
            strategy: "none".to_string(),
            seed,
            total,
            kept: total,
            dropped: 0,
            ratio: 1.0,
            events: list,
            units: empty_units(),
            pairing: intact_pairing(0, 0),
            notes,
        };
    }
    let built = build_trace_event_units(&list);
    let mut pinned: HashSet<usize> = HashSet::new();
    pinned.extend(built.metadata.iter().copied());
    pinned.extend(built.unpaired.iter().copied());
    let budget = (max_events - pinned.len() as f64).max(0.0);
    let chosen = choose_units(&built.units, budget, &strategy, &seed);
    let mut kept_indices: HashSet<usize> = pinned.clone();
    for unit in &chosen {
        kept_indices.extend(unit.indices.iter().copied());
    }
    let selected: Vec<JsValue> = list
        .iter()
        .enumerate()
        .filter(|(index, _)| kept_indices.contains(index))
        .map(|(_, event)| event.clone())
        .collect();
    let dropped = total - selected.len();
    let kept_units = chosen.len();
    let mut by_kind: Vec<(String, usize)> = Vec::new();
    for unit in &chosen {
        match by_kind.iter_mut().find(|(kind, _)| kind == unit.kind) {
            Some((_, count)) => *count += 1,
            None => by_kind.push((unit.kind.to_string(), 1)),
        }
    }
    let mut notes: Vec<String> = Vec::new();
    if dropped > 0 {
        notes.push(format!(
            "事件数 {total} 超过上限 {}，按 {strategy} 采样后保留 {} 条；B/E、S/F、b/e 事件单元整体保留，元数据与孤立事件不丢。",
            format_number(max_events),
            selected.len()
        ));
    }
    if pinned.len() as f64 > max_events {
        notes.push(format!(
            "元数据/孤立事件就有 {} 条，超过上限 {}；这些是配对证据，仍全部保留（kept 会大于 maxEvents）。",
            pinned.len(),
            format_number(max_events)
        ));
    }
    let units = JsValue::object([
        ("total", JsValue::Number(built.units.len() as f64)),
        ("kept", JsValue::Number(kept_units as f64)),
        (
            "dropped",
            JsValue::Number((built.units.len() as f64 - kept_units as f64).max(0.0)),
        ),
        ("metadata", JsValue::Number(built.metadata.len() as f64)),
        ("unpaired", JsValue::Number(built.unpaired.len() as f64)),
        (
            "byKind",
            JsValue::Object(
                by_kind
                    .into_iter()
                    .map(|(kind, count)| (kind, JsValue::Number(count as f64)))
                    .collect(),
            ),
        ),
    ]);
    let dropped_units = (built.units.len() as f64 - kept_units as f64).max(0.0);
    Sampling {
        strategy,
        seed,
        total,
        kept: selected.len(),
        dropped,
        ratio: if total > 0 {
            round4(selected.len() as f64 / total as f64)
        } else {
            1.0
        },
        events: selected,
        units,
        pairing: intact_pairing(kept_units, dropped_units as usize),
        notes,
    }
}

// ---------------------------------------------------------------------------
// Span export selection
// ---------------------------------------------------------------------------

/// A span in the shape the selection algorithm needs.
#[derive(Clone, Debug, Default)]
struct SelectSpan {
    id: String,
    dur_ms: Option<f64>,
    self_ms: Option<f64>,
    parent_id: Option<String>,
    dur: Option<f64>,
}

fn select_span_from_tree(span: &crate::spans::Span) -> SelectSpan {
    SelectSpan {
        id: span.id.clone(),
        dur_ms: span.dur_ms,
        self_ms: span.self_ms,
        parent_id: span.parent_id.clone(),
        dur: span.dur,
    }
}

struct Selection {
    strategy: &'static str,
    total: usize,
    keep: usize,
    dropped: usize,
    /// Selected ids in the input order of `spans`.
    selected_ids: Vec<String>,
    critical_path: Vec<String>,
    closure_added: usize,
    notes: Vec<String>,
}

fn select_spans(
    spans: &[SelectSpan],
    roots: &[String],
    critical_ids: &[String],
    max_spans: f64,
) -> Selection {
    let total = spans.len();
    let mut by_id: HashMap<String, &SelectSpan> = HashMap::new();
    for span in spans {
        by_id.entry(span.id.clone()).or_insert(span);
    }
    let mut selected: HashSet<String> = HashSet::new();
    let mut selection_order: Vec<String> = Vec::new();
    let add =
        |id: &str, selected: &mut HashSet<String>, selection_order: &mut Vec<String>| -> bool {
            if selected.contains(id) || !by_id.contains_key(id) {
                return false;
            }
            selected.insert(id.to_string());
            selection_order.push(id.to_string());
            true
        };
    let mut critical_selected: Vec<String> = Vec::new();
    for id in critical_ids {
        if add(id, &mut selected, &mut selection_order) {
            critical_selected.push(id.clone());
        }
    }
    for span in spans {
        if selected.len() as f64 >= max_spans {
            break;
        }
        if span.dur.is_none() {
            add(&span.id, &mut selected, &mut selection_order);
        }
    }
    for root_id in roots {
        if selected.len() as f64 >= max_spans {
            break;
        }
        add(root_id, &mut selected, &mut selection_order);
    }
    let mut by_self: Vec<&SelectSpan> = spans.iter().collect();
    by_self.sort_by(|left, right| {
        right
            .self_ms
            .unwrap_or(0.0)
            .total_cmp(&left.self_ms.unwrap_or(0.0))
    });
    for span in by_self {
        if selected.len() as f64 >= max_spans {
            break;
        }
        add(&span.id, &mut selected, &mut selection_order);
    }
    let mut by_duration: Vec<&SelectSpan> = spans.iter().collect();
    by_duration.sort_by(|left, right| {
        right
            .dur_ms
            .unwrap_or(0.0)
            .total_cmp(&left.dur_ms.unwrap_or(0.0))
    });
    for span in by_duration {
        if selected.len() as f64 >= max_spans {
            break;
        }
        add(&span.id, &mut selected, &mut selection_order);
    }
    let mut closure_added = 0usize;
    let mut closure_incomplete = false;
    // Iterate a snapshot of the selected set in insertion order, like `[...selected]`.
    let ordered_snapshot: Vec<String> = selection_order.clone();
    for id in ordered_snapshot {
        let mut cursor = by_id.get(&id).copied();
        let mut guard = 0;
        while let Some(span) = cursor {
            let Some(parent_id) = span.parent_id.clone() else {
                break;
            };
            if selected.contains(&parent_id) || guard >= 64 {
                break;
            }
            if selected.len() as f64 >= max_spans {
                closure_incomplete = true;
                break;
            }
            if add(&parent_id, &mut selected, &mut selection_order) {
                closure_added += 1;
            }
            cursor = by_id.get(&parent_id).copied();
            guard += 1;
        }
    }
    let selected_ids: Vec<String> = spans
        .iter()
        .filter(|span| selected.contains(&span.id))
        .map(|span| span.id.clone())
        .collect();
    let keep = selected_ids.len();
    let mut notes: Vec<String> = Vec::new();
    if selected.len() < total {
        notes.push(format!(
            "span 数 {total} 超过导出上限 {}，保留 {keep} 个（关键路径/未完成/root/self Top 优先，父链闭包）；省略 {} 个。",
            format_number(max_spans),
            total - selected.len()
        ));
    }
    if closure_incomplete {
        notes.push(
            "父链闭包触达上限，部分 span 的祖先未全部保留（见 spanExport.closureIncomplete）。"
                .to_string(),
        );
    }
    Selection {
        strategy: "priority-tree",
        total,
        keep,
        dropped: total - keep,
        selected_ids,
        critical_path: critical_selected,
        closure_added,
        notes,
    }
}

/// `planSpanExport`: what an export would keep, without materializing spans.
pub fn plan_span_export(tree: &SpanTree, max_spans: Option<f64>) -> JsValue {
    let max_spans = max_spans
        .filter(|number| number.is_finite())
        .unwrap_or(DEFAULT_MAX_SPANS)
        .max(1.0)
        .floor();
    let total = tree.spans.len();
    if total as f64 <= max_spans {
        let critical = critical_path(tree, None);
        let count = critical
            .get("spanCount")
            .and_then(JsValue::as_f64)
            .unwrap_or(0.0);
        return JsValue::object([
            ("version", JsValue::Number(TRACE_BUDGET_VERSION)),
            ("strategy", JsValue::String("none".to_string())),
            ("total", JsValue::Number(total as f64)),
            ("keep", JsValue::Number(total as f64)),
            ("dropped", JsValue::Number(0.0)),
            ("criticalPathSpans", JsValue::Number(count)),
            ("closureAdded", JsValue::Number(0.0)),
            ("maxSpans", JsValue::Number(max_spans)),
            ("notes", JsValue::Array(Vec::new())),
        ]);
    }
    let spans: Vec<SelectSpan> = tree.spans.iter().map(select_span_from_tree).collect();
    let critical = critical_path(tree, None);
    let critical_ids: Vec<String> = critical
        .get("spans")
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|span| span.get("id").and_then(JsValue::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let selection = select_spans(&spans, &tree.roots, &critical_ids, max_spans);
    JsValue::object([
        ("version", JsValue::Number(TRACE_BUDGET_VERSION)),
        ("strategy", JsValue::String(selection.strategy.to_string())),
        ("total", JsValue::Number(selection.total as f64)),
        ("keep", JsValue::Number(selection.keep as f64)),
        ("dropped", JsValue::Number(selection.dropped as f64)),
        (
            "criticalPathSpans",
            JsValue::Number(selection.critical_path.len() as f64),
        ),
        (
            "closureAdded",
            JsValue::Number(selection.closure_added as f64),
        ),
        ("maxSpans", JsValue::Number(max_spans)),
        (
            "notes",
            JsValue::array(selection.notes.into_iter().map(JsValue::String)),
        ),
    ])
}

/// Build the fallback span list for the compaction path when `spans` is a
/// plain JSON array. Public spans have no `dur` field, so every entry counts
/// as unfinished, which is exactly what `span.dur == null` evaluates to.
fn select_spans_from_array(spans: &[JsValue], max_spans: f64) -> (Vec<JsValue>, Selection) {
    let mut list: Vec<SelectSpan> = Vec::new();
    let mut by_id: HashSet<String> = HashSet::new();
    for span in spans {
        let Some(id) = span.get("id") else {
            continue;
        };
        by_id.insert(js_string(id));
    }
    for span in spans {
        let Some(raw_id) = span.get("id") else {
            continue;
        };
        let id = js_string(raw_id);
        let dur = span.get("dur").and_then(JsValue::as_f64);
        let parent_id = match span.get("parentId") {
            Some(value) if !value.is_nullish() => Some(js_string(value)),
            _ => None,
        };
        list.push(SelectSpan {
            id,
            dur_ms: span.get("durMs").and_then(JsValue::as_f64),
            self_ms: span.get("selfMs").and_then(JsValue::as_f64),
            parent_id,
            dur,
        });
    }
    let roots: Vec<String> = list
        .iter()
        .filter(|span| match &span.parent_id {
            Some(parent) => !by_id.contains(parent),
            None => true,
        })
        .map(|span| span.id.clone())
        .collect();
    let selection = select_spans(&list, &roots, &[], max_spans);
    // `publicSpanOf` on an input public span: `phase` comes from the missing
    // `ph` (so it is omitted), `children` is a count (not an array), `frame`
    // passes through unchanged and `unfinished` is true because there is no
    // `dur` field.
    let mut output: Vec<JsValue> = Vec::new();
    for id in &selection.selected_ids {
        let Some(span) = spans
            .iter()
            .find(|item| item.get("id").map(js_string).as_deref() == Some(id.as_str()))
        else {
            continue;
        };
        output.push(JsValue::object([
            ("id", span.get("id").cloned().unwrap_or(JsValue::Undefined)),
            (
                "name",
                span.get("name").cloned().unwrap_or(JsValue::Undefined),
            ),
            (
                "cat",
                span.get("cat").cloned().unwrap_or(JsValue::Undefined),
            ),
            ("tsMs", span.get("tsMs").cloned().unwrap_or(JsValue::Null)),
            ("durMs", span.get("durMs").cloned().unwrap_or(JsValue::Null)),
            (
                "selfMs",
                span.get("selfMs").cloned().unwrap_or(JsValue::Null),
            ),
            ("depth", span.get("depth").cloned().unwrap_or(JsValue::Null)),
            (
                "parentId",
                span.get("parentId").cloned().unwrap_or(JsValue::Null),
            ),
            ("children", JsValue::Number(0.0)),
            ("frame", span.get("frame").cloned().unwrap_or(JsValue::Null)),
            (
                "url",
                span.get("url").cloned().unwrap_or(JsValue::Undefined),
            ),
            (
                "thread",
                span.get("thread").cloned().unwrap_or(JsValue::Null),
            ),
            (
                "process",
                span.get("process").cloned().unwrap_or(JsValue::Null),
            ),
            ("unfinished", JsValue::Bool(true)),
        ]));
    }
    (output, selection)
}

// ---------------------------------------------------------------------------
// Export planning
// ---------------------------------------------------------------------------

/// Budget knobs for [`plan_trace_export`] / [`compact_trace`].
#[derive(Clone, Debug, Default)]
pub struct PlanOptions {
    /// Event count cap.
    pub max_events: Option<f64>,
    /// Span count cap.
    pub max_spans: Option<f64>,
    /// Step count cap.
    pub max_steps: Option<f64>,
    /// State body character cap.
    pub max_state_chars: Option<f64>,
    /// Screenshot count cap.
    pub max_screenshots: Option<f64>,
    /// Per-screenshot byte cap.
    pub max_screenshot_bytes: Option<f64>,
    /// Total exported trace byte cap.
    pub max_bytes: Option<f64>,
    /// Sampling strategy used when events are dropped during compaction.
    pub strategy: Option<String>,
    /// Sampling seed.
    pub seed: Option<String>,
    /// Compact even when the estimate is under the byte cap.
    pub force: bool,
}

/// Resolved budget numbers and the plan decision.
#[derive(Clone, Debug)]
pub struct ExportPlan {
    /// Resolved budget object, in output order.
    pub budget: JsValue,
    /// `maxBytes` (also kept separate for decisions).
    pub max_bytes: f64,
    /// `min`... per-field caps.
    pub max_events: f64,
    /// Span cap.
    pub max_spans: f64,
    /// Step cap.
    pub max_steps: f64,
    /// State body cap.
    pub max_state_chars: f64,
    /// Screenshot count cap.
    pub max_screenshots: f64,
    /// Screenshot byte cap.
    pub max_screenshot_bytes: f64,
    /// `full` | `compact` | `sampled`.
    pub level: &'static str,
    /// True when the estimated size exceeds `maxBytes`.
    pub degraded: bool,
    /// True when there is something that could be trimmed.
    pub would_degrade: bool,
    /// Estimated bytes (may be `None` when JSON serialization fails).
    pub estimated_bytes: Option<f64>,
    /// Planned actions.
    pub actions: Vec<JsValue>,
    /// Notes.
    pub notes: Vec<String>,
}

fn resolve_plan_options(options: &PlanOptions) -> ExportPlan {
    let floor_or = |value: Option<f64>, default: f64| -> f64 {
        value
            .filter(|number| number.is_finite())
            .unwrap_or(default)
            .floor()
    };
    let max_events = floor_or(options.max_events, DEFAULT_MAX_EVENTS);
    let max_spans = floor_or(options.max_spans, DEFAULT_MAX_SPANS).max(1.0);
    let max_steps = floor_or(options.max_steps, DEFAULT_MAX_STEPS).max(1.0);
    let max_state_chars = floor_or(options.max_state_chars, DEFAULT_MAX_STATE_CHARS).max(16.0);
    let max_screenshots = floor_or(options.max_screenshots, DEFAULT_MAX_SCREENSHOTS).max(0.0);
    let max_screenshot_bytes =
        floor_or(options.max_screenshot_bytes, DEFAULT_MAX_SCREENSHOT_BYTES).max(1024.0);
    let max_bytes = floor_or(options.max_bytes, DEFAULT_MAX_EXPORT_BYTES).max(1024.0);
    ExportPlan {
        budget: JsValue::object([
            ("maxEvents", JsValue::Number(max_events)),
            ("maxSpans", JsValue::Number(max_spans)),
            ("maxSteps", JsValue::Number(max_steps)),
            ("maxStateChars", JsValue::Number(max_state_chars)),
            ("maxScreenshots", JsValue::Number(max_screenshots)),
            ("maxScreenshotBytes", JsValue::Number(max_screenshot_bytes)),
            ("maxBytes", JsValue::Number(max_bytes)),
        ]),
        max_bytes,
        max_events,
        max_spans,
        max_steps,
        max_state_chars,
        max_screenshots,
        max_screenshot_bytes,
        level: "full",
        degraded: false,
        would_degrade: false,
        estimated_bytes: None,
        actions: Vec::new(),
        notes: Vec::new(),
    }
}

/// `screenshotDataOf`: the `data:image/...` payload of a screenshot entry.
fn screenshot_data_of(item: &JsValue) -> String {
    let matches = |text: &str| text.len() >= 11 && text[..11].eq_ignore_ascii_case("data:image/");
    match item {
        JsValue::String(text) => {
            if matches(text) {
                text.clone()
            } else {
                String::new()
            }
        }
        JsValue::Object(_) => match item.get("dataUrl") {
            Some(JsValue::String(text)) if matches(text) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// Truncate a string-like state body, preserving the original character count
/// in the suffix. A cut through a surrogate pair keeps the exact UTF-16 units
/// so JSON escapes it the way `JSON.stringify` does.
pub fn truncate_state_body(body: &JsValue, max_chars: usize) -> (JsValue, bool, usize) {
    let Some(length) = js_utf16_len(body) else {
        return (body.clone(), false, 0);
    };
    if length <= max_chars {
        return (body.clone(), false, length);
    }
    let suffix = format!("…（已截断，共 {length} 字符）");
    (
        utf16_truncate_with_suffix(&js_string(body), max_chars, &suffix),
        true,
        length,
    )
}

/// `planTraceExport`: decide whether an export must be compacted.
pub fn plan_trace_export(trace: &JsValue, options: &PlanOptions) -> ExportPlan {
    let mut plan = resolve_plan_options(options);
    let trace_events = array_field(trace, "traceEvents");
    let spans = array_field(trace, "spans");
    let steps = array_field(trace, "steps");
    let states = array_field(trace, "states");
    let screenshots = array_field(trace, "screenshots");
    let mut actions: Vec<JsValue> = Vec::new();
    if trace_events.len() as f64 > plan.max_events {
        actions.push(JsValue::object([
            ("kind", JsValue::String("sample-events".to_string())),
            ("reason", JsValue::String("events-over-budget".to_string())),
            ("from", JsValue::Number(trace_events.len() as f64)),
            ("to", JsValue::Number(plan.max_events)),
        ]));
    }
    if spans.len() as f64 > plan.max_spans {
        actions.push(JsValue::object([
            ("kind", JsValue::String("truncate-spans".to_string())),
            ("reason", JsValue::String("spans-over-budget".to_string())),
            ("from", JsValue::Number(spans.len() as f64)),
            ("to", JsValue::Number(plan.max_spans)),
        ]));
    }
    if steps.len() as f64 > plan.max_steps {
        actions.push(JsValue::object([
            ("kind", JsValue::String("truncate-steps".to_string())),
            ("reason", JsValue::String("steps-over-budget".to_string())),
            ("from", JsValue::Number(steps.len() as f64)),
            ("to", JsValue::Number(plan.max_steps)),
        ]));
    }
    let long_states = states
        .iter()
        .filter(|state| {
            state
                .get("body")
                .and_then(js_utf16_len)
                .is_some_and(|length| (length as f64) > plan.max_state_chars)
        })
        .count();
    if long_states > 0 {
        actions.push(JsValue::object([
            ("kind", JsValue::String("truncate-state-bodies".to_string())),
            (
                "reason",
                JsValue::String("state-body-over-budget".to_string()),
            ),
            ("from", JsValue::Number(long_states as f64)),
            ("to", JsValue::Number(0.0)),
        ]));
    }
    let valid_screenshots: Vec<String> = screenshots
        .iter()
        .map(screenshot_data_of)
        .filter(|data| !data.is_empty())
        .collect();
    let oversized = valid_screenshots
        .iter()
        .filter(|data| (byte_length(data) as f64) > plan.max_screenshot_bytes)
        .count();
    if (valid_screenshots.len() as f64) > plan.max_screenshots || oversized > 0 {
        actions.push(JsValue::object([
            ("kind", JsValue::String("drop-screenshots".to_string())),
            (
                "reason",
                JsValue::String(
                    if (valid_screenshots.len() as f64) > plan.max_screenshots {
                        "screenshots-over-budget"
                    } else {
                        "screenshot-over-size"
                    }
                    .to_string(),
                ),
            ),
            ("from", JsValue::Number(screenshots.len() as f64)),
            (
                "to",
                JsValue::Number((valid_screenshots.len() as f64).min(plan.max_screenshots)),
            ),
            ("oversized", JsValue::Number(oversized as f64)),
        ]));
    }
    let estimated = estimate_json_bytes(trace);
    let over_bytes = estimated.is_some_and(|bytes| bytes > plan.max_bytes);
    let would_degrade = !actions.is_empty();
    let mut level = "full";
    if over_bytes {
        let changes_structure = actions.iter().any(|action| {
            matches!(
                action.get("kind").and_then(JsValue::as_str),
                Some("sample-events") | Some("truncate-spans")
            )
        });
        level = if changes_structure {
            "sampled"
        } else {
            "compact"
        };
    }
    let mut notes: Vec<String> = actions
        .iter()
        .map(|action| {
            format!(
                "{}：{}（from={}, to={}）",
                action.get("kind").and_then(JsValue::as_str).unwrap_or(""),
                action.get("reason").and_then(JsValue::as_str).unwrap_or(""),
                action
                    .get("from")
                    .map(js_string)
                    .unwrap_or_else(|| "undefined".to_string()),
                action
                    .get("to")
                    .map(js_string)
                    .unwrap_or_else(|| "undefined".to_string())
            )
        })
        .collect();
    if over_bytes {
        notes.insert(
            0,
            format!(
                "估算体积 {}B 超过上限 {}B，必须降级。",
                estimated
                    .map(format_number)
                    .unwrap_or_else(|| "null".to_string()),
                format_number(plan.max_bytes)
            ),
        );
    } else if would_degrade {
        notes.insert(
            0,
            "体积在上限内，但存在可裁剪项（force 时执行；默认不改写输出）。".to_string(),
        );
    }
    plan.level = level;
    plan.degraded = over_bytes;
    plan.would_degrade = would_degrade;
    plan.estimated_bytes = estimated;
    plan.actions = actions;
    plan.notes = notes;
    plan
}

/// The plan object in its serialized field order.
pub fn plan_to_js(plan: &ExportPlan) -> JsValue {
    JsValue::object([
        ("version", JsValue::Number(TRACE_BUDGET_VERSION)),
        ("budget", plan.budget.clone()),
        ("level", JsValue::String(plan.level.to_string())),
        ("degraded", JsValue::Bool(plan.degraded)),
        ("wouldDegrade", JsValue::Bool(plan.would_degrade)),
        (
            "estimatedBytes",
            plan.estimated_bytes
                .map(JsValue::Number)
                .unwrap_or(JsValue::Null),
        ),
        ("actions", JsValue::Array(plan.actions.clone())),
        (
            "notes",
            JsValue::array(plan.notes.iter().cloned().map(JsValue::String)),
        ),
    ])
}

fn compact_once(trace: &JsValue, options: &PlanOptions) -> (JsValue, ExportPlan) {
    let plan = plan_trace_export(trace, options);
    let mut out = trace.clone();
    let actions = plan.actions.clone();
    let mut sampling_summary: Option<JsValue> = None;
    if out
        .get("traceEvents")
        .and_then(JsValue::as_array)
        .is_some_and(|items| (items.len() as f64) > plan.max_events)
    {
        let events = array_clone(&out, "traceEvents");
        let sampling = sample_trace_events(
            &events,
            &SampleOptions {
                max_events: Some(plan.max_events),
                strategy: options.strategy.clone(),
                seed: options.seed.clone(),
            },
        );
        out.insert("traceEvents", JsValue::Array(sampling.events.clone()));
        let summary = sampling.summary();
        out.insert("sampling", summary.clone());
        sampling_summary = Some(summary);
    }
    if out
        .get("spans")
        .and_then(JsValue::as_array)
        .is_some_and(|items| (items.len() as f64) > plan.max_spans)
    {
        let spans = array_clone(&out, "spans");
        let (selected_spans, selection) = select_spans_from_array(&spans, plan.max_spans);
        out.insert("spans", JsValue::Array(selected_spans));
        out.insert(
            "spanExport",
            JsValue::object([
                ("version", JsValue::Number(TRACE_BUDGET_VERSION)),
                ("strategy", JsValue::String(selection.strategy.to_string())),
                ("total", JsValue::Number(selection.total as f64)),
                ("keep", JsValue::Number(selection.keep as f64)),
                ("dropped", JsValue::Number(selection.dropped as f64)),
                (
                    "criticalPathSpans",
                    JsValue::Number(selection.critical_path.len() as f64),
                ),
                (
                    "closureAdded",
                    JsValue::Number(selection.closure_added as f64),
                ),
                (
                    "notes",
                    JsValue::array(selection.notes.into_iter().map(JsValue::String)),
                ),
            ]),
        );
    }
    if out
        .get("steps")
        .and_then(JsValue::as_array)
        .is_some_and(|items| (items.len() as f64) > plan.max_steps)
    {
        let steps = array_clone(&out, "steps");
        let total = steps.len();
        let head = (plan.max_steps / 2.0).ceil() as usize;
        let tail = (plan.max_steps - head as f64).max(0.0) as usize;
        let mut kept: Vec<JsValue> = steps.iter().take(head).cloned().collect();
        if tail > 0 {
            kept.extend(steps.iter().skip(total - tail).cloned());
        }
        let kept_len = kept.len();
        out.insert("steps", JsValue::Array(kept));
        out.insert(
            "stepsTruncated",
            JsValue::object([
                (
                    "total",
                    JsValue::Number(
                        trace
                            .get("steps")
                            .and_then(JsValue::as_array)
                            .map(|items| items.len())
                            .unwrap_or(0) as f64,
                    ),
                ),
                ("kept", JsValue::Number(kept_len as f64)),
                (
                    "dropped",
                    JsValue::Number(
                        (trace
                            .get("steps")
                            .and_then(JsValue::as_array)
                            .map(|items| items.len())
                            .unwrap_or(0)
                            - kept_len) as f64,
                    ),
                ),
                ("strategy", JsValue::String("head-tail".to_string())),
            ]),
        );
    }
    if let Some(states) = out
        .get("states")
        .and_then(JsValue::as_array)
        .map(<[JsValue]>::to_vec)
    {
        let mut truncated_states = 0usize;
        let mapped: Vec<JsValue> = states
            .iter()
            .map(|state| {
                let Some(body) = state
                    .get("body")
                    .filter(|value| js_utf16_len(value).is_some())
                else {
                    return state.clone();
                };
                let (clipped, truncated, original) =
                    truncate_state_body(body, plan.max_state_chars as usize);
                if !truncated {
                    return state.clone();
                }
                truncated_states += 1;
                let mut next = state.clone();
                next.insert("body", clipped);
                next.insert("bodyTruncated", JsValue::Bool(true));
                next.insert("bodyOriginalChars", JsValue::Number(original as f64));
                next
            })
            .collect();
        out.insert("states", JsValue::Array(mapped));
        if truncated_states > 0 {
            out.insert(
                "statesTruncated",
                JsValue::object([
                    ("states", JsValue::Number(truncated_states as f64)),
                    ("maxChars", JsValue::Number(plan.max_state_chars)),
                ]),
            );
        }
    }
    if let Some(screenshots) = out
        .get("screenshots")
        .and_then(JsValue::as_array)
        .map(<[JsValue]>::to_vec)
    {
        let kept: Vec<JsValue> = screenshots
            .iter()
            .filter(|item| {
                let data = screenshot_data_of(item);
                !data.is_empty() && (byte_length(&data) as f64) <= plan.max_screenshot_bytes
            })
            .take(plan.max_screenshots as usize)
            .cloned()
            .collect();
        if kept.len() != screenshots.len() {
            out.insert(
                "screenshotsTruncated",
                JsValue::object([
                    ("total", JsValue::Number(screenshots.len() as f64)),
                    ("kept", JsValue::Number(kept.len() as f64)),
                    (
                        "dropped",
                        JsValue::Number((screenshots.len() - kept.len()) as f64),
                    ),
                ]),
            );
            out.insert("screenshots", JsValue::Array(kept));
        }
    }
    let estimated = estimate_json_bytes(&out);
    let mut level = plan.level;
    if level == "full" {
        let changes_structure = actions.iter().any(|action| {
            matches!(
                action.get("kind").and_then(JsValue::as_str),
                Some("sample-events") | Some("truncate-spans")
            )
        });
        level = if changes_structure {
            "sampled"
        } else {
            "compact"
        };
    }
    if estimated.is_some_and(|bytes| bytes > plan.max_bytes) {
        level = "minimal";
    }
    let budget = JsValue::object([
        ("version", JsValue::Number(TRACE_BUDGET_VERSION)),
        ("level", JsValue::String(level.to_string())),
        ("degraded", JsValue::Bool(true)),
        (
            "estimatedBytes",
            estimated.map(JsValue::Number).unwrap_or(JsValue::Null),
        ),
        ("actions", JsValue::Array(actions.clone())),
        (
            "notes",
            JsValue::array(plan.notes.iter().cloned().map(JsValue::String)),
        ),
        ("maxBytes", JsValue::Number(plan.max_bytes)),
    ]);
    out.insert("exportBudget", budget.clone());
    let _ = sampling_summary;
    let mut result_plan = plan;
    result_plan.level = level;
    result_plan.estimated_bytes = estimated;
    (out, result_plan)
}

/// Apply byte-budget degradation to a trace (returns a new value).
///
/// Compaction only runs when the estimate exceeds `maxBytes` (or `force` is
/// set). If the compacted trace still exceeds the cap it degrades to a
/// minimal summary page that keeps counts and evidence.
pub fn compact_trace(trace: &JsValue, options: &PlanOptions) -> (JsValue, JsValue) {
    let plan0 = plan_trace_export(trace, options);
    if !plan0.degraded && !options.force {
        return (trace.clone(), plan_to_js(&plan0));
    }
    let (mut out, plan) = compact_once(trace, options);
    if plan.level == "minimal" {
        let mut minimal = out.clone();
        minimal.remove("spans");
        minimal.remove("traceEvents");
        if let Some(steps) = minimal
            .get("steps")
            .and_then(JsValue::as_array)
            .map(<[JsValue]>::to_vec)
        {
            if steps.len() > 50 {
                let head = 25usize;
                let tail = 25usize;
                let mut kept: Vec<JsValue> = steps.iter().take(head).cloned().collect();
                kept.extend(steps.iter().skip(steps.len() - tail).cloned());
                minimal.insert("steps", JsValue::Array(kept));
                let existing = minimal
                    .get("stepsTruncated")
                    .cloned()
                    .unwrap_or_else(|| JsValue::Object(Vec::new()));
                let mut truncated = existing;
                truncated.insert("minimal", JsValue::Bool(true));
                truncated.insert(
                    "kept",
                    JsValue::Number(
                        minimal
                            .get("steps")
                            .and_then(JsValue::as_array)
                            .map(|items| items.len())
                            .unwrap_or(0) as f64,
                    ),
                );
                minimal.insert("stepsTruncated", truncated);
            }
        }
        if let Some(states) = minimal
            .get("states")
            .and_then(JsValue::as_array)
            .map(<[JsValue]>::to_vec)
        {
            let mapped: Vec<JsValue> = states
                .iter()
                .take(50)
                .map(|state| {
                    let Some(body) = state
                        .get("body")
                        .filter(|value| js_utf16_len(value).is_some())
                    else {
                        return state.clone();
                    };
                    let mut next = state.clone();
                    next.insert("body", js_utf16_slice(body, 0, 500));
                    next.insert("bodyTruncated", JsValue::Bool(true));
                    next
                })
                .collect();
            minimal.insert("states", JsValue::Array(mapped));
            let existing = minimal
                .get("statesTruncated")
                .cloned()
                .unwrap_or_else(|| JsValue::Object(Vec::new()));
            let mut truncated = existing;
            truncated.insert("minimal", JsValue::Bool(true));
            minimal.insert("statesTruncated", truncated);
        }
        minimal.insert("screenshots", JsValue::Array(Vec::new()));
        minimal.insert(
            "screenshotsTruncated",
            JsValue::object([
                ("minimal", JsValue::Bool(true)),
                ("kept", JsValue::Number(0.0)),
            ]),
        );
        let minimal_bytes = estimate_json_bytes(&minimal);
        let previous = minimal
            .get("exportBudget")
            .cloned()
            .unwrap_or_else(|| JsValue::Object(Vec::new()));
        let mut budget = previous;
        budget.insert("level", JsValue::String("minimal".to_string()));
        budget.insert(
            "estimatedBytes",
            minimal_bytes.map(JsValue::Number).unwrap_or(JsValue::Null),
        );
        let mut notes = budget
            .get("notes")
            .and_then(JsValue::as_array)
            .map(|items| items.to_vec())
            .unwrap_or_default();
        notes.push(JsValue::String(
            "仍超过字节上限，已降级为 minimal（只保留摘要与计数）。".to_string(),
        ));
        budget.insert("notes", JsValue::Array(notes));
        minimal.insert("exportBudget", budget.clone());
        return (minimal, budget);
    }
    let budget = out
        .get("exportBudget")
        .cloned()
        .unwrap_or_else(|| JsValue::Object(Vec::new()));
    let _ = &mut out;
    (out, budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::to_compact;

    #[test]
    fn event_units_keep_pairs_together() {
        let events = JsValue::from_json(&serde_json::json!([
            {"ph": "M", "name": "process_name", "pid": 1, "args": {"name": "P"}},
            {"ph": "B", "ts": 100, "pid": 1, "tid": 1},
            {"ph": "E", "ts": 300, "pid": 1, "tid": 1},
            {"ph": "X", "ts": 400, "dur": 50},
            {"ph": "S", "ts": 500, "cat": "c", "id": "a"},
            {"ph": "T", "ts": 600, "cat": "c", "id": "a"},
            {"ph": "F", "ts": 700, "cat": "c", "id": "a"},
            {"ph": "E", "ts": 800}
        ]));
        let built = build_trace_event_units(events.as_array().unwrap());
        assert_eq!(built.metadata, vec![0]);
        assert_eq!(built.unpaired, vec![7]);
        assert_eq!(built.units.len(), 3);
        assert_eq!(built.units[0].indices, vec![1, 2]);
        assert_eq!(built.units[1].indices, vec![3]);
        assert_eq!(built.units[2].indices, vec![4, 5, 6]);
        assert_eq!(built.units[0].dur_us, 200.0);
    }

    #[test]
    fn sampling_keeps_within_budget_and_reports() {
        let mut list = Vec::new();
        for index in 0..10 {
            list.push(
                serde_json::json!({"ph": "X", "name": "e", "ts": index * 100, "dur": index * 10}),
            );
        }
        let events = JsValue::from_json(&serde_json::Value::Array(list));
        let sampling = sample_trace_events(
            events.as_array().unwrap(),
            &SampleOptions {
                max_events: Some(5.0),
                ..SampleOptions::default()
            },
        );
        assert_eq!(sampling.total, 10);
        assert_eq!(sampling.kept, 5);
        assert_eq!(sampling.strategy, "duration-priority");
        let summary = sampling.summary();
        assert_eq!(summary.get("kept").and_then(JsValue::as_f64), Some(5.0));
        assert_eq!(
            summary
                .path(&["units", "byKind"])
                .and_then(|value| value.get("complete"))
                .and_then(JsValue::as_f64),
            Some(5.0)
        );
    }

    #[test]
    fn plan_marks_oversized_state_bodies() {
        let trace = JsValue::from_json(&serde_json::json!({
            "states": [{"id": "s1", "body": "x".repeat(5000)}],
            "steps": []
        }));
        let plan = plan_trace_export(&trace, &PlanOptions::default());
        assert_eq!(plan.level, "full");
        assert!(!plan.degraded);
        assert!(plan.would_degrade);
        assert_eq!(plan.actions.len(), 1);
        assert_eq!(
            plan.actions[0].get("kind").and_then(JsValue::as_str),
            Some("truncate-state-bodies")
        );
        assert!(to_compact(&plan_to_js(&plan)).contains("truncate-state-bodies"));
    }

    #[test]
    fn truncate_state_body_matches_js_suffix() {
        let (body, truncated, original) =
            truncate_state_body(&JsValue::String("abcdef".to_string()), 3);
        assert!(truncated);
        assert_eq!(original, 6);
        assert_eq!(body.as_str(), Some("abc…（已截断，共 6 字符）"));
        let (body, truncated, original) =
            truncate_state_body(&JsValue::String("abc".to_string()), 3);
        assert!(!truncated);
        assert_eq!(original, 3);
        assert_eq!(body.as_str(), Some("abc"));
        // A cut through a surrogate pair keeps the lone unit; JSON writes it
        // as an escape, matching JSON.stringify.
        let (body, truncated, original) =
            truncate_state_body(&JsValue::String("ab😀cd".to_string()), 3);
        assert!(truncated);
        assert_eq!(original, 6);
        assert_eq!(to_compact(&body), "\"ab\\ud83d…（已截断，共 6 字符）\"");
        assert_eq!(js_string(&body), "ab\u{FFFD}…（已截断，共 6 字符）");
    }
}
