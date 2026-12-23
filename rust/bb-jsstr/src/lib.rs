//! JavaScript string behavior over UTF-16 code units.
//!
//! A JavaScript string is a sequence of UTF-16 code units, while a Rust
//! `&str` is UTF-8 and cannot hold an unpaired surrogate. This crate offers
//! both views:
//!
//! * [`JsString`] stores a `Vec<u16>` and can represent any JavaScript string,
//!   including one with lone surrogates.
//! * Free functions such as [`utf16_len`], [`slice`], [`pad_start`] and
//!   [`to_json_string`] accept a valid Rust `&str` and return a [`JsString`]
//!   (or a plain `String` for JSON text).
//!
//! The observable rules are those of the ECMAScript string methods:
//!
//! * lengths, indices, slices, padding and truncation count UTF-16 code
//!   units; a non-BMP character is two units and a combining mark is one;
//! * `slice`, `charAt`, `charCodeAt`, `padStart`, `padEnd` and `repeat`
//!   convert their numeric arguments with `ToIntegerOrInfinity` /
//!   `ToLength`, so `NaN`, infinities, fractions and negative values are
//!   handled as in JavaScript;
//! * `padStart` / `padEnd` repeat the fill string and cut it at a unit
//!   boundary, which can leave a lone high surrogate;
//! * `repeat` raises the same `RangeError` for an invalid count or an
//!   over-long result where practical, and `padStart` / `padEnd` raise it for
//!   an over-long target;
//! * JSON quoting follows `JSON.stringify`: control characters, quotes,
//!   backslashes and lone surrogates are escaped; U+2028 and U+2029 are not.
//!
//! Numeric arguments are `f64` because that is the JavaScript numeric type.
//! `end` is `Option<f64>` because an omitted end argument differs from
//! `undefined` only for `slice`, where both mean "to the end".
//!
//! [`JsString::to_string_lossy`] and [`JsString::to_rust_string`] are the two
//! ways to leave the UTF-16 world: the first replaces each unpaired surrogate
//! with U+FFFD, the second returns `None` when the units are not well formed.
//! JSON text is always well formed because [`JsString::to_json_string`]
//! escapes unpaired surrogates.

#![forbid(unsafe_code)]

use std::fmt;

/// Largest string length, in UTF-16 units, that the Node runtime accepts.
///
/// `repeat` and the two padding methods use this ceiling for `RangeError`
/// ("Invalid string length"). The limit is a property of the runtime's string
/// builder; the comparison is made before any allocation.
pub const MAX_STRING_UNITS: usize = 536_870_888;

/// The ellipsis appended by [`truncate_units`] and [`JsString::truncate_units`].
const ELLIPSIS: u16 = 0x2026;

/// A JavaScript string: a sequence of UTF-16 code units.
///
/// Unlike `String`, a `JsString` can hold an unpaired surrogate, so a cut
/// through a surrogate pair, a fill string cut mid-pair, or a repeated lone
/// surrogate is represented exactly rather than replaced. The unit vector is
/// public for direct construction; the `From` implementations and
/// [`JsString::from_units`] are the usual constructors.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct JsString(pub Vec<u16>);

impl JsString {
    /// The UTF-16 code units of a valid Rust string.
    pub fn new(text: &str) -> Self {
        Self(text.encode_utf16().collect())
    }

    /// A string from raw UTF-16 code units.
    ///
    /// The units are copied. No well-formedness check is made: lone
    /// surrogates are preserved. Use [`JsString::to_rust_string`] when a
    /// `String` is required.
    pub fn from_units(units: impl AsRef<[u16]>) -> Self {
        Self(units.as_ref().to_vec())
    }

    /// The UTF-16 code units, borrowed.
    pub fn units(&self) -> &[u16] {
        &self.0
    }

    /// The UTF-16 code units, owned.
    pub fn into_units(self) -> Vec<u16> {
        self.0
    }

