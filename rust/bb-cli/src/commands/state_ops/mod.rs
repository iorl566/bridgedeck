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

mod batch_cli;
mod daemon_cli;
pub use daemon_cli::render_status_views;
mod diagnostics;
mod doctor;
mod exec_cmd;
mod install_skill;
mod lease_cli;
mod mcp_install;
mod tables;
mod update_cmd;
mod update_install;
pub mod update_state;

/// Node `cli/main.mjs` 里 `daemon` 子命令的用法文案。
const DAEMON_USAGE: &str = "用法：bridge daemon start [--daemon-idle never|<时长>]|stop|restart|status|log|pair|devices|revoke|rotate|trust-local on|off|ledger|transfer|queue|doctor|batch|lease [--tail]";

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "version" => version(args),
        "schema" => schema(args),
        "logs" => logs(args),
        "audit" => audit(args),
        "doctor" => doctor(args),
        "diagnostics" => diagnostics::run(args),
        "daemon" => daemon(args),
        "settings" => settings(args),
        "ledger" => ledger(args),
        "ui" => ui(args),
        "webmcp" => webmcp(args),
        "diagnose" => diagnose(args),
        "mcp" => mcp_passthrough(),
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
        println!("{}", json!({"ok": true, "result": {"version": version}}));
    } else if !args.quiet {
        println!("{version}");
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
        dir.join("..")
            .join("..")
            .join("..")
            .join("protocol")
            .join(name),
        dir.join("..")
            .join("..")
            .join("..")
            .join("..")
            .join("protocol")
            .join(name),
        dir.join("protocol").join(name),
    ];
    candidates.into_iter().find(|path| path.exists())
}

/// 单文件发布时协议文件不随 exe 放在磁盘上；`schema` 直接内嵌冻结内容（只在该命令读取，
/// 不影响其他命令的冷启动路径）。
const SCHEMA_DATA: &str = include_str!("../../schema-data.json");

fn schema(args: &Args) -> Result<i32, ArgError> {
    let data: Value = serde_json::from_str(SCHEMA_DATA)
        .map_err(|error| ArgError::new(format!("schema-data.json 损坏：{error}")))?;
    if let Some(method) = args.command_args().first() {
        let Some(detail) = data.get("details").and_then(|details| details.get(method)) else {
            return Err(ArgError::with_code(
                "E_BAD_ARG",
                format!("未知方法：{method}（bridge schema 查看全部方法）"),
            ));
        };
        if args.json {
            println!("{}", json!({"ok": true, "result": detail}));
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(detail).unwrap_or_else(|_| "null".to_string())
            );
        }
        return Ok(0);
    }
    let rows = data
        .get("methods")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if args.json {
        output::emit_page_success("schema", &json!({"ok": true, "result": {"methods": rows}}));
    } else {
        for row in rows {
            let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
            let mutating = row
                .get("mutating")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            println!(
                "{}\t{}\t{}\t{}",
                text("method"),
                text("scope"),
                text("effect"),
                if mutating { "mutating" } else { "read" }
            );
        }
    }
    Ok(0)
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", bytes as f64 / 1024.0);
    }
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn logs(args: &Args) -> Result<i32, ArgError> {
    let path = home().join("daemon.log");
    let exists = path.is_file();
    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    // Node `logs --tail [N]`：`--tail` 是布尔标志，紧随其后的数字位置参数是条数；缺省 50。
    let tail_wanted: usize = if args.flags.enabled("tail") {
        args.command_args()
            .first()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(50)
    } else {
        0
    };
    let mut lines: Vec<String> = Vec::new();
    if exists && tail_wanted > 0 {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        lines = text
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        let skip = lines.len().saturating_sub(tail_wanted);
        lines = lines.split_off(skip);
    }
    if args.json {
        output::emit_page_success(
            "logs",
            &json!({
                "ok": true,
                "result": {
                    "path": path.display().to_string(),
                    "exists": exists,
                    "size": size,
                    "lines": lines,
                }
            }),
        );
        return Ok(0);
    }
    if !exists {
        println!("日志文件不存在：{}", path.display());
        return Ok(0);
    }
    if tail_wanted > 0 {
        for line in lines {
            println!("{line}");
        }
    } else {
        println!("日志文件：{}（{}）", path.display(), format_bytes(size));
    }
    Ok(0)
}

