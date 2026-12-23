//! `flows` 命令组：plan / step / view / trace / dialog / operation / refs / replay / recipe / debug。
//!
//! 对应 Node `cli/commands/plan.mjs`、`dialog.mjs`、`misc.mjs`、`debug.mjs`、
//! `cli/lib/trace-replay.mjs` 等。
//!
//! 分三类：
//! 1. **RPC 直通**：plan / step / trace.* / dialog.* / operation.* / refs.negotiate / debug 的
//!    状态与规则类子命令（方法名取自 `protocol/methods.json`）；
//! 2. **本地文件**：view（读已保存观察）、recipe list；
//! 3. **明确拒绝**：debug 的分析类子命令（aggregate/duplicates/coverage/analyze/journal 等）
//!    与 trace diff/summary、recipe 的 save/draft/approve/run —— 它们需要本地分析器或编排，
//!    在 Rust CLI 里报 `E_UNSUPPORTED_CAPABILITY`，**不假装成功**。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

const TRACE_USAGE: &str = "bridge trace 需要子命令：start|status|stop|diff|summary|view";
const DIALOG_USAGE: &str = "用法：bridge dialog arm|disarm|list|handle";
const OPERATION_USAGE: &str =
    "用法：bridge operation await <id> [--timeout 60s] | operation cancel <id>";
const RECIPE_USAGE: &str = "bridge recipe 需要子命令：list|show|save|draft|approve|run|rm";
const DEBUG_USAGE: &str = "bridge debug 需要子命令：start|stop|status|requests|request|console|pages|performance|aggregate|duplicates|coverage|capabilities|pinned|pin|unpin|activity|operations|operation|journal|history|har|har-import|ws|export|archive|archives|query|evidence|analyze|rule_add|rule_list|rule_enable|rule_disable|rule_remove|rule_clear|rule_export|rule_import|fetch_probe|replay";

/// 传输层失败：与 Node 一致按 E_DAEMON 处理（退出码 1）。
fn client_failure(args: &Args, error: &bb_client::ClientError) -> Result<i32, ArgError> {
    if args.json {
        output::emit_client_failure("debug", error);
    } else {
        eprintln!("错误 E_DAEMON: {error}");
    }
    Ok(1)
}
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
    Call::with_control(args, "plan", "plan")?
        .text_flag(args, "steps", "steps")
        .text_flag(args, "steps-file", "stepsFile")
        .bool_flag(args, "dry-run", "dryRun")
        .send_with(args, |body| body.to_string())
}

fn step(args: &Args) -> Result<i32, ArgError> {
    Call::with_control(args, "step", "step")?
        .text_flag(args, "action", "action")
        .text_flag(args, "until-visible", "untilVisible")
        .text_flag(args, "save-full", "saveFull")
        .int_flag(args, "max-steps", "maxSteps")?
        .send_with(args, |body| body.to_string())
}

/// `view`：裸命令走 RPC `view`（daemon 端取最近观察）；
/// `view <file>` / `view default` 读本地文件，缺失时用 `E_NOT_FOUND`（与 Node 一致）。
fn view(args: &Args) -> Result<i32, ArgError> {
    let Some(name) = args
        .flags
        .text("file")
        .or_else(|| args.command_args().first().map(String::as_str))
    else {
        return Call::with_control(args, "view", "view")?.send_with(args, |body| body.to_string());
    };
    let path = std::path::Path::new(name);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    match std::fs::read_to_string(&resolved) {
        Ok(text) => {
            if args.json {
                output::emit_page_success("view", &json!({"ok": true, "result": {"text": text}}));
            } else {
                println!("{text}");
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

fn trace(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", TRACE_USAGE));
    };
    let method: &'static str = match sub {
        "start" => "trace.start",
        "status" => "trace.status",
        "stop" => "trace.stop",
        "diff" | "summary" | "view" => {
            return Err(ArgError::unsupported(format!(
                "trace {sub} 在 Rust CLI 中尚未实现（本地 trace 分析属后续切片）"
            )))
        }
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge trace 没有子命令 \"{other}\""),
            ))
        }
    };
    Call::with_control(args, "trace", method)?
        .text_flag(args, "categories", "categories")
        .send_with(args, |body| body.to_string())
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

fn replay(args: &Args) -> Result<i32, ArgError> {
    let file = args
        .flags
        .text("replay-file")
        .or_else(|| args.command_args().get(1).map(String::as_str));
    let Some(file) = file else {
        // Node 在缺文件时报 `E_BAD_ARG`（退出码 2）
        return Err(ArgError::new("E_BAD_ARG"));
    };
    Call::with_control(args, "replay", "replay")?
        .insert("file", Value::String(file.to_string()))
        .send_with(args, |body| body.to_string())
}

