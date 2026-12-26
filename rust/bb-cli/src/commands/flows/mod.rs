//! `flows` 命令组：plan / step / view / trace / dialog / operation / refs / replay / recipe / debug。
//!
//! 对应 Node `cli/commands/plan.mjs`、`dialog.mjs`、`misc.mjs`、`debug.mjs`、
//! `cli/lib/trace-replay.mjs` 等。
//!
//! 分三类：
//! 1. **RPC 直通**：plan / step / trace start|status|stop / dialog.* / operation.* / refs.negotiate /
//!    debug 的状态与规则类子命令（方法名取自 `protocol/methods.json`）；
//! 2. **本地分析**：trace diff / summary / view（Trace v3 统计、差分、离线 HTML 查看器）与
//!    replay（Trace v3 → plan 步骤；dry-run 只做本地转换与摘要），实现在 `bb-trace`；
//!    view（读已保存观察）、recipe list；
//! 3. **明确拒绝**：debug 的分析类子命令（aggregate/duplicates/coverage/analyze/journal 等）
//!    与 recipe 的 save/draft/approve/run —— 它们需要本地分析器或编排，
//!    在 Rust CLI 里报 `E_UNSUPPORTED_CAPABILITY`，**不假装成功**。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

const TRACE_USAGE: &str = "bridge trace 需要子命令：start|status|stop|diff|summary|view";
const DIALOG_USAGE: &str = "用法：bridge dialog arm|disarm|list|handle";
const OPERATION_USAGE: &str =
    "用法：bridge operation await <id> [--timeout 60s] | operation cancel <id>";
pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "plan" => plan(args),
        "step" => step(args),
        "view" => view(args),
        "trace" => trace(args),
        "dialog" => dialog(args),
        "operation" => operation(args),
        "refs" => refs(args),
        "replay" => replay(args),
        "recipe" => recipe(args),
        "debug" => debug(args),
        _ => return None,
    })
}

fn plan(args: &Args) -> Result<i32, ArgError> {
    let has_steps = args.flags.text("steps").is_some();
    let has_steps_file = args.flags.text("steps-file").is_some();
    let has_stdin = args.flags.enabled("stdin");
    let has_actions = !args.command_args().is_empty();
    if !has_steps && !has_steps_file && !has_stdin && !has_actions {
        return Err(ArgError::with_code(
            "E_ARG_REQUIRES",
            "plan 需要 --steps / --steps-file / --stdin / -- <动作...> 四选一",
        )
        .with_hint("内联 JSON：bridge plan --steps '[{\"method\":\"click\",\"params\":{\"selector\":\"#a\"}}]'；简洁动作：bridge plan -- fill @e1 \"Ada\" click @e2；脚本：bridge plan --stdin。")
        .with_usage("bridge plan [--max-tokens N] [--until-visible <selector>] [--wait-timeout-ms N] [--save-full <path>] [--fast] (--steps <json> | --steps-file <json> | --stdin | -- <动作...>)"));
    }
    // `--steps` / `--steps-file` 是内联 JSON；发送给 daemon 的是解析后的数组（与当前行为一致）。
    let steps_value: Vec<Value> = if let Some(raw) = args.flags.text("steps") {
        serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .ok_or_else(|| {
                ArgError::with_code(
                    "E_ARG_TYPE",
                    "--steps 需要 JSON 数组（例如 '[{\"method\":\"click\",...}]'）",
                )
            })?
    } else if let Some(file) = args.flags.text("steps-file") {
        let text = std::fs::read_to_string(file)
            .map_err(|error| ArgError::new(format!("读取 steps 文件失败（{file}）：{error}")))?;
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .ok_or_else(|| ArgError::with_code("E_ARG_TYPE", "--steps-file 需要 JSON 数组"))?
    } else if args.flags.enabled("stdin") {
        use std::io::Read;
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| ArgError::new(format!("读取 stdin 失败：{error}")))?;
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let call = Call::with_control(args, "plan", "plan")?
        .insert("steps", Value::Array(steps_value))
        .bool_flag(args, "dry-run", "dryRun");
    call.send_with_mut(args, |body| plan_post_hooks(args, body))
}

/// plan/step 完成后：`--until-visible` 等待目标可见并回填 `untilVisible`；`--save-full` 落盘观察。
fn plan_post_hooks(args: &Args, body: &mut Value) -> String {
    let result = body.get("result").cloned().unwrap_or(Value::Null);
    let failed = result.get("failedAt").is_some_and(|value| !value.is_null());
    if let Some(selector) = args
        .flags
        .text("until-visible")
        .filter(|value| !value.trim().is_empty())
    {
        if !failed {
            let waited = wait_until_visible(args, selector.trim());
            if let Some(object) = body.get_mut("result").and_then(Value::as_object_mut) {
                object.insert("untilVisible".to_string(), waited);
            }
        }
    }
    if let Some(file) = args.flags.text("save-full") {
        let text = result
            .pointer("/observation/text")
            .and_then(Value::as_str)
            .map(str::to_string);
        match text {
            Some(text) => {
                let target = {
                    let raw = std::path::PathBuf::from(file);
                    if raw.is_absolute() {
                        raw
                    } else {
                        std::env::current_dir().unwrap_or_default().join(raw)
                    }
                };
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let saved = std::fs::write(&target, text).is_ok();
                if let Some(object) = body.get_mut("result").and_then(Value::as_object_mut) {
                    if saved {
                        object.insert(
                            "savedTo".to_string(),
                            Value::String(target.display().to_string()),
                        );
                    } else {
                        object.insert(
                            "saveError".to_string(),
                            json!({"code": "E_OBSERVE_FAILED", "message": "观察写入失败"}),
                        );
                    }
                }
            }
            None => {
                if let Some(object) = body.get_mut("result").and_then(Value::as_object_mut) {
                    object.insert(
                        "saveError".to_string(),
                        json!({"code": "E_OBSERVE_FAILED", "message": "plan 后的同步观察不可用"}),
                    );
                }
            }
        }
    }
    // 外部 0.7.x：target 策略下 step/plan 的 post 回执输出增量 VOM diff，并暴露 obs/ctx 短别名。
    if let Some(result) = body.get_mut("result") {
        let navigation = result
            .get("steps")
            .and_then(Value::as_array)
            .is_some_and(|steps| {
                steps.iter().any(|step| {
                    matches!(
                        step.get("method").and_then(Value::as_str),
                        Some("navigate" | "open" | "back" | "forward" | "reload")
                    )
                })
            })
            || result
                .pointer("/action/method")
                .and_then(Value::as_str)
                .is_some_and(|method| matches!(method, "navigate" | "open" | "back" | "forward" | "reload"));
        let policy = result
            .get("control_policy")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| args.flags.text("policy").map(str::to_string))
            .unwrap_or_else(|| "target".to_string());
        let session = args.flags.text("session").map(str::to_string);
        let step_method = args
            .flags
            .text("action")
            .or_else(|| args.flags.text("method"))
            .or_else(|| args.command_args().first().map(String::as_str));
        let step_navigation = matches!(
            step_method,
            Some("navigate" | "open" | "back" | "forward" | "reload")
        );
        let applied = crate::vom_diff::apply(result, session.as_deref(), &policy, false, !navigation && !step_navigation);
        crate::vom_diff::add_short_aliases(result);
        // 外部 0.7.x：step/plan 默认 compact 预览（4KiB 软限/6KiB 硬限）；--full 返回完整观察。
        if !applied && !args.flags.enabled("full") {
            if let Some(observation) = result.get_mut("observation") {
                if let Some(text) = observation.get("text").and_then(Value::as_str) {
                    let capped = crate::commands::session::compact_observation(&json!({ "text": text }));
                    if let Some(map) = observation.as_object_mut() {
                        if let Some(new_text) = capped.get("text").and_then(Value::as_str) {
                            map.insert("text".to_string(), Value::String(new_text.to_string()));
                        }
                        if capped.get("truncated").and_then(Value::as_bool) == Some(true) {
                            map.insert("truncated".to_string(), Value::Bool(true));
                        }
                    }
                }
            }
        }
    }
    body.to_string()
}

fn wait_until_visible(args: &Args, selector: &str) -> Value {
    let wait_ms = args
        .flags
        .text("wait-timeout-ms")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .or_else(|| {
            args.flags
                .text("wait-timeout")
                .and_then(|raw| crate::args::parse_duration_ms(raw).ok().flatten())
        })
        .unwrap_or(10_000);
    let mut params = serde_json::Map::new();
    crate::commands::common::push_control(args, &mut params);
    params.insert("selector".to_string(), Value::String(selector.to_string()));
    params.insert("state".to_string(), Value::String("visible".to_string()));
    params.insert("timeoutMs".to_string(), Value::from(wait_ms));
    match crate::rpc::call(
        "wait-for-element",
        &Value::Object(params),
        wait_ms.saturating_add(5_000),
    ) {
        Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
            let mut result = body.get("result").cloned().unwrap_or_else(|| json!({}));
            if let Some(object) = result.as_object_mut() {
                object.insert("selector".to_string(), Value::String(selector.to_string()));
            }
            result
        }
        _ => json!({"selector": selector, "satisfied": false}),
    }
}

