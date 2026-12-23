//! Offline, dependency-free HTML trace viewer.
//!
//! Renders a Trace v3 document into one self-contained HTML file: the step
//! timeline, target and value details, before/after state text, span tree,
//! critical path, cross-frame table, causal chains, network timeline and
//! screenshots. Dynamic content is HTML-escaped; output limits (steps, rows,
//! state body characters, screenshot bytes, total HTML bytes) are applied
//! explicitly and reported in the returned statistics. When the HTML exceeds
//! the byte cap it is first re-rendered with relaxed limits and then, if still
//! too large, replaced by a minimal summary page; both downgrades are noted.

use crate::js::{
    byte_length, format_number, js_number, js_round, js_string, to_compact, utf16_len, utf16_slice,
    JsValue,
};
use crate::spans::{build_span_tree, query_spans, summarize_spans, QueryOptions, SpanOptions};
use crate::v3::iso_from_ms;

const MAX_INDENT_DEPTH: i64 = 32;

/// Default viewer limits (mirrors the JavaScript `VIEWER_LIMITS`).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewerLimits {
    /// Step rows rendered.
    pub steps: usize,
    /// Network rows rendered.
    pub network: usize,
    /// Screenshots rendered.
    pub screenshots: usize,
    /// Per-screenshot byte cap.
    pub screenshot_bytes: usize,
    /// Span rows rendered.
    pub span_rows: usize,
    /// Span table page size.
    pub span_page_size: usize,
    /// Causal chains rendered.
    pub causal_chains: usize,
    /// Causal nodes per chain.
    pub causal_nodes: usize,
    /// Causal page size.
    pub causal_page_size: usize,
    /// Network page size.
    pub network_page_size: usize,
    /// State body character cap.
    pub state_body_chars: usize,
    /// Step value character cap.
    pub step_value_chars: usize,
    /// Target/name/label character cap.
    pub label_chars: usize,
    /// URL character cap.
    pub url_chars: usize,
    /// Total HTML byte cap.
    pub max_html_bytes: usize,
}

impl Default for ViewerLimits {
    fn default() -> Self {
        Self {
            steps: 500,
            network: 300,
            screenshots: 20,
            screenshot_bytes: 2 * 1024 * 1024,
            span_rows: 2000,
            span_page_size: 100,
            causal_chains: 100,
            causal_nodes: 64,
            causal_page_size: 25,
            network_page_size: 100,
            state_body_chars: 4000,
            step_value_chars: 500,
            label_chars: 200,
            url_chars: 1000,
            max_html_bytes: 6 * 1024 * 1024,
        }
    }
}

fn relaxed_limits() -> ViewerLimits {
    ViewerLimits {
        steps: 80,
        network: 40,
        screenshots: 4,
        screenshot_bytes: 500 * 1024,
        span_rows: 200,
        span_page_size: 50,
        causal_chains: 20,
        causal_nodes: 16,
        causal_page_size: 10,
        network_page_size: 40,
        state_body_chars: 800,
        step_value_chars: 200,
        label_chars: 120,
        url_chars: 300,
        max_html_bytes: 6 * 1024 * 1024,
    }
}

/// Single-limit overrides accepted from the CLI (`--limit`, `--max-chars`).
#[derive(Clone, Debug, Default)]
pub struct LimitOverrides {
    /// `limits.spanPageSize`.
    pub span_page_size: Option<f64>,
    /// `limits.stateBodyChars`.
    pub state_body_chars: Option<f64>,
    /// Any other limit name (kept for API fidelity; the CLI uses the two above).
    pub extra: Vec<(String, f64)>,
}

fn resolve_limits(overrides: &LimitOverrides) -> ViewerLimits {
    let mut limits = ViewerLimits::default();
    let mut apply = |name: &str, value: f64| {
        if !value.is_finite() || value <= 0.0 {
            return;
        }
        let value = value.floor() as usize;
        match name {
            "steps" => limits.steps = value,
            "network" => limits.network = value,
            "screenshots" => limits.screenshots = value,
            "screenshotBytes" => limits.screenshot_bytes = value,
            "spanRows" => limits.span_rows = value,
            "spanPageSize" => limits.span_page_size = value,
            "causalChains" => limits.causal_chains = value,
            "causalNodes" => limits.causal_nodes = value,
            "causalPageSize" => limits.causal_page_size = value,
            "networkPageSize" => limits.network_page_size = value,
            "stateBodyChars" => limits.state_body_chars = value,
            "stepValueChars" => limits.step_value_chars = value,
            "labelChars" => limits.label_chars = value,
            "urlChars" => limits.url_chars = value,
            "maxHtmlBytes" => limits.max_html_bytes = value,
            _ => {}
        }
    };
    if let Some(value) = overrides.span_page_size {
        apply("spanPageSize", value);
    }
    if let Some(value) = overrides.state_body_chars {
        apply("stateBodyChars", value);
    }
    for (name, value) in &overrides.extra {
        apply(name, *value);
    }
    limits
}

/// Render options; `None` limits mean the viewer defaults.
#[derive(Clone, Debug, Default)]
pub struct ViewerOptions {
    /// Title override (`options.title`).
    pub title: Option<String>,
    /// Limit overrides.
    pub limits: Option<LimitOverrides>,
    /// HTML byte cap.
    pub max_html_bytes: Option<f64>,
    /// Extra guard notes printed in the header.
    pub guard_notes: Vec<String>,
}

/// `escapeHtml`: escapes `& < > " '` (text and attributes share it).
pub fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn text(value: &str) -> String {
    escape_html(value)
}

/// `safeString(value, fallback)`: nullish → fallback, numbers use
/// `Number::toString` (non-finite → fallback), arrays/objects use
/// `JSON.stringify`.
pub fn safe_string(value: Option<&JsValue>, fallback: &str) -> String {
    match value {
        None | Some(JsValue::Undefined) | Some(JsValue::Null) => fallback.to_string(),
        Some(JsValue::String(text)) => text.clone(),
        Some(JsValue::Utf16(units)) => String::from_utf16_lossy(units),
        Some(JsValue::Number(number)) => {
            if number.is_finite() {
                format_number(*number)
            } else {
                fallback.to_string()
            }
        }
        Some(JsValue::Bool(true)) => "true".to_string(),
        Some(JsValue::Bool(false)) => "false".to_string(),
        Some(other) => to_compact(other),
    }
}

fn field_safe(value: &JsValue, key: &str, fallback: &str) -> String {
    safe_string(value.get(key), fallback)
}

fn field_truthy<'a>(value: &'a JsValue, key: &str) -> Option<&'a JsValue> {
    value.get(key).filter(|item| item.truthy())
}

fn number_or(value: Option<&JsValue>, fallback: f64) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() {
        number
    } else {
        fallback
    }
}

fn array_of<'a>(value: &'a JsValue, key: &str) -> &'a [JsValue] {
    value.get(key).and_then(JsValue::as_array).unwrap_or(&[])
}

fn is_data_image(value: Option<&JsValue>) -> bool {
    let Some(JsValue::String(text)) = value else {
        return false;
    };
    if text.len() < 11 || !text[..11].eq_ignore_ascii_case("data:image/") {
        return false;
    }
    let rest = &text[11..];
    let Some(end) = rest.find(";base64,") else {
        return false;
    };
    let media = &rest[..end];
    !media.is_empty()
        && media
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-'))
}

/// `truncateText`: UTF-16 length aware, keeps the original character count.
pub fn truncate_text(value: &str, max: usize) -> String {
    let length = utf16_len(value);
    if max == 0 || length <= max {
        return value.to_string();
    }
    format!(
        "{}…（已截断，共 {} 字符）",
        utf16_slice(value, 0, max),
        length
    )
}

fn truncate_field(value: &JsValue, key: &str, max: usize) -> String {
    truncate_text(&field_safe(value, key, ""), max)
}

/// Safe percentage: invalid or negative values are 0, capped at 100, one
/// decimal place.
pub fn share_percent(value: Option<&JsValue>, total: Option<&JsValue>) -> f64 {
    let numerator = number_or(value, 0.0);
    let denominator = number_or(total, 0.0);
    if !(numerator > 0.0) || !(denominator > 0.0) {
        return 0.0;
    }
    (js_round((numerator / denominator) * 1000.0) / 10.0).min(100.0)
}

/// `timeLabel`: `HH:MM:SS.mmm` from an ISO timestamp, or from `Date.parse`.
pub fn time_label(value: Option<&JsValue>) -> String {
    let source = match value {
        Some(item) if item.truthy() => js_string(item),
        _ => String::new(),
    };
    if let Some(label) = regex_time_part(&source) {
        return label;
    }
    match parse_iso_ms(&source) {
        Some(ms) => iso_from_ms(ms).get(11..23).unwrap_or("").to_string(),
        None => String::new(),
    }
}

/// `/T(\d{2}:\d{2}:\d{2}(?:\.\d{1,3})?)/`: returns the captured time part.
fn regex_time_part(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut index = 0;
    while index + 9 <= bytes.len() {
        if bytes[index] == b'T'
            && bytes[index + 1].is_ascii_digit()
            && bytes[index + 2].is_ascii_digit()
            && bytes[index + 3] == b':'
            && bytes[index + 4].is_ascii_digit()
            && bytes[index + 5].is_ascii_digit()
            && bytes[index + 6] == b':'
            && bytes[index + 7].is_ascii_digit()
            && bytes[index + 8].is_ascii_digit()
        {
            let mut end = index + 9;
            if end + 1 < bytes.len() && bytes[end] == b'.' && bytes[end + 1].is_ascii_digit() {
                end += 1;
                let mut digits = 0;
                while end < bytes.len() && bytes[end].is_ascii_digit() && digits < 3 {
                    end += 1;
                    digits += 1;
                }
            }
            return Some(source[index + 1..end].to_string());
        }
        index += 1;
    }
    None
}

