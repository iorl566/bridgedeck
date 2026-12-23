//! Shared helpers for the `debug` command group: JS-shaped value access,
//! local path handling, atomic writes and an order-preserving RPC client.
//!
//! The CLI's `--json` and human output for `debug` mirrors the JavaScript
//! command byte for byte where the payload is built locally. `bb_trace::JsValue`
//! gives us the same object ordering / number / string rules as
//! `JSON.stringify`, and the RPC path parses the daemon reply directly into it
//! so object key order from the extension is preserved as well.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use bb_trace::js::{
    format_number, js_number, js_round, js_string, quote_string, to_compact, JsValue,
};

use crate::args::ArgError;

/// `isObject(value)`: non-null, non-array object.
pub fn is_object(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::Object(_)))
}

/// `count(value)`: non-negative finite numbers floor; everything else is 0.
pub fn count(value: Option<&JsValue>) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    if number.is_finite() && number >= 0.0 {
        number.floor()
    } else {
        0.0
    }
}

/// `listOf(value)`.
pub fn list_of(value: Option<&JsValue>) -> &[JsValue] {
    value.and_then(JsValue::as_array).unwrap_or(&[])
}

/// `countOf(value)`: array length, else `count`.
pub fn count_of(value: Option<&JsValue>) -> f64 {
    match value {
        Some(JsValue::Array(items)) => items.len() as f64,
        other => count(other),
    }
}

/// `value ? ... : ...` truthiness.
pub fn truthy(value: Option<&JsValue>) -> bool {
    value.is_some_and(JsValue::truthy)
}

/// Object.entries in JavaScript key order (array-index keys first, ascending).
pub fn js_entries(value: &JsValue) -> Vec<(String, JsValue)> {
    let Some(entries) = value.as_object() else {
        return Vec::new();
    };
    let mut indexed: Vec<(u32, &(String, JsValue))> = entries
        .iter()
        .filter_map(|entry| array_index(&entry.0).map(|index| (index, entry)))
        .collect();
    indexed.sort_by_key(|(index, _)| *index);
    let mut out: Vec<(String, JsValue)> = indexed
        .into_iter()
        .map(|(_, entry)| entry.clone())
        .collect();
    out.extend(
        entries
            .iter()
            .filter(|entry| array_index(&entry.0).is_none())
            .cloned(),
    );
    out
}

fn array_index(key: &str) -> Option<u32> {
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

/// `String(value == null ? '' : value)` style text with a nullish fallback.
pub fn text_or_empty(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Undefined) | Some(JsValue::Null) => String::new(),
        Some(other) => js_string(other),
    }
}

/// `String(value || fallback)`.
pub fn text_or(value: Option<&JsValue>, fallback: &str) -> String {
    match value {
        Some(value) if value.truthy() => js_string(value),
        _ => fallback.to_string(),
    }
}

/// `Array.isArray(value) ? value : []` as a cloned list.
pub fn array_of(value: Option<&JsValue>) -> Vec<JsValue> {
    value
        .and_then(JsValue::as_array)
        .map(|items| items.to_vec())
        .unwrap_or_default()
}

/// `Date.now()`.
pub fn now_ms() -> f64 {
    bb_trace::v3::now_ms()
}

/// `new Date(ms).toISOString()`.
pub fn iso_from_ms(ms: f64) -> String {
    if ms.is_finite() {
        bb_trace::v3::iso_from_ms(ms)
    } else {
        bb_trace::v3::iso_from_ms(now_ms())
    }
}

/// `Math.round(value)`.
pub fn round(value: f64) -> f64 {
    js_round(value)
}

/// `Number(value).toFixed(digits)` for finite values.
pub fn to_fixed(value: f64, digits: u32) -> String {
    if !value.is_finite() {
        return "NaN".to_string();
    }
    let factor = 10f64.powi(digits as i32);
    let rounded = js_round(value * factor) / factor;
    let precision = digits as usize;
    format!("{rounded:.precision$}")
}

