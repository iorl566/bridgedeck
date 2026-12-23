//! HAR 1.2 build / normalize / validate / import / replay helpers for
//! `debug har`, `debug har-import` and `debug replay --replay-file`.
//!
//! Port of the debug-facing parts of `lib/har.mjs`, `lib/har-normalize.mjs`,
//! `lib/har-merge.mjs` (validation only) and `lib/har-import.mjs` (single
//! source). Multi-source HAR merge, waterfall attribution and the round-trip
//! self check are not part of this debug slice; see the audit note.

use bb_trace::js::{format_number, js_number, js_round, js_string, JsValue};

use super::util::{count, is_object, js_entries, object, parse_time, s, text_or};

/// HAR version written and expected.
pub const HAR_VERSION: &str = "1.2";
/// Default WebSocket payload truncation limit.
pub const DEFAULT_WS_PAYLOAD_LIMIT: f64 = 4096.0;
/// Maximum WebSocket messages kept per entry.
pub const MAX_WS_MESSAGES: usize = 2000;
/// Default correlation window.
pub const DEFAULT_TIME_WINDOW_MS: f64 = 1500.0;
/// Default maximum issues collected by deep validation.
const DEFAULT_MAX_VALIDATION_ISSUES: f64 = 500.0;

const CDP_TYPES: &[&str] = &[
    "Document",
    "Stylesheet",
    "Image",
    "Media",
    "Font",
    "Script",
    "TextTrack",
    "XHR",
    "Fetch",
    "Prefetch",
    "EventSource",
    "WebSocket",
    "Manifest",
    "SignedExchange",
    "Ping",
    "CSPViolationReport",
    "Preflight",
    "Other",
];

fn cdp_type_for(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "document" => "Document",
        "stylesheet" => "Stylesheet",
        "image" => "Image",
        "media" => "Media",
        "font" => "Font",
        "script" => "Script",
        "xhr" => "XHR",
        "fetch" => "Fetch",
        "websocket" => "WebSocket",
        "manifest" => "Manifest",
        "eventsource" => "EventSource",
        "texttrack" => "TextTrack",
        "ping" => "Ping",
        "other" => "Other",
        _ => return None,
    })
}

/// `finite(value)`: `Number(value)` when finite, else `None`.
fn finite(value: Option<&JsValue>) -> Option<f64> {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    number.is_finite().then_some(number)
}

/// `Number(value) || 0`.
fn num_or_zero(value: Option<&JsValue>) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `String(value || fallback)`.
fn string_or(value: Option<&JsValue>, fallback: &str) -> String {
    match value {
        Some(value) if value.truthy() => js_string(value),
        _ => fallback.to_string(),
    }
}

/// `finite(value) ?? fallback`.
fn finite_or(value: Option<&JsValue>, fallback: f64) -> f64 {
    finite(value).unwrap_or(fallback)
}

fn round(value: f64, digits: u32) -> f64 {
    let factor = 10f64.powi(digits as i32);
    js_round(value * factor) / factor
}

fn utf8_len(text: &str) -> usize {
    text.len()
}

// ---------------------------------------------------------------------------
// Headers / query / resource type inference
// ---------------------------------------------------------------------------

/// `toHeadersArray(headers)`.
pub fn to_headers_array(headers: Option<&JsValue>) -> Vec<JsValue> {
    let Some(headers) = headers else {
        return Vec::new();
    };
    if !headers.truthy() {
        return Vec::new();
    }
    if let Some(items) = headers.as_array() {
        let mut out = Vec::new();
        for item in items {
            if !is_object(Some(item)) {
                continue;
            }
            let name = match item.get("name") {
                Some(value) if !value.is_nullish() => js_string(value),
                _ => match item.get("key") {
                    Some(value) if !value.is_nullish() => js_string(value),
                    _ => String::new(),
                },
            };
            let name = name.trim().to_string();
            if name.is_empty() {
                continue;
            }
            let value = match item.get("value") {
                Some(value) if !value.is_nullish() => js_string(value),
                _ => String::new(),
            };
            out.push(object(vec![("name", s(name)), ("value", s(value))]));
        }
        return out;
    }
    if is_object(Some(headers)) {
        return js_entries(headers)
            .into_iter()
            .map(|(name, value)| {
                let value = match &value {
                    JsValue::Array(items) => items
                        .iter()
                        .map(|item| match item {
                            JsValue::Undefined | JsValue::Null => String::new(),
                            other => js_string(other),
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                    JsValue::Undefined | JsValue::Null => String::new(),
                    other => js_string(other),
                };
                object(vec![("name", s(name)), ("value", s(value))])
            })
            .collect();
    }
    Vec::new()
}

/// `headersToObject(headers)`: duplicate names are merged with `, `.
pub fn headers_to_object(headers: Option<&JsValue>) -> JsValue {
    let mut out = JsValue::object(Vec::<(String, JsValue)>::new());
    for header in to_headers_array(headers) {
        let name = text_or(header.get("name"), "");
        let value = text_or(header.get("value"), "");
        let next = match out.get(&name) {
            Some(existing) => format!("{}, {value}", js_string(existing)),
            None => value,
        };
        out.insert(name, JsValue::String(next));
    }
    out
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &raw[index + 1..index + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `queryStringOf(url)` (`new URL(url).searchParams.entries()`).
fn query_string_of(url: &str) -> Vec<JsValue> {
    let Some(question) = url.find('?') else {
        return Vec::new();
    };
    let rest = &url[question + 1..];
    let end = rest.find('#').unwrap_or(rest.len());
    let query = &rest[..end];
    if query.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = match pair.split_once('=') {
            Some((name, value)) => (name, value),
            None => (pair, ""),
        };
        out.push(object(vec![
            ("name", s(percent_decode(name))),
            ("value", s(percent_decode(value))),
        ]));
    }
    out
}

fn ends_with_any(lower: &str, extensions: &[&str]) -> bool {
    extensions
        .iter()
        .any(|extension| lower.ends_with(extension))
}

/// `inferResourceType(entry)`.
pub fn infer_resource_type(entry: &JsValue) -> String {
    let explicit = entry
        .get("_resourceType")
        .filter(|value| value.truthy())
        .or_else(|| entry.get("resourceType").filter(|value| value.truthy()));
    if let Some(explicit) = explicit {
        let text = js_string(explicit);
        let lower = text.to_ascii_lowercase();
        if let Some(mapped) = cdp_type_for(&lower) {
            return mapped.to_string();
        }
        if CDP_TYPES.contains(&text.as_str()) {
            return text;
        }
    }
    let response = entry.get("response");
    let mime = response
        .and_then(|value| value.get("content"))
        .and_then(|value| value.get("mimeType"))
        .filter(|value| value.truthy())
        .or_else(|| {
            response
                .and_then(|value| value.get("mimeType"))
                .filter(|value| value.truthy())
        })
        .or_else(|| entry.get("responseMimeType").filter(|value| value.truthy()))
        .map(js_string)
        .unwrap_or_default();
    let lower_mime = mime.to_ascii_lowercase();
    if lower_mime.starts_with("text/html") || lower_mime.starts_with("application/xhtml") {
        return "Document".to_string();
    }
    if lower_mime.starts_with("text/css") {
        return "Stylesheet".to_string();
    }
    if lower_mime.starts_with("text/javascript")
        || lower_mime.starts_with("application/javascript")
        || lower_mime.starts_with("application/ecmascript")
    {
        return "Script".to_string();
    }
    if lower_mime.starts_with("image/") {
        return "Image".to_string();
    }
    if lower_mime.starts_with("font/") || lower_mime.starts_with("application/font") {
        return "Font".to_string();
    }
    if lower_mime.starts_with("audio/") || lower_mime.starts_with("video/") {
        return "Media".to_string();
    }
    if lower_mime.contains("json") || lower_mime.contains("xml") {
        return "XHR".to_string();
    }
    if lower_mime.starts_with("text/event-stream") {
        return "EventSource".to_string();
    }
    if lower_mime.contains("manifest+json") {
        return "Manifest".to_string();
    }
    let url = entry
        .get("request")
        .and_then(|value| value.get("url"))
        .filter(|value| value.truthy())
        .or_else(|| entry.get("url").filter(|value| value.truthy()))
        .map(js_string)
        .unwrap_or_default();
    let lower_url = url.to_ascii_lowercase();
    let path = lower_url.split(['?', '#']).next().unwrap_or("").to_string();
    if ends_with_any(&path, &[".css"]) {
        return "Stylesheet".to_string();
    }
    if ends_with_any(&path, &[".js", ".mjs", ".jsx", ".ts", ".tsx"]) {
        return "Script".to_string();
    }
    if ends_with_any(
        &path,
        &[
            ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".svg", ".bmp", ".ico",
        ],
    ) {
        return "Image".to_string();
    }
    if ends_with_any(&path, &[".woff", ".woff2", ".ttf", ".otf", ".eot"]) {
        return "Font".to_string();
    }
    if ends_with_any(
        &path,
        &[".mp4", ".webm", ".m3u8", ".mp3", ".wav", ".ogg", ".m4a"],
    ) {
        return "Media".to_string();
    }
    if ends_with_any(&path, &[".html", ".htm", ".xhtml"]) {
        return "Document".to_string();
    }
    if ends_with_any(&path, &[".json", ".xml"]) {
        return "XHR".to_string();
    }
    if ends_with_any(&path, &[".webmanifest"]) {
        return "Manifest".to_string();
    }
    if lower_url.starts_with("ws:") || lower_url.starts_with("wss:") {
        return "WebSocket".to_string();
    }
    let method = entry
        .get("request")
        .and_then(|value| value.get("method"))
        .filter(|value| value.truthy())
        .or_else(|| entry.get("method").filter(|value| value.truthy()))
        .map(js_string)
        .unwrap_or_else(|| "GET".to_string())
        .to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS") {
        return "XHR".to_string();
    }
    "Other".to_string()
}

/// `toCdpType(resourceType)`.
pub fn to_cdp_type(resource_type: &str) -> String {
    let lower = if resource_type.is_empty() {
        "other".to_string()
    } else {
        resource_type.to_ascii_lowercase()
    };
    cdp_type_for(&lower).unwrap_or("Other").to_string()
}

// ---------------------------------------------------------------------------
// Timings / content / post data / websocket messages
// ---------------------------------------------------------------------------

fn has_number(value: Option<&JsValue>) -> Option<f64> {
    value.and_then(|value| finite(Some(value)))
}

/// `normalizeTimings(input, {time, startedAt, finishedAt})`.
fn normalize_timings(
    input: Option<&JsValue>,
    time: Option<f64>,
    started_at: Option<f64>,
    finished_at: Option<f64>,
) -> JsValue {
    let empty = JsValue::object(Vec::<(String, JsValue)>::new());
    let timings = input
        .filter(|value| is_object(Some(value)))
        .unwrap_or(&empty);
    let read = |key: &str| -> Option<f64> {
        if timings.get(key).is_some() {
            has_number(timings.get(key))
        } else {
            None
        }
    };
    let mut blocked = read("blocked").unwrap_or(-1.0);
    let dns = read("dns").unwrap_or(-1.0);
    let connect = read("connect").unwrap_or(-1.0);
    let ssl = read("ssl").unwrap_or(-1.0);
    let mut send = read("send").unwrap_or(-1.0);
    let mut wait = read("wait").unwrap_or(-1.0);
    let mut receive = read("receive").unwrap_or(-1.0);
    if read("blocked").is_none() {
        blocked = -1.0;
    }
    let total_hint = time.or_else(|| has_number(timings.get("totalMs")));
    let mut queueing = has_number(timings.get("_queueingMs"));
    let mut ttfb = has_number(timings.get("_ttfbMs"));
    let mut content_download = has_number(timings.get("_contentDownloadMs"));
    if queueing.is_none() {
        queueing = Some(if blocked >= 0.0 { blocked } else { 0.0 });
    }
    if ttfb.is_none() {
        ttfb = Some(if send >= 0.0 && wait >= 0.0 {
            send + wait
        } else {
            total_hint.unwrap_or(0.0)
        });
    }
    if content_download.is_none() {
        content_download = Some(if receive >= 0.0 {
            receive
        } else {
            (total_hint.unwrap_or(0.0) - queueing.unwrap_or(0.0) - ttfb.unwrap_or(0.0)).max(0.0)
        });
    }
    let queueing = queueing.unwrap_or(0.0);
    let ttfb = ttfb.unwrap_or(0.0);
    let content_download = content_download.unwrap_or(0.0);
    let mut total_ms = total_hint.unwrap_or_else(|| (queueing + ttfb + content_download).max(0.0));
    if read("wait").is_none() {
        wait = round(total_ms.min(ttfb.max(0.0)), 3);
    }
    if read("send").is_none() {
        send = 0.0;
    }
    if read("receive").is_none() {
        receive = round(content_download.max(0.0), 3);
    }
    if total_ms.is_nan() {
        total_ms = 0.0;
    }
    let breakdown_sum = queueing.max(0.0) + ttfb.max(0.0) + content_download.max(0.0);
    let mut out: Vec<(String, JsValue)> = vec![
        ("blocked".to_string(), JsValue::Number(blocked)),
        ("dns".to_string(), JsValue::Number(dns)),
        ("connect".to_string(), JsValue::Number(connect)),
        ("ssl".to_string(), JsValue::Number(ssl)),
        ("send".to_string(), JsValue::Number(send)),
        ("wait".to_string(), JsValue::Number(wait)),
        ("receive".to_string(), JsValue::Number(receive)),
        ("totalMs".to_string(), JsValue::Number(round(total_ms, 3))),
        (
            "_queueingMs".to_string(),
            JsValue::Number(round(queueing.max(0.0), 3)),
        ),
        (
            "_ttfbMs".to_string(),
            JsValue::Number(round(ttfb.max(0.0), 3)),
        ),
        (
            "_contentDownloadMs".to_string(),
            JsValue::Number(round(content_download.max(0.0), 3)),
        ),
        (
            "_breakdownSumMs".to_string(),
            JsValue::Number(round(breakdown_sum, 3)),
        ),
        (
            "_reconciled".to_string(),
            JsValue::Bool((breakdown_sum - total_ms).abs() <= 1.0),
        ),
    ];
    if let Some(started_at) = started_at {
        out.push((
            "_responseStartAt".to_string(),
            JsValue::Number(started_at + round(queueing.max(0.0), 3) + round(ttfb.max(0.0), 3)),
        ));
        if let Some(finished_at) = finished_at {
            out.push(("_downloadEndAt".to_string(), JsValue::Number(finished_at)));
        }
    }
    JsValue::object(out)
}

fn normalize_post_data(post_data: Option<&JsValue>) -> JsValue {
    let Some(post_data) = post_data.filter(|value| value.truthy()) else {
        return JsValue::Null;
    };
    match post_data {
        JsValue::String(text) => {
            if text.is_empty() {
                JsValue::Null
            } else {
                object(vec![
                    ("mimeType", s("application/x-www-form-urlencoded")),
                    ("text", s(text.clone())),
                ])
            }
        }
        JsValue::Utf16(units) => {
            let text = String::from_utf16_lossy(units);
            if text.is_empty() {
                JsValue::Null
            } else {
                object(vec![
                    ("mimeType", s("application/x-www-form-urlencoded")),
                    ("text", s(text)),
                ])
            }
        }
        value if value.is_object() => {
            let text = match value.get("text") {
                Some(JsValue::String(text)) => text.clone(),
                _ => String::new(),
            };
            let params = value
                .get("params")
                .and_then(JsValue::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| {
                            object(vec![
                                ("name", s(text_or(item.get("name"), ""))),
                                (
                                    "value",
                                    s(match item.get("value") {
                                        None | Some(JsValue::Null) | Some(JsValue::Undefined) => {
                                            String::new()
                                        }
                                        Some(other) => js_string(other),
                                    }),
                                ),
                            ])
                        })
                        .collect::<Vec<_>>()
                });
            let mime = match value.get("mimeType").filter(|v| v.truthy()) {
                Some(v) => js_string(v),
                None => match value.get("mime").filter(|v| v.truthy()) {
                    Some(v) => js_string(v),
                    None => "application/octet-stream".to_string(),
                },
            };
            let mut out = object(vec![("mimeType", s(mime))]);
            if !text.is_empty() {
                out.insert("text", s(text));
            }
            if let Some(params) = params {
                out.insert("params", JsValue::Array(params));
            }
            out
        }
        _ => JsValue::Null,
    }
}