fn digits(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        bytes
            .iter()
            .fold(0i64, |value, byte| value * 10 + i64::from(byte - b'0')),
    )
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// A small `Date.parse` subset: ISO-8601 dates and date-times with `Z` or a
/// numeric offset. A date-time without an explicit zone is read as UTC.
fn parse_iso_ms(source: &str) -> Option<f64> {
    let bytes = source.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    let year = digits(bytes.get(0..4)?)?;
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let month = digits(bytes.get(5..7)?)?;
    let day = digits(bytes.get(8..10)?)?;
    let mut millis = days_from_civil(year, month, day).checked_mul(86_400_000)?;
    let mut rest = &bytes[10..];
    if rest.is_empty() {
        return Some(millis as f64);
    }
    if rest[0] != b'T' && rest[0] != b' ' {
        return None;
    }
    rest = &rest[1..];
    if rest.len() < 5 {
        return None;
    }
    let hour = digits(rest.get(0..2)?)?;
    if rest[2] != b':' {
        return None;
    }
    let minute = digits(rest.get(3..5)?)?;
    rest = &rest[5..];
    let mut second = 0i64;
    let mut fraction = 0i64;
    if rest.len() >= 3 && rest[0] == b':' {
        second = digits(rest.get(1..3)?)?;
        rest = &rest[3..];
        if !rest.is_empty() && rest[0] == b'.' {
            let mut end = 1;
            while end < rest.len() && rest[end].is_ascii_digit() {
                end += 1;
            }
            if end == 1 {
                return None;
            }
            let text = std::str::from_utf8(&rest[1..end]).ok()?;
            let mut padded = text.to_string();
            while padded.len() < 3 {
                padded.push('0');
            }
            fraction = padded[..3].parse().ok()?;
            rest = &rest[end..];
        }
    }
    let mut offset_minutes = 0i64;
    if !rest.is_empty() {
        if rest[0] == b'Z' || rest[0] == b'z' {
            if rest.len() != 1 {
                return None;
            }
        } else if rest[0] == b'+' || rest[0] == b'-' {
            let sign = if rest[0] == b'+' { 1 } else { -1 };
            let zone = &rest[1..];
            if zone.len() < 4 {
                return None;
            }
            let (hours, minutes) = if zone.len() >= 5 && zone[2] == b':' {
                (digits(zone.get(0..2)?)?, digits(zone.get(3..5)?)?)
            } else {
                (digits(zone.get(0..2)?)?, digits(zone.get(2..4)?)?)
            };
            offset_minutes = sign * (hours * 60 + minutes);
        } else {
            return None;
        }
    }
    millis = millis
        .checked_add(hour * 3_600_000)?
        .checked_add(minute * 60_000)?
        .checked_add(second * 1000)?
        .checked_add(fraction)?
        .checked_sub(offset_minutes * 60_000)?;
    Some(millis as f64)
}

fn press_key_label(step: &JsValue) -> String {
    let key = field_safe(step, "key", "");
    let modifiers: Vec<String> = step
        .get("modifiers")
        .and_then(JsValue::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| safe_string(Some(item), ""))
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if key.is_empty() {
        return modifiers.join("+");
    }
    if modifiers.is_empty() {
        key
    } else {
        format!("{}+{}", modifiers.join("+"), key)
    }
}

fn target_label(step: &JsValue) -> String {
    let empty = JsValue::Object(Vec::new());
    let target = step
        .get("target")
        .filter(|value| value.truthy())
        .unwrap_or(&empty);
    let fallback = if step.get("op").and_then(JsValue::as_str) == Some("press")
        && !press_key_label(step).is_empty()
    {
        press_key_label(step)
    } else {
        "(未知目标)".to_string()
    };
    for key in ["name", "role", "ref", "ctx"] {
        if let Some(value) = field_truthy(target, key) {
            return safe_string(Some(value), &fallback);
        }
    }
    fallback
}

fn target_detail(step: &JsValue) -> String {
    let empty = JsValue::Object(Vec::new());
    let target = step
        .get("target")
        .filter(|value| value.truthy())
        .unwrap_or(&empty);
    let mut parts: Vec<String> = Vec::new();
    for key in ["ref", "role", "ctx"] {
        if let Some(value) = field_truthy(target, key) {
            parts.push(format!("{key}={}", safe_string(Some(value), "")));
        }
    }
    parts.join(" · ")
}

fn step_anchor(step: &JsValue, index: usize) -> String {
    let raw = match step.get("id") {
        Some(value) if !value.is_nullish() => safe_string(Some(value), ""),
        _ => (index + 1).to_string(),
    };
    format!("step-{}", sanitize_anchor(&raw))
}

fn chain_anchor(id: &JsValue) -> String {
    format!("step-{}", sanitize_anchor(&safe_string(Some(id), "")))
}

/// `value.replace(/[^\w.-]+/g, '_')`.
fn sanitize_anchor(raw: &str) -> String {
    let mut out = String::new();
    let mut replacing = false;
    for ch in raw.chars() {
        let keep = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-');
        if keep {
            if replacing {
                out.push('_');
                replacing = false;
            }
            out.push(ch);
        } else {
            replacing = true;
        }
    }
    if replacing {
        out.push('_');
    }
    out
}

fn render_pager(kind: &str, page_count: usize, label: &str) -> String {
    if page_count <= 1 {
        return String::new();
    }
    format!(
        r#"<nav class="pager" data-pager="{}" data-pages="{}">
      <button type="button" data-page-prev disabled>上一页</button>
      <span class="page-label">第 <b data-page-current>1</b> / {} {}</span>
      <button type="button" data-page-next>下一页</button>
    </nav>"#,
        escape_html(kind),
        page_count,
        page_count,
        text(label)
    )
}

fn page_of_row(index: usize, page_size: usize) -> usize {
    index / page_size.max(1) + 1
}

#[derive(Clone, Debug, Default)]
struct BudgetOf {
    total: usize,
    rendered: usize,
    omitted: usize,
}

fn budget_of(total: usize, limit: usize) -> BudgetOf {
    let total = total;
    let limit = limit.max(1);
    BudgetOf {
        total,
        rendered: total.min(limit),
        omitted: total.saturating_sub(limit),
    }
}

#[derive(Clone, Debug)]
struct ViewerBudget {
    limits: ViewerLimits,
    steps: BudgetOf,
    network: BudgetOf,
    network_pages: usize,
    screenshots: BudgetOf,
    spans: BudgetOf,
    span_pages: usize,
    causal_chains: BudgetOf,
    causal_pages: usize,
    truncated: bool,
}

fn valid_screenshots(trace: &JsValue) -> Vec<&JsValue> {
    array_of(trace, "screenshots")
        .iter()
        .filter(|item| item.is_object() && is_data_image(item.get("dataUrl")))
        .collect()
}

struct SpanContext {
    summary: Option<JsValue>,
    spans: Vec<JsValue>,
}

fn span_context_of(trace: &JsValue) -> Option<SpanContext> {
    if let Some(summary) = trace.get("spanSummary").filter(|value| value.is_object()) {
        return Some(SpanContext {
            summary: Some(summary.clone()),
            spans: array_of(trace, "spans").to_vec(),
        });
    }
    if !array_of(trace, "spans").is_empty() {
        return Some(SpanContext {
            summary: None,
            spans: array_of(trace, "spans").to_vec(),
        });
    }
    let events = array_of(trace, "traceEvents");
    if events.is_empty() {
        return None;
    }
    let tree = build_span_tree(
        events,
        &SpanOptions {
            min_duration_ms: 0.0,
            max_spans: Some(8000.0),
        },
    );
    let summary = summarize_spans(&tree, Some(10.0), None);
    let queried = query_spans(
        &tree,
        &QueryOptions {
            order: Some("duration".to_string()),
            limit: Some(50.0),
            ..QueryOptions::default()
        },
    );
    let spans = queried
        .get("spans")
        .and_then(JsValue::as_array)
        .map(<[JsValue]>::to_vec)
        .unwrap_or_default();
    Some(SpanContext {
        summary: Some(summary),
        spans,
    })
}

fn plan_viewer_budget(
    trace: &JsValue,
    limits: &ViewerLimits,
    span_context: Option<&SpanContext>,
) -> ViewerBudget {
    let span_rows: Vec<JsValue> = span_context
        .map(|context| context.spans.clone())
        .unwrap_or_default();
    let spans = budget_of(span_rows.len(), limits.span_rows);
    let span_pages = 1.max((spans.rendered as f64 / limits.span_page_size as f64).ceil() as usize);
    let steps = budget_of(array_of(trace, "steps").len(), limits.steps);
    let network = budget_of(array_of(trace, "network").len(), limits.network);
    let screenshots = budget_of(valid_screenshots(trace).len(), limits.screenshots);
    let causal = budget_of(array_of(trace, "causalChains").len(), limits.causal_chains);
    let causal_pages = 1.max(
        (causal.rendered.min(limits.causal_chains) as f64 / limits.causal_page_size as f64).ceil()
            as usize,
    );
    let network_pages =
        1.max((network.rendered as f64 / limits.network_page_size as f64).ceil() as usize);
    let truncated = [&steps, &network, &screenshots, &spans, &causal]
        .iter()
        .any(|item| item.omitted > 0);
    ViewerBudget {
        limits: limits.clone(),
        steps,
        network,
        network_pages,
        screenshots,
        spans,
        span_pages,
        causal_chains: causal,
        causal_pages,
        truncated,
    }
}

fn state_by_id(states: &[JsValue]) -> Vec<(String, JsValue)> {
    let mut map: Vec<(String, JsValue)> = Vec::new();
    for state in states {
        let Some(id) = state.get("id").and_then(JsValue::as_str) else {
            continue;
        };
        match map.iter_mut().find(|(name, _)| name == id) {
            Some((_, slot)) => *slot = state.clone(),
            None => map.push((id.to_string(), state.clone())),
        }
    }
    map
}