/// Node `formatBytes`: B / KB / MB with one decimal.
pub fn format_bytes(bytes: f64) -> String {
    let n = if bytes.is_finite() { bytes } else { 0.0 };
    if n < 1024.0 {
        format!("{} B", format_number(n))
    } else if n < 1024.0 * 1024.0 {
        format!("{} KB", to_fixed(n / 1024.0, 1))
    } else {
        format!("{} MB", to_fixed(n / (1024.0 * 1024.0), 1))
    }
}

/// Node `formatBytesShort`: B / KiB / MiB.
pub fn format_bytes_short(bytes: f64) -> String {
    let n = if bytes.is_finite() {
        bytes.max(0.0)
    } else {
        0.0
    };
    if n < 1024.0 {
        format!("{} B", format_number(n))
    } else if n < 1024.0 * 1024.0 {
        format!("{} KiB", to_fixed(n / 1024.0, 1))
    } else {
        format!("{} MiB", to_fixed(n / (1024.0 * 1024.0), 2))
    }
}

/// Node `truncateText`: UTF-16 units, ellipsis on overflow.
pub fn truncate_text(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max {
        return text.to_string();
    }
    let cut = &units[..max.saturating_sub(1)];
    let mut out = String::from_utf16_lossy(cut);
    out.push('…');
    out
}

/// Node `formatTime(ts)` (local time; 0 → now).
pub fn format_time(ts: f64) -> String {
    let millis = if ts.is_finite() { ts.trunc() as i64 } else { 0 };
    crate::format::format_time(millis)
}

/// `pathOfUrl(url)`: `new URL(url).origin + pathname`, falling back to the raw
/// string when the URL cannot be parsed (relative URLs included). Special
/// schemes (http/https/ws/wss/ftp/file) produce a real origin; opaque schemes
/// produce `null` like the WHATWG URL parser.
pub fn path_of_url(raw: &str) -> String {
    let source = raw.trim_matches(|character: char| character <= ' ');
    let Some(colon) = source.find(':') else {
        return raw.to_string();
    };
    let scheme = &source[..colon];
    if scheme.is_empty()
        || !scheme
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        || !scheme.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
    {
        return raw.to_string();
    }
    let scheme = scheme.to_ascii_lowercase();
    let special = matches!(
        scheme.as_str(),
        "http" | "https" | "ws" | "wss" | "ftp" | "file"
    );
    let after = &source[colon + 1..];
    let (authority, rest) = match after.strip_prefix("//") {
        Some(rest) => {
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        }
        None => ("", after),
    };
    let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
    let mut pathname = rest[..path_end].to_string();
    if special && pathname.is_empty() {
        pathname.push('/');
    }
    let origin = if special {
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
            match stripped.find(']') {
                Some(index) => {
                    let host = &authority[..index + 2];
                    let rest = &authority[index + 2..];
                    match rest.strip_prefix(':') {
                        Some(port) => (host.to_string(), Some(port.to_string())),
                        None => (host.to_string(), None),
                    }
                }
                None => return raw.to_string(),
            }
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host.to_string(), Some(port.to_string())),
                None => (authority.to_string(), None),
            }
        };
        if let Some(port) = &port {
            if !port.is_empty() && !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return raw.to_string();
            }
        }
        let default_port = match scheme.as_str() {
            "http" | "ws" => Some("80"),
            "https" | "wss" => Some("443"),
            "ftp" => Some("21"),
            _ => None,
        };
        let port = port.filter(|value| !value.is_empty() && Some(value.as_str()) != default_port);
        let host = host.to_ascii_lowercase();
        if scheme == "file" {
            "null".to_string()
        } else {
            match port {
                Some(port) => format!("{scheme}://{host}:{port}"),
                None => format!("{scheme}://{host}"),
            }
        }
    } else {
        "null".to_string()
    };
    format!("{origin}{pathname}")
}

/// `Date.parse` subset: numeric timestamps (ms when >= 1e12, seconds when
/// >= 1e9) and ISO-8601 date/time strings. Returns epoch milliseconds.
pub fn parse_time(value: Option<&JsValue>) -> Option<f64> {
    let value = value?;
    match value {
        JsValue::Undefined | JsValue::Null => None,
        JsValue::Number(number) => parse_time_number(*number),
        JsValue::Bool(_) => None,
        JsValue::Array(_) | JsValue::Object(_) => None,
        JsValue::String(text) => parse_time_text(text),
        JsValue::Utf16(units) => parse_time_text(&String::from_utf16_lossy(units)),
    }
}

