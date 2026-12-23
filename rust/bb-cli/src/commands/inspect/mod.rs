//! `inspect` 命令组：observe / snapshot / get-html / console / network / evaluate /
//! actionable / extract* / visuals。
//!
//! 对应 Node `cli/commands/page.mjs`、`cli/commands/network.mjs`、`cli/commands/extract.mjs`。
//! 方法名映射（查源码确认，不猜）：
//! - `observe` → `observe`；`--frames` → `observe-frames`；`visuals` → `observe` + `visualOnly:true`
//! - `snapshot` → `snapshot`；`actionable` → `actionable`；`get-html` → `get-html`；`evaluate` → `evaluate`
//! - `console` → `console`；`network [list|waterfall|detail|replay|start|stop]` → `network.*`（默认 list）
//! - `extract [default|discover|list|table]` → `extract` / `extract.discover` / `extract.list` / `extract.table`
//!
//! 未做（报告里标注）：`get-html --out` 落盘、observe 的文本渲染（只给精简文本）、
//! `refs`（Node 侧未找到对应 RPC 方法，先不猜）。

use serde_json::Value;

use crate::args::{ArgError, Args};
use crate::commands::common::Call;

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "observe" => observe(args, false),
        "visuals" => observe(args, true),
        "snapshot" => snapshot(args),
        "actionable" => actionable(args),
        "get-html" => get_html(args),
        "evaluate" => evaluate(args),
        "console" => console(args),
        "network" => network(args),
        "extract" => extract(args),
        _ => return None,
    })
}

