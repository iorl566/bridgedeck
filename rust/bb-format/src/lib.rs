//! Pure Rust port of the formatting helpers in `cli/lib/format.mjs`.
//!
//! The functions keep the observable behavior of the JavaScript module:
//! display widths are summed over code points with a fixed wide-character
//! table, truncation counts and slices UTF-16 code units, durations and byte
//! sizes use ECMAScript number formatting (`toFixed`, `Math.round` ties toward
//! positive infinity), and timestamps are rendered in local time.
//!
//! Inputs are typed. Text inputs are Rust UTF-8 strings, so they cannot carry
//! unpaired surrogates; numbers are `f64` and follow JavaScript `Number`
//! arithmetic, including `NaN`, infinities, `-0`, and fractions. Widths and
//! truncation caps are `usize`, because the original callers pass non-negative
//! integer cell counts and caps.

#![forbid(unsafe_code)]

use std::env;

use chrono::{Datelike, Local, TimeZone, Timelike, Utc};
use chrono_tz::Tz;

/// Smallest and largest timestamps (inclusive) a JavaScript `Date` accepts.
const JS_DATE_LIMIT_MS: f64 = 8_640_000_000_000_000.0;

/// What the original renders for an invalid `Date` (`getFullYear()` and the
/// other getters return `NaN`, and `String(NaN).padStart(2, '0')` is `"NaN"`).
const INVALID_DATE: &str = "NaN-NaN-NaN NaN:NaN:NaN";

/// Display width of the wide code-point ranges hard-coded in the original.
fn code_point_width(code: u32) -> usize {
    let wide = code >= 0x1100
        && (code <= 0x115f
            || (0x2e80..=0xa4cf).contains(&code)
            || (0xac00..=0xd7a3).contains(&code)
            || (0xf900..=0xfaff).contains(&code)
            || (0xfe30..=0xfe4f).contains(&code)
            || (0xff00..=0xff60).contains(&code)
            || (0xffe0..=0xffe6).contains(&code)
            || (0x1f300..=0x1f9ff).contains(&code));
    if wide {
        2
    } else {
        1
    }
}

/// Display width of the first code point of `ch`: 2 for the wide ranges and 1
/// otherwise, mirroring `ch.codePointAt(0)`.
///
/// Only the first code point is inspected, as in the original. An empty string
/// has no code point and yields 1, matching `undefined >= 0x1100` being false.
pub fn char_width(ch: &str) -> usize {
    match ch.chars().next() {
        Some(character) => code_point_width(character as u32),
        None => 1,
    }
}

/// Sum of the display widths of every code point in `text`.
///
/// Iteration is by code point (`for...of` in JavaScript), not by UTF-16 code
/// unit and not by grapheme cluster: a surrogate pair is one code point, while
/// a ZWJ sequence, a variation selector, and a skin-tone modifier each count
/// as separate code points.
pub fn text_width(text: &str) -> usize {
    text.chars().map(|ch| code_point_width(ch as u32)).sum()
}

/// Pad `text` on the right with spaces until its display width reaches `width`.
///
/// Padding is by display cell, not by character or byte: a wide character is
/// two cells. A `width` at or below the current display width adds nothing.
pub fn pad_end_width(text: &str, width: usize) -> String {
    let padding = width.saturating_sub(text_width(text));
    let mut padded = String::with_capacity(text.len() + padding);
    padded.push_str(text);
    padded.push_str(&" ".repeat(padding));
    padded
}

/// Truncate `text` to at most `max` UTF-16 code units and append `…`.
///
/// The length check and the cut are by UTF-16 code unit, exactly like
/// `value.length` and `value.slice(0, Math.max(0, max - 1))`. Truncation only
/// happens when the text is longer than `max`, and the result always ends in
/// `…`; `max` of 0 or 1 leaves just the ellipsis for any non-empty text.
///
/// When the cut falls between the two code units of a surrogate pair, the
/// original returns a string with a lone high surrogate. Rust's `String` cannot
/// hold that value, so this display-oriented function replaces it with U+FFFD,
/// which is also what the original emits when such a string is encoded as
/// UTF-8. Use [`truncate_text_utf16`] to obtain the exact code units instead.
pub fn truncate_text(text: &str, max: usize) -> String {
    String::from_utf16_lossy(&truncate_text_utf16(text, max))
}