fn normalize_content(
    content: Option<&JsValue>,
    body_text: Option<&JsValue>,
    base64: bool,
) -> JsValue {
    let empty = JsValue::object(Vec::<(String, JsValue)>::new());
    let source = content
        .filter(|value| is_object(Some(value)))
        .unwrap_or(&empty);
    let size = finite(source.get("size")).unwrap_or(0.0);
    let text = match body_text {
        Some(JsValue::String(text)) => text.clone(),
        _ => match source.get("text") {
            Some(JsValue::String(text)) => text.clone(),
            _ => String::new(),
        },
    };
    let encoding = if matches!(source.get("encoding"), Some(JsValue::String(value)) if value == "base64")
        || base64
    {
        Some("base64")
    } else {
        None
    };
    let mut out = object(vec![
        ("size", JsValue::Number(size)),
        (
            "mimeType",
            s(string_or(
                source.get("mimeType"),
                &string_or(source.get("mime"), ""),
            )),
        ),
    ]);
    if !text.is_empty() {
        out.insert("text", s(text));
    }
    if let Some(encoding) = encoding {
        out.insert("encoding", s(encoding));
    }
    if let Some(compression) = finite(source.get("compression")) {
        out.insert("compression", JsValue::Number(compression));
    }
    out
}

fn normalize_ws_messages(messages: &[JsValue], max_payload: f64, now: f64) -> Vec<JsValue> {
    let mut out: Vec<JsValue> = Vec::new();
    let max = if max_payload.is_finite() {
        max_payload.max(0.0) as usize
    } else {
        0
    };
    for (index, item) in messages.iter().enumerate() {
        if !is_object(Some(item)) {
            continue;
        }
        let raw_type = text_or(item.get("type"), "").to_ascii_lowercase();
        let raw_type = if raw_type.is_empty() {
            text_or(item.get("direction"), "").to_ascii_lowercase()
        } else {
            raw_type
        };
        let kind = match raw_type.as_str() {
            "sent" | "send" => "send",
            "received" | "receive" => "receive",
            "error" => "error",
            _ => "receive",
        };
        let at = finite(item.get("time"))
            .or_else(|| parse_time(item.get("time")))
            .or_else(|| finite(item.get("at")))
            .unwrap_or(now + index as f64);
        let payload = match item.get("data") {
            Some(value) if !value.is_nullish() => value.clone(),
            _ => item.get("payload").cloned().unwrap_or(JsValue::Undefined),
        };
        let payload_text = match &payload {
            JsValue::Undefined | JsValue::Null => String::new(),
            other => js_string(other),
        };
        let bytes = utf8_len(&payload_text);
        let (data, clipped) = if bytes <= max {
            (payload_text, false)
        } else {
            let mut used = 0usize;
            let mut kept = String::new();
            for character in payload_text.chars() {
                let size = character.len_utf8();
                if used + size > max {
                    break;
                }
                used += size;
                kept.push(character);
            }
            let truncated = kept.len() < payload_text.len();
            // When the payload is cut by bytes, the stored prefix follows the
            // original string up to the character boundary.
            (kept, truncated || bytes > max)
        };
        let mut out_item = object(vec![
            ("type", s(kind)),
            ("time", s(super::util::iso_from_ms(at))),
            (
                "opcode",
                match item.get("opcode") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                    Some(value) => JsValue::Number(js_number(value)),
                },
            ),
            ("data", s(data)),
            ("_bytes", JsValue::Number(bytes as f64)),
            (
                "_truncated",
                JsValue::Bool(
                    matches!(item.get("_truncated"), Some(JsValue::Bool(true))) || clipped,
                ),
            ),
            ("_originalLength", JsValue::Number(bytes as f64)),
        ]);
        if item.get("error").is_some_and(JsValue::truthy) {
            out_item.insert("_error", s(text_or(item.get("error"), "")));
        }
        out.push(out_item);
    }
    if out.len() > MAX_WS_MESSAGES {
        out.drain(0..out.len() - MAX_WS_MESSAGES);
    }
    out
}

// ---------------------------------------------------------------------------
// Normalization
// ---------------------------------------------------------------------------

fn iso_time(value: Option<&JsValue>, fallback: Option<f64>) -> JsValue {
    let ms = finite(value).or_else(|| parse_time(value));
    match ms {
        Some(ms) => s(super::util::iso_from_ms(ms)),
        None => match fallback {
            Some(fallback) => s(super::util::iso_from_ms(fallback)),
            None => JsValue::Null,
        },
    }
}

