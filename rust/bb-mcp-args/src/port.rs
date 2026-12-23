//! The Rust port of `mcp/tool-args.mjs`.
//!
//! Behaviour is recorded from the original under `cases.jsonl`; the functions below keep
//! JavaScript's value model (undefined / NaN / -0 / lone surrogates / UTF-16 lengths and
//! property order) instead of Rust's.

#![forbid(unsafe_code)]

use crate::js;
use crate::utf16;
use serde_json::{Map, Value};

const MISSING: &str = "E_ARG_MISSING";
const TYPE: &str = "E_ARG_TYPE";
const ENUM: &str = "E_ARG_ENUM";
const RANGE: &str = "E_ARG_RANGE";
const UNEXPECTED: &str = "E_ARG_UNEXPECTED";

fn undefined() -> Value {
    js::undefined()
}

fn is_undefined(value: &Value) -> bool {
    js::is_undefined(value)
}

/// A plain object that happened to look like a marker is escaped under `$object` on the wire.
fn decode_plain(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(decode_plain).collect()),
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(inner) = map.get("$object") {
                    return decode_plain(inner);
                }
            }
            let mut out = Map::new();
            for (key, item) in map {
                out.insert(key.clone(), decode_plain(item));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn as_number(value: &Value) -> Option<f64> {
    js::as_number(value)
}

fn string_units(value: &Value) -> Option<Vec<u16>> {
    js::string_units(value)
}

fn is_integer(value: &Value) -> bool {
    match value {
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|n| n.is_finite() && n.fract() == 0.0),
        Value::Object(map) if map.len() == 1 => {
            matches!(map.get("$num").and_then(Value::as_str), Some("-0"))
        }
        _ => false,
    }
}

fn js_type(value: &Value) -> String {
    if is_undefined(value) {
        return "undefined".into();
    }
    match value {
        Value::Null => "null".into(),
        Value::Bool(_) => "boolean".into(),
        Value::String(_) => "string".into(),
        Value::Array(_) => "array".into(),
        Value::Number(_) => {
            if is_integer(value) {
                "integer".into()
            } else {
                "number".into()
            }
        }
        Value::Object(map) => {
            if map.len() == 1 {
                if map.contains_key("$utf16") {
                    return "string".into();
                }
                if map.contains_key("$num") {
                    return if is_integer(value) {
                        "integer".into()
                    } else {
                        "number".into()
                    };
                }
                if map.contains_key("$bigint") {
                    return "bigint".into();
                }
                if map.contains_key("$regexp")
                    || map.contains_key("$date")
                    || map.contains_key("$bytes")
                    || map.contains_key("$buffer")
                    || map.contains_key("$map")
                    || map.contains_key("$set")
                {
                    return "object".into();
                }
            }
            "object".into()
        }
    }
}

fn js_truthy(value: &Value) -> bool {
    if is_undefined(value) {
        return false;
    }
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::Array(_) => true,
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(text) = map.get("$num").and_then(Value::as_str) {
                    return match text {
                        "NaN" | "-0" => false,
                        "Infinity" | "-Infinity" => true,
                        _ => text.parse::<f64>().is_ok_and(|n| n != 0.0),
                    };
                }
                if map.contains_key("$undefined") {
                    return false;
                }
                if let Some(text) = map.get("$bigint").and_then(Value::as_str) {
                    return text != "0";
                }
            }
            true
        }
    }
}

fn js_to_number(value: &Value) -> f64 {
    if is_undefined(value) {
        return f64::NAN;
    }
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => parse_number(text),
        Value::Array(_) => parse_number(&js_to_string(value)),
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(number) = as_number(value) {
                    return number;
                }
                if let Some(text) = map.get("$bigint").and_then(Value::as_str) {
                    return text.parse::<f64>().unwrap_or(f64::NAN);
                }
            }
            if map.is_empty() {
                return 0.0;
            }
            parse_number(&js_to_string(value))
        }
    }
}