fn state_block(
    id: Option<&JsValue>,
    states: &[(String, JsValue)],
    limits: &ViewerLimits,
) -> String {
    let Some(JsValue::String(id)) = id else {
        return String::new();
    };
    let Some((_, state)) = states.iter().find(|(name, _)| name == id) else {
        return String::new();
    };
    let body = truncate_field(state, "body", limits.state_body_chars);
    let empty = if body.is_empty() { "(空)" } else { "" };
    let at = field_truthy(state, "at")
        .map(|value| {
            format!(
                "<span class=\"time\">{}</span>",
                text(&time_label(Some(value)))
            )
        })
        .unwrap_or_default();
    let title = field_truthy(state, "title")
        .map(|value| {
            format!(
                " · {}",
                text(&truncate_text(
                    &safe_string(Some(value), ""),
                    limits.label_chars
                ))
            )
        })
        .unwrap_or_default();
    let url = truncate_field(state, "url", limits.url_chars);
    let body_html = if empty.is_empty() {
        text(&body)
    } else {
        empty.to_string()
    };
    format!(
        r#"
      <details class="state">
        <summary>状态 {}{}{}</summary>
        <div class="state-url">{}</div>
        <pre>{}</pre>
      </details>"#,
        text(id),
        at,
        title,
        text(&url),
        body_html
    )
}

fn selection_text(step: &JsValue, limits: &ViewerLimits) -> Option<String> {
    let selection = step.get("selection").and_then(JsValue::as_array)?;
    if selection.is_empty() {
        return None;
    }
    let items: Vec<String> = selection
        .iter()
        .map(|item| {
            let chosen = if item.is_object() {
                field_truthy(item, "label").or_else(|| field_truthy(item, "value"))
            } else {
                None
            };
            text(&truncate_text(
                &safe_string(chosen, ""),
                limits.step_value_chars,
            ))
        })
        .collect();
    Some(format!(
        "<div class=\"value\">选择：{}</div>",
        items.join("、")
    ))
}

fn step_value(step: &JsValue, limits: &ViewerLimits) -> String {
    if step.get("redacted").and_then(JsValue::as_bool) == Some(true) {
        return "<span class=\"redacted\">•••（敏感值已脱敏）</span>".to_string();
    }
    if step.get("op").and_then(JsValue::as_str) == Some("press") {
        let label = press_key_label(step);
        if !label.is_empty() {
            let navigation =
                if step.get("expects_navigation").and_then(JsValue::as_bool) == Some(true) {
                    " <span class=\"badge\">可能触发导航</span>"
                } else {
                    ""
                };
            return format!(
                "<div class=\"value\">按键：<code>{}</code>{navigation}</div>",
                text(&truncate_text(&label, limits.step_value_chars))
            );
        }
    }
    if let Some(selection) = selection_text(step, limits) {
        return selection;
    }
    if let Some(value) = step.get("value") {
        if !matches!(value, JsValue::Undefined) {
            return format!(
                "<div class=\"value\">值：<code>{}</code></div>",
                text(&truncate_text(
                    &safe_string(Some(value), ""),
                    limits.step_value_chars
                ))
            );
        }
    }
    String::new()
}

struct StepContext<'a> {
    limits: &'a ViewerLimits,
    network: &'a [JsValue],
    next_at: Option<f64>,
}

fn step_requests<'a>(step: &JsValue, context: &StepContext<'a>) -> Vec<&'a JsValue> {
    let start = match step.get("at").filter(|value| value.truthy()) {
        Some(value) => parse_iso_ms(&js_string(value)),
        None => None,
    };
    let Some(start) = start else {
        return Vec::new();
    };
    if context.network.is_empty() {
        return Vec::new();
    }
    let end = match context.next_at {
        Some(next) if next > start => next,
        _ => start + 60_000.0,
    };
    context
        .network
        .iter()
        .filter(|item| {
            let at = item
                .get("at")
                .filter(|value| value.truthy())
                .and_then(|value| parse_iso_ms(&js_string(value)));
            at.is_some_and(|at| at >= start && at < end)
        })
        .collect()
}

fn cause_badges(step: &JsValue) -> String {
    let causes = step
        .get("causedBy")
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    causes
        .iter()
        .take(8)
        .map(|id| {
            let anchor = chain_anchor(id);
            format!(
                "<a class=\"badge badge-cause\" href=\"#{}\" data-cause=\"{}\">caused by #{}</a>",
                escape_html(&anchor),
                escape_html(&safe_string(Some(id), "")),
                text(&safe_string(Some(id), ""))
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn render_step(
    step: &JsValue,
    index: usize,
    states: &[(String, JsValue)],
    context: &StepContext<'_>,
) -> String {
    let limits = context.limits;
    let op = field_safe(step, "op", "step");
    let label = truncate_text(&target_label(step), limits.label_chars);
    let detail = truncate_text(&target_detail(step), limits.url_chars);
    let press_label = if step.get("op").and_then(JsValue::as_str) == Some("press") {
        press_key_label(step)
    } else {
        String::new()
    };
    let value_part = if step.get("redacted").and_then(JsValue::as_bool) == Some(true) {
        "redacted".to_string()
    } else {
        field_safe(step, "value", "")
    };
    let search_parts: Vec<String> = [
        op.clone(),
        label.clone(),
        detail.clone(),
        press_label.clone(),
        value_part,
        field_safe(step, "commit", ""),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();
    let search = search_parts.join(" ").to_lowercase();
    let mut badges: Vec<String> = Vec::new();
    let frame_number = number_or(step.get("frameId"), 0.0);
    if frame_number > 0.0 {
        badges.push(format!("frame {}", format_number(frame_number)));
    }
    if let Some(commit) = field_truthy(step, "commit") {
        badges.push(format!("commit {}", safe_string(Some(commit), "")));
    }
    if !press_label.is_empty() {
        badges.push(format!("key {press_label}"));
    }
    if step.get("expects_navigation").and_then(JsValue::as_bool) == Some(true) {
        badges.push("expects navigation".to_string());
    }
    if step.get("redacted").and_then(JsValue::as_bool) == Some(true) {
        badges.push("redacted".to_string());
    }
    let requests = step_requests(step, context);
    let request_summary = if requests.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = requests
            .iter()
            .take(3)
            .map(|item| {
                let status = match item.get("status") {
                    Some(value) if !value.is_nullish() => js_string(value),
                    _ => "—".to_string(),
                };
                format!("{} {}", safe_string(item.get("method"), ""), status)
            })
            .collect();
        format!(
            "<div class=\"step-net\">{} 个请求 · {}</div>",
            requests.len(),
            text(&items.join(" · "))
        )
    };
    let mut screenshot = String::new();
    if let Some(JsValue::String(shot)) = step.get("screenshot") {
        if is_data_image(step.get("screenshot")) {
            let size = byte_length(shot);
            if size > limits.screenshot_bytes {
                screenshot = format!(
                    "<div class=\"guard\">步骤截图过大（{}KB），已省略。</div>",
                    js_round(size as f64 / 1024.0)
                );
            } else {
                screenshot = format!(
                    "<img class=\"step-shot\" src=\"{}\" alt=\"步骤截图\" loading=\"lazy\">",
                    escape_html(shot)
                );
            }
        }
    }
    let at_part = match field_truthy(step, "at") {
        Some(value) => format!(
            "<span class=\"time\">{}</span>",
            text(&time_label(Some(value)))
        ),
        None => String::new(),
    };
    let badges_html: String = badges
        .iter()
        .map(|badge| format!("<span class=\"badge\">{}</span>", text(badge)))
        .collect::<Vec<_>>()
        .join("");
    let detail_html = if detail.is_empty() {
        String::new()
    } else {
        format!("<div class=\"detail\">{}</div>", text(&detail))
    };
    let before_state = state_block(step.get("state"), states, limits);
    let after_state = match step.get("result") {
        Some(result) if result.truthy() => {
            let after = result.get("state").filter(|value| value.truthy());
            let differs = match (after, step.get("state")) {
                (Some(left), Some(right)) => left != right,
                (Some(_), None) => true,
                _ => false,
            };
            if differs {
                state_block(after, states, limits)
            } else {
                String::new()
            }
        }
        _ => String::new(),
    };
    format!(
        r#"
    <article class="step" id="{}" data-search="{}" data-op="{}">
      <header>
        <span class="index">{}</span>
        <span class="op op-{}">{}</span>
        <span class="target">{}</span>
        {}
        {}
        {}
      </header>
      {}
      {}
      {}
      {}
      {}
      {}
    </article>"#,
        escape_html(&step_anchor(step, index)),
        escape_html(&search),
        escape_html(&op),
        index + 1,
        escape_html(&op),
        text(&op),
        text(&label),
        at_part,
        badges_html,
        cause_badges(step),
        detail_html,
        step_value(step, limits),
        screenshot,
        request_summary,
        before_state,
        after_state
    )
}

fn render_steps(
    trace: &JsValue,
    states: &[(String, JsValue)],
    budget: &ViewerBudget,
    recorded_at: Option<f64>,
) -> String {
    let steps = array_of(trace, "steps");
    let limits = &budget.limits;
    let network = array_of(trace, "network");
    if steps.is_empty() {
        return "<p class=\"empty\">这个 trace 没有可回放步骤。</p>".to_string();
    }
    let rendered: Vec<String> = steps
        .iter()
        .take(limits.steps)
        .enumerate()
        .map(|(index, step)| {
            let next_at = if index + 1 < steps.len() {
                steps[index + 1]
                    .get("at")
                    .filter(|value| value.truthy())
                    .and_then(|value| parse_iso_ms(&js_string(value)))
            } else {
                recorded_at
            };
            render_step(
                step,
                index,
                states,
                &StepContext {
                    limits,
                    network,
                    next_at,
                },
            )
        })
        .collect();
    let rendered = rendered.join("\n");
    if budget.steps.omitted == 0 {
        return rendered;
    }
    format!(
        "{}\n<p class=\"guard\">步骤共 {} 步，已渲染前 {} 步（剩余 {} 步未渲染）。</p>",
        rendered, budget.steps.total, budget.steps.rendered, budget.steps.omitted
    )
}

// ---------------------------------------------------------------------------
// Span tree / critical path
// ---------------------------------------------------------------------------

struct SpanViewRow {
    span: JsValue,
    depth: i64,
    child_count: usize,
}

struct SpanView {
    rows: Vec<SpanViewRow>,
    roots: usize,
    total: usize,
}

/// `buildSpanView`: restore the forest into pre-order rows.
///
/// Returns `{rows:[{span, depth, childCount}], roots, total}`.
pub fn build_span_view(spans: &[JsValue]) -> JsValue {
    let view = build_span_view_rows(spans);
    JsValue::object([
        (
            "rows",
            JsValue::array(view.rows.iter().map(|row| {
                JsValue::object([
                    ("span", row.span.clone()),
                    ("depth", JsValue::Number(row.depth as f64)),
                    ("childCount", JsValue::Number(row.child_count as f64)),
                ])
            })),
        ),
        ("roots", JsValue::Number(view.roots as f64)),
        ("total", JsValue::Number(view.total as f64)),
    ])
}

fn span_id_of(span: &JsValue) -> String {
    safe_string(span.get("id"), "")
}

fn build_span_view_rows(spans: &[JsValue]) -> SpanView {
    // Reuse the public helper's traversal by rebuilding the rows directly.
    let list: Vec<&JsValue> = spans
        .iter()
        .filter(|span| span.is_object() || span.is_array())
        .collect();
    let mut by_id: Vec<(String, &JsValue)> = Vec::new();
    let mut order: Vec<&JsValue> = Vec::new();
    for span in &list {
        let id = span_id_of(span);
        if id.is_empty() || by_id.iter().any(|(name, _)| *name == id) {
            continue;
        }
        by_id.push((id, span));
        order.push(span);
    }
    let lookup = |id: &str| -> Option<&JsValue> {
        by_id
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, span)| *span)
    };
    let mut parent_of: Vec<(String, String)> = Vec::new();
    for span in &order {
        let id = span_id_of(span);
        let parent_id = match span.get("parentId") {
            Some(value) if !value.is_nullish() => safe_string(Some(value), ""),
            _ => String::new(),
        };
        if parent_id.is_empty() || parent_id == id || lookup(&parent_id).is_none() {
            continue;
        }
        let mut seen: Vec<String> = vec![id.clone()];
        let mut cursor = lookup(&parent_id);
        let mut cycle = false;
        while let Some(item) = cursor {
            let cursor_id = span_id_of(item);
            if seen.contains(&cursor_id) {
                cycle = true;
                break;
            }
            seen.push(cursor_id);
            let next_id = match item.get("parentId") {
                Some(value) if !value.is_nullish() => safe_string(Some(value), ""),
                _ => String::new(),
            };
            cursor = if !next_id.is_empty() && lookup(&next_id).is_some() {
                lookup(&next_id)
            } else {
                None
            };
        }
        if !cycle {
            parent_of.push((id, parent_id));
        }
    }
    let mut children: Vec<(String, Vec<String>)> = Vec::new();
    let mut roots: Vec<String> = Vec::new();
    for span in &order {
        let id = span_id_of(span);
        let parent_id = parent_of
            .iter()
            .find(|(child, _)| *child == id)
            .map(|(_, parent)| parent.clone());
        match parent_id {
            Some(parent) => match children.iter_mut().find(|(name, _)| *name == parent) {
                Some((_, list)) => list.push(id),
                None => children.push((parent, vec![id])),
            },
            None => roots.push(id),
        }
    }
    let start_of = |span: Option<&JsValue>| -> f64 {
        let Some(span) = span else {
            return 0.0;
        };
        let ts_ms = number_or(span.get("tsMs"), f64::NAN);
        if !ts_ms.is_nan() {
            return ts_ms;
        }
        number_or(span.get("ts"), 0.0)
    };
    let lookup_ref = |id: &str| -> Option<&JsValue> {
        by_id
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, span)| *span)
    };
    let sort_ids = |ids: &mut Vec<String>| {
        ids.sort_by(|left, right| {
            let a = lookup_ref(left);
            let b = lookup_ref(right);
            let delta = start_of(a) - start_of(b);
            if delta != 0.0 {
                return delta.total_cmp(&0.0);
            }
            number_or(b.and_then(|item| item.get("durMs")), 0.0)
                .total_cmp(&number_or(a.and_then(|item| item.get("durMs")), 0.0))
        });
    };
    for (_, ids) in children.iter_mut() {
        sort_ids(ids);
    }
    let mut rows: Vec<SpanViewRow> = Vec::new();
    let mut visited: Vec<String> = Vec::new();
    fn visit(
        id: &str,
        depth: i64,
        by_id: &[(String, &JsValue)],
        children: &[(String, Vec<String>)],
        rows: &mut Vec<SpanViewRow>,
        visited: &mut Vec<String>,
    ) {
        if visited.iter().any(|item| item == id) || depth > MAX_INDENT_DEPTH {
            return;
        }
        visited.push(id.to_string());
        let Some((_, span)) = by_id.iter().find(|(name, _)| name == id) else {
            return;
        };
        let span = (*span).clone();
        let all_children: Vec<String> = children
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, ids)| ids.clone())
            .unwrap_or_default();
        let child_ids: Vec<String> = all_children
            .iter()
            .filter(|child| !visited.iter().any(|item| item == *child))
            .cloned()
            .collect();
        let child_count = all_children.len();
        rows.push(SpanViewRow {
            span,
            depth,
            child_count,
        });
        for child in child_ids {
            visit(&child, depth + 1, by_id, children, rows, visited);
        }
    }
    sort_ids(&mut roots);
    for root in &roots {
        visit(root, 0, &by_id, &children, &mut rows, &mut visited);
    }
    for span in &order {
        let id = span_id_of(span);
        if visited.iter().any(|item| *item == id) {
            continue;
        }
        visited.push(id);
        let fallback_depth = number_or(span.get("depth"), 0.0)
            .floor()
            .clamp(0.0, MAX_INDENT_DEPTH as f64) as i64;
        rows.push(SpanViewRow {
            span: (*span).clone(),
            depth: fallback_depth,
            child_count: 0,
        });
    }
    SpanView {
        roots: roots.len(),
        total: order.len(),
        rows,
    }
}

