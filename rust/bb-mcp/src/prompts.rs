//! MCP prompts（`mcp/prompts.mjs` 的纯 Rust 移植）：声明来自冻结的 `assets/prompts.json`
//! （由 `tools/capture-surface.mjs` 从JS 服务端采集），渲染文本按同一模板逐行移植。

use std::sync::LazyLock;

use serde_json::{json, Map, Value};

use crate::cursor::paginate;
use crate::prompts_render;
use crate::time::now_ms;

/// 提示词错误（server 统一映射 -32602）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptError {
    /// 机器可读错误码。
    pub code: &'static str,
    /// 可读错误消息。
    pub message: String,
}

const ASSET_JSON: &str = include_str!("../assets/prompts.json");

static ASSET: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(ASSET_JSON).expect("prompts.json 资产损坏"));

fn asset() -> &'static Value {
    &ASSET
}

/// prompts/list 的声明行（含 `_meta["browser-bridge/prompt"]` 与版本元数据）。
pub fn list_rows() -> Vec<Value> {
    asset()
        .get("list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 提示词版本能力快照（initialize 的 `experimental["browser-bridge/prompt-versions"]`）。
pub fn versions_snapshot() -> Value {
    asset().get("versioning").cloned().unwrap_or(Value::Null)
}

/// prompt 参数补全能力快照（initialize 的 `experimental["browser-bridge/prompt-completion"]`）。
pub fn completion_snapshot() -> Value {
    asset().get("completion").cloned().unwrap_or(Value::Null)
}

/// 补全能力快照（initialize 的 `experimental["browser-bridge/completions"]`）。
pub fn completions_snapshot() -> Value {
    asset().get("completions").cloned().unwrap_or(Value::Null)
}

/// 提示词名清单（声明顺序）。
pub fn names() -> Vec<String> {
    list_rows()
        .iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// 单个 prompt 的声明行。
pub fn row(name: &str) -> Option<Value> {
    list_rows()
        .into_iter()
        .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
}

/// 单个 prompt 的参数声明（name / required / enum）。
pub fn argument_specs(name: &str) -> Vec<Value> {
    row(name)
        .and_then(|row| {
            row.pointer("/_meta/browser-bridge~1prompt/arguments")
                .cloned()
        })
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
}

/// prompts/list：分页并附汇总 `_meta`。
pub fn list(
    cursor: Option<&Value>,
    limit: Option<&Value>,
) -> Result<Value, crate::cursor::CursorError> {
    let rows = list_rows();
    let page = paginate(&rows, cursor, limit, "prompts", 50, 200)?;
    let mut out = Map::new();
    out.insert("prompts".to_string(), Value::Array(page.page.clone()));
    if let Some(next) = &page.next_cursor {
        out.insert("nextCursor".to_string(), json!(next));
    }
    let pagination = json!({
        "offset": page.offset,
        "limit": page.limit,
        "hasMore": page.has_more,
        "nextCursor": page.next_cursor,
        "cursorParam": "cursor",
        "limitParam": "limit",
    });
    out.insert(
        "_meta".to_string(),
        json!({
            "browser-bridge/prompts": {
                "total": page.total,
                "returned": page.returned,
                "pagination": pagination,
                "versioning": versions_snapshot(),
                "completion": completion_snapshot(),
            }
        }),
    );
    Ok(Value::Object(out))
}

fn js_arg_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => {
            if let Some(value) = number.as_i64() {
                value.to_string()
            } else if let Some(value) = number.as_u64() {
                value.to_string()
            } else {
                let value = number.as_f64().unwrap_or(0.0);
                if value.fract() == 0.0 && value.abs() < 1e21 {
                    format!("{value:.0}")
                } else {
                    value.to_string()
                }
            }
        }
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| js_arg_text(Some(item)))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

/// 归一化参数对象（`normalizeArguments`）：null → {}；非对象 → 错误；值转字符串。
fn normalize_arguments(args: Option<&Value>) -> Result<Map<String, Value>, PromptError> {
    match args {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(bag)) => {
            let mut out = Map::new();
            for (key, value) in bag {
                out.insert(key.clone(), Value::String(js_arg_text(Some(value))));
            }
            Ok(out)
        }
        Some(_) => Err(PromptError {
            code: "E_ARG_MISSING",
            message: "prompts/get 的 arguments 必须是对象".to_string(),
        }),
    }
}

/// 校验参数（未知 → 必填 → 枚举），返回第一条错误。
fn validate(name: &str, args: Option<&Value>) -> Result<Map<String, Value>, PromptError> {
    let values = normalize_arguments(args)?;
    let specs = argument_specs(name);
    let declared: Vec<&str> = specs
        .iter()
        .filter_map(|spec| spec.get("name").and_then(Value::as_str))
        .collect();
    for key in values.keys() {
        if !declared.contains(&key.as_str()) {
            return Err(PromptError {
                code: "E_ARG_UNEXPECTED",
                message: format!("prompt {name} 不接受参数 {key}"),
            });
        }
    }
    for spec in &specs {
        let argument = spec.get("name").and_then(Value::as_str).unwrap_or("");
        let value = values.get(argument).and_then(Value::as_str).unwrap_or("");
        let required = spec
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if required && value.trim().is_empty() {
            return Err(PromptError {
                code: "E_ARG_MISSING",
                message: format!("prompt {name} 缺少必填参数 {argument}"),
            });
        }
        if let Some(values_enum) = spec.get("enum").and_then(Value::as_array) {
            if !value.trim().is_empty() {
                let allowed: Vec<&str> = values_enum.iter().filter_map(Value::as_str).collect();
                if !allowed.contains(&value) {
                    return Err(PromptError {
                        code: "E_ARG_ENUM",
                        message: format!(
                            "prompt {name} 参数 {argument} 取值必须是 {}，实际 {}",
                            allowed.join("|"),
                            serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
                        ),
                    });
                }
            }
        }
    }
    Ok(values)
}

fn compare_versions(left: &str, right: &str) -> i32 {
    let parse = |text: &str| -> Vec<i64> {
        text.split('.')
            .map(|part| part.parse::<i64>().unwrap_or(0))
            .collect()
    };
    let left_parts = parse(left);
    let right_parts = parse(right);
    for index in 0..left_parts.len().max(right_parts.len()) {
        let a = left_parts.get(index).copied().unwrap_or(0);
        let b = right_parts.get(index).copied().unwrap_or(0);
        if a != b {
            return if a > b { 1 } else { -1 };
        }
    }
    0
}

fn valid_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// 版本协商（`resolvePromptVersion` 的返回子集）。
struct Negotiation {
    requested: Option<String>,
    exact: bool,
    fallback: bool,
    compatible: bool,
    reason: &'static str,
    available: Vec<String>,
}

fn negotiate(version: &Value, requested: Option<&Value>) -> Negotiation {
    let available: Vec<String> = version
        .get("availableVersions")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let current = version
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0");
    let raw = match requested {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_arg_text(Some(value)).trim().to_string(),
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("latest") {
        return Negotiation {
            requested: if raw.is_empty() { None } else { Some(raw) },
            exact: true,
            fallback: false,
            compatible: true,
            reason: "latest",
            available,
        };
    }
    if !valid_version(&raw) {
        return Negotiation {
            requested: Some(raw),
            exact: false,
            fallback: true,
            compatible: false,
            reason: "invalid-version",
            available,
        };
    }
    if raw == current {
        return Negotiation {
            requested: Some(raw),
            exact: true,
            fallback: false,
            compatible: true,
            reason: "exact",
            available,
        };
    }
    let same_major = raw.split('.').next() == current.split('.').next();
    let exists = available.contains(&raw);
    if exists {
        return Negotiation {
            requested: Some(raw),
            exact: false,
            fallback: true,
            compatible: same_major,
            reason: "version-not-served",
            available,
        };
    }
    let greater = compare_versions(&raw, current) > 0;
    let reason = if !same_major {
        "major-mismatch"
    } else if greater {
        "future-version"
    } else {
        "version-not-served"
    };
    Negotiation {
        requested: Some(raw),
        exact: false,
        fallback: true,
        compatible: false,
        reason,
        available,
    }
}

/// prompts/get：校验参数并渲染。
pub fn get(params: &Value) -> Result<Value, PromptError> {
    let name = match params.get("name") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => js_arg_text(Some(other)),
    };
    let Some(declaration) = row(&name) else {
        return Err(PromptError {
            code: "E_NOT_FOUND",
            message: format!("未知 prompt：{name}（可用：{}）", names().join(", ")),
        });
    };
    let values = validate(&name, params.get("arguments"))?;
    let text = prompts_render::render(&name, &values);
    if text.trim().len() < 20 {
        return Err(PromptError {
            code: "E_INTERNAL",
            message: format!("prompt {name} 渲染结果异常"),
        });
    }
    let prompt_meta = declaration
        .pointer("/_meta/browser-bridge~1prompt")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let tags = prompt_meta
        .get("tags")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let resources = prompt_meta
        .get("resources")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let argument_specs = prompt_meta
        .get("arguments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let arguments: Vec<Value> = argument_specs
        .iter()
        .filter_map(|spec| {
            let argument = spec.get("name").and_then(Value::as_str)?;
            Some(json!({
                "name": argument,
                "value": values.get(argument).and_then(Value::as_str).unwrap_or(""),
            }))
        })
        .collect();
    let version_base = declaration
        .pointer("/_meta/browser-bridge~1prompt-version")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let requested = params
        .get("version")
        .filter(|value| !value.is_null())
        .or_else(|| {
            params
                .get("_meta")
                .and_then(Value::as_object)
                .and_then(|meta| meta.get("version"))
        });
    let negotiation = negotiate(&version_base, requested);
    let mut version_meta = Map::new();
    for field in [
        "version",
        "fingerprint",
        "stability",
        "deprecated",
        "changelog",
        "availableVersions",
    ] {
        if let Some(value) = version_base.get(field) {
            version_meta.insert(field.to_string(), value.clone());
        }
    }
    version_meta.insert(
        "requested".to_string(),
        negotiation
            .requested
            .clone()
            .map_or(Value::Null, Value::String),
    );
    version_meta.insert("exact".to_string(), json!(negotiation.exact));
    version_meta.insert("fallback".to_string(), json!(negotiation.fallback));
    version_meta.insert("reason".to_string(), json!(negotiation.reason));
    version_meta.insert(
        "availableVersions".to_string(),
        json!(negotiation.available),
    );
    version_meta.insert(
        "negotiation".to_string(),
        json!({
            "exact": negotiation.exact,
            "fallback": negotiation.fallback,
            "compatible": negotiation.compatible,
            "reason": negotiation.reason,
            "requested": negotiation.requested,
            "availableVersions": negotiation.available,
        }),
    );
    Ok(json!({
        "description": declaration.get("description").cloned().unwrap_or(Value::Null),
        "messages": [{
            "role": "user",
            "content": {"type": "text", "text": text},
        }],
        "_meta": {
            "browser-bridge/prompt": {
                "name": name,
                "tags": tags,
                "resources": resources,
                "arguments": arguments,
            },
            "browser-bridge/prompt-version": Value::Object(version_meta),
        },
    }))
}

/// 当前毫秒时间（server 使用）。
pub fn current_ms() -> u64 {
    now_ms()
}

#[cfg(test)]
#[path = "prompts_tests.rs"]
mod tests;
