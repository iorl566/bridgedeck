//! MCP `completion/complete`（`mcp/completion.mjs` + `mcp/prompt-completion.mjs` 的纯 Rust 移植）。
//!
//! 支持 prompt 参数（枚举 / 会话 id / HAR 来源 / 自由文本）与资源模板变量
//! （技能参考名 / 会话 id）；单次最多 100 个候选并按游标分页。

use serde_json::{json, Map, Value};

use crate::cursor::{paginate, CursorError};
use crate::prompts;

/// 单次最多候选值。
pub const MAX_VALUES: usize = 100;
/// 单值最大长度。
pub const MAX_VALUE_LENGTH: usize = 256;
/// 参数名最大长度。
pub const MAX_ARGUMENT_NAME_LENGTH: usize = 64;
/// HAR 来源候选上限。
pub const MAX_HAR_SOURCES: usize = 24;

/// 补全错误（server 统一映射 -32602）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionError {
    /// 机器可读错误码。
    pub code: &'static str,
    /// 可读错误消息。
    pub message: String,
}

impl CompletionError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// 已知资源模板（与 resources/templates 顺序一致）。
pub const COMPLETION_TEMPLATES: [(&str, &str, &str); 4] = [
    (
        "bridge://skill/references/{name}",
        "name",
        "skill-references",
    ),
    ("bridge://observation/{session}", "session", "sessions"),
    ("bridge://debug/evidence/{session}", "session", "sessions"),
    ("bridge://debug/journal/{session}", "session", "sessions"),
];

const FREE_FORM_HINTS: [(&str, &str); 12] = [
    ("task", "自然语言任务描述：没有固定候选，直接输入"),
    ("url", "目标 URL：没有固定候选，直接输入"),
    ("constraints", "自然语言约束：没有固定候选，直接输入"),
    ("symptom", "现象描述：没有固定候选，直接输入"),
    ("target", "页面目标（URL/元素）：没有固定候选，直接输入"),
    ("reason", "原因描述：没有固定候选，直接输入"),
    ("goal", "目标描述：没有固定候选，直接输入"),
    ("failure", "失败类型：见枚举候选"),
    (
        "recording",
        "录制 id：没有固定候选，输入 video_list 里看到的 id",
    ),
    ("checks", "校验项：见枚举候选"),
    ("focus", "分析重点：见枚举候选"),
    ("layer", "协议层：见枚举候选"),
];

/// 补全候选目录（由 server 注入）。
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    /// 技能参考文件名。
    pub skill_references: Vec<String>,
    /// 已知会话 id。
    pub sessions: Vec<String>,
    /// 已知 HAR 文件（MCP 服务端当前不注入，保持空）。
    pub har_files: Vec<String>,
}

fn hint_of(name: &str) -> &'static str {
    FREE_FORM_HINTS
        .iter()
        .find(|(argument, _)| *argument == name)
        .map(|(_, hint)| *hint)
        .unwrap_or("自由文本参数：没有固定候选")
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 候选规范化：去空白、去重、超长丢弃。
pub fn normalize_candidates(values: &[String]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        let text = value.trim();
        if text.is_empty() || utf16_len(text) > MAX_VALUE_LENGTH {
            continue;
        }
        if seen.insert(text.to_string()) {
            out.push(text.to_string());
        }
    }
    out
}

/// 前缀/子串匹配并排序（`matchCandidates`）。
pub fn match_candidates(candidates: &[String], value: &str) -> (Vec<String>, &'static str) {
    let list = normalize_candidates(candidates);
    let needle = value.trim().to_lowercase();
    if needle.is_empty() {
        let mut sorted = list;
        sorted.sort();
        return (sorted, "all");
    }
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    let mut substring = Vec::new();
    for candidate in list {
        let lower = candidate.to_lowercase();
        if lower == needle {
            exact.push(candidate);
        } else if lower.starts_with(&needle) {
            prefix.push(candidate);
        } else if lower.contains(&needle) {
            substring.push(candidate);
        }
    }
    exact.sort();
    prefix.sort();
    substring.sort();
    let kind = if !exact.is_empty() {
        "exact"
    } else if !prefix.is_empty() {
        "prefix"
    } else if !substring.is_empty() {
        "substring"
    } else {
        "none"
    };
    let mut values = exact;
    values.extend(prefix);
    values.extend(substring);
    (values, kind)
}

