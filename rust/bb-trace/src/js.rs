//! Ordered JSON values with JavaScript semantics.
//!
//! Trace output is compared byte for byte with what the JavaScript
//! implementation writes, so this module owns the two pieces that differ from
//! a plain serializer:
//!
//! * **property order** — objects keep insertion order; integer-index keys are
//!   written first in ascending numeric order, the rest in insertion order;
//! * **value spelling** — numbers use `Number::toString` (`30`, not `30.0`;
//!   `1e+21`, not `1000000000000000000000`), non-finite numbers become `null`,
//!   `-0` is `0`, and strings use the `JSON.stringify` escape set (no escaping
//!   of non-ASCII text or U+2028/U+2029).
//!
//! `JsValue::Undefined` models JavaScript `undefined`: it is omitted from an
//! object and written as `null` in an array, exactly like `JSON.stringify`.
//!
//! Trace input is parsed with `serde_json` and converted here; every analysis
//! function then works on `JsValue`, so numeric handling stays consistent from
//! input to output.

use serde_json::Value;

/// A JSON-shaped value with JavaScript object ordering and `undefined`.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum JsValue {
    /// JavaScript `undefined`; omitted in objects, `null` in arrays.
    #[default]
    Undefined,
    /// JSON `null`.
    Null,
    /// Boolean.
    Bool(bool),
    /// JavaScript number (always an IEEE-754 double).
    Number(f64),
    /// String.
    String(String),
    /// A string that may contain an unpaired UTF-16 surrogate.
    ///
    /// JavaScript strings are UTF-16, so slicing at a fixed code-unit limit can
    /// cut a surrogate pair in half. JSON keeps that lone unit as `\udxxx`;
    /// text output and HTML encode it as U+FFFD. This variant preserves the
    /// exact units so `trace.json` matches byte for byte. It only arises from
    /// fixed-length truncation.
    Utf16(Vec<u16>),
    /// Array.
    Array(Vec<JsValue>),
    /// Object with insertion-ordered keys.
    Object(Vec<(String, JsValue)>),
}

impl JsValue {
    /// Build an object from key/value pairs in JavaScript declaration order.
    ///
    /// Duplicate keys keep the position of the first occurrence and take the
    /// last value, matching `{a: 1, a: 2}`.
    pub fn object<I, K>(pairs: I) -> JsValue
    where
        I: IntoIterator<Item = (K, JsValue)>,
        K: Into<String>,
    {
        let mut object = JsValue::Object(Vec::new());
        for (key, value) in pairs {
            object.insert(key.into(), value);
        }
        object
    }

    /// Build an array.
    pub fn array<I: IntoIterator<Item = JsValue>>(items: I) -> JsValue {
        JsValue::Array(items.into_iter().collect())
    }

    /// String value.
    pub fn string(text: impl Into<String>) -> JsValue {
        JsValue::String(text.into())
    }

    /// Number value.
    pub fn number(value: f64) -> JsValue {
        JsValue::Number(value)
    }

    /// Convert a parsed `serde_json` tree; numbers become doubles like
    /// `JSON.parse` does.
    pub fn from_json(value: &Value) -> JsValue {
        match value {
            Value::Null => JsValue::Null,
            Value::Bool(flag) => JsValue::Bool(*flag),
            Value::Number(number) => JsValue::Number(number.as_f64().unwrap_or(f64::NAN)),
            Value::String(text) => JsValue::String(text.clone()),
            Value::Array(items) => JsValue::Array(items.iter().map(JsValue::from_json).collect()),
            Value::Object(map) => JsValue::Object(
                map.iter()
                    .map(|(key, item)| (key.clone(), JsValue::from_json(item)))
                    .collect(),
            ),
        }
    }

    /// `undefined`, `null`, or missing (`get` returns `None` for missing).
    pub fn is_nullish(&self) -> bool {
        matches!(self, JsValue::Undefined | JsValue::Null)
    }

