//! `session` 命令组：会话 / 标签页 / 窗口 / 浏览器 / 协作 / 配对。
//!
//! 对应 Node `cli/commands/session.mjs`、`tab.mjs`、`window.mjs`、`status.mjs`、
//! `cooperate.mjs`、`agent.mjs`。方法名以 `protocol/methods.json` 为准（下划线命名，
//! 例如 `session.run_log`、`session.control_mode`、`tab.cleanup`）。
//!
//! 参数校验与 Node 对齐到"错误码 + 文案"级别（见 `validate_*` 分支）：
//! 缺子命令 → `E_BAD_SUBCOMMAND`；缺必填会话/参数 → `E_ARG_USAGE` 且文案一致。
//!
//! 未做（报告里标注）：`--dry-run` 计划输出、`open --observe` 的二次 observe、
//! `agent brief` 的三步编排、`pair.redeem/revoke` 的本地文件交互。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

const SESSION_USAGE: &str = "bridge session 需要子命令：start|prepare|claim|cancel|request|stop|run-log|pause|resume|rebind|list|control|claim-control|release-control|handoff";
const TAB_USAGE: &str =
    "bridge tab 需要子命令：list|new|close|select|move|borrow|return|cleanup|alias|aliases|policy";

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "session" => session(args),
        "tab" => tab(args),
        "window" => window(args),
        "open" => open(args),
        "close" => close(args),
        "sync" => sync(args),
        "browsers" => browsers(args),
        "cancel" => cancel(args),
        "pair" => pair(args),
        "cooperate" => cooperate(args),
        "agent" => agent(args),
        _ => return None,
    })
}

fn sub_of(args: &Args) -> Option<&str> {
    args.command_args().first().map(String::as_str)
}