fn parse_time_number(number: f64) -> Option<f64> {
    if !number.is_finite() {
        return None;
    }
    if number >= 1e12 {
        Some(number)
    } else if number >= 1e9 {
        Some(js_round(number * 1000.0))
    } else {
        Some(number)
    }
}

fn parse_time_text(raw: &str) -> Option<f64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if is_decimal(text) {
        return text.parse::<f64>().ok().and_then(parse_time_number);
    }
    parse_iso_ms(text)
}

fn is_decimal(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    if unsigned.is_empty() {
        return false;
    }
    let mut parts = unsigned.split('.');
    let integer = parts.next().unwrap_or_default();
    if integer.is_empty() || !integer.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(fraction) => {
            !fraction.is_empty()
                && fraction.bytes().all(|byte| byte.is_ascii_digit())
                && parts.next().is_none()
        }
    }
}

/// Parse `YYYY-MM-DD`, optionally followed by `T`/space + `HH:MM[:SS[.fff]]`
/// and a `Z` or `±HH:MM` offset. Missing timezone is treated as UTC (the forms
/// emitted by `toISOString` always carry `Z`).
fn parse_iso_ms(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: i64 = text.get(5..7)?.parse().ok()?;
    let day: i64 = text.get(8..10)?.parse().ok()?;
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return None;
    }
    let mut seconds = 0.0f64;
    let mut millis = 0.0f64;
    let mut offset_minutes: i64 = 0;
    let mut rest = &text[10..];
    if let Some(after) = rest.strip_prefix('T').or_else(|| rest.strip_prefix(' ')) {
        rest = after;
        let (time_part, zone_part) = split_zone(rest);
        let mut parts = time_part.split(':');
        let hour: i64 = parts.next()?.parse().ok()?;
        let minute: i64 = parts.next()?.parse().ok()?;
        let second_text = parts.next().unwrap_or("0");
        let (sec_text, frac_text) = match second_text.split_once('.') {
            Some((sec, frac)) => (sec, frac),
            None => (second_text, ""),
        };
        let second: i64 = sec_text.parse().ok()?;
        if hour > 24 || minute > 59 || second > 60 {
            return None;
        }
        seconds = (hour * 3600 + minute * 60 + second) as f64;
        if !frac_text.is_empty() {
            let digits: String = frac_text.chars().take(3).collect();
            let padded = format!("{digits:0<3}");
            millis = padded.parse::<f64>().ok()? / 1000.0;
        }
        if let Some(zone) = zone_part {
            if zone != "Z" && zone != "z" {
                let sign = if zone.starts_with('-') { -1 } else { 1 };
                let body = &zone[1..];
                let (hours, minutes) = match body.split_once(':') {
                    Some((hours, minutes)) => (hours, minutes),
                    None => (&body[..body.len().min(2)], &body[body.len().min(2)..]),
                };
                let hours: i64 = hours.parse().ok()?;
                let minutes: i64 = if minutes.is_empty() {
                    0
                } else {
                    minutes.parse().ok()?
                };
                offset_minutes = sign * (hours * 60 + minutes);
            }
        }
    }
    let days = days_from_civil(year, month, day);
    let millis_total = days as f64 * 86_400_000.0 + seconds * 1000.0 + millis * 1000.0
        - offset_minutes as f64 * 60_000.0;
    Some(millis_total)
}

