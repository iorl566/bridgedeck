//! daemon 内建的 Firefox Enhanced Mode（BiDi 代理/helper 在 daemon 进程内运行）。
//!
//! `browser.enhance` 在 daemon 进程内调用 `bb_firefox::start`：Firefox/RemoteAgent 连接、
//! BiDi 会话与本地 HTTP/WS 代理全部由 daemon 托管（不再启动外部 helper 进程）。
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::state::DaemonState;

struct Session {
    stop: Arc<AtomicBool>,
    firefox_pid: u64,
    state: Value,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn tcp_reachable(port: u64) -> bool {
    use std::net::{SocketAddr, TcpStream};
    if port == 0 || port > u16::MAX as u64 {
        return false;
    }
    let addr: SocketAddr = ([127, 0, 0, 1], port as u16).into();
    TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok()
}

fn kill_pid(pid: u64) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::process::{Command, Stdio};
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        use std::process::Command;
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).status();
    }
}

fn port_of(value: &Value, key: &str, fallback: u64) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(fallback)
}

fn state_path(state: &DaemonState) -> PathBuf {
    state.home().join("firefox-enhanced.json")
}

/// `browser.enhance`：在 daemon 进程内启动 helper，等待代理就绪。
pub fn enhance(state: &DaemonState, params: &Value) -> Result<Value, String> {
    let mut guard = SESSION.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = guard.as_ref() {
        let proxy = port_of(&existing.state, "proxyPort", 0);
        if tcp_reachable(proxy) {
            let mut result = existing.state.clone();
            if let Some(object) = result.as_object_mut() {
                object.insert("ok".into(), Value::Bool(true));
                object.insert("already".into(), Value::Bool(true));
                object.insert("mode".into(), Value::String("enhanced".into()));
                object.insert("helper".into(), Value::String("daemon".into()));
            }
            return Ok(result);
        }
        existing.stop.store(true, Ordering::SeqCst);
        kill_pid(existing.firefox_pid);
        *guard = None;
    }
    let bi_di_port = port_of(params, "biDiPort", port_of(params, "port", 9345));
    let proxy_port = port_of(params, "proxyPort", 9346);
    let daemon_port = port_of(params, "daemonPort", state.port() as u64);
    let xpi = params
        .get("xpi")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join("dist").join("bridge-firefox.xpi"));
    let mut args = vec![
        "--xpi".to_string(), xpi.to_string_lossy().to_string(),
        "--port".to_string(), bi_di_port.to_string(),
        "--proxy-port".to_string(), proxy_port.to_string(),
        "--daemon-port".to_string(), daemon_port.to_string(),
        "--state".to_string(), state_path(state).to_string_lossy().to_string(),
    ];
    if let Some(firefox) = params.get("firefox").and_then(Value::as_str) {
        args.push("--firefox".to_string());
        args.push(firefox.to_string());
    }
    if let Some(profile) = params.get("profile").and_then(Value::as_str) {
        args.push("--profile".to_string());
        args.push(profile.to_string());
    }
    if params.get("headless").and_then(Value::as_bool) == Some(true) {
        args.push("--headless".to_string());
    }
    if params.get("force").and_then(Value::as_bool) == Some(true) {
        args.push("--force".to_string());
    }
    let (started, stop) = bb_firefox::start(&args).map_err(|error| format!("daemon firefox enhance: {error}"))?;
    let firefox_pid = started.get("firefoxPid").and_then(Value::as_u64).unwrap_or(0);
    let mut result = started.clone();
    if let Some(object) = result.as_object_mut() {
        object.insert("ok".into(), Value::Bool(true));
        object.insert("mode".into(), Value::String("enhanced".into()));
        object.insert("helper".into(), Value::String("daemon".into()));
    }
    *guard = Some(Session { stop, firefox_pid, state: started });
    Ok(result)
}

/// `browser.status`：daemon 内 helper 状态。
pub fn status(state: &DaemonState) -> Value {
    let guard = SESSION.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = guard.as_ref() {
        let proxy = port_of(&existing.state, "proxyPort", 0);
        let reachable = tcp_reachable(proxy);
        return json!({
            "ok": true,
            "mode": if reachable { "enhanced" } else { "normal" },
            "enhanced": reachable,
            "helper": "daemon",
            "helperPid": existing.state.get("pid").cloned().unwrap_or(Value::Null),
            "helperAlive": true,
            "firefoxPid": existing.firefox_pid,
            "proxyReachable": reachable,
            "proxyPort": existing.state.get("proxyPort").cloned().unwrap_or(Value::Null),
            "biDiPort": existing.state.get("biDiPort").cloned().unwrap_or(Value::Null),
            "daemonPort": existing.state.get("daemonPort").cloned().unwrap_or(Value::Null),
        });
    }
    json!({
        "ok": true,
        "mode": "normal",
        "enhanced": false,
        "helper": null,
        "helperPid": null,
        "helperAlive": false,
        "firefoxPid": null,
        "proxyReachable": false,
        "proxyPort": null,
        "biDiPort": null,
        "daemonPort": state.port(),
    })
}

/// `browser.restore`：停止 daemon 内 helper 与 Firefox，清理状态文件。
pub fn restore(state: &DaemonState) -> Value {
    let mut guard = SESSION.lock().unwrap_or_else(|poison| poison.into_inner());
    let restored = guard.is_some();
    if let Some(existing) = guard.take() {
        existing.stop.store(true, Ordering::SeqCst);
        kill_pid(existing.firefox_pid);
        let profile = existing.state.get("profile").and_then(Value::as_str).map(str::to_string);
        let firefox = existing.state.get("firefox").and_then(Value::as_str).map(str::to_string);
        let user_profile = existing.state.get("userProfile").and_then(Value::as_bool) == Some(true);
        if let Some(profile) = profile.as_deref() {
            bb_firefox::restore_profile(std::path::Path::new(profile));
        }
        if user_profile {
            if let (Some(firefox), Some(profile)) = (firefox.as_deref(), profile.as_deref()) {
                std::thread::sleep(Duration::from_millis(350));
                bb_firefox::launch_normal(firefox, std::path::Path::new(profile));
            }
        }
    }
    let _ = std::fs::remove_file(state_path(state));
    json!({"ok": true, "mode": "normal", "enhanced": false, "restored": restored})
}