fn step(args: &Args) -> Result<i32, ArgError> {
    let method = args
        .flags
        .text("action")
        .or_else(|| args.flags.text("method"))
        .map(str::to_string)
        .or_else(|| args.command_args().first().cloned())
        .ok_or_else(|| {
            ArgError::with_code("E_ARG_MISSING", "step 需要 <method> 或 --action").with_hint(
                "用法：bridge step <method> [参数] | bridge step --action <method> --params <json>",
            )
        })?;
    let mut action_params = serde_json::Map::new();
    if let Some(raw) = args.flags.text("params") {
        let parsed: Value = serde_json::from_str(raw)
            .map_err(|_| ArgError::with_code("E_ARG_TYPE", "--params 不是合法 JSON"))?;
        let Some(object) = parsed.as_object() else {
            return Err(ArgError::with_code(
                "E_ARG_TYPE",
                "--params 必须是 JSON 对象",
            ));
        };
        action_params.extend(object.clone());
    }
    let flag_method = args.flags.text("action").is_some() || args.flags.text("method").is_some();
    let target_index = if flag_method { 0 } else { 1 };
    if let Some(selector) = args.flags.text("selector") {
        action_params.insert("selector".to_string(), Value::String(selector.to_string()));
    }
    if let Some(reference) = args.flags.text("ref") {
        action_params.insert("ref".to_string(), Value::String(reference.to_string()));
    }
    if let Some(text) = args.flags.text("text") {
        action_params.insert("text".to_string(), Value::String(text.to_string()));
    }
    if let Some(target) = args.command_args().get(target_index) {
        if method == "navigate" {
            action_params.insert("url".to_string(), Value::String(target.clone()));
        } else if args.flags.text("selector").is_none() && args.flags.text("ref").is_none() {
            if target.starts_with('@') {
                action_params.insert("ref".to_string(), Value::String(target.clone()));
            } else {
                action_params.insert("selector".to_string(), Value::String(target.clone()));
            }
        }
    }
    if let Some(value) = args.flags.text("value") {
        action_params.insert("value".to_string(), Value::String(value.to_string()));
    }
    if let Some(key) = args.flags.text("key") {
        action_params.insert("key".to_string(), Value::String(key.to_string()));
    }
    if let Some(url) = args.flags.text("url") {
        action_params.insert("url".to_string(), Value::String(url.to_string()));
    }
    let action = json!({"method": method, "params": Value::Object(action_params)});
    let call = Call::with_control(args, "step", "step")?.insert("action", action);
    call.send_with_mut(args, |body| plan_post_hooks(args, body))
}

/// `view`：裸命令走 RPC `view`（daemon 端取最近观察）；
/// `view <file>` / `view default` 读本地文件，缺失时用 `E_NOT_FOUND`（与 Node 一致）。
fn view(args: &Args) -> Result<i32, ArgError> {
    let Some(name) = args
        .flags
        .text("file")
        .or_else(|| args.command_args().first().map(String::as_str))
    else {
        // 观察缓存的分页/检索（Node 侧由 daemon 缓存提供；这里用 CLI 写入的本地缓存）。
        let session = args
            .flags
            .text("session")
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                ArgError::with_code("E_NO_SESSION", "没有匹配的会话；先 bridge session start")
            })?;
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
        let path = bb_client::discovery::resolve_home()
            .join("observations")
            .join(format!("{safe}.json"));
        let cached: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .filter(|value: &Value| value.get("observation").and_then(Value::as_str).is_some())
            .ok_or_else(|| {
                ArgError::with_code("E_NO_SESSION", "没有匹配的会话；先 bridge session start")
            })?;
        let observation = cached
            .get("observation")
            .and_then(Value::as_str)
            .unwrap_or("");
        let all: Vec<&str> = observation.split('\n').collect();
        let total = all.len();
        let grep = args.flags.text("grep").filter(|value| !value.is_empty());
        let filtered: Vec<&str> = match grep {
            Some(needle) => all
                .iter()
                .copied()
                .filter(|line| line.contains(needle))
                .collect(),
            None => all.clone(),
        };
        let matched = filtered.len();
        let offset = args
            .flags
            .text("offset")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let limit = args
            .flags
            .text("limit")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(200);
        let end = (offset + limit).min(matched);
        let lines: Vec<&str> = if offset < matched {
            filtered[offset..end].to_vec()
        } else {
            Vec::new()
        };
        let result = json!({
            "url": cached.get("url").cloned().unwrap_or(json!("")),
            "at": cached.get("at").cloned().unwrap_or(json!(0)),
            "total": total,
            "matched": matched,
            "offset": offset,
            "limit": limit,
            "lines": lines,
        });
        if args.json {
            crate::output::emit_page_success("view", &json!({"ok": true, "result": result}));
        } else {
            let url = cached.get("url").and_then(Value::as_str).unwrap_or("");
            let at = cached.get("at").and_then(Value::as_u64).unwrap_or(0);
            println!("url: {url}");
            println!("缓存时间: {at}，共 {total} 行，命中 {matched} 行");
            println!();
            println!("{}", lines.join("\n"));
        }
        return Ok(0);
    };
    let path = std::path::Path::new(name);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    match std::fs::read_to_string(&resolved) {
        Ok(text) => {
            let all: Vec<&str> = text.split('\n').collect();
            let total = all.len();
            if let Some(find) = args.flags.text("find") {
                if find.trim().is_empty() {
                    return Err(ArgError::with_code("E_ARG_TYPE", "--find 需要非空文本"));
                }
            }
            let find = args.flags.text("find").unwrap_or("").to_string();
            let mut matched = 0_usize;
            let mut rows: Vec<usize> = Vec::new();
            if !find.is_empty() {
                let needle = find.to_lowercase();
                let mut keep = std::collections::BTreeSet::new();
                for (index, line) in all.iter().enumerate() {
                    if !line.to_lowercase().contains(&needle) {
                        continue;
                    }
                    matched += 1;
                    for offset in -2_i64..=2 {
                        let target = index as i64 + offset;
                        if target >= 0 && (target as usize) < total {
                            keep.insert(target as usize);
                        }
                    }
                }
                rows = keep.into_iter().collect();
            } else {
                let start = args
                    .flags
                    .text("start-line")
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .filter(|value| *value >= 1)
                    .unwrap_or(1);
                let count = args
                    .flags
                    .text("line-count")
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .filter(|value| *value >= 1)
                    .unwrap_or(200);
                let begin = (start - 1).min(total);
                let end = (begin + count).min(total);
                rows = (begin..end).collect();
            }
            if args.json {
                let lines: Vec<Value> = rows
                    .iter()
                    .map(|index| json!({"number": index + 1, "text": all[*index]}))
                    .collect();
                output::emit_page_success(
                    "view",
                    &json!({"ok": true, "result": {
                        "file": resolved.display().to_string(),
                        "total": total,
                        "matched": matched,
                        "lines": lines,
                    }}),
                );
            } else if rows.is_empty() {
                println!("(没有内容)");
            } else {
                for index in rows {
                    println!("{:>5} | {}", index + 1, all[index]);
                }
            }
            Ok(0)
        }
        Err(_) => {
            let message = format!("读不到文件：{}", resolved.display());
            if args.json {
                println!(
                    "{}",
                    json!({
                        "ok": false,
                        "error": {"code": "E_NOT_FOUND", "message": message},
                        "schema": "bb.cli/1",
                        "command": "view",
                    })
                );
            } else {
                eprintln!("错误 E_NOT_FOUND: {message}");
            }
            Ok(1)
        }
    }
}

const TRACE_START_USAGE: &str = "bridge trace start [--session <id>] [--dry-run]";
const TRACE_STATUS_USAGE: &str = "bridge trace status [--session <id>] [--dry-run]";
const TRACE_STOP_USAGE: &str =
    "bridge trace stop [--out <trace.json>] [--session <id>] [--dry-run]";
const TRACE_SUMMARY_USAGE: &str = "bridge trace summary <trace.json> [--limit 20] [--dry-run]";
const TRACE_DIFF_USAGE: &str = "bridge trace diff <base.json> <head.json> [--limit 10] [--dry-run]";
const TRACE_VIEW_USAGE: &str = "bridge trace view <trace.json> [--debug <archive.json>] [--out <viewer.html>] [--limit N] [--max-bytes N] [--max-chars N] [--dry-run]";
const REPLAY_USAGE: &str = "bridge replay <trace.json> [--dry-run] [--until-visible <selector>] [--wait-timeout-ms N] [--save-full <path>]";

fn trace_arg_failure(
    args: &Args,
    command: &str,
    subcommand: Option<&str>,
    failure: &bb_trace::cli::OwnedFailure,
    context_usage: Option<&str>,
) -> i32 {
    let info = failure.info();
    if args.json {
        println!(
            "{}",
            bb_trace::cli::arg_failure_envelope(Some(command), subcommand, &info, context_usage)
        );
    }
    eprint!("{}", bb_trace::cli::arg_failure_text(&info, context_usage));
    2
}

fn trace_bridge_failure(
    args: &Args,
    command: &str,
    subcommand: &str,
    code: &str,
    message: &str,
    usage: &str,
) -> i32 {
    if args.json {
        println!(
            "{}",
            bb_trace::cli::bridge_failure_envelope(command, subcommand, code, message, usage)
        );
    }
    if !args.json {
        eprint!("{}", bb_trace::cli::bridge_failure_text(code, message));
    }
    1
}

fn trace_timeout(args: &Args, subcommand: &str, usage: &str) -> Result<u64, i32> {
    args.timeout_ms().map_err(|error| {
        trace_arg_failure(
            args,
            "trace",
            Some(subcommand),
            &bb_trace::cli::OwnedFailure::new("E_ARG_USAGE", error.message),
            Some(usage),
        )
    })
}

fn trace_session_params(args: &Args) -> serde_json::Map<String, Value> {
    let mut params = serde_json::Map::new();
    if let Some(session) = args.flags.text("session") {
        params.insert("session".to_string(), Value::String(session.to_string()));
    } else if let Some(scope) = args.flags.text("session-scope") {
        params.insert("sessionScope".to_string(), Value::String(scope.to_string()));
    } else if let Ok(session) = std::env::var("BB_SESSION") {
        if !session.trim().is_empty() {
            params.insert(
                "session".to_string(),
                Value::String(session.trim().to_string()),
            );
        }
    } else if let Ok(scope) = std::env::var("BB_SESSION_SCOPE") {
        if !scope.trim().is_empty() {
            params.insert(
                "sessionScope".to_string(),
                Value::String(scope.trim().to_string()),
            );
        }
    }
    params
}

fn trace_session_js(args: &Args) -> bb_trace::JsValue {
    let mut object = bb_trace::JsValue::object(Vec::<(String, bb_trace::JsValue)>::new());
    if let Some(session) = args.flags.text("session") {
        object.insert("session", bb_trace::JsValue::String(session.to_string()));
    } else if let Some(scope) = args.flags.text("session-scope") {
        object.insert("sessionScope", bb_trace::JsValue::String(scope.to_string()));
    } else if let Ok(session) = std::env::var("BB_SESSION") {
        if !session.trim().is_empty() {
            object.insert(
                "session",
                bb_trace::JsValue::String(session.trim().to_string()),
            );
        }
    } else if let Ok(scope) = std::env::var("BB_SESSION_SCOPE") {
        if !scope.trim().is_empty() {
            object.insert(
                "sessionScope",
                bb_trace::JsValue::String(scope.trim().to_string()),
            );
        }
    }
    object
}

