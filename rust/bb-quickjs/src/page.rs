//! Rust side of the `page` / `locator` API: maps one script-visible call to the
//! daemon RPC(s) used by `lib/exec-page.mjs`.
//!
//! The JS prelude only dispatches (`call("locator.fill", [target, args])`); all
//! target normalisation, argument coercion and result shaping live here so the
//! native sandbox does not depend on a JavaScript copy of `createExecPage`.
//! Every arm mirrors a method in `lib/exec-page.mjs`.

use serde_json::{json, Map, Value};

use crate::{BridgeHost, HostError};

/// `execTarget` error text (shared by every method that accepts a target).
const TARGET_ERROR: &str = "page target 需要 @ref / selector / { ref|selector }";
/// `LOCATOR_PROBE_TIMEOUT_MS` in `lib/exec-page.mjs`: "is it visible now?".
const LOCATOR_PROBE_TIMEOUT_MS: i64 = 100;

/// Handles one `__bbPage(name, args)` call.
pub(crate) fn dispatch(
    host: &mut dyn BridgeHost,
    name: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    if let Some(op) = name.strip_prefix("locator.") {
        return dispatch_locator(host, op, args);
    }
    match name {
        // `page.locator(target)` itself has no RPC; host code only sees it if a
        // script calls __bbPage directly. The Node host returns the locator
        // object, which JSON-serialises to `{}` after its functions are dropped.
        "locator" => {
            target_spec(args.first())?;
            Ok(Value::Object(Map::new()))
        }
        // `page.webmcp` is an object, not a function; the Node host rejects a
        // direct call with the generic unknown-method error.
        "webmcp" => Err(unknown_page(name)),
        "webmcp.list" => host.call("webmcp.list", Value::Object(Map::new())),
        "webmcp.call" => {
            let mut params = Map::new();
            params.insert(
                "name".to_string(),
                Value::String(js_string_opt(args.first())),
            );
            params.insert(
                "input".to_string(),
                args.get(1)
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new())),
            );
            rpc(host, "webmcp.call", params)
        }
        _ => dispatch_page(host, name, args),
    }
}

fn dispatch_page(
    host: &mut dyn BridgeHost,
    name: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    match name {
        "goto" | "navigate" => {
            let mut params = Map::new();
            params.insert(
                "url".to_string(),
                Value::String(js_string_opt(args.first())),
            );
            rpc(host, "navigate", params)
        }
        "observe" => {
            let options = args
                .first()
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            host.call("observe", options)
        }
        "click" => {
            let mut params = target_spec(args.first())?;
            spread(&mut params, args.get(1));
            rpc(host, "click", params)
        }
        "fill" => {
            let mut params = target_spec(args.first())?;
            params.insert(
                "value".to_string(),
                Value::String(js_string_opt(args.get(1))),
            );
            spread(&mut params, args.get(2));
            rpc(host, "fill", params)
        }
        "press" => {
            let mut params = Map::new();
            params.insert(
                "key".to_string(),
                Value::String(js_string_opt(args.first())),
            );
            spread(&mut params, args.get(1));
            rpc(host, "press", params)
        }
        "read" => rpc(host, "read", target_spec(args.first())?),
        "evaluate" => {
            let mut params = Map::new();
            params.insert(
                "expression".to_string(),
                Value::String(js_string_opt(args.first())),
            );
            rpc(host, "evaluate", params)
        }
        "wait" => {
            let raw = js_number_opt(args.first());
            let ms = if raw.is_nan() || raw == 0.0 { 0.0 } else { raw };
            let mut params = Map::new();
            params.insert("ms".to_string(), number_json(ms));
            rpc(host, "wait-ms", params)
        }
        "waitFor" => {
            let mut params = target_spec(args.first())?;
            spread(&mut params, args.get(1));
            rpc(host, "wait-for-element", params)
        }
        "screenshot" => {
            let options = args
                .first()
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            let result = host.call("screenshot", options)?;
            Ok(strip_data_url(result))
        }
        _ => Err(unknown_page(name)),
    }
}