/// Exact UTF-16 result of the original `truncateText`, including a lone high
/// surrogate when the cut splits a surrogate pair.
///
/// This is the representation to use when the truncated value is handed to a
/// JavaScript string layer or compared with the original's return value. The
/// result is a slice of UTF-16 code units followed by `0x2026` (`…`) whenever
/// truncation happened; otherwise it is the input's code units unchanged.
pub fn truncate_text_utf16(text: &str, max: usize) -> Vec<u16> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max {
        return units;
    }
    let keep = max.saturating_sub(1);
    let mut truncated = Vec::with_capacity(keep + 1);
    truncated.extend_from_slice(&units[..keep]);
    truncated.push(0x2026);
    truncated
}

/// JavaScript `String.prototype.trimEnd` whitespace.
///
/// Rust's `char::is_whitespace` differs for U+0085 (trimmed by Rust, kept by
/// JavaScript) and U+FEFF (kept by Rust, trimmed by JavaScript).
fn is_js_trim_end_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000d}'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

fn trim_end_js(text: &str) -> &str {
    text.trim_end_matches(is_js_trim_end_whitespace)
}

/// Render one table row from its cells, using the column widths that exist.
///
/// Cells past the last header have no width (the original passes `undefined`
/// to `padEndWidth`, which adds nothing), and rows shorter than the header
/// simply omit the missing cells. Both behaviors are preserved.
fn render_row<'a>(cells: impl Iterator<Item = &'a str>, widths: &[usize]) -> String {
    let mut line = String::new();
    for (index, cell) in cells.enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        match widths.get(index) {
            Some(width) => line.push_str(&pad_end_width(cell, *width)),
            None => line.push_str(cell),
        }
    }
    trim_end_js(&line).to_string()
}

/// Render a simple monospaced table aligned by display width.
///
/// `headers` names the columns, and every row is a list of cells. The output is
/// empty when `rows` is empty, even if headers are present. Otherwise it is the
/// header line, a line of `-` per column, and one line per row, joined by
/// newlines. Each line is padded by display width, cells are separated by two
/// spaces, and trailing JavaScript whitespace is removed.
///
/// The original coerces headers and cells with `String(...)`; this crate takes
/// already-rendered strings. Several odd shapes are intentional and preserved:
/// an empty header list still renders the data rows, rows may have more or
/// fewer cells than headers, and a zero-width column contributes an empty
/// separator cell.
pub fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            rows.iter().fold(text_width(header), |width, row| {
                let cell = row.get(index).map(String::as_str).unwrap_or("");
                width.max(text_width(cell))
            })
        })
        .collect();
    let separators: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(render_row(headers.iter().copied(), &widths));
    lines.push(render_row(separators.iter().map(String::as_str), &widths));
    for row in rows {
        lines.push(render_row(row.iter().map(String::as_str), &widths));
    }
    lines.join("\n")
}

/// ECMAScript `Number::toString` (including `NaN`, `Infinity`, `-0` and the
/// `1e21` / `1e-7` exponent thresholds).
fn js_number(value: f64) -> String {
    let mut buffer = ryu_js::Buffer::new();
    buffer.format(value).to_string()
}

/// ECMAScript `Number.prototype.toFixed(1)`, which rounds the exact binary
/// value, not a decimal approximation: ties go away from zero for the exact
/// value (`1.25` -> `"1.3"`), while a value such as `2.55` is really
/// `2.549999...` and becomes `"2.5"`. Values with `|value| >= 1e21` use
/// `ToString` as the specification requires.
fn js_fixed_1(value: f64) -> String {
    let mut buffer = ryu_js::Buffer::new();
    buffer.format_to_fixed(value, 1).to_string()
}

/// JavaScript `Math.round`: ties toward positive infinity (`Math.round(-0.5)`
/// is `-0`, `Math.round(-2.5)` is `-2`), unlike Rust's `f64::round`.
fn js_round(value: f64) -> f64 {
    if value.is_nan() || value.is_infinite() || value == 0.0 {
        return value;
    }
    if value.abs() >= 4_503_599_627_370_496.0 {
        // Above 2^52 every f64 is already an integer.
        return value;
    }
    if (0.0..0.5).contains(&value) {
        return 0.0;
    }
    if (-0.5..0.0).contains(&value) {
        return -0.0;
    }
    (value + 0.5).floor()
}

/// JavaScript truthiness for a number: zero, `-0`, and `NaN` are false.
fn js_truthy_number(value: f64) -> bool {
    value != 0.0 && !value.is_nan()
}

/// `Math.max(0, value)`, including `Math.max(0, NaN) == NaN`.
fn js_max_zero(value: f64) -> f64 {
    if value.is_nan() || value > 0.0 {
        value
    } else {
        0.0
    }
}