/// JS `Number(string)` for the shapes reached here: trimmed decimal/hex/Infinity, empty -> 0.
fn parse_number(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).map_or(f64::NAN, |n| n as f64);
    }
    if let Some(oct) = trimmed.strip_prefix("0o").or_else(|| trimmed.strip_prefix("0O")) {
        return u64::from_str_radix(oct, 8).map_or(f64::NAN, |n| n as f64);
    }
    if let Some(bin) = trimmed.strip_prefix("0b").or_else(|| trimmed.strip_prefix("0B")) {
        return u64::from_str_radix(bin, 2).map_or(f64::NAN, |n| n as f64);
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// JS `String(value)` (the `+` operand coercion).
fn js_to_string(value: &Value) -> String {
    if is_undefined(value) {
        return "undefined".into();
    }
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.as_f64().map_or("NaN".into(), js::number_to_string),
        Value::Array(_) => {
            let items = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
            items
                .iter()
                .map(|item| {
                    if is_undefined(item) || matches!(item, Value::Null) {
                        String::new()
                    } else {
                        js_to_string(item)
                    }
                })
                .collect::<Vec<_>>()
                .join(",")
        }
        Value::Object(map) => {
            if let Some(units) = string_units(value) {
                return String::from_utf16_lossy(&units);
            }
            if let Some(number) = as_number(value) {
                return js::number_to_string(number);
            }
            if let Some(text) = map.get("$bigint").and_then(Value::as_str) {
                return text.to_string();
            }
            if map.len() == 1 && map.contains_key("$undefined") {
                return "undefined".into();
            }
            "[object Object]".into()
        }
    }
}

/// JS `JSON.stringify` for the value shapes reached here (strings keep UTF-16 code units and
/// lone surrogates exactly as V8 writes them).
fn json_stringify(value: &Value) -> Option<String> {
    if is_undefined(value) {
        return None;
    }
    match value {
        Value::Null => Some("null".into()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::String(text) => Some(quote_units(&utf16::units(text))),
        Value::Number(number) => Some(match number.as_f64() {
            Some(n) if n.is_finite() => js::number_to_string(n),
            _ => "null".into(),
        }),
        Value::Array(items) => Some(format!(
            "[{}]",
            items
                .iter()
                .map(|item| json_stringify(item).unwrap_or_else(|| "null".into()))
                .collect::<Vec<_>>()
                .join(",")
        )),
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(units) = string_units(value) {
                    return Some(quote_units(&units));
                }
                if let Some(number) = as_number(value) {
                    return Some(if number.is_finite() {
                        js::number_to_string(number)
                    } else {
                        "null".into()
                    });
                }
                if map.contains_key("$undefined") {
                    return None;
                }
                if let Some(iso) = map.get("$date").and_then(Value::as_str) {
                    return Some(quote_units(&utf16::units(iso)));
                }
                if map.contains_key("$regexp") || map.contains_key("$map") || map.contains_key("$set") {
                    return Some("{}".into());
                }
                if let Some(bytes) = map.get("$bytes").and_then(Value::as_array) {
                    let fields = bytes
                        .iter()
                        .enumerate()
                        .map(|(i, byte)| format!("\"{i}\":{}", js_to_string(byte)))
                        .collect::<Vec<_>>()
                        .join(",");
                    return Some(format!("{{{fields}}}"));
                }
            }
            let fields = map
                .iter()
                .filter_map(|(key, item)| {
                    let text = json_stringify(item)?;
                    Some(format!("{}:{}", quote_units(&utf16::units(key)), text))
                })
                .collect::<Vec<_>>()
                .join(",");
            Some(format!("{{{fields}}}"))
        }
    }
}

fn quote_units(units: &[u16]) -> String {
    let mut out = String::from("\"");
    let mut i = 0usize;
    while i < units.len() {
        let unit = units[i];
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x00..=0x1f => out.push_str(&format!("\\u{unit:04x}")),
            0xd800..=0xdbff => {
                if let Some(low) = units.get(i + 1).copied().filter(|u| (0xdc00..=0xdfff).contains(u)) {
                    let high = u32::from(unit);
                    let low = u32::from(low);
                    let scalar = 0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00);
                    if let Some(ch) = char::from_u32(scalar) {
                        out.push(ch);
                    }
                    i += 1;
                } else {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            0xdc00..=0xdfff => out.push_str(&format!("\\u{unit:04x}")),
            _ => {
                if let Some(ch) = char::from_u32(u32::from(unit)) {
                    out.push(ch);
                }
            }
        }
        i += 1;
    }
    out.push('"');
    out
}