fn dispatch_locator(
    host: &mut dyn BridgeHost,
    op: &str,
    args: &[Value],
) -> Result<Value, HostError> {
    // Node validates the target (page.locator(target)) before looking the
    // operation up; keep that order for identical error precedence.
    let spec = target_spec(args.first())?;
    let op_args: &[Value] = args
        .get(1)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    match op {
        "click" => action(host, "click", spec, op_args.first()),
        "hover" => action(host, "hover", spec, op_args.first()),
        "focus" => action(host, "focus", spec, op_args.first()),
        "scrollIntoView" => action(host, "scroll-to", spec, op_args.first()),
        "fill" => value_action(host, "fill", spec, op_args, "value"),
        "press" => {
            let mut params = spec;
            params.insert(
                "key".to_string(),
                Value::String(js_string_opt(op_args.first())),
            );
            spread(&mut params, op_args.get(1));
            rpc(host, "press", params)
        }
        "selectOption" => value_action(host, "select", spec, op_args, "value"),
        "read" => rpc(host, "read", spec),
        "inputValue" => {
            let result = rpc(host, "read", spec)?;
            Ok(property_or_null(first_field(&result), "value"))
        }
        "textContent" => {
            let mut params = spec;
            params.insert(
                "fields".to_string(),
                json!([{"key": "text", "read": "text"}]),
            );
            let result = rpc(host, "read", params)?;
            Ok(property_or_null(first_field(&result), "text"))
        }
        "getAttribute" => {
            let attribute = match op_args.first() {
                Some(Value::String(name)) if !name.is_empty() => name.clone(),
                _ => {
                    return Err(HostError::new(
                        "E_BAD_ARG",
                        "locator.getAttribute 需要属性名",
                    ))
                }
            };
            let mut params = spec;
            params.insert(
                "fields".to_string(),
                json!([{"key": "value", "read": "attribute", "attribute": attribute}]),
            );
            let result = rpc(host, "read", params)?;
            Ok(property_or_null(first_field(&result), "value"))
        }
        "isVisible" => probe(host, spec, "visible", op_args.first()),
        "isHidden" => probe(host, spec, "hidden", op_args.first()),
        "isAttached" => probe(host, spec, "attached", op_args.first()),
        "isEnabled" => {
            let result = rpc(host, "read", spec)?;
            let enabled = match first_field(&result) {
                None => false,
                Some(Value::Object(field)) => field.get("disabled") != Some(&Value::Bool(true)),
                Some(_) => true,
            };
            Ok(Value::Bool(enabled))
        }
        "actionable" => rpc(host, "actionable", spec),
        "count" => {
            let selector = match spec.get("selector") {
                Some(value) if js_truthy(value) => value.clone(),
                _ => {
                    return Err(HostError::new(
                        "E_BAD_ARG",
                        "locator.count 只支持 CSS selector（ref 是单元素句柄）",
                    ))
                }
            };
            let mut params = Map::new();
            params.insert(
                "expression".to_string(),
                Value::String(format!(
                    "document.querySelectorAll({}).length",
                    json_literal(&selector)
                )),
            );
            let result = rpc(host, "evaluate", params)?;
            let raw = match &result {
                Value::Object(map) => map.get("value").cloned().unwrap_or(Value::Null),
                _ => Value::Null,
            };
            let number = js_number(&raw);
            let count = if number.is_nan() || number == 0.0 {
                0.0
            } else {
                number
            };
            Ok(number_json(count))
        }
        "screenshot" => action(host, "screenshot", spec, op_args.first()),
        "waitFor" => action(host, "wait-for-element", spec, op_args.first()),
        "waitForVisible" => wait_state(host, spec, "visible", op_args.first()),
        "waitForHidden" => wait_state(host, spec, "hidden", op_args.first()),
        "waitForAttached" => wait_state(host, spec, "attached", op_args.first()),
        "waitForDetached" => wait_state(host, spec, "detached", op_args.first()),
        _ => Err(HostError::new(
            "E_BAD_ARG",
            format!("未知 locator 方法：{op}"),
        )),
    }
}

fn action(
    host: &mut dyn BridgeHost,
    method: &str,
    mut params: Map<String, Value>,
    options: Option<&Value>,
) -> Result<Value, HostError> {
    spread(&mut params, options);
    rpc(host, method, params)
}

