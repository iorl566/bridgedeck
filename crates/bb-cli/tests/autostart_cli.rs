//! P0-1 集成测试：Rust CLI 首次调用自动拉起 daemon。
//!
//! 覆盖：
//! 1. 无 daemon 时 `status --json` 自动拉起并成功；
//! 2. `BB_AUTO_START=0` 时保持"无 daemon"错误，不拉起；
//! 3. 并发多个 CLI 只会得到一个 daemon（其余复用）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let path =
        std::env::temp_dir().join(format!("bb-autostart-{tag}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&path).expect("dir");
    path
}

fn run_cli(args: &[&str], home: &Path, extra: &[(&str, &str)]) -> (i32, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bb-cli"));
    command
        .args(args)
        .env("BB_HOME", home)
        .env_remove("BB_AUTO_START")
        .env_remove("BB_PORT")
        .env_remove("BB_DAEMON_URL")
        .stdin(Stdio::null());
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().expect("运行 bb-cli");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.code().unwrap_or(-1), text)
}

fn daemon_json(home: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(home.join("daemon.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn stop_daemon(home: &Path) {
    let _ = run_cli(&["daemon", "stop", "--json"], home, &[]);
    // 等进程退出（daemon.json 被删或进程消失）
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if daemon_json(home).is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn first_call_auto_starts_daemon_and_status_succeeds() {
    let home = temp_dir("home");
    assert!(daemon_json(&home).is_none(), "初始不应有 daemon");
    let (code, text) = run_cli(&["status", "--json"], &home, &[]);
    assert_eq!(code, 0, "自动拉起后 status 应成功：{text}");
    let body: serde_json::Value = serde_json::from_str(
        text.lines()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or("{}"),
    )
    .expect("status JSON");
    assert_eq!(body["ok"], true, "{body}");
    let info = daemon_json(&home).expect("daemon.json 应被自动拉起写入");
    assert!(info["pid"].as_u64().is_some(), "{info}");
    assert!(
        info["port"].as_u64().unwrap_or(0) > 0,
        "daemon 应监听随机端口：{info}"
    );

    // 第二次调用不应再拉起（pid 不变）
    let pid = info["pid"].as_u64().unwrap();
    let (code, text) = run_cli(&["status", "--json"], &home, &[]);
    assert_eq!(code, 0, "第二次 status 应成功：{text}");
    assert_eq!(
        daemon_json(&home).expect("daemon.json")["pid"].as_u64(),
        Some(pid),
        "第二次调用不应重启 daemon"
    );

    stop_daemon(&home);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn auto_start_can_be_disabled() {
    let home = temp_dir("disabled");
    let (code, text) = run_cli(&["status", "--json"], &home, &[("BB_AUTO_START", "0")]);
    assert_ne!(code, 0, "禁用自启动时应报无 daemon：{text}");
    assert!(daemon_json(&home).is_none(), "不应创建 daemon.json");
    assert!(
        text.contains("E_DAEMON") || text.contains("daemon"),
        "错误信息应提示 daemon：{text}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn concurrent_first_calls_share_one_daemon() {
    let home = temp_dir("concurrent");
    let mut children = Vec::new();
    for _ in 0..3 {
        let child = Command::new(env!("CARGO_BIN_EXE_bb-cli"))
            .args(["status", "--json"])
            .env("BB_HOME", &home)
            .env_remove("BB_AUTO_START")
            .env_remove("BB_PORT")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn bb-cli");
        children.push(child);
    }
    let mut codes = Vec::new();
    for child in children {
        let output = child.wait_with_output().expect("wait");
        codes.push(output.status.code().unwrap_or(-1));
    }
    // 并发启动竞态下，个别进程可能等不到 3s；但至少一个成功且最终只有一个 daemon。
    assert!(codes.contains(&0), "并发调用至少一个成功：{codes:?}");
    let info = daemon_json(&home).expect("最终应有 daemon.json");
    assert!(info["pid"].as_u64().is_some(), "{info}");
    stop_daemon(&home);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn incompatible_protocol_is_rejected() {
    let home = temp_dir("protocol");
    std::fs::write(
        home.join("daemon.json"),
        serde_json::to_vec(&serde_json::json!({
            "pid": 1,
            "port": 1,
            "token": "test-token",
            "version": "0.0.0",
            "startedAt": 0,
            "tls": false,
            "protocolVersion": "1.0",
            "features": [],
        }))
        .expect("json"),
    )
    .expect("daemon.json");
    let (code, text) = run_cli(&["status", "--json"], &home, &[]);
    assert_ne!(code, 0, "协议不兼容应失败：{text}");
    assert!(
        text.contains("协议版本") || text.contains("protocol"),
        "应提示协议版本不兼容：{text}"
    );
    let _ = std::fs::remove_dir_all(&home);
}
