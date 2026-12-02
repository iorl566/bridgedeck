//! MCP 工具入参的运行时校验（JSON Schema 子集）—— 对齐 `mcp/tool-args.mjs`。
//!
//! 只实现工具 schema 实际用到的那部分：`type`（含 type 数组）、`required`、`properties`、
//! `additionalProperties:false`、`enum`、`minimum`/`maximum`、`minLength`/`maxLength`、
//! `minItems`/`maxItems`、`items`。
//!
//! 错误码（`ARG_ERROR_CODES`）与 Node 一致：`E_ARG_MISSING` / `E_ARG_TYPE` / `E_ARG_ENUM` /
//! `E_ARG_RANGE` / `E_ARG_UNEXPECTED`。返回的错误清单直接进
//! `_meta["browser-bridge/validation"]`，文本格式与 Node 逐字一致：
//! `<code> <path>: <message>`（path 为空时用 `<arguments>`）。

use serde_json::Value;

/// 校验错误 → 协议错误码（与 `mcp/tool-args.mjs` 的 `ARG_ERROR_CODES` 同值）。
pub mod codes {
    /// 缺少必填参数。
    pub const MISSING: &str = "E_ARG_MISSING";
    /// 类型不符。
    pub const TYPE: &str = "E_ARG_TYPE";
    /// 枚举值不符。
    pub const ENUM: &str = "E_ARG_ENUM";
    /// 数值/长度/条数越界。
    pub const RANGE: &str = "E_ARG_RANGE";
    /// schema 未声明的参数。
    pub const UNEXPECTED: &str = "E_ARG_UNEXPECTED";
}

/// 一条校验错误（字段顺序与 Node 的 `{code, path, message}` 一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgError {
    /// 协议错误码。
    pub code: &'static str,
    /// 出错路径（空串表示 arguments 本身）。
    pub path: String,
    /// 人类可读说明。
    pub message: String,
}

impl ArgError {
    fn new(code: &'static str, path: String, message: String) -> Self {
        Self {
            code,
            path,
            message,
        }
    }

    /// 渲染成 `_meta["browser-bridge/validation"]` 里的一项。
    pub fn to_json(&self) -> Value {
        serde_json::json!({"code": self.code, "path": self.path, "message": self.message})
    }
}

/// 按 Node 的格式渲染整份错误清单：`code path: message`，多条用换行分隔。
pub fn format_errors(errors: &[ArgError]) -> String {
    errors
        .iter()
        .map(|error| {
            let path = if error.path.is_empty() {
                "<arguments>"
            } else {
                error.path.as_str()
            };
            format!("{} {}: {}", error.code, path, error.message)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 单个值的 JSON 类型名（整数单独判定，因为 schema 用 `integer` 而不是 `number`）。
pub fn value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::Number(number) => {
            // 与 JS `Number.isInteger()` 一致：整数值（含 1.0）算 integer。
            if number.as_f64().map(|n| n.fract() == 0.0).unwrap_or(false) {
                "integer"
            } else {
                "number"
            }
        }
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "number" => matches!(value_type(value), "integer" | "number"),
        "integer" => value_type(value) == "integer",
        other => value_type(value) == other,
    }
}

/// 值的人读描述（与 Node `describe` 同风格）。
fn describe(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let truncated: String = text.chars().take(40).collect();
            let shown = if text.chars().count() > 40 {
                format!("{truncated}…")
            } else {
                truncated
            };
            serde_json::to_string(&shown).unwrap_or_else(|_| "\"\"".to_string())
        }
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_string(),
        Value::Array(items) => format!("array({})", items.len()),
        Value::Object(_) => "object".to_string(),
    }
}