/// `normalizeHarEntry(raw, index, {maxPayload, now})`.
pub fn normalize_har_entry(raw: &JsValue, _index: usize, max_payload: f64, now: f64) -> JsValue {
    let detail = if raw.is_object() {
        raw
    } else {
        &JsValue::Undefined
    };
    let entry = detail
        .get("entry")
        .filter(|value| is_object(Some(value)))
        .unwrap_or(detail);
    let request = entry
        .get("request")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let response = entry
        .get("response")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let started_at = parse_time(entry.get("startedAt"))
        .or_else(|| parse_time(entry.get("_startedAt")))
        .or_else(|| parse_time(entry.get("startedDateTime")));
    let duration_ms = finite(entry.get("durationMs"))
        .or_else(|| finite(entry.get("time")))
        .or_else(|| finite(entry.get("timings").and_then(|value| value.get("totalMs"))));
    let finished_at = finite(entry.get("finishedAt")).or_else(|| match (started_at, duration_ms) {
        (Some(started), Some(duration)) => Some(started + duration),
        _ => None,
    });
    // `detail.requestHeaders !== undefined ? detail.requestHeaders
    //    : request.headers !== undefined ? request.headers : entry.requestHeaders`
    let request_headers = to_headers_array(if detail.get("requestHeaders").is_some() {
        detail.get("requestHeaders")
    } else if request.get("headers").is_some() {
        request.get("headers")
    } else {
        entry.get("requestHeaders")
    });
    let response_headers = to_headers_array(if detail.get("responseHeaders").is_some() {
        detail.get("responseHeaders")
    } else if response.get("headers").is_some() {
        response.get("headers")
    } else {
        entry.get("responseHeaders")
    });
    let post_data_source = if detail.get("postData").is_some() {
        detail.get("postData")
    } else if request.get("postData").is_some() {
        request.get("postData")
    } else {
        entry.get("postData")
    };
    let post_data = normalize_post_data(post_data_source);
    let body_text = match detail.get("responseBody") {
        Some(value) if !matches!(value, JsValue::Undefined) => Some(value.clone()),
        _ => match response.get("content").and_then(|value| value.get("text")) {
            Some(value @ JsValue::String(_)) => Some(value.clone()),
            _ => entry.get("responseBody").cloned(),
        },
    };
    let body_base64 = matches!(detail.get("responseBase64"), Some(JsValue::Bool(true)))
        || matches!(
            response
                .get("content")
                .and_then(|value| value.get("encoding")),
            Some(JsValue::String(encoding)) if encoding == "base64"
        );
    let timings_source = if detail
        .get("timings")
        .is_some_and(|value| is_object(Some(value)))
    {
        detail.get("timings")
    } else if entry
        .get("timings")
        .is_some_and(|value| is_object(Some(value)))
    {
        entry.get("timings")
    } else {
        None
    };
    let timings = normalize_timings(timings_source, duration_ms, started_at, finished_at);
    let transfer_size = finite(entry.get("_transferSize"))
        .or_else(|| finite(response.get("_transferSize")))
        .or_else(|| finite(entry.get("transferSize")))
        .or_else(|| finite(entry.get("responseBytes")))
        .or_else(|| finite(response.get("bodySize")))
        .unwrap_or(0.0);
    let body_size = finite(response.get("bodySize"))
        .or_else(|| finite(entry.get("responseBytes")))
        .unwrap_or(transfer_size);
    let request_bytes = finite(request.get("bodySize"))
        .or_else(|| finite(entry.get("requestBytes")))
        .unwrap_or_else(|| match post_data.get("text") {
            Some(JsValue::String(text)) if !text.is_empty() => utf8_len(text) as f64,
            _ => 0.0,
        });
    let resource_type = infer_resource_type(&{
        let mut merged = entry.clone();
        if let JsValue::Object(pairs) = &mut merged {
            pairs.retain(|(key, _)| key != "request" && key != "response");
        }
        merged.insert("request", request.clone());
        merged.insert("response", response.clone());
        merged
    });
    let frame = detail
        .get("frame")
        .filter(|value| is_object(Some(value)))
        .or_else(|| entry.get("frame").filter(|value| is_object(Some(value))))
        .cloned();
    let frame_id = match entry.get("_frameId") {
        Some(value) if !value.is_nullish() => Some(value.clone()),
        _ => match entry.get("frameId") {
            Some(value) if !value.is_nullish() => Some(value.clone()),
            _ => frame
                .as_ref()
                .and_then(|value| value.get("frameId"))
                .cloned(),
        },
    };
    let ws_source: Vec<JsValue> = if detail.get("webSocketMessages").is_some() {
        crate::commands::debug::util::array_of(detail.get("webSocketMessages"))
    } else if detail
        .get("webSocket")
        .and_then(|value| value.get("frames"))
        .is_some_and(|value| value.is_array())
    {
        crate::commands::debug::util::array_of(
            detail
                .get("webSocket")
                .and_then(|value| value.get("frames")),
        )
    } else if entry
        .get("_webSocketMessages")
        .is_some_and(|value| value.is_array())
    {
        crate::commands::debug::util::array_of(entry.get("_webSocketMessages"))
    } else if entry
        .get("webSocketMessages")
        .is_some_and(|value| value.is_array())
    {
        crate::commands::debug::util::array_of(entry.get("webSocketMessages"))
    } else {
        Vec::new()
    };
    let ws_messages = normalize_ws_messages(&ws_source, max_payload, now);
    let web_socket = detail
        .get("webSocket")
        .filter(|value| is_object(Some(value)))
        .or_else(|| {
            entry
                .get("_webSocketConnection")
                .filter(|value| is_object(Some(value)))
        })
        .cloned();

    let request_method = string_or(
        request.get("method"),
        &string_or(entry.get("method"), "GET"),
    )
    .to_ascii_uppercase();
    let request_url = string_or(request.get("url"), &string_or(entry.get("url"), ""));
    let request_cookies = match request.get("cookies") {
        Some(JsValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let response_cookies = match response.get("cookies") {
        Some(JsValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let mut request_out = object(vec![
        ("method", s(request_method)),
        ("url", s(request_url.clone())),
        (
            "httpVersion",
            s(string_or(request.get("httpVersion"), "HTTP/1.1")),
        ),
        ("cookies", JsValue::Array(request_cookies)),
        ("headers", JsValue::Array(request_headers)),
        ("queryString", JsValue::Array(query_string_of(&request_url))),
        (
            "headersSize",
            JsValue::Number(finite_or(request.get("headersSize"), -1.0)),
        ),
        ("bodySize", JsValue::Number(request_bytes)),
    ]);
    if !post_data.is_nullish() && post_data.truthy() {
        request_out.insert("postData", post_data);
    }
    let status_source = if entry.get("status").is_some_and(|value| !value.is_nullish()) {
        entry.get("status")
    } else {
        response.get("status")
    };
    let status = match status_source {
        None | Some(JsValue::Null) | Some(JsValue::Undefined) => 0.0,
        Some(value) => {
            let number = js_number(value);
            if number.is_finite() {
                number
            } else {
                0.0
            }
        }
    };
    let content = normalize_content(response.get("content"), body_text.as_ref(), body_base64);
    let response_out = object(vec![
        ("status", JsValue::Number(status)),
        ("statusText", s(string_or(response.get("statusText"), ""))),
        (
            "httpVersion",
            s(string_or(response.get("httpVersion"), "HTTP/1.1")),
        ),
        ("cookies", JsValue::Array(response_cookies)),
        ("headers", JsValue::Array(response_headers)),
        ("content", content),
        ("redirectURL", s(string_or(response.get("redirectURL"), ""))),
        (
            "headersSize",
            JsValue::Number(finite_or(response.get("headersSize"), -1.0)),
        ),
        ("bodySize", JsValue::Number(body_size)),
        ("_transferSize", JsValue::Number(transfer_size)),
    ]);
    let cache = match entry.get("cache") {
        Some(value) if is_object(Some(value)) => value.clone(),
        _ => JsValue::object(Vec::<(String, JsValue)>::new()),
    };
    let from_cache = matches!(entry.get("_fromCache"), Some(JsValue::Bool(true)))
        || matches!(entry.get("fromCache"), Some(JsValue::Bool(true)))
        || matches!(entry.get("fromDiskCache"), Some(JsValue::Bool(true)))
        || matches!(entry.get("fromServiceWorker"), Some(JsValue::Bool(true)));

    let mut out = object(vec![
        (
            "startedDateTime",
            // `isoTime(startedAt, now)` treats an explicit `null` as 0
            // (`Number(null)`), matching the JavaScript helper.
            iso_time(
                Some(&started_at.map(JsValue::Number).unwrap_or(JsValue::Null)),
                Some(now),
            ),
        ),
        (
            "time",
            JsValue::Number(round(duration_ms.unwrap_or(0.0), 3)),
        ),
        ("request", request_out),
        ("response", response_out),
        ("cache", cache),
        ("timings", timings.clone()),
        ("_resourceType", s(resource_type)),
        (
            "_requestId",
            entry
                .get("_requestId")
                .filter(|value| value.truthy())
                .or_else(|| entry.get("requestId").filter(|value| value.truthy()))
                .or_else(|| detail.get("requestId").filter(|value| value.truthy()))
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "_frameId",
            match frame_id {
                Some(value) if !value.is_nullish() => s(js_string(&value)),
                _ => JsValue::Null,
            },
        ),
        (
            "_framePath",
            match entry.get("_framePath").filter(|value| value.truthy()) {
                Some(value) => value.clone(),
                None => match frame
                    .as_ref()
                    .and_then(|value| value.get("path"))
                    .filter(|value| value.truthy())
                {
                    Some(value) => value.clone(),
                    None => JsValue::Null,
                },
            },
        ),
        ("_fromCache", JsValue::Bool(from_cache)),
        (
            "_error",
            entry
                .get("_error")
                .filter(|value| value.truthy())
                .or_else(|| entry.get("error").filter(|value| value.truthy()))
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "_serverIPAddress",
            entry
                .get("_serverIPAddress")
                .filter(|value| value.truthy())
                .or_else(|| entry.get("serverIPAddress").filter(|value| value.truthy()))
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "_protocol",
            entry
                .get("_protocol")
                .filter(|value| value.truthy())
                .or_else(|| entry.get("protocol").filter(|value| value.truthy()))
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "_startedAt",
            started_at.map(JsValue::Number).unwrap_or(JsValue::Null),
        ),
        (
            "_finishedAt",
            finished_at.map(JsValue::Number).unwrap_or(JsValue::Null),
        ),
        (
            "_durationMs",
            timings.get("totalMs").cloned().unwrap_or(JsValue::Null),
        ),
        ("_transferSize", JsValue::Number(transfer_size)),
        ("_requestBytes", JsValue::Number(request_bytes)),
        ("_webSocketMessages", JsValue::Array(ws_messages.clone())),
    ]);
    if let Some(web_socket) = web_socket {
        let frame_count_raw = num_or_zero(web_socket.get("frameCount"));
        let frame_count = if frame_count_raw != 0.0 {
            frame_count_raw
        } else {
            ws_messages.len() as f64
        };
        out.insert(
            "_webSocketConnection",
            object(vec![
                (
                    "id",
                    match web_socket.get("id") {
                        None | Some(JsValue::Null) | Some(JsValue::Undefined) => JsValue::Null,
                        Some(value) => JsValue::Number(js_number(value)),
                    },
                ),
                ("url", s(string_or(web_socket.get("url"), ""))),
                (
                    "closed",
                    JsValue::Bool(matches!(
                        web_socket.get("closed"),
                        Some(JsValue::Bool(true))
                    )),
                ),
                (
                    "error",
                    web_socket
                        .get("error")
                        .filter(|value| value.truthy())
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                ("frameCount", JsValue::Number(frame_count)),
                (
                    "truncated",
                    JsValue::Bool(matches!(
                        web_socket.get("truncated"),
                        Some(JsValue::Bool(true))
                    )),
                ),
            ]),
        );
    }
    if let Some(correlation) = entry.get("_correlation").filter(|value| value.truthy()) {
        out.insert("_correlation", correlation.clone());
    }
    out
}

/// `normalizeHar(har, {maxPayload, now})`.
pub fn normalize_har(har: &JsValue, now: f64, max_payload: f64) -> JsValue {
    let log = har
        .get("log")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let entries: Vec<JsValue> = if let Some(items) = log.get("entries").and_then(JsValue::as_array)
    {
        items.to_vec()
    } else if let Some(items) = har.as_array() {
        items.to_vec()
    } else {
        Vec::new()
    };
    let pages = crate::commands::debug::util::array_of(log.get("pages"));
    let normalized: Vec<JsValue> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| normalize_har_entry(entry, index, max_payload, now))
        .collect();
    let normalized_pages: Vec<JsValue> = pages
        .iter()
        .enumerate()
        .map(|(index, page)| {
            object(vec![
                (
                    "id",
                    s(match page.get("id").filter(|value| value.truthy()) {
                        Some(value) => js_string(value),
                        None => format!("page_{}", index + 1),
                    }),
                ),
                ("title", s(string_or(page.get("title"), ""))),
                (
                    "startedDateTime",
                    iso_time(page.get("startedDateTime"), Some(now)),
                ),
                (
                    "pageTimings",
                    match page
                        .get("pageTimings")
                        .filter(|value| is_object(Some(value)))
                    {
                        Some(value) => value.clone(),
                        None => JsValue::object(Vec::<(String, JsValue)>::new()),
                    },
                ),
            ])
        })
        .collect();
    let creator = log.get("creator");
    let creator_name = string_or(creator.and_then(|value| value.get("name")), "BridgeDeck");
    let creator_version = string_or(creator.and_then(|value| value.get("version")), "0.3.1");
    object(vec![(
        "log",
        object(vec![
            ("version", s(HAR_VERSION)),
            (
                "creator",
                object(vec![
                    ("name", s(creator_name)),
                    ("version", s(creator_version)),
                ]),
            ),
            ("pages", JsValue::Array(normalized_pages)),
            ("entries", JsValue::Array(normalized)),
            ("_normalized", JsValue::Bool(true)),
        ]),
    )])
}

// ---------------------------------------------------------------------------
// HAR -> archive
// ---------------------------------------------------------------------------

/// `correlateHarEntries(entries, {timeWindowMs})`.
pub fn correlate_har_entries(entries: &[JsValue], time_window_ms: f64) -> JsValue {
    let window = time_window_ms.max(0.0);
    struct Item {
        position: usize,
        entry: JsValue,
        started: Option<f64>,
    }
    let key_of = |entry: &JsValue| -> String {
        let method = entry
            .get("request")
            .and_then(|value| value.get("method"))
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_else(|| "GET".to_string())
            .to_ascii_uppercase();
        let url = entry
            .get("request")
            .and_then(|value| value.get("url"))
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_default();
        format!("{method} {url}")
    };
    let mut sorted: Vec<Item> = entries
        .iter()
        .enumerate()
        .map(|(position, entry)| Item {
            position,
            entry: entry.clone(),
            started: parse_time(entry.get("_startedAt"))
                .or_else(|| parse_time(entry.get("startedAt")))
                .or_else(|| parse_time(entry.get("startedDateTime"))),
        })
        .collect();
    sorted.sort_by(|a, b| match (a.started, b.started) {
        (None, None) => a.position.cmp(&b.position),
        (None, _) => std::cmp::Ordering::Greater,
        (_, None) => std::cmp::Ordering::Less,
        (Some(left), Some(right)) => left
            .partial_cmp(&right)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.position.cmp(&b.position)),
    });
    struct Group {
        id: String,
        key: String,
        items: Vec<Item>,
    }
    let mut buckets: Vec<(String, Vec<Group>)> = Vec::new();
    let mut group_seq = 0usize;
    let mut assignments: std::collections::HashMap<usize, JsValue> =
        std::collections::HashMap::new();
    for item in sorted {
        let key = key_of(&item.entry);
        // Drop the entry copy from the sort item; the group only needs the
        // position and start time for the neighbour/elapsed calculations.
        let bucket_index = buckets
            .iter()
            .position(|(bucket_key, _)| *bucket_key == key);
        let mut use_existing = false;
        if let Some(bucket_index) = bucket_index {
            let groups = &buckets[bucket_index].1;
            if let Some(last) = groups.last() {
                if let (Some(current), Some(previous)) = (
                    item.started,
                    last.items.last().and_then(|entry| entry.started),
                ) {
                    let delta = current - previous;
                    use_existing = delta >= 0.0 && delta <= window;
                }
            }
        }
        let (group_id, index_in_group, previous_started) = if use_existing {
            let bucket_index = bucket_index.unwrap_or(0);
            let groups = &buckets[bucket_index].1;
            let group = groups.last().expect("group exists");
            (
                group.id.clone(),
                group.items.len(),
                group.items.last().and_then(|entry| entry.started),
            )
        } else {
            group_seq += 1;
            (format!("grp-{group_seq}"), 0usize, None)
        };
        let delta = match (item.started, previous_started) {
            (Some(current), Some(previous)) => JsValue::Number(current - previous),
            _ => JsValue::Null,
        };
        let matched_by = if item.entry.get("_requestId").is_some_and(JsValue::truthy)
            || item
                .entry
                .get("request")
                .and_then(|value| value.get("_requestId"))
                .is_some_and(JsValue::truthy)
        {
            "request-id"
        } else {
            "method-url-time"
        };
        let info = object(vec![
            ("id", s(group_id.clone())),
            ("key", s(key.clone())),
            ("indexInGroup", JsValue::Number(index_in_group as f64)),
            ("matchedBy", s(matched_by)),
            ("neighbors", JsValue::Number(index_in_group as f64)),
            ("deltaMs", delta),
        ]);
        let mut merged_info = match item
            .entry
            .get("_correlation")
            .filter(|value| is_object(Some(value)))
        {
            Some(existing) => {
                let mut merged = existing.clone();
                for (field, value) in js_entries(&info) {
                    merged.insert(field, value);
                }
                merged
            }
            None => info,
        };
        assignments.insert(item.position, merged_info.clone());
        let _ = &mut merged_info;
        let group_key = key.clone();
        let group_item = Item {
            position: item.position,
            entry: item.entry,
            started: item.started,
        };
        if let Some((_, groups)) = buckets
            .iter_mut()
            .find(|(bucket_key, _)| *bucket_key == group_key)
        {
            if use_existing {
                groups
                    .last_mut()
                    .expect("group exists")
                    .items
                    .push(group_item);
            } else {
                groups.push(Group {
                    id: group_id,
                    key: group_key,
                    items: vec![group_item],
                });
            }
        } else {
            buckets.push((
                group_key.clone(),
                vec![Group {
                    id: group_id,
                    key: group_key,
                    items: vec![group_item],
                }],
            ));
        }
    }
    let out: Vec<JsValue> = entries
        .iter()
        .enumerate()
        .map(|(position, entry)| {
            let Some(info) = assignments.get(&position) else {
                return entry.clone();
            };
            let mut merged = entry.clone();
            let correlation = match merged
                .get("_correlation")
                .filter(|value| is_object(Some(value)))
                .cloned()
            {
                Some(existing) => {
                    let mut out = existing;
                    for (field, value) in js_entries(info) {
                        out.insert(field, value);
                    }
                    out
                }
                None => info.clone(),
            };
            merged.insert("_correlation", correlation);
            merged
        })
        .collect();
    let group_list: Vec<JsValue> = buckets
        .iter()
        .flat_map(|(_, groups)| groups.iter())
        .map(|group| {
            let positions: Vec<JsValue> = group
                .items
                .iter()
                .map(|item| JsValue::Number(item.position as f64))
                .collect();
            object(vec![
                ("id", s(group.id.clone())),
                ("key", s(group.key.clone())),
                ("count", JsValue::Number(group.items.len() as f64)),
                ("positions", JsValue::Array(positions)),
            ])
        })
        .collect();
    let correlated = group_list
        .iter()
        .filter(|group| count(group.get("count")) > 1.0)
        .count();
    object(vec![
        ("entries", JsValue::Array(out.clone())),
        ("groups", JsValue::Array(group_list)),
        ("correlated", JsValue::Number(correlated as f64)),
        ("requests", JsValue::Number(out.len() as f64)),
    ])
}

/// `harByteTotal(har)`.
fn har_byte_total(har: &JsValue) -> f64 {
    let entries = crate::commands::debug::util::array_of(
        har.get("log").and_then(|value| value.get("entries")),
    );
    entries
        .iter()
        .map(|entry| {
            finite(entry.get("_transferSize"))
                .or_else(|| {
                    finite(
                        entry
                            .get("response")
                            .and_then(|value| value.get("_transferSize")),
                    )
                })
                .unwrap_or(0.0)
        })
        .sum()
}

/// `importHar(har, {id, session, now})` for a single HAR source.
pub fn import_har(har: &JsValue, id: &str, session: &str, now: f64) -> JsValue {
    let normalized = normalize_har(har, now, DEFAULT_WS_PAYLOAD_LIMIT);
    let normalized_entries = crate::commands::debug::util::array_of(
        normalized.get("log").and_then(|value| value.get("entries")),
    );
    let correlation = correlate_har_entries(&normalized_entries, DEFAULT_TIME_WINDOW_MS);
    let correlated_entries = crate::commands::debug::util::array_of(correlation.get("entries"));
    let pages = crate::commands::debug::util::array_of(
        normalized.get("log").and_then(|value| value.get("pages")),
    );
    let page = pages.first().cloned().unwrap_or(JsValue::Null);
    let requests: Vec<JsValue> = correlated_entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let request = entry
                .get("request")
                .filter(|value| is_object(Some(value)))
                .cloned()
                .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
            let response = entry
                .get("response")
                .filter(|value| is_object(Some(value)))
                .cloned()
                .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
            let socket = socket_of(entry);
            let request_headers = headers_to_object(request.get("headers"));
            let response_headers = headers_to_object(response.get("headers"));
            let status = response
                .get("status")
                .filter(|value| !value.is_nullish())
                .map(|value| js_number(value));
            let started_at = parse_time(entry.get("_startedAt"))
                .or_else(|| parse_time(entry.get("startedDateTime")));
            let duration_ms = match entry.get("timings").and_then(|value| value.get("totalMs")) {
                Some(value) if finite(Some(value)).is_some() => {
                    Some(js_round(finite(Some(value)).unwrap()))
                }
                _ => match finite(entry.get("time")) {
                    Some(value) => Some(js_round(value)),
                    None => None,
                },
            };
            let request_id = entry
                .get("_requestId")
                .filter(|value| value.truthy())
                .cloned();
            let generated = request_id.is_none();
            let request_id_out = match &request_id {
                Some(value) => value.clone(),
                None => s(format!("har-{}", index + 2)),
            };
            let finished_at = finite(entry.get("_finishedAt"));
            let entry_error = entry.get("_error").filter(|value| value.truthy());
            let response_content = response.get("content");
            let post_text = request
                .get("postData")
                .and_then(|value| value.get("text"))
                .filter(|value| matches!(value, JsValue::String(_)))
                .cloned()
                .unwrap_or(JsValue::Null);
            let response_text = response_content
                .and_then(|value| value.get("text"))
                .filter(|value| matches!(value, JsValue::String(_)))
                .cloned()
                .unwrap_or(JsValue::Null);
            let base64 = matches!(
                response_content.and_then(|value| value.get("encoding")),
                Some(JsValue::String(encoding)) if encoding == "base64"
            );
            let ws_messages = match &socket {
                Some(socket) => crate::commands::debug::util::array_of(socket.get("frames")),
                None => Vec::new(),
            };
            object(vec![
                ("id", JsValue::Number((index + 1) as f64)),
                ("requestId", request_id_out),
                ("generatedRequestId", JsValue::Bool(generated)),
                (
                    "method",
                    s(string_or(request.get("method"), "").to_ascii_uppercase()),
                ),
                ("url", s(string_or(request.get("url"), ""))),
                (
                    "status",
                    match status {
                        Some(value) if value.is_finite() && value > 0.0 => JsValue::Number(value),
                        _ => JsValue::Null,
                    },
                ),
                (
                    "type",
                    s(to_cdp_type(&string_or(entry.get("_resourceType"), ""))),
                ),
                ("resourceType", s(string_or(entry.get("_resourceType"), ""))),
                (
                    "mime",
                    s(string_or(
                        response_content.and_then(|value| value.get("mimeType")),
                        "",
                    )),
                ),
                (
                    "startedAt",
                    started_at.map(JsValue::Number).unwrap_or(JsValue::Null),
                ),
                (
                    "durationMs",
                    duration_ms.map(JsValue::Number).unwrap_or(JsValue::Null),
                ),
                (
                    "finishedAt",
                    finished_at.map(JsValue::Number).unwrap_or(JsValue::Null),
                ),
                ("commandId", JsValue::Null),
                (
                    "error",
                    entry_error
                        .map(|value| s(js_string(value)))
                        .unwrap_or(JsValue::Null),
                ),
                (
                    "requestBytes",
                    JsValue::Number(num_or_zero(request.get("bodySize"))),
                ),
                (
                    "responseBytes",
                    JsValue::Number(num_or_zero(response.get("bodySize"))),
                ),
                (
                    "transferSize",
                    JsValue::Number(num_or_zero(entry.get("_transferSize"))),
                ),
                ("requestHeaders", request_headers),
                ("responseHeaders", response_headers),
                ("postData", post_text),
                ("responseBody", response_text),
                ("responseBase64", JsValue::Bool(base64)),
                (
                    "timings",
                    match entry.get("timings").filter(|value| value.truthy()) {
                        Some(value) => value.clone(),
                        None => JsValue::Null,
                    },
                ),
                (
                    "frameId",
                    entry
                        .get("_frameId")
                        .filter(|value| value.truthy())
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                (
                    "framePath",
                    entry
                        .get("_framePath")
                        .filter(|value| value.truthy())
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                (
                    "fromCache",
                    JsValue::Bool(matches!(entry.get("_fromCache"), Some(JsValue::Bool(true)))),
                ),
                (
                    "serverIPAddress",
                    entry
                        .get("_serverIPAddress")
                        .filter(|value| value.truthy())
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                (
                    "protocol",
                    entry
                        .get("_protocol")
                        .filter(|value| value.truthy())
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                ("webSocket", socket.unwrap_or(JsValue::Null)),
                ("webSocketMessages", JsValue::Array(ws_messages)),
                (
                    "correlation",
                    entry
                        .get("_correlation")
                        .filter(|value| value.truthy())
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                ("source", s("har")),
            ])
        })
        .collect();
    let socket_count = requests
        .iter()
        .filter(|request| request.get("webSocket").is_some_and(|value| value.truthy()))
        .count();
    let frame_count: usize = requests
        .iter()
        .map(|request| {
            request
                .get("webSocketMessages")
                .and_then(JsValue::as_array)
                .map(|items| items.len())
                .unwrap_or(0)
        })
        .sum();
    let validation = validate_har_deep(
        &object(vec![("log", {
            let mut log = normalized
                .get("log")
                .cloned()
                .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
            log.insert("entries", JsValue::Array(correlated_entries.clone()));
            log
        })]),
        None,
    );
    let validation_ok = validation
        .get("ok")
        .is_some_and(|value| matches!(value, JsValue::Bool(true)));
    let validation_counts = validation
        .get("counts")
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let validation_errors = count(validation_counts.get("errors"));
    let validation_warnings = count(validation_counts.get("warnings"));
    let slow_count = requests
        .iter()
        .filter(|request| {
            let duration = match request.get("durationMs") {
                Some(JsValue::Number(value)) => *value,
                _ => 0.0,
            };
            duration >= 1000.0
        })
        .count();
    let streaming_count = requests
        .iter()
        .filter(|request| !matches!(request.get("finishedAt"), Some(JsValue::Number(_))))
        .count();
    let generated_count = requests
        .iter()
        .filter(|request| matches!(request.get("generatedRequestId"), Some(JsValue::Bool(true))))
        .count();
    let page_title = page.get("title").map(js_string).unwrap_or_default();
    let correlation_groups = crate::commands::debug::util::array_of(correlation.get("groups"));
    let creator = normalized
        .get("log")
        .and_then(|value| value.get("creator"))
        .cloned()
        .unwrap_or(JsValue::Null);
    let normalized_log = normalized
        .get("log")
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let archive_id = if id.is_empty() {
        format!("har-{}", format_number(now))
    } else {
        id.to_string()
    };
    object(vec![
        ("version", JsValue::Number(1.0)),
        ("id", s(archive_id)),
        ("session", s(session)),
        ("createdAt", s(super::util::iso_from_ms(now))),
        ("source", s("har")),
        (
            "page",
            object(vec![
                ("url", s(page_title.clone())),
                ("title", s(page_title)),
            ]),
        ),
        ("requests", JsValue::Array(requests.clone())),
        ("console", JsValue::Array(Vec::new())),
        ("performance", JsValue::Null),
        (
            "summary",
            object(vec![
                ("requests", JsValue::Number(requests.len() as f64)),
                ("console", JsValue::Number(0.0)),
                ("commands", JsValue::Number(0.0)),
                ("bytes", JsValue::Number(har_byte_total(&normalized))),
                ("webSockets", JsValue::Number(socket_count as f64)),
                ("webSocketFrames", JsValue::Number(frame_count as f64)),
                (
                    "correlatedGroups",
                    JsValue::Number(count(correlation.get("correlated"))),
                ),
                (
                    "generatedRequestIds",
                    JsValue::Number(generated_count as f64),
                ),
                (
                    "wsMatchedBy",
                    object(vec![
                        ("matched", JsValue::Number(0.0)),
                        ("unmatched", JsValue::Number(0.0)),
                        ("byRequestId", JsValue::Number(0.0)),
                        ("byUrlTime", JsValue::Number(0.0)),
                    ]),
                ),
                ("slowRequests", JsValue::Number(slow_count as f64)),
                ("streamingRequests", JsValue::Number(streaming_count as f64)),
                ("validationErrors", JsValue::Number(validation_errors)),
                ("validationWarnings", JsValue::Number(validation_warnings)),
            ]),
        ),
        (
            "_har",
            object(vec![
                ("normalized", JsValue::Bool(true)),
                (
                    "pages",
                    JsValue::Number(
                        normalized_log
                            .get("pages")
                            .and_then(JsValue::as_array)
                            .map(|items| items.len())
                            .unwrap_or(0) as f64,
                    ),
                ),
                ("creator", creator),
                ("correlationGroups", JsValue::Array(correlation_groups)),
                (
                    "validation",
                    object(vec![
                        ("ok", JsValue::Bool(validation_ok)),
                        ("counts", validation_counts),
                        (
                            "truncated",
                            validation
                                .get("truncated")
                                .cloned()
                                .unwrap_or(JsValue::Bool(false)),
                        ),
                        (
                            "explain",
                            JsValue::Array(explain_har_issues(&validation, 20)),
                        ),
                    ]),
                ),
            ]),
        ),
    ])
}

fn socket_of(entry: &JsValue) -> Option<JsValue> {
    let connection = entry.get("_webSocketConnection")?;
    if connection.is_nullish() {
        return None;
    }
    let frames = crate::commands::debug::util::array_of(entry.get("_webSocketMessages"));
    Some(object(vec![
        ("id", connection.get("id").cloned().unwrap_or(JsValue::Null)),
        (
            "url",
            connection.get("url").cloned().unwrap_or_else(|| s("")),
        ),
        (
            "closed",
            JsValue::Bool(matches!(
                connection.get("closed"),
                Some(JsValue::Bool(true))
            )),
        ),
        (
            "error",
            connection
                .get("error")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "frameCount",
            connection
                .get("frameCount")
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        (
            "truncated",
            JsValue::Bool(matches!(
                connection.get("truncated"),
                Some(JsValue::Bool(true))
            )),
        ),
        ("frames", JsValue::Array(frames.clone())),
        ("messages", JsValue::Array(frames)),
    ]))
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

struct Issue {
    path: String,
    code: String,
    message: String,
    severity: &'static str,
}

impl Issue {
    fn to_value(&self) -> JsValue {
        object(vec![
            ("path", s(self.path.clone())),
            ("code", s(self.code.clone())),
            ("message", s(self.message.clone())),
            ("severity", s(self.severity)),
        ])
    }
}

fn base_validate(har: &JsValue) -> Vec<Issue> {
    let mut issues: Vec<Issue> = Vec::new();
    let add = |issues: &mut Vec<Issue>, path: &str, code: &str, message: String| {
        issues.push(Issue {
            path: path.to_string(),
            code: code.to_string(),
            message,
            severity: "error",
        });
    };
    let Some(log) = har.get("log").filter(|value| is_object(Some(value))) else {
        add(
            &mut issues,
            "log",
            "missing-log",
            "缺少 log 对象".to_string(),
        );
        return issues;
    };
    if text_or(log.get("version"), "") != HAR_VERSION {
        add(
            &mut issues,
            "log.version",
            "bad-version",
            format!(
                "version 必须是 1.2，实际 {}",
                text_or(log.get("version"), "")
            ),
        );
    }
    let Some(entries) = log.get("entries").and_then(JsValue::as_array) else {
        add(
            &mut issues,
            "log.entries",
            "bad-entries",
            "entries 必须是数组".to_string(),
        );
        return issues;
    };
    for (index, entry) in entries.iter().enumerate() {
        let path = format!("log.entries[{index}]");
        if !is_object(Some(entry)) {
            add(
                &mut issues,
                &path,
                "bad-entry",
                "entry 不是对象".to_string(),
            );
            continue;
        }
        let started = entry
            .get("startedDateTime")
            .map(js_string)
            .and_then(|text| parse_time(Some(&JsValue::String(text))));
        if started.is_none() {
            add(
                &mut issues,
                &format!("{path}.startedDateTime"),
                "bad-time",
                "startedDateTime 无法解析".to_string(),
            );
        }
        match entry.get("request") {
            Some(request) if is_object(Some(request)) => {
                if !request.get("url").is_some_and(JsValue::truthy) {
                    add(
                        &mut issues,
                        &format!("{path}.request.url"),
                        "missing-url",
                        "缺少 request.url".to_string(),
                    );
                }
                if !request.get("method").is_some_and(JsValue::truthy) {
                    add(
                        &mut issues,
                        &format!("{path}.request.method"),
                        "missing-method",
                        "缺少 request.method".to_string(),
                    );
                }
            }
            _ => add(
                &mut issues,
                &format!("{path}.request"),
                "missing-request",
                "缺少 request".to_string(),
            ),
        }
        match entry.get("response") {
            Some(response) if is_object(Some(response)) => {
                if let Some(status) = response.get("status").filter(|value| !value.is_nullish()) {
                    let number = js_number(status);
                    if !number.is_finite()
                        || number.fract() != 0.0
                        || !(0.0..=999.0).contains(&number)
                    {
                        add(
                            &mut issues,
                            &format!("{path}.response.status"),
                            "bad-status",
                            "status 必须是 0..999 的整数".to_string(),
                        );
                    }
                }
            }
            _ => add(
                &mut issues,
                &format!("{path}.response"),
                "missing-response",
                "缺少 response".to_string(),
            ),
        }
        if let Some(timings) = entry.get("timings").filter(|value| is_object(Some(value))) {
            for key in ["blocked", "dns", "connect", "send", "wait", "receive"] {
                let Some(value) = timings.get(key).filter(|value| !value.is_nullish()) else {
                    continue;
                };
                let number = js_number(value);
                if !number.is_finite() || number < -1.0 {
                    add(
                        &mut issues,
                        &format!("{path}.timings.{key}"),
                        "bad-timing",
                        "timing 必须 >= -1".to_string(),
                    );
                }
            }
        }
        if let Some(messages) = entry.get("_webSocketMessages") {
            if !messages.is_array() {
                add(
                    &mut issues,
                    &format!("{path}._webSocketMessages"),
                    "bad-ws",
                    "_webSocketMessages 必须是数组".to_string(),
                );
            }
        }
    }
    issues
}

fn check_headers(issues: &mut Vec<Issue>, path: &str, headers: Option<&JsValue>) {
    let Some(headers) = headers.filter(|value| !value.is_nullish()) else {
        return;
    };
    let Some(items) = headers.as_array() else {
        issues.push(Issue {
            path: path.to_string(),
            code: "bad-headers".to_string(),
            message: "headers 必须是 [{name,value}] 数组".to_string(),
            severity: "error",
        });
        return;
    };
    for (index, header) in items.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        if !is_object(Some(header)) {
            issues.push(Issue {
                path: item_path,
                code: "bad-header".to_string(),
                message: "header 不是对象".to_string(),
                severity: "error",
            });
            continue;
        }
        if !header.get("name").is_some_and(JsValue::truthy) {
            issues.push(Issue {
                path: format!("{item_path}.name"),
                code: "missing-header-name".to_string(),
                message: "header 缺少 name".to_string(),
                severity: "warning",
            });
        }
        if let Some(value) = header.get("value").filter(|value| !value.is_nullish()) {
            if !matches!(value, JsValue::String(_) | JsValue::Utf16(_)) {
                issues.push(Issue {
                    path: format!("{item_path}.value"),
                    code: "bad-header-value".to_string(),
                    message: "header.value 应该是字符串".to_string(),
                    severity: "warning",
                });
            }
        }
    }
}

fn sum_timing_fields(timings: &JsValue) -> f64 {
    let mut total = 0.0;
    for key in ["blocked", "dns", "connect", "send", "wait", "receive"] {
        if let Some(value) = finite(timings.get(key)) {
            if value > 0.0 {
                total += value;
            }
        }
    }
    total
}

/// `validateHarDeep(har, {maxIssues})` → `{ok, issues, counts, entries, pages, truncated}`.
pub fn validate_har_deep(har: &JsValue, max_issues: Option<f64>) -> JsValue {
    let max = max_issues
        .filter(|value| value.is_finite())
        .map(|value| value.floor().max(1.0) as usize)
        .unwrap_or(DEFAULT_MAX_VALIDATION_ISSUES as usize);
    let mut issues: Vec<Issue> = Vec::new();
    let mut omitted = 0usize;
    let mut push_issue = |issues: &mut Vec<Issue>, item: Issue| {
        if issues.len() >= max {
            omitted += 1;
            return;
        }
        issues.push(item);
    };
    for item in base_validate(har) {
        push_issue(&mut issues, item);
    }
    let Some(log) = har.get("log").filter(|value| is_object(Some(value))) else {
        return validation_result(issues, 0, 0, false);
    };
    let entries = crate::commands::debug::util::array_of(log.get("entries"));
    let pages = crate::commands::debug::util::array_of(log.get("pages"));
    if let Some(value) = log.get("pages") {
        if !value.is_array() {
            push_issue(
                &mut issues,
                Issue {
                    path: "log.pages".to_string(),
                    code: "bad-pages".to_string(),
                    message: "pages 必须是数组".to_string(),
                    severity: "error",
                },
            );
        }
    }
    let mut page_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (index, page) in pages.iter().enumerate() {
        let path = format!("log.pages[{index}]");
        if !is_object(Some(page)) {
            push_issue(
                &mut issues,
                Issue {
                    path,
                    code: "bad-page".to_string(),
                    message: "page 不是对象".to_string(),
                    severity: "error",
                },
            );
            continue;
        }
        match page.get("id").filter(|value| !value.is_nullish()) {
            Some(value) if !js_string(value).is_empty() => {
                let id = js_string(value);
                if !page_ids.insert(id.clone()) {
                    push_issue(
                        &mut issues,
                        Issue {
                            path: format!("{path}.id"),
                            code: "duplicate-page-id".to_string(),
                            message: format!("page id 重复：{id}"),
                            severity: "error",
                        },
                    );
                }
            }
            _ => push_issue(
                &mut issues,
                Issue {
                    path: format!("{path}.id"),
                    code: "missing-page-id".to_string(),
                    message: "page 缺少 id".to_string(),
                    severity: "error",
                },
            ),
        }
        if parse_time(page.get("startedDateTime")).is_none() {
            push_issue(
                &mut issues,
                Issue {
                    path: format!("{path}.startedDateTime"),
                    code: "bad-page-time".to_string(),
                    message: "page.startedDateTime 无法解析".to_string(),
                    severity: "error",
                },
            );
        }
        if let Some(timings) = page.get("pageTimings").filter(|value| !value.is_nullish()) {
            if !is_object(Some(timings)) {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}.pageTimings"),
                        code: "bad-page-timings".to_string(),
                        message: "pageTimings 必须是对象".to_string(),
                        severity: "error",
                    },
                );
            } else {
                for (key, value) in js_entries(timings) {
                    if value.is_nullish() {
                        continue;
                    }
                    if key == "onContentLoad" || key == "onLoad" {
                        let number = finite(Some(&value));
                        if number.is_none() || number.unwrap_or(0.0) < -1.0 {
                            push_issue(
                                &mut issues,
                                Issue {
                                    path: format!("{path}.pageTimings.{key}"),
                                    code: "bad-page-timing".to_string(),
                                    message: format!("{key} 必须 >= -1"),
                                    severity: "error",
                                },
                            );
                        }
                    } else if key != "_startedAt" && key != "_finishedAt" {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{path}.pageTimings.{key}"),
                                code: "unknown-page-timing".to_string(),
                                message: format!("未知 pageTimings 字段：{key}"),
                                severity: "info",
                            },
                        );
                    }
                }
            }
        }
    }
    let mut request_ids: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let path = format!("log.entries[{index}]");
        if !is_object(Some(entry)) {
            continue;
        }
        let request = entry.get("request").filter(|value| is_object(Some(value)));
        let response = entry.get("response").filter(|value| is_object(Some(value)));
        if let Some(request) = request {
            check_headers(
                &mut issues,
                &format!("{path}.request.headers"),
                request.get("headers"),
            );
            if let Some(url) = request.get("url").filter(|value| value.truthy()) {
                let text = js_string(url);
                if !text.is_empty() && !is_absolute_url(&text) {
                    let truncated: String = text.chars().take(80).collect();
                    push_issue(
                        &mut issues,
                        Issue {
                            path: format!("{path}.request.url"),
                            code: "relative-url".to_string(),
                            message: format!("HAR 要求绝对 URL，实际：{truncated}"),
                            severity: "warning",
                        },
                    );
                }
            }
            for key in ["headersSize", "bodySize"] {
                if let Some(value) = finite(request.get(key)) {
                    if value < -1.0 {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{path}.request.{key}"),
                                code: "bad-size".to_string(),
                                message: format!("{key} 必须 >= -1"),
                                severity: "error",
                            },
                        );
                    }
                }
            }
            if let Some(post_data) = request.get("postData").filter(|value| !value.is_nullish()) {
                if !is_object(Some(post_data)) {
                    push_issue(
                        &mut issues,
                        Issue {
                            path: format!("{path}.request.postData"),
                            code: "bad-post-data".to_string(),
                            message: "postData 必须是对象".to_string(),
                            severity: "warning",
                        },
                    );
                }
            }
        }
        if let Some(response) = response {
            check_headers(
                &mut issues,
                &format!("{path}.response.headers"),
                response.get("headers"),
            );
            for key in ["headersSize", "bodySize"] {
                if let Some(value) = finite(response.get(key)) {
                    if value < -1.0 {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{path}.response.{key}"),
                                code: "bad-size".to_string(),
                                message: format!("{key} 必须 >= -1"),
                                severity: "error",
                            },
                        );
                    }
                }
            }
            let content = response.get("content");
            let content_object = content.filter(|value| is_object(Some(value)));
            if content.is_some() && content_object.is_none() {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}.response.content"),
                        code: "bad-content".to_string(),
                        message: "content 必须是对象".to_string(),
                        severity: "error",
                    },
                );
            }
            if let Some(content) = content_object {
                if let Some(size) = content.get("size").filter(|value| !value.is_nullish()) {
                    let number = finite(Some(size));
                    if number.is_none() || number.unwrap_or(0.0) < 0.0 {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{path}.response.content.size"),
                                code: "bad-content-size".to_string(),
                                message: "content.size 必须 >= 0".to_string(),
                                severity: "error",
                            },
                        );
                    }
                }
                if let Some(encoding) = content.get("encoding").filter(|value| !value.is_nullish())
                {
                    if text_or(Some(encoding), "") != "base64" {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{path}.response.content.encoding"),
                                code: "bad-encoding".to_string(),
                                message: "content.encoding 只支持 'base64'".to_string(),
                                severity: "warning",
                            },
                        );
                    }
                }
                if text_or(content.get("encoding"), "") == "base64" {
                    if let Some(JsValue::String(text)) = content.get("text") {
                        if !text.is_empty() {
                            let compact: String =
                                text.chars().filter(|c| !c.is_whitespace()).collect();
                            let head: String = compact.chars().take(64).collect();
                            if compact.contains('%')
                                && !head.chars().all(|c| {
                                    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')
                                })
                            {
                                push_issue(
                                    &mut issues,
                                    Issue {
                                        path: format!("{path}.response.content.text"),
                                        code: "bad-base64".to_string(),
                                        message: "base64 正文包含非法字符".to_string(),
                                        severity: "warning",
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
        if let Some(cache) = entry.get("cache") {
            if !is_object(Some(cache)) {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}.cache"),
                        code: "bad-cache".to_string(),
                        message: "cache 必须是对象".to_string(),
                        severity: "error",
                    },
                );
            } else {
                for key in ["beforeRequest", "afterRequest"] {
                    if let Some(value) = cache.get(key).filter(|value| !value.is_nullish()) {
                        if !is_object(Some(value)) {
                            push_issue(
                                &mut issues,
                                Issue {
                                    path: format!("{path}.cache.{key}"),
                                    code: "bad-cache-entry".to_string(),
                                    message: format!("{key} 必须是对象或 null"),
                                    severity: "warning",
                                },
                            );
                        }
                    }
                }
            }
        }
        let timings = entry.get("timings").filter(|value| is_object(Some(value)));
        if let Some(timings) = timings {
            for key in [
                "blocked", "dns", "connect", "ssl", "send", "wait", "receive",
            ] {
                let Some(value) = timings.get(key).filter(|value| !value.is_nullish()) else {
                    continue;
                };
                let number = finite(Some(value));
                if number.is_none() || number.unwrap_or(0.0) < -1.0 {
                    push_issue(
                        &mut issues,
                        Issue {
                            path: format!("{path}.timings.{key}"),
                            code: "bad-timing".to_string(),
                            message: "timing 必须 >= -1".to_string(),
                            severity: "error",
                        },
                    );
                }
            }
            let time = finite(entry.get("time"));
            let sum = sum_timing_fields(timings);
            let reconciled = finite(timings.get("_breakdownSumMs"));
            let comparable = reconciled.unwrap_or(sum);
            if let Some(time) = time {
                if comparable > 0.0 && (comparable - time).abs() > 1.0 {
                    push_issue(
                        &mut issues,
                        Issue {
                            path: format!("{path}.timings"),
                            code: "timings-sum-mismatch".to_string(),
                            message: format!(
                                "分项合计 {}ms 与 entry.time {}ms 不一致",
                                format_number(round(comparable, 2)),
                                format_number(round(time, 2))
                            ),
                            severity: "warning",
                        },
                    );
                }
            }
            if matches!(timings.get("_reconciled"), Some(JsValue::Bool(false))) {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}.timings._reconciled"),
                        code: "timings-not-reconciled".to_string(),
                        message: "分项派生与总时长未对账".to_string(),
                        severity: "info",
                    },
                );
            }
        }
        let started_at = finite(entry.get("_startedAt"));
        let finished_at = finite(entry.get("_finishedAt"));
        let time = finite(entry.get("time"));
        if let (Some(started), Some(finished)) = (started_at, finished_at) {
            if finished < started {
                push_issue(
                    &mut issues,
                    Issue {
                        path: path.clone(),
                        code: "finished-before-start".to_string(),
                        message: "_finishedAt 早于 _startedAt".to_string(),
                        severity: "error",
                    },
                );
            } else if let Some(time) = time {
                if ((finished - started) - time).abs() > 2.0 {
                    push_issue(
                        &mut issues,
                        Issue {
                            path: path.clone(),
                            code: "duration-mismatch".to_string(),
                            message: format!(
                                "_finishedAt-_startedAt={}ms 与 time={}ms 不一致",
                                format_number(round(finished - started, 1)),
                                format_number(round(time, 1))
                            ),
                            severity: "warning",
                        },
                    );
                }
            }
        }
        if let (Some(declared), Some(started)) =
            (parse_time(entry.get("startedDateTime")), started_at)
        {
            if (declared - started).abs() > 1000.0 {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}.startedDateTime"),
                        code: "started-at-mismatch".to_string(),
                        message: format!(
                            "startedDateTime 与 _startedAt 相差 {}ms",
                            format_number(js_round((declared - started).abs()))
                        ),
                        severity: "warning",
                    },
                );
            }
        }
        let request_id = entry
            .get("_requestId")
            .filter(|value| !value.is_nullish())
            .map(js_string);
        if let Some(request_id) = request_id {
            if !request_id.is_empty() {
                if let Some((_, positions)) =
                    request_ids.iter_mut().find(|(id, _)| *id == request_id)
                {
                    positions.push(index);
                } else {
                    request_ids.push((request_id, vec![index]));
                }
            }
        }
        if let Some(messages) = entry.get("_webSocketMessages") {
            if !messages.is_array() {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}._webSocketMessages"),
                        code: "bad-ws".to_string(),
                        message: "_webSocketMessages 必须是数组".to_string(),
                        severity: "error",
                    },
                );
            } else {
                for (message_index, message) in
                    messages.as_array().unwrap_or(&[]).iter().enumerate()
                {
                    let message_path = format!("{path}._webSocketMessages[{message_index}]");
                    if !is_object(Some(message)) {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: message_path,
                                code: "bad-ws-message".to_string(),
                                message: "WS 消息不是对象".to_string(),
                                severity: "error",
                            },
                        );
                        continue;
                    }
                    let kind = text_or(message.get("type"), "");
                    if !matches!(kind.as_str(), "send" | "receive" | "error") {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{message_path}.type"),
                                code: "bad-ws-type".to_string(),
                                message: "WS type 必须是 send/receive/error".to_string(),
                                severity: "warning",
                            },
                        );
                    }
                    if parse_time(message.get("time")).is_none() {
                        push_issue(
                            &mut issues,
                            Issue {
                                path: format!("{message_path}.time"),
                                code: "bad-ws-time".to_string(),
                                message: "WS 消息 time 无法解析".to_string(),
                                severity: "warning",
                            },
                        );
                    }
                    if let Some(opcode) = message.get("opcode").filter(|value| !value.is_nullish())
                    {
                        let number = js_number(opcode);
                        if !number.is_finite() || number.fract() != 0.0 {
                            push_issue(
                                &mut issues,
                                Issue {
                                    path: format!("{message_path}.opcode"),
                                    code: "bad-ws-opcode".to_string(),
                                    message: "opcode 必须是整数".to_string(),
                                    severity: "warning",
                                },
                            );
                        }
                    }
                    if let Some(data) = message.get("data").filter(|value| !value.is_nullish()) {
                        if !matches!(data, JsValue::String(_) | JsValue::Utf16(_)) {
                            push_issue(
                                &mut issues,
                                Issue {
                                    path: format!("{message_path}.data"),
                                    code: "bad-ws-data".to_string(),
                                    message: "data 必须是字符串".to_string(),
                                    severity: "warning",
                                },
                            );
                        }
                    }
                }
            }
        }
        if let Some(pageref) = entry.get("pageref").filter(|value| value.truthy()) {
            let pageref = js_string(pageref);
            if !page_ids.contains(&pageref) {
                push_issue(
                    &mut issues,
                    Issue {
                        path: format!("{path}.pageref"),
                        code: "bad-pageref".to_string(),
                        message: format!("pageref 指向不存在的 page：{pageref}"),
                        severity: "warning",
                    },
                );
            }
        }
    }
    for (request_id, positions) in &request_ids {
        if positions.len() > 1 {
            let joined = positions
                .iter()
                .map(|position| position.to_string())
                .collect::<Vec<_>>()
                .join(",");
            push_issue(
                &mut issues,
                Issue {
                    path: "log.entries".to_string(),
                    code: "duplicate-request-id".to_string(),
                    message: format!(
                        "requestId {request_id} 出现在 {} 个 entry（下标 {joined}）",
                        positions.len()
                    ),
                    severity: "warning",
                },
            );
        }
    }
    validation_result(issues, entries.len(), pages.len(), omitted > 0)
}