/// 校验 `params` 形状（`validateCompletionParams`）。
fn validate_params(params: &Value) -> Result<(Value, String, String, String), CompletionError> {
    let ref_value = params.get("ref").filter(|value| value.is_object()).cloned();
    let Some(ref_value) = ref_value else {
        return Err(CompletionError::new(
            "E_BAD_ARG",
            "completion/complete 需要 params.ref（ref/prompt 或 ref/resource）",
        ));
    };
    let ref_type = match ref_value.get("type") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => crate::resources::js_string_of(other),
    };
    if ref_type != "ref/prompt" && ref_type != "ref/resource" {
        return Err(CompletionError::new(
            "E_BAD_ARG",
            format!(
                "ref.type 必须是 ref/prompt|ref/resource，实际 {}",
                serde_json::to_string(&ref_type).unwrap_or_else(|_| "\"\"".to_string())
            ),
        ));
    }
    let argument = params.get("argument").filter(|value| value.is_object());
    let Some(argument) = argument else {
        return Err(CompletionError::new(
            "E_ARG_MISSING",
            "completion/complete 需要 params.argument {name, value}",
        ));
    };
    let name = match argument.get("name") {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(other) if !other.is_null() => crate::resources::js_string_of(other).trim().to_string(),
        _ => String::new(),
    };
    if name.is_empty() {
        return Err(CompletionError::new(
            "E_ARG_MISSING",
            "completion/complete 需要 argument.name",
        ));
    }
    if name.chars().count() > MAX_ARGUMENT_NAME_LENGTH {
        return Err(CompletionError::new(
            "E_BAD_ARG",
            format!("argument.name 超长（>{MAX_ARGUMENT_NAME_LENGTH}）"),
        ));
    }
    let value = match argument.get("value") {
        None | Some(Value::Null) => String::new(),
        Some(value) => crate::resources::js_string_of(value),
    };
    Ok((ref_value, name, value, ref_type))
}

struct PromptResult {
    values: Vec<String>,
    total: usize,
    match_kind: &'static str,
    free_form: bool,
    source: &'static str,
    prompt: String,
    hint: Option<String>,
}