    /// `value.length`: the number of UTF-16 code units.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the string has no code units.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The string as a Rust `String`, or `None` if it holds a lone surrogate.
    pub fn to_rust_string(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    /// The string as a Rust `String`, replacing each lone surrogate with
    /// U+FFFD.
    ///
    /// This is the UTF-8 encoding behavior of the Node runtime: a JavaScript
    /// string written to a UTF-8 sink has its unpaired surrogates replaced.
    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }

    /// `value.slice(start, end)`.
    ///
    /// Negative values count from the end; values beyond either end are
    /// clamped; a fraction is truncated toward zero; `NaN` becomes 0 and
    /// infinities become the respective end; `end` of `None` means the end of
    /// the string. If the resolved end is at or before the resolved start, the
    /// result is empty.
    pub fn slice(&self, start: f64, end: Option<f64>) -> JsString {
        Self::from_units(self.slice_units(start, end))
    }

    /// The code units selected by `value.slice(start, end)`.
    ///
    /// The returned slice borrows this string; no allocation is made.
    pub fn slice_units(&self, start: f64, end: Option<f64>) -> &[u16] {
        let len = self.0.len();
        let start = clamp_index(start, len);
        let end = end.map_or(len, |value| clamp_index(value, len));
        if start >= end {
            return &[];
        }
        &self.0[start..end]
    }

    /// `value.charAt(index)`: a one-unit string, or the empty string when the
    /// index resolves outside the string.
    pub fn char_at(&self, index: f64) -> JsString {
        self.char_code_at(index)
            .map_or_else(Self::default, |unit| Self::from_units([unit]))
    }

    /// `value.charCodeAt(index)`: the unit at `index`, or `None` where
    /// JavaScript returns `NaN`.
    ///
    /// Fractions truncate toward zero, `NaN` is index 0, and either infinity
    /// is out of range.
    pub fn char_code_at(&self, index: f64) -> Option<u16> {
        let index = unit_index(index)?;
        self.0.get(index).copied()
    }

    /// The code unit at a unit offset, or `None` when it is out of range.
    ///
    /// This is a direct accessor; it does not perform the numeric conversion
    /// of [`JsString::char_code_at`].
    pub fn unit_at(&self, index: usize) -> Option<u16> {
        self.0.get(index).copied()
    }

    /// `value.padStart(target, fill)`.
    ///
    /// `target` is a target length in UTF-16 units and `fill` is the string
    /// to repeat. `fill` is cut at a unit boundary and repeated; if it is
    /// empty, the string is returned unchanged. The result is `Err` where
    /// JavaScript raises `RangeError` for an over-long target.
    pub fn pad_start(&self, target: f64, fill: &JsString) -> Result<JsString, JsError> {
        self.pad(target, fill, true)
    }

    /// `value.padEnd(target, fill)`; see [`JsString::pad_start`].
    pub fn pad_end(&self, target: f64, fill: &JsString) -> Result<JsString, JsError> {
        self.pad(target, fill, false)
    }

    /// `value.repeat(count)`.
    ///
    /// The count is converted with `ToIntegerOrInfinity`; `NaN` and fractions
    /// below one give the empty string, negative values and either infinity
    /// raise `RangeError` ("Invalid count value"), and a result longer than
    /// [`MAX_STRING_UNITS`] raises `RangeError` ("Invalid string length").
    /// An empty string repeats to the empty string even for a huge finite
    /// count, as in JavaScript.
    pub fn repeat(&self, count: f64) -> Result<JsString, JsError> {
        if count.is_infinite() || count.trunc() < 0.0 {
            let mut buffer = ryu_js::Buffer::new();
            let shown = buffer.format(count).to_owned();
            return Err(JsError::InvalidCount { count: shown });
        }
        let count = if count.is_nan() { 0.0 } else { count.trunc() };
        if count == 0.0 || self.0.is_empty() {
            return Ok(Self::default());
        }
        let total = count * self.0.len() as f64;
        if total > MAX_STRING_UNITS as f64 {
            return Err(JsError::InvalidStringLength);
        }
        let total = total as usize;
        let mut units = Vec::with_capacity(total);
        let copies = count as usize;
        for _ in 0..copies {
            units.extend_from_slice(&self.0);
        }
        Ok(Self(units))
    }