fn validation_result(issues: Vec<Issue>, entries: usize, pages: usize, truncated: bool) -> JsValue {
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut infos = 0usize;
    for issue in &issues {
        match issue.severity {
            "error" => errors += 1,
            "info" => infos += 1,
            _ => warnings += 1,
        }
    }
    let values: Vec<JsValue> = issues.iter().map(Issue::to_value).collect();
    object(vec![
        ("ok", JsValue::Bool(errors == 0)),
        ("issues", JsValue::Array(values)),
        (
            "counts",
            object(vec![
                ("errors", JsValue::Number(errors as f64)),
                ("warnings", JsValue::Number(warnings as f64)),
                ("infos", JsValue::Number(infos as f64)),
            ]),
        ),
        ("entries", JsValue::Number(entries as f64)),
        ("pages", JsValue::Number(pages as f64)),
        ("truncated", JsValue::Bool(truncated)),
    ])
}

fn is_absolute_url(url: &str) -> bool {
    let Some(colon) = url.find(':') else {
        return false;
    };
    let scheme = &url[..colon];
    !scheme.is_empty()
        && scheme
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && scheme.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

/// `explainHarIssues(validation, {limit})`.
pub fn explain_har_issues(validation: &JsValue, limit: usize) -> Vec<JsValue> {
    let issues = crate::commands::debug::util::array_of(validation.get("issues"));
    let max = limit.max(1);
    let mut lines: Vec<JsValue> = issues
        .iter()
        .take(max)
        .map(|item| {
            let prefix = match text_or(item.get("severity"), "").as_str() {
                "error" => "error",
                "info" => "info",
                _ => "warn",
            };
            s(format!(
                "[{prefix}] {}: {}（{}）",
                text_or(item.get("path"), ""),
                text_or(item.get("message"), ""),
                text_or(item.get("code"), "")
            ))
        })
        .collect();
    if issues.len() > max {
        lines.push(s(format!(
            "…其余 {} 条见 _validation.issues",
            issues.len() - max
        )));
    }
    lines
}

// ---------------------------------------------------------------------------
// HAR export (debug har)
// ---------------------------------------------------------------------------

/// Options for `buildHar`.
#[derive(Debug, Default, Clone)]
pub struct HarOptions {
    /// Page URL.
    pub page_url: String,
    /// Page title.
    pub page_title: String,
    /// Creator name (default `BridgeDeck`).
    pub creator_name: Option<String>,
    /// Creator version (default `0.3.1`).
    pub creator_version: Option<String>,
    /// Include response bodies.
    pub include_bodies: Option<bool>,
    /// WebSocket payload limit.
    pub max_web_socket_payload: Option<f64>,
    /// Validate the output and append `log._validation`.
    pub validate: Option<bool>,
    /// Clock for missing `startedAt`.
    pub now: Option<f64>,
}

fn started_at_of(entry: &JsValue, now: f64) -> f64 {
    let value = js_number(entry.get("startedAt").unwrap_or(&JsValue::Undefined));
    if value.is_finite() && value > 0.0 {
        value
    } else {
        now
    }
}

/// `buildHar(details, options)`.
pub fn build_har(details: &[JsValue], options: &HarOptions) -> JsValue {
    let page_url = options.page_url.as_str();
    let page_title = options.page_title.as_str();
    let creator_name = options
        .creator_name
        .clone()
        .unwrap_or_else(|| "BridgeDeck".to_string());
    let creator_version = options
        .creator_version
        .clone()
        .unwrap_or_else(|| "0.3.1".to_string());
    let include_bodies = options.include_bodies.unwrap_or(true);
    let max_payload = options
        .max_web_socket_payload
        .unwrap_or(DEFAULT_WS_PAYLOAD_LIMIT);
    let now = options.now.unwrap_or_else(super::util::now_ms);
    let mut entries: Vec<JsValue> = Vec::new();
    let mut first_at: Option<f64> = None;
    for (index, detail_value) in details.iter().enumerate() {
        let detail = if is_object(Some(detail_value)) {
            detail_value
        } else {
            &JsValue::Undefined
        };
        let entry = detail
            .get("entry")
            .filter(|value| is_object(Some(value)))
            .unwrap_or(detail);
        let started_at = started_at_of(entry, now);
        first_at = Some(match first_at {
            Some(current) => current.min(started_at),
            None => started_at,
        });
        let post_data_source = if detail.get("postData").is_some() {
            detail.get("postData").cloned()
        } else if entry
            .get("postData")
            .is_some_and(|value| is_object(Some(value)))
        {
            entry.get("postData").cloned()
        } else {
            None
        };
        let post_data: JsValue = match post_data_source {
            Some(JsValue::String(text)) => {
                if text.is_empty() {
                    JsValue::Null
                } else {
                    object(vec![
                        (
                            "mimeType",
                            s(string_or(entry.get("mime"), "application/octet-stream")),
                        ),
                        ("text", s(text)),
                    ])
                }
            }
            Some(value) => value,
            None => JsValue::Null,
        };
        let response_body = if include_bodies {
            detail
                .get("responseBody")
                .filter(|value| matches!(value, JsValue::String(_) | JsValue::Utf16(_)))
                .map(js_string)
                .unwrap_or_default()
        } else {
            String::new()
        };
        let response_bytes_raw = entry
            .get("transferSize")
            .filter(|value| !value.is_nullish())
            .or_else(|| entry.get("responseBytes"))
            .map(|value| num_or_zero(Some(value)))
            .unwrap_or(0.0);
        let timing_total = detail
            .get("timings")
            .and_then(|value| value.get("totalMs"))
            .and_then(|value| finite(Some(value)));
        let duration_ms: JsValue = match timing_total {
            Some(value) => JsValue::Number(value),
            None => match finite(entry.get("durationMs")) {
                Some(value) if value > 0.0 => JsValue::Number(value),
                _ => match entry.get("durationMs") {
                    Some(JsValue::Number(value)) if *value == 0.0 => JsValue::Number(0.0),
                    _ => JsValue::Null,
                },
            },
        };
        let finished_at = finite(entry.get("finishedAt"));
        let resource_type = entry
            .get("resourceType")
            .filter(|value| value.truthy())
            .or_else(|| entry.get("type").filter(|value| value.truthy()))
            .cloned()
            .unwrap_or(JsValue::Undefined);
        let frame_id = match entry.get("frameId").filter(|value| !value.is_nullish()) {
            Some(value) => value.clone(),
            None => detail
                .get("frame")
                .and_then(|value| value.get("frameId"))
                .cloned()
                .unwrap_or(JsValue::Undefined),
        };
        let frame_path = match entry.get("framePath").filter(|value| value.truthy()) {
            Some(value) => value.clone(),
            None => detail
                .get("frame")
                .and_then(|value| value.get("path"))
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        };
        let transfer_size = match entry
            .get("transferSize")
            .filter(|value| !value.is_nullish())
        {
            Some(value) => value.clone(),
            None => JsValue::Number(response_bytes_raw),
        };
        let request_headers = to_headers_array(detail.get("requestHeaders"));
        let response_headers = to_headers_array(detail.get("responseHeaders"));
        let request_body_size = match post_data.get("text") {
            Some(JsValue::String(text)) => utf8_len(text) as f64,
            _ => num_or_zero(entry.get("requestBytes")),
        };
        let mut request = object(vec![
            ("method", s(string_or(entry.get("method"), "GET"))),
            ("url", s(string_or(entry.get("url"), ""))),
            (
                "httpVersion",
                s(if text_or(entry.get("protocol"), "") == "h2" {
                    "HTTP/2"
                } else {
                    "HTTP/1.1"
                }),
            ),
            ("headers", JsValue::Array(request_headers)),
            ("bodySize", JsValue::Number(request_body_size)),
        ]);
        if let Some(JsValue::String(text)) = post_data.get("text") {
            let mime = string_or(
                post_data.get("mimeType"),
                &string_or(entry.get("mime"), "application/octet-stream"),
            );
            request.insert(
                "postData",
                object(vec![("mimeType", s(mime)), ("text", s(text.clone()))]),
            );
        }
        let content_size_raw = entry
            .get("responseBodySize")
            .filter(|value| !value.is_nullish())
            .or_else(|| entry.get("responseBytes"))
            .map(|value| num_or_zero(Some(value)));
        let content_size = match content_size_raw {
            Some(value) if value != 0.0 => value,
            // `responseBody.length`: UTF-16 code units.
            _ => response_body.encode_utf16().count() as f64,
        };
        let mut content = object(vec![
            ("size", JsValue::Number(content_size)),
            ("mimeType", s(string_or(entry.get("mime"), ""))),
        ]);
        if !response_body.is_empty() {
            content.insert("text", s(response_body.clone()));
        }
        if matches!(detail.get("responseBase64"), Some(JsValue::Bool(true))) {
            content.insert("encoding", s("base64"));
        }
        let response = object(vec![
            (
                "status",
                match entry.get("status").filter(|value| !value.is_nullish()) {
                    Some(value) => {
                        let number = num_or_zero(Some(value));
                        JsValue::Number(number)
                    }
                    None => JsValue::Number(0.0),
                },
            ),
            ("statusText", s(string_or(entry.get("statusText"), ""))),
            (
                "httpVersion",
                s(if text_or(entry.get("protocol"), "") == "h2" {
                    "HTTP/2"
                } else {
                    "HTTP/1.1"
                }),
            ),
            ("headers", JsValue::Array(response_headers)),
            ("content", content),
            ("redirectURL", s(string_or(entry.get("redirectURL"), ""))),
            ("bodySize", JsValue::Number(response_bytes_raw)),
            ("_transferSize", JsValue::Number(response_bytes_raw)),
        ]);
        let cache = if matches!(entry.get("fromCache"), Some(JsValue::Bool(true))) {
            object(vec![
                ("beforeRequest", JsValue::Null),
                ("afterRequest", JsValue::Null),
            ])
        } else {
            JsValue::object(Vec::<(String, JsValue)>::new())
        };
        let mut raw_pairs: Vec<(String, JsValue)> = vec![
            ("index".to_string(), JsValue::Number(index as f64)),
            ("startedAt".to_string(), JsValue::Number(started_at)),
            (
                "startedDateTime".to_string(),
                s(super::util::iso_from_ms(started_at)),
            ),
            ("durationMs".to_string(), duration_ms),
        ];
        if let Some(finished_at) = finished_at {
            raw_pairs.push(("finishedAt".to_string(), JsValue::Number(finished_at)));
        }
        raw_pairs.push(("_resourceType".to_string(), resource_type));
        if let Some(request_id) = entry.get("requestId") {
            raw_pairs.push(("_requestId".to_string(), request_id.clone()));
        }
        if !matches!(frame_id, JsValue::Undefined) {
            raw_pairs.push(("_frameId".to_string(), frame_id));
        }
        raw_pairs.push(("_framePath".to_string(), frame_path));
        raw_pairs.push((
            "_fromCache".to_string(),
            JsValue::Bool(matches!(entry.get("fromCache"), Some(JsValue::Bool(true)))),
        ));
        raw_pairs.push((
            "_error".to_string(),
            entry
                .get("error")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ));
        raw_pairs.push((
            "_serverIPAddress".to_string(),
            entry
                .get("serverIPAddress")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ));
        raw_pairs.push((
            "_protocol".to_string(),
            entry
                .get("protocol")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ));
        raw_pairs.push(("_transferSize".to_string(), transfer_size));
        raw_pairs.push(("request".to_string(), request));
        raw_pairs.push(("response".to_string(), response));
        raw_pairs.push(("cache".to_string(), cache));
        if let Some(timings) = detail.get("timings").filter(|value| is_object(Some(value))) {
            raw_pairs.push(("timings".to_string(), timings.clone()));
        }
        if let Some(frame) = detail.get("frame").filter(|value| is_object(Some(value))) {
            raw_pairs.push(("frame".to_string(), frame.clone()));
        }
        if let Some(web_socket) = detail
            .get("webSocket")
            .filter(|value| is_object(Some(value)))
        {
            raw_pairs.push(("webSocket".to_string(), web_socket.clone()));
        }
        let ws_messages = if detail
            .get("webSocketMessages")
            .is_some_and(|value| value.is_array())
        {
            Some(
                detail
                    .get("webSocketMessages")
                    .cloned()
                    .unwrap_or(JsValue::Null),
            )
        } else {
            detail
                .get("webSocket")
                .and_then(|value| value.get("frames"))
                .filter(|value| value.is_array())
                .cloned()
        };
        if let Some(messages) = ws_messages {
            raw_pairs.push(("webSocketMessages".to_string(), messages));
        }
        if let Some(chunks) = detail.get("chunks").filter(|value| is_object(Some(value))) {
            raw_pairs.push(("chunks".to_string(), chunks.clone()));
        }
        let raw = JsValue::object(raw_pairs);
        let mut normalized = normalize_har_entry(&raw, index, max_payload, now);
        if let Some(chunks) = detail.get("chunks").filter(|value| is_object(Some(value))) {
            normalized.insert(
                "_chunks",
                object(vec![
                    ("count", JsValue::Number(num_or_zero(chunks.get("count")))),
                    ("bytes", JsValue::Number(num_or_zero(chunks.get("bytes")))),
                    (
                        "streaming",
                        JsValue::Bool(matches!(chunks.get("streaming"), Some(JsValue::Bool(true)))),
                    ),
                    (
                        "finished",
                        JsValue::Bool(matches!(chunks.get("finished"), Some(JsValue::Bool(true)))),
                    ),
                    (
                        "truncated",
                        JsValue::Bool(matches!(chunks.get("truncated"), Some(JsValue::Bool(true)))),
                    ),
                    (
                        "chunked",
                        JsValue::Bool(matches!(chunks.get("chunked"), Some(JsValue::Bool(true)))),
                    ),
                ]),
            );
        }
        if matches!(entry.get("fromCache"), Some(JsValue::Bool(true))) {
            if let Some(response) = normalized.get_mut("response") {
                response.insert("_fromCache", JsValue::Bool(true));
            }
        }
        entries.push(normalized);
    }
    let mut log_pairs: Vec<(String, JsValue)> = vec![
        ("version".to_string(), s(HAR_VERSION)),
        (
            "creator".to_string(),
            object(vec![
                ("name", s(creator_name)),
                ("version", s(creator_version)),
            ]),
        ),
    ];
    if let Some(first_at) = first_at {
        log_pairs.push((
            "pages".to_string(),
            JsValue::Array(vec![object(vec![
                ("startedDateTime", s(super::util::iso_from_ms(first_at))),
                ("id", s("page_1")),
                (
                    "title",
                    s(if page_title.is_empty() {
                        page_url.to_string()
                    } else {
                        page_title.to_string()
                    }),
                ),
                (
                    "pageTimings",
                    JsValue::object(Vec::<(String, JsValue)>::new()),
                ),
            ])]),
        ));
    }
    log_pairs.push(("entries".to_string(), JsValue::Array(entries)));
    let mut har = object(vec![("log", JsValue::object(log_pairs))]);
    if options.validate.unwrap_or(true) {
        let validation = validate_har_deep(&har, None);
        let mut validation_out = object(vec![
            (
                "ok",
                validation
                    .get("ok")
                    .cloned()
                    .unwrap_or(JsValue::Bool(false)),
            ),
            (
                "counts",
                validation
                    .get("counts")
                    .cloned()
                    .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new())),
            ),
            (
                "issues",
                validation
                    .get("issues")
                    .cloned()
                    .unwrap_or_else(|| JsValue::Array(Vec::new())),
            ),
            (
                "truncated",
                validation
                    .get("truncated")
                    .cloned()
                    .unwrap_or(JsValue::Bool(false)),
            ),
        ]);
        validation_out.insert(
            "explain",
            JsValue::Array(explain_har_issues(&validation, 10)),
        );
        if let Some(log) = har.get_mut("log") {
            log.insert("_validation", validation_out);
        }
    }
    har
}