fn split_zone(text: &str) -> (&str, Option<&str>) {
    if let Some(index) = text.find(['Z', 'z']) {
        return (&text[..index], Some(&text[index..]));
    }
    let bytes = text.as_bytes();
    for index in 1..bytes.len() {
        if (bytes[index] == b'+' || bytes[index] == b'-') && index >= 8 {
            return (&text[..index], Some(&text[index..]));
        }
    }
    (text, None)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Resolve a user path against the current working directory and clean `.`/`..`.
pub fn resolve_path(raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `assertUsableOut`: reject empty paths, trailing separators, directories and
/// missing parents before any RPC/read/write happens.
pub fn assert_usable_out(raw: &str, flag: &str) -> Result<PathBuf, ArgError> {
    let text = raw;
    let error = |message: String| {
        ArgError::with_code("E_BAD_ARG", message)
            .with_hint("换成已存在目录下的可写文件路径，或先创建父目录。")
            .with_usage("--out <path>")
    };
    if text.trim().is_empty() {
        return Err(error(format!("{flag} 需要非空路径")));
    }
    if text.ends_with('/') || text.ends_with('\\') {
        return Err(error(format!("{flag} 不能以目录分隔符结尾：{text}")));
    }
    let target = resolve_path(text);
    if target.is_dir() {
        return Err(error(format!("{flag} 指向目录，需要文件路径：{text}")));
    }
    let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
    if !parent.is_dir() {
        return Err(error(format!(
            "{flag} 的父目录不存在或不是目录：{}",
            parent.display()
        )));
    }
    Ok(target)
}

/// `writeFileAtomic(file, content, 0o600)`: mkdir -p, temp file, rename.
pub fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("out");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = path.with_file_name(format!("{file_name}.tmp-{}-{nanos:x}", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        std::fs::write(&temp, content)?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Read a file as UTF-8 text, replacing invalid bytes like Node's `utf8` decode.
pub fn read_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `JSON.parse` with JS semantics, preserving object key order.
pub fn parse_json(text: &str) -> Result<JsValue, String> {
    bb_trace::parse::parse_json(text).map_err(|error| format!("{error}"))
}

/// `path.basename` (POSIX/Windows separators both accepted).
pub fn basename(raw: &str) -> String {
    raw.rsplit(['/', '\\']).next().unwrap_or(raw).to_string()
}

/// Environment session fallback: `BB_SESSION`, then `BB_SESSION_SCOPE`, with
/// `DSH_SESSION_ID` standing in for an unset/empty `BB_SESSION_SCOPE` (the
/// JavaScript CLI does `BB_SESSION_SCOPE ||= DSH_SESSION_ID` at startup).
pub fn env_sessions() -> (Option<String>, Option<String>) {
    let session = std::env::var("BB_SESSION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let raw_scope = std::env::var("BB_SESSION_SCOPE").ok();
    let scope_source = match raw_scope {
        Some(value) if !value.is_empty() => Some(value),
        _ => std::env::var("DSH_SESSION_ID").ok(),
    };
    let scope = scope_source
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    (session, scope)
}

/// `withControl(flags, {})` subset used by debug: session / session-scope with
/// the same `BB_SESSION` fallbacks as the JavaScript CLI.
pub fn session_params(args: &crate::args::Args) -> JsValue {
    let mut params = JsValue::object(Vec::<(String, JsValue)>::new());
    if let Some(value) = args.flags.text("session") {
        params.insert("session", JsValue::String(value.to_string()));
    } else if let Some(value) = args.flags.text("session-scope") {
        params.insert("sessionScope", JsValue::String(value.to_string()));
    } else {
        let (session, scope) = env_sessions();
        if let Some(session) = session {
            params.insert("session", JsValue::String(session));
        } else if let Some(scope) = scope {
            params.insert("sessionScope", JsValue::String(scope));
        }
    }
    params
}

/// `withSession` for callers that start from an existing params object.
pub fn with_session(args: &crate::args::Args, mut params: JsValue) -> JsValue {
    let session = session_params(args);
    for (key, value) in js_entries(&session) {
        params.insert(key, value);
    }
    params
}

/// Build an object from pairs, preserving declaration order.
pub fn object(pairs: Vec<(&str, JsValue)>) -> JsValue {
    JsValue::object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect::<Vec<_>>(),
    )
}

/// Build an object from dynamic keys in `Map` insertion order.
pub fn map_object(entries: Vec<(String, JsValue)>) -> JsValue {
    JsValue::object(entries)
}

/// String → JS string.
pub fn s(text: impl Into<String>) -> JsValue {
    JsValue::String(text.into())
}

// ---------------------------------------------------------------------------
// RPC client
// ---------------------------------------------------------------------------

/// Outcome of the local raw HTTP attempt.
enum RawOutcome {
    Value(JsValue),
    /// Could not use the raw path (missing daemon, auto-start needed, remote
    /// target, protocol mismatch); fall back to the shared RPC layer.
    Unavailable,
    Error(bb_client::ClientError),
}

/// Call a daemon RPC and parse the reply into an order-preserving value.
///
/// The common local-daemon path speaks HTTP directly so the extension's object
/// key order survives into compact/pretty output. Everything else (remote TLS
/// target, auto-start, protocol negotiation, 401, non-JSON) goes through
/// `crate::rpc::call`, which owns those behaviours.
pub fn call_rpc(
    method: &str,
    params: &JsValue,
    timeout_ms: u64,
) -> Result<JsValue, bb_client::ClientError> {
    if crate::remote::target().is_none() {
        let home = bb_client::discovery::resolve_home();
        if let Ok(info) = bb_client::discovery::read_daemon_info(&home) {
            if !info.tls {
                let compatible = info
                    .protocol_version()
                    .map(|version| version.split('.').next() == Some("2"))
                    .unwrap_or(true);
                if compatible {
                    match raw_post(&info, method, params, timeout_ms) {
                        RawOutcome::Value(value) => return Ok(value),
                        RawOutcome::Error(error) => return Err(error),
                        RawOutcome::Unavailable => {}
                    }
                }
            }
        }
    }
    crate::rpc::call(method, &bb_trace::js::to_serde(params), timeout_ms)
        .map(|value| JsValue::from_json(&value))
}

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_CHUNK_BYTES: usize = 8 * 1024;

fn raw_post(
    info: &bb_client::DaemonInfo,
    method: &str,
    params: &JsValue,
    timeout_ms: u64,
) -> RawOutcome {
    let payload = format!(
        "{{\"method\":{},\"params\":{},\"timeoutMs\":{}}}",
        quote_string(method),
        to_compact(params),
        format_number(timeout_ms as f64)
    );
    let head = format!(
        "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-bridge-token: {}\r\nconnection: close\r\n\r\n",
        info.port,
        payload.len(),
        info.token()
    );
    let mut request = Vec::with_capacity(head.len() + payload.len());
    request.extend_from_slice(head.as_bytes());
    request.extend_from_slice(payload.as_bytes());
    let timeout = Duration::from_millis(timeout_ms.saturating_add(5_000).max(1));
    let address = SocketAddr::from(([127, 0, 0, 1], info.port));
    let mut stream = match TcpStream::connect_timeout(&address, timeout) {
        Ok(stream) => stream,
        Err(_) => return RawOutcome::Unavailable,
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    if stream
        .write_all(&request)
        .and_then(|()| stream.flush())
        .is_err()
    {
        return RawOutcome::Unavailable;
    }
    let response = match read_response(&mut stream, timeout_ms) {
        Ok(response) => response,
        Err(error) => return RawOutcome::Error(error),
    };
    if response.status == 401 {
        return RawOutcome::Error(bb_client::ClientError::Auth {
            path: info.path.clone(),
        });
    }
    match parse_json(&response.body) {
        Ok(value) => RawOutcome::Value(value),
        Err(_) => RawOutcome::Error(bb_client::ClientError::NonJson {
            status: response.status,
        }),
    }
}

struct RawResponse {
    status: u16,
    body: String,
}

fn read_response(
    stream: &mut TcpStream,
    timeout_ms: u64,
) -> Result<RawResponse, bb_client::ClientError> {
    let port = stream
        .peer_addr()
        .map(|address| address.port())
        .unwrap_or(0);
    let transport = |error: std::io::Error| -> bb_client::ClientError {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            bb_client::ClientError::Timeout {
                port,
                timeout_ms,
                detail: "读写超时".to_string(),
            }
        } else {
            bb_client::ClientError::Connect {
                port,
                detail: error.to_string(),
            }
        }
    };
    let mut buffer: Vec<u8> = Vec::with_capacity(READ_CHUNK_BYTES);
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(bb_client::ClientError::Protocol {
                detail: format!("响应头超过 {MAX_HEADER_BYTES} 字节"),
            });
        }
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        let read = stream.read(&mut chunk).map_err(transport)?;
        if read == 0 {
            return Err(bb_client::ClientError::Protocol {
                detail: "daemon 在响应头结束前关闭了连接".to_string(),
            });
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    let status = parts
        .next()
        .and_then(|text| text.parse::<u16>().ok())
        .filter(|_| version.starts_with("HTTP/"))
        .ok_or_else(|| bb_client::ClientError::Protocol {
            detail: format!("HTTP 状态行不合法：{status_line}"),
        })?;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                return Err(bb_client::ClientError::UnsupportedCapability {
                    detail: "daemon 返回 Transfer-Encoding: chunked；本客户端只支持 Content-Length 或连接关闭定界".to_string(),
                });
            }
            if name == "content-length" {
                content_length =
                    Some(
                        value
                            .parse::<usize>()
                            .map_err(|_| bb_client::ClientError::Protocol {
                                detail: format!("Content-Length 不是合法整数：{value}"),
                            })?,
                    );
            }
        }
    }
    let mut body = buffer[header_end + 4..].to_vec();
    match content_length {
        Some(length) => {
            if length > MAX_BODY_BYTES {
                return Err(bb_client::ClientError::Protocol {
                    detail: format!("响应体超过 {MAX_BODY_BYTES} 字节上限"),
                });
            }
            while body.len() < length {
                let mut chunk = [0_u8; READ_CHUNK_BYTES];
                let read = stream.read(&mut chunk).map_err(transport)?;
                if read == 0 {
                    return Err(bb_client::ClientError::Protocol {
                        detail: format!(
                            "daemon 提前关闭连接：body 只读到 {}/{} 字节",
                            body.len(),
                            length
                        ),
                    });
                }
                body.extend_from_slice(&chunk[..read]);
            }
            body.truncate(length);
        }
        None => loop {
            if body.len() > MAX_BODY_BYTES {
                return Err(bb_client::ClientError::Protocol {
                    detail: format!("响应体超过 {MAX_BODY_BYTES} 字节上限"),
                });
            }
            let mut chunk = [0_u8; READ_CHUNK_BYTES];
            let read = stream.read(&mut chunk).map_err(transport)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        },
    }
    Ok(RawResponse {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_of_url_matches_node_origin_plus_pathname() {
        assert_eq!(
            path_of_url("https://EXAMPLE.test:443/a?b=1#c"),
            "https://example.test/a"
        );
        assert_eq!(path_of_url("http://u:p@host:80/a"), "http://host/a");
        assert_eq!(path_of_url("http://host"), "http://host/");
        assert_eq!(path_of_url("ws://h:80/s"), "ws://h/s");
        assert_eq!(path_of_url("chrome-extension://abc/x"), "null/x");
        assert_eq!(path_of_url("file:///C:/a/b"), "null/C:/a/b");
        assert_eq!(path_of_url("data:text/html,hi"), "nulltext/html,hi");
        assert_eq!(path_of_url("/relative"), "/relative");
        assert_eq!(path_of_url("foo"), "foo");
    }

    #[test]
    fn parse_time_reads_iso_and_seconds() {
        assert_eq!(
            parse_time_text("2023-11-14T22:13:20.000Z"),
            Some(1_700_000_000_000.0)
        );
        assert_eq!(
            parse_time_text("2023-11-14T22:13:20Z"),
            Some(1_700_000_000_000.0)
        );
        assert_eq!(parse_time_text("1700000000"), Some(1_700_000_000_000.0));
        assert_eq!(parse_time_text("1700000000000"), Some(1_700_000_000_000.0));
        assert_eq!(parse_time_text("not a date"), None);
        assert_eq!(
            parse_time_text("2023-11-14T22:13:20.000+08:00"),
            Some(1_700_000_000_000.0 - 8.0 * 3_600_000.0)
        );
    }

    #[test]
    fn truncate_text_uses_utf16_units() {
        assert_eq!(truncate_text("abcdef", 3), "ab…");
        assert_eq!(truncate_text("中文测试", 3), "中文…");
    }

    #[test]
    fn js_entries_orders_array_index_keys_first() {
        let value = JsValue::object([
            ("pending", JsValue::Number(1.0)),
            ("500", JsValue::Number(2.0)),
            ("200", JsValue::Number(3.0)),
        ]);
        let keys: Vec<String> = js_entries(&value).into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["200", "500", "pending"]);
    }
}
