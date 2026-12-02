//! P1.5 远程 CLI 集成测试：真实 daemon（wss）+ 真实 bb-cli 二进制。
//!
//! 覆盖：
//! 1. `--daemon-url https://... --daemon-token <配对令牌> status --json` → 远程调用成功；
//! 2. `BB_DAEMON_FINGERPRINT` 错误 → `E_TLS_FINGERPRINT`；
//! 3. 缺配对令牌 → 参数错误（退出码 2）。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use bb_client::{parse_daemon_json, post_rpc};

const WAIT_TIMEOUT: Duration = Duration::from_secs(25);

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "bb-cli-remote-it-{tag}-{}-{stamp}",
        std::process::id()
    ))
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定临时端口");
    listener.local_addr().expect("地址").port()
}

fn workspace_binary(name: &str) -> Option<PathBuf> {
    // cargo 测试可执行文件可能在 target/<profile>/build/...；向上找多级目录，
    // 避免找不到同工作区二进制时静默跳过集成测试。
    let mut dir = std::env::current_exe().ok()?;
    for _ in 0..8 {
        dir = dir.parent()?.to_path_buf();
        for candidate in [dir.join(format!("{name}.exe")), dir.join(name)] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

struct Daemon {
    child: Child,
    home: PathBuf,
    poison: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
        let _ = std::fs::remove_dir_all(&self.poison);
    }
}

fn wait_json_with_log(path: &Path, log_path: Option<&Path>) -> Value {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                return value;
            }
        }
        if Instant::now() >= deadline {
            let daemon_log = log_path
                .and_then(|item| std::fs::read_to_string(item).ok())
                .unwrap_or_default();
            panic!(
                "{} 在 {:?} 内没有出现合法 JSON；daemon 日志尾部：\n{}",
                path.display(),
                WAIT_TIMEOUT,
                daemon_log
                    .chars()
                    .rev()
                    .take(4000)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>()
            );
        }
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn remote_cli_uses_pairing_token_and_fingerprint() {
    let Some(daemon_bin) = workspace_binary("bb-daemon") else {
        eprintln!("跳过远程 CLI 测试：找不到 bb-daemon 二进制（先 cargo build）");
        return;
    };
    // `cargo test --workspace` 不一定构建 bb-remote 助手；CI 上缺它时跳过（与缺 bb-daemon 同口径），
    // 本机/发布验证请先 `cargo build --workspace --bins`。
    let Some(remote_bin) = workspace_binary("bb-remote") else {
        eprintln!("跳过远程 CLI 测试：找不到 bb-remote 助手（先 cargo build --workspace --bins）");
        return;
    };
    let _ = remote_bin;
    let cli_bin = PathBuf::from(env!("CARGO_BIN_EXE_bb-cli"));
    let home = temp_dir("home");
    let poison = temp_dir("poison");
    std::fs::create_dir_all(&home).expect("创建 home");
    let remote_port = free_port();
    let log = std::fs::File::create(home.join("daemon.err")).expect("daemon.err");
    let child = Command::new(&daemon_bin)
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &home)
        .env("BB_HOME", &poison)
        .env("BB_REMOTE_PORT", remote_port.to_string())
        .env("BB_REMOTE_BIND", "127.0.0.1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()
        .expect("启动 bb-daemon");
    let daemon = Daemon {
        child,
        home: home.clone(),
        poison,
    };
    let daemon_json = wait_json_with_log(
        &daemon.home.join("daemon.json"),
        Some(&daemon.home.join("daemon.err")),
    );
    let remote_json = wait_json_with_log(
        &daemon.home.join("remote").join("remote.json"),
        Some(&daemon.home.join("daemon.err")),
    );
    let port = remote_json["port"].as_u64().expect("remote port") as u16;
    let fingerprint = remote_json["fingerprint"]
        .as_str()
        .expect("fingerprint")
        .to_string();

    // 本机配对令牌（远程入口只认配对令牌）
    let path = daemon.home.join("daemon.json");
    let text = std::fs::read_to_string(&path).expect("daemon.json");
    let info = parse_daemon_json(&path, &text).expect("解析 daemon.json");
    let pairing = post_rpc(&info, "pair.create", &json!({}), 5_000).expect("pair.create");
    let token = pairing["result"]["token"]
        .as_str()
        .expect("pair token")
        .to_string();
    let url = format!("https://127.0.0.1:{port}");

    let run_cli = |args: &[&str], extra_env: &[(&str, &str)]| -> (i32, String) {
        let mut command = Command::new(&cli_bin);
        command
            .args(args)
            .env("BB_HOME", &home)
            .env(
                "BB_PORT",
                daemon_json["port"].as_u64().unwrap_or(0).to_string(),
            )
            .env_remove("BB_DAEMON_URL")
            .env_remove("BB_DAEMON_TOKEN")
            .env_remove("BB_DAEMON_FINGERPRINT");
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let output = command.output().expect("执行 bb-cli");
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        (output.status.code().unwrap_or(-1), text)
    };

    // 1) 正确令牌 → 远程 status 成功
    let (code, text) = run_cli(
        &[
            "--daemon-url",
            &url,
            "--daemon-token",
            &token,
            "status",
            "--json",
        ],
        &[("BB_DAEMON_FINGERPRINT", &fingerprint)],
    );
    assert_eq!(code, 0, "远程 status 应成功：{text}");
    let body: Value = text
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .and_then(|line| serde_json::from_str(line).ok())
        .expect("status JSON");
    assert_eq!(body["ok"], true, "远程 status 信封：{body}");

    // 2) 错误指纹 → E_TLS_FINGERPRINT
    let wrong = "0".repeat(64);
    let (code, text) = run_cli(
        &[
            "--daemon-url",
            &url,
            "--daemon-token",
            &token,
            "status",
            "--json",
        ],
        &[("BB_DAEMON_FINGERPRINT", &wrong)],
    );
    assert_eq!(code, 1, "指纹不匹配应失败：{text}");
    assert!(
        text.contains("E_TLS_FINGERPRINT"),
        "错误码应是 E_TLS_FINGERPRINT：{text}"
    );

    // 3) 缺令牌 → 参数错误（退出码 2）
    let (code, text) = run_cli(&["--daemon-url", &url, "status", "--json"], &[]);
    assert_eq!(code, 2, "缺令牌应按参数错误：{text}");
    assert!(
        text.contains("daemon-token") || text.contains("BB_DAEMON_TOKEN"),
        "提示应说明令牌来源：{text}"
    );

    let _ = post_rpc(&info, "daemon.stop", &json!({}), 5_000);
    // 读一下 daemon stderr 便于失败诊断（不放 panic，仅在出错时打印）。
    if let Ok(mut file) = std::fs::File::open(daemon.home.join("daemon.err")) {
        let mut content = String::new();
        let _ = file.read_to_string(&mut content);
        if content.contains("error") {
            eprintln!("--- daemon stderr ---\n{content}");
        }
    }
}