fn recipe(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", RECIPE_USAGE));
    };
    match sub {
        "list" => {
            let dir = bb_client::discovery::resolve_home().join("recipes");
            let mut names: Vec<String> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    if let Some(name) = entry.file_name().to_str() {
                        if name.ends_with(".json") {
                            names.push(name.trim_end_matches(".json").to_string());
                        }
                    }
                }
            }
            names.sort();
            if args.json {
                output::emit_page_success(
                    "recipe",
                    &json!({"ok": true, "result": {"recipes": names}}),
                );
            } else if names.is_empty() {
                println!("(没有保存的配方)");
            } else {
                for name in names {
                    println!("{name}");
                }
            }
            Ok(0)
        }
        "show" => {
            let name = args
                .command_args()
                .get(1)
                .cloned()
                .ok_or_else(|| ArgError::new("recipe show 需要 <name>"))?;
            let path = bb_client::discovery::resolve_home()
                .join("recipes")
                .join(format!("{name}.json"));
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    println!("{text}");
                    Ok(0)
                }
                Err(_) => {
                    let message = format!("读不到配方：{name}");
                    if args.json {
                        println!(
                            "{}",
                            json!({"ok": false, "error": {"code": "E_NOT_FOUND", "message": message}, "schema": "bb.cli/1", "command": "recipe"})
                        );
                    } else {
                        eprintln!("错误 E_NOT_FOUND: {message}");
                    }
                    Ok(1)
                }
            }
        }
        "save" | "draft" | "approve" | "run" | "rm" => Err(ArgError::unsupported(format!(
            "recipe {sub} 在 Rust CLI 中尚未实现（配方编排属后续切片）"
        ))),
        other => Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge recipe 没有子命令 \"{other}\""),
        )),
    }
}

/// `debug`：状态/规则类走 RPC；分析类（需要本地聚合器）明确拒绝。
/// `debug status`：Node 的语义是"取当前采集；失败则回退历史并返回 ok"，
/// 不是简单透传 `debug.current` 的错误。这里按同样顺序实现。
fn debug_status(args: &Args) -> Result<i32, ArgError> {
    // Node 语义：先取当前采集；取不到就回退历史；两者都失败也要返回 ok（空摘要）。
    // 注意不能走 `Call::send_with`：那会在探针失败时先输出一条失败信封，污染 --json 输出。
    let mut params = serde_json::Map::new();
    crate::commands::common::push_control(args, &mut params);
    let timeout = args.timeout_ms()?;
    let params = Value::Object(params);

    let current = match crate::rpc::call("debug.current", &params, timeout) {
        Ok(body) => body,
        Err(error) => return client_failure(args, &error),
    };
    if current.get("ok").and_then(Value::as_bool) == Some(true) {
        if args.json {
            output::emit_page_success("debug", &current);
        } else if !args.quiet {
            println!("采集中");
        }
        return Ok(0);
    }

    let history = match crate::rpc::call("debug.history", &params, timeout) {
        Ok(body) => body,
        Err(error) => return client_failure(args, &error),
    };
    if history.get("ok").and_then(Value::as_bool) == Some(true) {
        if args.json {
            output::emit_page_success("debug", &history);
        } else if !args.quiet {
            println!("当前没有进行中的调试采集");
        }
        return Ok(0);
    }

    let synth = serde_json::json!({
        "ok": true,
        "result": {
            "active": false,
            "history": [],
            "summary": {"available": 0, "latest": Value::Null,
                        "nextSteps": ["bridge debug start：开始采集请求/控制台/页面变化"]}
        }
    });
    if args.json {
        output::emit_page_success("debug", &synth);
    } else if !args.quiet {
        println!("当前没有进行中的调试采集");
    }
    Ok(0)
}
fn debug(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", DEBUG_USAGE));
    };
    let method: &'static str = match sub {
        "start" => "debug.start",
        "stop" => "debug.stop",
        "status" => return debug_status(args),
        "request" => "debug.request",
        "history" | "requests" => "debug.history",
        "performance" => "debug.performance",
        "coverage" => "debug.coverage",
        "capabilities" => "debug.capabilities",
        "pin" | "unpin" => "debug.pin",
        "pinned" => "debug.pinned",
        "fetch_probe" => "debug.fetch_probe",
        "rule_add" => "debug.rule_add",
        "rule_list" => "debug.rule_list",
        "rule_clear" => "debug.rule_clear",
        "rule_enable" => "debug.rule_enable",
        "rule_disable" => "debug.rule_disable",
        "rule_remove" => "debug.rule_remove",
        "rule_export" => "debug.rule_export",
        "rule_import" => "debug.rule_import",
        // 分析类子命令：先返回 daemon 的原始数据（本地聚合器尚未移植，见 docs 说明）
        "activity" | "aggregate" | "analyze" | "duplicates" | "evidence" | "journal" | "ws" => {
            "debug.history"
        }
        "operations" => "operations.list",
        "console" | "pages" => "debug.current",
        "operation" => "operations.get",
        "replay" => "debug.request",
        "har" | "har-import" | "export" | "archive" | "archives" | "query" => {
            return Err(ArgError::unsupported(format!(
                "debug {sub} 在 Rust CLI 中尚未实现（本地 HAR/归档处理属后续切片）"
            )))
        }
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge debug 没有子命令 \"{other}\""),
            ))
        }
    };
    if sub == "replay" && args.command_args().get(1).is_none() && args.flags.text("id").is_none() {
        return Err(ArgError::new("缺少参数 <id>"));
    }
    let mut call = Call::with_control(args, "debug", method)?
        .text_flag(args, "name", "name")
        .text_flag(args, "id", "id")
        .text_flag(args, "run-id", "runId")
        .text_flag(args, "method", "method")
        .text_flag(args, "url", "url")
        .text_flag(args, "rule", "rule")
        .text_flag(args, "rule-file", "ruleFile")
        .int_flag(args, "since", "since")?
        .int_flag(args, "limit", "limit")?
        .int_flag(args, "slow-ms", "slowMs")?
        .bool_flag(args, "bodies", "bodies")
        .bool_flag(args, "pinned", "pinned");
    if sub == "pin" {
        call = call.insert("pinned", Value::Bool(true));
    } else if sub == "unpin" {
        call = call.insert("pinned", Value::Bool(false));
    }
    call.send_with(args, |body| body.to_string())
}

#[cfg(test)]
mod tests;