/// 隐式会话 scope：`BB_SESSION_SCOPE` 优先，`DSH_SESSION_ID` 兜底（与当前 CLI 行为一致）。
fn env_session_scope() -> Option<String> {
    ["BB_SESSION_SCOPE", "DSH_SESSION_ID"]
        .iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

/// 会话 id：`--session` 优先，其次子命令后的第一个位置参数。
fn session_arg(args: &Args, rest: &[String]) -> Option<String> {
    args.flags
        .text("session")
        .map(str::to_string)
        .or_else(|| rest.first().cloned())
        .filter(|value| !value.trim().is_empty())
}

fn session(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = sub_of(args) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", SESSION_USAGE));
    };
    let rest: &[String] = &args.command_args()[1..];
    match sub {
        "start" => {
            let method = if args.flags.text("request-id").is_some() {
                "session.start_tracked"
            } else {
                "session.start"
            };
            let mut call = Call::with_control(args, "session", method)?
                .text_flag(args, "browser", "browser")
                .text_flag(args, "request-id", "requestId")
                .text_flag(args, "scope", "scope")
                .text_flag(args, "agent-name", "agentName")
                .text_flag(args, "project", "project")
                .text_flag(args, "controller-color", "controllerColor")
                .text_flag(args, "control", "control")
                .text_flag(args, "allow-domains", "allowDomains")
                .text_flag(args, "deny-domains", "denyDomains")
                .text_flag(args, "min-interval", "minInterval")
                .bool_flag(args, "focus", "focus")
                .bool_flag(args, "incognito", "incognito")
                .bool_flag(args, "share", "share");
            if let Some(raw) = args.flags.text("tab") {
                let tab = raw
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| ArgError::new(format!("--tab 需要整数，收到 \"{raw}\"")))?;
                call = call.insert("tab", Value::from(tab));
            }
            if args.flags.text("scope").is_none() {
                if let Some(scope) = env_session_scope() {
                    call = call.insert("scope", Value::String(scope));
                }
            }
            call.send_with(args, session_text)
        }
        "prepare" | "claim" | "cancel" | "request" => {
            let method = match sub {
                "prepare" => "session.request_prepare",
                "claim" => "session.request_claim",
                "cancel" => "session.request_cancel",
                _ => "session.request_status",
            };
            let request_id = args.flags.text("request-id").ok_or_else(|| {
                ArgError::new(format!("用法：bridge session {sub} --request-id <token>"))
            })?;
            Call::with_control(args, "session", method)?
                .insert("requestId", Value::String(request_id.to_string()))
                .bool_flag(args, "no-focus", "noFocus")
                .bool_flag(args, "incognito", "incognito")
                .text_flag(args, "browser", "browser")
                .send_with(args, |body| body.to_string())
        }
        "stop" => {
            if args.flags.enabled("all") {
                return Call::with_control(args, "session", "session.stop_all")?
                    .bool_flag(args, "keep", "keep")
                    .send_with(args, |_| "ok".to_string());
            }
            // 位置参数 `<sessionId>` 优先（Node `pos[2] || flags.session`）。
            let positional = args.command_args().get(1).cloned();
            let mut call = Call::with_control(args, "session", "session.stop")?;
            if let Some(session) = positional {
                call = call.insert("session", Value::String(session));
            } else {
                call = call.text_flag(args, "session", "session");
            }
            call.send_with(args, |_| "ok".to_string())
        }
        "list" => Call::with_control(args, "session", "session.list")?
            .subcommand("list")
            .send_with(args, |body| {
                let sessions = body
                    .get("result")
                    .and_then(|value| value.get("sessions"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if sessions.is_empty() {
                    return "没有活动 session".to_string();
                }
                let text = |row: &Value, key: &str| {
                    row.get(key)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                let rows: Vec<Vec<String>> = sessions
                    .iter()
                    .map(|item| {
                        let controller = item.get("controller").and_then(Value::as_object);
                        let agent = match controller {
                            Some(controller) => {
                                let name =
                                    controller.get("name").and_then(Value::as_str).unwrap_or("");
                                let project = controller
                                    .get("project")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if name.is_empty() {
                                    "-".to_string()
                                } else if project.is_empty() {
                                    name.to_string()
                                } else {
                                    format!("{name} / {project}")
                                }
                            }
                            None => "-".to_string(),
                        };
                        let started = item
                            .get("startedAt")
                            .and_then(Value::as_i64)
                            .map(crate::format::format_time)
                            .unwrap_or_default();
                        vec![
                            text(item, "sessionId"),
                            text(item, "instanceId"),
                            item.get("tabId").map(Value::to_string).unwrap_or_default(),
                            item.get("windowId")
                                .map(Value::to_string)
                                .unwrap_or_default(),
                            agent,
                            crate::format::truncate_text(&text(item, "url"), 48),
                            crate::format::truncate_text(&text(item, "title"), 32),
                            started,
                        ]
                    })
                    .collect();
                crate::format::render_table(
                    &[
                        "session",
                        "instance",
                        "tab",
                        "window",
                        "agent / project",
                        "url",
                        "title",
                        "started",
                    ],
                    &rows,
                )
            }),
        "run-log" => {
            let session = session_arg(args, rest).ok_or_else(|| {
                ArgError::new("用法：bridge session run-log <sessionId> [--limit N]")
            })?;
            Call::with_control(args, "session", "session.run_log")?
                .insert("session", Value::String(session))
                .int_flag(args, "limit", "limit")?
                .send_with_mut(args, |body| {
                    // 响应整形：daemon 返回 entries；对外同时提供 steps 别名，并剔除输入值字段。
                    let Some(result) = body.get_mut("result").and_then(Value::as_object_mut) else {
                        return String::new();
                    };
                    if !result.contains_key("steps") {
                        let entries = result.get("entries").cloned().unwrap_or_else(|| json!([]));
                        result.insert("steps".to_string(), entries);
                    }
                    if let Some(steps) = result.get_mut("steps").and_then(Value::as_array_mut) {
                        for step in steps {
                            if let Some(object) = step.as_object_mut() {
                                object.remove("value");
                                object.remove("inputValue");
                                if let Some(target) =
                                    object.get_mut("target").and_then(Value::as_object_mut)
                                {
                                    target.remove("value");
                                }
                            }
                        }
                    }
                    let steps = result
                        .get("steps")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if steps.is_empty() {
                        return "（该会话没有可记录的步骤）".to_string();
                    }
                    let rows: Vec<Vec<String>> = steps
                        .iter()
                        .enumerate()
                        .map(|(index, step)| {
                            let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
                            let method = step.get("method").and_then(Value::as_str).unwrap_or("");
                            let target = if kind == "navigate" {
                                format!(
                                    "{}{}{}",
                                    step.get("origin").and_then(Value::as_str).unwrap_or(""),
                                    step.get("path").and_then(Value::as_str).unwrap_or(""),
                                    if step.get("dropped_query").and_then(Value::as_bool)
                                        == Some(true)
                                    {
                                        "?…"
                                    } else {
                                        ""
                                    }
                                )
                            } else {
                                step.get("target")
                                    .map(Value::to_string)
                                    .unwrap_or_else(|| "null".to_string())
                            };
                            vec![
                                (index + 1).to_string(),
                                kind.to_string(),
                                method.to_string(),
                                target,
                                if step.get("ok").and_then(Value::as_bool) == Some(false) {
                                    "no".to_string()
                                } else {
                                    "yes".to_string()
                                },
                            ]
                        })
                        .collect();
                    crate::format::render_table(&["#", "kind", "method", "target", "ok"], &rows)
                })
        }
        "pause" | "resume" => {
            let session = session_arg(args, rest)
                .ok_or_else(|| ArgError::new("缺少会话 id（--session 或位置参数）"))?;
            Call::with_control(args, "session", "session.pause")?
                .insert("session", Value::String(session))
                .insert("paused", Value::Bool(sub == "pause"))
                .send_with(args, |_| {
                    format!("session 已{}", if sub == "pause" { "暂停" } else { "恢复" })
                })
        }
        "rebind" => {
            let mut call = Call::with_control(args, "session", "session.rebind")?
                .text_flag(args, "session", "session");
            if let Some(raw) = args.flags.text("tab") {
                let tab_id = raw
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| ArgError::new(format!("--tab 需要整数，收到 \"{raw}\"")))?;
                // Agent 窗口标签页已由活动会话持有：禁止重绑（E_FORBIDDEN）。
                let held = crate::rpc::call("session.list", &json!({}), args.timeout_ms()?)
                    .ok()
                    .and_then(|body| {
                        body.pointer("/result/sessions")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items.iter().any(|item| {
                                    item.get("tabId").and_then(Value::as_i64) == Some(tab_id)
                                })
                            })
                    })
                    .unwrap_or(false);
                if held {
                    let message =
                        "不能把会话重绑到 Agent 窗口标签页（该 tab 已由活动会话持有；需要用户标签页）";
                    if args.json {
                        output::emit_daemon_failure(
                            "session",
                            &json!({"ok": false, "error": {"code": "E_FORBIDDEN", "message": message}}),
                        );
                    } else {
                        eprintln!("错误 E_FORBIDDEN: {message}");
                    }
                    return Ok(1);
                }
                call = call.insert("tab", Value::from(tab_id));
            }
            call.send_with(args, |body| body.to_string())
        }
        "control" => {
            let session = session_arg(args, rest)
                .ok_or_else(|| ArgError::new("缺少会话 id（--session 或位置参数）"))?;
            if let Some(mode) = args.flags.text("mode") {
                Call::with_control(args, "session", "session.control_mode")?
                    .insert("session", Value::String(session))
                    .insert("mode", Value::String(mode.to_string()))
                    .send_with(args, |body| body.to_string())
            } else {
                Call::with_control(args, "session", "session.control_status")?
                    .insert("session", Value::String(session))
                    .send_with(args, |body| body.to_string())
            }
        }
        "claim-control" => {
            let session = session_arg(args, rest).ok_or_else(|| {
                ArgError::new(
                    "用法：bridge session claim-control <sessionId> [--lease 60s] [--expect-epoch N]",
                )
            })?;
            Call::with_control(args, "session", "session.claim_control")?
                .insert("session", Value::String(session))
                .text_flag(args, "control-policy", "controlPolicy")
                .duration_flag(args, "lease", "leaseMs", 60_000)?
                .int_flag(args, "expect-epoch", "expectEpoch")?
                .send_with(args, |body| body.to_string())
        }
        "release-control" => {
            let session = session_arg(args, rest).ok_or_else(|| {
                ArgError::new("用法：bridge session release-control <sessionId> [--expect-epoch N]")
            })?;
            Call::with_control(args, "session", "session.release_control")?
                .insert("session", Value::String(session))
                .int_flag(args, "expect-epoch", "expectEpoch")?
                .send_with(args, |body| body.to_string())
        }
        "handoff" => {
            let session = session_arg(args, rest)
                .or_else(|| args.flags.text("session").map(str::to_string))
                .ok_or_else(|| ArgError::new("session handoff 需要 <sessionId>"))?;
            let target = args
                .flags
                .text("to")
                .or_else(|| rest.get(1).map(String::as_str))
                .ok_or_else(|| ArgError::new("session handoff 需要 --to <targetSession>"))?;
            Call::with_control(args, "session", "session.handoff")?
                .insert("session", Value::String(session))
                .insert("to", Value::String(target.to_string()))
                .insert("target", Value::String(target.to_string()))
                .duration_flag(args, "lease", "leaseMs", 0)?
                .send_with(args, |body| body.to_string())
        }
        other => Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge session 没有子命令 \"{other}\""),
        )),
    }
}