/// `Number(value) || 0`: `NaN`, `0`, and `-0` become positive zero.
fn number_or_zero(value: f64) -> f64 {
    if value.is_nan() || value == 0.0 {
        0.0
    } else {
        value
    }
}

/// Human-readable uptime: `65s` -> `1m 5s`, `90061000` -> `1d 1h 1m`.
///
/// The number is milliseconds. The value is floored to whole seconds and
/// clamped at zero. The three upper branches keep the original's exact
/// precision and omissions: days show hours and minutes, hours show minutes,
/// and minutes show seconds. A `NaN` input propagates to `"NaNs"`, while
/// `Infinity` becomes `"Infinityd NaNh NaNm"`, matching JavaScript arithmetic.
pub fn format_uptime(ms: f64) -> String {
    let total = js_max_zero((ms / 1000.0).floor());
    let days = (total / 86_400.0).floor();
    let hours = ((total % 86_400.0) / 3600.0).floor();
    let minutes = ((total % 3600.0) / 60.0).floor();
    let seconds = total % 60.0;
    if js_truthy_number(days) {
        return format!(
            "{}d {}h {}m",
            js_number(days),
            js_number(hours),
            js_number(minutes)
        );
    }
    if js_truthy_number(hours) {
        return format!("{}h {}m", js_number(hours), js_number(minutes));
    }
    if js_truthy_number(minutes) {
        return format!("{}m {}s", js_number(minutes), js_number(seconds));
    }
    format!("{}s", js_number(seconds))
}

/// The timezone named by `TZ`, when it is a known IANA zone.
///
/// A leading `:` (the POSIX form) is accepted. Other POSIX rule strings and
/// unknown names fall back to the operating system's local zone.
fn timezone_from_env() -> Option<Tz> {
    let raw = env::var("TZ").ok()?;
    let name = raw.strip_prefix(':').unwrap_or(raw.as_str());
    name.parse::<Tz>().ok()
}

fn now_ms() -> f64 {
    Utc::now().timestamp_millis() as f64
}

/// Render a timestamp as local time `YYYY-MM-DD HH:mm:ss`.
///
/// `ts_ms` is milliseconds since the Unix epoch, like a JavaScript `Date` time
/// value. A zero, `-0`, or `NaN` value means "now", mirroring
/// `Number(ts) || Date.now()`; a non-zero fraction is truncated toward zero
/// before conversion (the sub-second part is not displayed). The value is
/// rendered in the IANA zone named by `TZ` (a leading `:` is accepted),
/// falling back to the operating system's local zone when `TZ` is unset or not
/// an IANA zone. This is the same zone selection the JavaScript module sees
/// when `TZ` is set.
///
/// The year is not zero-padded, matching `getFullYear()` (year 999 renders as
/// `999`); the other fields are two digits. Timestamps outside the JavaScript
/// `Date` range render as `NaN-NaN-NaN NaN:NaN:NaN`, as an invalid `Date` does.
/// The date library's calendar covers roughly years -262,000 to 262,000, so
/// valid JavaScript timestamps beyond that (the JavaScript range reaches about
/// year 275,760 at the top and -271,821 at the bottom) also render as the
/// invalid-date sentinel; practical timestamps are well inside both ranges.
pub fn format_time(ts_ms: f64) -> String {
    let effective = if ts_ms == 0.0 || ts_ms.is_nan() {
        now_ms()
    } else {
        ts_ms
    };
    if !effective.is_finite() || effective.abs() > JS_DATE_LIMIT_MS {
        return INVALID_DATE.to_string();
    }
    let millis = effective.trunc() as i64;
    let utc = match Utc.timestamp_millis_opt(millis).single() {
        Some(utc) => utc,
        None => return INVALID_DATE.to_string(),
    };
    let parts = match timezone_from_env() {
        Some(zone) => {
            let local = utc.with_timezone(&zone);
            (
                local.year(),
                local.month(),
                local.day(),
                local.hour(),
                local.minute(),
                local.second(),
            )
        }
        None => {
            let local = match Local.timestamp_millis_opt(millis).single() {
                Some(local) => local,
                None => return INVALID_DATE.to_string(),
            };
            (
                local.year(),
                local.month(),
                local.day(),
                local.hour(),
                local.minute(),
                local.second(),
            )
        }
    };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        parts.0, parts.1, parts.2, parts.3, parts.4, parts.5
    )
}