fn audit(args: &Args) -> Result<i32, ArgError> {
    let sub = args
        .command_args()
        .first()
        .map(String::as_str)
        .unwrap_or("list");
    if sub != "list" {
        return Err(ArgError::new("用法：bridge audit list|export|prune|clear"));
    }
    let dir = home().join("audit");
    let since: f64 = args
        .flags
        .text("since")
        .and_then(|value| value.trim().parse::<f64>().ok())
        .unwrap_or(0.0);
    let limit = args
        .flags
        .text("limit")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value >= 1)
        .unwrap_or(50);
    let offset = args
        .flags
        .text("offset")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|read| {
            read.flatten()
                .filter_map(|item| {
                    let name = item.file_name().to_string_lossy().into_owned();
                    name.ends_with(".jsonl").then_some(name)
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let mut entries: Vec<Value> = Vec::new();
    for name in names {
        let Ok(raw) = std::fs::read_to_string(dir.join(&name)) else {
            continue;
        };
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(row) = serde_json::from_str::<Value>(line) {
                let ts = row.get("ts").and_then(Value::as_f64).unwrap_or(0.0);
                if ts >= since {
                    entries.push(row);
                }
            }
        }
    }
    entries.sort_by(|left, right| {
        let ts = |row: &Value| row.get("ts").and_then(Value::as_f64).unwrap_or(0.0);
        ts(right)
            .partial_cmp(&ts(left))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total = entries.len();
    let sliced: Vec<Value> = entries.into_iter().skip(offset).take(limit).collect();
    if args.json {
        output::emit_page_success(
            "audit",
            &json!({
                "ok": true,
                "result": {
                    "dir": dir.display().to_string(),
                    "total": total,
                    "offset": offset,
                    "limit": limit,
                    "entries": sliced,
                }
            }),
        );
        return Ok(0);
    }
    if sliced.is_empty() {
        println!("没有审计记录（目录 {}）", dir.display());
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = sliced
        .iter()
        .map(|row| {
            let ts = row.get("ts").and_then(Value::as_f64).unwrap_or(0.0) as i64;
            let ok = row.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let failure = row
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("fail")
                .to_string();
            vec![
                crate::format::format_time(ts),
                row.get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                if ok { "ok".to_string() } else { failure },
                row.get("durationMs")
                    .and_then(Value::as_f64)
                    .map(|value| (value as i64).to_string())
                    .unwrap_or_default(),
                row.get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                crate::format::truncate_text(
                    row.get("url").and_then(Value::as_str).unwrap_or(""),
                    44,
                ),
            ]
        })
        .collect();
    println!(
        "{}",
        crate::format::render_table(&["time", "method", "ok", "ms", "session", "url"], &rows)
    );
    println!();
    println!("共 {total} 条（offset {offset}，显示 {} 条）", rows.len());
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
        "ledger" => daemon_cli::ledger(args),
        "transfer" => daemon_cli::transfer(args),
        "queue" => daemon_cli::queue(args),
        "doctor" => daemon_cli::doctor(args),
        "batch" => batch_cli::run(args),
        "lease" => lease_cli::run(args),
        "status" => daemon_status(args),
        "start" => daemon_start(args, false),
        "restart" => daemon_start(args, true),
        "stop" => Call::new(args, "daemon", "daemon.stop")?
            .subcommand("stop")
            .send_with(args, |body| {
                body.pointer("/result/message")
                    .and_then(Value::as_str)
                    .unwrap_or("daemon 已停止")
                    .to_string()
            }),
        "log" => logs(args),
        "pair" => Call::new(args, "daemon", "local.pair")?
            .insert(
                "replace",
                Value::String(
                    args.flags
                        .text("replace")
                        .unwrap_or("")
                        .to_string(),
                ),
            )
            .subcommand("pair")
            .send_with(args, |body| {
                let result = body.get("result").cloned().unwrap_or(Value::Null);
                let link = result.get("link").and_then(Value::as_str).unwrap_or("");
                let mut lines = vec![format!("本机配对链接：{link}")];
                if let Some(code) = result.get("code").and_then(Value::as_str) {
                    if !code.is_empty() {
                        lines.push(format!("6 位配对码：{code}（扩展“连接设置”里填写）"));
                    }
                }
                lines.push("（5 分钟内有效，粘贴到扩展“连接设置 → 配对链接”）".to_string());
                lines.join("\n")
            }),
        "trust-local" => {
            let value = args
                .command_args()
                .get(1)
                .map(|text| text.to_lowercase())
                .unwrap_or_default();
            if value != "on" && value != "off" {
                return Err(ArgError::new("用法：bridge daemon trust-local on|off"));
            }
            let off = value == "off";
            Call::new(args, "daemon", "local.trust")?
                .insert("strict", Value::Bool(off))
                .subcommand("trust-local")
                .send_with(args, move |_| {
                    if off {
                        "本机严格模式已开启：未配对连接会被拒绝".to_string()
                    } else {
                        "本机未配对连接已允许".to_string()
                    }
                })
        }
        "rotate" => Call::new(args, "daemon", "pair.rotate")?
            .subcommand("rotate")
            .send_with(args, |body| {
                let result = body.get("result").cloned().unwrap_or(Value::Null);
                let link = result.get("link").and_then(Value::as_str).unwrap_or("");
                format!(
                    "本机 rotation 已开始（pending，10 分钟内 commit）：\n新配对链接：{link}\n（commit 前旧 token 仍有效；在扩展“连接设置 → 配对链接”粘贴，扩展会自动 auth-commit）"
                )
            }),
        "devices" => Call::new(args, "daemon", "pair.list")?
            .subcommand("devices")
            .send_with(args, |body| {
                let result = body.get("result").cloned().unwrap_or(Value::Null);
                let devices = result
                    .get("devices")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let known = result
                    .get("knownDevices")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let pairings = result
                    .get("pairings")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut lines = vec![format!("已连接远程浏览器：{}", devices.len())];
                for device in &devices {
                    lines.push(format!(
                        "  {}  {} v{}",
                        device.get("instanceId").and_then(Value::as_str).unwrap_or(""),
                        device.get("browser").and_then(Value::as_str).unwrap_or(""),
                        device.get("browserVersion").and_then(Value::as_str).unwrap_or("?")
                    ));
                }
                lines.push(format!("已记住远程设备：{}", known.len()));
                for device in &known {
                    lines.push(format!(
                        "  {}  {}  [{}]  {}",
                        device.get("deviceId").and_then(Value::as_str).unwrap_or(""),
                        device.get("label").and_then(Value::as_str).unwrap_or("-"),
                        device.get("scope").and_then(Value::as_str).unwrap_or("control"),
                        device.get("browser").and_then(Value::as_str).unwrap_or("")
                    ));
                }
                lines.push(format!("未使用配对码：{}", pairings.len()));
                lines.join("\n")
            }),
        "revoke" => {
            let all = args.flags.enabled("all");
            let code = args
                .command_args()
                .get(1)
                .cloned()
                .unwrap_or_default();
            if !all && code.is_empty() {
                return Err(ArgError::new("用法：bridge daemon revoke <code> | --all"));
            }
            if all {
                let timeout = args.timeout_ms()?;
                let list = crate::rpc::call("pair.list", &json!({}), timeout)
                    .map_err(|error| ArgError::new(format!("读取配对列表失败：{error}")))?;
                let mut revoked = 0_u64;
                for item in list
                    .pointer("/result/pairings")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let Some(code) = item.get("code").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Ok(reply) = crate::rpc::call(
                        "pair.revoke",
                        &json!({"code": code}),
                        timeout,
                    ) {
                        if reply.get("ok").and_then(Value::as_bool) == Some(true)
                            && reply.pointer("/result/revoked").and_then(Value::as_bool)
                                == Some(true)
                        {
                            revoked += 1;
                        }
                    }
                }
                let body = json!({"ok": true, "result": {"revoked": revoked, "all": true}});
                if args.json {
                    output::emit_subcommand_success("daemon", "revoke", &body);
                } else if !args.quiet {
                    println!("已撤销：{}", body["result"]);
                }
                return Ok(0);
            }
            Call::new(args, "daemon", "pair.revoke")?
                .insert("code", Value::String(code))
                .subcommand("revoke")
                .send_with(args, |body| {
                    format!(
                        "已撤销：{}",
                        body.get("result").cloned().unwrap_or(Value::Null)
                    )
                })
        }
        _ => Err(ArgError::new(DAEMON_USAGE)),
    }
}

fn daemon_status(args: &Args) -> Result<i32, ArgError> {
    let home = home();
    let info = bb_client::discovery::read_daemon_info(&home);
    let health = info
        .ok()
        .and_then(|info| bb_client::http::get_health(info.port, 3_000).ok());
    let Some(health) = health else {
        if args.json {
            output::emit_page_success("daemon", &json!({"ok": true, "result": {"running": false}}));
        } else if !args.quiet {
            println!("daemon 未运行");
        }
        return Ok(0);
    };
    let pid = health.get("pid").and_then(Value::as_u64).unwrap_or(0);
    let port = health.get("port").and_then(Value::as_u64).unwrap_or(0);
    let version = health.get("version").and_then(Value::as_str).unwrap_or("?");
    let uptime = health.get("uptimeMs").and_then(Value::as_i64).unwrap_or(0);
    let browsers = health.get("browsers").and_then(Value::as_u64).unwrap_or(0);
    let sessions = health.get("sessions").and_then(Value::as_u64).unwrap_or(0);
    if args.json {
        output::emit_page_success(
            "daemon",
            &json!({
                "ok": true,
                "result": {
                    "running": true,
                    "pid": pid,
                    "port": port,
                    "version": version,
                    "uptimeMs": uptime,
                    "browsers": browsers,
                    "sessions": sessions,
                }
            }),
        );
    } else if !args.quiet {
        println!(
            "daemon 运行中 (pid {pid}, port {port}, v{version}, uptime {}, browsers {browsers}, sessions {sessions})",
            crate::format::format_uptime(uptime)
        );
    }
    Ok(0)
}

fn daemon_start(args: &Args, restart: bool) -> Result<i32, ArgError> {
    if let Some(raw) = args.flags.text("daemon-idle") {
        let trimmed = raw.trim();
        let valid = matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "never" | "off" | "false" | "no" | "0"
        ) || {
            let mut chars = trimmed.chars().peekable();
            let mut digits = false;
            while chars
                .peek()
                .is_some_and(|ch| ch.is_ascii_digit() || *ch == '.')
            {
                digits = true;
                chars.next();
            }
            digits
                && matches!(
                    chars.collect::<String>().to_ascii_lowercase().as_str(),
                    "" | "ms" | "s" | "m" | "h" | "d"
                )
        };
        if !valid {
            return Err(ArgError::new("--daemon-idle 需要 never 或时长（如 10m）"));
        }
        std::env::set_var("BB_DAEMON_IDLE", trimmed);
    }
    if let Some(mode) = args.flags.text("mode") {
        if !matches!(mode.to_ascii_lowercase().as_str(), "local" | "server") {
            return Err(ArgError::new("--mode 需要 local|server"));
        }
        if mode.eq_ignore_ascii_case("server") {
            return Err(ArgError::unsupported(
                "daemon server 模式（TLS 监听）尚未接入单文件版本",
            ));
        }
    }
    let home = home();
    if args.flags.enabled("foreground") {
        let exe = std::env::current_exe()
            .map_err(|error| ArgError::unsupported(format!("无法定位当前可执行文件：{error}")))?;
        let mut command = std::process::Command::new(exe);
        command.arg("__daemon").arg("--foreground");
        if let Some(port) = args.flags.text("port") {
            command.arg("--port").arg(port);
        }
        command.env("BB_HOME_RS", &home);
        let status = command.status().map_err(|error| {
            ArgError::unsupported(format!("daemon --foreground 启动失败：{error}"))
        })?;
        return Ok(status.code().unwrap_or(1));
    }
    let mut stopped = false;
    if restart {
        if let Ok(reply) = crate::rpc::call("daemon.stop", &json!({}), 5_000) {
            stopped = reply.get("ok").and_then(Value::as_bool) == Some(true);
        }
        // 等旧进程释放 daemon.json。
        for _ in 0..30 {
            if bb_client::discovery::read_daemon_info(&home).is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if let Err(error) = crate::rpc::ensure_daemon(&home) {
        return Err(ArgError::new(format!("启动 daemon 失败：{error}")));
    }
    let info = bb_client::discovery::read_daemon_info(&home)
        .map_err(|error| ArgError::new(format!("读取 daemon.json 失败：{error}")))?;
    let result = if restart {
        json!({"restarted": true, "stopped": stopped, "pid": info.pid, "port": info.port})
    } else {
        json!({"running": true, "pid": info.pid, "port": info.port})
    };
    let subcommand = if restart { "restart" } else { "start" };
    if args.json {
        output::emit_subcommand_success(
            "daemon",
            subcommand,
            &json!({"ok": true, "result": result}),
        );
    } else if !args.quiet {
        if restart {
            println!("daemon 已重启 (pid {}, port {})", info.pid, info.port);
        } else {
            println!("daemon 运行中 (pid {}, port {})", info.pid, info.port);
        }
    }
    Ok(0)
}

/// `--allow-help/--page-guard/--control-hint` 的 on|off 解析（Node `parseOnOff`）。
fn parse_on_off(value: &str, name: &str) -> Result<bool, ArgError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => Ok(true),
        "off" | "false" | "0" | "no" => Ok(false),
        other => Err(ArgError::new(format!(
            "--{name} 需要 on|off，收到 \"{other}\""
        ))),
    }
}

fn format_settings(settings: &Value) -> String {
    let on_off = |value: Option<&Value>| {
        if value.and_then(Value::as_bool) == Some(false) {
            "off"
        } else {
            "on"
        }
    };
    let label = settings
        .get("instanceLabel")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("（未命名）");
    [
        format!("实例名      {label}"),
        format!("借用前确认  {}", on_off(settings.get("borrowConfirm"))),
        format!("人工协助    {}", on_off(settings.get("allowHelp"))),
        format!("页面守卫    {}", on_off(settings.get("pageGuard"))),
        format!(
            "长截图默认  {}",
            settings
                .get("longShotMode")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("auto")
        ),
    ]
    .join("\n")
}

fn settings_rpc(args: &Args, method: &str, params: Value) -> Result<i32, ArgError> {
    let timeout = args.timeout_ms()?;
    match crate::rpc::call(method, &params, timeout) {
        Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
            if args.json {
                output::emit_page_success("settings", &body);
            } else if !args.quiet {
                let settings = body
                    .pointer("/result/settings")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if method == "settings.set" {
                    println!("已保存：{}", format_settings(&settings));
                } else {
                    println!("{}", format_settings(&settings));
                }
            }
            Ok(0)
        }
        Ok(body) => {
            if args.json {
                output::emit_daemon_failure("settings", &body);
            } else {
                output::print_daemon_failure(&body);
            }
            Ok(1)
        }
        Err(error) => {
            if args.json {
                output::emit_client_failure("settings", &error);
            } else {
                output::print_text_error(error.code(), &error.to_string());
            }
            Ok(1)
        }
    }
}