fn value_action(
    host: &mut dyn BridgeHost,
    method: &str,
    mut params: Map<String, Value>,
    op_args: &[Value],
    key: &str,
) -> Result<Value, HostError> {
    params.insert(
        key.to_string(),
        Value::String(js_string_opt(op_args.first())),
    );
    spread(&mut params, op_args.get(1));
    rpc(host, method, params)
}

fn wait_state(
    host: &mut dyn BridgeHost,
    mut params: Map<String, Value>,
    state: &str,
    options: Option<&Value>,
) -> Result<Value, HostError> {
    params.insert("state".to_string(), Value::String(state.to_string()));
    spread(&mut params, options);
    rpc(host, "wait-for-element", params)
}

fn probe(
    host: &mut dyn BridgeHost,
    mut params: Map<String, Value>,
    state: &str,
    options: Option<&Value>,
) -> Result<Value, HostError> {
    params.insert("state".to_string(), Value::String(state.to_string()));
    params.insert(
        "timeoutMs".to_string(),
        Value::from(LOCATOR_PROBE_TIMEOUT_MS),
    );
    spread(&mut params, options);
    let result = rpc(host, "wait-for-element", params)?;
    let satisfied = result
        .as_object()
        .and_then(|map| map.get("satisfied"))
        .map(|value| value == &Value::Bool(true))
        .unwrap_or(false);
    Ok(Value::Bool(satisfied))
}

fn rpc(
    host: &mut dyn BridgeHost,
    method: &str,
    params: Map<String, Value>,
) -> Result<Value, HostError> {
    host.call(method, Value::Object(params))
}

fn unknown_page(name: &str) -> HostError {
    HostError::new("E_BAD_ARG", format!("未知 page 方法：{name}"))
}

/// `execTarget`: `@e1` → `{ref}`, other non-empty strings → `{selector}`,
/// objects (including arrays) are spread, everything else is `E_BAD_ARG`.
fn target_spec(target: Option<&Value>) -> Result<Map<String, Value>, HostError> {
    match target {
        Some(Value::String(text)) if text.starts_with('@') => {
            let mut params = Map::new();
            params.insert("ref".to_string(), Value::String(text.clone()));
            Ok(params)
        }
        Some(Value::String(text)) if !text.is_empty() => {
            let mut params = Map::new();
            params.insert("selector".to_string(), Value::String(text.clone()));
            Ok(params)
        }
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(Value::Array(items)) => {
            let mut params = Map::new();
            for (index, item) in items.iter().enumerate() {
                params.insert(index.to_string(), item.clone());
            }
            Ok(params)
        }
        _ => Err(HostError::new("E_BAD_ARG", TARGET_ERROR)),
    }
}

/// Object spread `{...base, ...options}` over a JSON value. `null`/`undefined`
/// and primitives without enumerable properties are no-ops, like JS spread.
fn spread(base: &mut Map<String, Value>, options: Option<&Value>) {
    match options {
        Some(Value::Object(map)) => {
            for (key, value) in map {
                base.insert(key.clone(), value.clone());
            }
        }
        Some(Value::Array(items)) => {
            for (index, value) in items.iter().enumerate() {
                base.insert(index.to_string(), value.clone());
            }
        }
        Some(Value::String(text)) => {
            for (index, character) in text.chars().enumerate() {
                base.insert(index.to_string(), Value::String(character.to_string()));
            }
        }
        _ => {}
    }
}

/// `firstField` in `lib/exec-page.mjs`: first element of `result.fields` when
/// it is a JS object (arrays included); `None` otherwise.
fn first_field(result: &Value) -> Option<&Value> {
    let fields = result.as_object()?.get("fields")?.as_array()?;
    match fields.first()? {
        value @ (Value::Object(_) | Value::Array(_)) => Some(value),
        _ => None,
    }
}

fn property_or_null(field: Option<&Value>, key: &str) -> Value {
    field
        .and_then(Value::as_object)
        .and_then(|map| map.get(key))
        .cloned()
        .unwrap_or(Value::Null)
}