    /// Truncate to at most `max` UTF-16 units and append `…` when a cut is
    /// needed.
    ///
    /// This is `value.length <= max ? value : value.slice(0, Math.max(0,
    /// max - 1)) + '…'`. The length test and cut are by unit, so a cut
    /// between the halves of a surrogate pair leaves a lone high surrogate.
    /// `max` is a JavaScript number: `NaN`, negative values and fractions
    /// follow the expression above.
    pub fn truncate_units(&self, max: f64) -> JsString {
        if self.0.len() as f64 <= max {
            return self.clone();
        }
        let keep = clamp_index((max - 1.0).max(0.0), self.0.len());
        let mut units = Vec::with_capacity(keep + 1);
        units.extend_from_slice(&self.0[..keep]);
        units.push(ELLIPSIS);
        Self(units)
    }

    /// The string as a JSON string literal, as `JSON.stringify(value)` writes
    /// it.
    ///
    /// Quotes, backslashes and C0 controls are escaped, a control character
    /// below U+0020 becomes `\u00xx`, and each unpaired surrogate becomes
    /// `\udxxx`. Well-formed surrogate pairs are written as the character they
    /// encode. U+007F, U+0080, U+2028 and U+2029 are not escaped. The returned
    /// text is well-formed UTF-8 and includes the surrounding quotes.
    pub fn to_json_string(&self) -> String {
        quote_units(&self.0)
    }

    fn pad(&self, target: f64, fill: &JsString, at_start: bool) -> Result<JsString, JsError> {
        let target = to_length(target);
        let len = self.0.len();
        if target <= len as f64 || fill.0.is_empty() {
            return Ok(self.clone());
        }
        if target > MAX_STRING_UNITS as f64 {
            return Err(JsError::InvalidStringLength);
        }
        let target = target as usize;
        let padding_len = target - len;
        let mut units = Vec::with_capacity(target);
        if at_start {
            append_repeated(&mut units, &fill.0, padding_len);
            units.extend_from_slice(&self.0);
        } else {
            units.extend_from_slice(&self.0);
            append_repeated(&mut units, &fill.0, padding_len);
        }
        Ok(Self(units))
    }
}

impl From<&str> for JsString {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for JsString {
    fn from(text: String) -> Self {
        Self::new(&text)
    }
}

impl From<Vec<u16>> for JsString {
    fn from(units: Vec<u16>) -> Self {
        Self(units)
    }
}

impl From<&[u16]> for JsString {
    fn from(units: &[u16]) -> Self {
        Self(units.to_vec())
    }
}

impl AsRef<[u16]> for JsString {
    fn as_ref(&self) -> &[u16] {
        &self.0
    }
}

/// A `RangeError` raised by `repeat`, `padStart` or `padEnd`.
///
/// The message is available without the `RangeError: ` prefix through
/// [`JsError::message`], and [`JsError::name`] returns `"RangeError"`. The
/// `Display` form is the `"RangeError: message"` text the JavaScript bridge
/// uses to rebuild the error class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsError {
    /// `repeat` was given a negative count or an infinite count.
    InvalidCount {
        /// The count as `String(count)` would write it.
        count: String,
    },
    /// The requested result would be longer than [`MAX_STRING_UNITS`].
    InvalidStringLength,
}

impl JsError {
    /// The ECMAScript error class name (`"RangeError"`).
    pub fn name(&self) -> &'static str {
        "RangeError"
    }

    /// The error message without the class-name prefix.
    pub fn message(&self) -> String {
        match self {
            Self::InvalidCount { count } => format!("Invalid count value: {count}"),
            Self::InvalidStringLength => "Invalid string length".to_owned(),
        }
    }
}

impl fmt::Display for JsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.name(), self.message())
    }
}

impl std::error::Error for JsError {}

/// `value.length`: the number of UTF-16 code units in a Rust string.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// A JavaScript string from raw UTF-16 code units; see [`JsString::from_units`].
pub fn from_units(units: impl AsRef<[u16]>) -> JsString {
    JsString::from_units(units)
}