fn settings(args: &Args) -> Result<i32, ArgError> {
    let sub = args.command_args().first().map(String::as_str);
    if sub != Some("set") {
        return settings_rpc(args, "settings.get", json!({}));
    }
    // 人工开关：借用前确认/远程入口只能在扩展设置页改；CLI/Agent 一侧本地拒绝（不触达 daemon）。
    if args.flags.is_set("borrow-confirm")
        || args.flags.is_set("daemon-url")
        || args.flags.is_set("daemon-token")
    {
        let message =
            "该人工开关只能在浏览器扩展的设置页修改，Agent/CLI 一侧不可改（安全策略要求）";
        if args.json {
            output::emit_daemon_failure(
                "settings",
                &json!({
                    "ok": false,
                    "error": {"code": "E_FORBIDDEN", "bbCode": "E_FORBIDDEN", "message": message},
                }),
            );
        } else {
            output::print_text_error("E_FORBIDDEN", message);
        }
        return Ok(1);
    }
    let mut patch = serde_json::Map::new();
    if let Some(value) = args.flags.text("label") {
        patch.insert("instanceLabel".to_string(), json!(value));
    }
    if let Some(value) = args.flags.text("allow-help") {
        patch.insert(
            "allowHelp".to_string(),
            json!(parse_on_off(value, "allow-help")?),
        );
    }
    if let Some(value) = args.flags.text("page-guard") {
        patch.insert(
            "pageGuard".to_string(),
            json!(parse_on_off(value, "page-guard")?),
        );
    }
    if let Some(value) = args.flags.text("control-hint") {
        patch.insert(
            "controlHint".to_string(),
            json!(parse_on_off(value, "control-hint")?),
        );
    }
    if let Some(value) = args.flags.text("daemon-url") {
        patch.insert("daemonUrl".to_string(), json!(value));
    }
    if let Some(value) = args.flags.text("daemon-token") {
        patch.insert("daemonToken".to_string(), json!(value));
    }
    if let Some(value) = args.flags.text("long-shot") {
        if value != "auto" && value != "manual" {
            return Err(ArgError::new("--long-shot 需要 auto|manual"));
        }
        patch.insert("longShotMode".to_string(), json!(value));
    }
    if patch.is_empty() {
        return Err(ArgError::new(
            "settings set 至少给一个：--label/--allow-help/--control-hint/--page-guard/--long-shot",
        ));
    }
    settings_rpc(args, "settings.set", json!({"patch": Value::Object(patch)}))
}

