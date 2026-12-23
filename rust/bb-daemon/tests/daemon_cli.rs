//! bb-daemon 进程级集成测试：真实二进制 + 随机端口 + `BB_HOME_RS` 临时目录。
//!
//! 红线证据：
//! - 每个 daemon 都跑在系统分配的随机端口（`--port 0`），断言端口既不是 52900
//!    也不在 Node 默认段；
//! - 状态目录只用临时 `BB_HOME_RS`；测试同时把 `BB_HOME` 指向一个"毒药目录"，
//!    断言 daemon 完全不碰它；
//! - 测试结束（含 panic）由 `Drop` 清理子进程与临时目录。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use bb_client::{get_health, parse_daemon_json, post_rpc, DaemonInfo};

const WAIT_TIMEOUT: Duration = Duration::from_secs(15);

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("bb-daemon-it-{tag}-{}-{stamp}", std::process::id()))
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

fn spawn_with_poison(tag: &str, poison: PathBuf) -> Daemon {
    let home = temp_dir(tag);
    let child = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &home)
        // 毒药：daemon 必须完全忽略 BB_HOME；若读到就会污染该目录。
        .env("BB_HOME", &poison)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 bb-daemon 失败");
    let daemon = Daemon {
        child,
        home,
        poison,
    };
    wait_for_daemon_json(&daemon.home);
    daemon
}

fn spawn_daemon_with_env(tag: &str, extra: &[(&str, &str)]) -> Daemon {
    let home = temp_dir(tag);
    let poison = temp_dir(&format!("{tag}-poison"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_bb-daemon"));
    command
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &home)
        .env("BB_HOME", &poison)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in extra {
        command.env(key, value);
    }
    let child = command.spawn().expect("启动 bb-daemon 失败");
    let daemon = Daemon {
        child,
        home,
        poison,
    };
    wait_for_daemon_json(&daemon.home);
    daemon
}

fn spawn_daemon(tag: &str) -> Daemon {
    let poison = temp_dir(&format!("{tag}-poison"));
    spawn_with_poison(tag, poison)
}

fn daemon_json_path(home: &Path) -> PathBuf {
    home.join("daemon.json")
}

fn wait_for_daemon_json(home: &Path) -> Value {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Ok(text) = std::fs::read_to_string(daemon_json_path(home)) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                return value;
            }
        }
        assert!(
            Instant::now() < deadline,
            "15s 内没有读到合法的 daemon.json（{}）",
            home.display()
        );
        sleep(Duration::from_millis(50));
    }
}

fn daemon_token(home: &Path) -> String {
    let text = std::fs::read_to_string(daemon_json_path(home)).expect("读 daemon.json");
    let value: Value = serde_json::from_str(&text).expect("解析 daemon.json");
    value["token"]
        .as_str()
        .expect("daemon.json token")
        .to_string()
}

fn daemon_info(home: &Path) -> DaemonInfo {
    let path = daemon_json_path(home);
    let text = std::fs::read_to_string(&path).expect("读 daemon.json");
    parse_daemon_json(&path, &text).expect("解析 daemon.json")
}

fn rpc(daemon: &Daemon, method: &str) -> Value {
    let info = daemon_info(&daemon.home);
    post_rpc(&info, method, &json!({}), 5_000).expect("RPC 应返回 JSON")
}

fn raw_http(port: u16, request: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("连接 daemon");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("读超时");
    stream.write_all(request.as_bytes()).expect("写请求");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("读响应");
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("响应头/体分隔");
    let status = head
        .lines()
        .next()
        .expect("状态行")
        .split_whitespace()
        .nth(1)
        .expect("状态码")
        .parse::<u16>()
        .expect("数字状态码");
    (status, serde_json::from_str(body).expect("响应体 JSON"))
}

fn assert_ephemeral_port(port: u64) {
    assert!(port > 0 && port <= 65_535, "端口非法：{port}");
    assert_ne!(port, 52_900, "红线：绝不监听 52900");
    assert!(
        !(52_900..=52_909).contains(&port),
        "红线：不落在 Node 默认端口段"
    );
}

fn token_of(daemon: &Daemon) -> String {
    let value = wait_for_daemon_json(&daemon.home);
    value["token"].as_str().expect("token").to_string()
}

fn stop_daemon(daemon: &mut Daemon) -> (String, String) {
    let response = rpc(daemon, "daemon.stop");
    assert_eq!(response["ok"], true, "daemon.stop 应成功：{response}");
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Some(status) = daemon.child.try_wait().expect("try_wait") {
            assert!(status.success(), "daemon 退出码应成功：{status}");
            break;
        }
        assert!(Instant::now() < deadline, "daemon 未在 15s 内退出");
        sleep(Duration::from_millis(50));
    }
    let mut stdout = String::new();
    if let Some(stream) = daemon.child.stdout.as_mut() {
        let _ = stream.read_to_string(&mut stdout);
    }
    let mut stderr = String::new();
    if let Some(stream) = daemon.child.stderr.as_mut() {
        let _ = stream.read_to_string(&mut stderr);
    }
    (stdout, stderr)
}

#[test]
fn starts_on_random_port_writes_daemon_json_and_serves_health() {
    let daemon = spawn_daemon("health");
    let value = wait_for_daemon_json(&daemon.home);
    assert!(value["pid"].as_u64().unwrap_or(0) > 0);
    let port = value["port"].as_u64().expect("port");
    assert_ephemeral_port(port);
    assert_eq!(value["tls"], false);
    assert!(value["startedAt"].as_i64().unwrap_or(0) > 0);
    assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    let token = value["token"].as_str().expect("token");
    assert_eq!(token.len(), 32);
    assert!(token
        .chars()
        .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    assert!(daemon_json_path(&daemon.home).exists());
    assert!(
        !daemon.poison.join("daemon.json").exists(),
        "红线：绝不能读/写 BB_HOME 指定的目录"
    );

    let health = get_health(port as u16, 5_000).expect("/health 应成功");
    let keys: Vec<&str> = health
        .as_object()
        .expect("health 对象")
        .keys()
        .map(String::as_str)
        .collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted,
        vec![
            "bind",
            "browsers",
            "ok",
            "pid",
            "port",
            "protocol",
            "publicUrl",
            "service",
            "sessions",
            "tls",
            "uptimeMs",
            "version"
        ]
    );
    assert_eq!(health["ok"], true);
    assert_eq!(health["service"], "browser-bridge");
    assert_eq!(health["protocol"], "2.0");
    assert_eq!(health["pid"], value["pid"]);
    assert_eq!(health["port"], value["port"]);
    assert_eq!(health["tls"], false);
    assert_eq!(health["bind"], "127.0.0.1");
    assert!(health["publicUrl"].is_null());
    assert_eq!(health["browsers"], 0);
    assert_eq!(health["sessions"], 0);
}

#[test]
fn rpc_status_has_node_top_level_keys_and_template_blocks() {
    let daemon = spawn_daemon("status");
    let response = rpc(&daemon, "status");
    assert_eq!(response["ok"], true);
    let result = response["result"].as_object().expect("result 对象");
    let mut keys: Vec<&str> = result.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "auth",
            "browsers",
            "compatibility",
            "inflight",
            "pid",
            "port",
            "protocol",
            "queues",
            "recovery",
            "service",
            "sessions",
            "uptimeMs",
            "version"
        ]
    );
    // auth / recovery / compatibility 由 protocol/status-template.json 回填（阶段 3 / P3.2）。
    assert_eq!(result["auth"], json!({"tracked": 0, "blocked": []}));
    assert_eq!(
        result["compatibility"]["browsers"],
        json!([]),
        "Rust 不接扩展：compatibility.browsers 恒为空数组"
    );
    assert_eq!(
        result["compatibility"]["daemon"]["protocol"], "2.0",
        "compatibility 来自冻结模板"
    );
    let recovery = result["recovery"].as_object().expect("recovery 对象");
    for key in [
        "at",
        "startedAt",
        "uptimeMs",
        "sessions",
        "ledger",
        "leases",
        "leaseReconcile",
        "report",
    ] {
        assert!(recovery.contains_key(key), "recovery 缺少 {key}");
    }
    let rendered = response["result"].to_string();
    for placeholder in ["<at>", "<startedAt>", "<uptimeMs>", "<ledger.at>"] {
        assert!(!rendered.contains(placeholder), "残留占位符 {placeholder}");
    }
    for empty in ["browsers", "sessions", "inflight", "queues"] {
        assert_eq!(result[empty], json!([]), "{empty} 本切片恒为空数组");
    }
    assert_eq!(result["service"], "browser-bridge");
    assert_eq!(result["protocol"], "2.0");
}

#[test]
fn rpc_without_token_is_401_auth() {
    let daemon = spawn_daemon("noauth");
    let port = wait_for_daemon_json(&daemon.home)["port"]
        .as_u64()
        .expect("port") as u16;
    let body = "{\"method\":\"status\"}";
    let request = format!(
        "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let (status, payload) = raw_http(port, &request);
    assert_eq!(status, 401);
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["code"], "E_AUTH");
    assert_eq!(payload["error"]["message"], "invalid token");
}