    /// JavaScript truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            JsValue::Undefined | JsValue::Null => false,
            JsValue::Bool(flag) => *flag,
            JsValue::Number(number) => *number != 0.0 && !number.is_nan(),
            JsValue::String(text) => !text.is_empty(),
            JsValue::Utf16(units) => !units.is_empty(),
            JsValue::Array(_) | JsValue::Object(_) => true,
        }
    }

    /// Property lookup; `None` when not an object or the key is absent.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        match self {
            JsValue::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// Property lookup that keeps `undefined` values (absent → `None`).
    pub fn get_mut(&mut self, key: &str) -> Option<&mut JsValue> {
        match self {
            JsValue::Object(entries) => entries
                .iter_mut()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// Set a property: an existing key keeps its position, a new key appends.
    pub fn insert(&mut self, key: impl Into<String>, value: JsValue) {
        if let JsValue::Object(entries) = self {
            let key = key.into();
            if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| *name == key) {
                *slot = value;
            } else {
                entries.push((key, value));
            }
        }
    }

    /// Remove a property and return its value.
    pub fn remove(&mut self, key: &str) -> Option<JsValue> {
        match self {
            JsValue::Object(entries) => entries
                .iter()
                .position(|(name, _)| name == key)
                .map(|index| entries.remove(index).1),
            _ => None,
        }
    }

    /// String contents, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsValue::String(text) => Some(text),
            _ => None,
        }
    }

    /// Number contents, if this is a number.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsValue::Number(number) => Some(*number),
            _ => None,
        }
    }

    /// Boolean contents, if this is a boolean.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsValue::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    /// Array contents, if this is an array.
    pub fn as_array(&self) -> Option<&[JsValue]> {
        match self {
            JsValue::Array(items) => Some(items),
            _ => None,
        }
    }

    /// Mutable array contents.
    pub fn as_array_mut(&mut self) -> Option<&mut Vec<JsValue>> {
        match self {
            JsValue::Array(items) => Some(items),
            _ => None,
        }
    }

    /// Object entries, if this is an object.
    pub fn as_object(&self) -> Option<&[(String, JsValue)]> {
        match self {
            JsValue::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// Whether this is a plain object (not `null` and not an array).
    pub fn is_object(&self) -> bool {
        matches!(self, JsValue::Object(_))
    }

    /// Whether this is an array.
    pub fn is_array(&self) -> bool {
        matches!(self, JsValue::Array(_))
    }

    /// Deep property lookup through objects; arrays are not traversed.
    pub fn path(&self, keys: &[&str]) -> Option<&JsValue> {
        let mut current = self;
        for key in keys {
            current = current.get(key)?;
        }
        Some(current)
    }

    /// `String(value)` semantics (arrays join, objects are `[object Object]`).
    pub fn js_string(&self) -> String {
        js_string(self)
    }
}

impl From<&str> for JsValue {
    fn from(text: &str) -> Self {
        JsValue::String(text.to_string())
    }
}

impl From<String> for JsValue {
    fn from(text: String) -> Self {
        JsValue::String(text)
    }
}

impl From<f64> for JsValue {
    fn from(number: f64) -> Self {
        JsValue::Number(number)
    }
}

impl From<i64> for JsValue {
    fn from(number: i64) -> Self {
        JsValue::Number(number as f64)
    }
}

impl From<usize> for JsValue {
    fn from(number: usize) -> Self {
        JsValue::Number(number as f64)
    }
}

impl From<bool> for JsValue {
    fn from(flag: bool) -> Self {
        JsValue::Bool(flag)
    }
}

/// `String(value)`: `undefined`, `null`, booleans, `Number::toString`, arrays
/// joined with commas (holes and nullish entries are empty), objects as
/// `[object Object]`.
pub fn js_string(value: &JsValue) -> String {
    match value {
        JsValue::Undefined => "undefined".to_string(),
        JsValue::Null => "null".to_string(),
        JsValue::Bool(true) => "true".to_string(),
        JsValue::Bool(false) => "false".to_string(),
        JsValue::Number(number) => format_number(*number),
        JsValue::String(text) => text.clone(),
        JsValue::Utf16(units) => String::from_utf16_lossy(units),
        JsValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsValue::Undefined | JsValue::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsValue::Object(_) => "[object Object]".to_string(),
    }
}

/// ECMAScript `Number::toString` (`String(number)`).
pub fn format_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == f64::INFINITY {
        return "Infinity".to_string();
    }
    if value == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    let mut buffer = ryu_js::Buffer::new();
    buffer.format(value).to_owned()
}