/// Human-readable remaining lease time.
///
/// The number is milliseconds, clamped at zero (`NaN`, `-0`, negative values,
/// and negative infinity all become `"0s"`). Below one second the raw millisecond
/// count is printed; below one minute the value is shown in seconds with one
/// decimal via `toFixed(1)`; from one minute on it is whole minutes plus rounded
/// seconds. Rounding uses `Math.round`, so 59.5 seconds rounds to 60 and the
/// result can be `"1m60s"`; that edge is preserved.
///
/// The raw and minute branches use ECMAScript `ToString`, so values such as
/// `1e-7` render as `"1e-7ms"` rather than Rust's decimal expansion.
pub fn format_lease(ms: f64) -> String {
    let value = js_max_zero(number_or_zero(ms));
    if value == 0.0 {
        return "0s".to_string();
    }
    if value < 1000.0 {
        return format!("{}ms", js_number(value));
    }
    if value < 60_000.0 {
        return format!("{}s", js_fixed_1(value / 1000.0));
    }
    let minutes = (value / 60_000.0).floor();
    let seconds = js_round((value % 60_000.0) / 1000.0);
    let mut rendered = format!("{}m", js_number(minutes));
    if js_truthy_number(seconds) {
        rendered.push_str(&js_number(seconds));
        rendered.push('s');
    }
    rendered
}