fn render_span_tree_rows(span_view: &SpanView, budget: &ViewerBudget) -> String {
    let limits = &budget.limits;
    let rows: Vec<&SpanViewRow> = span_view.rows.iter().take(limits.span_rows).collect();
    let tr: String = rows
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let span = &entry.span;
            let depth = entry.depth.clamp(0, MAX_INDENT_DEPTH);
            let frame_id = match span.get("frame").and_then(|frame| frame.get("frameId")) {
                Some(value) if !value.is_nullish() => safe_string(Some(value), ""),
                _ => String::new(),
            };
            let name = truncate_field(span, "name", limits.label_chars);
            let indent = format!(
                "<span class=\"tree-indent\" aria-hidden=\"true\">{}</span>",
                if depth > 0 {
                    "<span class=\"tree-branch\"></span>".repeat(depth as usize)
                } else {
                    String::new()
                }
            );
            let toggle = if entry.child_count > 0 {
                "<span class=\"tree-toggle\" aria-hidden=\"true\">▾</span>"
            } else {
                "<span class=\"tree-toggle tree-leaf\">·</span>"
            };
            let dur = match span.get("durMs") {
                Some(value) if !value.is_nullish() => text(&safe_string(Some(value), "")),
                _ => "—".to_string(),
            };
            let self_time = match span.get("selfMs") {
                Some(value) if !value.is_nullish() => text(&safe_string(Some(value), "")),
                _ => "—".to_string(),
            };
            format!(
                r#"<tr data-row-page="{}" data-depth="{}"{}>
      <td class="span-name">{}{}{}</td>
      <td class="type">{}</td>
      <td class="num">{}</td>
      <td class="num">{}</td>
      <td>{}</td>
    </tr>"#,
                page_of_row(index, limits.span_page_size),
                depth,
                if entry.child_count > 0 {
                    " class=\"has-children\""
                } else {
                    ""
                },
                indent,
                toggle,
                text(&name),
                text(&field_safe(span, "cat", "")),
                dur,
                self_time,
                text(&frame_id)
            )
        })
        .collect();
    let span_pages = 1.max((rows.len() as f64 / limits.span_page_size as f64).ceil() as usize);
    let omitted = if budget.spans.omitted > 0 {
        format!(
            "<p class=\"guard\">span 共 {} 条，已渲染前 {} 条（分页只覆盖已渲染部分）。</p>",
            budget.spans.total, budget.spans.rendered
        )
    } else {
        String::new()
    };
    if rows.is_empty() {
        return "<p class=\"empty\">这个 trace 没有 span 数据。</p>".to_string();
    }
    format!(
        "{}\n    {}\n    <table class=\"span-tree\">\n      <thead><tr><th>span（按父子缩进）</th><th>category</th><th>dur(ms)</th><th>self(ms)</th><th>frame</th></tr></thead>\n      <tbody>{}</tbody>\n    </table>",
        omitted,
        render_pager("spans", span_pages, "页"),
        tr
    )
}

fn render_critical_path(summary: Option<&JsValue>, budget: &ViewerBudget) -> String {
    let limits = &budget.limits;
    let critical = summary.and_then(|value| value.get("criticalPath"));
    let path: &[JsValue] = critical
        .and_then(|value| value.get("path"))
        .and_then(JsValue::as_array)
        .unwrap_or(&[]);
    if path.is_empty() {
        return String::new();
    }
    let total_ms = number_or(critical.and_then(|value| value.get("totalMs")), 0.0);
    let items: String = path
        .iter()
        .take(limits.span_rows)
        .map(|item| {
            let share = share_percent(
                item.get("selfMs"),
                critical.and_then(|value| value.get("totalMs")),
            );
            let frame = match item.get("frame").and_then(|frame| frame.get("frameId")) {
                Some(value) if !value.is_nullish() => safe_string(Some(value), ""),
                _ => String::new(),
            };
            let dur = match item.get("durMs") {
                Some(value) if !value.is_nullish() => text(&safe_string(Some(value), "")),
                _ => "—".to_string(),
            };
            let self_field = match item.get("selfMs") {
                Some(value) if !value.is_nullish() => text(&safe_string(Some(value), "")),
                _ => "0".to_string(),
            };
            let frame_badge = if frame.is_empty() {
                String::new()
            } else {
                format!("<span class=\"badge\">frame {}</span>", text(&frame))
            };
            format!(
                r#"<li>
          <span class="cp-bar" style="width:{}%"></span>
          <code>{}</code>
          <span class="time">{}ms</span>
          <span class="badge">self {}ms · {}%</span>
          {}
        </li>"#,
                format_number(share),
                text(&truncate_text(
                    &safe_string(item.get("name"), ""),
                    limits.label_chars
                )),
                dur,
                self_field,
                format_number(share),
                frame_badge
            )
        })
        .collect();
    let mut bottleneck: Option<&JsValue> = None;
    for item in path {
        let self_ms = number_or(item.get("selfMs"), 0.0);
        if bottleneck.is_none()
            || self_ms > number_or(bottleneck.and_then(|value| value.get("selfMs")), 0.0)
        {
            bottleneck = Some(item);
        }
    }
    let bottleneck_html = match bottleneck {
        None => String::new(),
        Some(item) => format!(
            "<p class=\"cp-bottleneck\">瓶颈：<code>{}</code>（self {}ms，占 {}%）</p>",
            text(&truncate_text(
                &safe_string(item.get("name"), ""),
                limits.label_chars
            )),
            format_number(number_or(item.get("selfMs"), 0.0)),
            format_number(share_percent(
                item.get("selfMs"),
                critical.and_then(|value| value.get("totalMs"))
            ))
        ),
    };
    let metric = critical
        .and_then(|value| value.get("metric"))
        .filter(|value| value.truthy())
        .map(|value| safe_string(Some(value), "self"))
        .unwrap_or_else(|| "self".to_string());
    format!(
        r#"<div class="critical-path">
        <h3>关键路径 <span class="count">{}ms · {} spans</span></h3>
        <p class="cp-metric">口径：{} time 链；bar 宽度 = 该 span 的 self 占比。</p>
        {}
        <ol>{}</ol>
      </div>"#,
        text(&format_number(total_ms)),
        path.len(),
        text(&metric),
        bottleneck_html,
        items
    )
}