#[test]
fn rpc_with_wrong_token_is_401_via_bb_client() {
    let daemon = spawn_daemon("wrongauth");
    let path = daemon_json_path(&daemon.home);
    let text = std::fs::read_to_string(&path).expect("读 daemon.json");
    let mutated = text.replace(
        token_of(&daemon).as_str(),
        "00000000000000000000000000000000",
    );
    let info = parse_daemon_json(&path, &mutated).expect("解析");
    let error = post_rpc(&info, "status", &json!({}), 5_000).expect_err("错误 token 必须 401");
    assert_eq!(error.code(), bb_client::code::AUTH);
}

#[test]
fn catalog_method_without_extension_matches_node_no_session() {
    let daemon = spawn_daemon("unknown");
    // navigate 的 schema 要求 url：缺参先报 E_BAD_ARG（与 Node 校验顺序一致）
    let missing = rpc(&daemon, "navigate");
    assert_eq!(missing["ok"], false);
    assert_eq!(missing["error"]["code"], "E_BAD_ARG");
    // observe 无必填参数、扩展归属：没有扩展时 E_NO_SESSION
    let response = rpc(&daemon, "observe");
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], "E_NO_SESSION");
}

#[test]
fn session_list_is_empty_in_this_slice() {
    let daemon = spawn_daemon("sessions");
    let response = rpc(&daemon, "session.list");
    assert_eq!(response["ok"], true);
    assert_eq!(response["result"], json!({"sessions": []}));
}

#[test]
fn daemon_stop_exits_cleans_daemon_json_and_never_prints_token() {
    let mut daemon = spawn_daemon("stop");
    let token = token_of(&daemon);
    let (stdout, stderr) = stop_daemon(&mut daemon);
    assert!(
        !daemon_json_path(&daemon.home).exists(),
        "daemon.stop 后必须清理 daemon.json"
    );
    assert!(!stdout.contains(&token), "stdout 绝不能出现 token");
    assert!(!stderr.contains(&token), "stderr 绝不能出现 token");
    assert!(
        stderr.contains("BB_HOME_RS"),
        "stderr 应说明状态目录来源：{stderr}"
    );
}

#[test]
fn bb_home_is_ignored_even_with_sentinel() {
    let poison = temp_dir("bb-home-poison");
    std::fs::create_dir_all(&poison).expect("建毒药目录");
    let sentinel = poison.join("sentinel.txt");
    std::fs::write(&sentinel, "do-not-touch").expect("写哨兵");
    let daemon = spawn_with_poison("poison", poison.clone());
    let _ = wait_for_daemon_json(&daemon.home);
    assert!(!poison.join("daemon.json").exists());
    assert_eq!(
        std::fs::read_to_string(&sentinel).expect("哨兵仍在"),
        "do-not-touch"
    );
}

#[test]
fn refuses_node_default_port_before_binding() {
    // 真实机器上 52900 可能正被 Node daemon 使用；本 daemon 必须在 bind 之前拒绝，
    // 因此错误信息一定是红线文案而不是 EADDRINUSE。
    let home = temp_dir("forbidden-port");
    let output = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "52900", "--foreground"])
        .env("BB_HOME_RS", &home)
        .output()
        .expect("运行 daemon");
    let _ = std::fs::remove_dir_all(&home);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("红线"), "应命中红线拒绝：{stderr}");
    assert!(
        stderr.contains("52900"),
        "stderr 应点名默认端口段：{stderr}"
    );
}

#[test]
fn help_exits_zero_and_documents_red_lines() {
    let output = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .arg("--help")
        .output()
        .expect("运行 --help");
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("BB_HOME_RS"));
    assert!(text.contains("52900"));
    assert!(text.contains(".browser-bridge"));
}

#[test]
fn unknown_argument_exits_code_2() {
    let output = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .arg("--stop")
        .output()
        .expect("运行未知参数");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("未知参数"));
}

#[test]
fn rejects_real_user_home_as_state_dir() {
    let profile = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    let Some(profile) = profile else {
        return; // 无用户目录变量时跳过（不构造真实路径）。
    };
    let forbidden = PathBuf::from(profile).join(".browser-bridge");
    let output = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &forbidden)
        .output()
        .expect("运行 daemon");
    assert_eq!(output.status.code(), Some(2), "拒绝真实用户目录应 exit 2");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(".browser-bridge"),
        "stderr 应说明拒绝原因"
    );
}

// ---------------------------------------------------------------------------
// /ws 挑战-应答认证（round 49）
// ---------------------------------------------------------------------------

/// 读 HTTP 响应头（到 \r\n\r\n 为止）。
fn read_http_head(stream: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut byte = [0_u8; 1];
    while !buffer.ends_with(b"\r\n\r\n") {
        let read = stream.read(&mut byte).expect("读 HTTP 头");
        assert_eq!(read, 1, "连接提前关闭");
        buffer.push(byte[0]);
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

/// 发一个客户端文本帧（必须带 mask，服务端 decode_frame 只接受 masked）。
fn send_client_text(stream: &mut TcpStream, text: &str) {
    let frame = bb_daemon::ws::encode_frame(
        true,
        bb_daemon::ws::OpCode::Text,
        text.as_bytes(),
        Some([0x12, 0x34, 0x56, 0x78]),
    );
    stream.write_all(&frame).expect("写客户端帧");
}

/// 读一个服务端文本帧（服务端帧不带 mask）；跳过会话启动时自动下发的
/// `dialog.arm` / `tab.policy` 生命周期帧，聚焦命令断言。
fn read_server_text(stream: &mut TcpStream) -> Value {
    loop {
        let mut head = [0_u8; 2];
        stream.read_exact(&mut head).expect("读帧头");
        assert_eq!(head[0] & 0x80, 0x80, "服务端帧应 FIN");
        assert_eq!(head[1] & 0x80, 0, "服务端帧不应带 mask");
        let len = (head[1] & 0x7f) as usize;
        let length = match len {
            126 => {
                let mut two = [0_u8; 2];
                stream.read_exact(&mut two).expect("读 16 位长度");
                u16::from_be_bytes(two) as usize
            }
            127 => {
                let mut eight = [0_u8; 8];
                stream.read_exact(&mut eight).expect("读 64 位长度");
                u64::from_be_bytes(eight) as usize
            }
            value => value,
        };
        let mut payload = vec![0_u8; length];
        stream.read_exact(&mut payload).expect("读帧体");
        let frame: Value = serde_json::from_slice(&payload).expect("帧体 JSON");
        match frame.get("method").and_then(Value::as_str) {
            Some("dialog.arm") | Some("tab.policy") => continue,
            _ => return frame,
        }
    }
}

fn ws_upgrade(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("连接 daemon");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("读超时");
    let request = "GET /ws?role=extension HTTP/1.1\r\n\
        Host: 127.0.0.1\r\n\
        Upgrade: websocket\r\n\
        Connection: Upgrade\r\n\
        Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
        Sec-WebSocket-Version: 13\r\n\r\n";
    stream.write_all(request.as_bytes()).expect("写升级请求");
    let head = read_http_head(&mut stream);
    assert!(head.starts_with("HTTP/1.1 101"), "升级失败：{head}");
    stream
}

#[test]
fn ws_hello_auth_challenge_response_roundtrip() {
    let daemon = spawn_daemon("ws-auth");
    let info = daemon_info(&daemon.home);
    let created =
        post_rpc(&info, "pair.create", &json!({"label": "it"}), 5_000).expect("pair.create 应成功");
    let token = created["result"]["token"]
        .as_str()
        .expect("配对 token")
        .to_string();

    let mut stream = ws_upgrade(info.port);
    let key_id = bb_daemon::auth::auth_key_id(&token);
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello",
            "protocol": "2.0",
            "instanceId": "a1b2c3d4",
            "browserId": "browser-ws01",
            "browser": "edge",
            "authChallenge": true,
            "authKeyId": key_id,
        })
        .to_string(),
    );

    let challenge_msg = read_server_text(&mut stream);
    assert_eq!(challenge_msg["type"], "auth-challenge", "{challenge_msg}");
    assert_eq!(challenge_msg["alg"], "hmac-sha256");
    let challenge = challenge_msg["challenge"]
        .as_str()
        .expect("challenge")
        .to_string();
    assert_eq!(challenge.len(), 64);

    let proof = bb_daemon::auth::client_proof(&token, &challenge);
    send_client_text(
        &mut stream,
        &json!({"type": "auth-response", "challenge": challenge, "proof": proof}).to_string(),
    );

    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");
    assert_eq!(ack["localAuth"]["state"], "verified", "{ack}");
    assert_eq!(
        ack["serverProof"],
        bb_daemon::auth::server_proof(&token, &challenge),
        "daemon 侧也应给出双向证明"
    );
    assert_eq!(ack["instanceId"], "a1b2c3d4");
}