fn trace_allowed(sub: &str, name: &str) -> bool {
    const GLOBAL: [&str; 7] = [
        "json", "quiet", "verbose", "port", "timeout", "help", "dry-run",
    ];
    if GLOBAL.contains(&name) {
        return true;
    }
    match sub {
        "start" | "status" => ["session", "session-scope"].contains(&name),
        "stop" => ["out", "session", "session-scope"].contains(&name),
        "summary" => ["file", "limit", "session", "session-scope"].contains(&name),
        "diff" => ["limit", "session", "session-scope"].contains(&name),
        "view" => ["file", "debug", "out", "limit", "max-bytes", "max-chars"].contains(&name),
        _ => false,
    }
}

fn trace_allowed_list(sub: &str) -> String {
    let mut names: Vec<&str> = vec![
        "dry-run", "help", "json", "port", "quiet", "timeout", "verbose",
    ];
    match sub {
        "start" | "status" => names.extend(["session", "session-scope"]),
        "stop" => names.extend(["out", "session", "session-scope"]),
        "summary" => names.extend(["file", "limit", "session", "session-scope"]),
        "diff" => names.extend(["limit", "session", "session-scope"]),
        "view" => names.extend(["debug", "file", "limit", "max-bytes", "max-chars", "out"]),
        _ => {}
    }
    names.sort_unstable();
    names.dedup();
    names
        .iter()
        .map(|name| format!("--{name}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn trace_check_allowed(args: &Args, sub: &str, usage: &str) -> Option<i32> {
    for name in args.flags.names() {
        if trace_allowed(sub, name) {
            continue;
        }
        let hint = format!(
            "去掉 `--{name}`，或换用 bridge help trace 查看该命令支持的参数。\n  可用参数：{}",
            trace_allowed_list(sub)
        );
        let failure = bb_trace::cli::OwnedFailure::new(
            "E_UNKNOWN_FLAG",
            format!("`--{name}` 不是 bridge bridge trace {sub} 支持的参数"),
        )
        .hint(hint)
        .usage(usage);
        return Some(trace_arg_failure(args, "trace", None, &failure, None));
    }
    None
}

fn trace_check_int(
    args: &Args,
    name: &str,
    min: Option<i64>,
    max: Option<i64>,
    usage: &str,
) -> Option<bb_trace::cli::OwnedFailure> {
    let text = args.flags.text(name)?;
    let body = text.strip_prefix('-').unwrap_or(text);
    let integer = !body.is_empty() && body.bytes().all(|byte| byte.is_ascii_digit());
    if !integer {
        return Some(
            bb_trace::cli::OwnedFailure::new(
                "E_ARG_TYPE",
                format!("`--{name}` 需要整数，收到 \"{text}\""),
            )
            .hint(format!("例如 --{name} 3。\n  用法：{usage}"))
            .usage(usage),
        );
    }
    let value: f64 = text.parse::<f64>().unwrap_or(f64::NAN);
    if let Some(min) = min {
        if value < min as f64 {
            return Some(
                bb_trace::cli::OwnedFailure::new(
                    "E_ARG_RANGE",
                    format!(
                        "`--{name}` 必须 >= {min}，收到 {}",
                        bb_trace::format_number(value)
                    ),
                )
                .hint(format!("按范围给值。\n  用法：{usage}"))
                .usage(usage),
            );
        }
    }
    if let Some(max) = max {
        if value > max as f64 {
            return Some(
                bb_trace::cli::OwnedFailure::new(
                    "E_ARG_RANGE",
                    format!(
                        "`--{name}` 必须 <= {max}，收到 {}",
                        bb_trace::format_number(value)
                    ),
                )
                .hint(format!("按范围给值。\n  用法：{usage}"))
                .usage(usage),
            );
        }
    }
    None
}

fn trace_check_string(args: &Args, name: &str, usage: &str) -> Option<bb_trace::cli::OwnedFailure> {
    if args.flags.text(name) == Some("") {
        return Some(
            bb_trace::cli::OwnedFailure::new("E_ARG_TYPE", format!("`--{name}` 需要非空值"))
                .hint(format!("按用法给一个具体值。\n  用法：{usage}"))
                .usage(usage),
        );
    }
    None
}

fn trace_positional_failure(
    args: &Args,
    labels: &[&str],
    usage: &str,
) -> Option<bb_trace::cli::OwnedFailure> {
    let received: Vec<&String> = args.command_args().iter().skip(1).collect();
    let min = labels.len();
    if received.len() < min {
        let missing = labels[received.len()..min].join(" ");
        return Some(
            bb_trace::cli::OwnedFailure::new("E_ARG_MISSING", format!("缺少参数 {missing}"))
                .hint(format!(
                    "按用法补上位置参数；bridge help trace 有示例。\n  用法：{usage}"
                ))
                .usage(usage),
        );
    }
    if received.len() > min {
        let extra = received[min..]
            .iter()
            .map(|item| item.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        return Some(
            bb_trace::cli::OwnedFailure::new("E_ARG_UNEXPECTED", format!("多余的参数：{extra}"))
                .hint(format!(
                    "该子命令最多接受 {min} 个位置参数。\n  用法：{usage}"
                ))
                .usage(usage),
        );
    }
    None
}

fn trace_extra_positional(
    args: &Args,
    max: usize,
    usage: &str,
) -> Option<bb_trace::cli::OwnedFailure> {
    let received: Vec<&String> = args.command_args().iter().skip(1).collect();
    if received.len() <= max {
        return None;
    }
    Some(
        bb_trace::cli::OwnedFailure::new(
            "E_ARG_UNEXPECTED",
            format!(
                "多余的参数：{}",
                received[max..]
                    .iter()
                    .map(|item| item.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        )
        .hint(format!(
            "该子命令最多接受 {max} 个位置参数。\n  用法：{usage}"
        ))
        .usage(usage),
    )
}

fn trace_file_missing(which: &str, usage: &str) -> bb_trace::cli::OwnedFailure {
    bb_trace::cli::OwnedFailure::new("E_ARG_MISSING", format!("trace {which} 需要 <trace.json>"))
        .hint(format!("例如 bridge trace {which} trace.json。"))
        .usage(usage)
}

fn trace_emit_dry_run(args: &Args, sub: &str, plan: &bb_trace::dryrun::DryPlan) {
    if args.json {
        println!(
            "{}",
            bb_trace::cli::dry_run_envelope(
                "trace",
                Some(sub),
                &bb_trace::dryrun::dry_run_result(plan)
            )
        );
    } else if !args.quiet {
        for line in bb_trace::dryrun::render_dry_run(plan) {
            println!("{line}");
        }
    }
}

fn trace_dry_notes(args: &Args) -> Vec<String> {
    let env_session = std::env::var("BB_SESSION").ok();
    let env_scope = std::env::var("BB_SESSION_SCOPE").ok();
    bb_trace::dryrun::dry_run_notes(
        args.flags.text("tab-id"),
        args.flags.is_set("session") || args.flags.is_set("session-scope"),
        env_session.as_deref(),
        env_scope.as_deref(),
    )
}

/// Read a file, mapping common I/O errors to the message text the CLI prints.
fn trace_read_text(path: &std::path::Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) => {
            let display = path.display();
            Err(match error.kind() {
                std::io::ErrorKind::NotFound => {
                    format!("ENOENT: no such file or directory, open '{display}'")
                }
                std::io::ErrorKind::PermissionDenied => {
                    format!("EACCES: permission denied, open '{display}'")
                }
                _ => error.to_string(),
            })
        }
    }
}

fn trace_parse_json(text: &str) -> Result<bb_trace::JsValue, String> {
    // Order-preserving: pass-through objects (viewer stats) keep the file's
    // key order.
    bb_trace::parse::parse_json(text)
}

fn trace(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", TRACE_USAGE)
            .with_hint("用法：bridge trace <子命令>；用 bridge help trace 查看每个子命令的参数。")
            .with_usage("bridge trace <子命令>"));
    };
    match sub {
        "start" => trace_start(args),
        "status" => trace_status(args),
        "stop" => trace_stop(args),
        "diff" => trace_diff(args),
        "summary" => trace_summary(args),
        "view" => trace_view(args),
        other => Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge trace 没有子命令 \"{other}\""),
        )
        .with_hint(
            "可用子命令：start|status|stop|diff|summary|view。用 bridge help trace 查看用法。",
        )
        .with_usage("bridge trace <子命令>")),
    }
}

fn trace_start(args: &Args) -> Result<i32, ArgError> {
    if let Some(code) = trace_check_allowed(args, "start", TRACE_START_USAGE) {
        return Ok(code);
    }
    for name in ["session", "session-scope"] {
        if let Some(failure) = trace_check_string(args, name, TRACE_START_USAGE) {
            return Ok(trace_arg_failure(args, "trace", None, &failure, None));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let session = trace_session_js(args);
    if args.flags.enabled("dry-run") {
        let plan = bb_trace::dryrun::DryPlan {
            command: "trace".to_string(),
            subcommand: Some("start".to_string()),
            steps: vec![bb_trace::dryrun::DryStep::Rpc {
                method: "trace.start".to_string(),
                params: session.clone(),
                description: "开始 CDP 性能追踪".to_string(),
                target: None,
                risk: bb_trace::dryrun::Risk::BrowserMutation,
            }],
            warnings: Vec::new(),
            confirmations: Vec::new(),
            notes: trace_dry_notes(args),
        };
        trace_emit_dry_run(args, "start", &plan);
        return Ok(0);
    }
    let timeout_ms = match trace_timeout(args, "start", TRACE_START_USAGE) {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let _ = cwd;
    let params = serde_json::Value::Object(trace_session_params(args));
    let body = match crate::rpc::call("trace.start", &params, timeout_ms) {
        Ok(body) => body,
        Err(error) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "start",
                error.code(),
                &error.to_string(),
                TRACE_START_USAGE,
            ))
        }
    };
    let ok = body.get("ok").and_then(Value::as_bool) == Some(true);
    let body_js = bb_trace::JsValue::from_json(&body);
    if !ok {
        if args.json {
            println!(
                "{}",
                bb_trace::cli::daemon_failure_envelope(
                    "trace",
                    Some("start"),
                    &body_js,
                    TRACE_START_USAGE
                )
            );
        } else {
            eprint!("{}", bb_trace::cli::daemon_failure_text(&body_js));
        }
        return Ok(1);
    }
    if args.json {
        println!(
            "{}",
            bb_trace::cli::passthrough_envelope("trace", Some("start"), &body_js)
        );
    } else if !args.quiet {
        let tab = body_js
            .get("result")
            .and_then(|result| result.get("tabId"))
            .map(bb_trace::js_string)
            .unwrap_or_else(|| "undefined".to_string());
        println!("已开始 tracing（tab {tab}）");
    }
    Ok(0)
}

