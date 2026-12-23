//! `read` 子命令：对齐 Node `cli/commands/read-drag.mjs` 的 `cmdRead` 核心子集。
//!
//! RPC 方法名 `read`；参数与 Node 逐字段一致（session/tabId/context/observation、
//! maxNodes、maxBytes、expectRevision、all / ref|selector|text|stableRef、fields）。
//! 人类可读输出复刻 Node 的表格：列 `ref/tag/type/name/value/flags`，
//! password 掩码 `********`、selectedOptions / files 用 ` | ` 连接、文本截断。
//!
//! 明确不实现（解析阶段接受、执行前用 `E_UNSUPPORTED_CAPABILITY` 拒绝）：
//! `--closed-shadow-text`（Node 会走 `shadow.read`）。

use serde_json::{json, Map, Value};

use crate::args::{self, int_flag, reject_unsupported, ArgError, Args};
use crate::control;
use crate::format::{render_table, truncate_text};
use crate::output;
use crate::rpc;
use crate::target::{resolve_target, Target};

/// 子命令名（JSON 信封的 `command` 字段）。
pub const COMMAND: &str = "read";

/// read 特有的「已解析但未实现」选项。
const UNSUPPORTED_FLAGS: &[&str] = &["closed-shadow-text"];
/// `--expect-revision` 的错误文案（Node read 分支，与 click 文案不同）。
const REVISION_MESSAGE: &str = "--expect-revision 需要 ≥0 的整数（取自 observe/read 的 revision）";

/// 解析后的 `read` 调用参数。
#[derive(Debug, Default)]
pub struct Options {
    /// 直接发给 daemon 的 RPC params。
    pub params: Map<String, Value>,
    /// `--closed-shadow-text` → `shadow.read`。
    pub shadow: bool,
}

impl Options {
    /// 真实环境变量来源。
    pub fn parse(args: &Args) -> Result<Self, ArgError> {
        Self::parse_with(args, &|name| std::env::var(name).ok())
    }

    /// 可注入环境变量来源（单测不依赖真实环境）。
    pub fn parse_with(args: &Args, env: &dyn Fn(&str) -> Option<String>) -> Result<Self, ArgError> {
        let flags = &args.flags;
        // 1) Node cmdRead 的第一分支：closed-shadow-text → shadow.read（CDP pierce）。
        if let Some(text) = flags.text("closed-shadow-text") {
            let mut params = Map::new();
            control::apply_with(flags, &mut params, env)?;
            params.insert("text".to_string(), json!(text));
            return Ok(Self {
                params,
                shadow: true,
            });
        }
        let _ = UNSUPPORTED_FLAGS;
        // 2) withControl（Node 在第 36 行先建 params；tab-id 校验也在这里）。
        let mut params = Map::new();
        control::apply_with(flags, &mut params, env)?;
        reject_unsupported(flags, control::UNSUPPORTED_CONTROL_FLAGS)?;
        // 3) max-nodes / max-bytes / expect-revision。
        if let Some(max_nodes) = int_flag(flags, "max-nodes", 1)? {
            params.insert("maxNodes".to_string(), json!(max_nodes));
        }
        if let Some(max_bytes) = int_flag(flags, "max-bytes", 1)? {
            params.insert("maxBytes".to_string(), json!(max_bytes));
        }
        if let Some(revision) = args::expect_revision(flags, REVISION_MESSAGE)? {
            params.insert("expectRevision".to_string(), json!(revision));
        }
        // 4) --all 优先；否则解析目标（非必填）。
        if flags.enabled("all") {
            params.insert("all".to_string(), json!(true));
        } else if let Some(target) = resolve_target(flags, args.command_args(), 0, false)? {
            target.insert_into(&mut params);
        }
        // 5) --fields-json：先校验 JSON/非空数组，再要求目标（Node 的判定顺序）。
        if let Some(text) = flags.text("fields-json") {
            let fields: Value = serde_json::from_str(text)
                .map_err(|error| ArgError::new(format!("--fields-json 不是合法 JSON：{error}")))?;
            let empty = fields
                .as_array()
                .map(|items| items.is_empty())
                .unwrap_or(true);
            if empty {
                return Err(ArgError::new("--fields-json 需要非空数组"));
            }
            let target = resolve_target(flags, args.command_args(), 0, true)?
                .unwrap_or(Target::Selector(String::new()));
            params.insert("fields".to_string(), fields);
            target.insert_into(&mut params);
        }
        Ok(Self {
            params,
            shadow: false,
        })
    }
}