#[test]
fn ws_auth_rejects_unknown_key_and_bad_proof() {
    let daemon = spawn_daemon("ws-auth-neg");
    let info = daemon_info(&daemon.home);

    // 1) 未知 authKeyId：Node 语义是"按普通 hello 接受（unpaired）"，不拒绝
    // （真实 0.4.5 扩展未配对首连就是 authChallenge:true + 无/未知 keyId）
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello",
            "protocol": "2.0",
            "authChallenge": true,
            "authKeyId": "deadbeefdeadbeefdeadbeefdeadbeef",
        })
        .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");
    assert_eq!(ack["localAuth"]["state"], "unpaired", "{ack}");

    // 1b) 严格模式下同样形状 → hello-error E_PAIR_REQUIRED
    let strict_set =
        post_rpc(&info, "local.trust", &json!({"strict": true}), 5_000).expect("local.trust");
    assert_eq!(strict_set["result"]["strict"], json!(true));
    let mut strict_stream = ws_upgrade(info.port);
    send_client_text(
        &mut strict_stream,
        &json!({"type": "hello", "protocol": "2.0", "authChallenge": true}).to_string(),
    );
    let strict_error = read_server_text(&mut strict_stream);
    assert_eq!(strict_error["type"], "hello-error");
    assert_eq!(strict_error["code"], "E_PAIR_REQUIRED");
    let _ = post_rpc(&info, "local.trust", &json!({"strict": false}), 5_000);

    // 2) 正确 keyId 但错误 proof → hello-error E_AUTH_FAILED
    let created = post_rpc(&info, "pair.create", &json!({"label": "it2"}), 5_000)
        .expect("pair.create 应成功");
    let token = created["result"]["token"]
        .as_str()
        .expect("token")
        .to_string();
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello",
            "protocol": "2.0",
            "authChallenge": true,
            "authKeyId": bb_daemon::auth::auth_key_id(&token),
        })
        .to_string(),
    );
    let challenge_msg = read_server_text(&mut stream);
    let challenge = challenge_msg["challenge"].as_str().expect("challenge");
    send_client_text(
        &mut stream,
        &json!({"type": "auth-response", "challenge": challenge, "proof": "00".repeat(32)})
            .to_string(),
    );
    let error = read_server_text(&mut stream);
    assert_eq!(error["type"], "hello-error");
    assert_eq!(error["code"], "E_AUTH_FAILED");
}

#[test]
fn ws_auth_commit_activates_pending_token() {
    let daemon = spawn_daemon("ws-auth-commit");
    let info = daemon_info(&daemon.home);
    let created = post_rpc(&info, "pair.create", &json!({"label": "rotate"}), 5_000)
        .expect("pair.create 应成功");
    let code = created["result"]["code"]
        .as_str()
        .expect("code")
        .to_string();

    // 兑换出 deviceId，再 renew 拿新 token + txn
    let redeemed =
        post_rpc(&info, "pair.redeem", &json!({"code": code}), 5_000).expect("pair.redeem 应成功");
    let device_id = redeemed["result"]["deviceId"]
        .as_str()
        .expect("deviceId")
        .to_string();
    let renewed = post_rpc(&info, "pair.renew", &json!({"deviceId": device_id}), 5_000)
        .expect("pair.renew 应成功");
    let token = renewed["result"]["token"]
        .as_str()
        .expect("token")
        .to_string();
    let txn = renewed["result"]["txn"].as_str().expect("txn").to_string();

    // 用新 token 走 challenge-response
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello",
            "protocol": "2.0",
            "browserId": "inst_ws02",
            "browser": "edge",
            "authChallenge": true,
            "authKeyId": bb_daemon::auth::auth_key_id(&token),
        })
        .to_string(),
    );
    let challenge_msg = read_server_text(&mut stream);
    let challenge = challenge_msg["challenge"]
        .as_str()
        .expect("challenge")
        .to_string();
    send_client_text(
        &mut stream,
        &json!({
            "type": "auth-response",
            "challenge": challenge,
            "proof": bb_daemon::auth::client_proof(&token, &challenge),
        })
        .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");
    assert_eq!(ack["deviceStatus"], "pending", "{ack}");
    assert_eq!(ack["commitTxn"], txn, "{ack}");
    let commit_proof = bb_daemon::crypto::hmac_sha256_hex(
        token.as_bytes(),
        format!("bridgedeck-commit-v1\n{txn}").as_bytes(),
    );
    assert_eq!(ack["commitProof"], commit_proof, "{ack}");

    // auth-commit → 激活
    send_client_text(
        &mut stream,
        &json!({"type": "auth-commit", "txn": txn, "proof": commit_proof}).to_string(),
    );
    let activated = read_server_text(&mut stream);
    assert_eq!(activated["type"], "hello-ack", "{activated}");
    assert_eq!(activated["localAuth"]["state"], "verified", "{activated}");
    assert!(activated.get("deviceStatus").is_none(), "{activated}");
}

// ---------------------------------------------------------------------------
// 真实 0.4.5 扩展联调回归（round 54）
//
// 三个在真实 Edge 联调里暴露、且真实扩展行为固定下来的契约：
// 1) hello 带 `authChallenge:true` 但**没有 authKeyId**（未配对首连）必须按普通 hello 接受；
// 2) 扩展响应帧是 `{type:"res"}`（0.4.5 产品扩展），不是 `call-res`，必须能落到 pending；
// 3) `session.start` 是 daemon 本地编排（调扩展 `window.newAgent`），且后续带 session 的方法
// 必须由 daemon 把 session 解析成 `tabId` 注入给扩展。
// ---------------------------------------------------------------------------

#[test]
fn hello_with_auth_challenge_but_no_key_id_is_accepted() {
    let daemon = spawn_daemon("ws-plain-hello");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello",
            "role": "extension",
            "protocol": "2.0",
            "browser": "edge",
            "browserVersion": "158.0.0.0",
            "authChallenge": true,
        })
        .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "未配对首连必须被接受：{ack}");
    assert_eq!(ack["protocol"], "2.0");
    assert_eq!(ack["localAuth"]["state"], "unpaired");
}

fn spawn_rpc(
    info: &bb_client::DaemonInfo,
    method: &str,
    params: Value,
) -> std::thread::JoinHandle<Value> {
    let info = info.clone();
    let method = method.to_string();
    std::thread::spawn(move || {
        bb_client::post_rpc(&info, &method, &params, 5_000).expect("RPC 应返回 JSON")
    })
}

#[test]
fn session_start_orchestrates_extension_and_injects_tab_id() {
    let daemon = spawn_daemon("ws-session-start");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    // 真实扩展首连形状：authChallenge:true 无 authKeyId
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello",
            "role": "extension",
            "protocol": "2.0",
            "browser": "edge",
            "authChallenge": true,
        })
        .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");

    // daemon 本地编排 session.start → 扩展收到 window.newAgent → 回 {type:'res'}
    let starter = spawn_rpc(&info, "session.start", json!({}));
    let cmd = read_server_text(&mut stream);
    assert_eq!(
        cmd["type"], "cmd",
        "daemon 必须把 session.start 变成 window.newAgent：{cmd}"
    );
    assert_eq!(cmd["method"], "window.newAgent");
    let call_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({
            "type": "res",
            "id": call_id,
            "ok": true,
            "result": {"tabId": 4242, "windowId": 7, "url": "about:blank", "title": ""},
        })
        .to_string(),
    );
    let started = starter.join().expect("session.start 线程");
    assert_eq!(started["ok"], true, "{started}");
    let session_id = started["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();
    assert_eq!(started["result"]["tabId"], 4242);

    // 带 session 的后续方法：daemon 注入 tabId，扩展收到后才可执行
    let follower = spawn_rpc(&info, "observe", json!({"session": session_id}));
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["type"], "cmd", "{cmd}");
    assert_eq!(cmd["method"], "observe");
    assert_eq!(
        cmd["params"]["tabId"], 4242,
        "daemon 必须按 session 注入 tabId：{cmd}"
    );
    let call_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": call_id, "ok": true, "result": {"observation": "- document"}})
            .to_string(),
    );
    let observed = follower.join().expect("observe 线程");
    assert_eq!(observed["ok"], true, "{observed}");
    assert_eq!(observed["result"]["observation"], "- document");

    // session.stop 走本地实现：删记录 + 尽力关 tab（这里扩展断连，关 tab 失败不影响 stop）
    let stopped = bb_client::post_rpc(
        &info,
        "session.stop",
        &json!({"session": session_id}),
        5_000,
    )
    .expect("session.stop");
    assert_eq!(stopped["ok"], true, "{stopped}");
    assert_eq!(stopped["result"]["borrowed"], false);
    assert_eq!(stopped["result"]["handedOff"], serde_json::Value::Null);
}

// ---------------------------------------------------------------------------
// session.start --tab 借用分支 + --share 加入同 tab 会话
// ---------------------------------------------------------------------------

