//! P1 远程 TLS 入口集成测试：真实 daemon 二进制 + TLS 客户端 + 配对令牌 + 限流。
//!
//! 证据目标：
//! 1. `BB_REMOTE_PORT` 开启后 daemon 监听 wss（落 `remote/remote.json`，含证书指纹）；
//! 2. `GET /health` 远程可探测（不需要令牌）；
//! 3. `POST /rpc` 无令牌 → 401；带配对令牌 → 200 且业务结果正确；
//! 4. 连续失败认证触发 429（限流），窗口内合法令牌也被拦截。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use bb_client::{parse_daemon_json, post_rpc};

const WAIT_TIMEOUT: Duration = Duration::from_secs(20);

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("bb-remote-it-{tag}-{}-{stamp}", std::process::id()))
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定临时端口");
    listener.local_addr().expect("地址").port()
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
        if let Ok(text) = std::fs::read_to_string(self.home.join("daemon.err")) {
            if !text.trim().is_empty() {
                eprintln!("--- daemon stderr ---\n{text}");
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
        let _ = std::fs::remove_dir_all(&self.poison);
    }
}

fn wait_remote_json(home: &Path) -> Value {
    let path = home.join("remote").join("remote.json");
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                return value;
            }
        }
        assert!(
            Instant::now() < deadline,
            "20s 内没有读到 remote.json（{}）",
            path.display()
        );
        sleep(Duration::from_millis(50));
    }
}

fn spawn_daemon(tag: &str, remote_port: u16, max_failures: usize) -> Daemon {
    let home = temp_dir(tag);
    std::fs::create_dir_all(&home).expect("创建测试 home");
    let poison = temp_dir(&format!("{tag}-poison"));
    let child = Command::new(env!("CARGO_BIN_EXE_bb-daemon"))
        .args(["--port", "0", "--foreground"])
        .env("BB_HOME_RS", &home)
        .env("BB_HOME", &poison)
        .env("BB_REMOTE_PORT", remote_port.to_string())
        .env("BB_REMOTE_BIND", "127.0.0.1")
        .env("BB_REMOTE_MAX_FAILURES", max_failures.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            std::fs::File::create(home.join("daemon.err")).expect("daemon.err"),
        ))
        .spawn()
        .expect("启动 bb-daemon 失败");
    let daemon = Daemon {
        child,
        home,
        poison,
    };
    wait_remote_json(&daemon.home);
    daemon
}

fn local_rpc(daemon: &Daemon, method: &str, params: Value) -> Value {
    let path = daemon.home.join("daemon.json");
    let text = std::fs::read_to_string(&path).expect("读 daemon.json");
    let info = parse_daemon_json(&path, &text).expect("解析 daemon.json");
    post_rpc(&info, method, &params, 5_000).expect("本地 RPC 返回 JSON")
}

fn read_http_response(tls: &mut impl Read) -> Vec<u8> {
    let mut response = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match tls.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => response.extend_from_slice(&chunk[..read]),
            Err(error)
                if error.kind() == std::io::ErrorKind::UnexpectedEof && !response.is_empty() =>
            {
                break;
            }
            Err(error) => panic!("读响应失败：{error}"),
        }
    }
    response
}

/// 发起一次远程 TLS HTTP 请求，返回 (status, json body)。
fn tls_request(
    port: u16,
    cert_der: &[u8],
    token: Option<&str>,
    method: &str,
    params: Value,
) -> (u16, Value) {
    let connector = bb_daemon::tls::TlsConnector::trusting(cert_der).expect("TLS 客户端");
    let stream = TcpStream::connect(("127.0.0.1", port)).expect("连接远程入口");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("读超时");
    let mut tls = connector.connect("localhost", stream).expect("TLS 握手");
    let body = json!({"method": method, "params": params}).to_string();
    let mut head = format!(
        "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    if let Some(token) = token {
        head.push_str(&format!("x-bridge-token: {token}\r\n"));
    }
    head.push_str("\r\n");
    tls.write_all(head.as_bytes()).expect("写请求头");
    tls.write_all(body.as_bytes()).expect("写请求体");
    tls.flush().expect("flush");
    let response = read_http_response(&mut tls);
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text.split_once("\r\n\r\n").expect("响应头/体分隔");
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .expect("状态码");
    (status, serde_json::from_str(body).expect("响应体 JSON"))
}

fn health(port: u16, cert_der: &[u8]) -> (u16, Value) {
    let connector = bb_daemon::tls::TlsConnector::trusting(cert_der).expect("TLS 客户端");
    let stream = TcpStream::connect(("127.0.0.1", port)).expect("连接远程入口");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("读超时");
    let mut tls = connector.connect("localhost", stream).expect("TLS 握手");
    tls.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nconnection: close\r\n\r\n")
        .expect("写请求");
    tls.flush().expect("flush");
    let response = read_http_response(&mut tls);
    let text = String::from_utf8_lossy(&response);
    let (head, body) = text.split_once("\r\n\r\n").expect("响应头/体分隔");
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .expect("状态码");
    (status, serde_json::from_str(body).expect("响应体 JSON"))
}

#[test]
fn remote_tls_requires_pairing_token_and_rate_limits() {
    let remote_port = free_port();
    let daemon = spawn_daemon("remote", remote_port, 3);
    let remote = wait_remote_json(&daemon.home);
    let port = remote["port"].as_u64().expect("remote port") as u16;
    let fingerprint = remote["fingerprint"].as_str().expect("fingerprint");
    assert_eq!(fingerprint.len(), 64, "证书指纹应为 SHA-256 hex");
    let cert_der = std::fs::read(daemon.home.join("remote").join("identity.cert.der"))
        .expect("读取自签证书 DER");

    // 1) 远程 /health 不需要令牌
    let (status, body) = health(port, &cert_der);
    assert_eq!(status, 200, "health：{body}");
    assert_eq!(body["remote"], true);

    // 2) 无令牌 / 错令牌 → 401
    let (status, body) = tls_request(port, &cert_der, None, "status", json!({}));
    assert_eq!(status, 401, "无令牌应 401：{body}");
    assert_eq!(body["error"]["code"], "E_AUTH");
    let (status, _) = tls_request(port, &cert_der, Some("wrong-token"), "status", json!({}));
    assert_eq!(status, 401, "错令牌应 401");

    // 3) 本机配对令牌 → 远程 /rpc 可用
    let pairing = local_rpc(&daemon, "pair.create", json!({}));
    assert_eq!(pairing["ok"], true, "pair.create：{pairing}");
    let token = pairing["result"]["token"].as_str().expect("pair token");
    let (status, body) = tls_request(port, &cert_der, Some(token), "status", json!({}));
    assert_eq!(status, 200, "配对令牌应可远程调用：{body}");
    assert_eq!(body["ok"], true, "status body：{body}");

    // 4) 连续失败触发 429；窗口内合法令牌也被拦截
    let mut limited = false;
    for _ in 0..3 {
        let (status, _) = tls_request(port, &cert_der, Some("bad"), "status", json!({}));
        if status == 429 {
            limited = true;
        }
    }
    assert!(limited, "连续失败应触发 429 限流");
    let (status, body) = tls_request(port, &cert_der, Some(token), "status", json!({}));
    assert_eq!(status, 429, "限流窗口内合法令牌也应被拦截：{body}");
    assert_eq!(body["error"]["code"], "E_RATE_LIMITED");

    let stopped = local_rpc(&daemon, "daemon.stop", json!({}));
    assert_eq!(stopped["ok"], true);
}
