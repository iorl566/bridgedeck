//! P7/P7+ 集成测试：`recipe run` 的 runner 深度（plan 预检 / sync / expect / 审批）。
//!
//! 用本地假 RPC HTTP 服务代替真实 daemon（CLI 的 RPC 是 HTTP POST /rpc），
//! 这样测试的是 recipe runner 的编排语义，而不是 daemon/扩展协议握手。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("bb-recipe-{tag}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&path).expect("dir");
    path
}

/// 假 daemon：记录每个 RPC 方法并回 `{"ok":true,...}`。
struct FakeRpc {
    port: u16,
    methods: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl FakeRpc {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let methods = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let methods_thread = Arc::clone(&methods);
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let methods = Arc::clone(&methods_thread);
                        std::thread::spawn(move || handle(stream, &methods));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            methods,
            stop,
        }
    }

    fn write_daemon_json(&self, home: &Path) {
        std::fs::write(
            home.join("daemon.json"),
            serde_json::to_vec(&json!({
                "pid": std::process::id(),
                "port": self.port,
                "token": "test-token",
                "version": "0.1.0",
                "startedAt": 0,
                "tls": false,
            }))
            .expect("json"),
        )
        .expect("daemon.json");
    }

    fn methods(&self) -> Vec<String> {
        self.methods.lock().expect("methods").clone()
    }

    fn wait_for_methods(&self, expected: usize) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if self.methods().len() >= expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "20s 内只收到 {:?}",
                self.methods()
            );
            sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for FakeRpc {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn handle(mut stream: TcpStream, methods: &Arc<Mutex<Vec<String>>>) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    header_end = position + 4;
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let content_length = head
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => body.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    methods.lock().expect("methods").push(method.clone());
    let result = match method.as_str() {
        "observe" => json!({"observation": "- document"}),
        "plan" => json!({"steps": [], "planned": true}),
        "status" => json!({"ok": true}),
        _ => json!({}),
    };
    let payload = json!({"ok": true, "result": result}).to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    let _ = stream.write_all(response.as_bytes());
}

fn run_cli(args: &[&str], home: &Path) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_bb-cli"))
        .args(args)
        .env("BB_HOME", home)
        .env("BB_AUTO_START", "0")
        .env_remove("BB_PORT")
        .env_remove("BB_DAEMON_URL")
        .output()
        .expect("运行 bb-cli");
    (
        output.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

fn write_recipe(home: &Path, name: &str, recipe: Value) {
    let recipes = home.join("recipes");
    std::fs::create_dir_all(&recipes).expect("recipes dir");
    std::fs::write(
        recipes.join(format!("{name}.json")),
        serde_json::to_vec(&recipe).expect("json"),
    )
    .expect("recipe");
}

#[test]
fn safe_recipe_runs_without_approval_and_writes_report() {
    let home = temp_dir("safe");
    let rpc = FakeRpc::start();
    rpc.write_daemon_json(&home);
    write_recipe(
        &home,
        "safe",
        json!({
            "name": "safe",
            "steps": [{"method": "status", "params": {}}],
            "approved": false,
        }),
    );
    let (code, text) = run_cli(&["recipe", "run", "safe", "--json"], &home);
    assert_eq!(code, 0, "recipe run 失败：{text}");
    let body: Value = serde_json::from_str(
        text.lines()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or("{}"),
    )
    .expect("json");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["result"]["completed"], 1, "{body}");
    assert_eq!(rpc.methods(), vec!["status".to_string()]);
    let report: Value = serde_json::from_str(
        &std::fs::read_to_string(home.join("recipes").join("safe.report.json")).expect("report"),
    )
    .expect("report json");
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["steps"][0]["method"], "status");
}

#[test]
fn sync_recipe_runs_plan_preflight_per_segment() {
    let home = temp_dir("plan");
    let rpc = FakeRpc::start();
    rpc.write_daemon_json(&home);
    write_recipe(
        &home,
        "syncplan",
        json!({
            "name": "syncplan",
            "steps": [{"method": "status", "params": {}}],
            "policy": {"sync": true, "segmentSize": 1},
            "approved": false,
        }),
    );
    let (code, text) = run_cli(
        &["recipe", "run", "syncplan", "--session", "s1", "--json"],
        &home,
    );
    assert_eq!(code, 0, "recipe run 失败：{text}");
    rpc.wait_for_methods(3);
    assert_eq!(
        rpc.methods(),
        vec![
            "observe".to_string(),
            "plan".to_string(),
            "status".to_string()
        ],
        "应按 同步→plan 预检→步骤 顺序执行"
    );
    let report: Value = serde_json::from_str(
        &std::fs::read_to_string(home.join("recipes").join("syncplan.report.json"))
            .expect("report"),
    )
    .expect("report json");
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["sync"], true, "{report}");
    assert_eq!(report["segments"], 1, "{report}");
    assert_eq!(report["steps"][0]["method"], "status", "{report}");
}

#[test]
fn expect_failure_marks_recipe_failed() {
    let home = temp_dir("expect");
    let rpc = FakeRpc::start();
    rpc.write_daemon_json(&home);
    write_recipe(
        &home,
        "expectfail",
        json!({
            "name": "expectfail",
            "steps": [{"method": "status", "params": {}, "expect": {"resultContains": "nope"}}],
            "approved": false,
        }),
    );
    let (code, text) = run_cli(&["recipe", "run", "expectfail", "--json"], &home);
    assert_eq!(code, 1, "expect 失败应退出 1：{text}");
    let report: Value = serde_json::from_str(
        &std::fs::read_to_string(home.join("recipes").join("expectfail.report.json"))
            .expect("report"),
    )
    .expect("report json");
    assert_eq!(report["ok"], false, "{report}");
    assert_eq!(report["steps"][0]["code"], "E_EXPECT_FAILED", "{report}");
}

#[test]
fn risky_recipe_without_approval_is_rejected_locally() {
    let home = temp_dir("risky");
    let rpc = FakeRpc::start();
    rpc.write_daemon_json(&home);
    write_recipe(
        &home,
        "risky",
        json!({
            "name": "risky",
            "steps": [{"method": "click", "params": {"ref": "@e1"}}],
            "approved": false,
        }),
    );
    let (code, text) = run_cli(&["recipe", "run", "risky", "--json"], &home);
    assert_ne!(code, 0, "未审批的风险 recipe 必须拒绝：{text}");
    assert!(
        text.contains("E_RECIPE_NOT_APPROVED"),
        "应报 E_RECIPE_NOT_APPROVED：{text}"
    );
    assert!(rpc.methods().is_empty(), "拒绝应发生在触达 daemon 之前");
}