fn complete_prompt(
    ref_value: &Value,
    argument: &str,
    value: &str,
    catalog: &Catalog,
) -> Result<PromptResult, CompletionError> {
    let name = match ref_value.get("name") {
        Some(Value::String(text)) => text.clone(),
        Some(other) if !other.is_null() => crate::resources::js_string_of(other),
        _ => String::new(),
    };
    if prompts::row(&name).is_none() {
        return Err(CompletionError::new(
            "E_NOT_FOUND",
            format!(
                "未知 prompt：{name}（可用：{}）",
                prompts::names().join(", ")
            ),
        ));
    }
    let specs = prompts::argument_specs(&name);
    let declared = specs
        .iter()
        .find(|spec| spec.get("name").and_then(Value::as_str) == Some(argument));
    let Some(declared) = declared else {
        let available: Vec<String> = specs
            .iter()
            .filter_map(|spec| spec.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
        return Err(CompletionError::new(
            "E_ARG_UNEXPECTED",
            format!(
                "prompt {name} 不接受参数 {argument}（可用：{}）",
                available.join(", ")
            ),
        ));
    };
    if let Some(values_enum) = declared.get("enum").and_then(Value::as_array) {
        let candidates: Vec<String> = values_enum
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let (values, match_kind) = match_candidates(&candidates, value);
        return Ok(PromptResult {
            total: values.len(),
            values,
            match_kind,
            free_form: false,
            source: "prompt-enum",
            prompt: name,
            hint: None,
        });
    }
    // 目录感知的动态来源：session / source。
    if argument == "session" {
        let (values, match_kind) = match_candidates(&catalog.sessions, value);
        if !values.is_empty() {
            return Ok(PromptResult {
                total: values.len(),
                values,
                match_kind,
                free_form: false,
                source: "sessions",
                prompt: name,
                hint: None,
            });
        }
        return Ok(PromptResult {
            values: Vec::new(),
            total: 0,
            match_kind: "none",
            free_form: true,
            source: "prompt-free-form",
            prompt: name,
            hint: Some(
                "当前没有已知会话 id：先调用 browser_session_start 或 browser_sessions".to_string(),
            ),
        });
    }
    if argument == "source" {
        let har_files: Vec<String> = catalog
            .har_files
            .iter()
            .take(MAX_HAR_SOURCES)
            .cloned()
            .collect();
        let mut candidates = vec!["latest".to_string()];
        candidates.extend(har_files.iter().cloned());
        let (values, match_kind) = match_candidates(&candidates, value);
        return Ok(PromptResult {
            total: values.len(),
            values,
            match_kind,
            free_form: false,
            source: "har-sources",
            prompt: name,
            hint: if har_files.is_empty() {
                Some("没有已知 HAR 文件：latest 表示从当前会话导出".to_string())
            } else {
                None
            },
        });
    }
    Ok(PromptResult {
        values: Vec::new(),
        total: 0,
        match_kind: "none",
        free_form: true,
        source: "prompt-free-form",
        prompt: name,
        hint: Some(hint_of(argument).to_string()),
    })
}

struct ResourceResult {
    values: Vec<String>,
    total: usize,
    match_kind: &'static str,
    free_form: bool,
    source: &'static str,
    uri_template: String,
    hint: Option<String>,
}

fn complete_resource(
    ref_value: &Value,
    argument: &str,
    value: &str,
    catalog: &Catalog,
) -> Result<ResourceResult, CompletionError> {
    let uri_template = match ref_value.get("uri") {
        Some(Value::String(text)) => text.clone(),
        Some(other) if !other.is_null() => crate::resources::js_string_of(other),
        _ => String::new(),
    };
    if uri_template.is_empty() {
        return Err(CompletionError::new(
            "E_BAD_ARG",
            "ref/resource 需要 ref.uri（模板字符串）",
        ));
    }
    let Some((_, variable, source)) = COMPLETION_TEMPLATES
        .iter()
        .find(|(template, _, _)| *template == uri_template)
    else {
        let available: Vec<&str> = COMPLETION_TEMPLATES
            .iter()
            .map(|(template, _, _)| *template)
            .collect();
        return Err(CompletionError::new(
            "E_NOT_FOUND",
            format!(
                "未知资源模板：{uri_template}（可用：{}）",
                available.join(", ")
            ),
        ));
    };
    if *variable != argument {
        return Err(CompletionError::new(
            "E_ARG_UNEXPECTED",
            format!("资源模板 {uri_template} 的变量是 {variable}，不是 {argument}"),
        ));
    }
    let candidates: Vec<String> = if *source == "skill-references" {
        normalize_candidates(&catalog.skill_references)
    } else {
        normalize_candidates(&catalog.sessions)
    };
    let (values, match_kind) = match_candidates(&candidates, value);
    let hint = if *source == "sessions" && candidates.is_empty() {
        Some("当前没有已知会话 id：先调用 browser_session_start 或 browser_sessions".to_string())
    } else {
        None
    };
    Ok(ResourceResult {
        total: values.len(),
        values,
        match_kind,
        free_form: false,
        source,
        uri_template: uri_template.clone(),
        hint,
    })
}

/// `completion/complete` 主入口。
///
/// 分页阶段的游标/上限错误以 `CursorError` 返回（server 按现有实现映射为 -32603）。
pub fn complete(params: &Value, catalog: &Catalog) -> Result<Value, CompletionFailure> {
    let (ref_value, argument, value, ref_type) =
        validate_params(params).map_err(CompletionFailure::Completion)?;
    let mut response = Map::new();
    let (values, total, match_kind, free_form, source, hint, prompt_name, uri_template) =
        if ref_type == "ref/prompt" {
            let result = complete_prompt(&ref_value, &argument, &value, catalog)
                .map_err(CompletionFailure::Completion)?;
            (
                result.values,
                result.total,
                result.match_kind,
                result.free_form,
                result.source,
                result.hint,
                Some(result.prompt),
                None,
            )
        } else {
            let result = complete_resource(&ref_value, &argument, &value, catalog)
                .map_err(CompletionFailure::Completion)?;
            (
                result.values,
                result.total,
                result.match_kind,
                result.free_form,
                result.source,
                result.hint,
                None,
                Some(result.uri_template),
            )
        };
    // 分页：limit 缺省 100；非数字/0 回退 100；上限 100。
    let limit_value = params.get("limit").filter(|item| !item.is_null());
    let effective_limit = match limit_value {
        None => MAX_VALUES,
        Some(item) => {
            let numeric = crate::resources::number_as_f64(Some(item)).unwrap_or(0.0);
            let effective = if !numeric.is_finite() || numeric == 0.0 {
                MAX_VALUES as f64
            } else {
                numeric.min(MAX_VALUES as f64)
            };
            if effective.fract() != 0.0 || effective < 1.0 {
                // 交给 normalize_limit 的口径：报 CursorError。
                return Err(CompletionFailure::Cursor(CursorError {
                    code: "E_BAD_ARG",
                    message: format!(
                        "分页 limit 必须是 ≥1 的整数，实际 {}",
                        serde_json::to_string(item).unwrap_or_else(|_| "null".to_string())
                    ),
                }));
            }
            effective as usize
        }
    };
    let cursor_value = params.get("cursor").filter(|item| !item.is_null());
    let page = paginate(
        &values,
        cursor_value,
        Some(&json!(effective_limit)),
        "completion",
        MAX_VALUES,
        MAX_VALUES,
    )
    .map_err(CompletionFailure::Cursor)?;
    response.insert(
        "completion".to_string(),
        json!({
            "values": page.page,
            "total": total,
            "hasMore": page.has_more,
        }),
    );
    if let Some(next) = &page.next_cursor {
        response.insert("nextCursor".to_string(), json!(next));
    }
    let mut meta = Map::new();
    meta.insert("refType".to_string(), json!(ref_type));
    if ref_type == "ref/prompt" {
        meta.insert("prompt".to_string(), json!(prompt_name.unwrap_or_default()));
    } else {
        meta.insert(
            "uriTemplate".to_string(),
            json!(uri_template.unwrap_or_default()),
        );
    }
    meta.insert("argument".to_string(), json!(argument));
    meta.insert("value".to_string(), json!(value));
    meta.insert("matchKind".to_string(), json!(match_kind));
    meta.insert("freeForm".to_string(), json!(free_form));
    meta.insert("source".to_string(), json!(source));
    meta.insert("candidates".to_string(), json!(total));
    meta.insert("returned".to_string(), json!(page.page.len()));
    meta.insert("hasMore".to_string(), json!(page.has_more));
    meta.insert("nextCursor".to_string(), json!(page.next_cursor));
    meta.insert("maxValues".to_string(), json!(MAX_VALUES));
    if let Some(hint) = hint {
        meta.insert("hint".to_string(), json!(hint));
    }
    response.insert(
        "_meta".to_string(),
        json!({"browser-bridge/completion": Value::Object(meta)}),
    );
    Ok(Value::Object(response))
}

/// 补全失败：参数/语义错误（-32602）或分页错误（-32603）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionFailure {
    /// 补全语义错误。
    Completion(CompletionError),
    /// 分页游标/上限错误。
    Cursor(CursorError),
}

#[cfg(test)]
#[path = "completion_tests.rs"]
mod tests;