fn session_text(body: &Value) -> String {
    body.get("result")
        .and_then(|result| result.get("sessionId").or_else(|| result.get("session")))
        .and_then(Value::as_str)
        .map(|id| format!("session {id} 已创建"))
        .unwrap_or_else(|| "ok".to_string())
}

fn tab(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = sub_of(args) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", TAB_USAGE));
    };
    // 与 Node 一致：没有显式会话时，若 daemon 里也没有会话 → E_NO_SESSION；
    // 有唯一会话则交给 daemon 默认解析（Node tab list 同样依赖这条默认）。
    let has_session = args
        .flags
        .text("session")
        .or_else(|| args.flags.text("session-id"))
        .is_some();
    if !has_session {
        let message = "没有匹配的会话；先 bridge session start（或 bridge open <url>）";
        match crate::rpc::call("session.list", &serde_json::json!({}), args.timeout_ms()?) {
            Ok(body) => {
                let count = body
                    .pointer("/result/sessions")
                    .and_then(Value::as_array)
                    .map(|items| items.len())
                    .unwrap_or(0);
                if count == 0 {
                    if args.json {
                        output::emit_daemon_failure(
                            "tab",
                            &serde_json::json!({"ok": false, "error": {"code": "E_NO_SESSION", "message": message}}),
                        );
                    } else {
                        eprintln!("错误 E_NO_SESSION: {message}");
                    }
                    return Ok(1);
                }
            }
            Err(error) => {
                if args.json {
                    output::emit_client_failure("tab", &error);
                } else {
                    eprintln!("错误 E_DAEMON: {error}");
                }
                return Ok(1);
            }
        }
    }
    let rest = args.command_args();
    let positional = |index: usize| rest.get(index).map(String::as_str);
    let tab_id = || -> Result<i64, ArgError> {
        let raw = positional(1)
            .map(str::to_string)
            .or_else(|| args.flags.text("tab").map(str::to_string))
            .ok_or_else(|| ArgError::new("tab 需要 <tabId>"))?;
        raw.parse::<i64>()
            .map_err(|_| ArgError::new(format!("<tabId> 需要整数，收到 \"{raw}\"")))
    };
    match sub {
        "list" => {
            let scope = args
                .flags
                .text("scope")
                .map(str::to_string)
                .unwrap_or_else(|| "agent".to_string());
            let mut call = Call::with_control(args, "tab", "tab.list")?
                .insert("scope", Value::String(scope))
                .text_flag(args, "browser", "browser")
                .subcommand("list");
            call = call;
            call.send_with(args, |body| body.to_string())
        }
        "new" => {
            let mut call = Call::with_control(args, "tab", "tab.new")?
                .bool_flag(args, "focus", "focus")
                .bool_flag(args, "window", "newWindow")
                .bool_flag(args, "read-only", "readOnly")
                .bool_flag(args, "keep-open", "keepOpen")
                .text_flag(args, "group", "group")
                .text_flag(args, "alias", "alias")
                .text_flag(args, "allow-origins", "allowedOrigins");
            if let Some(url) = positional(1) {
                call = call.insert("url", Value::String(url.to_string()));
            }
            call.send_with(args, |body| body.to_string())
        }
        "close" | "select" | "move" | "borrow" | "return" => {
            let id = tab_id()?;
            let method: &'static str = match sub {
                "close" => "tab.close",
                "select" => "tab.select",
                "move" => "tab.move",
                "borrow" => "tab.borrow",
                _ => "tab.return",
            };
            let mut call =
                Call::with_control(args, "tab", method)?.insert("tabId", Value::from(id));
            match sub {
                "move" => {
                    let raw = args
                        .flags
                        .text("to-window")
                        .ok_or_else(|| ArgError::new("tab move 需要 --to-window <windowId>"))?;
                    let window = raw.trim().parse::<i64>().map_err(|_| {
                        ArgError::new(format!("--to-window 需要整数，收到 \"{raw}\""))
                    })?;
                    call = call.insert("windowId", Value::from(window));
                }
                "borrow" => {
                    call = call.duration_flag(
                        args,
                        "confirmation-timeout",
                        "confirmationTimeoutMs",
                        60_000,
                    )?;
                }
                _ => {}
            }
            call.send_with(args, |body| body.to_string())
        }
        "cleanup" => {
            let dry_run = args.flags.enabled("dry-run") || !args.flags.enabled("yes");
            let call = Call::with_control(args, "tab", "tab.cleanup")?
                .duration_flag(args, "idle-ms", "idleMs", 600_000)?
                .insert("dryRun", Value::Bool(dry_run));
            call.send_with(args, |body| body.to_string())
        }
        "alias" => {
            let alias = positional(2)
                .or_else(|| args.flags.text("alias"))
                .ok_or_else(|| ArgError::new("tab alias 需要 <alias>"))?;
            let clear = args.flags.enabled("clear");
            let mut call = Call::with_control(args, "tab", "tab.alias")?
                .insert(
                    "action",
                    Value::String(if clear { "clear" } else { "set" }.to_string()),
                )
                .insert("alias", Value::String(alias.to_string()));
            if !clear {
                call = call.insert("tabId", Value::from(tab_id()?));
            }
            call.send_with(args, |body| body.to_string())
        }
        "aliases" => {
            let call = Call::with_control(args, "tab", "tab.alias")?
                .insert("action", Value::String("list".to_string()))
                .subcommand("aliases");
            call.send_with(args, |body| body.to_string())
        }
        "policy" => {
            let call = Call::with_control(args, "tab", "tab.policy")?
                .insert("tabId", Value::from(tab_id()?))
                .bool_flag(args, "read-only", "readOnly")
                .bool_flag(args, "keep-open", "keepOpen")
                .bool_flag(args, "clear", "clear")
                .text_flag(args, "allow-origins", "allowedOrigins");
            call.send_with(args, |body| body.to_string())
        }
        other => Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge tab 没有子命令 \"{other}\""),
        )),
    }
}