/// 执行 `read`，返回进程退出码（参数错误通过 `Err` 交给 main 统一输出）。
pub fn run(args: &Args) -> Result<i32, ArgError> {
    let options = Options::parse(args)?;
    let timeout_ms = args.timeout_ms()?;
    Ok(execute(&options, timeout_ms, args))
}

fn execute(options: &Options, timeout_ms: u64, args: &Args) -> i32 {
    let method = if options.shadow {
        "shadow.read"
    } else {
        COMMAND
    };
    let params = Value::Object(options.params.clone());
    let body = match rpc::call(method, &params, timeout_ms) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure(method, &error);
            } else {
                output::print_text_error(error.code(), &error.to_string());
            }
            return 1;
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure(method, &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return 1;
    }
    if args.json {
        output::emit_page_success(method, &body);
        return 0;
    }
    if args.quiet {
        return 0;
    }
    if options.shadow {
        let result = body.get("result").unwrap_or(&Value::Null);
        let text = result
            .get("matched")
            .or_else(|| result.get("text"))
            .or_else(|| result.get("value"))
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| result.to_string());
        println!("{text}");
        return 0;
    }
    println!(
        "{}",
        render_fields(body.get("result").unwrap_or(&Value::Null))
    );
    0
}

/// 人类可读文本：`(没有可读字段)` 或 Node read 表格（列 ref/tag/type/name/value/flags）。
pub fn render_fields(result: &Value) -> String {
    let fields: Vec<&Value> = result
        .get("fields")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    if fields.is_empty() {
        return "(没有可读字段)".to_string();
    }
    let rows: Vec<Vec<String>> = fields
        .iter()
        .map(|field| {
            let object = field.as_object();
            vec![
                js_text_or_empty(field_of(object, "ref")),
                js_text_or_empty(field_of(object, "tag")),
                js_text_or_empty(field_of(object, "type")),
                truncate_text(&js_text_or_empty(field_of(object, "name")), 20),
                mask_field_value(field),
                field_flags(field),
            ]
        })
        .collect();
    render_table(&["ref", "tag", "type", "name", "value", "flags"], &rows)
}

/// Node `maskFieldValue`：password 全掩码；下拉/文件用 ` | ` 连接；其余截断 60。
fn mask_field_value(field: &Value) -> String {
    let object = field.as_object();
    if field_of(object, "type").and_then(Value::as_str) == Some("password") {
        return "********".to_string();
    }
    if let Some(options) = field_of(object, "selectedOptions").and_then(Value::as_array) {
        if !options.is_empty() {
            let picked: Vec<String> = options
                .iter()
                .map(|item| {
                    let entry = item.as_object();
                    // Node `item.label || item.value`（空 label 回落到 value）。
                    let label = js_string(field_of(entry, "label"));
                    if label.is_empty() {
                        js_string(field_of(entry, "value"))
                    } else {
                        label
                    }
                })
                .collect();
            return picked.join(" | ");
        }
    }
    if let Some(files) = field_of(object, "files").and_then(Value::as_array) {
        if !files.is_empty() {
            let names: Vec<String> = files.iter().map(|item| js_string(Some(item))).collect();
            return names.join(" | ");
        }
    }
    truncate_text(&js_string(field_of(object, "value")), 60)
}

/// Node `fieldFlags`：disabled/readonly/required 取真值，checked 必须严格为 true。
fn field_flags(field: &Value) -> String {
    let object = field.as_object();
    let mut flags: Vec<&str> = Vec::new();
    for (key, label) in [
        ("disabled", "disabled"),
        ("readonly", "readonly"),
        ("required", "required"),
    ] {
        if js_truthy(field_of(object, key)) {
            flags.push(label);
        }
    }
    if field_of(object, "checked") == Some(&Value::Bool(true)) {
        flags.push("checked");
    }
    flags.join(",")
}

fn field_of<'a>(object: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    object.and_then(|map| map.get(key))
}

/// JS 真值语义（`false` / `0` / `""` / `null` / 缺失为假）。
fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|value| value != 0.0).unwrap_or(true),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Node `value || ''` 语义。
fn js_text_or_empty(value: Option<&Value>) -> String {
    if js_truthy(value) {
        js_string(value)
    } else {
        String::new()
    }
}

/// JS `String(value)` 语义；`null`/`undefined` 输出空串（字段表格里等价于空单元格）。
fn js_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(|value| value.to_string())
            .unwrap_or_else(|| number.to_string()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| js_string(Some(item)))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;
