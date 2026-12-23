//! `state_ops` 命令组：运维/环境/本地状态类命令。
//!
//! 认领：doctor / settings / audit / ledger / logs / daemon / version / schema / exec / ui /
//! install-skill / mcp-install / update / mcp / webmcp / diagnose
//!
//! 行为对齐策略：
//! - **RPC 类**（settings / ledger / ui / webmcp / diagnose）→ 走 daemon，错误信封与 Node 一致；
//! - **本地类**（version / schema / logs / audit / doctor / daemon）→ 直接读本地文件，不连 daemon；
//! - **重本地操作**（install-skill / mcp-install / update / mcp / exec）→ 明确报
//!    `E_UNSUPPORTED_CAPABILITY` 并说明"Rust CLI 尚未实现"，**不假装成功**（后续切片补齐）。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

mod doctor;
mod exec_cmd;
mod install_skill;
mod mcp_install;
mod recipe_cmd;
mod update_cmd;
mod update_install;
pub mod update_state;

/// Node `cli/main.mjs` 里 `daemon` 子命令的用法文案。
const DAEMON_USAGE: &str = "用法：bridge daemon start|stop|restart|status|log|pair|devices|revoke|rotate|trust-local on|off|ledger|transfer|queue|doctor|batch|lease [--tail]";

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "version" => version(args),
        "schema" => schema(args),
        "logs" => logs(args),
        "audit" => audit(args),
        "doctor" => doctor(args),
        "daemon" => daemon(args),
        "settings" => settings(args),
        "ledger" => ledger(args),
        "ui" => ui(args),
        "webmcp" => webmcp(args),
        "diagnose" => diagnose(args),
        "mcp" => mcp_passthrough(),
        "recipe" => recipe_cmd::run(args),
        "install-skill" => install_skill::run(args),
        "exec" => exec_cmd::run(args),
        "mcp-install" => mcp_install::run(args),
        "update" => update_cmd::run(args),
        _ => return None,
    })
}

fn home() -> std::path::PathBuf {
    bb_client::discovery::resolve_home()
}

fn version(args: &Args) -> Result<i32, ArgError> {
    let version = env!("CARGO_PKG_VERSION");
    if args.json {
        output::emit_page_success(
            "version",
            &json!({"ok": true, "result": {"version": version}}),
        );
    } else if !args.quiet {
        println!("bridge-rs {version}");
    }
    Ok(0)
}

/// 协议契约文件的位置：优先 `<exe>/../../protocol/`（仓库内 target/release 布局），
/// 其次 `<exe>/protocol/`（安装包布局）。**不内嵌**：86 KB 的 JSON 会让 `--version`
/// 冷启动从 6.8ms 涨到 10ms 量级（实测），违背启动目标。
fn protocol_file(name: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidates = [
        dir.join("..").join("..").join("protocol").join(name),
        dir.join("..").join("..").join("..").join("protocol").join(name),
        dir.join("..").join("..").join("..").join("..").join("protocol").join(name),
        dir.join("protocol").join(name),
    ];
    candidates.into_iter().find(|path| path.exists())
}

/// 单文件发布时协议文件不随 exe 放在磁盘上；`schema` 直接内嵌冻结内容（只在该命令读取，
/// 不影响其他命令的冷启动路径）。
const EMBEDDED_METHODS: &str = include_str!("../../../../../protocol/methods.json");

fn schema(args: &Args) -> Result<i32, ArgError> {
    let raw = match protocol_file("methods.json") {
        Some(path) => std::fs::read_to_string(&path)
            .map_err(|error| ArgError::new(format!("读取 {} 失败：{error}", path.display())))?,
        None => EMBEDDED_METHODS.to_string(),
    };
    let raw = raw.as_str();
    if args.json {
        let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        output::emit_page_success("schema", &json!({"ok": true, "result": parsed}));
    } else {
        println!("{raw}");
    }
    Ok(0)
}

fn logs(args: &Args) -> Result<i32, ArgError> {
    let path = home().join("daemon.log");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let take = args
        .flags
        .text("lines")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(50);
    let tail: Vec<&&str> = lines
        .iter()
        .rev()
        .take(take)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if args.json {
        let joined: Vec<String> = tail.iter().map(|line| (*line).to_string()).collect();
        output::emit_page_success("logs", &json!({"ok": true, "result": {"lines": joined}}));
    } else {
        for line in tail {
            println!("{line}");
        }
    }
    Ok(0)
}

fn audit(args: &Args) -> Result<i32, ArgError> {
    let dir = home().join("audit");
    let mut files: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if name.ends_with(".jsonl") {
                    files.push(name.to_string());
                }
            }
        }
    }
    files.sort();
    if args.json {
        output::emit_page_success("audit", &json!({"ok": true, "result": {"files": files}}));
    } else {
        if files.is_empty() {
            println!("(无审计记录)");
        } else {
            for file in files {
                println!("{file}");
            }
        }
    }
    Ok(0)
}

/// `doctor`：环境自检。daemon 不可用 = 自检不通过（`E_ENV`，退出码 1），与 Node 一致。
fn doctor(args: &Args) -> Result<i32, ArgError> {
    doctor::run(args, &home())
}