fn window(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = sub_of(args) else {
        return Err(ArgError::new(
            "用法：bridge window list|focus <windowId>|ensure|resize --width <n> --height <n>",
        ));
    };
    let method: &'static str = match sub {
        "list" => "window.list",
        "focus" => "window.focus",
        "resize" => "window.resize",
        "open" | "new" => "window.newAgent",
        _ => "window.ensureAgent",
    };
    let mut call = Call::with_control(args, "window", method)?
        .int_flag(args, "width", "width")?
        .int_flag(args, "height", "height")?
        .int_flag(args, "window-id", "windowId")?
        .bool_flag(args, "focus", "focus");
    if let Some(id) = args.command_args().get(1) {
        match id.parse::<i64>() {
            Ok(number) => call = call.insert("windowId", Value::from(number)),
            Err(_) => call = call.insert("windowId", Value::String(id.clone())),
        }
    }
    call.send_with(args, |body| body.to_string())
}

/// 紧凑观察（`open --compact`）：去掉多帧别名/原始帧，文本按 4KiB 软限截断（换行优先），
/// 最多 6KiB；`--full` 保留完整观察。用于对齐外部 0.7.x 的默认 compact 体积。
pub(crate) fn compact_observation(value: &Value) -> Value {
    fn cap_text(text: &str) -> (String, bool) {
        const SOFT: usize = 4096;
        const HARD: usize = 6144;
        if text.len() <= SOFT {
            return (text.to_string(), false);
        }
        let mut end = SOFT;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let soft = &text[..end];
        let cut = soft.rfind('\n').map(|index| index + 1).unwrap_or(end);
        let cut = cut.min(HARD).min(text.len());
        let mut out = text[..cut].to_string();
        out.push_str("\n…（观察已压缩；--full 查看完整内容）");
        (out, true)
    }
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut compact = object.clone();
    for key in [
        "aliases",
        "frames",
        "vomFrameRelations",
        "vomFrameRelationsText",
    ] {
        compact.remove(key);
    }
    let mut truncated = false;
    for key in ["text", "observation"] {
        if let Some(text) = compact.get(key).and_then(Value::as_str) {
            let (capped, cut) = cap_text(text);
            if cut {
                compact.insert(key.to_string(), Value::String(capped));
                truncated = true;
            }
        }
    }
    if truncated {
        compact.insert("truncated".to_string(), Value::Bool(true));
    }
    Value::Object(compact)
}