/// `page.screenshot` drops `dataUrl`; arrays are destructured into an object
/// first (`const { dataUrl, ...rest } = result`).
fn strip_data_url(result: Value) -> Value {
    match result {
        Value::Object(mut map) => {
            map.remove("dataUrl");
            Value::Object(map)
        }
        Value::Array(items) => {
            let mut map = Map::new();
            for (index, item) in items.into_iter().enumerate() {
                map.insert(index.to_string(), item);
            }
            map.remove("dataUrl");
            Value::Object(map)
        }
        other => other,
    }
}

/// `String(value)` for a JSON value (missing arguments are `undefined`).
fn js_string_opt(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(value) => js_string(value),
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_as_js_string(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let mut out = String::new();
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                // Array.prototype.toString turns null/undefined holes into "".
                if !item.is_null() {
                    out.push_str(&js_string(item));
                }
            }
            out
        }
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn number_as_js_string(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_i64() {
        return value.to_string();
    }
    if let Some(value) = number.as_u64() {
        return value.to_string();
    }
    let value = number.as_f64().unwrap_or(f64::NAN);
    let mut buffer = ryu_js::Buffer::new();
    buffer.format(value).to_owned()
}

/// `Number(value)` for a JSON value; missing arguments are `undefined` → NaN.
fn js_number_opt(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(value) => js_number(value),
    }
}

fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(true) => 1.0,
        Value::Bool(false) => 0.0,
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_to_number(text),
        Value::Array(_) => string_to_number(&js_string(value)),
        Value::Object(_) => f64::NAN,
    }
}

