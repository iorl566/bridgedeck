//! `browser enhance|status|restore-normal`：Firefox Enhanced Mode（本地 BiDi 代理）。
//!
//! 单文件 CLI 优先经 daemon RPC `browser.enhance/status/restore` 由 **daemon 进程内**托管 helper
//! （BiDi/代理在 daemon 内运行，不启动外部 helper 进程）；daemon 不可用时回退自身隐藏子命令
//! `__firefox-enhance`（内置 helper，无 Node；需 XPI），再回退 `tools/firefox-enhance.mjs` + Node。
//! 状态写到 `<BB_HOME>/firefox-enhanced.json`。
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

const DEFAULT_PROXY_PORT: u16 = 9346;
const DEFAULT_BIDI_PORT: u16 = 9345;
const DEFAULT_DAEMON_PORT: u16 = 52900;

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    match args.command()? {
        "browser" => Some(browser(args)),
        _ => None,
    }
}

fn state_path() -> PathBuf {
    bb_client::discovery::resolve_home().join("firefox-enhanced.json")
}

fn profile_warnings(profile: &str) -> Vec<String> {
    let dir = Path::new(profile);
    let mut text = String::new();
    for name in ["user.js", "prefs.js"] {
        if let Ok(content) = std::fs::read_to_string(dir.join(name)) {
            text.push_str(&content);
            text.push('\n');
        }
    }
    let clear_on_shutdown = text.lines().any(|line| {
        (line.contains("privacy.clearOnShutdown") || line.contains("privacy.sanitize.sanitizeOnShutdown"))
            && line.contains("true")
    });
    let mut warnings = Vec::new();
    if clear_on_shutdown {
        warnings.push("clear-on-shutdown".to_string());
    }
    warnings
}

fn with_warnings(mut result: Value, warnings: &[String]) -> Value {
    if !warnings.is_empty() {
        result["warnings"] = json!(warnings);
    }
    result
}

fn profile_private_browsing(profile: &str) -> bool {
    let dir = Path::new(profile);
    let mut text = String::new();
    for name in ["user.js", "prefs.js"] {
        if let Ok(content) = std::fs::read_to_string(dir.join(name)) {
            text.push_str(&content);
            text.push('\n');
        }
    }
    text.lines().any(|line| line.contains("browser.privatebrowsing.autostart") && line.contains("true"))
}