/// 完整观察的等价去重（`--full`）：帧文本若已包含在主观察里就不重复带一份，
/// 别名表去掉与 frames 重复的 url；帧定位、别名映射和完整文本都保留。
fn full_observation(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mut full = object.clone();
    let main = full
        .get("observation")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(frames) = full.get_mut("frames").and_then(Value::as_array_mut) {
        for frame in frames.iter_mut() {
            let Some(map) = frame.as_object_mut() else {
                continue;
            };
            let folded = map
                .get("observation")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty() && main.contains(text));
            if folded {
                map.remove("observation");
            }
        }
    }
    if let Some(aliases) = full.get_mut("aliases").and_then(Value::as_array_mut) {
        for alias in aliases.iter_mut() {
            if let Some(map) = alias.as_object_mut() {
                map.remove("url");
            }
        }
    }
    Value::Object(full)
}

fn open(args: &Args) -> Result<i32, ArgError> {
    // 对齐 Node `bridge open` 别名：session.start → navigate → observe（可选 URL）。
    let timeout = args.timeout_ms()?;
    let mut start = serde_json::Map::new();
    if args.flags.enabled("focus") {
        start.insert("focus".to_string(), Value::Bool(true));
    }
    if args.flags.enabled("incognito") {
        start.insert("incognito".to_string(), Value::Bool(true));
    }
    for (flag, key) in [("browser", "browser"), ("scope", "scope")] {
        if let Some(value) = args.flags.text(flag) {
            start.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    if !start.contains_key("scope") {
        if let Some(scope) = env_session_scope() {
            start.insert("scope".to_string(), Value::String(scope));
        }
    }
    for (flag, key) in [("width", "width"), ("height", "height")] {
        if let Some(value) = args.flags.text(flag) {
            let parsed = value
                .trim()
                .parse::<i64>()
                .map_err(|_| ArgError::new(format!("--{flag} 需要整数，收到 \"{value}\"")))?;
            start.insert(key.to_string(), Value::from(parsed));
        }
    }
    let started = match crate::rpc::call("session.start", &Value::Object(start), timeout) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("open", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if started.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("open", &started);
        } else {
            output::print_daemon_failure(&started);
        }
        return Ok(1);
    }
    let session_id = started
        .pointer("/result/sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut url_text = String::new();
    let mut title = Value::Null;
    let mut observation = Value::Null;
    if let Some(url) = args.command_args().first() {
        url_text = url.clone();
        let mut nav = serde_json::Map::new();
        nav.insert("session".to_string(), Value::String(session_id.clone()));
        nav.insert("url".to_string(), Value::String(url.clone()));
        let navigated = match crate::rpc::call("navigate", &Value::Object(nav), timeout.max(60_000))
        {
            Ok(body) => body,
            Err(error) => {
                if args.json {
                    output::emit_client_failure("open", &error);
                } else {
                    eprintln!("错误 E_DAEMON: {error}");
                }
                return Ok(1);
            }
        };
        if navigated.get("ok").and_then(Value::as_bool) != Some(true) {
            if args.json {
                output::emit_daemon_failure("open", &navigated);
            } else {
                output::print_daemon_failure(&navigated);
            }
            return Ok(1);
        }
        title = navigated
            .pointer("/result/title")
            .cloned()
            .unwrap_or(Value::Null);
        let mut obs = serde_json::Map::new();
        obs.insert("session".to_string(), Value::String(session_id.clone()));
        if let Some(max_tokens) = args.flags.text("max-tokens") {
            if let Ok(parsed) = max_tokens.trim().parse::<i64>() {
                obs.insert("maxTokens".to_string(), Value::from(parsed));
            }
        }
        match crate::rpc::call("observe", &Value::Object(obs), timeout.max(30_000)) {
            Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                observation = body.get("result").cloned().unwrap_or(Value::Null);
            }
            Ok(body) => {
                if args.json {
                    output::emit_daemon_failure("open", &body);
                } else {
                    output::print_daemon_failure(&body);
                }
                return Ok(1);
            }
            Err(error) => {
                if args.json {
                    output::emit_client_failure("open", &error);
                } else {
                    eprintln!("错误 E_DAEMON: {error}");
                }
                return Ok(1);
            }
        }
    }
    // 默认紧凑（对齐外部 0.7.x 的默认观察预算）；`--full` 才返回完整观察。
    if !args.flags.enabled("full") {
        observation = compact_observation(&observation);
    } else {
        observation = full_observation(&observation);
    }
    let body = serde_json::json!({
        "ok": true,
        "result": {
            "sessionId": session_id,
            "url": if url_text.is_empty() { Value::Null } else { Value::String(url_text.clone()) },
            "title": title,
            "observation": observation,
        }
    });
    if args.json {
        output::emit_page_success("open", &body);
    } else if !args.quiet {
        if url_text.is_empty() {
            println!("已打开会话 {session_id}");
        } else {
            println!("已打开会话 {session_id}：{url_text}");
        }
    }
    Ok(0)
}

fn close(args: &Args) -> Result<i32, ArgError> {
    // 对齐 Node/close：无参时收尾唯一活动会话；0 个会话 no-op；多会话明确报错。
    let explicit = args
        .command_args()
        .first()
        .map(String::as_str)
        .or_else(|| args.flags.text("session"));
    if let Some(session) = explicit {
        return Call::with_control(args, "close", "session.stop")?
            .insert("session", Value::String(session.to_string()))
            .send_with(args, |_| "ok".to_string());
    }
    if args.flags.enabled("all") {
        return Call::with_control(args, "close", "session.stop_all")?
            .send_with(args, |_| "ok".to_string());
    }
    if args.flags.text("session-scope").is_some() {
        return Call::with_control(args, "close", "session.stop")?
            .send_with(args, |_| "ok".to_string());
    }
    let timeout = args.timeout_ms()?;
    let listed = match crate::rpc::call("session.list", &serde_json::json!({}), timeout) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("close", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if listed.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("close", &listed);
        } else {
            output::print_daemon_failure(&listed);
        }
        return Ok(1);
    }
    let sessions = listed
        .pointer("/result/sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if sessions.is_empty() {
        if args.json {
            output::emit_page_success(
                "close",
                &serde_json::json!({"ok": true, "result": {"ok": true, "stopped": 0, "sessions": 0}}),
            );
        } else if !args.quiet {
            println!("没有活动会话");
        }
        return Ok(0);
    }
    if sessions.len() == 1 {
        let session = sessions[0]
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        return Call::with_control(args, "close", "session.stop")?
            .insert("session", Value::String(session))
            .send_with(args, |_| "ok".to_string());
    }
    let body = serde_json::json!({
        "ok": false,
        "error": {
            "code": "E_ARG_MISSING",
            "message": format!("有 {} 个活动会话；用 bridge close <sessionId> 或 --all 收尾", sessions.len()),
            "hint": "先 bridge session list 选择会话，或 --all 全部收尾。",
        }
    });
    if args.json {
        output::emit_daemon_failure("close", &body);
    } else {
        output::print_daemon_failure(&body);
    }
    Ok(1)
}