/// Human-readable byte count using binary units.
///
/// `NaN` and `-0` become zero (`Number(bytes) || 0`), and negative values stay
/// in the byte branch (`-1024` -> `"-1024 B"`), exactly as in the original.
/// Values below 1024 print whole bytes; below 1024 * 1024 print kilobytes with
/// one decimal via `toFixed(1)`; everything else prints megabytes with one
/// decimal. The decimal formatting keeps the exact binary rounding of
/// `toFixed(1)`, and `1e300` uses ECMAScript's exponent spelling.
pub fn format_bytes(bytes: f64) -> String {
    let n = number_or_zero(bytes);
    if n < 1024.0 {
        return format!("{} B", js_number(n));
    }
    if n < 1_048_576.0 {
        return format!("{} KB", js_fixed_1(n / 1024.0));
    }
    format!("{} MB", js_fixed_1(n / 1_048_576.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_table_boundaries_match_the_original_ranges() {
        assert_eq!(char_width("\u{10ff}"), 1);
        assert_eq!(char_width("\u{1100}"), 2);
        assert_eq!(char_width("\u{115f}"), 2);
        assert_eq!(char_width("\u{1160}"), 1);
        assert_eq!(char_width("\u{2e7f}"), 1);
        assert_eq!(char_width("\u{2e80}"), 2);
        assert_eq!(char_width("\u{a4cf}"), 2);
        assert_eq!(char_width("\u{a4d0}"), 1);
        assert_eq!(char_width("\u{abff}"), 1);
        assert_eq!(char_width("\u{ac00}"), 2);
        assert_eq!(char_width("\u{d7a3}"), 2);
        assert_eq!(char_width("\u{d7a4}"), 1);
        assert_eq!(char_width("\u{f8ff}"), 1);
        assert_eq!(char_width("\u{f900}"), 2);
        assert_eq!(char_width("\u{faff}"), 2);
        assert_eq!(char_width("\u{fb00}"), 1);
        assert_eq!(char_width("\u{fe2f}"), 1);
        assert_eq!(char_width("\u{fe30}"), 2);
        assert_eq!(char_width("\u{fe4f}"), 2);
        assert_eq!(char_width("\u{fe50}"), 1);
        assert_eq!(char_width("\u{feff}"), 1);
        assert_eq!(char_width("\u{ff00}"), 2);
        assert_eq!(char_width("\u{ff60}"), 2);
        assert_eq!(char_width("\u{ff61}"), 1);
        assert_eq!(char_width("\u{ffdf}"), 1);
        assert_eq!(char_width("\u{ffe0}"), 2);
        assert_eq!(char_width("\u{ffe6}"), 2);
        assert_eq!(char_width("\u{ffe7}"), 1);
        assert_eq!(char_width("\u{1f2ff}"), 1);
        assert_eq!(char_width("\u{1f300}"), 2);
        assert_eq!(char_width("\u{1f9ff}"), 2);
        assert_eq!(char_width("\u{1fa00}"), 1);
    }

    #[test]
    fn char_width_uses_only_the_first_code_point() {
        assert_eq!(char_width(""), 1);
        assert_eq!(char_width("ab"), 1);
        assert_eq!(char_width("中a"), 2);
        assert_eq!(char_width("😀a"), 2);
        assert_eq!(char_width("\u{1f1e8}"), 1);
    }

    #[test]
    fn text_width_sums_code_points_not_graphemes() {
        assert_eq!(text_width(""), 0);
        assert_eq!(text_width("中文"), 4);
        assert_eq!(text_width("😀"), 2);
        assert_eq!(text_width("👨‍👩‍👧"), 8);
        assert_eq!(text_width("🇨🇳"), 2);
        assert_eq!(text_width("e\u{301}"), 2);
    }

    #[test]
    fn truncation_keeps_utf16_units_and_lossy_display_text() {
        assert_eq!(truncate_text("abc", 3), "abc");
        assert_eq!(truncate_text("abc", 2), "a…");
        assert_eq!(truncate_text("abc", 0), "…");
        // A cut after one UTF-16 unit of a surrogate pair keeps the high half.
        assert_eq!(truncate_text_utf16("😀abc", 2), [0xd83d, 0x2026]);
        assert_eq!(truncate_text("😀abc", 2), "\u{fffd}…");
        assert_eq!(truncate_text_utf16("😀abc", 3), [0xd83d, 0xde00, 0x2026]);
        assert_eq!(truncate_text("😀abc", 3), "😀…");
        assert_eq!(truncate_text("😀", 1), "…");
    }

    #[test]
    fn trim_end_uses_the_javascript_whitespace_set() {
        assert_eq!(trim_end_js("a\u{feff} "), "a");
        assert_eq!(trim_end_js("b\u{85} "), "b\u{85}");
        assert_eq!(trim_end_js("c\u{a0}"), "c");
        assert_eq!(trim_end_js("d\u{3000}"), "d");
        assert_eq!(trim_end_js("e\u{200b} "), "e\u{200b}");
    }

    #[test]
    fn js_round_matches_ties_and_special_values() {
        assert_eq!(js_round(0.5), 1.0);
        assert_eq!(js_round(-0.5), 0.0);
        assert!(js_round(-0.5).is_sign_negative());
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(59.5), 60.0);
        assert_eq!(js_round(0.499_999_999_999_999_94), 0.0);
        assert!(js_round(f64::NAN).is_nan());
        assert_eq!(js_round(f64::INFINITY), f64::INFINITY);
    }

    #[test]
    fn fixed_rounding_matches_javascript_ties_and_binary_values() {
        assert_eq!(js_fixed_1(1.25), "1.3");
        assert_eq!(js_fixed_1(-1.25), "-1.3");
        assert_eq!(js_fixed_1(2.55), "2.5");
        assert_eq!(js_fixed_1(1.005), "1.0");
        assert_eq!(js_fixed_1(0.25), "0.3");
        assert_eq!(js_fixed_1(-0.0), "0.0");
        assert_eq!(js_fixed_1(f64::NAN), "NaN");
        assert_eq!(js_fixed_1(f64::INFINITY), "Infinity");
    }

    #[test]
    fn number_to_string_uses_javascript_spellings() {
        assert_eq!(js_number(-0.0), "0");
        assert_eq!(js_number(1e-7), "1e-7");
        assert_eq!(js_number(0.000_001), "0.000001");
        assert_eq!(js_number(1e21), "1e+21");
        assert_eq!(js_number(953_674_316_406_250.0), "953674316406250");
        assert_eq!(js_number(f64::NAN), "NaN");
        assert_eq!(js_number(f64::INFINITY), "Infinity");
        assert_eq!(js_number(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn uptime_and_lease_keep_javascript_truthiness_edges() {
        assert_eq!(format_uptime(f64::NAN), "NaNs");
        assert_eq!(format_uptime(f64::INFINITY), "Infinityd NaNh NaNm");
        assert_eq!(format_uptime(f64::NEG_INFINITY), "0s");
        assert_eq!(format_lease(-0.0), "0s");
        assert_eq!(format_lease(f64::NAN), "0s");
        assert_eq!(format_lease(f64::INFINITY), "Infinitym");
        assert_eq!(format_lease(119_500.0), "1m60s");
    }

    #[test]
    fn bytes_keep_javascript_clamping_edges() {
        assert_eq!(format_bytes(f64::NAN), "0 B");
        assert_eq!(format_bytes(-0.0), "0 B");
        assert_eq!(format_bytes(-1024.0), "-1024 B");
        assert_eq!(format_bytes(f64::INFINITY), "Infinity MB");
        assert_eq!(format_bytes(f64::NEG_INFINITY), "-Infinity B");
        assert_eq!(format_bytes(1e21), "953674316406250.0 MB");
    }
}