#[test]
fn session_start_tab_borrow_branch() {
    let daemon = spawn_daemon("ws-session-tab");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({"type": "hello", "role": "extension", "protocol": "2.0", "browser": "edge", "authChallenge": true})
            .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");

    // --tab：daemon 必须调扩展 tab.borrow（带 tabId），而不是 window.newAgent
    let starter = spawn_rpc(
        &info,
        "session.start",
        json!({"tab": 4242, "borrowConfirm": false}),
    );
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["type"], "cmd", "{cmd}");
    assert_eq!(cmd["method"], "tab.borrow", "{cmd}");
    assert_eq!(cmd["params"]["tabId"], 4242, "{cmd}");
    assert_eq!(
        cmd["params"]["confirm"], false,
        "borrowConfirm 应透传为 confirm：{cmd}"
    );
    let call_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({
            "type": "res",
            "id": call_id,
            "ok": true,
            "result": {"tabId": 4242, "windowId": 9, "url": "https://example.test/", "title": "用户页"},
        })
        .to_string(),
    );
    let started = starter.join().expect("session.start 线程");
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["result"]["borrowed"], true);
    assert_eq!(started["result"]["tabId"], 4242);
    assert_eq!(started["result"]["windowId"], 9);
    let session_id = started["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();

    // --share：加入同 tab 会话（不需要再调扩展借用）
    let shared = bb_client::post_rpc(
        &info,
        "session.start",
        &json!({"share": true, "tab": 4242}),
        5_000,
    )
    .expect("session.start --share");
    assert_eq!(shared["ok"], true, "{shared}");
    assert_eq!(shared["result"]["shared"], true);
    assert_eq!(shared["result"]["tabId"], 4242);
    assert_eq!(shared["result"]["ownerSession"], session_id);
    let shared_id = shared["result"]["sessionId"]
        .as_str()
        .expect("shared sessionId")
        .to_string();
    assert_ne!(shared_id, session_id);

    // 收尾：两个会话都能停
    let stopped =
        bb_client::post_rpc(&info, "session.stop_all", &json!({}), 5_000).expect("stop_all");
    assert_eq!(
        stopped["result"]["stopped"].as_array().map(Vec::len),
        Some(2),
        "{stopped}"
    );
}

#[test]
fn hello_protocol_version_is_validated() {
    let daemon = spawn_daemon("ws-protocol");
    let info = daemon_info(&daemon.home);

    // 1.x / 缺失 / 3.x → hello-error E_PROTOCOL_UNSUPPORTED（与 Node protocolSupported 同口径）
    for protocol in [Some("1.9"), Some("3.0"), None] {
        let mut stream = ws_upgrade(info.port);
        let mut hello = json!({"type": "hello", "role": "extension", "browser": "edge"});
        if let Some(value) = protocol {
            hello["protocol"] = json!(value);
        }
        send_client_text(&mut stream, &hello.to_string());
        let error = read_server_text(&mut stream);
        assert_eq!(
            error["type"], "hello-error",
            "protocol={protocol:?} 应被拒绝：{error}"
        );
        assert_eq!(
            error["code"], "E_PROTOCOL_UNSUPPORTED",
            "protocol={protocol:?}"
        );
    }

    // 2.x（minor 偏斜）→ 接受
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({"type": "hello", "role": "extension", "protocol": "2.3", "browser": "edge"})
            .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");
    assert_eq!(ack["instanceId"], ack["instanceId"]);
    assert_eq!(ack["localAuth"]["state"], "unpaired");
}

// ---------------------------------------------------------------------------
// P2：daemon 策略管线（队列串行 / in-flight cancel）
// ---------------------------------------------------------------------------

/// 在指定毫秒内没有可读帧时返回 true（用于断言并发命令被串行化）。
fn no_frame_within(stream: &mut TcpStream, millis: u64) -> bool {
    let previous = stream.read_timeout().ok().flatten();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(millis)));
    let mut buffer = [0_u8; 1];
    let result = stream.peek(&mut buffer);
    let _ = stream.set_read_timeout(previous);
    match result {
        Ok(0) => true,
        Ok(_) => false,
        Err(error) => matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
    }
}

fn hello_and_start_session(stream: &mut TcpStream, info: &bb_client::DaemonInfo) -> String {
    send_client_text(
        stream,
        &json!({
            "type": "hello",
            "role": "extension",
            "protocol": "2.0",
            "browser": "edge",
            "authChallenge": true,
        })
        .to_string(),
    );
    let ack = read_server_text(stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");
    let starter = spawn_rpc(info, "session.start", json!({}));
    let cmd = read_server_text(stream);
    assert_eq!(cmd["method"], "window.newAgent", "{cmd}");
    let call_id = cmd["id"].clone();
    send_client_text(
        stream,
        &json!({
            "type": "res",
            "id": call_id,
            "ok": true,
            "result": {"tabId": 4242, "windowId": 7, "url": "about:blank", "title": ""},
        })
        .to_string(),
    );
    let started = starter.join().expect("session.start 线程");
    started["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string()
}

#[test]
fn queue_serializes_same_session_commands() {
    let daemon = spawn_daemon("ws-queue");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    let first = spawn_rpc(
        &info,
        "observe",
        json!({"session": session_id, "commandId": "q1"}),
    );
    let second = spawn_rpc(
        &info,
        "observe",
        json!({"session": session_id, "commandId": "q2"}),
    );
    // 第 1 条命令先到；同一会话的第 2 条必须等第 1 条完成（daemon 串行锁）。
    let cmd1 = read_server_text(&mut stream);
    assert_eq!(cmd1["method"], "observe", "{cmd1}");
    let id1 = cmd1["id"].clone();
    assert!(
        no_frame_within(&mut stream, 400),
        "同会话并发命令不得同时下发给扩展（队列失效）：{cmd1}"
    );
    let label1 = match cmd1["params"]["commandId"].as_str() {
        Some(value) => value.to_string(),
        None => "unknown".to_string(),
    };
    send_client_text(
        &mut stream,
        &json!({
            "type": "res",
            "id": id1,
            "ok": true,
            "result": {"observation": format!("{label1}-result")},
        })
        .to_string(),
    );
    let cmd2 = read_server_text(&mut stream);
    assert_eq!(cmd2["method"], "observe", "{cmd2}");
    let id2 = cmd2["id"].clone();
    let label2 = match cmd2["params"]["commandId"].as_str() {
        Some(value) => value.to_string(),
        None => "unknown".to_string(),
    };
    send_client_text(
        &mut stream,
        &json!({
            "type": "res",
            "id": id2,
            "ok": true,
            "result": {"observation": format!("{label2}-result")},
        })
        .to_string(),
    );
    // 线程调度不保证谁先拿到会话锁：按 commandId 核对各自的回包。
    let r1 = first.join().expect("第一条");
    let r2 = second.join().expect("第二条");
    assert_eq!(r1["ok"], true, "{r1}");
    assert_eq!(r2["ok"], true, "{r2}");
    let by_command = |body: &Value, command_id: &str| -> String {
        body["result"]["observation"]
            .as_str()
            .unwrap_or(&format!("<missing:{command_id}>"))
            .to_string()
    };
    let first_label = match cmd1["params"]["commandId"].as_str() {
        Some("q1") => "q1",
        _ => "q2",
    };
    let second_label = if first_label == "q1" { "q2" } else { "q1" };
    let first_result = if first_label == "q1" {
        by_command(&r1, "q1")
    } else {
        by_command(&r2, "q2")
    };
    let second_result = if second_label == "q1" {
        by_command(&r1, "q1")
    } else {
        by_command(&r2, "q2")
    };
    assert_eq!(first_result, format!("{first_label}-result"));
    assert_eq!(second_result, format!("{second_label}-result"));

    let _ = bb_client::post_rpc(
        &info,
        "session.stop",
        &json!({"session": session_id}),
        5_000,
    );
}

#[test]
fn cancel_local_method_marks_inflight_and_returns_e_cancelled() {
    let daemon = spawn_daemon("ws-cancel");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    // 参数错误：缺 rpc_id
    let missing = bb_client::post_rpc(&info, "cancel", &json!({}), 5_000).expect("cancel");
    assert_eq!(missing["ok"], false, "{missing}");
    assert_eq!(missing["error"]["code"], "E_BAD_ARG");

    // 未命中：{cancelled:false, reason:'no-inflight'}
    let unknown =
        bb_client::post_rpc(&info, "cancel", &json!({"rpc_id": "nope"}), 5_000).expect("cancel");
    assert_eq!(unknown["ok"], true, "{unknown}");
    assert_eq!(unknown["result"]["cancelled"], false);

    // 命中：取消在途 observe（按调用方 commandId）
    let pending = spawn_rpc(
        &info,
        "observe",
        json!({"session": session_id, "commandId": "cancel-me"}),
    );
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "observe", "{cmd}");
    let observe_id = cmd["id"].clone();
    let cancelled = bb_client::post_rpc(&info, "cancel", &json!({"rpc_id": "cancel-me"}), 5_000)
        .expect("cancel");
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    assert_eq!(cancelled["result"]["cancelled"], true, "{cancelled}");

    // 扩展会先收到 daemon 转发的 cancel 帧（fire-and-forget，rpc_id=内部 call id）
    let cancel_frame = read_server_text(&mut stream);
    assert_eq!(cancel_frame["method"], "cancel", "{cancel_frame}");
    assert_eq!(
        cancel_frame["params"]["rpc_id"], observe_id,
        "cancel 帧应带内部 call id：{cancel_frame}"
    );

    // 原命令随后完成，但 daemon 统一返回 E_CANCELLED
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": observe_id, "ok": true, "result": {"observation": "late"}})
            .to_string(),
    );
    let pending = pending.join().expect("observe 线程");
    assert_eq!(pending["ok"], false, "{pending}");
    assert_eq!(pending["error"]["code"], "E_CANCELLED", "{pending}");

    let _ = bb_client::post_rpc(
        &info,
        "session.stop",
        &json!({"session": session_id}),
        5_000,
    );
}