fn render_spans(span_context: Option<&SpanContext>, budget: &ViewerBudget) -> String {
    let Some(span_context) = span_context else {
        return String::new();
    };
    let summary = span_context.summary.as_ref();
    let span_view = build_span_view_rows(&span_context.spans);
    let meta = match summary {
        None => String::new(),
        Some(summary) => {
            let mut meta = format!(
                "<div class=\"meta\"><span><b>span</b> {}</span><span><b>根</b> {}</span><span><b>未完成</b> {}</span><span><b>截断</b> {}</span><span><b>self 合计</b> {}ms</span>",
                text(&field_safe(summary, "spans", "")),
                text(&field_safe(summary, "roots", "")),
                text(&field_safe(summary, "unfinished", "")),
                if summary.get("truncated").is_some_and(|value| value.truthy()) {
                    "是"
                } else {
                    "否"
                },
                text(&field_safe(summary, "selfTotalMs", ""))
            );
            if let Some(dropped) = field_truthy(summary, "dropped") {
                meta.push_str(&format!(
                    "<span><b>丢弃</b> {}</span>",
                    text(&safe_string(Some(dropped), ""))
                ));
            }
            meta.push_str("</div>");
            meta
        }
    };
    format!(
        r#"<section class="spans page-group" data-page-size="{}">
    <h2>Span / 关键路径 <span class="count">{}</span></h2>
    {}
    {}
    {}
  </section>"#,
        budget.limits.span_page_size,
        span_view.total,
        meta,
        render_critical_path(summary, budget),
        render_span_tree_rows(&span_view, budget)
    )
}

// ---------------------------------------------------------------------------
// Frames / causal chains / screenshots
// ---------------------------------------------------------------------------

fn render_frames(trace: &JsValue, span_context: Option<&SpanContext>) -> String {
    let registry: &[JsValue] = {
        let frames = array_of(trace, "frames");
        if !frames.is_empty() {
            frames
        } else {
            trace
                .get("entry")
                .map(|entry| array_of(entry, "frames"))
                .unwrap_or(&[])
        }
    };
    let mut by_frame: Vec<JsValue> = span_context
        .and_then(|context| context.summary.as_ref())
        .and_then(|summary| summary.get("byFrame"))
        .and_then(JsValue::as_array)
        .map(<[JsValue]>::to_vec)
        .unwrap_or_default();
    if by_frame.is_empty() {
        if let Some(context) = span_context {
            let mut aggregate: Vec<(String, f64, f64)> = Vec::new();
            for span in &context.spans {
                let frame_id = span
                    .get("frame")
                    .and_then(|frame| frame.get("frameId"))
                    .filter(|value| value.truthy());
                let Some(frame_id) = frame_id else {
                    continue;
                };
                let key = js_string(frame_id);
                let position = match aggregate.iter().position(|(name, _, _)| *name == key) {
                    Some(position) => position,
                    None => {
                        aggregate.push((key.clone(), 0.0, 0.0));
                        aggregate.len() - 1
                    }
                };
                let record = &mut aggregate[position];
                record.1 += 1.0;
                record.2 =
                    js_round((record.2 + number_or(span.get("selfMs"), 0.0)) * 100.0) / 100.0;
            }
            by_frame = aggregate
                .into_iter()
                .map(|(key, count, self_ms)| {
                    JsValue::object([
                        ("key", JsValue::String(key)),
                        ("count", JsValue::Number(count)),
                        ("selfMs", JsValue::Number(self_ms)),
                    ])
                })
                .collect();
        }
    }
    if registry.is_empty() && by_frame.is_empty() {
        return String::new();
    }
    let mut rows: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for frame in registry {
        let frame_id = match frame.get("frameId") {
            Some(value) if !value.is_nullish() => js_string(value),
            _ => String::new(),
        };
        if frame_id.is_empty() || seen.contains(&frame_id) {
            continue;
        }
        seen.push(frame_id.clone());
        let stats = by_frame
            .iter()
            .find(|item| item.get("key").map(js_string).as_deref() == Some(frame_id.as_str()));
        let depth = number_or(frame.get("depth"), 0.0)
            .floor()
            .clamp(0.0, MAX_INDENT_DEPTH as f64) as i64;
        let indent = if depth > 0 {
            format!(
                "<span class=\"tree-indent\">{}</span>",
                "<span class=\"tree-branch\"></span>".repeat(depth as usize)
            )
        } else {
            String::new()
        };
        let depth_text = match frame.get("depth") {
            Some(value) if !value.is_nullish() => format!("depth {}", js_string(value)),
            _ => String::new(),
        };
        let step_count = match frame.get("stepCount") {
            Some(value) if !value.is_nullish() => text(&js_string(value)),
            _ => String::new(),
        };
        rows.push(format!(
            r#"<tr>
      <td class="num">{}</td>
      <td>{}{}</td>
      <td class="url">{}</td>
      <td class="num">{}</td>
      <td class="num">{}</td>
      <td class="num">{}</td>
    </tr>"#,
            text(&frame_id),
            indent,
            text(&depth_text),
            text(&truncate_field(
                frame,
                "url",
                ViewerLimits::default().url_chars
            )),
            step_count,
            stats
                .map(|item| text(&field_safe(item, "count", "")))
                .unwrap_or_else(|| "0".to_string()),
            stats
                .map(|item| format!("{}ms", text(&field_safe(item, "selfMs", ""))))
                .unwrap_or_else(|| "—".to_string())
        ));
    }
    for stats in &by_frame {
        let frame_id = stats.get("key").map(js_string).unwrap_or_default();
        if seen.contains(&frame_id) {
            continue;
        }
        seen.push(frame_id.clone());
        rows.push(format!(
            r#"<tr>
      <td class="num">{}</td>
      <td></td>
      <td class="url"></td>
      <td class="num"></td>
      <td class="num">{}</td>
      <td class="num">{}ms</td>
    </tr>"#,
            text(&frame_id),
            text(&field_safe(stats, "count", "")),
            text(&field_safe(stats, "selfMs", ""))
        ));
    }
    format!(
        r#"<section class="frames">
    <h2>跨 frame 归属 <span class="count">{}</span></h2>
    <table>
      <thead><tr><th>frameId</th><th>深度</th><th>URL</th><th>步骤</th><th>span 数</th><th>self 时间</th></tr></thead>
      <tbody>{}</tbody>
    </table>
  </section>"#,
        rows.len(),
        rows.join("")
    )
}

fn step_lookup(trace: &JsValue) -> Vec<(String, JsValue)> {
    let mut map: Vec<(String, JsValue)> = Vec::new();
    for step in array_of(trace, "steps") {
        let Some(id) = step.get("id").filter(|value| !value.is_nullish()) else {
            continue;
        };
        let key = safe_string(Some(id), "");
        match map.iter_mut().find(|(name, _)| *name == key) {
            Some((_, slot)) => *slot = step.clone(),
            None => map.push((key, step.clone())),
        }
    }
    map
}

fn chain_node(id: &JsValue) -> String {
    format!("<code>#{}</code>", text(&safe_string(Some(id), "")))
}

fn chain_links(ids: &[JsValue]) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let links: Vec<String> = ids
        .iter()
        .take(16)
        .map(|id| {
            format!(
                "<a href=\"#{}\">#{}</a>",
                escape_html(&chain_anchor(id)),
                text(&safe_string(Some(id), ""))
            )
        })
        .collect();
    format!(
        "<span class=\"chain-links\">跳转：{}</span>",
        links.join(" ")
    )
}