/// ECMAScript `Number(value)`.
///
/// `undefined` → NaN, `null` → 0, `true`/`false` → 1/0, strings follow the
/// `Number()` grammar (trimmed; empty is 0; `Infinity`; `0x`/`0b`/`0o`
/// prefixes; otherwise a decimal literal), arrays are converted through their
/// string form, and plain objects are NaN.
pub fn js_number(value: &JsValue) -> f64 {
    match value {
        JsValue::Undefined => f64::NAN,
        JsValue::Null => 0.0,
        JsValue::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        JsValue::Number(number) => *number,
        JsValue::String(text) => number_from_string(text),
        JsValue::Utf16(units) => number_from_string(&String::from_utf16_lossy(units)),
        JsValue::Array(items) => {
            if items.is_empty() {
                0.0
            } else {
                number_from_string(&js_string(value))
            }
        }
        JsValue::Object(_) => f64::NAN,
    }
}

/// `Number(text)` for the string grammar that appears in trace data.
fn number_from_string(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    let lower = trimmed.to_ascii_lowercase();
    let signed = |rest: &str, sign: f64, radix: u32| -> f64 {
        if rest.is_empty() || !rest.chars().all(|ch| ch.is_digit(radix)) {
            return f64::NAN;
        }
        let mut value = 0.0;
        for ch in rest.chars() {
            value = value * f64::from(radix) + f64::from(ch.to_digit(radix).unwrap_or(0));
        }
        sign * value
    };
    for (prefix, radix) in [("0x", 16u32), ("0b", 2), ("0o", 8)] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return signed(rest, 1.0, radix);
        }
        if let Some(rest) = lower.strip_prefix(&format!("-{prefix}")) {
            return signed(rest, -1.0, radix);
        }
        if let Some(rest) = lower.strip_prefix(&format!("+{prefix}")) {
            return signed(rest, 1.0, radix);
        }
    }
    match lower.as_str() {
        "infinity" | "+infinity" => return f64::INFINITY,
        "-infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust's parser accepts the same decimal/exponent forms JavaScript does
    // for numbers that come out of JSON (`1`, `-1.5`, `1e3`, `.5`, `1.`).
    let normalized = if let Some(rest) = trimmed.strip_prefix('.') {
        format!("0.{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("-.") {
        format!("-0.{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("+.") {
        format!("0.{rest}")
    } else {
        trimmed.to_string()
    };
    let normalized = if normalized.ends_with('.') {
        format!("{normalized}0")
    } else if normalized.starts_with("+") {
        normalized[1..].to_string()
    } else {
        normalized
    };
    normalized.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Math.round`: halves round toward +Infinity.
pub fn js_round(value: f64) -> f64 {
    if value.is_nan() || value.is_infinite() {
        return value;
    }
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// `Math.round(value * 10^digits) / 10^digits`.
pub fn round_to(value: f64, digits: u32) -> f64 {
    let factor = 10f64.powi(digits as i32);
    js_round(value * factor) / factor
}

/// `Number(value)` where finite numbers are required, else `None` (the
/// `Number.isFinite(Number(value))` patterns used by the callers).
pub fn finite_number(value: Option<&JsValue>) -> Option<f64> {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    number.is_finite().then_some(number)
}

/// `Math.floor(Number(value) || fallback)` style helper.
pub fn floor_or(value: Option<&JsValue>, fallback: f64) -> f64 {
    let number = js_number(value.unwrap_or(&JsValue::Undefined));
    let chosen = if number.is_nan() || number == 0.0 {
        fallback
    } else {
        number
    };
    chosen.floor()
}

/// A JSON scalar style string: strings pass through, other values use
/// `String(value)`.
pub fn opt_string(value: Option<&JsValue>) -> String {
    value.map(js_string).unwrap_or_default()
}

/// `String.prototype.length`: UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `String.prototype.slice(start, end)` over UTF-16 code units.
///
/// A cut through a surrogate pair leaves a lone surrogate in JavaScript; a
/// Rust string cannot hold one, so that unit becomes U+FFFD (the bytes the
/// JavaScript CLI writes through TextEncoder). Cuts on a character boundary
/// are exact.
pub fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = start.min(units.len());
    let end = end.min(units.len());
    if start >= end {
        return String::new();
    }
    String::from_utf16_lossy(&units[start..end])
}

/// `String.prototype.slice(start)` over UTF-16 code units.
pub fn utf16_slice_from(text: &str, start: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = start.min(units.len());
    String::from_utf16_lossy(&units[start..])
}

// ---------------------------------------------------------------------------
// Serialization
// ---------------------------------------------------------------------------

/// `JSON.stringify(value)` (compact, no whitespace).
pub fn to_compact(value: &JsValue) -> String {
    let mut out = String::new();
    write_compact(value, &mut out, false);
    out
}

/// `JSON.stringify(value, null, 2)`.
pub fn to_pretty(value: &JsValue) -> String {
    let mut out = String::new();
    write_pretty(value, &mut out, 0);
    out
}

/// Convert an ordered value back to a `serde_json` value (for RPC params).
///
/// `undefined`, `NaN` and infinities follow `JSON.stringify`: omitted from
/// objects, `null` in arrays or as a number.
pub fn to_serde(value: &JsValue) -> Value {
    serde_json::from_str(&to_compact(value)).unwrap_or(Value::Null)
}

/// UTF-8 byte length, the `Buffer.byteLength` / `TextEncoder` measure.
pub fn byte_length(text: &str) -> usize {
    text.len()
}

fn write_compact(value: &JsValue, out: &mut String, array_item: bool) {
    match value {
        JsValue::Undefined => out.push_str(if array_item { "null" } else { "null" }),
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(true) => out.push_str("true"),
        JsValue::Bool(false) => out.push_str("false"),
        JsValue::Number(number) => write_json_number(*number, out),
        JsValue::String(text) => write_json_string(text, out),
        JsValue::Utf16(units) => write_json_units(units, out),
        JsValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_compact(item, out, true);
            }
            out.push(']');
        }
        JsValue::Object(entries) => {
            out.push('{');
            let mut first = true;
            for key in ordered_keys(entries) {
                let Some((_, item)) = entries.iter().find(|(name, _)| name == key) else {
                    continue;
                };
                if matches!(item, JsValue::Undefined) {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                write_json_string(key, out);
                out.push(':');
                write_compact(item, out, false);
            }
            out.push('}');
        }
    }
}

fn write_pretty(value: &JsValue, out: &mut String, level: usize) {
    match value {
        JsValue::Undefined | JsValue::Null => out.push_str("null"),
        JsValue::Bool(true) => out.push_str("true"),
        JsValue::Bool(false) => out.push_str("false"),
        JsValue::Number(number) => write_json_number(*number, out),
        JsValue::String(text) => write_json_string(text, out),
        JsValue::Utf16(units) => write_json_units(units, out),
        JsValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            let indent = "  ".repeat(level + 1);
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&indent);
                write_pretty(item, out, level + 1);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(level));
            out.push(']');
        }
        JsValue::Object(entries) => {
            let keys: Vec<&str> = ordered_keys(entries)
                .into_iter()
                .filter(|key| {
                    entries
                        .iter()
                        .find(|(name, _)| name == key)
                        .is_some_and(|(_, item)| !matches!(item, JsValue::Undefined))
                })
                .collect();
            if keys.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            let indent = "  ".repeat(level + 1);
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&indent);
                write_json_string(key, out);
                out.push_str(": ");
                if let Some((_, item)) = entries.iter().find(|(name, _)| name == key) {
                    write_pretty(item, out, level + 1);
                }
            }
            out.push('\n');
            out.push_str(&"  ".repeat(level));
            out.push('}');
        }
    }
}

fn write_json_number(number: f64, out: &mut String) {
    if number.is_finite() {
        out.push_str(&format_number(number));
    } else {
        out.push_str("null");
    }
}

/// `JSON.stringify` string quoting: `"` `\` and control characters are
/// escaped; everything else is written as UTF-8.
pub fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// `JSON.stringify` string quoting for raw UTF-16 code units: a well-formed
/// pair is written as its character, an unpaired surrogate as `\udxxx`.
pub fn write_json_units(units: &[u16], out: &mut String) {
    out.push('"');
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        match unit {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x0C => out.push_str("\\f"),
            0x0A => out.push_str("\\n"),
            0x0D => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x00..=0x1F => out.push_str(&format!("\\u{unit:04x}")),
            0xD800..=0xDBFF => {
                if let Some(&low) = units.get(index + 1) {
                    if (0xDC00..=0xDFFF).contains(&low) {
                        let code = 0x10000
                            + ((u32::from(unit) - 0xD800) << 10)
                            + (u32::from(low) - 0xDC00);
                        out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        index += 2;
                        continue;
                    }
                }
                out.push_str(&format!("\\u{unit:04x}"));
            }
            0xDC00..=0xDFFF => out.push_str(&format!("\\u{unit:04x}")),
            other => out.push(char::from_u32(u32::from(other)).unwrap_or('\u{FFFD}')),
        }
        index += 1;
    }
    out.push('"');
}

/// The UTF-16 units of a string-like value (`String` or `Utf16`).
pub fn js_utf16_units(value: &JsValue) -> Option<Vec<u16>> {
    match value {
        JsValue::String(text) => Some(text.encode_utf16().collect()),
        JsValue::Utf16(units) => Some(units.clone()),
        _ => None,
    }
}

/// UTF-16 length of a string-like value.
pub fn js_utf16_len(value: &JsValue) -> Option<usize> {
    js_utf16_units(value).map(|units| units.len())
}

/// Slice raw UTF-16 units into a value: valid text stays a Rust string, a cut
/// through a surrogate pair keeps the exact units.
pub fn js_utf16_slice_units(units: &[u16], start: usize, end: usize) -> JsValue {
    let start = start.min(units.len());
    let end = end.min(units.len());
    if start >= end {
        return JsValue::String(String::new());
    }
    let slice = &units[start..end];
    match String::from_utf16(slice) {
        Ok(text) => JsValue::String(text),
        Err(_) => JsValue::Utf16(slice.to_vec()),
    }
}

/// `value.slice(start, end)` on a string-like value.
pub fn js_utf16_slice(value: &JsValue, start: usize, end: usize) -> JsValue {
    match js_utf16_units(value) {
        Some(units) => js_utf16_slice_units(&units, start, end),
        None => JsValue::String(String::new()),
    }
}

/// `String(text).slice(start, end)`.
pub fn utf16_slice_value(text: &str, start: usize, end: usize) -> JsValue {
    let units: Vec<u16> = text.encode_utf16().collect();
    js_utf16_slice_units(&units, start, end)
}

/// `String(text).slice(0, maxChars) + suffix` with exact UTF-16 units.
pub fn utf16_truncate_with_suffix(text: &str, max_chars: usize, suffix: &str) -> JsValue {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return JsValue::String(text.to_string());
    }
    let mut out: Vec<u16> = units[..max_chars].to_vec();
    out.extend(suffix.encode_utf16());
    match String::from_utf16(&out) {
        Ok(joined) => JsValue::String(joined),
        Err(_) => JsValue::Utf16(out),
    }
}

/// A JSON string literal (`JSON.stringify(text)`).
pub fn quote_string(text: &str) -> String {
    let mut out = String::new();
    write_json_string(text, &mut out);
    out
}

/// JavaScript property order: integer-index keys ascending first, then the
/// remaining keys in insertion order.
fn ordered_keys(entries: &[(String, JsValue)]) -> Vec<&str> {
    let mut indexed: Vec<(u32, &str)> = entries
        .iter()
        .filter_map(|(key, _)| array_index(key).map(|index| (index, key.as_str())))
        .collect();
    indexed.sort_unstable_by_key(|(index, _)| *index);
    let mut order: Vec<&str> = indexed.into_iter().map(|(_, key)| key).collect();
    order.extend(
        entries
            .iter()
            .filter(|(key, _)| array_index(key).is_none())
            .map(|(key, _)| key.as_str()),
    );
    order
}

/// JavaScript array index (canonical decimal in `0..=2^32-2`).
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pretty_matches_json_stringify_shape() {
        let value = JsValue::from_json(&json!({
            "a": [1, 2, {"b": "x", "c": null}],
            "empty": [],
            "obj": {},
            "n": 1.5,
            "big": 1e21,
            "text": "line\n\"q\" \u{2028}"
        }));
        // `serde_json::json!` sorts its keys (no `preserve_order`); the
        // pretty writer keeps that order and applies JavaScript number/string
        // rules. The equivalent JavaScript input would have the same keys in
        // this order.
        assert_eq!(
            to_pretty(&value),
            "{\n  \"a\": [\n    1,\n    2,\n    {\n      \"b\": \"x\",\n      \"c\": null\n    }\n  ],\n  \"big\": 1e+21,\n  \"empty\": [],\n  \"n\": 1.5,\n  \"obj\": {},\n  \"text\": \"line\\n\\\"q\\\" \u{2028}\"\n}"
        );
    }

    #[test]
    fn undefined_is_omitted_from_objects_and_null_in_arrays() {
        let value = JsValue::object([
            ("a", JsValue::Undefined),
            (
                "b",
                JsValue::array([JsValue::Undefined, JsValue::Number(1.0)]),
            ),
        ]);
        assert_eq!(to_compact(&value), r#"{"b":[null,1]}"#);
        assert_eq!(to_pretty(&value), "{\n  \"b\": [\n    null,\n    1\n  ]\n}");
    }

    #[test]
    fn numbers_follow_ecmascript_rules() {
        assert_eq!(format_number(30.0), "30");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(1e21), "1e+21");
        assert_eq!(format_number(1e20), "100000000000000000000");
        assert_eq!(format_number(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(
            to_compact(&JsValue::array([
                JsValue::Number(f64::NAN),
                JsValue::Number(f64::INFINITY),
                JsValue::Number(-0.0)
            ])),
            "[null,null,0]"
        );
    }

    #[test]
    fn property_order_puts_integer_keys_first() {
        // Built in insertion order: integer-index keys come first when written.
        let value = JsValue::object([
            ("b", JsValue::Number(1.0)),
            ("2", JsValue::Number(2.0)),
            ("a", JsValue::Number(3.0)),
            ("1", JsValue::Number(4.0)),
            ("01", JsValue::Number(5.0)),
        ]);
        assert_eq!(to_compact(&value), r#"{"1":4,"2":2,"b":1,"a":3,"01":5}"#);
    }

    #[test]
    fn js_number_and_string_conversions() {
        assert_eq!(js_number(&JsValue::Null), 0.0);
        assert!(js_number(&JsValue::Undefined).is_nan());
        assert_eq!(js_number(&JsValue::String(" 12 ".into())), 12.0);
        assert_eq!(js_number(&JsValue::String("".into())), 0.0);
        assert_eq!(js_number(&JsValue::String("0x10".into())), 16.0);
        assert!(js_number(&JsValue::String("abc".into())).is_nan());
        assert_eq!(js_number(&JsValue::array([JsValue::Number(5.0)])), 5.0);
        assert_eq!(js_number(&JsValue::array([])), 0.0);
        assert!(js_number(&JsValue::object::<[(&str, JsValue); 0], &str>([])).is_nan());
        assert_eq!(js_string(&JsValue::Null), "null");
        assert_eq!(
            js_string(&JsValue::array([
                JsValue::Number(1.0),
                JsValue::Null,
                JsValue::String("x".into())
            ])),
            "1,,x"
        );
        assert_eq!(js_string(&JsValue::Number(1.5)), "1.5");
        assert_eq!(
            js_string(&JsValue::object::<[(&str, JsValue); 0], &str>([])),
            "[object Object]"
        );
    }

    #[test]
    fn round_matches_math_round() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(-0.5), 0.0);
        assert_eq!(js_round(-0.6), -1.0);
        assert_eq!(round_to(1.005, 2), 1.0);
        assert_eq!(round_to(30_000.0 / 1000.0, 2), 30.0);
    }

    #[test]
    fn string_quoting_matches_json_stringify() {
        assert_eq!(quote_string("a\"b\\c\nd\u{1}"), r#""a\"b\\c\nd\u0001""#);
        assert_eq!(quote_string("世界\u{2028}"), "\"世界\u{2028}\"");
    }
}