// ---------------------------------------------------------------------------
// P3：run_log / intent WAL / probe
// ---------------------------------------------------------------------------

#[test]
fn run_log_ledger_and_probe_are_wired() {
    let daemon = spawn_daemon("ws-p3");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    // probe：扩展在线
    let probe = bb_client::post_rpc(&info, "probe", &json!({}), 5_000).expect("probe");
    assert_eq!(probe["ok"], true, "{probe}");
    assert_eq!(probe["result"]["count"], 1, "{probe}");

    // click（副作用类）：WAL committed + run log 记录
    let click = spawn_rpc(&info, "click", json!({"session": session_id, "ref": "@e1"}));
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "click", "{cmd}");
    let click_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": click_id, "ok": true, "result": {"revision": 3}}).to_string(),
    );
    let clicked = click.join().expect("click 线程");
    assert_eq!(clicked["ok"], true, "{clicked}");

    let run_log = bb_client::post_rpc(
        &info,
        "session.run_log",
        &json!({"session": session_id}),
        5_000,
    )
    .expect("run_log");
    assert_eq!(run_log["ok"], true, "{run_log}");
    assert_eq!(run_log["result"]["count"], 1, "{run_log}");
    assert_eq!(run_log["result"]["entries"][0]["method"], "click");
    assert_eq!(run_log["result"]["entries"][0]["revision"], 3);
    assert_eq!(run_log["result"]["entries"][0]["kind"], "action");
    assert_eq!(
        run_log["result"]["entries"][0]["target"]["ref"], "@e1",
        "run log 应记录目标 ref：{run_log}"
    );

    let ledger = bb_client::post_rpc(&info, "ledger.request", &json!({"action": "status"}), 5_000)
        .expect("ledger status");
    assert_eq!(ledger["ok"], true, "{ledger}");
    assert_eq!(
        ledger["result"]["result"]["counts"]["pending"], 0,
        "{ledger}"
    );
    assert_eq!(
        ledger["result"]["result"]["counts"]["terminals"], 2,
        "{ledger}"
    );

    let _ = bb_client::post_rpc(
        &info,
        "session.stop",
        &json!({"session": session_id}),
        5_000,
    );
}

#[test]
fn intent_wal_shows_pending_before_reply_and_closes_after() {
    let daemon = spawn_daemon("ws-p3-pending");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    let pending = spawn_rpc(
        &info,
        "fill",
        json!({"session": session_id, "selector": "#kw", "value": "x"}),
    );
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "fill", "{cmd}");

    // 扩展还没回包：账本里应看到 pending=1
    let ledger = bb_client::post_rpc(&info, "ledger.request", &json!({"action": "status"}), 5_000)
        .expect("ledger status");
    assert_eq!(
        ledger["result"]["result"]["counts"]["pending"], 1,
        "{ledger}"
    );
    assert_eq!(ledger["result"]["result"]["pending"][0]["method"], "fill");

    let fill_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": fill_id, "ok": false, "error": {"code": "E_ACTION_BLOCKED", "message": "blocked"}})
            .to_string(),
    );
    let filled = pending.join().expect("fill 线程");
    assert_eq!(filled["ok"], false, "{filled}");

    let ledger = bb_client::post_rpc(&info, "ledger.request", &json!({"action": "status"}), 5_000)
        .expect("ledger status");
    assert_eq!(
        ledger["result"]["result"]["counts"]["pending"], 0,
        "{ledger}"
    );
    assert_eq!(
        ledger["result"]["result"]["counts"]["terminals"], 2,
        "{ledger}"
    );

    let _ = bb_client::post_rpc(
        &info,
        "session.stop",
        &json!({"session": session_id}),
        5_000,
    );
}

#[test]
fn startup_reconcile_writes_snapshot_for_pending_intent() {
    let home = temp_dir("ws-p3-reconcile");
    fs_create_dir_all(&home);
    let poison = temp_dir("ws-p3-reconcile-poison");
    let wal_line = json!({
        "type": "intent",
        "id": "i_crash_1",
        "state": "pending",
        "method": "click",
        "session": "s1",
        "target": {"ref": "@e1"},
        "at": 1,
    })
    .to_string();
    std::fs::write(home.join("intent-wal.jsonl"), format!("{wal_line}\n")).expect("seed wal");
    let child = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &home)
        .env("BB_HOME", &poison)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 bb-daemon");
    let daemon = Daemon {
        child,
        home: home.clone(),
        poison,
    };
    wait_for_daemon_json(&daemon.home);
    // 启动对账：上一次进程留下的 dispatched 应提升为 unknown=1（pending=0）
    let snapshot: Value = serde_json::from_str(
        &std::fs::read_to_string(daemon.home.join("ledger-snapshot.json")).expect("snapshot"),
    )
    .expect("snapshot json");
    assert_eq!(snapshot["counts"]["pending"], 0, "{snapshot}");
    assert_eq!(snapshot["counts"]["unknown"], 1, "{snapshot}");
    assert_eq!(snapshot["unknown"][0]["id"], "i_crash_1");

    let info = daemon_info(&daemon.home);
    let resolved = bb_client::post_rpc(
        &info,
        "ledger.request",
        &json!({"action": "resolve", "id": "i_crash_1", "note": "manual"}),
        5_000,
    )
    .expect("ledger resolve");
    assert_eq!(resolved["ok"], true, "{resolved}");
    assert_eq!(
        resolved["result"]["result"]["counts"]["pending"], 0,
        "{resolved}"
    );
}

fn fs_create_dir_all(path: &Path) {
    std::fs::create_dir_all(path).expect("创建测试 home");
}

// ---------------------------------------------------------------------------
// P4：tab 控制权 / 租约 / 模式 / 移交
// ---------------------------------------------------------------------------