fn trace_status(args: &Args) -> Result<i32, ArgError> {
    if let Some(code) = trace_check_allowed(args, "status", TRACE_STATUS_USAGE) {
        return Ok(code);
    }
    for name in ["session", "session-scope"] {
        if let Some(failure) = trace_check_string(args, name, TRACE_STATUS_USAGE) {
            return Ok(trace_arg_failure(args, "trace", None, &failure, None));
        }
    }
    if args.flags.enabled("dry-run") {
        let session = trace_session_js(args);
        let plan = bb_trace::dryrun::DryPlan {
            command: "trace".to_string(),
            subcommand: Some("status".to_string()),
            steps: vec![bb_trace::dryrun::DryStep::Rpc {
                method: "trace.status".to_string(),
                params: session,
                description: "查询 tracing 状态与事件数".to_string(),
                target: None,
                risk: bb_trace::dryrun::Risk::ReadOnly,
            }],
            warnings: Vec::new(),
            confirmations: Vec::new(),
            notes: trace_dry_notes(args),
        };
        trace_emit_dry_run(args, "status", &plan);
        return Ok(0);
    }
    let timeout_ms = match trace_timeout(args, "status", TRACE_STATUS_USAGE) {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let params = serde_json::Value::Object(trace_session_params(args));
    let body = match crate::rpc::call("trace.status", &params, timeout_ms) {
        Ok(body) => body,
        Err(error) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "status",
                error.code(),
                &error.to_string(),
                TRACE_STATUS_USAGE,
            ))
        }
    };
    let ok = body.get("ok").and_then(Value::as_bool) == Some(true);
    let mut body_js = bb_trace::JsValue::from_json(&body);
    if !ok {
        if args.json {
            println!(
                "{}",
                bb_trace::cli::daemon_failure_envelope(
                    "trace",
                    Some("status"),
                    &body_js,
                    TRACE_STATUS_USAGE
                )
            );
        } else {
            eprint!("{}", bb_trace::cli::daemon_failure_text(&body_js));
        }
        return Ok(1);
    }
    let result_js = body_js
        .get("result")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| bb_trace::JsValue::Object(Vec::new()));
    if args.json {
        let now = bb_trace::v3::now_ms();
        let summary = bb_trace::diagnostic::summarize_trace_status(&result_js, now);
        let mut result_with = result_js.clone();
        result_with.insert("summary", summary);
        body_js.insert("result", result_with);
        println!(
            "{}",
            bb_trace::cli::passthrough_envelope("trace", Some("status"), &body_js)
        );
    } else if !args.quiet {
        let tracing = result_js.get("tracing").is_some_and(|value| value.truthy());
        let events = result_js
            .get("events")
            .filter(|value| value.truthy())
            .map(bb_trace::js_string)
            .unwrap_or_else(|| "0".to_string());
        println!(
            "tracing: {}（events={events}）",
            if tracing { "on" } else { "off" }
        );
        for line in
            bb_trace::diagnostic::format_trace_status_lines(&result_js, bb_trace::v3::now_ms())
        {
            println!("{line}");
        }
    }
    Ok(0)
}

fn trace_stop(args: &Args) -> Result<i32, ArgError> {
    if let Some(code) = trace_check_allowed(args, "stop", TRACE_STOP_USAGE) {
        return Ok(code);
    }
    for name in ["session", "session-scope"] {
        if let Some(failure) = trace_check_string(args, name, TRACE_STOP_USAGE) {
            return Ok(trace_arg_failure(args, "trace", None, &failure, None));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let out_text = args.flags.text("out").map(str::to_string);
    if args.flags.enabled("dry-run") {
        let session = trace_session_js(args);
        let mut steps = vec![bb_trace::dryrun::DryStep::Rpc {
            method: "trace.stop".to_string(),
            params: session,
            description: "停止 tracing 并取回 traceEvents".to_string(),
            target: None,
            risk: bb_trace::dryrun::Risk::BrowserMutation,
        }];
        if let Some(out) = out_text.as_deref().filter(|text| !text.is_empty()) {
            let out_path = bb_trace::record::resolve_path(&cwd, out);
            let out_string = out_path.display().to_string();
            steps.push(bb_trace::dryrun::DryStep::Local {
                action: "write",
                description: "把 trace JSON 落盘".to_string(),
                paths: vec![out_string.clone()],
                target: Some(bb_trace::JsValue::object([
                    ("kind", bb_trace::JsValue::String("file".to_string())),
                    ("file", bb_trace::JsValue::String(out_string)),
                ])),
                risk: bb_trace::dryrun::Risk::LocalWrite,
            });
        }
        let plan = bb_trace::dryrun::DryPlan {
            command: "trace".to_string(),
            subcommand: Some("stop".to_string()),
            steps,
            warnings: Vec::new(),
            confirmations: Vec::new(),
            notes: trace_dry_notes(args),
        };
        trace_emit_dry_run(args, "stop", &plan);
        return Ok(0);
    }
    if args.flags.is_set("out") {
        if let Err(error) = bb_trace::record::check_file_out(&cwd, out_text.as_deref()) {
            let failure = bb_trace::cli::OwnedFailure::new("E_BAD_ARG", error.message)
                .hint(error.hint)
                .usage(error.usage);
            return Ok(trace_arg_failure(
                args,
                "trace",
                Some("stop"),
                &failure,
                Some(TRACE_STOP_USAGE),
            ));
        }
    }
    let timeout_ms = match trace_timeout(args, "stop", TRACE_STOP_USAGE) {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let params = serde_json::Value::Object(trace_session_params(args));
    let body = match crate::rpc::call("trace.stop", &params, timeout_ms.max(30_000)) {
        Ok(body) => body,
        Err(error) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "stop",
                error.code(),
                &error.to_string(),
                TRACE_STOP_USAGE,
            ))
        }
    };
    let ok = body.get("ok").and_then(Value::as_bool) == Some(true);
    let body_js = bb_trace::JsValue::from_json(&body);
    if !ok {
        if args.json {
            println!(
                "{}",
                bb_trace::cli::daemon_failure_envelope(
                    "trace",
                    Some("stop"),
                    &body_js,
                    TRACE_STOP_USAGE
                )
            );
        } else {
            eprint!("{}", bb_trace::cli::daemon_failure_text(&body_js));
        }
        return Ok(1);
    }
    let result_js = body_js
        .get("result")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| bb_trace::JsValue::Object(Vec::new()));
    let trace_text = result_js
        .get("trace")
        .filter(|value| value.truthy())
        .map(bb_trace::js_string);
    let mut trace_path_text: Option<String> = None;
    if args.flags.is_set("out") {
        if let Some(trace_text) = &trace_text {
            let out_path = bb_trace::record::resolve_path(&cwd, out_text.as_deref().unwrap_or(""));
            if let Err(error) = bb_trace::record::write_file_atomic(&out_path, trace_text) {
                eprintln!("意外错误：{error}");
                return Ok(1);
            }
            trace_path_text = Some(out_path.display().to_string());
        }
    }
    let analysis = bb_trace::diagnostic::summarize_trace_stop(&result_js);
    let mut enriched = result_js
        .get("summary")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| bb_trace::JsValue::Object(Vec::new()));
    for key in ["findings", "verdict", "nextSteps"] {
        if let Some(value) = analysis.get(key) {
            enriched.insert(key, value.clone());
        }
    }
    let mut rest = result_js.clone();
    rest.remove("trace");
    rest.insert("summary", enriched);
    if let Some(path) = &trace_path_text {
        rest.insert("path", bb_trace::JsValue::String(path.clone()));
        rest.insert(
            "bytes",
            bb_trace::JsValue::Number(
                trace_text
                    .map(|text| bb_trace::byte_length(&text) as f64)
                    .unwrap_or(0.0),
            ),
        );
    }
    if args.json {
        println!(
            "{}",
            bb_trace::cli::success_envelope("trace", Some("stop"), &rest)
        );
    } else if !args.quiet {
        let truthy_or_zero = |key: &str| -> String {
            result_js
                .get(key)
                .filter(|value| value.truthy())
                .map(bb_trace::js_string)
                .unwrap_or_else(|| "0".to_string())
        };
        println!(
            "tracing 已停止：events={}，时长 {}ms",
            truthy_or_zero("events"),
            truthy_or_zero("durationMs")
        );
        if let Some(path) = &trace_path_text {
            println!("已保存 trace：{path}");
        }
        for line in bb_trace::diagnostic::format_trace_stop_lines(&result_js) {
            println!("{line}");
        }
    }
    Ok(0)
}