/// 校验工具入参（`schema` 为冻结的 `inputSchema`，`args` 为 `tools/call` 的 arguments）。
pub fn validate(schema: &Value, args: &Value) -> Result<(), Vec<ArgError>> {
    let mut errors = Vec::new();
    let Some(object) = schema.as_object() else {
        return Err(vec![ArgError::new(
            codes::TYPE,
            String::new(),
            "工具缺少 inputSchema".to_string(),
        )]);
    };
    let Some(args_object) = args.as_object() else {
        return Err(vec![ArgError::new(
            codes::TYPE,
            String::new(),
            "arguments 必须是对象".to_string(),
        )]);
    };
    // 与 Node 一致：schema.type 允许数组联合；缺省按 object。
    match object.get("type") {
        Some(Value::Array(types)) => {
            if !types
                .iter()
                .filter_map(Value::as_str)
                .any(|expected| type_matches(expected, args))
            {
                return Err(vec![ArgError::new(
                    codes::TYPE,
                    String::new(),
                    "arguments 必须是对象".to_string(),
                )]);
            }
        }
        Some(Value::String(expected)) if !type_matches(expected, args) => {
            return Err(vec![ArgError::new(
                codes::TYPE,
                String::new(),
                "arguments 必须是对象".to_string(),
            )]);
        }
        _ => {}
    }
    validate_object(object, args_object, "", &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// 校验对象：required → additionalProperties → properties（顺序与 Node 一致）。
fn validate_object(
    schema: &serde_json::Map<String, Value>,
    value: &serde_json::Map<String, Value>,
    path: &str,
    errors: &mut Vec<ArgError>,
) {
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            if !value.contains_key(name) {
                errors.push(ArgError::new(
                    codes::MISSING,
                    join_path(path, name),
                    "缺少必填参数".to_string(),
                ));
            }
        }
    }
    if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
        for name in value.keys() {
            let declared = properties
                .map(|map| map.contains_key(name))
                .unwrap_or(false);
            if !declared {
                errors.push(ArgError::new(
                    codes::UNEXPECTED,
                    join_path(path, name),
                    "schema 未声明该参数".to_string(),
                ));
            }
        }
    }
    if let Some(properties) = properties {
        for (name, definition) in properties {
            if let Some(item) = value.get(name) {
                validate_value(definition, item, &join_path(path, name), errors);
            }
        }
    }
}

/// 校验单个值（type → enum → range/length/items → 嵌套对象）。
fn validate_value(schema: &Value, value: &Value, path: &str, errors: &mut Vec<ArgError>) {
    let Some(object) = schema.as_object() else {
        return;
    };
    let expected: Option<Vec<&str>> = match object.get("type") {
        Some(Value::Array(types)) => Some(types.iter().filter_map(Value::as_str).collect()),
        Some(Value::String(kind)) => Some(vec![kind.as_str()]),
        _ => None,
    };
    if let Some(expected) = expected {
        if !expected.iter().any(|kind| type_matches(kind, value)) {
            errors.push(ArgError::new(
                codes::TYPE,
                path.to_string(),
                format!(
                    "期望 {}，实际 {}（{}）",
                    expected.join("|"),
                    value_type(value),
                    describe(value)
                ),
            ));
            return;
        }
    }
    if let Some(candidates) = object.get("enum").and_then(Value::as_array) {
        if !candidates.iter().any(|candidate| candidate == value) {
            let list = candidates
                .iter()
                .map(|item| serde_json::to_string(item).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("|");
            errors.push(ArgError::new(
                codes::ENUM,
                path.to_string(),
                format!("取值必须是 {list}，实际 {}", describe(value)),
            ));
            return;
        }
    }
    if let Some(number) = value.as_f64() {
        if let Some(minimum) = object.get("minimum").and_then(Value::as_f64) {
            if number < minimum {
                errors.push(ArgError::new(
                    codes::RANGE,
                    path.to_string(),
                    format!("不能小于 {minimum}，实际 {number}"),
                ));
            }
        }
        if let Some(maximum) = object.get("maximum").and_then(Value::as_f64) {
            if number > maximum {
                errors.push(ArgError::new(
                    codes::RANGE,
                    path.to_string(),
                    format!("不能大于 {maximum}，实际 {number}"),
                ));
            }
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(min_length) = object.get("minLength").and_then(Value::as_u64) {
            let length = text.chars().count() as u64;
            if length < min_length {
                errors.push(ArgError::new(
                    codes::RANGE,
                    path.to_string(),
                    format!("长度不能小于 {min_length}，实际 {length}"),
                ));
            }
        }
        if let Some(max_length) = object.get("maxLength").and_then(Value::as_u64) {
            let length = text.chars().count() as u64;
            if length > max_length {
                errors.push(ArgError::new(
                    codes::RANGE,
                    path.to_string(),
                    format!("长度不能大于 {max_length}，实际 {length}"),
                ));
            }
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(min_items) = object.get("minItems").and_then(Value::as_u64) {
            if (items.len() as u64) < min_items {
                errors.push(ArgError::new(
                    codes::RANGE,
                    path.to_string(),
                    format!("至少需要 {min_items} 项，实际 {}", items.len()),
                ));
            }
        }
        if let Some(max_items) = object.get("maxItems").and_then(Value::as_u64) {
            if (items.len() as u64) > max_items {
                errors.push(ArgError::new(
                    codes::RANGE,
                    path.to_string(),
                    format!("最多允许 {max_items} 项，实际 {}", items.len()),
                ));
            }
        }
        if let Some(item_schema) = object.get("items") {
            for (index, item) in items.iter().enumerate() {
                validate_value(item_schema, item, &format!("{path}[{index}]"), errors);
            }
        }
    }
    if value.is_object() && object.contains_key("properties") {
        if let (Some(nested), Some(object_value)) = (object.get("properties"), value.as_object()) {
            if let Some(nested) = nested.as_object() {
                validate_object(nested, object_value, path, errors);
            }
        }
    }
}

fn join_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