fn render_causal_chains(trace: &JsValue, budget: &ViewerBudget) -> String {
    let chains = array_of(trace, "causalChains");
    if chains.is_empty() {
        return String::new();
    }
    let limits = &budget.limits;
    let steps = step_lookup(trace);
    let explicit = chains
        .iter()
        .filter(|chain| {
            chain.truthy() && chain.get("inferred").and_then(JsValue::as_bool) != Some(true)
        })
        .count();
    let inferred = chains.len() - explicit;
    let items: String = chains
        .iter()
        .take(limits.causal_chains)
        .enumerate()
        .map(|(index, chain)| {
            let is_inferred =
                chain.is_object() && chain.get("inferred").and_then(JsValue::as_bool) == Some(true);
            let chain_steps = chain
                .get("steps")
                .and_then(JsValue::as_array)
                .unwrap_or(&[]);
            let shown: Vec<JsValue> = chain_steps
                .iter()
                .take(limits.causal_nodes)
                .cloned()
                .collect();
            let nodes = shown.iter().map(chain_node).collect::<Vec<_>>().join(" → ");
            let more = if chain_steps.len() > shown.len() {
                format!(
                    " <span class=\"badge\">+{}</span>",
                    chain_steps.len() - shown.len()
                )
            } else {
                String::new()
            };
            let detail: String = shown
                .iter()
                .map(|id| {
                    let key = safe_string(Some(id), "");
                    let step = steps
                        .iter()
                        .find(|(name, _)| *name == key)
                        .map(|(_, step)| step);
                    match step {
                        None => format!(
                            "<li><code>#{}</code> <span class=\"detail\">（trace 里没有该步骤）</span></li>",
                            text(&key)
                        ),
                        Some(step) => format!(
                            "<li><code>#{}</code> {} {}</li>",
                            text(&key),
                            text(&field_safe(step, "op", "")),
                            text(&truncate_text(&target_label(step), limits.label_chars))
                        ),
                    }
                })
                .collect();
            let reason = chain
                .get("reason")
                .filter(|value| value.truthy())
                .map(|value| {
                    format!(
                        "<span class=\"detail\">{}</span>",
                        text(&truncate_text(
                            &safe_string(Some(value), ""),
                            limits.step_value_chars
                        ))
                    )
                })
                .unwrap_or_default();
            let detail_html = if detail.is_empty() {
                String::new()
            } else {
                format!(
                    "<details class=\"chain-detail\"><summary>解析步骤</summary><ol>{detail}</ol></details>"
                )
            };
            format!(
                r#"<li class="{}" data-row-page="{}">
      <span class="badge">{}</span>
      <span class="chain-nodes">{}{}</span>
      {}
      {}
      {}
    </li>"#,
                if is_inferred { "inferred" } else { "explicit" },
                page_of_row(index, limits.causal_page_size),
                if is_inferred { "inferred" } else { "explicit" },
                nodes,
                more,
                chain_links(&shown),
                reason,
                detail_html
            )
        })
        .collect();
    let omitted = if budget.causal_chains.omitted > 0 {
        format!(
            "<p class=\"guard\">因果链共 {} 条，已渲染前 {} 条。</p>",
            budget.causal_chains.total, budget.causal_chains.rendered
        )
    } else {
        String::new()
    };
    format!(
        r#"<section class="causal page-group" data-page-size="{}">
    <h2>因果链 <span class="count">{}</span> <span class="badge">explicit {}</span> <span class="badge">inferred {}</span></h2>
    {}
    {}
    <ul>{}</ul>
  </section>"#,
        limits.causal_page_size,
        chains.len(),
        explicit,
        inferred,
        omitted,
        render_pager("causal", budget.causal_pages, "页"),
        items
    )
}

fn render_network(trace: &JsValue, budget: &ViewerBudget) -> String {
    let network = array_of(trace, "network");
    if network.is_empty() {
        return String::new();
    }
    let limits = &budget.limits;
    let rows: String = network
        .iter()
        .take(limits.network)
        .enumerate()
        .map(|(index, item)| {
            let status = match item.get("status") {
                Some(value) if !value.is_nullish() => safe_string(Some(value), ""),
                _ => "—".to_string(),
            };
            let url = truncate_field(item, "url", limits.url_chars);
            format!(
                r#"<tr data-row-page="{}">
      <td class="num">{}</td>
      <td class="time">{}</td>
      <td><span class="method">{}</span></td>
      <td class="status">{}</td>
      <td class="url" title="{}">{}</td>
      <td class="type">{}</td>
    </tr>"#,
                page_of_row(index, limits.network_page_size),
                index + 1,
                text(&time_label(item.get("at"))),
                text(&field_safe(item, "method", "")),
                text(&status),
                escape_html(&url),
                text(&url),
                text(&field_safe(item, "type", ""))
            )
        })
        .collect();
    let omitted = if budget.network.omitted > 0 {
        format!(
            "<p class=\"guard\">网络请求共 {} 条，已渲染前 {} 条。</p>",
            budget.network.total, budget.network.rendered
        )
    } else {
        String::new()
    };
    format!(
        r#"<section class="network page-group" data-page-size="{}">
    <h2>网络请求 <span class="count">{}</span></h2>
    {}
    {}
    <table>
      <thead><tr><th>#</th><th>时间</th><th>方法</th><th>状态</th><th>URL</th><th>类型</th></tr></thead>
      <tbody>{}</tbody>
    </table>
  </section>"#,
        limits.network_page_size,
        network.len(),
        omitted,
        render_pager("network", budget.network_pages, "页"),
        rows
    )
}

fn render_screenshots(trace: &JsValue, budget: &ViewerBudget) -> String {
    let all = valid_screenshots(trace);
    let items: Vec<&JsValue> = all
        .iter()
        .take(budget.limits.screenshots)
        .copied()
        .collect();
    if items.is_empty() {
        return String::new();
    }
    let limits = &budget.limits;
    let figures: String = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let data_url = field_safe(item, "dataUrl", "");
            let size = byte_length(&data_url);
            let width = number_or(item.get("width"), 0.0);
            let height = number_or(item.get("height"), 0.0);
            let dimensions = if width > 0.0 && height > 0.0 {
                format!(
                    " · {}×{}",
                    text(&field_safe(item, "width", "")),
                    text(&field_safe(item, "height", ""))
                )
            } else {
                String::new()
            };
            let label = field_truthy(item, "label")
                .map(|value| safe_string(Some(value), "截图"))
                .unwrap_or_else(|| "截图".to_string());
            let image = if size > limits.screenshot_bytes {
                format!(
                    "<div class=\"guard\">截图过大（{}KB），已省略。</div>",
                    js_round(size as f64 / 1024.0)
                )
            } else {
                format!(
                    "<img src=\"{}\" alt=\"{}\" loading=\"lazy\">",
                    escape_html(&data_url),
                    escape_html(&label)
                )
            };
            let at = field_truthy(item, "at")
                .map(|value| format!(" · {}", text(&time_label(Some(value)))))
                .unwrap_or_default();
            format!(
                r#"<figure data-row-page="{}">
      {}
      <figcaption>{}{}{}</figcaption>
    </figure>"#,
                page_of_row(index, limits.network_page_size),
                image,
                text(&truncate_text(&label, limits.label_chars)),
                at,
                dimensions
            )
        })
        .collect();
    let omitted = if budget.screenshots.omitted > 0 {
        format!(
            "<p class=\"guard\">截图共 {} 张，已渲染前 {} 张。</p>",
            budget.screenshots.total, budget.screenshots.rendered
        )
    } else {
        String::new()
    };
    format!(
        r#"<section class="screens page-group" data-page-size="{}">
    <h2>截图 <span class="count">{}</span></h2>
    {}
    {}
  </section>"#,
        limits.network_page_size,
        all.len(),
        omitted,
        figures
    )
}

// ---------------------------------------------------------------------------
// Document / report
// ---------------------------------------------------------------------------

struct RenderedDocument {
    html: String,
    budget: ViewerBudget,
    span_context: Option<SpanContext>,
}

fn render_document(trace: &JsValue, options: &ViewerOptions) -> RenderedDocument {
    let limits = resolve_limits(&options.limits.clone().unwrap_or_default());
    let span_context = span_context_of(trace);
    let budget = plan_viewer_budget(trace, &limits, span_context.as_ref());
    let steps = array_of(trace, "steps");
    let states = array_of(trace, "states");
    let states_map = state_by_id(states);
    let title = truncate_text(
        &match options.title.clone() {
            Some(title) if !title.is_empty() => title,
            _ => match trace.get("purpose").filter(|value| value.truthy()) {
                Some(value) => safe_string(Some(value), "BridgeDeck Trace"),
                None => "BridgeDeck Trace".to_string(),
            },
        },
        300,
    );
    let start_url = truncate_text(
        &trace
            .get("entry")
            .map(|entry| field_safe(entry, "start_url", ""))
            .unwrap_or_default(),
        limits.url_chars,
    );
    let recorded_at = trace
        .get("recorded_at")
        .filter(|value| value.truthy())
        .and_then(|value| parse_iso_ms(&js_string(value)));
    let mut meta: Vec<(String, String)> = Vec::new();
    meta.push(("起始 URL".to_string(), start_url.clone()));
    meta.push(("开始".to_string(), safe_string(trace.get("started_at"), "")));
    meta.push((
        "结束".to_string(),
        safe_string(trace.get("recorded_at"), ""),
    ));
    meta.push(("步骤".to_string(), steps.len().to_string()));
    meta.push(("状态".to_string(), states.len().to_string()));
    meta.push((
        "录制成因".to_string(),
        safe_string(trace.get("stopped_by"), ""),
    ));
    meta.push((
        "recorder".to_string(),
        match trace.get("recorder").filter(|value| value.truthy()) {
            Some(recorder) => format!(
                "cli {} · vom {}",
                safe_string(recorder.get("cli"), "?"),
                safe_string(recorder.get("vom"), "?")
            ),
            None => String::new(),
        },
    ));
    let meta: Vec<(String, String)> = meta
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect();
    let mut guard_notes: Vec<String> = options
        .guard_notes
        .iter()
        .map(|note| note.clone())
        .filter(|note| !note.is_empty())
        .collect();
    if budget.truncated {
        guard_notes.push("内容超过渲染上限，已按上限截断（顶部计数是原始数量）。".to_string());
    }
    let meta_html: String = meta
        .iter()
        .map(|(key, value)| {
            if key == "起始 URL" {
                format!(
                    "<span><b>{}</b> <code>{}</code></span>",
                    text(key),
                    text(value)
                )
            } else {
                format!("<span><b>{}</b> {}</span>", text(key), text(value))
            }
        })
        .collect();
    let guard_html = if guard_notes.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"guard\">{}</div>",
            guard_notes
                .iter()
                .map(|note| text(note))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    let main = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        render_steps(trace, &states_map, &budget, recorded_at),
        render_spans(span_context.as_ref(), &budget),
        render_frames(trace, span_context.as_ref()),
        render_causal_chains(trace, &budget),
        render_network(trace, &budget),
        render_screenshots(trace, &budget)
    );
    let html = format!(
        "<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"robots\" content=\"noindex, nofollow\">\n<title>{} · Trace Viewer</title>\n<style>{}</style>\n</head>\n<body>\n<header class=\"top\">\n  <h1>{}</h1>\n  <div class=\"meta\">{}</div>\n  {}\n  <div class=\"toolbar\">\n    <input id=\"q\" type=\"search\" placeholder=\"搜索步骤 / 目标 / 值…\" autocomplete=\"off\">\n    <span class=\"count\" id=\"count\"></span>\n  </div>\n</header>\n<main id=\"steps\">\n{}\n</main>\n<script>{}</script>\n</body>\n</html>",
        text(&title),
        STYLE_SHEET,
        text(&title),
        meta_html,
        guard_html,
        main,
        CLIENT_SCRIPT
    );
    RenderedDocument {
        html,
        budget,
        span_context,
    }
}