fn read_state() -> Option<Value> {
    let text = std::fs::read_to_string(state_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn tcp_reachable(port: u16) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok()
}

fn find_helper() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        while let Some(current) = dir {
            roots.push(current.clone());
            dir = current.parent().map(Path::to_path_buf);
        }
    }
    for root in roots {
        let candidate = root.join("tools").join("firefox-enhance.mjs");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn emit(sub: &str, result: Value, human: &str, args: &Args) -> Result<i32, ArgError> {
    if args.json {
        output::emit_subcommand_success("browser", sub, &json!({"ok": true, "result": result}));
    } else {
        println!("{human}");
    }
    Ok(0)
}

fn enhance(args: &Args) -> Result<i32, ArgError> {
    if let Some(profile) = args.flags.text("profile") {
        if profile_private_browsing(&profile) {
            return Err(ArgError::new("enhance_unsupported: 永久隐私浏览（browser.privatebrowsing.autostart=true）profile 不支持 Enhanced Mode"));
        }
    }
    let warnings = args.flags.text("profile").map(|profile| profile_warnings(&profile)).unwrap_or_default();
    // 注意：不在这里自动拉起 daemon（daemon 子进程可能继承 CLI 管道导致调用方等待）；
    // 扩展会对 daemon 自动重连，用户可先运行 bridge status 拉起 daemon。
    if let Some(state) = read_state() {
        if let Some(port) = state.get("proxyPort").and_then(Value::as_u64) {
            if tcp_reachable(port as u16) {
                let human = format!("Enhanced Mode 已在运行：proxy={port}");
                return emit("enhance", with_warnings(json!({"ok": true, "already": true, "mode": "enhanced", "proxyPort": port}), &warnings), &human, args);
            }
        }
    }
    let helper = find_helper();
    let node = std::env::var("NODE").unwrap_or_else(|_| "node".to_string());
    let daemon_port = args
        .flags
        .text("daemon-port")
        .and_then(|text| text.parse::<u16>().ok())
        .or_else(|| args.flags.text("port").and_then(|text| text.parse::<u16>().ok()))
        .unwrap_or(DEFAULT_DAEMON_PORT);
    let proxy_port = args
        .flags
        .text("proxy-port")
        .and_then(|text| text.parse::<u16>().ok())
        .unwrap_or(DEFAULT_PROXY_PORT);
    let bidi_port = args
        .flags
        .text("bidi-port")
        .and_then(|text| text.parse::<u16>().ok())
        .unwrap_or(DEFAULT_BIDI_PORT);
    let default_xpi = std::env::current_dir()
        .map(|dir| dir.join("dist").join("bridge-firefox.xpi"))
        .unwrap_or_else(|_| PathBuf::from("dist/bridge-firefox.xpi"));
    let xpi = args
        .flags
        .text("xpi")
        .map(PathBuf::from)
        .unwrap_or(default_xpi);
    let state = state_path();
    // 首选 daemon 内建托管（daemon 进程内运行 BiDi helper；rust 单 exe 的 daemon 原生路径）。
    let mut rpc_params = json!({
        "xpi": xpi.to_string_lossy(),
        "biDiPort": bidi_port,
        "proxyPort": proxy_port,
        "daemonPort": daemon_port,
        "headless": args.flags.enabled("headless"),
        "force": args.flags.enabled("force"),
    });
    if let Some(firefox) = args.flags.text("firefox") {
        rpc_params["firefox"] = Value::String(firefox.to_string());
    }
    if let Some(profile) = args.flags.text("profile") {
        rpc_params["profile"] = Value::String(profile.to_string());
    }
    if let Ok(body) = crate::rpc::call("browser.enhance", &rpc_params, 60_000) {
        if body.get("ok").and_then(Value::as_bool) == Some(true) {
            let result = body.get("result").cloned().unwrap_or(Value::Null);
            let proxy = result.get("proxyPort").and_then(Value::as_u64).unwrap_or(proxy_port as u64);
            let human = if result.get("already").and_then(Value::as_bool) == Some(true) {
                format!("Enhanced Mode 已在运行（daemon）：proxy={proxy}")
            } else {
                format!("Enhanced Mode 已就绪（daemon 内建 helper）：proxy={proxy} daemon={daemon_port}")
            };
            return emit("enhance", with_warnings(result, &warnings), &human, args);
        }
    }
    // 首选内置 Rust helper（单 exe、无 Node 依赖）；不可用再回退 Node helper。
    if xpi.is_file() {
        if let Ok(exe) = std::env::current_exe() {
            let mut command = Command::new(&exe);
            command
                .arg("__firefox-enhance")
                .arg("--xpi").arg(&xpi)
                .arg("--port").arg(bidi_port.to_string())
                .arg("--proxy-port").arg(proxy_port.to_string())
                .arg("--daemon-port").arg(daemon_port.to_string())
                .arg("--state").arg(&state)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if args.flags.enabled("headless") { command.arg("--headless"); }
            if args.flags.enabled("force") { command.arg("--force"); }
            if let Some(firefox) = args.flags.text("firefox") { command.arg("--firefox").arg(firefox); }
            if let Some(profile) = args.flags.text("profile") { command.arg("--profile").arg(profile); }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000 | 0x0000_0008);
            }
            if let Ok(mut child) = command.spawn() {
                let helper_pid = child.id();
                let wait = args.flags.enabled("wait");
                let deadline = Instant::now() + Duration::from_secs(if wait { 30 } else { 1 });
                let mut reachable = false;
                loop {
                    std::thread::sleep(Duration::from_millis(300));
                    if tcp_reachable(proxy_port) { reachable = true; break; }
                    if Instant::now() >= deadline || child.try_wait().ok().flatten().is_some() { break; }
                }
                if reachable {
                    let result = json!({
                        "ok": true,
                        "mode": "enhanced",
                        "helper": "rust",
                        "helperPid": helper_pid,
                        "proxyPort": proxy_port,
                        "biDiPort": bidi_port,
                        "daemonPort": daemon_port,
                    });
                    let human = format!("Enhanced Mode 已就绪（Rust helper）：proxy={proxy_port} daemon={daemon_port}");
                    return emit("enhance", with_warnings(result, &warnings), &human, args);
                }
                let _ = child.kill();
                let _ = std::fs::remove_file(&state);
            }
        }
    }
    let helper = helper.ok_or_else(|| ArgError::new("找不到 tools/firefox-enhance.mjs（Enhanced Mode 需要 Rust 或 Node 助手；请在完整仓库中运行）"))?;
    let mut command = Command::new(node);
    command
        .arg(&helper)
        .arg("--xpi").arg(&xpi)
        .arg("--port").arg(bidi_port.to_string())
        .arg("--proxy-port").arg(proxy_port.to_string())
        .arg("--daemon-port").arg(daemon_port.to_string())
        .arg("--state").arg(&state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if args.flags.enabled("headless") {
        command.arg("--headless");
    }
    if let Some(esbuild) = args.flags.text("esbuild") {
        command.arg("--esbuild").arg(esbuild);
    }
    if let Some(profile) = args.flags.text("profile") {
        command.arg("--profile").arg(profile);
    }
    if args.flags.enabled("force") {
        command.arg("--force");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }
    let mut child = command.spawn().map_err(|error| ArgError::new(format!("启动 Enhanced helper 失败：{error}")))?;
    let helper_pid = child.id();
    let wait = args.flags.enabled("wait");
    let deadline = Instant::now() + Duration::from_secs(if wait { 30 } else { 0 });
    let mut reachable = false;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if tcp_reachable(proxy_port) {
            reachable = true;
            break;
        }
        if !wait || Instant::now() >= deadline {
            break;
        }
    }
    let _ = child.try_wait();
    let result = json!({
        "ok": true,
        "mode": if reachable { "enhanced" } else { "starting" },
        "helperPid": helper_pid,
        "proxyPort": proxy_port,
        "biDiPort": bidi_port,
        "daemonPort": daemon_port,
    });
    let human = if reachable {
        format!("Enhanced Mode 已就绪：proxy={proxy_port} daemon={daemon_port}")
    } else {
        format!("Enhanced helper 已启动（proxy={proxy_port}）；可用 bridge browser status 查看")
    };
    emit("enhance", with_warnings(result, &warnings), &human, args)
}