/// JavaScript `Number(string)`.
fn string_to_number(raw: &str) -> f64 {
    let text =
        raw.trim_matches(|character: char| character.is_whitespace() || character == '\u{feff}');
    if text.is_empty() {
        return 0.0;
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        "NaN" => return f64::NAN,
        _ => {}
    }
    let radix = if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some((16, rest))
    } else if let Some(rest) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
        Some((2, rest))
    } else if let Some(rest) = text.strip_prefix("0o").or_else(|| text.strip_prefix("0O")) {
        Some((8, rest))
    } else {
        None
    };
    if let Some((radix, digits)) = radix {
        if digits.is_empty() || !digits.chars().all(|character| character.is_digit(radix)) {
            return f64::NAN;
        }
        return match u128::from_str_radix(digits, radix) {
            Ok(value) => value as f64,
            Err(_) => f64::INFINITY,
        };
    }
    if !is_decimal_number(text) {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// Rejects Rust-only numeric spellings (`inf`, `nan`, underscores) so
/// `Number("...")` keeps JavaScript's grammar.
fn is_decimal_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        index += 1;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    let mut seen_exponent = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_digit() {
            seen_digit = true;
            index += 1;
        } else if byte == b'.' && !seen_dot && !seen_exponent {
            seen_dot = true;
            index += 1;
        } else if (byte == b'e' || byte == b'E') && seen_digit && !seen_exponent {
            seen_exponent = true;
            index += 1;
            if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
                index += 1;
            }
            let exponent_start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            if index == exponent_start {
                return false;
            }
        } else {
            return false;
        }
    }
    seen_digit
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number
            .as_f64()
            .map(|value| value != 0.0 && !value.is_nan())
            .unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn number_json(value: f64) -> Value {
    if !value.is_finite() {
        // JSON.stringify(Infinity/NaN) → null, which is also what an explicit
        // non-finite RPC parameter becomes.
        return Value::Null;
    }
    if value == 0.0 {
        return Value::from(0);
    }
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn json_literal(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_normalisation_matches_exec_target() {
        let ref_target = target_spec(Some(&json!("@e1"))).expect("ref");
        assert_eq!(ref_target["ref"], "@e1");
        let css = target_spec(Some(&json!("#kw"))).expect("selector");
        assert_eq!(css["selector"], "#kw");
        let object = target_spec(Some(&json!({"selector": "#kw", "frameId": 3}))).expect("object");
        assert_eq!(object["frameId"], 3);
        for bad in [json!(null), json!(""), json!(0), json!(false)] {
            let error = target_spec(Some(&bad)).expect_err("bad target");
            assert_eq!(error.code, "E_BAD_ARG");
            assert_eq!(error.message, TARGET_ERROR);
        }
        assert!(target_spec(None).is_err());
    }

    #[test]
    fn js_string_handles_json_values() {
        assert_eq!(js_string(&json!(null)), "null");
        assert_eq!(js_string(&json!(true)), "true");
        assert_eq!(js_string(&json!(42)), "42");
        assert_eq!(js_string(&json!(1.5)), "1.5");
        assert_eq!(js_string(&json!(1.0)), "1");
        assert_eq!(js_string(&json!(1e21)), "1e+21");
        assert_eq!(js_string(&json!([1, 2])), "1,2");
        assert_eq!(js_string(&json!([1, [2, 3]])), "1,2,3");
        assert_eq!(js_string(&json!([null, 1])), ",1");
        assert_eq!(js_string(&json!({"x": 1})), "[object Object]");
        assert_eq!(js_string_opt(None), "undefined");
    }

    #[test]
    fn js_number_matches_javascript_lexing() {
        assert_eq!(js_number(&json!(null)), 0.0);
        assert_eq!(js_number(&json!(true)), 1.0);
        assert_eq!(js_number(&json!("10")), 10.0);
        assert_eq!(js_number(&json!("  0x10  ")), 16.0);
        assert_eq!(js_number(&json!("0b101")), 5.0);
        assert_eq!(js_number(&json!("0o17")), 15.0);
        assert_eq!(js_number(&json!("")), 0.0);
        assert_eq!(js_number(&json!([5])), 5.0);
        assert_eq!(js_number(&json!([])), 0.0);
        assert!(js_number(&json!([1, 2])).is_nan());
        assert_eq!(js_number(&json!("Infinity")), f64::INFINITY);
        assert!(js_number(&json!("inf")).is_nan());
        assert!(js_number(&json!("1_000")).is_nan());
        assert_eq!(js_number(&json!("1e3")), 1000.0);
        assert_eq!(js_number(&json!(".5")), 0.5);
        assert_eq!(js_number(&json!("5.")), 5.0);
        assert!(js_number(&json!("1e")).is_nan());
    }

    #[test]
    fn number_json_null_for_non_finite_and_two() {
        assert_eq!(number_json(f64::NAN), Value::Null);
        assert_eq!(number_json(f64::INFINITY), Value::Null);
        assert_eq!(number_json(0.0), json!(0));
        assert_eq!(number_json(2.5), json!(2.5));
        assert_eq!(number_json(10.0), json!(10));
    }

    #[test]
    fn spread_is_javascript_object_spread() {
        let mut base = target_spec(Some(&json!("#a"))).expect("target");
        spread(&mut base, Some(&json!({"trusted": true, "selector": "#b"})));
        assert_eq!(base["selector"], "#b");
        assert_eq!(base["trusted"], true);
        spread(&mut base, Some(&json!(null)));
        spread(&mut base, Some(&json!("ab")));
        assert_eq!(base["0"], "a");
        assert_eq!(base["1"], "b");
    }

    #[test]
    fn first_field_matches_exec_page_rules() {
        assert!(first_field(&json!({"fields": []})).is_none());
        assert!(first_field(&json!({"fields": [null]})).is_none());
        assert!(first_field(&json!({"fields": ["x"]})).is_none());
        assert!(first_field(&json!({"fields": [{"value": 1}]})).is_some());
        assert!(first_field(&json!({"fields": [[1]]})).is_some());
        assert!(first_field(&json!(null)).is_none());
    }

    #[test]
    fn screenshot_strips_data_url_but_preserves_scalars() {
        let stripped = strip_data_url(json!({"path": "a.png", "dataUrl": "data:x"}));
        assert_eq!(stripped, json!({"path": "a.png"}));
        assert_eq!(strip_data_url(json!("plain")), json!("plain"));
        assert_eq!(strip_data_url(json!(null)), json!(null));
        let array = strip_data_url(json!([1, 2]));
        assert_eq!(array, json!({"0": 1, "1": 2}));
    }
}
