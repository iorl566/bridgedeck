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
    call.send_with(args, |body| {
        let result = body.get("result");
        let text = result
            .and_then(|value| value.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let refs = result
            .and_then(|value| value.get("refs"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        format!("{}\nrefs: {refs}", text.trim())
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
    call.send_with(args, |body| body.to_string())
}

#[cfg(test)]
mod tests;
