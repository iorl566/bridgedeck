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

use serde_json::{json, Value};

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
        .bool_flag(args, "facts", "facts")
        .bool_flag(args, "vom-deep", "vomDeep")
        .bool_flag(args, "vom-tree", "vomTree")
        .bool_flag(args, "vom-rank", "vomRank")
        .bool_flag(args, "vom-explain", "vomExplain")
        .bool_flag(args, "vom-exclude-hidden", "vomExcludeHidden")
        .bool_flag(args, "vom-group-context", "vomGroupContext")
        .bool_flag(args, "actions", "actions")
        .bool_flag(args, "debug-surfaces", "debugSurfaces")
        .bool_flag(args, "force", "force")
        .bool_flag(args, "fallback-ax", "fallbackAx")
        .bool_flag(args, "compare-ax", "compareAx")
        .bool_flag(args, "cdp-frames", "cdpFrames")
        .bool_flag(args, "delta", "delta")
        .text_flag(args, "cursor", "cursor")
        .text_flag(args, "baseline", "baseline")
        .text_flag(args, "vom-profile", "vomProfile")
        .text_flag(args, "vom-billing-model", "vomBillingModel")
        .text_flag(args, "pipeline", "pipeline")
        .int_flag(args, "max-tokens", "maxTokens")?
        .int_flag(args, "max-depth", "maxDepth")?
        .int_flag(args, "vom-top", "vomTop")?
        .int_flag(args, "vom-max-nodes", "vomMaxNodes")?
        .int_flag(args, "vom-max-tokens", "vomMaxTokens")?
        .int_flag(args, "vom-per-group", "vomPerGroup")?
        .int_flag(args, "vom-group-tokens", "vomGroupTokens")?
        .int_flag(args, "vom-semantic-max-groups", "vomSemanticMaxGroups")?
        .int_flag(args, "vom-semantic-max-tokens", "vomSemanticMaxTokens")?
        .int_flag(args, "deep-max-tokens", "deepMaxTokens")?;
    if let Some(score) = args.flags.text("vom-min-score") {
        if let Ok(number) = score.trim().parse::<f64>() {
            call = call.insert("vomMinScore", serde_json::json!(number));
        }
    }
    if let Some(score) = args.flags.text("vom-semantic-min-score") {
        if let Ok(number) = score.trim().parse::<f64>() {
            call = call.insert("vomSemanticMinScore", serde_json::json!(number));
        }
    }
    if let Some(weights) = args.flags.text("vom-weights") {
        let mut map = serde_json::Map::new();
        for pair in weights.split(',').filter(|item| !item.trim().is_empty()) {
            let mut parts = pair.splitn(2, '=');
            let key = parts.next().unwrap_or("").trim();
            let value = parts
                .next()
                .and_then(|raw| raw.trim().parse::<f64>().ok())
                .ok_or_else(|| {
                    ArgError::new(format!(
                        "--vom-weights 需要 key=number 形式（逗号分隔），收到 \"{weights}\""
                    ))
                })?;
            if !key.is_empty() {
                map.insert(key.to_string(), serde_json::json!(value));
            }
        }
        call = call.insert("vomWeights", Value::Object(map));
    }
    if args.flags.text("find").is_some() || args.flags.text("start-line").is_some() || args.flags.enabled("full") {
        call = call.insert("force", Value::Bool(true));
    }
    if visual_only {
        call = call.insert("visualOnly", Value::Bool(true));
    }
    call.send_with_mut(args, |body| {
        let mut result = body.get("result").cloned().unwrap_or(Value::Null);
        let full_observation = result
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
        let all_lines: Vec<&str> = full_observation.split('\n').collect();
        let mut observation = full_observation.clone();
        let mut search: Option<Value> = None;
        let mut matched_lines: Option<Vec<String>> = None;
        let mut line_range: Option<Value> = None;
        if let Some(find) = args.flags.text("find").filter(|value| !value.is_empty()) {
            let context = args
                .flags
                .text("context-lines")
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let needle = find.to_lowercase();
            let matches: Vec<usize> = all_lines
                .iter()
                .enumerate()
                .filter(|(_, line)| line.to_lowercase().contains(&needle))
                .map(|(index, _)| index)
                .collect();
            let mut selected: Vec<usize> = Vec::new();
            for index in &matches {
                let start = index.saturating_sub(context);
                let end = (*index + context).min(all_lines.len().saturating_sub(1));
                for line in start..=end {
                    if !selected.contains(&line) {
                        selected.push(line);
                    }
                }
            }
            selected.sort_unstable();
            let matched: Vec<String> = selected
                .iter()
                .map(|index| all_lines[*index].to_string())
                .collect();
            observation = matched.join("\n");
            search = Some(json!({
                "query": find,
                "totalMatches": matches.len(),
                "contextLines": context,
            }));
            matched_lines = Some(matched);
        } else if let Some(start) = args
            .flags
            .text("start-line")
            .and_then(|value| value.trim().parse::<usize>().ok())
        {
            let start = start.max(1);
            let total = all_lines.len();
            let count = args
                .flags
                .text("line-count")
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or_else(|| total.saturating_sub(start - 1));
            let begin = (start - 1).min(total);
            let end = (begin + count).min(total);
            observation = all_lines[begin..end].join("\n");
            line_range = Some(json!({
                "startLine": start,
                "totalLines": total,
                "endLine": end,
            }));
        }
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
                std::fs::write(&temp, &full_observation)?;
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
        if let Some(object) = result.as_object_mut() {
            object.insert("observation".to_string(), Value::String(observation.clone()));
            if let Some(search) = &search {
                object.insert("search".to_string(), search.clone());
            }
            if let Some(matched) = &matched_lines {
                object.insert("matchedLines".to_string(), json!(matched));
            }
            if let Some(range) = &line_range {
                object.insert("lineRange".to_string(), range.clone());
            }
            if let Some(saved_to) = &saved_to {
                object.insert("savedTo".to_string(), Value::String(saved_to.clone()));
            }
        }
        if let Some(object) = body.as_object_mut() {
            object.insert("result".to_string(), result.clone());
        }
        // 观察缓存（供 `bridge view` 本地分页/检索）：按会话写入 BB_HOME/observations。
        if let Some(session) = args.flags.text("session").filter(|value| !value.is_empty()) {
            let at = result
                .get("at")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_millis() as u64)
                        .unwrap_or(0)
                });
            let directory = bb_client::discovery::resolve_home().join("observations");
            if std::fs::create_dir_all(&directory).is_ok() {
                let safe: String = session
                    .chars()
                    .map(|character| {
                        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                            character
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let payload = json!({
                    "session": session,
                    "url": url,
                    "title": title,
                    "at": at,
                    "refs": refs,
                    "observation": full_observation,
                });
                let _ = std::fs::write(
                    directory.join(format!("{safe}.json")),
                    payload.to_string(),
                );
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
    let mut call = Call::with_control(args, "evaluate", "evaluate")?
        .insert("expression", Value::String(code))
        .bool_flag(args, "unverified", "unverified");
    for (flag, key) in [
        ("await-promise", "awaitPromise"),
        ("return-by-value", "returnByValue"),
    ] {
        if let Some(raw) = args.flags.text(flag) {
            match raw.trim() {
                "true" => call = call.insert(key, Value::Bool(true)),
                "false" => call = call.insert(key, Value::Bool(false)),
                other => {
                    return Err(ArgError::with_code(
                        "E_ARG_USAGE",
                        format!("--{flag} 只接受 true|false，收到 \"{other}\""),
                    ));
                }
            }
        }
    }
    call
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
    // HAR 批量重放与 `debug replay --replay-file` 共用 HAR 解析/定位逻辑，
    // 实现在 commands::debug（这里只做委托，不改动其它 network 子命令）。
    if sub == "replay-har" {
        return crate::commands::debug::network_replay_har(args);
    }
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
        .int_flag(args, "max-bytes", "maxBytes")?
        .text_flag(args, "cursor", "cursor")
        .text_flag(args, "item-selector", "itemSelector");
    call = call.target_optional(args, 1)?;
    if method == "extract.table" {
        if let Some(raw) = args.flags.text("target") {
            let target = raw.trim().parse::<u64>().map_err(|_| {
                ArgError::with_code("E_ARG_TYPE", "--target 需要整数 id")
                    .with_usage("bridge extract table --target <id>")
            })?;
            call = call.insert("target", Value::from(target));
        }
    }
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