fn sync(args: &Args) -> Result<i32, ArgError> {
    // 观察检索/分段读取/落盘：复用 observe 的 --find/--start-line/--line-count/--save-full；
    // 与外部 0.7.x 的 `sync --find/--start-line/--save-full` 对齐。
    if args.flags.text("find").is_some()
        || args.flags.text("start-line").is_some()
        || args.flags.text("save-full").is_some()
        || args.flags.enabled("full")
    {
        return crate::commands::inspect::observe(args, false);
    }
    let session = args.flags.text("session").map(str::to_string);
    Call::with_control(args, "sync", "cooperate.sync")?
        .bool_flag(args, "no-focus", "noFocus")
        .send_with_mut(args, move |body| {
            // 外部 0.7.x：target 策略同文档默认 `@vom-diff 1` 增量；首次/换文档/--full 输出完整。
            let mut applied = false;
            if let Some(result) = body.get_mut("result") {
                let policy = result
                    .get("control_policy")
                    .and_then(Value::as_str)
                    .unwrap_or("target")
                    .to_string();
                applied = crate::vom_diff::apply(result, session.as_deref(), &policy, false, false);
            }
            // 与外部 0.7.x 对齐：sync 默认 compact（4KiB 软限 / 6KiB 硬限）；--full 走 observe 保留全文；diff 不再二次压缩。
            if !applied {
                if let Some(result) = body.get_mut("result") {
                    if let Some(observation) = result.get_mut("observation") {
                        if let Some(text) = observation.get("text").and_then(Value::as_str) {
                            let capped = compact_observation(&serde_json::json!({ "text": text }));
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
        })
}

fn browsers(args: &Args) -> Result<i32, ArgError> {
    Call::with_control(args, "browsers", "browsers")?.send_with(args, |body| {
        let browsers = body
            .get("result")
            .and_then(|value| value.get("browsers"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if browsers.is_empty() {
            return "没有已连接的浏览器；请在 Edge/Chrome 里加载并启用 browser-bridge 扩展"
                .to_string();
        }
        let show_label = browsers.iter().any(|item| {
            item.get("label")
                .and_then(Value::as_str)
                .is_some_and(|label| !label.is_empty())
        });
        let text = |item: &Value, key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let mut rows: Vec<Vec<String>> = Vec::new();
        for item in &browsers {
            let connected = item
                .get("connectedAt")
                .and_then(Value::as_i64)
                .map(crate::format::format_time)
                .unwrap_or_default();
            let mut row = vec![text(item, "instanceId")];
            if show_label {
                row.push(text(item, "label"));
            }
            row.push(text(item, "browser"));
            row.push(text(item, "browserVersion"));
            row.push(text(item, "extVersion"));
            row.push(connected);
            rows.push(row);
        }
        if show_label {
            crate::format::render_table(
                &[
                    "instance",
                    "label",
                    "browser",
                    "version",
                    "ext",
                    "connected",
                ],
                &rows,
            )
        } else {
            crate::format::render_table(
                &["instance", "browser", "version", "ext", "connected"],
                &rows,
            )
        }
    })
}

fn cancel(args: &Args) -> Result<i32, ArgError> {
    // 通用取消入口（Node `cmdCancel`）：--rpc-id / --request-id / --operation-id
    // 走 daemon 的 `cancel` RPC；未知 id 回 cancelled:false（不报错）。
    let mut generic = serde_json::Map::new();
    if let Some(value) = args.flags.text("rpc-id") {
        generic.insert("rpc_id".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("request-id") {
        generic.insert("request_id".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("operation-id") {
        generic.insert("operation_id".to_string(), Value::String(value.to_string()));
    }
    if !generic.is_empty() {
        let timeout = args.timeout_ms()?;
        match crate::rpc::call("cancel", &Value::Object(generic), timeout) {
            Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                if args.json {
                    crate::output::emit_page_success("cancel", &body);
                } else if !args.quiet {
                    let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
                    let id = result
                        .get("id")
                        .or_else(|| result.get("rpc_id"))
                        .or_else(|| result.get("request_id"))
                        .or_else(|| result.get("operation_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("(unknown)");
                    if result.get("cancelled").and_then(Value::as_bool) == Some(true) {
                        println!(
                            "{}：{id}",
                            if result.get("forwarded").and_then(Value::as_bool) == Some(true) {
                                "已转发取消"
                            } else {
                                "已取消"
                            }
                        );
                    } else {
                        let reason = result
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(|value| format!("（{value}）"))
                            .unwrap_or_default();
                        println!("没有进行中的命令可取消：{id}{reason}");
                    }
                }
                return Ok(0);
            }
            Ok(body) => {
                if args.json {
                    crate::output::emit_daemon_failure("cancel", &body);
                } else {
                    crate::output::print_daemon_failure(&body);
                }
                return Ok(1);
            }
            Err(error) => {
                if args.json {
                    crate::output::emit_client_failure("cancel", &error);
                } else {
                    crate::output::print_text_error(error.code(), &error.to_string());
                }
                return Ok(1);
            }
        }
    }
    let command_id = args
        .flags
        .text("id")
        .or_else(|| args.flags.text("command-id"))
        .or_else(|| args.command_args().first().map(String::as_str))
        .ok_or_else(|| ArgError::new("缺少参数 <commandId>"))?;
    Call::with_control(args, "cancel", "command.cancel")?
        .insert("id", Value::String(command_id.to_string()))
        .send_with(args, |_| "ok".to_string())
}

fn pair(args: &Args) -> Result<i32, ArgError> {
    let sub = sub_of(args).unwrap_or("list");
    let method: &'static str = match sub {
        "create" => "pair.create",
        "redeem" => "pair.redeem",
        "revoke" => "pair.revoke",
        "renew" => "pair.renew",
        _ => "pair.list",
    };
    Call::with_control(args, "pair", method)?
        .text_flag(args, "code", "code")
        .text_flag(args, "label", "label")
        .text_flag(args, "ttl", "ttl")
        .send_with(args, |body| body.to_string())
}

fn cooperate(args: &Args) -> Result<i32, ArgError> {
    if sub_of(args).is_none() {
        return Err(ArgError::new(
            "用法：bridge cooperate sync [--policy auto|strict] [--probe-hover] | cooperate wait",
        ));
    }
    let sub = sub_of(args).unwrap_or("sync");
    // `cooperate/settle.rs`：只对**只读 sync** 的瞬时拒绝做退避重试。
    if matches!(sub, "sync") {
        return cooperate_sync_with_settle(args);
    }
    let method: &'static str = match sub {
        "hold" => "cooperate.hold",
        "handback" => "cooperate.handback",
        "wait" => "cooperate.wait",
        "await" => "operation.await",
        "cancel" => "operation.cancel",
        _ => "cooperate.sync",
    };
    let mut call = Call::with_control(args, "cooperate", method)?
        .text_flag(args, "session", "session")
        .text_flag(args, "reason", "reason")
        .int_flag(args, "max-tokens", "maxTokens")?
        .int_flag(args, "timeout-ms", "timeoutMs")?
        .bool_flag(args, "auto", "auto");
    if sub == "hold" {
        let release = args.flags.enabled("release")
            || args
                .flags
                .text("release")
                .is_some_and(|value| value != "false");
        call = call.insert("held", Value::Bool(!release));
    }
    if args.flags.text("timeout-ms").is_none() {
        if let Some(raw) = args.flags.text("timeout") {
            if let Some(ms) = crate::args::parse_duration_ms(raw).ok().flatten() {
                call = call.insert("timeoutMs", Value::from(ms));
            }
        }
    }
    if let Some(id) = args.command_args().get(1) {
        call = call.insert("operationId", Value::String(id.clone()));
    }
    call.send_with(args, |body| body.to_string())
}

/// `cooperate sync` 的 settle 重试：只有"上一次操作未 settle / 只读同步被拒"才重试。
fn cooperate_sync_with_settle(args: &Args) -> Result<i32, ArgError> {
    const PAUSES_MS: [u64; 4] = [0, 500, 1_500, 3_000];
    let mut params = serde_json::Map::new();
    crate::commands::common::push_control(args, &mut params);
    if let Some(policy) = args.flags.text("policy") {
        params.insert("policy".to_string(), Value::String(policy.to_string()));
    }
    if args.flags.enabled("probe-hover") {
        params.insert("probeHover".to_string(), Value::Bool(true));
    }
    if let Some(text) = args.flags.text("match-text") {
        params.insert("matchText".to_string(), Value::String(text.to_string()));
    }
    if let Some(raw) = args.flags.text("context-lines") {
        if let Ok(lines) = raw.trim().parse::<i64>() {
            params.insert("contextLines".to_string(), Value::from(lines));
        }
    }
    let timeout_ms = args.timeout_ms()?;
    let mut last_body: Option<Value> = None;
    for (attempt, pause) in PAUSES_MS.iter().enumerate() {
        if *pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(*pause));
        }
        match crate::rpc::call("cooperate.sync", &Value::Object(params.clone()), timeout_ms) {
            Ok(body) => {
                if body.get("ok").and_then(Value::as_bool) == Some(true)
                    || !transient_sync_error(&body)
                {
                    return render_cooperate_sync(args, &body);
                }
                let _ = attempt;
                last_body = Some(body);
            }
            Err(error) => {
                if args.json {
                    output::emit_client_failure("cooperate", &error);
                } else {
                    eprintln!("错误 E_DAEMON: {error}");
                }
                return Ok(1);
            }
        }
    }
    render_cooperate_sync(
        args,
        &last_body.unwrap_or_else(|| serde_json::json!({"ok": false})),
    )
}

fn render_cooperate_sync(args: &Args, body: &Value) -> Result<i32, ArgError> {
    if body.get("ok").and_then(Value::as_bool) == Some(true) {
        if args.json {
            output::emit_page_success("cooperate", body);
        } else if !args.quiet {
            let result = body.get("result").cloned().unwrap_or(Value::Null);
            if let Some(text) = result.pointer("/observation/text").and_then(Value::as_str) {
                println!("{text}");
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result).unwrap_or_default()
                );
            }
        }
        return Ok(0);
    }
    if args.json {
        output::emit_daemon_failure("cooperate", body);
    } else {
        output::print_daemon_failure(body);
    }
    Ok(1)
}

/// 与 settle 对齐的可重试错误：只读同步被"上一次操作未 settle"或"文档变化"拒绝。
fn transient_sync_error(body: &Value) -> bool {
    let error = body.get("error");
    let reason = error
        .and_then(|value| value.get("data"))
        .and_then(|value| value.get("reason"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = error
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("");
    matches!(
        reason,
        "cooperation_sync_required" | "operation_settling" | "document_changed"
    ) || message.contains("Previous operation is still settling")
        || message.contains("Document changed during observation")
}

fn agent(args: &Args) -> Result<i32, ArgError> {
    let sub = sub_of(args).unwrap_or("brief");
    if sub != "brief" {
        return Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge agent 没有子命令 \"{sub}\""),
        ));
    }
    if args.flags.text("session").is_none() {
        return Err(ArgError::new("agent brief 需要 --session <id>"));
    }
    // Node: agent brief = observe + dialog.status 的编排；先 observe，再按页面事实给出下一步。
    let session = args
        .flags
        .text("session")
        .map(str::to_string)
        .unwrap_or_default();
    let call = Call::with_control(args, "agent", "observe")?
        .insert("maxTokens", json!(1200))
        .insert("probeHover", Value::Bool(false));
    call.send_with_mut(args, |body| {
        let observation = body.get("result").cloned().unwrap_or_else(|| json!({}));
        let url = observation
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = observation
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let text = observation
            .get("observation")
            .or_else(|| observation.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let refs = observation.get("refs").and_then(Value::as_u64).unwrap_or(0);
        let truncated = observation
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut next = vec![
            json!("click @eN"),
            json!("fill @eN --value <text>"),
            json!("observe"),
        ];
        if truncated {
            next.push(json!("observe --cursor <cursor>"));
        }
        let brief = json!({
            "session": session,
            "page": {"url": url, "title": title},
            "observation": {
                "text": text,
                "refs": refs,
                "truncated": truncated,
                "cursor": observation.get("cursor").cloned().unwrap_or(Value::Null),
                "generation": observation.get("generation").cloned().unwrap_or(Value::Null),
            },
            "dialog": null,
            "next": next,
            "hint": "使用 @eN ref 操作；导航后旧 ref 失效，重新 observe。",
        });
        if let Some(object) = body.as_object_mut() {
            object.insert("result".to_string(), brief.clone());
        }
        format!(
            "agent brief · {}\n  url   {}\n  refs  {}{}\n\n{}\n\n下一步：{}",
            if title.is_empty() {
                "(无标题)"
            } else {
                &title
            },
            url,
            refs,
            if truncated {
                "（观察已截断）"
            } else {
                ""
            },
            text,
            brief
                .get("next")
                .and_then(Value::as_array)
                .map(|items| items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" / "))
                .unwrap_or_default()
        )
    })
}

#[cfg(test)]
mod tests;