fn start_second_session(
    stream: &mut TcpStream,
    info: &bb_client::DaemonInfo,
    tab_id: u64,
) -> String {
    let starter = spawn_rpc(info, "session.start", json!({}));
    let cmd = read_server_text(stream);
    assert_eq!(cmd["method"], "window.newAgent", "{cmd}");
    let call_id = cmd["id"].clone();
    send_client_text(
        stream,
        &json!({
            "type": "res",
            "id": call_id,
            "ok": true,
            "result": {"tabId": tab_id, "windowId": 7, "url": "about:blank", "title": ""},
        })
        .to_string(),
    );
    let started = starter.join().expect("session.start 线程");
    started["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string()
}

#[test]
fn control_claim_release_mode_and_handoff() {
    let daemon = spawn_daemon("ws-control");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let s1 = hello_and_start_session(&mut stream, &info);
    let s2 = start_second_session(&mut stream, &info, 4242);

    let status1 = bb_client::post_rpc(
        &info,
        "session.control_status",
        &json!({"session": s1}),
        5_000,
    )
    .expect("status s1");
    assert_eq!(status1["ok"], true, "{status1}");
    assert_eq!(status1["result"]["holdsControl"], true, "{status1}");
    assert_eq!(status1["result"]["sessionCount"], 2, "{status1}");

    let status2 = bb_client::post_rpc(
        &info,
        "session.control_status",
        &json!({"session": s2}),
        5_000,
    )
    .expect("status s2");
    assert_eq!(status2["result"]["holdsControl"], false, "{status2}");
    assert_eq!(status2["result"]["holder"], s1, "{status2}");

    let busy = bb_client::post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": s2}),
        5_000,
    )
    .expect("claim s2");
    assert_eq!(busy["ok"], false, "{busy}");
    assert_eq!(busy["error"]["code"], "E_CONTROL_BUSY");

    let renewed = bb_client::post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": s1, "leaseMs": 60_000}),
        5_000,
    )
    .expect("renew s1");
    assert_eq!(renewed["ok"], true, "{renewed}");
    assert_eq!(renewed["result"]["renewed"], true, "{renewed}");
    assert!(
        renewed["result"]["control"]["leaseRemainingMs"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "{renewed}"
    );

    let mode = bb_client::post_rpc(
        &info,
        "session.control_mode",
        &json!({"session": s1, "mode": "shared"}),
        5_000,
    )
    .expect("mode");
    assert_eq!(mode["ok"], true, "{mode}");
    assert_eq!(mode["result"]["mode"], "shared", "{mode}");

    let released = bb_client::post_rpc(
        &info,
        "session.release_control",
        &json!({"session": s1}),
        5_000,
    )
    .expect("release");
    assert_eq!(released["ok"], true, "{released}");
    assert_eq!(released["result"]["holder"], Value::Null, "{released}");

    let acquired = bb_client::post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": s2, "leaseMs": 30_000}),
        5_000,
    )
    .expect("claim s2 now");
    assert_eq!(acquired["result"]["acquired"], true, "{acquired}");

    // primary(s1) 收回：preempted=s2
    let preempt = bb_client::post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": s1}),
        5_000,
    )
    .expect("preempt");
    assert_eq!(preempt["result"]["preempted"], s2, "{preempt}");

    // epoch 过期 → E_CONTROL_STALE
    let epoch = preempt["result"]["epoch"].as_u64().expect("epoch");
    let stale = bb_client::post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": s1, "expectEpoch": epoch.saturating_sub(1)}),
        5_000,
    )
    .expect("stale");
    assert_eq!(stale["ok"], false, "{stale}");
    assert_eq!(stale["error"]["code"], "E_CONTROL_STALE");

    let handoff = bb_client::post_rpc(
        &info,
        "session.handoff",
        &json!({"session": s1, "target": s2}),
        5_000,
    )
    .expect("handoff");
    assert_eq!(handoff["ok"], true, "{handoff}");
    assert_eq!(handoff["result"]["holder"], s2, "{handoff}");

    // 非持有者不能再释放
    let not_held = bb_client::post_rpc(
        &info,
        "session.release_control",
        &json!({"session": s1}),
        5_000,
    )
    .expect("release s1");
    assert_eq!(not_held["error"]["code"], "E_CONTROL_NOT_HELD");

    let _ = bb_client::post_rpc(&info, "session.stop", &json!({"session": s1}), 5_000);
    let _ = bb_client::post_rpc(&info, "session.stop", &json!({"session": s2}), 5_000);
}

// ---------------------------------------------------------------------------
// P5：读限流 / 本地鉴权轮换 / 升级交接
// ---------------------------------------------------------------------------

fn rpc_request(port: u16, token: &str, method: &str) -> String {
    let body = json!({"method": method, "params": {}, "timeoutMs": 5_000}).to_string();
    format!(
        "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-bridge-token: {token}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn rate_limit_returns_429_after_threshold() {
    let daemon = spawn_daemon_with_env("ws-rate", &[("BB_RPC_RATE_LIMIT_PER_MIN", "3")]);
    let info = daemon_info(&daemon.home);
    for index in 0..3 {
        let (status, body) = raw_http(
            info.port,
            &rpc_request(info.port, &daemon_token(&daemon.home), "status"),
        );
        assert_eq!(status, 200, "第 {} 次应通过：{body}", index + 1);
    }
    let (status, body) = raw_http(
        info.port,
        &rpc_request(info.port, &daemon_token(&daemon.home), "status"),
    );
    assert_eq!(status, 429, "超过阈值应 429：{body}");
    assert_eq!(body["error"]["code"], "E_RATE_LIMITED", "{body}");
    assert_eq!(body["error"]["data"]["retryAfterSeconds"], 1, "{body}");
}

#[test]
fn rotate_token_invalidates_previous_token() {
    let daemon = spawn_daemon("ws-rotate");
    let info = daemon_info(&daemon.home);
    let old_token = daemon_token(&daemon.home);
    let rotated =
        bb_client::post_rpc(&info, "daemon.rotate_token", &json!({}), 5_000).expect("rotate_token");
    assert_eq!(rotated["ok"], true, "{rotated}");
    assert_eq!(rotated["result"]["rotated"], true, "{rotated}");
    assert_eq!(
        rotated["result"]["tokenFingerprint"].as_str().map(str::len),
        Some(16),
        "{rotated}"
    );

    // 旧 token 立刻失效（401）
    let (status, body) = raw_http(info.port, &rpc_request(info.port, &old_token, "status"));
    assert_eq!(status, 401, "旧 token 应失效：{body}");
    assert_eq!(body["error"]["code"], "E_AUTH", "{body}");

    // 新 token 来自 daemon.json，必须可用
    let fresh = daemon_info(&daemon.home);
    let fresh_token = daemon_token(&daemon.home);
    assert_ne!(fresh_token, old_token, "token 应已轮换");
    let status_body = bb_client::post_rpc(&fresh, "status", &json!({}), 5_000).expect("status");
    assert_eq!(status_body["ok"], true, "{status_body}");
}

#[test]
fn handover_starts_replacement_and_old_exits() {
    let mut daemon = spawn_daemon("ws-handover");
    let info = daemon_info(&daemon.home);
    let old_token = daemon_token(&daemon.home);
    let handover =
        bb_client::post_rpc(&info, "daemon.handover", &json!({}), 5_000).expect("handover");
    assert_eq!(handover["ok"], true, "{handover}");
    let replacement_pid = handover["result"]["handover"]["replacementPid"]
        .as_u64()
        .expect("replacementPid");
    assert_eq!(handover["result"]["handover"]["port"], info.port);

    // 旧进程应在交接后退出
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Some(_status)) = daemon.child.try_wait() {
            break;
        }
        assert!(Instant::now() < deadline, "旧 daemon 20s 内未退出");
        sleep(Duration::from_millis(50));
    }

    // 替代进程接管同一端口并重写 daemon.json（pid/token 都变）
    let deadline = Instant::now() + Duration::from_secs(20);
    let fresh = loop {
        if let Ok(text) = std::fs::read_to_string(daemon_json_path(&daemon.home)) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                if value["pid"].as_u64() == Some(replacement_pid) {
                    break parse_daemon_json(&daemon_json_path(&daemon.home), &text)
                        .expect("新 daemon.json");
                }
            }
        }
        assert!(Instant::now() < deadline, "替代 daemon 20s 内未接管");
        sleep(Duration::from_millis(50));
    };
    assert_eq!(fresh.port, info.port, "必须接管同一端口");
    assert_ne!(
        daemon_token(&daemon.home),
        old_token,
        "新 daemon 应生成新 token"
    );
    let status = bb_client::post_rpc(&fresh, "status", &json!({}), 5_000).expect("status");
    assert_eq!(status["ok"], true, "{status}");

    let stopped = bb_client::post_rpc(&fresh, "daemon.stop", &json!({}), 5_000).expect("stop");
    assert_eq!(stopped["ok"], true, "{stopped}");
    let _ = daemon.child.wait();
}

// ---------------------------------------------------------------------------
// P7 深度：cooperate.sync 发放的 context_id 在动作侧校验（daemon 侧）
// ---------------------------------------------------------------------------

#[test]
fn context_from_sync_validates_and_invalidates_on_control_change() {
    let daemon = spawn_daemon("ws-context");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    // 1) cooperate.sync → 扩展返回 context_id，daemon 记录
    let sync = spawn_rpc(&info, "cooperate.sync", json!({"session": session_id}));
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "cooperate.sync", "{cmd}");
    let sync_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({
            "type": "res",
            "id": sync_id,
            "ok": true,
            "result": {"context_id": "ctx1", "observation": {"text": "- document"}},
        })
        .to_string(),
    );
    let synced = sync.join().expect("sync");
    assert_eq!(synced["ok"], true, "{synced}");

    // 2) 带正确 context 的动作应被转发
    let click = spawn_rpc(
        &info,
        "click",
        json!({"session": session_id, "ref": "@e1", "context": "ctx1"}),
    );
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "click", "{cmd}");
    assert_eq!(cmd["params"]["context"], "ctx1", "{cmd}");
    let click_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": click_id, "ok": true, "result": {}}).to_string(),
    );
    let clicked = click.join().expect("click");
    assert_eq!(clicked["ok"], true, "{clicked}");

    // 3) 未知 context → E_CONTROL_CONTEXT_INVALID（daemon 侧拒绝，不触达扩展）
    let bad = bb_client::post_rpc(
        &info,
        "click",
        &json!({"session": session_id, "ref": "@e1", "context": "ctx-unknown"}),
        5_000,
    )
    .expect("bad context");
    assert_eq!(bad["ok"], false, "{bad}");
    assert_eq!(bad["error"]["code"], "E_CONTROL_CONTEXT_INVALID", "{bad}");

    // 4) 控制权 epoch 变化后旧 context 失效
    let claimed = bb_client::post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": session_id}),
        5_000,
    )
    .expect("claim");
    assert_eq!(claimed["ok"], true, "{claimed}");
    let stale = bb_client::post_rpc(
        &info,
        "click",
        &json!({"session": session_id, "ref": "@e1", "context": "ctx1"}),
        5_000,
    )
    .expect("stale context");
    assert_eq!(stale["ok"], false, "{stale}");
    assert_eq!(
        stale["error"]["code"], "E_CONTROL_CONTEXT_INVALID",
        "{stale}"
    );

    let _ = bb_client::post_rpc(
        &info,
        "session.stop",
        &json!({"session": session_id}),
        5_000,
    );
}