fn daemon(args: &Args) -> Result<i32, ArgError> {
    let sub = args
        .command_args()
        .first()
        .map(String::as_str)
        .unwrap_or("");
    match sub {
        // 只实现 stop：daemon 启停里 start/restart 属独立切片（明确报未实现，避免假成功）。
        "stop" => {
            let timeout = args.timeout_ms()?;
            match crate::rpc::call("daemon.stop", &serde_json::json!({}), timeout) {
                Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                    if args.json {
                        output::emit_page_success("daemon", &body);
                    } else if !args.quiet {
                        println!("daemon 已停止");
                    }
                    Ok(0)
                }
                Ok(body) => {
                    if args.json {
                        output::emit_daemon_failure("daemon", &body);
                    } else {
                        output::print_daemon_failure(&body);
                    }
                    Ok(1)
                }
                Err(error) => {
                    if args.json {
                        output::emit_client_failure("daemon", &error);
                    } else {
                        eprintln!("错误 E_DAEMON: {error}");
                    }
                    Ok(1)
                }
            }
        }
        _ => Err(ArgError::new(DAEMON_USAGE)),
    }
}

fn settings(args: &Args) -> Result<i32, ArgError> {
    let is_set = args.command_args().first().map(String::as_str) == Some("set");
    if !is_set {
        return Call::with_control(args, "settings", "settings.get")?
            .send_with(args, |body| body.to_string());
    }
    let mut params = serde_json::Map::new();
    for (flag, key) in [
        ("label", "label"),
        ("allow-help", "allowHelp"),
        ("control-hint", "controlHint"),
        ("page-guard", "pageGuard"),
        ("long-shot", "longShot"),
        ("daemon-url", "daemonUrl"),
        ("daemon-token", "daemonToken"),
    ] {
        if let Some(value) = args.flags.text(flag) {
            params.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    Call::with_control(args, "settings", "settings.set")?
        .insert("settings", Value::Object(params))
        .send_with(args, |body| body.to_string())
}

fn ledger(args: &Args) -> Result<i32, ArgError> {
    let sub = args.command_args().first().map(String::as_str);
    match sub {
        Some("resolve") => {
            let id = args
                .command_args()
                .get(1)
                .cloned()
                .or_else(|| args.flags.text("id").map(str::to_string))
                .ok_or_else(|| ArgError::new("缺少参数 <id>"))?;
            Call::with_control(args, "ledger", "ledger.resolve")?
                .insert("id", Value::String(id))
                .text_flag(args, "outcome", "outcome")
                .send_with(args, |body| body.to_string())
        }
        _ => Call::with_control(args, "ledger", "ledger.status")?
            .send_with(args, |body| body.to_string()),
    }
}

fn ui(args: &Args) -> Result<i32, ArgError> {
    Call::with_control(args, "ui", "ui.open")?
        .text_flag(args, "page", "page")
        .text_flag(args, "query", "query")
        .send_with(args, |body| body.to_string())
}

fn webmcp(args: &Args) -> Result<i32, ArgError> {
    let sub = args
        .command_args()
        .first()
        .map(String::as_str)
        .unwrap_or("list");
    if sub == "call" {
        let name = args
            .flags
            .text("name")
            .or_else(|| args.command_args().get(1).map(String::as_str))
            .ok_or_else(|| ArgError::new("webmcp call 需要 --name <tool>"))?;
        Call::with_control(args, "webmcp", "webmcp.call")?
            .insert("name", Value::String(name.to_string()))
            .send_with(args, |body| body.to_string())
    } else {
        Call::with_control(args, "webmcp", "webmcp.list")?.send_with(args, |body| body.to_string())
    }
}

fn diagnose(args: &Args) -> Result<i32, ArgError> {
    if args.flags.text("session").is_none() {
        return Err(ArgError::new("diagnose 需要 --session <id>"));
    }
    Call::with_control(args, "diagnose", "status")?
        .insert("doctor", Value::Bool(true))
        .send_with(args, |body| body.to_string())
}

/// `bridge mcp`：把 stdio 原样交给 `bb-mcp`（Rust 侧已有的 MCP server 二进制）。
///
/// 为什么不在 bb-cli 里重新实现一遍 MCP：MCP server 已经是独立进程形态（bb-mcp 1038 KB，
/// 内嵌 100 工具契约）。CLI 只负责"找到它、把 stdio 接过去、透传退出码"，
/// 既避免重复实现，也保证 `bridge mcp` 与 `bin/mcp-core.mjs` 行为一致。
fn mcp_passthrough() -> Result<i32, ArgError> {
    let exe = std::env::current_exe()
        .map_err(|error| ArgError::unsupported(format!("无法定位当前可执行文件：{error}")))?;
    let dir = exe
        .parent()
        .ok_or_else(|| ArgError::unsupported("无法定位可执行文件所在目录"))?;
    let name = if cfg!(windows) {
        "bb-mcp.exe"
    } else {
        "bb-mcp"
    };
    let candidates = [
        dir.join(name),
        dir.join("..")
            .join("..")
            .join("target")
            .join("release")
            .join(name),
    ];
    let binary = candidates
        .into_iter()
        .find(|path| path.exists())
        .ok_or_else(|| {
            ArgError::unsupported("找不到 bb-mcp（先 cargo build --release -p bb-mcp）")
        })?;
    let status = std::process::Command::new(&binary)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .map_err(|error| ArgError::unsupported(format!("启动 {binary:?} 失败：{error}")))?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests;