fn observe(args: &Args, visual_only: bool) -> Result<i32, ArgError> {
    let frames = args.flags.enabled("frames");
    let method = if frames { "observe-frames" } else { "observe" };
    let command = if visual_only { "visuals" } else { "observe" };
    let mut call = Call::with_control(args, command, method)?
        .bool_flag(args, "probe-hover", "probeHover")
        .bool_flag(args, "closed-shadow", "closedShadow")
        .bool_flag(args, "vom", "vom")
        .bool_flag(args, "ax", "ax")
        .bool_flag(args, "facts", "facts");
    if visual_only {
        call = call.insert("visualOnly", Value::Bool(true));
    }
    call.send_with_mut(args, |body| {
        let mut result = body.get("result").cloned().unwrap_or(Value::Null);
        let observation = result
            .get("observation")
            .or_else(|| result.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let url = result
            .get("url")
            .or_else(|| result.pointer("/context/url"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = result
            .get("title")
            .or_else(|| result.pointer("/context/title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let refs = result.get("refs").and_then(Value::as_u64).unwrap_or(0);
        let mut saved_to: Option<String> = None;
        if let Some(out) = args.flags.text("save-full") {
            let raw = std::path::PathBuf::from(out);
            let target = if raw.is_absolute() {
                raw
            } else {
                std::env::current_dir().unwrap_or_default().join(raw)
            };
            let write = || -> std::io::Result<()> {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let temp = target.with_file_name(format!(
                    "{}.tmp-{}",
                    target
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("observation"),
                    std::process::id()
                ));
                std::fs::write(&temp, &observation)?;
                if let Err(error) = std::fs::rename(&temp, &target) {
                    let _ = std::fs::remove_file(&temp);
                    return Err(error);
                }
                Ok(())
            };
            if write().is_ok() {
                saved_to = Some(target.display().to_string());
            }
        }
        if let Some(saved_to) = &saved_to {
            if let Some(object) = result.as_object_mut() {
                object.insert("savedTo".to_string(), Value::String(saved_to.clone()));
            }
            if let Some(object) = body.as_object_mut() {
                object.insert("result".to_string(), result.clone());
            }
        }
        let mut lines = Vec::new();
        if !url.is_empty() {
            lines.push(format!("url: {url}"));
        }
        if !title.is_empty() {
            lines.push(format!("title: {title}"));
        }
        lines.push(observation.trim().to_string());
        lines.push(format!("refs: {refs}"));
        if let Some(saved_to) = saved_to {
            lines.push(format!("已保存：{saved_to}"));
        }
        lines.join("\n")
    })
}

fn snapshot(args: &Args) -> Result<i32, ArgError> {
    Call::with_control(args, "snapshot", "snapshot")?.send_with(args, |body| {
        body.get("result")
            .and_then(|value| value.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    })
}

fn actionable(args: &Args) -> Result<i32, ArgError> {
    // Node：actionable 的目标是必填（文案含 --text 选项说明）
    Call::with_control(args, "actionable", "actionable")?
        .target_required(args, 0, "缺少参数 <ref|selector> 或 --text")?
        .send_with(args, |body| body.to_string())
}

fn get_html(args: &Args) -> Result<i32, ArgError> {
    Call::with_control(args, "get-html", "get-html")?
        .target_optional(args, 0)?
        .send_with(args, |body| {
            body.get("result")
                .and_then(|value| value.get("html"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
}

fn evaluate(args: &Args) -> Result<i32, ArgError> {
    if args.flags.enabled("unverified")
        && (args.flags.text("observation").is_some()
            || args.flags.text("expect").is_some()
            || args.flags.text("depends-on").is_some())
    {
        return Err(ArgError::with_code(
            "E_ARG_CONFLICT",
            "--unverified 不能与 --expect/--depends-on/--observation 同时使用",
        )
        .with_hint("去掉 --unverified，或去掉 --expect/--depends-on/--observation。")
        .with_usage("bridge evaluate <expression> [--unverified]"));
    }
    let code = args
        .flags
        .text("code")
        .map(str::to_string)
        .or_else(|| args.command_args().first().cloned())
        .ok_or_else(|| ArgError::new("evaluate 需要 <code> 或 --code <js>"))?;
    Call::with_control(args, "evaluate", "evaluate")?
        .insert("expression", Value::String(code))
        .bool_flag(args, "unverified", "unverified")
        .send_with(args, |body| {
            let value = body.get("result").and_then(|result| result.get("value"));
            match value {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => "null".to_string(),
            }
        })
}

fn console(args: &Args) -> Result<i32, ArgError> {
    let call = Call::with_control(args, "console", "console")?
        .int_flag(args, "since", "since")?
        .int_flag(args, "cursor", "since")?
        .int_flag(args, "limit", "limit")?
        .int_flag(args, "max-text-chars", "maxTextChars")?
        .bool_flag(args, "include-stack", "includeStack");
    call.send_with(args, |body| {
        let entries = body
            .get("result")
            .and_then(|result| result.get("entries"))
            .and_then(Value::as_array)
            .map(|items| items.len())
            .unwrap_or(0);
        format!("console entries: {entries}")
    })
}

/// `network [list|waterfall|detail|replay|start|stop]`，默认 `list`。
fn network(args: &Args) -> Result<i32, ArgError> {
    let rest = args.command_args();
    let sub = rest.first().map(String::as_str).unwrap_or("list");
    let method: &'static str = match sub {
        "start" => "network.start",
        "stop" => "network.stop",
        "waterfall" => "network.waterfall",
        "detail" => "network.detail",
        "replay" => "network.replay",
        _ => "network.list",
    };
    let mut call = Call::with_control(args, "network", method)?
        .bool_flag(args, "bodies", "bodies")
        .int_flag(args, "limit", "limit")?
        .text_flag(args, "filter", "filter")
        .text_flag(args, "resource-type", "resourceType");
    if sub == "detail" || sub == "replay" {
        if let Some(id) = args
            .flags
            .text("id")
            .or_else(|| rest.get(1).map(String::as_str))
        {
            match id.parse::<i64>() {
                Ok(number) => call = call.insert("id", Value::from(number)),
                Err(_) => call = call.insert("id", Value::String(id.to_string())),
            }
        }
    }
    call.send_with(args, |body| body.to_string())
}

fn csv_escape(raw: &str, csv_safe: bool) -> String {
    let mut text = raw.to_string();
    if csv_safe
        && text
            .chars()
            .next()
            .is_some_and(|first| matches!(first, '=' | '+' | '-' | '@'))
    {
        text.insert(0, '\'');
    }
    if text
        .chars()
        .any(|ch| matches!(ch, '"' | ',' | '\n' | '\r'))
    {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn extract_to_csv(result: &Value, csv_safe: bool) -> String {
    let columns = result
        .get("columns")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows = result
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let header: Vec<String> = columns
        .iter()
        .map(|column| {
            let label = column
                .get("label")
                .or_else(|| column.get("key"))
                .and_then(Value::as_str)
                .unwrap_or("");
            csv_escape(label, csv_safe)
        })
        .collect();
    lines.push(header.join(","));
    for row in rows {
        let cells: Vec<String> = columns
            .iter()
            .map(|column| {
                let key = column.get("key").and_then(Value::as_str).unwrap_or("");
                let raw = row.get(key).map(|value| match value {
                    Value::String(text) => text.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                });
                csv_escape(&raw.unwrap_or_default(), csv_safe)
            })
            .collect();
        lines.push(cells.join(","));
    }
    format!("{}\r\n", lines.join("\r\n"))
}

/// `extract [default|discover|list|table]`，默认 `extract`。
fn extract(args: &Args) -> Result<i32, ArgError> {
    let rest = args.command_args();
    let sub = rest.first().map(String::as_str).unwrap_or("default");
    let method: &'static str = match sub {
        "discover" => "extract.discover",
        "list" => "extract.list",
        "table" => "extract.table",
        _ => "extract",
    };
    let mut call = Call::with_control(args, "extract", method)?
        .bool_flag(args, "csv-safe", "csvSafe")
        .int_flag(args, "max-rows", "maxRows")?
        .int_flag(args, "max-columns", "maxColumns")?
        .int_flag(args, "max-cells", "maxCells")?
        .text_flag(args, "item-selector", "itemSelector");
    call = call.target_optional(args, 1)?;
    let format = args
        .flags
        .text("format")
        .unwrap_or("json")
        .to_ascii_lowercase();
    let out = args.flags.text("out").map(str::to_string);
    let csv_safe = args.flags.enabled("csv-safe");
    call.send_with_mut(args, move |body| {
        if format != "csv" {
            return body.to_string();
        }
        let Some(out) = out else {
            return body.to_string();
        };
        let target = {
            let raw = std::path::PathBuf::from(&out);
            if raw.is_absolute() {
                raw
            } else {
                std::env::current_dir().unwrap_or_default().join(raw)
            }
        };
        let result = body.get("result").cloned().unwrap_or(Value::Null);
        let csv = extract_to_csv(&result, csv_safe);
        let write = || -> std::io::Result<()> {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, format!("\u{feff}{csv}"))
        };
        if let Err(error) = write() {
            let message = format!("写入 CSV 失败（{}）：{error}", target.display());
            if let Some(object) = body.as_object_mut() {
                *object = serde_json::Map::new();
                object.insert("ok".to_string(), Value::Bool(false));
                object.insert(
                    "error".to_string(),
                    serde_json::json!({"code": "E_ENV", "message": message}),
                );
            }
            return message;
        }
        let rows = result
            .get("rowCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if let Some(object) = body.get_mut("result").and_then(Value::as_object_mut) {
            object.insert("path".to_string(), Value::String(target.display().to_string()));
            object.insert("format".to_string(), Value::String("csv".to_string()));
        }
        format!("已导出 CSV：{}（{rows} 行）", target.display())
    })
}

#[cfg(test)]
mod tests;