fn describe(value: &Value) -> String {
    match js_type(value).as_str() {
        "string" => {
            let units = string_units(value).unwrap_or_default();
            let shown = if units.len() > 40 {
                let mut cut = units[..40].to_vec();
                cut.push(0x2026);
                cut
            } else {
                units
            };
            quote_units(&shown)
        }
        "number" | "integer" => js_to_string(value),
        "boolean" | "null" => js_to_string(value),
        "array" => format!("array({})", value.as_array().map_or(0, Vec::len)),
        other => other.to_string(),
    }
}

fn type_matches(expected: &Value, value: &Value) -> bool {
    let actual = js_type(value);
    match expected.as_str() {
        Some("number") => actual == "number" || actual == "integer",
        Some("integer") => actual == "integer",
        Some(expected) => actual == expected,
        None => false,
    }
}

fn strict_eq(left: &Value, right: &Value) -> bool {
    let left_type = js_type(left);
    if left_type != js_type(right) {
        // number and integer are the same JS type.
        let numeric = |t: &str| t == "number" || t == "integer";
        if !(numeric(&left_type) && numeric(&js_type(right))) {
            return false;
        }
    }
    match left_type.as_str() {
        "undefined" => true,
        "null" => true,
        "boolean" => left.as_bool() == right.as_bool(),
        "string" => string_units(left) == string_units(right),
        "number" | "integer" => match (as_number(left), as_number(right)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
        "bigint" => {
            let left_text = left
                .as_object()
                .and_then(|map| map.get("$bigint"))
                .and_then(Value::as_str);
            let right_text = right
                .as_object()
                .and_then(|map| map.get("$bigint"))
                .and_then(Value::as_str);
            left_text.is_some() && left_text == right_text
        }
        _ => false,
    }
}

fn push_error(errors: &mut Vec<Value>, code: &str, path: &Value, message: String) {
    let mut map = Map::new();
    map.insert("code".into(), Value::String(code.into()));
    map.insert("path".into(), path.clone());
    map.insert("message".into(), Value::String(message));
    errors.push(Value::Object(map));
}

fn child_path(path: &str, name: &str) -> Value {
    if path.is_empty() {
        Value::String(name.to_string())
    } else {
        Value::String(format!("{path}.{name}"))
    }
}

fn is_prototype_name(name: &str) -> bool {
    matches!(
        name,
        "constructor"
            | "toString"
            | "toLocaleString"
            | "valueOf"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "__proto__"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

fn property_present(map: &Map<String, Value>, name: &str) -> bool {
    map.contains_key(name) || is_prototype_name(name)
}

fn property_value(map: &Map<String, Value>, name: &str) -> Value {
    match map.get(name) {
        Some(value) => value.clone(),
        None if is_prototype_name(name) => Value::String(format!("[Function: {name}]")),
        None => undefined(),
    }
}

fn validate_value(schema: &Value, value: &Value, path: &str, errors: &mut Vec<Value>) {
    let Some(schema) = schema.as_object() else {
        return;
    };
    let expected: Option<Vec<Value>> = match schema.get("type") {
        Some(Value::Array(items)) => Some(items.clone()),
        Some(other) if js_truthy(other) => Some(vec![other.clone()]),
        _ => None,
    };
    if let Some(expected) = &expected {
        if !expected.iter().any(|item| type_matches(item, value)) {
            let joined = expected
                .iter()
                .map(|item| {
                    if matches!(item, Value::Null) || is_undefined(item) {
                        String::new()
                    } else {
                        js_to_string(item)
                    }
                })
                .collect::<Vec<_>>()
                .join("|");
            push_error(
                errors,
                TYPE,
                &Value::String(path.to_string()),
                format!("期望 {joined}，实际 {}（{}）", js_type(value), describe(value)),
            );
            return;
        }
    }
    if let Some(Value::Array(candidates)) = schema.get("enum") {
        if !candidates.iter().any(|candidate| strict_eq(candidate, value)) {
            let joined = candidates
                .iter()
                .map(|item| json_stringify(item).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("|");
            push_error(
                errors,
                ENUM,
                &Value::String(path.to_string()),
                format!("取值必须是 {joined}，实际 {}", describe(value)),
            );
            return;
        }
    }
    if matches!(js_type(value).as_str(), "number" | "integer") {
        let actual = as_number(value).unwrap_or(f64::NAN);
        if let Some(minimum) = schema.get("minimum") {
            if !is_undefined(minimum) && actual < js_to_number(minimum) {
                push_error(
                    errors,
                    RANGE,
                    &Value::String(path.to_string()),
                    format!("不能小于 {}，实际 {}", js_to_string(minimum), js_to_string(value)),
                );
            }
        }
        if let Some(maximum) = schema.get("maximum") {
            if !is_undefined(maximum) && actual > js_to_number(maximum) {
                push_error(
                    errors,
                    RANGE,
                    &Value::String(path.to_string()),
                    format!("不能大于 {}，实际 {}", js_to_string(maximum), js_to_string(value)),
                );
            }
        }
    }
    if let Some(units) = string_units(value) {
        if let Some(min_length) = schema.get("minLength") {
            if !is_undefined(min_length) && (units.len() as f64) < js_to_number(min_length) {
                push_error(
                    errors,
                    RANGE,
                    &Value::String(path.to_string()),
                    format!(
                        "长度不能小于 {}，实际 {}",
                        js_to_string(min_length),
                        units.len()
                    ),
                );
            }
        }
    }
    if let Some(items_value) = value.as_array() {
        if let Some(min_items) = schema.get("minItems") {
            if !is_undefined(min_items) && (items_value.len() as f64) < js_to_number(min_items) {
                push_error(
                    errors,
                    RANGE,
                    &Value::String(path.to_string()),
                    format!(
                        "至少需要 {} 项，实际 {}",
                        js_to_string(min_items),
                        items_value.len()
                    ),
                );
            }
        }
        if let Some(max_items) = schema.get("maxItems") {
            if !is_undefined(max_items) && (items_value.len() as f64) > js_to_number(max_items) {
                push_error(
                    errors,
                    RANGE,
                    &Value::String(path.to_string()),
                    format!(
                        "最多允许 {} 项，实际 {}",
                        js_to_string(max_items),
                        items_value.len()
                    ),
                );
            }
        }
        if let Some(items_schema) = schema.get("items") {
            if js_truthy(items_schema) {
                for (index, item) in items_value.iter().enumerate() {
                    validate_value(items_schema, item, &format!("{path}[{index}]"), errors);
                }
            }
        }
    }
    if js_type(value) == "object" {
        if let Some(properties) = schema.get("properties") {
            if js_truthy(properties) {
                validate_object(schema, value, path, errors);
            }
        }
    }
}

fn validate_object(schema: &Map<String, Value>, value: &Value, path: &str, errors: &mut Vec<Value>) {
    let properties = match schema.get("properties").and_then(Value::as_object) {
        Some(map) => map.clone(),
        None => Map::new(),
    };
    let required: Vec<Value> = match schema.get("required") {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let value_map = value.as_object();
    for name in &required {
        let key = js_to_string(name);
        let present = value_map
            .map(|map| match map.get(&key) {
                Some(item) => !is_undefined(item),
                None => is_prototype_name(&key),
            })
            .unwrap_or(false);
        if !present {
            let error_path = child_path(path, &key);
            push_error(errors, MISSING, &error_path, "缺少必填参数".into());
        }
    }
    if matches!(schema.get("additionalProperties"), Some(Value::Bool(false))) {
        if let Some(map) = value_map {
            for name in map.keys() {
                if !properties.contains_key(name) && !is_prototype_name(name) {
                    let error_path = child_path(path, name);
                    push_error(errors, UNEXPECTED, &error_path, "schema 未声明该参数".into());
                }
            }
        }
    }
    for (name, definition) in &properties {
        let present = value_map.is_some_and(|map| property_present(map, name));
        if !present {
            continue;
        }
        let field = value_map.map_or_else(|| undefined(), |map| property_value(map, name));
        if is_undefined(&field) {
            continue;
        }
        let child = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        validate_value(definition, &field, &child, errors);
    }
}

/// Port of `valueType` (`mcp/tool-args.mjs:26`).
pub fn value_type(value: serde_json::Value) -> Result<serde_json::Value, String> {
    let value = decode_plain(&value);
    Ok(Value::String(js_type(&value)))
}

/// Port of `validateToolArgs` (`mcp/tool-args.mjs:110`).
pub fn validate_tool_args(
    schema: serde_json::Value,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let schema = decode_plain(&schema);
    let args = decode_plain(&args);
    let schema_map = schema.as_object();
    if schema.is_null() || is_undefined(&schema) || (!schema.is_object() && !schema.is_array()) {
        let mut errors = Vec::new();
        push_error(
            &mut errors,
            TYPE,
            &Value::String(String::new()),
            "工具缺少 inputSchema".into(),
        );
        return Ok(result(false, errors));
    }
    let args = if args.is_null() || is_undefined(&args) {
        Value::Object(Map::new())
    } else {
        args
    };
    if !args.is_object() {
        let mut errors = Vec::new();
        push_error(
            &mut errors,
            TYPE,
            &Value::String(String::new()),
            "arguments 必须是对象".into(),
        );
        return Ok(result(false, errors));
    }
    let schema_types: Vec<Value> = match schema_map.and_then(|map| map.get("type")) {
        Some(Value::Array(items)) => items.clone(),
        Some(other) if js_truthy(other) => vec![other.clone()],
        _ => vec![Value::String("object".into())],
    };
    if !schema_types.iter().any(|item| type_matches(item, &args)) {
        let mut errors = Vec::new();
        push_error(
            &mut errors,
            TYPE,
            &Value::String(String::new()),
            "arguments 必须是对象".into(),
        );
        return Ok(result(false, errors));
    }
    let mut errors = Vec::new();
    if let Some(map) = schema_map {
        validate_object(map, &args, "", &mut errors);
    }
    Ok(result(errors.is_empty(), errors))
}

fn result(ok: bool, errors: Vec<Value>) -> Value {
    let mut map = Map::new();
    map.insert("ok".into(), Value::Bool(ok));
    map.insert("errors".into(), Value::Array(errors));
    Value::Object(map)
}

fn first_error(errors: &[Value]) -> (String, Value, String) {
    match errors.first() {
        Some(error) => {
            let code = error
                .get("code")
                .map(js_to_string)
                .unwrap_or_else(|| "E_ARG_TYPE".into());
            let path = error.get("path").cloned().unwrap_or_else(undefined);
            let message = error
                .get("message")
                .map(js_to_string)
                .unwrap_or_else(|| "参数非法".into());
            (code, path, message)
        }
        None => (
            "E_ARG_TYPE".into(),
            Value::String(String::new()),
            "参数非法".into(),
        ),
    }
}

/// Port of `assertToolArgs` (`mcp/tool-args.mjs:139`).
pub fn assert_tool_args(
    schema: serde_json::Value,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let schema = decode_plain(&schema);
    let args = decode_plain(&args);
    let checked = validate_tool_args(schema, args.clone())?;
    let ok = checked.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        let errors = checked
            .get("errors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (code, path, message) = first_error(&errors);
        let shown_path = if js_truthy(&path) {
            js_to_string(&path)
        } else {
            "<arguments>".into()
        };
        return Err(format!("{code}: {shown_path} — {message}"));
    }
    if args.is_null() || is_undefined(&args) {
        return Ok(Value::Object(Map::new()));
    }
    Ok(args)
}

/// Port of `formatArgErrors` (`mcp/tool-args.mjs:146`).
pub fn format_arg_errors(errors: serde_json::Value) -> Result<serde_json::Value, String> {
    let errors = decode_plain(&errors);
    if is_undefined(&errors) {
        return Err("Cannot read properties of undefined (reading 'map')".into());
    }
    if errors.is_null() {
        return Err("Cannot read properties of null (reading 'map')".into());
    }
    let Some(items) = errors.as_array() else {
        return Err("errors.map is not a function".into());
    };
    let mut rendered = Vec::with_capacity(items.len());
    for error in items {
        if error.is_null() {
            return Err("Cannot read properties of null (reading 'code')".into());
        }
        if is_undefined(error) {
            return Err("Cannot read properties of undefined (reading 'code')".into());
        }
        let code = error.get("code").map(js_to_string).unwrap_or_else(|| "undefined".into());
        let path = error.get("path").cloned().unwrap_or_else(undefined);
        let message = error
            .get("message")
            .map(js_to_string)
            .unwrap_or_else(|| "undefined".into());
        let shown_path = if js_truthy(&path) {
            js_to_string(&path)
        } else {
            "<arguments>".into()
        };
        rendered.push(format!("{code} {shown_path}: {message}"));
    }
    Ok(Value::String(rendered.join("; ")))
}