fn status(args: &Args) -> Result<i32, ArgError> {
    if let Ok(body) = crate::rpc::call("browser.status", &json!({}), 5_000) {
        if body.get("ok").and_then(Value::as_bool) == Some(true) {
            let result = body.get("result").cloned().unwrap_or(Value::Null);
            let reachable = result.get("enhanced").and_then(Value::as_bool) == Some(true);
            let human = if reachable {
                format!("Enhanced Mode 运行中（daemon）：proxy={}", result.get("proxyPort").and_then(Value::as_u64).unwrap_or(0))
            } else {
                "Enhanced Mode 未运行（normal）".to_string()
            };
            return emit("status", result, &human, args);
        }
    }
    let state = read_state();
    let reachable = state
        .as_ref()
        .and_then(|value| value.get("proxyPort"))
        .and_then(Value::as_u64)
        .map(|port| tcp_reachable(port as u16))
        .unwrap_or(false);
    let result = json!({
        "ok": true,
        "mode": if reachable { "enhanced" } else { "normal" },
        "enhanced": reachable,
        "helperPid": state.as_ref().and_then(|value| value.get("pid")).cloned(),
        "helperAlive": state.is_some(),
        "proxyReachable": reachable,
        "proxyPort": state.as_ref().and_then(|value| value.get("proxyPort")).cloned(),
        "biDiPort": state.as_ref().and_then(|value| value.get("biDiPort")).cloned(),
        "daemonPort": state.as_ref().and_then(|value| value.get("daemonPort")).cloned(),
    });
    let human = if reachable {
        format!("Enhanced Mode 运行中：proxy={}", state.as_ref().and_then(|v| v.get("proxyPort")).and_then(Value::as_u64).unwrap_or(0))
    } else {
        "Enhanced Mode 未运行（normal）".to_string()
    };
    emit("status", result, &human, args)
}

fn kill_pid(pid: u64) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).status();
    }
}

fn restore_normal(args: &Args) -> Result<i32, ArgError> {
    if let Ok(body) = crate::rpc::call("browser.restore", &json!({}), 10_000) {
        if body.get("ok").and_then(Value::as_bool) == Some(true) {
            let result = body.get("result").cloned().unwrap_or(Value::Null);
            let restored = result.get("restored").and_then(Value::as_bool) == Some(true);
            let human = if restored { "已恢复标准模式（daemon 内建 helper/Firefox 已停止）" } else { "当前不在 Enhanced Mode" };
            return emit("restore-normal", result, human, args);
        }
    }
    let state = read_state();
    if let Some(value) = &state {
        if let Some(pid) = value.get("pid").and_then(Value::as_u64) {
            kill_pid(pid);
        }
        if let Some(pid) = value.get("firefoxPid").and_then(Value::as_u64) {
            kill_pid(pid);
        }
        let profile = value.get("profile").and_then(Value::as_str);
        if let Some(profile) = profile {
            bb_firefox::restore_profile(Path::new(profile));
        }
        if value.get("userProfile").and_then(Value::as_bool) == Some(true) {
            if let (Some(firefox), Some(profile)) = (value.get("firefox").and_then(Value::as_str), profile) {
                std::thread::sleep(std::time::Duration::from_millis(350));
                bb_firefox::launch_normal(firefox, Path::new(profile));
            }
        }
        let _ = std::fs::remove_file(state_path());
    }
    let restored = state.is_some();
    let human = if restored {
        "已恢复标准模式（已停止 Enhanced helper/Firefox）"
    } else {
        "当前不在 Enhanced Mode"
    };
    emit("restore-normal", json!({"ok": true, "mode": "normal", "enhanced": false, "restored": restored}), human, args)
}

fn browser(args: &Args) -> Result<i32, ArgError> {
    let sub = args.command_args().first().map(String::as_str).unwrap_or("status");
    match sub {
        "enhance" => enhance(args),
        "status" => status(args),
        "restore-normal" | "restore" => restore_normal(args),
        _ => Err(ArgError::new("browser 用法：bridge browser enhance [--wait] [--headless] | status | restore-normal")),
    }
}