fn ledger_record_text(entry: &Value) -> String {
    let tab = entry
        .get("tabId")
        .and_then(Value::as_u64)
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    format!(
        "  {}  {}  tab={}  {}  {}",
        entry.get("id").and_then(Value::as_str).unwrap_or("-"),
        entry.get("method").and_then(Value::as_str).unwrap_or("-"),
        tab,
        entry.get("state").and_then(Value::as_str).unwrap_or("?"),
        entry
            .get("at")
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    )
}

fn ledger(args: &Args) -> Result<i32, ArgError> {
    let sub = args
        .command_args()
        .first()
        .map(String::as_str)
        .unwrap_or("status");
    match sub {
        "status" => {
            let limit = args
                .flags
                .text("limit")
                .and_then(|value| value.trim().parse::<i64>().ok())
                .unwrap_or(20);
            let mut params = serde_json::Map::new();
            params.insert("action".to_string(), json!("status"));
            params.insert("limit".to_string(), json!(limit));
            if let Some(session) = args.flags.text("session") {
                params.insert("session_id".to_string(), json!(session));
            }
            if let Some(tab) = args.flags.text("tab-id") {
                if let Ok(tab) = tab.trim().parse::<u64>() {
                    params.insert("tab_id".to_string(), json!(tab));
                }
            }
            let timeout = args.timeout_ms()?;
            let body = match crate::rpc::call("ledger.request", &Value::Object(params), timeout) {
                Ok(body) => body,
                Err(error) => {
                    if args.json {
                        output::emit_client_failure("ledger", &error);
                    } else {
                        output::print_text_error(error.code(), &error.to_string());
                    }
                    return Ok(1);
                }
            };
            if body.get("ok").and_then(Value::as_bool) != Some(true) {
                if args.json {
                    output::emit_daemon_failure("ledger", &body);
                } else {
                    output::print_daemon_failure(&body);
                }
                return Ok(1);
            }
            if args.json {
                output::emit_page_success("ledger", &body);
                return Ok(0);
            }
            if !args.quiet {
                let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
                let pending = result
                    .get("pending")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if pending.is_empty() {
                    println!("账本：没有待确认的变异操作");
                } else {
                    println!("待确认（同标签页的新变异操作会被拦截）：");
                    for entry in &pending {
                        println!("{}", ledger_record_text(entry));
                    }
                }
                let recent: Vec<Value> = result
                    .get("recent")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .take(8)
                    .collect();
                if !recent.is_empty() {
                    println!("最近记录：");
                    for entry in &recent {
                        println!(
                            "  {}  {}  {}  {}",
                            entry.get("id").and_then(Value::as_str).unwrap_or("-"),
                            entry.get("method").and_then(Value::as_str).unwrap_or("-"),
                            entry.get("state").and_then(Value::as_str).unwrap_or("?"),
                            entry
                                .get("at")
                                .map(|value| match value {
                                    Value::String(text) => text.clone(),
                                    other => other.to_string(),
                                })
                                .unwrap_or_default()
                        );
                    }
                }
            }
            Ok(0)
        }
        "resolve" => {
            let id = args
                .command_args()
                .get(1)
                .cloned()
                .or_else(|| args.flags.text("id").map(str::to_string))
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    ArgError::new("用法：bridge ledger resolve <id> [--outcome abandoned|done]")
                })?;
            let outcome = args
                .flags
                .text("outcome")
                .map(str::to_string)
                .unwrap_or_else(|| "abandoned".to_string());
            let mut params = serde_json::Map::new();
            params.insert("action".to_string(), json!("resolve"));
            params.insert("operation_id".to_string(), json!(id));
            params.insert("outcome".to_string(), json!(outcome));
            if let Some(session) = args.flags.text("session") {
                params.insert("session_id".to_string(), json!(session));
            }
            if let Some(tab) = args.flags.text("tab-id") {
                if let Ok(tab) = tab.trim().parse::<u64>() {
                    params.insert("tab_id".to_string(), json!(tab));
                }
            }
            let timeout = args.timeout_ms()?;
            let body = match crate::rpc::call("ledger.request", &Value::Object(params), timeout) {
                Ok(body) => body,
                Err(error) => {
                    if args.json {
                        output::emit_client_failure("ledger", &error);
                    } else {
                        output::print_text_error(error.code(), &error.to_string());
                    }
                    return Ok(1);
                }
            };
            if body.get("ok").and_then(Value::as_bool) != Some(true) {
                if args.json {
                    output::emit_daemon_failure("ledger", &body);
                } else {
                    output::print_daemon_failure(&body);
                }
                return Ok(1);
            }
            if args.json {
                output::emit_page_success("ledger", &body);
                return Ok(0);
            }
            if !args.quiet {
                let settled = body
                    .pointer("/result/entry/outcome")
                    .and_then(Value::as_str)
                    .unwrap_or(&outcome)
                    .to_string();
                println!("账本记录 {id} 已确认（{settled}），同标签页已解锁");
            }
            Ok(0)
        }
        _ => Err(ArgError::new(
            "用法：bridge ledger status | bridge ledger resolve <id> [--outcome abandoned|done]",
        )),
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
        let mut call = Call::with_control(args, "webmcp", "webmcp.call")?
            .insert("name", Value::String(name.to_string()));
        if let Some(raw) = args.flags.text("input") {
            let input: Value = serde_json::from_str(raw)
                .map_err(|error| ArgError::new(format!("--input 不是合法 JSON：{error}")))?;
            call = call.insert("input", input);
        }
        call.send_with(args, |body| body.to_string())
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
    // 程序路径直接由 `current_exe` 推导（同级或 target/release 的 `bb-mcp`），`app lift` 因此能
    // 看出启动的是自带的同级程序，而不是原程序。
    let binary = std::env::current_exe()
        .map_err(|error| ArgError::unsupported(format!("无法定位当前可执行文件：{error}")))?
        .parent()
        .and_then(|dir| {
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
            candidates.into_iter().find(|path| path.exists())
        })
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
