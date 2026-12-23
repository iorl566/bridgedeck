//! Order-preserving JSON parser.
//!
//! Trace files are parsed with this parser (not a sorted map) because the
//! viewer reports the trace's `sampling` / `spanExport` / `exportBudget`
//! objects back in `--json` output: those are pass-through values, so their
//! key order must match the file. Numbers are read as IEEE-754 doubles with
//! Rust's correctly-rounded decimal parser, the same value `JSON.parse`
//! produces. Duplicate object keys keep the first position and the last value,
//! like `JSON.parse`.

use crate::js::JsValue;

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

fn error_at(bytes: &[u8], pos: usize) -> String {
    match bytes.get(pos) {
        None => "Unexpected end of JSON input".to_string(),
        Some(byte) => format!(
            "Unexpected token '{}' in JSON at position {pos}",
            *byte as char
        ),
    }
}

/// Parse JSON text into an ordered [`JsValue`].
pub fn parse_json(text: &str) -> Result<JsValue, String> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    parser.skip_ws();
    if parser.pos >= parser.bytes.len() {
        return Err("Unexpected end of JSON input".to_string());
    }
    let value = parser.value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(error_at(parser.bytes, parser.pos));
    }
    Ok(value)
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while let Some(byte) = self.bytes.get(self.pos) {
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn value(&mut self) -> Result<JsValue, String> {
        self.skip_ws();
        let Some(&byte) = self.bytes.get(self.pos) else {
            return Err("Unexpected end of JSON input".to_string());
        };
        match byte {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(JsValue::String),
            b't' => self.keyword("true", JsValue::Bool(true)),
            b'f' => self.keyword("false", JsValue::Bool(false)),
            b'n' => self.keyword("null", JsValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(error_at(self.bytes, self.pos)),
        }
    }

    fn keyword(&mut self, text: &str, value: JsValue) -> Result<JsValue, String> {
        if self.bytes[self.pos..].starts_with(text.as_bytes()) {
            self.pos += text.len();
            Ok(value)
        } else {
            Err(error_at(self.bytes, self.pos))
        }
    }

    fn number(&mut self) -> Result<JsValue, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(byte) if byte.is_ascii_digit() => {
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            _ => return Err(error_at(self.bytes, self.pos)),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return Err(error_at(self.bytes, self.pos));
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return Err(error_at(self.bytes, self.pos));
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        let token = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| error_at(self.bytes, start))?;
        let value = token
            .parse::<f64>()
            .map_err(|_| format!("Invalid number {token} in JSON"))?;
        Ok(JsValue::Number(value))
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let Some(slice) = self.bytes.get(self.pos..self.pos + 4) else {
            return Err("Unexpected end of JSON input".to_string());
        };
        let text = std::str::from_utf8(slice).map_err(|_| error_at(self.bytes, self.pos))?;
        let value = u16::from_str_radix(text, 16).map_err(|_| error_at(self.bytes, self.pos))?;
        self.pos += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, String> {
        // Opening quote already checked by the caller.
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(&byte) = self.bytes.get(self.pos) else {
                return Err("Unterminated string in JSON".to_string());
            };
            match byte {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let Some(&escape) = self.bytes.get(self.pos) else {
                        return Err("Unexpected end of JSON input".to_string());
                    };
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xD800..=0xDBFF).contains(&first) {
                                // A high surrogate followed by a low one is one
                                // code point; a lone surrogate becomes U+FFFD.
                                let mark = self.pos;
                                if self.bytes.get(self.pos) == Some(&b'\\')
                                    && self.bytes.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let second = self.hex4()?;
                                    if (0xDC00..=0xDFFF).contains(&second) {
                                        let code = 0x10000
                                            + ((u32::from(first) - 0xD800) << 10)
                                            + (u32::from(second) - 0xDC00);
                                        out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                                        continue;
                                    }
                                    self.pos = mark;
                                }
                                out.push('\u{FFFD}');
                            } else if (0xDC00..=0xDFFF).contains(&first) {
                                out.push('\u{FFFD}');
                            } else {
                                out.push(char::from_u32(u32::from(first)).unwrap_or('\u{FFFD}'));
                            }
                        }
                        _ => return Err(error_at(self.bytes, self.pos - 1)),
                    }
                }
                0x00..=0x1F => return Err(error_at(self.bytes, self.pos)),
                _ => {
                    // Copy one UTF-8 scalar value.
                    let start = self.pos;
                    let width = utf8_width(byte);
                    let end = start + width;
                    if end > self.bytes.len() {
                        return Err("Unexpected end of JSON input".to_string());
                    }
                    let text = std::str::from_utf8(&self.bytes[start..end])
                        .map_err(|_| error_at(self.bytes, start))?;
                    out.push_str(text);
                    self.pos = end;
                }
            }
        }
    }

    fn array(&mut self) -> Result<JsValue, String> {
        self.pos += 1;
        let mut items: Vec<JsValue> = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsValue::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsValue::Array(items));
                }
                _ => return Err(error_at(self.bytes, self.pos)),
            }
        }
    }

    fn object(&mut self) -> Result<JsValue, String> {
        self.pos += 1;
        let mut object = JsValue::Object(Vec::new());
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(object);
        }
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(error_at(self.bytes, self.pos));
            }
            let key = self.string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(error_at(self.bytes, self.pos));
            }
            self.pos += 1;
            let value = self.value()?;
            object.insert(key, value);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(object);
                }
                _ => return Err(error_at(self.bytes, self.pos)),
            }
        }
    }
}

fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::{to_compact, to_pretty};

    #[test]
    fn preserves_key_order_and_formats_numbers() {
        // Parsing keeps insertion order; writing applies JavaScript property
        // order (integer-index keys first).
        let value =
            parse_json(r#"{"b":1,"2":2.5,"a":[true,null,-0],"nested":{"z":"x","1":"y"}}"#).unwrap();
        assert_eq!(
            to_compact(&value),
            r#"{"2":2.5,"b":1,"a":[true,null,0],"nested":{"1":"y","z":"x"}}"#
        );
        let value = parse_json("{\n  \"purpose\": \"a\",\n  \"states\": []\n}\n").unwrap();
        assert_eq!(
            to_pretty(&value),
            "{\n  \"purpose\": \"a\",\n  \"states\": []\n}"
        );
    }

    #[test]
    fn decodes_escapes_and_surrogate_pairs() {
        let value = parse_json(r#""line\n\u4e16\u754c\ud83d\ude00 \"q\" \\ \/""#).unwrap();
        assert_eq!(value.as_str(), Some("line\n世界😀 \"q\" \\ /"));
        assert_eq!(parse_json("1e3").unwrap().as_f64(), Some(1000.0));
        assert!(parse_json("{not json").is_err());
        assert!(parse_json("").is_err());
        assert!(parse_json("[1,]").is_err());
    }

    #[test]
    fn duplicate_keys_keep_first_position_last_value() {
        let value = parse_json(r#"{"a":1,"b":2,"a":3}"#).unwrap();
        assert_eq!(to_compact(&value), r#"{"a":3,"b":2}"#);
    }
}