fn trace_diff(args: &Args) -> Result<i32, ArgError> {
    if let Some(code) = trace_check_allowed(args, "diff", TRACE_DIFF_USAGE) {
        return Ok(code);
    }
    if let Some(failure) =
        trace_positional_failure(args, &["<base.json>", "<head.json>"], TRACE_DIFF_USAGE)
    {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    if let Some(failure) = trace_check_int(args, "limit", Some(1), Some(1000), TRACE_DIFF_USAGE) {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    for name in ["session", "session-scope"] {
        if let Some(failure) = trace_check_string(args, name, TRACE_DIFF_USAGE) {
            return Ok(trace_arg_failure(args, "trace", None, &failure, None));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let base_arg = args.command_args().get(1).cloned().unwrap_or_default();
    let head_arg = args.command_args().get(2).cloned().unwrap_or_default();
    let base_path = bb_trace::record::resolve_path(&cwd, &base_arg);
    let head_path = bb_trace::record::resolve_path(&cwd, &head_arg);
    if args.flags.enabled("dry-run") {
        let mut notes = vec!["diff 是纯本地计算：不触达 daemon，也不修改任何文件。".to_string()];
        notes.extend(trace_dry_notes(args));
        let plan = bb_trace::dryrun::DryPlan {
            command: "trace".to_string(),
            subcommand: Some("diff".to_string()),
            steps: vec![
                bb_trace::dryrun::DryStep::Local {
                    action: "read",
                    description: "读取基线 trace（只解析 JSON，不联网）".to_string(),
                    paths: vec![base_path.display().to_string()],
                    target: None,
                    risk: bb_trace::dryrun::Risk::ReadOnly,
                },
                bb_trace::dryrun::DryStep::Local {
                    action: "read",
                    description: "读取对比 trace（只解析 JSON，不联网）".to_string(),
                    paths: vec![head_path.display().to_string()],
                    target: None,
                    risk: bb_trace::dryrun::Risk::ReadOnly,
                },
            ],
            warnings: Vec::new(),
            confirmations: Vec::new(),
            notes,
        };
        trace_emit_dry_run(args, "diff", &plan);
        return Ok(0);
    }
    let load = |path: &std::path::Path, arg: &str| -> Result<bb_trace::JsValue, String> {
        trace_read_text(path)
            .and_then(|text| trace_parse_json(&text))
            .map_err(|error| format!("trace 不是合法 JSON：{arg}（{error}）"))
    };
    let base_trace = match load(&base_path, &base_arg) {
        Ok(value) => value,
        Err(message) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "diff",
                "E_BAD_ARG",
                &message,
                TRACE_DIFF_USAGE,
            ))
        }
    };
    let head_trace = match load(&head_path, &head_arg) {
        Ok(value) => value,
        Err(message) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "diff",
                "E_BAD_ARG",
                &message,
                TRACE_DIFF_USAGE,
            ))
        }
    };
    let top = args
        .flags
        .text("limit")
        .and_then(|text| text.parse::<f64>().ok())
        .unwrap_or(10.0);
    let base_summary = bb_trace::summary::summarize_trace(
        &base_trace,
        &bb_trace::summary::SummaryOptions::default(),
    );
    let head_summary = bb_trace::summary::summarize_trace(
        &head_trace,
        &bb_trace::summary::SummaryOptions::default(),
    );
    let diff = bb_trace::summary::diff_trace_summary(&base_summary, &head_summary, Some(top));
    let diagnostics = bb_trace::diagnostic::summarize_trace_diff(&diff);
    if args.json {
        let mut result = diff.clone();
        result.insert("diagnostics", diagnostics);
        println!(
            "{}",
            bb_trace::cli::success_envelope("trace", Some("diff"), &result)
        );
    } else if !args.quiet {
        for line in bb_trace::diagnostic::trace_diff_output_text(&diff) {
            println!("{line}");
        }
    }
    Ok(0)
}