fn render_minimal(trace: &JsValue, budget: &ViewerBudget, max_html_bytes: usize) -> String {
    let title = truncate_text(
        &match trace.get("purpose").filter(|value| value.truthy()) {
            Some(value) => safe_string(Some(value), "BridgeDeck Trace"),
            None => "BridgeDeck Trace".to_string(),
        },
        200,
    );
    let start_url = truncate_text(
        &trace
            .get("entry")
            .map(|entry| field_safe(entry, "start_url", ""))
            .unwrap_or_default(),
        300,
    );
    let rows: Vec<(String, String)> = vec![
        ("步骤".to_string(), budget.steps.total.to_string()),
        (
            "状态".to_string(),
            array_of(trace, "states").len().to_string(),
        ),
        ("网络请求".to_string(), budget.network.total.to_string()),
        ("截图".to_string(), budget.screenshots.total.to_string()),
        ("span".to_string(), budget.spans.total.to_string()),
        ("因果链".to_string(), budget.causal_chains.total.to_string()),
        ("HTML 字节上限".to_string(), max_html_bytes.to_string()),
    ];
    let rows_html: String = rows
        .iter()
        .map(|(key, value)| format!("<tr><th>{}</th><td>{}</td></tr>", text(key), text(value)))
        .collect();
    format!(
        "<!doctype html>\n<html lang=\"zh-CN\">\n<head><meta charset=\"utf-8\"><meta name=\"robots\" content=\"noindex, nofollow\"><title>{} · Trace Viewer（摘要）</title></head>\n<body>\n<h1>{}</h1>\n<p class=\"guard\">这份 trace 超过 HTML 体积上限，已按大小上限降级为摘要页；完整数据请直接用 JSON 工具查看。</p>\n<table><tbody>{}</tbody></table>\n{}\n</body>\n</html>",
        text(&title),
        text(&title),
        rows_html,
        if start_url.is_empty() {
            String::new()
        } else {
            format!(
                "<p>起始 URL：<code>{}</code></p>",
                text(&start_url)
            )
        }
    )
}

/// Render a trace into HTML plus the statistics that describe the render.
///
/// Returns `Err` when the input is not an object (the JavaScript renderer
/// throws `trace 必须是对象`).
pub fn render_trace_report(
    trace: &JsValue,
    options: &ViewerOptions,
) -> Result<(String, JsValue), String> {
    if !trace.is_object() {
        return Err("trace 必须是对象".to_string());
    }
    let max_html_bytes = options
        .max_html_bytes
        .filter(|value| value.is_finite())
        .unwrap_or(6.0 * 1024.0 * 1024.0)
        .max(1024.0)
        .floor() as usize;
    let mut rendered = render_document(trace, options);
    let mut bytes = byte_length(&rendered.html);
    let mut notes: Vec<String> = Vec::new();
    let mut degraded = false;
    let mut fallback = false;
    const DEGRADED_NOTE: &str = "首次渲染超过 HTML 字节上限，已降级渲染。";
    if bytes > max_html_bytes {
        // The second pass replaces every limit with the relaxed set.
        let relaxed = relaxed_limits();
        let mut relaxed_overrides = LimitOverrides::default();
        for (name, value) in [
            ("steps", relaxed.steps as f64),
            ("network", relaxed.network as f64),
            ("screenshots", relaxed.screenshots as f64),
            ("screenshotBytes", relaxed.screenshot_bytes as f64),
            ("spanRows", relaxed.span_rows as f64),
            ("spanPageSize", relaxed.span_page_size as f64),
            ("causalChains", relaxed.causal_chains as f64),
            ("causalNodes", relaxed.causal_nodes as f64),
            ("causalPageSize", relaxed.causal_page_size as f64),
            ("networkPageSize", relaxed.network_page_size as f64),
            ("stateBodyChars", relaxed.state_body_chars as f64),
            ("stepValueChars", relaxed.step_value_chars as f64),
            ("labelChars", relaxed.label_chars as f64),
            ("urlChars", relaxed.url_chars as f64),
            ("maxHtmlBytes", relaxed.max_html_bytes as f64),
        ] {
            relaxed_overrides.extra.push((name.to_string(), value));
        }
        rendered = render_document(
            trace,
            &ViewerOptions {
                title: options.title.clone(),
                limits: Some(relaxed_overrides),
                max_html_bytes: options.max_html_bytes,
                guard_notes: vec![DEGRADED_NOTE.to_string()],
            },
        );
        bytes = byte_length(&rendered.html);
        degraded = true;
        notes.push(DEGRADED_NOTE.to_string());
    }
    if bytes > max_html_bytes {
        let html = render_minimal(trace, &rendered.budget, max_html_bytes);
        bytes = byte_length(&html);
        rendered.html = html;
        fallback = true;
        notes.push("降级后仍超过 HTML 字节上限，已输出最小摘要页。".to_string());
    }
    let budget = &rendered.budget;
    let critical_path = rendered
        .span_context
        .as_ref()
        .and_then(|context| context.summary.as_ref())
        .and_then(|summary| summary.get("criticalPath"))
        .filter(|path| path.is_object())
        .map(|path| {
            JsValue::object([
                (
                    "totalMs",
                    JsValue::Number(number_or(path.get("totalMs"), 0.0)),
                ),
                (
                    "spanCount",
                    JsValue::Number(number_or(path.get("spanCount"), 0.0)),
                ),
                (
                    "framePath",
                    path.get("framePath")
                        .cloned()
                        .unwrap_or_else(|| JsValue::Array(Vec::new())),
                ),
            ])
        })
        .unwrap_or(JsValue::Null);
    let stats = JsValue::object([
        ("bytes", JsValue::Number(bytes as f64)),
        ("maxHtmlBytes", JsValue::Number(max_html_bytes as f64)),
        ("degraded", JsValue::Bool(degraded)),
        ("fallback", JsValue::Bool(fallback)),
        (
            "notes",
            JsValue::array(notes.into_iter().map(JsValue::String)),
        ),
        ("steps", budget_of_js(&budget.steps)),
        ("network", budget_of_js(&budget.network)),
        ("screenshots", budget_of_js(&budget.screenshots)),
        ("spans", budget_of_js(&budget.spans)),
        ("spanPages", JsValue::Number(budget.span_pages as f64)),
        ("networkPages", JsValue::Number(budget.network_pages as f64)),
        ("causalChains", budget_of_js(&budget.causal_chains)),
        ("causalPages", JsValue::Number(budget.causal_pages as f64)),
        (
            "frames",
            JsValue::Number(array_of(trace, "frames").len() as f64),
        ),
        ("criticalPath", critical_path),
        ("truncated", JsValue::Bool(budget.truncated)),
        (
            "sampling",
            trace
                .get("sampling")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "spanExport",
            trace
                .get("spanExport")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "exportBudget",
            trace
                .get("exportBudget")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
    ]);
    Ok((rendered.html, stats))
}

fn budget_of_js(budget: &BudgetOf) -> JsValue {
    JsValue::object([
        ("total", JsValue::Number(budget.total as f64)),
        ("rendered", JsValue::Number(budget.rendered as f64)),
        ("omitted", JsValue::Number(budget.omitted as f64)),
    ])
}

/// `trace view` result payload (field order matters).
pub fn trace_view_result(
    trace_source: &str,
    out: &str,
    html: &str,
    trace: &JsValue,
    viewer_stats: &JsValue,
) -> JsValue {
    let count = |key: &str| -> f64 {
        trace
            .get(key)
            .and_then(JsValue::as_array)
            .map(|items| items.len() as f64)
            .unwrap_or(0.0)
    };
    JsValue::object([
        ("trace", JsValue::String(trace_source.to_string())),
        ("out", JsValue::String(out.to_string())),
        ("bytes", JsValue::Number(byte_length(html) as f64)),
        ("steps", JsValue::Number(count("steps"))),
        ("states", JsValue::Number(count("states"))),
        ("network", JsValue::Number(count("network"))),
        ("screenshots", JsValue::Number(count("screenshots"))),
        (
            "stepScreenshots",
            JsValue::Number(crate::v3::step_screenshot_count(trace) as f64),
        ),
        ("viewer", viewer_stats.clone()),
    ])
}

/// Full stdout lines of `bridge trace view` (without the trailing newline).
pub fn trace_view_output_text(result: &JsValue) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let bytes = result.get("bytes").map(js_string).unwrap_or_default();
    let out = result.get("out").map(js_string).unwrap_or_default();
    lines.push(format!("已生成 Trace Viewer：{out}（{bytes} 字节）"));
    lines.push(format!(
        "步骤 {} · 状态 {} · 网络 {} · 截图 {}",
        result.get("steps").map(js_string).unwrap_or_default(),
        result.get("states").map(js_string).unwrap_or_default(),
        result.get("network").map(js_string).unwrap_or_default(),
        result.get("screenshots").map(js_string).unwrap_or_default()
    ));
    if let Some(viewer) = result.get("viewer").filter(|value| value.is_object()) {
        let spans = viewer.get("spans").cloned().unwrap_or(JsValue::Null);
        let causal = viewer.get("causalChains").cloned().unwrap_or(JsValue::Null);
        lines.push(format!(
            "span {}（渲染 {} / {} 页）· 因果链 {}（渲染 {} / {} 页）",
            spans.get("total").map(js_string).unwrap_or_default(),
            spans.get("rendered").map(js_string).unwrap_or_default(),
            viewer.get("spanPages").map(js_string).unwrap_or_default(),
            causal.get("total").map(js_string).unwrap_or_default(),
            causal.get("rendered").map(js_string).unwrap_or_default(),
            viewer.get("causalPages").map(js_string).unwrap_or_default()
        ));
        if let Some(path) = viewer.get("criticalPath").filter(|value| value.is_object()) {
            lines.push(format!(
                "关键路径 {}ms（{} spans）",
                path.get("totalMs").map(js_string).unwrap_or_default(),
                path.get("spanCount").map(js_string).unwrap_or_default()
            ));
        }
        let notes = viewer
            .get("notes")
            .and_then(JsValue::as_array)
            .map(|items| items.iter().map(js_string).collect::<Vec<_>>().join("；"))
            .unwrap_or_default();
        if viewer.get("truncated").and_then(JsValue::as_bool) == Some(true) {
            lines.push(format!(
                "注意：内容超过渲染上限，已按上限截断（{}）",
                if notes.is_empty() {
                    "见 --json viewer.truncated".to_string()
                } else {
                    notes.clone()
                }
            ));
        }
        if viewer.get("degraded").and_then(JsValue::as_bool) == Some(true) {
            lines.push(format!("注意：HTML 超过字节上限，已降级渲染（{}）", notes));
        }
        if viewer.get("fallback").and_then(JsValue::as_bool) == Some(true) {
            lines.push(format!(
                "注意：已降级为最小摘要页（HTML 字节上限 {}）",
                viewer
                    .get("maxHtmlBytes")
                    .map(js_string)
                    .unwrap_or_default()
            ));
        }
    }
    lines
}