// ---------------------------------------------------------------------------
// P0.1：单实例锁（自动拉起竞态/重复启动时，后到的 daemon 安静退出）
// ---------------------------------------------------------------------------

#[test]
fn second_daemon_exits_when_instance_lock_held() {
    let first = spawn_daemon("instance-lock");
    let info = daemon_info(&first.home);
    let child = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &first.home)
        .env("BB_HOME", temp_dir("instance-lock-poison"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动第二个 daemon");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut child = child;
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "第二个 daemon 应在单实例锁上快速退出"
        );
        sleep(Duration::from_millis(50));
    };
    assert!(
        status.success(),
        "拿不到锁应安静退出（exit 0），实际 {status}"
    );
    assert_eq!(
        daemon_info(&first.home).port,
        info.port,
        "第二个 daemon 不应覆盖 daemon.json"
    );
}

// ---------------------------------------------------------------------------
// P0.2：daemon 周期检查发布清单 → update-check.json（CLI 只读提示）
// ---------------------------------------------------------------------------

#[test]
fn update_check_writes_cache_and_respects_auto_off() {
    let manifest_dir = temp_dir("update-manifest");
    std::fs::create_dir_all(&manifest_dir).expect("manifest dir");
    let manifest = manifest_dir.join("release.json");
    std::fs::write(
        &manifest,
        r#"{"version":"9.9.9","artifacts":[{"platform":"windows-x64","url":"https://example.invalid/a.zip","sha256":"00"}]}"#,
    )
    .expect("写 manifest");
    let url = format!("file://{}", manifest.display());
    let daemon = spawn_daemon_with_env(
        "update-check",
        &[
            ("BB_UPDATE_CHECK_INTERVAL_MS", "150"),
            ("BB_UPDATE_MANIFEST_URL", &url),
            ("BB_AUTO_UPDATE", "off"),
        ],
    );
    let cache_path = daemon.home.join("update-check.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    let cache = loop {
        if let Ok(text) = std::fs::read_to_string(&cache_path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                break value;
            }
        }
        assert!(
            Instant::now() < deadline,
            "10s 内没有写入 update-check.json"
        );
        sleep(Duration::from_millis(50));
    };
    assert_eq!(cache["latest"], "9.9.9", "{cache}");
    assert_eq!(cache["upToDate"], false, "{cache}");
    assert_eq!(cache["auto"]["enabled"], false, "{cache}");
    assert!(cache["checkedAt"].as_u64().is_some(), "{cache}");
    let _ = std::fs::remove_dir_all(&manifest_dir);
}

// ---------------------------------------------------------------------------
// P7 续：租约仲裁（queue/preempt/自动授予）—— 两个真实 session 走 RPC
// ---------------------------------------------------------------------------

fn start_session_on_tab(
    stream: &mut TcpStream,
    info: &bb_client::DaemonInfo,
    tab_id: u64,
) -> String {
    let starter = spawn_rpc(info, "session.start", json!({}));
    let cmd = read_server_text(stream);
    assert_eq!(cmd["method"], "window.newAgent", "{cmd}");
    send_client_text(
        stream,
        &json!({
            "type": "res",
            "id": cmd["id"],
            "ok": true,
            "result": {"tabId": tab_id, "windowId": 7, "url": "about:blank", "title": ""},
        })
        .to_string(),
    );
    let started = starter.join().expect("session.start 线程");
    started["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string()
}

#[test]
fn lease_queue_arbitration_over_rpc() {
    let daemon = spawn_daemon("lease-queue");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    send_client_text(
        &mut stream,
        &json!({
            "type": "hello", "role": "extension", "protocol": "2.0",
            "browser": "edge", "authChallenge": true,
        })
        .to_string(),
    );
    let ack = read_server_text(&mut stream);
    assert_eq!(ack["type"], "hello-ack", "{ack}");

    let session_a = start_session_on_tab(&mut stream, &info, 4242);
    let session_b = start_session_on_tab(&mut stream, &info, 4242);

    // A 先拿控制权。
    let claimed = post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": session_a}),
        5_000,
    )
    .expect("claim A");
    assert_eq!(claimed["ok"], true, "{claimed}");

    // B 默认 busy。
    let busy = post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": session_b}),
        5_000,
    )
    .expect("claim B");
    assert_eq!(busy["ok"], false, "{busy}");
    assert_eq!(busy["error"]["code"], "E_CONTROL_BUSY", "{busy}");

    // B queue=true → 入队。
    let queued = post_rpc(
        &info,
        "session.claim_control",
        &json!({"session": session_b, "queue": true}),
        5_000,
    )
    .expect("queue B");
    assert_eq!(queued["ok"], true, "{queued}");
    assert_eq!(queued["result"]["queued"], true, "{queued}");

    // A 释放 → 自动授予 B。
    let released = post_rpc(
        &info,
        "session.release_control",
        &json!({"session": session_a}),
        5_000,
    )
    .expect("release A");
    assert_eq!(released["ok"], true, "{released}");
    assert_eq!(released["result"]["grantedTo"], session_b, "{released}");

    let status = post_rpc(
        &info,
        "session.control_status",
        &json!({"session": session_b}),
        5_000,
    )
    .expect("status B");
    assert_eq!(status["result"]["holdsControl"], true, "{status}");
    assert_eq!(status["result"]["holder"], session_b, "{status}");
}

#[test]
fn queue_respects_priority() {
    let daemon = spawn_daemon("ws-queue-priority");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    let first = spawn_rpc(
        &info,
        "observe",
        json!({"session": session_id, "commandId": "a"}),
    );
    let cmd_a = read_server_text(&mut stream);
    assert_eq!(cmd_a["params"]["commandId"], "a", "{cmd_a}");

    let low = spawn_rpc(
        &info,
        "observe",
        json!({"session": session_id, "commandId": "c-low", "priority": 1}),
    );
    let high = spawn_rpc(
        &info,
        "observe",
        json!({"session": session_id, "commandId": "b-high", "priority": 9}),
    );
    // 等两个后续命令都进入队列（daemon 侧没有观测接口，用固定等待避免竞态）。
    sleep(Duration::from_millis(150));

    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": cmd_a["id"], "ok": true, "result": {"observation": "- a"}})
            .to_string(),
    );
    first.join().expect("first");

    // 高优先级应先被派发。
    let next = read_server_text(&mut stream);
    assert_eq!(next["params"]["commandId"], "b-high", "{next}");
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": next["id"], "ok": true, "result": {"observation": "- b"}})
            .to_string(),
    );
    high.join().expect("high");
    let after = read_server_text(&mut stream);
    assert_eq!(after["params"]["commandId"], "c-low", "{after}");
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": after["id"], "ok": true, "result": {"observation": "- c"}})
            .to_string(),
    );
    low.join().expect("low");
}