fn trace_summary(args: &Args) -> Result<i32, ArgError> {
    if let Some(code) = trace_check_allowed(args, "summary", TRACE_SUMMARY_USAGE) {
        return Ok(code);
    }
    if let Some(failure) = trace_extra_positional(args, 1, TRACE_SUMMARY_USAGE) {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    let positional = args.command_args().get(1).map(String::as_str).unwrap_or("");
    if positional.is_empty() && !args.flags.is_set("file") {
        let failure = trace_file_missing("summary", TRACE_SUMMARY_USAGE);
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    if let Some(failure) = trace_check_int(args, "limit", Some(1), Some(1000), TRACE_SUMMARY_USAGE)
    {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    for name in ["session", "session-scope"] {
        if let Some(failure) = trace_check_string(args, name, TRACE_SUMMARY_USAGE) {
            return Ok(trace_arg_failure(args, "trace", None, &failure, None));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let file_arg = if !positional.is_empty() {
        positional.to_string()
    } else {
        args.flags.text("file").unwrap_or("").to_string()
    };
    if args.flags.enabled("dry-run") {
        let mut steps: Vec<bb_trace::dryrun::DryStep> = Vec::new();
        if !file_arg.is_empty() {
            steps.push(bb_trace::dryrun::DryStep::Local {
                action: "read",
                description: "读取 trace 并做本地统计（阶段/关键路径/长任务）".to_string(),
                paths: vec![bb_trace::record::resolve_path(&cwd, &file_arg)
                    .display()
                    .to_string()],
                target: None,
                risk: bb_trace::dryrun::Risk::ReadOnly,
            });
        }
        let mut notes = vec!["summary 是纯本地计算：不触达 daemon。".to_string()];
        notes.extend(trace_dry_notes(args));
        let plan = bb_trace::dryrun::DryPlan {
            command: "trace".to_string(),
            subcommand: Some("summary".to_string()),
            steps,
            warnings: Vec::new(),
            confirmations: Vec::new(),
            notes,
        };
        trace_emit_dry_run(args, "summary", &plan);
        return Ok(0);
    }
    if file_arg.is_empty() {
        let failure =
            bb_trace::cli::OwnedFailure::new("E_ARG_USAGE", "trace summary 需要 <trace.json>");
        return Ok(trace_arg_failure(
            args,
            "trace",
            Some("summary"),
            &failure,
            Some(TRACE_SUMMARY_USAGE),
        ));
    }
    let source = bb_trace::record::resolve_path(&cwd, &file_arg);
    let trace = match trace_read_text(&source).and_then(|text| trace_parse_json(&text)) {
        Ok(value) => value,
        Err(error) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "summary",
                "E_BAD_ARG",
                &format!("trace 不是合法 JSON：{error}"),
                TRACE_SUMMARY_USAGE,
            ))
        }
    };
    let top = args
        .flags
        .text("limit")
        .and_then(|text| text.parse::<f64>().ok())
        .unwrap_or(20.0);
    let summary = bb_trace::summary::summarize_trace(
        &trace,
        &bb_trace::summary::SummaryOptions {
            top: Some(top),
            ..bb_trace::summary::SummaryOptions::default()
        },
    );
    let diagnostics = bb_trace::diagnostic::summarize_trace_report(&summary);
    if args.json {
        let mut result = summary.clone();
        result.insert("diagnostics", diagnostics);
        println!(
            "{}",
            bb_trace::cli::success_envelope("trace", Some("summary"), &result)
        );
    } else if !args.quiet {
        for line in bb_trace::diagnostic::trace_summary_output_text(&summary) {
            println!("{line}");
        }
    }
    Ok(0)
}

fn default_view_output(source: &str) -> String {
    let lower = source.to_ascii_lowercase();
    if lower.ends_with(".json") {
        format!("{}.html", &source[..source.len() - 5])
    } else {
        format!("{source}.html")
    }
}

fn trace_view(args: &Args) -> Result<i32, ArgError> {
    if let Some(code) = trace_check_allowed(args, "view", TRACE_VIEW_USAGE) {
        return Ok(code);
    }
    if let Some(failure) = trace_extra_positional(args, 1, TRACE_VIEW_USAGE) {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    let positional = args.command_args().get(1).map(String::as_str).unwrap_or("");
    if positional.is_empty() && !args.flags.is_set("file") {
        let failure = trace_file_missing("view", TRACE_VIEW_USAGE);
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    if let Some(failure) = trace_check_int(args, "limit", Some(1), Some(1000), TRACE_VIEW_USAGE) {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    if let Some(failure) = trace_check_int(args, "max-bytes", Some(1024), None, TRACE_VIEW_USAGE) {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    if let Some(failure) = trace_check_int(args, "max-chars", Some(16), None, TRACE_VIEW_USAGE) {
        return Ok(trace_arg_failure(args, "trace", None, &failure, None));
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let file_arg = if !positional.is_empty() {
        positional.to_string()
    } else {
        args.flags.text("file").unwrap_or("").to_string()
    };
    let debug_arg = args.flags.text("debug").map(str::to_string);
    let out_arg = args.flags.text("out").map(str::to_string);
    if args.flags.enabled("dry-run") {
        let mut steps: Vec<bb_trace::dryrun::DryStep> = Vec::new();
        if !file_arg.is_empty() {
            let file_path = bb_trace::record::resolve_path(&cwd, &file_arg);
            steps.push(bb_trace::dryrun::DryStep::Local {
                action: "read",
                description: "读取 Trace v3".to_string(),
                paths: vec![file_path.display().to_string()],
                target: None,
                risk: bb_trace::dryrun::Risk::ReadOnly,
            });
            if let Some(debug) = debug_arg.as_deref().filter(|text| !text.is_empty()) {
                steps.push(bb_trace::dryrun::DryStep::Local {
                    action: "read",
                    description: "可选：把 debug 归档的请求投影进网络面板".to_string(),
                    paths: vec![bb_trace::record::resolve_path(&cwd, debug)
                        .display()
                        .to_string()],
                    target: None,
                    risk: bb_trace::dryrun::Risk::ReadOnly,
                });
            }
            let out_text = match out_arg.as_deref() {
                Some(text) if !text.is_empty() => bb_trace::record::resolve_path(&cwd, text),
                _ => {
                    std::path::PathBuf::from(default_view_output(&file_path.display().to_string()))
                }
            };
            let out_string = out_text.display().to_string();
            steps.push(bb_trace::dryrun::DryStep::Local {
                action: "write",
                description: "渲染离线 HTML 查看器".to_string(),
                paths: vec![out_string.clone()],
                target: Some(bb_trace::JsValue::object([
                    ("kind", bb_trace::JsValue::String("file".to_string())),
                    ("file", bb_trace::JsValue::String(out_string)),
                ])),
                risk: bb_trace::dryrun::Risk::LocalWrite,
            });
        }
        let mut notes = vec!["view 不触达 daemon：trace 文件在本地渲染成单文件 HTML。".to_string()];
        notes.extend(trace_dry_notes(args));
        let plan = bb_trace::dryrun::DryPlan {
            command: "trace".to_string(),
            subcommand: Some("view".to_string()),
            steps,
            warnings: Vec::new(),
            confirmations: Vec::new(),
            notes,
        };
        trace_emit_dry_run(args, "view", &plan);
        return Ok(0);
    }
    if args.flags.is_set("out") {
        if let Err(error) = bb_trace::record::check_file_out(&cwd, out_arg.as_deref()) {
            let failure = bb_trace::cli::OwnedFailure::new("E_BAD_ARG", error.message)
                .hint(error.hint)
                .usage(error.usage);
            return Ok(trace_arg_failure(
                args,
                "trace",
                Some("view"),
                &failure,
                Some(TRACE_VIEW_USAGE),
            ));
        }
    }
    if file_arg.is_empty() {
        let failure =
            bb_trace::cli::OwnedFailure::new("E_ARG_USAGE", "trace view 需要 <trace.json>");
        return Ok(trace_arg_failure(
            args,
            "trace",
            Some("view"),
            &failure,
            Some(TRACE_VIEW_USAGE),
        ));
    }
    let source = bb_trace::record::resolve_path(&cwd, &file_arg);
    let source_text = source.display().to_string();
    let raw = match std::fs::read_to_string(&source) {
        Ok(text) => text,
        Err(_) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "view",
                "E_NOT_FOUND",
                &format!("读不到 trace 文件：{source_text}"),
                TRACE_VIEW_USAGE,
            ))
        }
    };
    let mut trace = match trace_parse_json(&raw) {
        Ok(value) => value,
        Err(error) => {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "view",
                "E_BAD_ARG",
                &format!("trace 不是合法 JSON：{error}"),
                TRACE_VIEW_USAGE,
            ))
        }
    };
    let valid_v3 = trace.get("version").and_then(bb_trace::JsValue::as_f64) == Some(3.0)
        && trace.get("steps").is_some_and(bb_trace::JsValue::is_array);
    if !valid_v3 {
        return Ok(trace_bridge_failure(
            args,
            "trace",
            "view",
            "E_BAD_ARG",
            "需要 Trace v3（version=3 且包含 steps）",
            TRACE_VIEW_USAGE,
        ));
    }
    if let Some(debug) = debug_arg.as_deref().filter(|text| !text.is_empty()) {
        let debug_path = bb_trace::record::resolve_path(&cwd, debug);
        let debug_text = debug_path.display().to_string();
        let archive = match trace_read_text(&debug_path).and_then(|text| trace_parse_json(&text)) {
            Ok(value) => value,
            Err(error) => {
                return Ok(trace_bridge_failure(
                    args,
                    "trace",
                    "view",
                    "E_BAD_ARG",
                    &format!("读不到 debug 归档或不是 JSON：{debug_text}（{error}）"),
                    TRACE_VIEW_USAGE,
                ))
            }
        };
        let requests = archive
            .get("requests")
            .and_then(bb_trace::JsValue::as_array)
            .unwrap_or(&[])
            .to_vec();
        if requests.is_empty() {
            return Ok(trace_bridge_failure(
                args,
                "trace",
                "view",
                "E_BAD_ARG",
                "debug 归档里没有 requests 数组",
                TRACE_VIEW_USAGE,
            ));
        }
        let network: Vec<bb_trace::JsValue> = requests
            .iter()
            .map(|request| {
                let started = bb_trace::js_number(
                    request
                        .get("startedAt")
                        .unwrap_or(&bb_trace::JsValue::Undefined),
                );
                let at = if started.is_finite() {
                    bb_trace::JsValue::String(bb_trace::v3::iso_from_ms(started))
                } else {
                    bb_trace::JsValue::Null
                };
                let text_field = |key: &str| -> bb_trace::JsValue {
                    let value = request
                        .get(key)
                        .filter(|item| item.truthy())
                        .map(bb_trace::js_string)
                        .unwrap_or_default();
                    bb_trace::JsValue::String(value)
                };
                let status = match request.get("status") {
                    None => bb_trace::JsValue::Null,
                    Some(value) if value.is_nullish() => bb_trace::JsValue::Null,
                    Some(value) => bb_trace::JsValue::Number(bb_trace::js_number(value)),
                };
                bb_trace::JsValue::object([
                    ("at", at),
                    ("method", text_field("method")),
                    ("url", text_field("url")),
                    ("status", status),
                    ("type", text_field("type")),
                ])
            })
            .collect();
        trace.insert("network", bb_trace::JsValue::Array(network));
    }
    let output = match out_arg.as_deref() {
        Some(_) => bb_trace::record::resolve_path(&cwd, out_arg.as_deref().unwrap_or("")),
        None => std::path::PathBuf::from(default_view_output(&source_text)),
    };
    let limit_flag = args
        .flags
        .text("limit")
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map(|value| value.max(1.0).floor())
        .unwrap_or(0.0);
    let max_bytes_flag = args
        .flags
        .text("max-bytes")
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map(|value| value.max(1024.0).floor())
        .unwrap_or(0.0);
    let max_chars_flag = args
        .flags
        .text("max-chars")
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map(|value| value.max(16.0).floor())
        .unwrap_or(0.0);
    let overrides = bb_trace::viewer::LimitOverrides {
        span_page_size: (limit_flag > 0.0).then_some(limit_flag),
        state_body_chars: (max_chars_flag > 0.0).then_some(max_chars_flag),
        extra: Vec::new(),
    };
    let viewer_options = bb_trace::viewer::ViewerOptions {
        title: None,
        limits: Some(overrides),
        max_html_bytes: (max_bytes_flag > 0.0).then_some(max_bytes_flag),
        guard_notes: Vec::new(),
    };
    let (html, stats) = match bb_trace::viewer::render_trace_report(&trace, &viewer_options) {
        Ok(rendered) => rendered,
        Err(message) => {
            eprintln!("意外错误：Error: {message}");
            return Ok(1);
        }
    };
    let out_text = output.display().to_string();
    if let Err(error) = bb_trace::record::write_file_atomic(&output, &html) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let result =
        bb_trace::viewer::trace_view_result(&source_text, &out_text, &html, &trace, &stats);
    if args.json {
        println!(
            "{}",
            bb_trace::cli::success_envelope("trace", Some("view"), &result)
        );
    } else if !args.quiet {
        for line in bb_trace::viewer::trace_view_output_text(&result) {
            println!("{line}");
        }
    }
    Ok(0)
}

fn dialog(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::new(DIALOG_USAGE));
    };
    let method: &'static str = match sub {
        "arm" => "dialog.arm",
        "disarm" => "dialog.disarm",
        "list" => "dialog.list",
        "status" => "dialog.status",
        "accept" => "dialog.accept",
        "dismiss" => "dialog.dismiss",
        "handle" => "dialog.handle",
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge dialog 没有子命令 \"{other}\""),
            ))
        }
    };
    let mut call = Call::with_control(args, "dialog", method)?
        .text_flag(args, "alert", "alert")
        .text_flag(args, "confirm", "confirm")
        .text_flag(args, "prompt", "prompt")
        .text_flag(args, "prompt-text", "promptText")
        .text_flag(args, "text", "text")
        .text_flag(args, "id", "id")
        .bool_flag(args, "accept", "accept")
        .bool_flag(args, "dismiss", "dismiss");
    if let Some(id) = args.command_args().get(1) {
        call = call.insert("id", Value::String(id.clone()));
    }
    call.send_with(args, |body| body.to_string())
}

fn operation(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::new(OPERATION_USAGE));
    };
    let method: &'static str = match sub {
        "await" => "operation.await",
        "cancel" => "operation.cancel",
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge operation 没有子命令 \"{other}\""),
            ))
        }
    };
    let id = args
        .command_args()
        .get(1)
        .cloned()
        .or_else(|| args.flags.text("id").map(str::to_string))
        .ok_or_else(|| ArgError::new(OPERATION_USAGE))?;
    Call::with_control(args, "operation", method)?
        .insert("id", Value::String(id))
        .duration_flag(args, "timeout", "timeoutMs", 60_000)?
        .send_with(args, |body| body.to_string())
}

fn refs(args: &Args) -> Result<i32, ArgError> {
    // `refs negotiate @e1 @e2 ...` 或 `refs --stable-ref <id>`
    let mut refs: Vec<Value> = args
        .command_args()
        .iter()
        .filter(|item| item.as_str() != "negotiate")
        .map(|item| Value::String(item.clone()))
        .collect();
    if let Some(single) = args.flags.text("stable-ref") {
        refs.push(Value::String(single.to_string()));
    }
    if refs.is_empty() {
        return Err(ArgError::new("refs negotiate 需要至少一个 stableRef"));
    }
    Call::with_control(args, "refs", "refs.negotiate")?
        .insert("stableRefs", Value::Array(refs))
        .send_with(args, |body| body.to_string())
}

fn replay_allowed(name: &str) -> bool {
    const GLOBAL: [&str; 7] = [
        "json", "quiet", "verbose", "port", "timeout", "help", "dry-run",
    ];
    GLOBAL.contains(&name)
        || [
            "until-visible",
            "wait-timeout-ms",
            "save-full",
            "session",
            "session-scope",
            "tab-id",
            "context",
            "observation",
            "expect",
            "depends-on",
            "settle",
            "node-scope",
            "focus",
            "wait-timeout",
        ]
        .contains(&name)
}