const STYLE_SHEET: &str = r#"
  :root { color-scheme: light; --bg:#f6f7fb; --panel:#fff; --ink:#0f172a; --muted:#64748b; --line:#e2e8f0; --accent:#2f6fed; }
 * { box-sizing: border-box; }
  body { margin:0; background:var(--bg); color:var(--ink); font:14px/1.6 system-ui,-apple-system,"Segoe UI",sans-serif; }
  header.top { position:sticky; top:0; z-index:2; background:rgba(255,255,255,.94); backdrop-filter:blur(8px); border-bottom:1px solid var(--line); padding:16px 24px; }
  h1 { margin:0 0 6px; font-size:18px; }
  .meta { display:flex; flex-wrap:wrap; gap:6px 18px; color:var(--muted); font-size:12px; }
  .meta b { color:var(--ink); font-weight:600; }
  .toolbar { display:flex; gap:10px; align-items:center; margin-top:12px; }
  .toolbar input { flex:1; max-width:420px; padding:8px 12px; border:1px solid var(--line); border-radius:8px; font:inherit; }
  .toolbar .count { color:var(--muted); font-size:12px; }
  main { max-width:1100px; margin:0 auto; padding:20px 24px 64px; }
  .step { background:var(--panel); border:1px solid var(--line); border-radius:12px; padding:14px 16px; margin:0 0 12px; box-shadow:0 1px 2px rgba(15,23,42,.04); }
  .step header { display:flex; align-items:center; gap:10px; flex-wrap:wrap; }
  .index { width:26px; height:26px; border-radius:50%; background:#eef2ff; color:var(--accent); display:inline-flex; align-items:center; justify-content:center; font-size:12px; font-weight:700; }
  .op { font-weight:700; text-transform:lowercase; }
  .op-fill { color:#0f766e; } .op-click { color:#b45309; } .op-select { color:#7c3aed; } .op-hover { color:#0369a1; } .op-press { color:#a21caf; } .op-switch_tab { color:#be123c; }
  .target { font-weight:600; }
  .badge { font-size:11px; color:var(--muted); background:#f1f5f9; border-radius:999px; padding:1px 8px; text-decoration:none; }
  .badge-cause { color:#92400e; background:#fef3c7; }
  .time { font-size:11px; color:var(--muted); font-variant-numeric:tabular-nums; }
  .step-net { margin-top:8px; font-size:12px; color:#0f766e; background:#f0fdfa; border:1px solid #ccfbf1; border-radius:8px; padding:5px 9px; }
  .step-shot { display:block; max-width:100%; max-height:260px; margin-top:8px; border:1px solid var(--line); border-radius:8px; object-fit:contain; }
  .network, .spans, .frames, .causal, .screens { margin-top:28px; background:var(--panel); border:1px solid var(--line); border-radius:12px; padding:14px 16px; }
  .network h2, .spans h2, .frames h2, .causal h2, .screens h2, .spans h3 { font-size:15px; margin:0 0 10px; }
  .count { color:var(--muted); font-size:12px; font-weight:400; }
  table { width:100%; border-collapse:collapse; font-size:12px; }
  th, td { text-align:left; padding:6px 8px; border-bottom:1px solid var(--line); vertical-align:top; }
  th { color:var(--muted); font-weight:600; }
  .num { color:var(--muted); font-variant-numeric:tabular-nums; width:64px; }
  .network .num { width:36px; }
  .method { font-weight:700; }
  .url { word-break:break-all; }
  .type { color:var(--muted); }
  tbody tr:last-child td { border-bottom:0; }
  .screens figure { margin:0 0 16px; }
  .screens img { max-width:100%; border:1px solid var(--line); border-radius:8px; display:block; }
  .screens figcaption { color:var(--muted); font-size:12px; margin-top:6px; }
  .critical-path { margin:0 0 14px; border:1px solid #ccfbf1; background:#f0fdfa; border-radius:10px; padding:10px 12px; }
  .critical-path h3 { margin:0 0 8px; }
  .cp-metric { margin:0 0 6px; color:var(--muted); font-size:12px; }
  .cp-bottleneck { margin:0 0 8px; font-size:12px; color:#92400e; }
  .critical-path ol { margin:0; padding-left:20px; }
  .critical-path li { margin:3px 0; position:relative; }
  .cp-bar { display:inline-block; height:6px; min-width:0; background:#14b8a6; border-radius:3px; vertical-align:middle; margin-right:6px; }
  .critical-path code { font:12px/1.5 ui-monospace,SFMono-Regular,Consolas,monospace; }
  .causal ul { margin:0; padding-left:18px; }
  .causal li { margin:5px 0; }
  .causal code, .chain-detail code { font:12px/1.5 ui-monospace,SFMono-Regular,Consolas,monospace; }
  .causal .inferred { color:#92400e; }
  .chain-nodes { word-break:break-word; }
  .chain-node { color:inherit; }
  .chain-detail { margin-top:4px; }
  .chain-detail summary { color:var(--muted); font-size:12px; cursor:pointer; }
  .chain-detail ol { margin:4px 0 0; }
  .detail { color:var(--muted); font-size:12px; margin-top:4px; }
  .value { margin-top:8px; }
  .value code { background:#f1f5f9; padding:2px 6px; border-radius:6px; }
  .redacted { color:#b45309; }
  details.state { margin-top:10px; border-top:1px dashed var(--line); padding-top:8px; }
  details.state summary { cursor:pointer; color:var(--muted); font-size:12px; }
  .state-url { color:var(--muted); font-size:12px; margin:6px 0; word-break:break-all; }
  pre { margin:0; padding:12px; background:#0f172a; color:#e2e8f0; border-radius:8px; overflow:auto; max-height:360px; white-space:pre-wrap; word-break:break-word; font:12px/1.5 ui-monospace,SFMono-Regular,Consolas,monospace; }
  .empty { color:var(--muted); }
  .guard { color:#92400e; background:#fffbeb; border:1px solid #fde68a; border-radius:8px; padding:5px 9px; font-size:12px; margin:8px 0; }
  .tree-indent { display:inline-block; }
  .tree-branch { display:inline-block; width:14px; height:12px; border-left:1px solid #cbd5e1; margin-left:4px; }
  .tree-toggle { display:inline-block; width:14px; color:#94a3b8; font-size:10px; }
  .tree-leaf { color:#cbd5e1; }
  .span-tree td.span-name { word-break:break-word; }
  .pager { display:flex; gap:8px; align-items:center; margin:6px 0 10px; font-size:12px; color:var(--muted); }
  .pager button { padding:3px 10px; border:1px solid var(--line); background:#fff; border-radius:6px; font:inherit; cursor:pointer; }
  .pager button:disabled { opacity:.45; cursor:default; }
  .page-label b { color:var(--ink); }
  [hidden] { display:none !important; }
  @media (max-width:640px) { header.top { padding:12px 14px; } main { padding:14px; } }
"#;

const CLIENT_SCRIPT: &str = r#"(function () {
  var input = document.getElementById('q');
  var count = document.getElementById('count');
  var steps = Array.prototype.slice.call(document.querySelectorAll('article.step'));
  function applySearch() {
    var q = input ? input.value.trim().toLowerCase() : '';
    var shown = 0;
    steps.forEach(function (step) {
      var hit = !q || (step.getAttribute('data-search') || '').indexOf(q) !== -1;
      step.hidden = !hit;
      if (hit) shown += 1;
    });
    if (count) count.textContent = shown + ' / ' + steps.length;
  }
  if (input) input.addEventListener('input', applySearch);
  applySearch();
  function setupPager(group) {
    var rows = Array.prototype.slice.call(group.querySelectorAll('[data-row-page]'));
    if (!rows.length) return;
    var nav = group.querySelector('[data-pager]');
    if (!nav) return;
    var total = Number(nav.getAttribute('data-pages')) || 1;
    var page = 1;
    function paint() {
      rows.forEach(function (row) {
        row.hidden = Number(row.getAttribute('data-row-page')) !== page;
      });
      var current = nav.querySelector('[data-page-current]');
      if (current) current.textContent = String(page);
      var prev = nav.querySelector('[data-page-prev]');
      var next = nav.querySelector('[data-page-next]');
      if (prev) prev.disabled = page <= 1;
      if (next) next.disabled = page >= total;
    }
    var prev = nav.querySelector('[data-page-prev]');
    var next = nav.querySelector('[data-page-next]');
    if (prev) prev.addEventListener('click', function () { if (page > 1) { page -= 1; paint(); } });
    if (next) next.addEventListener('click', function () { if (page < total) { page += 1; paint(); } });
    paint();
  }
  Array.prototype.slice.call(document.querySelectorAll('.page-group')).forEach(setupPager);
})();"#;