// ---------------------------------------------------------------------------
// Replay helpers
// ---------------------------------------------------------------------------

/// `parseHarReplayEntries(har)`: method/url/headers/body for each entry.
pub fn parse_har_replay_entries(har: &JsValue) -> Vec<JsValue> {
    let normalized = normalize_har(har, super::util::now_ms(), DEFAULT_WS_PAYLOAD_LIMIT);
    let entries = crate::commands::debug::util::array_of(
        normalized.get("log").and_then(|value| value.get("entries")),
    );
    let mut candidates: Vec<JsValue> = Vec::new();
    for entry in &entries {
        let request = entry.get("request").cloned().unwrap_or(JsValue::Null);
        let url = string_or(request.get("url"), "");
        if url.is_empty() {
            continue;
        }
        let index = candidates.len();
        let headers = to_headers_array(request.get("headers"));
        let mut header_object = JsValue::object(Vec::<(String, JsValue)>::new());
        for header in headers {
            let name = text_or(header.get("name"), "");
            let value = text_or(header.get("value"), "");
            header_object.insert(name, s(value));
        }
        let mut pairs: Vec<(String, JsValue)> = vec![
            ("index".to_string(), JsValue::Number(index as f64)),
            ("harIndex".to_string(), JsValue::Number(index as f64)),
            (
                "method".to_string(),
                s(string_or(request.get("method"), "GET").to_ascii_uppercase()),
            ),
            ("url".to_string(), s(url)),
            ("headers".to_string(), header_object),
        ];
        if let Some(JsValue::String(text)) =
            request.get("postData").and_then(|value| value.get("text"))
        {
            pairs.push(("body".to_string(), s(text.clone())));
        }
        pairs.push((
            "resourceType".to_string(),
            s(string_or(entry.get("_resourceType"), "")),
        ));
        pairs.push((
            "startedAt".to_string(),
            entry.get("_startedAt").cloned().unwrap_or(JsValue::Null),
        ));
        pairs.push((
            "requestId".to_string(),
            entry
                .get("_requestId")
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or(JsValue::Null),
        ));
        candidates.push(wrap_replay_entry(index, JsValue::object(pairs)));
    }
    candidates
}