fn replay_allowed_list() -> String {
    let mut names: Vec<&str> = vec![
        "context",
        "depends-on",
        "dry-run",
        "expect",
        "focus",
        "help",
        "json",
        "node-scope",
        "observation",
        "port",
        "quiet",
        "save-full",
        "session",
        "session-scope",
        "settle",
        "tab-id",
        "timeout",
        "until-visible",
        "verbose",
        "wait-timeout",
        "wait-timeout-ms",
    ];
    names.sort_unstable();
    names.dedup();
    names
        .iter()
        .map(|name| format!("--{name}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn replay_bridge_failure(args: &Args, code: &str, message: &str) -> i32 {
    if args.json {
        println!(
            "{}",
            bb_trace::cli::bridge_failure_envelope_opt("replay", None, code, message, REPLAY_USAGE)
        );
    }
    if !args.json {
        eprint!("{}", bb_trace::cli::bridge_failure_text(code, message));
    }
    1
}

fn replay_check_duration(
    args: &Args,
    name: &str,
    usage: &str,
) -> Option<bb_trace::cli::OwnedFailure> {
    let text = args.flags.text(name)?;
    match crate::args::parse_duration_ms(text) {
        Ok(_) => None,
        Err(error) => Some(
            bb_trace::cli::OwnedFailure::new(
                "E_ARG_TYPE",
                format!("`--{name}` 时间格式非法：{}", error.message),
            )
            .hint(format!(
                "用 500ms / 20s / 2m / 1h / 30d 这类写法。\n  用法：{usage}"
            ))
            .usage(usage),
        ),
    }
}

fn replay_check_json(args: &Args, name: &str, usage: &str) -> Option<bb_trace::cli::OwnedFailure> {
    let text = args.flags.text(name)?;
    match serde_json::from_str::<Value>(text) {
        Ok(_) => None,
        Err(error) => Some(
            bb_trace::cli::OwnedFailure::new(
                "E_ARG_TYPE",
                format!("`--{name}` 不是合法 JSON：{error}"),
            )
            .hint(format!("用单引号包住 JSON：--{name} '[...]'。"))
            .usage(usage),
        ),
    }
}

/// Build the session/control params `withControl` adds (replay accepts the
/// control flags). Errors are in-command `ArgError`s (code `E_ARG_USAGE`).
fn replay_control(args: &Args) -> Result<bb_trace::JsValue, bb_trace::cli::OwnedFailure> {
    let mut object = bb_trace::JsValue::object(Vec::<(String, bb_trace::JsValue)>::new());
    object.insert("session", bb_trace::JsValue::Undefined);
    object.remove("session");
    // withSession
    if let Some(session) = args.flags.text("session") {
        object.insert("session", bb_trace::JsValue::String(session.to_string()));
    } else if let Some(scope) = args.flags.text("session-scope") {
        object.insert("sessionScope", bb_trace::JsValue::String(scope.to_string()));
    } else if let Ok(session) = std::env::var("BB_SESSION") {
        if !session.trim().is_empty() {
            object.insert(
                "session",
                bb_trace::JsValue::String(session.trim().to_string()),
            );
        }
    } else if let Ok(scope) = std::env::var("BB_SESSION_SCOPE") {
        if !scope.trim().is_empty() {
            object.insert(
                "sessionScope",
                bb_trace::JsValue::String(scope.trim().to_string()),
            );
        }
    }
    if let Some(tab) = args.flags.text("tab-id") {
        let numeric = !tab.is_empty() && tab.bytes().all(|byte| byte.is_ascii_digit());
        if numeric {
            object.insert(
                "tabId",
                bb_trace::JsValue::Number(tab.parse::<f64>().unwrap_or(0.0)),
            );
        } else {
            return Err(bb_trace::cli::OwnedFailure::new(
                "E_ARG_USAGE",
                "--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）",
            ));
        }
    }
    if let Some(context) = args.flags.text("context") {
        object.insert("context", bb_trace::JsValue::String(context.to_string()));
    }
    if let Some(observation) = args.flags.text("observation") {
        object.insert(
            "observation",
            bb_trace::JsValue::String(observation.to_string()),
        );
    }
    if let Some(text) = args.flags.text("expect") {
        let parsed: Value = serde_json::from_str(text).map_err(|error| {
            bb_trace::cli::OwnedFailure::new(
                "E_ARG_USAGE",
                format!("--expect 不是合法 JSON：{error}"),
            )
        })?;
        let value = bb_trace::JsValue::from_json(&parsed);
        if !value.is_array() {
            return Err(bb_trace::cli::OwnedFailure::new(
                "E_ARG_USAGE",
                "--expect 需要数组",
            ));
        }
        object.insert("expect", value);
    }
    if let Some(text) = args.flags.text("depends-on") {
        let parsed: Value = serde_json::from_str(text).map_err(|error| {
            bb_trace::cli::OwnedFailure::new(
                "E_ARG_USAGE",
                format!("--depends-on 不是合法 JSON：{error}"),
            )
        })?;
        let value = bb_trace::JsValue::from_json(&parsed);
        if !value.is_array() {
            return Err(bb_trace::cli::OwnedFailure::new(
                "E_ARG_USAGE",
                "--depends-on 需要数组",
            ));
        }
        object.insert("dependsOn", value);
    }
    if let Some(text) = args.flags.text("settle") {
        let ms = crate::args::parse_duration_ms(text)
            .ok()
            .flatten()
            .unwrap_or(0) as f64;
        object.insert("settleMs", bb_trace::JsValue::Number(ms));
    }
    if args.flags.enabled("node-scope") {
        object.insert("nodeScope", bb_trace::JsValue::Bool(true));
    }
    if args.flags.enabled("focus") {
        object.insert("focus", bb_trace::JsValue::Bool(true));
    }
    if let Some(text) = args.flags.text("wait-timeout") {
        let ms = crate::args::parse_duration_ms(text)
            .ok()
            .flatten()
            .unwrap_or(0) as f64;
        object.insert("waitTimeoutMs", bb_trace::JsValue::Number(ms));
    }
    Ok(object)
}

/// A minimal `renderTable` for the plan result table (# / method / result /
/// error). The cells are ASCII (indices, method names, `ok`/`fail`, error
/// codes), so character width equals display width.
fn replay_plan_table(rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let headers = ["#", "method", "result", "error"];
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            rows.iter()
                .map(|row| row.get(index).map(|cell| cell.chars().count()).unwrap_or(0))
                .max()
                .unwrap_or(0)
                .max(header.chars().count())
        })
        .collect();
    let render_row = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                let width = widths.get(index).copied().unwrap_or(0);
                let length = cell.chars().count();
                if length >= width {
                    cell.clone()
                } else {
                    format!("{cell}{}", " ".repeat(width - length))
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut lines: Vec<String> = Vec::new();
    lines.push(render_row(
        &headers
            .iter()
            .map(|item| item.to_string())
            .collect::<Vec<_>>(),
    ));
    lines.push(render_row(
        &widths
            .iter()
            .map(|width| "-".repeat(*width))
            .collect::<Vec<_>>(),
    ));
    for row in rows {
        lines.push(render_row(row));
    }
    lines.join("\n")
}

fn replay(args: &Args) -> Result<i32, ArgError> {
    // Contract: allowed flags, exactly one positional, value checks.
    for name in args.flags.names() {
        if replay_allowed(name) {
            continue;
        }
        let hint = format!(
            "去掉 `--{name}`，或换用 bridge help replay 查看该命令支持的参数。\n  可用参数：{}",
            replay_allowed_list()
        );
        let failure = bb_trace::cli::OwnedFailure::new(
            "E_UNKNOWN_FLAG",
            format!("`--{name}` 不是 bridge bridge replay 支持的参数"),
        )
        .hint(hint)
        .usage(REPLAY_USAGE);
        return Ok(trace_arg_failure(args, "replay", None, &failure, None));
    }
    let received: Vec<&String> = args.command_args().iter().collect();
    if received.is_empty() {
        let hint =
            format!("按用法补上位置参数；bridge help replay 有示例。\n  用法：{REPLAY_USAGE}");
        let failure = bb_trace::cli::OwnedFailure::new("E_ARG_MISSING", "缺少参数 <trace.json>")
            .hint(hint)
            .usage(REPLAY_USAGE);
        return Ok(trace_arg_failure(args, "replay", None, &failure, None));
    }
    if received.len() > 1 {
        let hint = format!("该子命令最多接受 1 个位置参数。\n  用法：{REPLAY_USAGE}");
        let failure = bb_trace::cli::OwnedFailure::new(
            "E_ARG_UNEXPECTED",
            format!(
                "多余的参数：{}",
                received[1..]
                    .iter()
                    .map(|item| item.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        )
        .hint(hint)
        .usage(REPLAY_USAGE);
        return Ok(trace_arg_failure(args, "replay", None, &failure, None));
    }
    for name in [
        "session",
        "session-scope",
        "until-visible",
        "tab-id",
        "context",
        "observation",
    ] {
        if let Some(failure) = trace_check_string(args, name, REPLAY_USAGE) {
            return Ok(trace_arg_failure(args, "replay", None, &failure, None));
        }
    }
    if let Some(failure) =
        trace_check_int(args, "wait-timeout-ms", Some(1), Some(25000), REPLAY_USAGE)
    {
        return Ok(trace_arg_failure(args, "replay", None, &failure, None));
    }
    for name in ["settle", "wait-timeout"] {
        if let Some(failure) = replay_check_duration(args, name, REPLAY_USAGE) {
            return Ok(trace_arg_failure(args, "replay", None, &failure, None));
        }
    }
    for name in ["expect", "depends-on"] {
        if let Some(failure) = replay_check_json(args, name, REPLAY_USAGE) {
            return Ok(trace_arg_failure(args, "replay", None, &failure, None));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let file_arg = received[0].clone();
    let target = bb_trace::record::resolve_path(&cwd, &file_arg);
    let target_text = target.display().to_string();
    let load = |path: &std::path::Path| -> Result<bb_trace::JsValue, bb_trace::cli::OwnedFailure> {
        trace_read_text(path)
            .and_then(|text| trace_parse_json(&text))
            .map_err(|_| {
                // The JavaScript command throws `argError('E_BAD_ARG', ...)`
                // here, which yields E_ARG_USAGE with the message "E_BAD_ARG".
                bb_trace::cli::OwnedFailure::new("E_ARG_USAGE", "E_BAD_ARG")
            })
    };
    let trace = match load(&target) {
        Ok(value) => value,
        Err(failure) => {
            return Ok(trace_arg_failure(
                args,
                "replay",
                None,
                &failure,
                Some(REPLAY_USAGE),
            ))
        }
    };
    let normalized = match bb_trace::replay::normalize_trace_steps(&trace) {
        Ok(value) => value,
        Err(message) => {
            eprintln!("意外错误：Error: {message}");
            return Ok(1);
        }
    };
    if args.flags.enabled("dry-run") {
        let summary = bb_trace::replay::summarize_replay_plan(&normalized, Some(&target_text));
        if args.json {
            println!("{}", bb_trace::cli::replay_dry_run_envelope(&summary));
        } else if !args.quiet {
            println!("{}", bb_trace::to_pretty(&summary));
        }
        return Ok(0);
    }
    // Non-dry-run: the normalized steps are executed through the plan RPC.
    if normalized.steps.is_empty() {
        let failure = bb_trace::cli::OwnedFailure::new("E_ARG_TYPE", "--steps 需要非空数组")
            .hint("示例：--steps '[{\"method\":\"click\",\"params\":{\"selector\":\"#a\"}}]'。")
            .usage("bridge plan --steps <json>");
        return Ok(trace_arg_failure(args, "replay", None, &failure, None));
    }
    let control = match replay_control(args) {
        Ok(value) => value,
        Err(failure) => {
            return Ok(trace_arg_failure(
                args,
                "replay",
                None,
                &failure,
                Some(REPLAY_USAGE),
            ))
        }
    };
    let timeout_ms = match args.timeout_ms() {
        Ok(value) => value,
        Err(error) => {
            let failure = bb_trace::cli::OwnedFailure::new("E_ARG_USAGE", error.message);
            return Ok(trace_arg_failure(
                args,
                "replay",
                None,
                &failure,
                Some(REPLAY_USAGE),
            ));
        }
    };
    // plan params: `{steps}` first, then the control fields.
    let mut params =
        bb_trace::JsValue::object([("steps", bb_trace::replay::steps_value(&normalized))]);
    if let Some(entries) = control.as_object() {
        for (key, value) in entries {
            params.insert(key.clone(), value.clone());
        }
    }
    let params_value = bb_trace::js::to_serde(&params);
    let body = match crate::rpc::call("plan", &params_value, timeout_ms.max(120_000)) {
        Ok(body) => body,
        Err(error) => {
            return Ok(replay_bridge_failure(
                args,
                error.code(),
                &error.to_string(),
            ))
        }
    };
    let ok = body.get("ok").and_then(Value::as_bool) == Some(true);
    let mut body_js = bb_trace::JsValue::from_json(&body);
    if !ok {
        if args.json {
            println!(
                "{}",
                bb_trace::cli::daemon_failure_envelope("replay", None, &body_js, REPLAY_USAGE)
            );
        } else {
            eprint!("{}", bb_trace::cli::daemon_failure_text(&body_js));
        }
        return Ok(1);
    }
    let mut result_js = body_js
        .get("result")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| bb_trace::JsValue::Object(Vec::new()));
    // --until-visible: wait for the selector after a plan that did not fail.
    if let Some(selector) = args
        .flags
        .text("until-visible")
        .filter(|text| !text.is_empty())
    {
        let failed = result_js
            .get("failedAt")
            .is_some_and(|value| !value.is_nullish());
        if !failed {
            let wait_ms = args
                .flags
                .text("wait-timeout-ms")
                .and_then(|text| text.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value > 0.0)
                .map(|value| bb_trace::js_round(value).clamp(1.0, 25_000.0))
                .unwrap_or(5000.0);
            let mut wait_params = bb_trace::JsValue::object([
                ("selector", bb_trace::JsValue::String(selector.to_string())),
                ("state", bb_trace::JsValue::String("visible".to_string())),
                ("timeoutMs", bb_trace::JsValue::Number(wait_ms)),
            ]);
            if let Some(entries) = trace_session_js(args).as_object() {
                for (key, value) in entries {
                    wait_params.insert(key.clone(), value.clone());
                }
            }
            let wait_timeout = timeout_ms.max(wait_ms as u64 + 5000);
            let wait_body = match crate::rpc::call(
                "wait-for-element",
                &bb_trace::js::to_serde(&wait_params),
                wait_timeout,
            ) {
                Ok(body) => body,
                Err(error) => {
                    return Ok(replay_bridge_failure(
                        args,
                        error.code(),
                        &error.to_string(),
                    ))
                }
            };
            let wait_ok = wait_body.get("ok").and_then(Value::as_bool) == Some(true);
            let mut until = bb_trace::JsValue::object([(
                "selector",
                bb_trace::JsValue::String(selector.to_string()),
            )]);
            if wait_ok {
                if let Some(result) = wait_body.get("result").and_then(Value::as_object) {
                    let result_js = bb_trace::JsValue::from_json(&Value::Object(result.clone()));
                    if let Some(entries) = result_js.as_object() {
                        for (key, value) in entries {
                            until.insert(key.clone(), value.clone());
                        }
                    }
                } else if let Some(result) = wait_body.get("result") {
                    if !result.is_null() {
                        let result_js = bb_trace::JsValue::from_json(result);
                        if let Some(entries) = result_js.as_object() {
                            for (key, value) in entries {
                                until.insert(key.clone(), value.clone());
                            }
                        }
                    }
                }
            } else {
                until.insert("satisfied", bb_trace::JsValue::Bool(false));
                until.insert(
                    "error",
                    bb_trace::JsValue::from_json(wait_body.get("error").unwrap_or(&Value::Null)),
                );
            }
            result_js.insert("untilVisible", until);
        }
    }
    // --save-full: persist the post-plan observation text and record the path.
    if let Some(save) = args.flags.text("save-full") {
        let file = bb_trace::record::resolve_path(&cwd, save);
        let observation = result_js
            .get("observation")
            .filter(|value| value.truthy())
            .cloned();
        let observation_text = observation
            .as_ref()
            .and_then(|value| value.get("text"))
            .and_then(bb_trace::JsValue::as_str)
            .map(str::to_string);
        match observation_text {
            Some(text) => {
                if let Err(error) = bb_trace::record::write_file_atomic(&file, &text) {
                    eprintln!("意外错误：{error}");
                    return Ok(1);
                }
                result_js.insert(
                    "savedTo",
                    bb_trace::JsValue::String(file.display().to_string()),
                );
            }
            None => {
                result_js.insert(
                    "saveError",
                    bb_trace::JsValue::object([
                        (
                            "code",
                            bb_trace::JsValue::String("E_OBSERVE_FAILED".to_string()),
                        ),
                        (
                            "message",
                            bb_trace::JsValue::String("plan 后的同步观察不可用".to_string()),
                        ),
                    ]),
                );
            }
        }
    }
    body_js.insert("result", result_js.clone());
    let failed_at = result_js
        .get("failedAt")
        .filter(|value| !value.is_nullish());
    if args.json {
        println!(
            "{}",
            bb_trace::cli::passthrough_envelope("replay", None, &body_js)
        );
    } else if !args.quiet {
        let steps = result_js
            .get("steps")
            .and_then(bb_trace::JsValue::as_array)
            .unwrap_or(&[]);
        let rows: Vec<Vec<String>> = steps
            .iter()
            .map(|step| {
                let ok = step.get("ok").is_some_and(|value| value.truthy());
                let error_code = if ok {
                    String::new()
                } else {
                    step.get("error")
                        .and_then(|error| error.get("code"))
                        .filter(|value| value.truthy())
                        .map(bb_trace::js_string)
                        .unwrap_or_default()
                };
                vec![
                    step.get("index")
                        .map(bb_trace::js_string)
                        .unwrap_or_default(),
                    step.get("method")
                        .map(bb_trace::js_string)
                        .unwrap_or_default(),
                    if ok {
                        "ok".to_string()
                    } else {
                        "fail".to_string()
                    },
                    error_code,
                ]
            })
            .collect();
        println!("{}", replay_plan_table(&rows));
        let completed = result_js
            .get("completed")
            .filter(|value| value.truthy())
            .map(bb_trace::js_string)
            .unwrap_or_else(|| "0".to_string());
        let failed_suffix = match &failed_at {
            Some(value) => format!("，第 {} 步失败", bb_trace::js_string(value)),
            None => String::new(),
        };
        println!("完成 {completed}/{}{failed_suffix}", normalized.steps.len());
        if let Some(observation) = result_js.get("observation").filter(|value| value.truthy()) {
            println!(
                "观察：变化 {} 行，refs {}",
                observation
                    .get("changed")
                    .map(bb_trace::js_string)
                    .unwrap_or_else(|| "undefined".to_string()),
                observation
                    .get("refs")
                    .map(bb_trace::js_string)
                    .unwrap_or_else(|| "undefined".to_string())
            );
        }
        if let Some(until) = result_js.get("untilVisible").filter(|value| value.truthy()) {
            println!(
                "until-visible {}：{}",
                until
                    .get("selector")
                    .map(bb_trace::js_string)
                    .unwrap_or_else(|| "undefined".to_string()),
                if until.get("satisfied").is_some_and(|value| value.truthy()) {
                    "已可见"
                } else {
                    "等待超时"
                }
            );
        }
    }
    // JSON output returns 0 even when a step failed (the plan envelope carries
    // failedAt); only the human-readable path reports the failure in the exit
    // code.
    Ok(if !args.json && failed_at.is_some() {
        1
    } else {
        0
    })
}

/// `recipe`：存储/审批/回放/草拟与 dry-run 预检都在 `commands::recipe`；
/// 这里只保留入口并委托，避免其它 flows 分支受影响。
fn recipe(args: &Args) -> Result<i32, ArgError> {
    crate::commands::recipe::run(args)
}

/// `debug`：实现已迁入 `commands::debug`（状态 / 请求 / 诊断 / 归档 / HAR /
/// dry-run 等全部子命令）；这里保留入口并委托，避免其它 flows 分支受影响。
fn debug(args: &Args) -> Result<i32, ArgError> {
    match args.command_args().first().map(String::as_str) {
        Some("status") => debug_status(args),
        _ => crate::commands::debug::run(args),
    }
}

/// `debug status`：Node 的语义是"取当前采集；失败则回退历史并返回 ok"，
/// 不是简单透传 `debug.current` 的错误；实现与其它 debug 子命令同在
/// `commands::debug`。
fn debug_status(args: &Args) -> Result<i32, ArgError> {
    crate::commands::debug::run_sub(args, "status")
}

#[cfg(test)]
mod tests;