/// `value.slice(start, end)` for a Rust string; see [`JsString::slice`].
pub fn slice(text: &str, start: f64, end: Option<f64>) -> JsString {
    JsString::new(text).slice(start, end)
}

/// The code units selected by `value.slice(start, end)`; see
/// [`JsString::slice_units`].
pub fn slice_units(text: &str, start: f64, end: Option<f64>) -> Vec<u16> {
    JsString::new(text).slice_units(start, end).to_vec()
}

/// `value.charAt(index)` for a Rust string; see [`JsString::char_at`].
pub fn char_at(text: &str, index: f64) -> JsString {
    JsString::new(text).char_at(index)
}

/// `value.charCodeAt(index)` for a Rust string; see
/// [`JsString::char_code_at`].
pub fn char_code_at(text: &str, index: f64) -> Option<u16> {
    JsString::new(text).char_code_at(index)
}

/// The code unit at a unit offset of a Rust string; see
/// [`JsString::unit_at`].
pub fn unit_at(text: &str, index: usize) -> Option<u16> {
    text.encode_utf16().nth(index)
}

/// `value.padStart(target, fill)` for Rust strings; see
/// [`JsString::pad_start`].
pub fn pad_start(text: &str, target: f64, fill: &str) -> Result<JsString, JsError> {
    JsString::new(text).pad_start(target, &JsString::new(fill))
}

/// `value.padEnd(target, fill)` for Rust strings; see
/// [`JsString::pad_end`].
pub fn pad_end(text: &str, target: f64, fill: &str) -> Result<JsString, JsError> {
    JsString::new(text).pad_end(target, &JsString::new(fill))
}

/// `value.repeat(count)` for a Rust string; see [`JsString::repeat`].
pub fn repeat(text: &str, count: f64) -> Result<JsString, JsError> {
    JsString::new(text).repeat(count)
}

/// `truncate_units(value, max)` for a Rust string; see
/// [`JsString::truncate_units`].
pub fn truncate_units(text: &str, max: f64) -> JsString {
    JsString::new(text).truncate_units(max)
}

/// The JSON string literal of a Rust string; see
/// [`JsString::to_json_string`].
pub fn to_json_string(text: &str) -> String {
    quote_units(&text.encode_utf16().collect::<Vec<u16>>())
}

/// The JSON string literal of raw UTF-16 code units.
///
/// This is the entry point used by the JSON serializer; it reads the units
/// directly instead of building a [`JsString`] first. The escaping rules are
/// those of [`JsString::to_json_string`].
pub fn quote_units(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    let mut index = 0;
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
            0x00..=0x1F => {
                out.push_str("\\u");
                push_hex4(&mut out, unit);
            }
            0xD800..=0xDBFF => {
                if let Some(&low) = units.get(index + 1) {
                    if (0xDC00..=0xDFFF).contains(&low) {
                        let scalar = 0x1_0000
                            + ((u32::from(unit) - 0xD800) << 10)
                            + (u32::from(low) - 0xDC00);
                        if let Some(character) = char::from_u32(scalar) {
                            out.push(character);
                            index += 2;
                            continue;
                        }
                    }
                }
                out.push_str("\\u");
                push_hex4(&mut out, unit);
            }
            0xDC00..=0xDFFF => {
                out.push_str("\\u");
                push_hex4(&mut out, unit);
            }
            _ => {
                if let Some(character) = char::from_u32(u32::from(unit)) {
                    out.push(character);
                }
            }
        }
        index += 1;
    }
    out.push('"');
    out
}

/// `ToIntegerOrInfinity`, then `String.prototype.slice`'s clamping.
///
/// Returns an index in `0..=len`. `NaN` resolves to 0; an infinity resolves to
/// the corresponding end; a fraction truncates toward zero; a negative value
/// counts from the end and clamps at 0; a positive value clamps at `len`.
fn clamp_index(value: f64, len: usize) -> usize {
    if value.is_nan() {
        return 0;
    }
    if value == f64::INFINITY {
        return len;
    }
    if value == f64::NEG_INFINITY {
        return 0;
    }
    let integer = value.trunc();
    let len = len as f64;
    let relative = if integer < 0.0 {
        (len + integer).max(0.0)
    } else {
        integer.min(len)
    };
    relative as usize
}