fn wrap_replay_entry(index: usize, entry: JsValue) -> JsValue {
    let mut pairs: Vec<(String, JsValue)> = vec![
        ("index".to_string(), JsValue::Number(index as f64)),
        (
            "order".to_string(),
            entry.get("order").cloned().unwrap_or(JsValue::Null),
        ),
        ("replayId".to_string(), s(format!("replay-{index}"))),
        ("idempotent".to_string(), JsValue::Bool(true)),
    ];
    for (key, value) in js_entries(&entry) {
        if matches!(key.as_str(), "index" | "order" | "replayId" | "idempotent") {
            continue;
        }
        pairs.push((key, value));
    }
    JsValue::object(pairs)
}

/// `findHarReplayEntry(entries, {index, urlContains})`.
pub fn find_har_replay_entry(
    entries: &[JsValue],
    index: Option<f64>,
    url_contains: &str,
) -> Option<JsValue> {
    if let Some(index) = index.filter(|value| value.is_finite()) {
        if let Some(found) = entries
            .iter()
            .find(|entry| js_number(entry.get("index").unwrap_or(&JsValue::Undefined)) == index)
        {
            return Some(found.clone());
        }
    }
    if !url_contains.is_empty() {
        if let Some(found) = entries
            .iter()
            .find(|entry| text_or(entry.get("url"), "").contains(url_contains))
        {
            return Some(found.clone());
        }
    }
    entries.first().cloned()
}
