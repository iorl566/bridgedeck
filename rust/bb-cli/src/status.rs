//! `status` 子命令：调用 daemon 的 `status` RPC，输出人类可读文本或单行 JSON。
//!
//! 人类可读输出逐段对齐 Node `cli/commands/status.mjs`：
//! 标题行 → browsers 表 → sessions 表 → inflight 表（空段有固定占位文案）。
//! JSON 输出的形状见 [`crate::output`]。

use serde_json::{Map, Value};

use crate::args::Args;
use crate::format::{format_time, format_uptime, indent, render_table, truncate_text};
use crate::output;
use crate::rpc;

/// 执行 `status`，返回进程退出码（成功 0、失败 1）。
pub fn run(args: &Args) -> i32 {
    let timeout_ms = match args.timeout_ms() {
        Ok(timeout_ms) => timeout_ms,
        Err(error) => {
            output::emit_arg_failure(Some(output::STATUS_COMMAND), &error);
            output::print_arg_error(&error);
            return 2;
        }
    };
    let mut params = Map::new();
    if let Some(raw) = args.flags.text("views").filter(|value| !value.is_empty()) {
        let views: Vec<Value> = raw
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| Value::String(value.to_string()))
            .collect();
        params.insert("views".to_string(), Value::Array(views));
        if let Some(limit) = args.flags.text("limit") {
            match limit.trim().parse::<i64>() {
                Ok(value) if value > 0 => {
                    params.insert("limit".to_string(), Value::from(value));
                }
                _ => {
                    let error = crate::args::ArgError::new("--limit 需要正整数");
                    if args.json {
                        output::emit_arg_failure(Some("status"), &error);
                    }
                    output::print_arg_error(&error);
                    return 2;
                }
            }
        }
        if let Some(strategy) = args.flags.text("strategy") {
            params.insert("strategy".to_string(), Value::String(strategy.to_string()));
        }
    }
    match rpc::call("status", &Value::Object(params), timeout_ms) {
        Ok(body) => render(&body, args),
        Err(error) => {
            if args.json {
                output::emit_client_failure(output::STATUS_COMMAND, &error);
            } else {
                output::print_text_error(error.code(), &error.to_string());
            }
            1
        }
    }
}

/// 按 `--json` / `--quiet` 渲染 RPC 回包。
fn render(body: &Value, args: &Args) -> i32 {
    let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        if args.json {
            output::emit_daemon_failure(output::STATUS_COMMAND, body);
        } else {
            output::print_daemon_failure(body);
        }
        return 1;
    }
    if args.json {
        output::emit_status_success(body.get("result").unwrap_or(&Value::Null));
        return 0;
    }
    if args.quiet {
        return 0;
    }
    println!("{}", human_text(body.get("result").unwrap_or(&Value::Null)));
    0
}

/// 人类可读文本（不含结尾换行之外的附加内容）。
fn human_text(result: &Value) -> String {
    let object = result.as_object();
    let browsers = array_items(field(object, "browsers"));
    let sessions = array_items(field(object, "sessions"));
    let inflight = array_items(field(object, "inflight"));
    let mut lines: Vec<String> = Vec::new();
    let protocol = match field(object, "protocol") {
        None | Some(Value::Null) => "?".to_string(),
        Some(value) => js_scalar(Some(value)),
    };
    let uptime_ms = field(object, "uptimeMs")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    lines.push(format!(
        "{} v{}  (protocol {}, pid {}, port {}, uptime {})",
        js_scalar(field(object, "service")),
        js_scalar(field(object, "version")),
        protocol,
        js_scalar(field(object, "pid")),
        js_scalar(field(object, "port")),
        format_uptime(uptime_ms)
    ));

    lines.push(String::new());
    lines.push(format!("browsers ({}):", browsers.len()));
    if browsers.is_empty() {
        lines.push("  (无已连接浏览器)".to_string());
    } else {
        lines.push(indent(&browser_table(&browsers)));
    }

    lines.push(String::new());
    lines.push(format!("sessions ({}):", sessions.len()));
    if sessions.is_empty() {
        lines.push("  (无活动 session)".to_string());
    } else {
        lines.push(indent(&session_table(&sessions)));
    }

    lines.push(String::new());
    lines.push(format!("inflight ({}):", inflight.len()));
    if inflight.is_empty() {
        lines.push("  (无进行中命令)".to_string());
    } else {
        lines.push(indent(&inflight_table(&inflight)));
    }
    // 显式 --views 时追加增量视图段落；默认 status 没有 views 字段，不会走到这里。
    let views_text = crate::commands::state_ops::render_status_views(result);
    if !views_text.is_empty() {
        lines.push(views_text);
    }
    lines.join("\n")
}

fn browser_table(browsers: &[&Value]) -> String {
    let show_label = browsers
        .iter()
        .any(|item| !js_or_empty(field(item.as_object(), "label")).is_empty());
    let headers: &[&str] = if show_label {
        &[
            "instance",
            "label",
            "browser",
            "version",
            "ext",
            "connected",
        ]
    } else {
        &["instance", "browser", "version", "ext", "connected"]
    };
    let rows: Vec<Vec<String>> = browsers
        .iter()
        .map(|item| {
            let object = item.as_object();
            let tail = vec![
                js_scalar(field(object, "browser")),
                js_scalar(field(object, "browserVersion")),
                js_scalar(field(object, "extVersion")),
                format_time(
                    field(object, "connectedAt")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                ),
            ];
            let mut row = vec![js_scalar(field(object, "instanceId"))];
            if show_label {
                row.push(js_or_empty(field(object, "label")));
            }
            row.extend(tail);
            row
        })
        .collect();
    render_table(headers, &rows)
}

fn session_table(sessions: &[&Value]) -> String {
    let headers = [
        "session", "instance", "tab", "window", "url", "title", "started",
    ];
    let rows: Vec<Vec<String>> = sessions
        .iter()
        .map(|item| {
            let object = item.as_object();
            vec![
                js_scalar(field(object, "sessionId")),
                js_scalar(field(object, "instanceId")),
                js_scalar(field(object, "tabId")),
                js_scalar(field(object, "windowId")),
                truncate_text(&js_or_empty(field(object, "url")), 48),
                truncate_text(&js_or_empty(field(object, "title")), 32),
                format_time(
                    field(object, "startedAt")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                ),
            ]
        })
        .collect();
    render_table(&headers, &rows)
}

fn inflight_table(inflight: &[&Value]) -> String {
    let headers = ["method", "instance", "tab", "elapsed"];
    let rows: Vec<Vec<String>> = inflight
        .iter()
        .map(|item| {
            let object = item.as_object();
            let tab = match field(object, "tabId") {
                None | Some(Value::Null) => "—".to_string(),
                Some(value) => js_scalar(Some(value)),
            };
            vec![
                js_scalar(field(object, "method")),
                js_scalar(field(object, "instanceId")),
                tab,
                format!("{}ms", js_scalar(field(object, "elapsedMs"))),
            ]
        })
        .collect();
    render_table(&headers, &rows)
}

fn field<'a>(object: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a Value> {
    object.and_then(|map| map.get(key))
}

fn array_items(value: Option<&Value>) -> Vec<&Value> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

/// JS 模板字符串语义：缺失字段打印 `undefined`，`null` 打印 `null`。
fn js_scalar(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// JS `value || ''` 语义（空字符串/0/false/null/缺失都算空）。
fn js_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => {
            if *flag {
                "true".to_string()
            } else {
                String::new()
            }
        }
        Some(Value::Number(number)) => {
            if number.as_f64().unwrap_or(0.0) == 0.0 {
                String::new()
            } else {
                number.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}