/// `ToIntegerOrInfinity` followed by the `charAt` / `charCodeAt` range test.
///
/// `None` means JavaScript would return `NaN` (or `""` for `charAt`):
/// either infinity, or a resolved index outside the string. `NaN` resolves to
/// index 0, and fractions truncate toward zero.
fn unit_index(value: f64) -> Option<usize> {
    if value.is_infinite() {
        return None;
    }
    let integer = if value.is_nan() { 0.0 } else { value.trunc() };
    if integer < 0.0 {
        return None;
    }
    // Every index below 2^53 is exactly representable as f64, so the cast is
    // only reached for values that can index a real string.
    if integer >= 9_007_199_254_740_992.0 {
        return None;
    }
    Some(integer as usize)
}

/// `ToLength`: `NaN` and non-positive values become 0; a fraction truncates;
/// `+Infinity` and anything at or above 2^53 - 1 become 2^53 - 1.
fn to_length(value: f64) -> f64 {
    if value.is_nan() || value <= 0.0 {
        return 0.0;
    }
    value.trunc().min(9_007_199_254_740_991.0)
}

/// Append exactly `needed` units from `fill`, repeating it and cutting the
/// final copy at a unit boundary.
fn append_repeated(out: &mut Vec<u16>, fill: &[u16], needed: usize) {
    let full = needed / fill.len();
    for _ in 0..full {
        out.extend_from_slice(fill);
    }
    out.extend_from_slice(&fill[..needed % fill.len()]);
}

/// Lowercase four-digit hex, as JSON's `\u` escape writes it.
fn push_hex4(out: &mut String, unit: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(char::from(HEX[usize::from((unit >> 12) & 0xF)]));
    out.push(char::from(HEX[usize::from((unit >> 8) & 0xF)]));
    out.push(char::from(HEX[usize::from((unit >> 4) & 0xF)]));
    out.push(char::from(HEX[usize::from(unit & 0xF)]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_quoting_keeps_line_separators_and_escapes_surrogates() {
        let quoted = quote_units(&[0x2028, 0x2029, 0xD800, 0xDC00, 0xD800, 0x0041, 0xDC00]);
        assert_eq!(quoted, "\"\u{2028}\u{2029}\u{10000}\\ud800A\\udc00\"");
    }

    #[test]
    fn lossy_and_exact_conversions() {
        let lone = JsString::from_units([0x61, 0xD800, 0x62]);
        assert_eq!(lone.to_string_lossy(), "a\u{FFFD}b");
        assert_eq!(lone.to_rust_string(), None);
        let pair = JsString::from_units([0xD83D, 0xDE00]);
        assert_eq!(pair.to_rust_string().as_deref(), Some("\u{1F600}"));
        assert_eq!(pair.len(), 2);
        assert_eq!(pair.units(), &[0xD83D, 0xDE00]);
    }

    #[test]
    fn to_length_and_unit_index_edges() {
        assert_eq!(to_length(f64::NAN), 0.0);
        assert_eq!(to_length(-0.5), 0.0);
        assert_eq!(to_length(2.9), 2.0);
        assert_eq!(to_length(f64::INFINITY), 9_007_199_254_740_991.0);
        assert_eq!(to_length(1e21), 9_007_199_254_740_991.0);
        let value = JsString::from_units([0xD83D, 0xDE00, 0x61]);
        assert_eq!(value.char_code_at(f64::NAN), Some(0xD83D));
        assert_eq!(value.char_code_at(-0.5), Some(0xD83D));
        assert_eq!(value.char_code_at(1.9), Some(0xDE00));
        assert_eq!(value.char_code_at(-1.0), None);
        assert_eq!(value.char_code_at(f64::INFINITY), None);
        assert_eq!(value.char_code_at(f64::NEG_INFINITY), None);
    }
}