#[test]
fn wal_pending_survives_daemon_crash() {
    let mut first = spawn_daemon("wal-crash");
    let info = daemon_info(&first.home);
    let mut stream = ws_upgrade(info.port);
    let session_id = hello_and_start_session(&mut stream, &info);

    // 发一个副作用动作：daemon 在转发前写 pending 意图；故意不回包后杀 daemon。
    let _pending = spawn_rpc(&info, "click", json!({"session": session_id, "ref": "@e1"}));
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "click", "{cmd}");
    let wal_path = first.home.join("intent-wal.jsonl");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let text = std::fs::read_to_string(&wal_path).unwrap_or_default();
        if text.contains("\"state\":\"dispatched\"") {
            break;
        }
        assert!(Instant::now() < deadline, "dispatched 意图未写入 WAL");
        sleep(Duration::from_millis(20));
    }
    first.child.kill().expect("kill daemon");
    let _ = first.child.wait();
    // 不 join：被杀 daemon 的连接会自行报错，避免测试等待卡住。

    // 重启同一 home：启动对账/压缩后 pending 仍应可查、可人工 resolve。
    let home = first.home.clone();
    let _ = std::fs::remove_file(home.join("daemon.json"));
    let child = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &home)
        .env("BB_HOME", home.join("poison"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("重启 daemon");
    let info2 = {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(text) = std::fs::read_to_string(home.join("daemon.json")) {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    break bb_client::parse_daemon_json(&home.join("daemon.json"), &text)
                        .unwrap_or_else(|_| panic!("daemon.json: {value}"));
                }
            }
            assert!(Instant::now() < deadline, "重启 daemon 未就绪");
            sleep(Duration::from_millis(50));
        }
    };
    // 重启后：同一 tab 的借用先被 WAL 闸门拦住（unknown 未对账）。
    let mut stream2 = ws_upgrade(info2.port);
    send_client_text(
        &mut stream2,
        &json!({"type": "hello", "role": "extension", "protocol": "2.0", "browser": "edge", "authChallenge": true})
            .to_string(),
    );
    let ack = read_server_text(&mut stream2);
    assert_eq!(ack["type"], "hello-ack", "{ack}");
    let blocked = post_rpc(
        &info2,
        "session.start",
        &json!({"tab": 4242, "borrowConfirm": false}),
        5_000,
    )
    .expect("session.start 被闸门拒绝");
    assert_eq!(blocked["ok"], false, "{blocked}");
    assert_eq!(blocked["error"]["code"], "E_ACTION_BLOCKED", "{blocked}");
    let blocked_reason = blocked
        .pointer("/data/reason")
        .or_else(|| blocked.pointer("/error/data/reason"))
        .and_then(Value::as_str);
    assert_eq!(blocked_reason, Some("uncertain_prior_effect"), "{blocked}");

    let status = post_rpc(
        &info2,
        "ledger.request",
        &json!({"action": "status"}),
        5_000,
    )
    .expect("ledger status");
    let unknown_rows = status
        .pointer("/result/result/unknown")
        .or_else(|| status.pointer("/result/unknown"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert_eq!(unknown_rows.len(), 1, "崩溃遗留应提升为 unknown：{status}");
    let pending_count = status
        .pointer("/result/result/counts/pending")
        .or_else(|| status.pointer("/result/counts/pending"))
        .and_then(Value::as_u64);
    assert_eq!(pending_count, Some(0), "重启后不再算 pending：{status}");
    let id = unknown_rows[0]["id"].as_str().expect("id").to_string();
    let resolved = post_rpc(
        &info2,
        "ledger.request",
        &json!({"action": "resolve", "id": id, "note": "crash-recovery-test"}),
        5_000,
    )
    .expect("resolve");
    let unknown_after = resolved
        .pointer("/result/result/counts/unknown")
        .or_else(|| resolved.pointer("/result/counts/unknown"))
        .and_then(Value::as_u64);
    assert_eq!(unknown_after, Some(0), "{resolved}");

    // resolve 之后放行：借用请求应真正到达扩展。
    let starter = spawn_rpc(
        &info2,
        "session.start",
        json!({"tab": 4242, "borrowConfirm": false}),
    );
    let cmd = read_server_text(&mut stream2);
    assert_eq!(cmd["method"], "tab.borrow", "{cmd}");
    let call_id = cmd["id"].clone();
    send_client_text(
        &mut stream2,
        &json!({
            "type": "res",
            "id": call_id,
            "ok": true,
            "result": {"tabId": 4242, "windowId": 3, "url": "https://example.test/", "title": "t"},
        })
        .to_string(),
    );
    let started = starter.join().expect("session.start 线程");
    assert_eq!(started["ok"], true, "resolve 后应恢复借用：{started}");
    let mut child = child;
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn policy_fields_input_assertions() {
    let daemon = spawn_daemon("policy-fields");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session = hello_and_start_session(&mut stream, &info);

    // 1) expect 不满足：daemon 先向扩展 read，再拒绝 click（E_EXPECT_FAILED）。
    let mismatch = spawn_rpc(
        &info,
        "click",
        json!({"session": session, "ref": "@e1", "expect": [{"target": "@e1", "field": "text", "equals": "want"}]}),
    );
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "read", "{cmd}");
    let read_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": read_id, "ok": true, "result": {"fields": [{"v": "actual"}]}})
            .to_string(),
    );
    let body = mismatch.join().expect("expect 断言线程");
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(body["error"]["code"], "E_EXPECT_FAILED", "{body}");
    assert_eq!(body["data"]["reason"], "expect_failed", "{body}");

    // 2) expect 满足：read 通过后 click 正常转发。
    let matched = spawn_rpc(
        &info,
        "click",
        json!({"session": session, "ref": "@e1", "expect": [{"target": "@e1", "field": "text", "equals": "actual"}]}),
    );
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "read", "{cmd}");
    let read_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": read_id, "ok": true, "result": {"fields": [{"v": "actual"}]}})
            .to_string(),
    );
    let click = read_server_text(&mut stream);
    assert_eq!(click["method"], "click", "{click}");
    let click_id = click["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": click_id, "ok": true, "result": {}}).to_string(),
    );
    let body = matched.join().expect("expect 通过线程");
    assert_eq!(body["ok"], true, "{body}");

    // 3) dependsOn 引用未签发 observation → E_CONTEXT_REQUIRED（不触达扩展）。
    let depends = post_rpc(
        &info,
        "click",
        &json!({"session": session, "ref": "@e1", "dependsOn": ["obs-nope"]}),
        5_000,
    )
    .expect("dependsOn");
    assert_eq!(depends["ok"], false, "{depends}");
    assert_eq!(depends["error"]["code"], "E_CONTEXT_REQUIRED", "{depends}");
    assert_eq!(depends["data"]["reason"], "depends_on_unknown", "{depends}");

    // 4) cooperate.sync 签发 observation；携带它的一次动作成功，重复使用被拒。
    let sync = spawn_rpc(&info, "cooperate.sync", json!({"session": session}));
    let cmd = read_server_text(&mut stream);
    assert_eq!(cmd["method"], "cooperate.sync", "{cmd}");
    let sync_id = cmd["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": sync_id, "ok": true,
                "result": {"context_id": "ctx-policy-1", "observation_id": "obs-policy-1"}})
        .to_string(),
    );
    let synced = sync.join().expect("sync 线程");
    assert_eq!(synced["ok"], true, "{synced}");

    let first = spawn_rpc(
        &info,
        "click",
        json!({"session": session, "ref": "@e1", "observation": "obs-policy-1"}),
    );
    let click = read_server_text(&mut stream);
    assert_eq!(click["method"], "click", "{click}");
    let click_id = click["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": click_id, "ok": true, "result": {}}).to_string(),
    );
    let first_body = first.join().expect("observation 首次线程");
    assert_eq!(first_body["ok"], true, "{first_body}");

    let reuse = post_rpc(
        &info,
        "click",
        &json!({"session": session, "ref": "@e1", "observation": "obs-policy-1"}),
        5_000,
    )
    .expect("observation 复用");
    assert_eq!(reuse["ok"], false, "{reuse}");
    assert_eq!(reuse["error"]["code"], "E_OBSERVATION_STALE", "{reuse}");
    assert_eq!(reuse["data"]["reason"], "observation_consumed", "{reuse}");
}

#[test]
fn plan_refs_block_action_when_stale() {
    let daemon = spawn_daemon("plan-refs");
    let info = daemon_info(&daemon.home);
    let mut stream = ws_upgrade(info.port);
    let session = hello_and_start_session(&mut stream, &info);

    // stale：refs.negotiate 报 ok:false → E_STALE_REF，且 click 不得发到扩展。
    let stale = spawn_rpc(
        &info,
        "click",
        json!({"session": session, "ref": "@e1", "planRefs": ["r-bad"]}),
    );
    let negotiate = read_server_text(&mut stream);
    assert_eq!(negotiate["method"], "refs.negotiate", "{negotiate}");
    let id = negotiate["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": id, "ok": true, "result": {"refs": [{"ref": "r-bad", "ok": false}]}})
            .to_string(),
    );
    let body = stale.join().expect("stale 线程");
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(body["error"]["code"], "E_STALE_REF", "{body}");
    assert_eq!(body["data"]["reason"], "plan_ref_stale", "{body}");

    // ok：refs 仍有效 → 动作继续转发。
    let fresh = spawn_rpc(
        &info,
        "click",
        json!({"session": session, "ref": "@e1", "planRefs": ["r-good"]}),
    );
    let negotiate = read_server_text(&mut stream);
    assert_eq!(negotiate["method"], "refs.negotiate", "{negotiate}");
    let id = negotiate["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": id, "ok": true, "result": {"refs": [{"ref": "r-good", "ok": true}]}})
            .to_string(),
    );
    let click = read_server_text(&mut stream);
    assert_eq!(click["method"], "click", "{click}");
    assert!(
        click["params"].get("planRefs").is_none(),
        "planRefs 是 daemon 侧参数，不应转发：{click}"
    );
    let id = click["id"].clone();
    send_client_text(
        &mut stream,
        &json!({"type": "res", "id": id, "ok": true, "result": {}}).to_string(),
    );
    let body = fresh.join().expect("fresh 线程");
    assert_eq!(body["ok"], true, "{body}");
}

#[test]
fn daemon_json_declares_protocol_and_features() {
    let daemon = spawn_daemon("protocol");
    let info = daemon_info(&daemon.home);
    assert_eq!(
        info.protocol_version(),
        Some("2.0"),
        "daemon.json 应声明 protocolVersion"
    );
    assert!(
        info.supports_feature("lease-v2"),
        "features 应包含 lease-v2：{:?}",
        info.features
    );
    assert!(info.supports_feature("queue-v1"), "{:?}", info.features);
}
