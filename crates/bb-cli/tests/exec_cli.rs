//! P6 集成测试：`bb-cli exec` 通过真实 daemon（假扩展）执行 `evaluate`。
//!
//! Node 的 exec 是本地 JS 沙箱；Rust 版把脚本发到页面执行（见 `exec_cmd.rs` 文档）。
//! 这里验证 CLI → daemon → 扩展 → 回包的完整链路与 `{result, logs}` 信封。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const WAIT_TIMEOUT: Duration = Duration::from_secs(25);

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("bb-cli-exec-{tag}-{}-{stamp}", std::process::id()))
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    listener.local_addr().expect("addr").port()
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

fn wait_json(path: &Path) -> Value {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                return value;
            }
        }
        assert!(Instant::now() < deadline, "{} 未出现", path.display());
        sleep(Duration::from_millis(50));
    }
}

/// 最小 WebSocket 客户端（只支持本测试用到的文本帧）。
struct Ws {
    stream: TcpStream,
}

impl Ws {
    fn connect(port: u16) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("ws 连接");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        let request = "GET /ws?role=extension HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
        stream.write_all(request.as_bytes()).expect("upgrade");
        let mut buffer = [0_u8; 1024];
        let read = stream.read(&mut buffer).expect("upgrade resp");
        assert!(
            String::from_utf8_lossy(&buffer[..read]).contains("101"),
            "WS 升级失败"
        );
        Self { stream }
    }

    /// 客户端 → 服务端帧必须掩码（RFC 6455）。
    fn send_json(&mut self, value: &Value) {
        let bytes = value.to_string().into_bytes();
        let mask = [0x37_u8, 0xfa, 0x21, 0x3d];
        let mut frame = vec![0x81];
        if bytes.len() < 126 {
            frame.push(0x80 | bytes.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (index, byte) in bytes.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        self.stream.write_all(&frame).expect("写帧");
    }

    fn read_frame(&mut self) -> (u8, Vec<u8>) {
        loop {
            let mut head = [0_u8; 2];
            self.stream.read_exact(&mut head).expect("帧头");
            let opcode = head[0] & 0x0f;
            let len = match head[1] & 0x7f {
                126 => {
                    let mut ext = [0_u8; 2];
                    self.stream.read_exact(&mut ext).expect("长度");
                    u16::from_be_bytes(ext) as usize
                }
                127 => {
                    let mut ext = [0_u8; 8];
                    self.stream.read_exact(&mut ext).expect("长度");
                    u64::from_be_bytes(ext) as usize
                }
                value => value as usize,
            };
            let mut payload = vec![0_u8; len];
            if len > 0 {
                self.stream.read_exact(&mut payload).expect("载荷");
            }
            match opcode {
                0x9 => {
                    let mask = [0x5a_u8, 0x1c, 0x77, 0x02];
                    let mut pong = vec![0x8a];
                    if len < 126 {
                        pong.push(0x80 | len as u8);
                    } else {
                        pong.push(0x80 | 126);
                        pong.extend_from_slice(&(len as u16).to_be_bytes());
                    }
                    pong.extend_from_slice(&mask);
                    for (index, byte) in payload.iter().enumerate() {
                        pong.push(byte ^ mask[index % 4]);
                    }
                    let _ = self.stream.write_all(&pong);
                }
                0x8 => panic!("daemon 关闭了 WebSocket"),
                0xa => {}
                _ => return (opcode, payload),
            }
        }
    }

    fn read_json(&mut self) -> Value {
        let (opcode, payload) = self.read_frame();
        assert_eq!(opcode, 1, "期望 text 帧");
        serde_json::from_slice(&payload).expect("JSON")
    }
}

#[test]
fn exec_sends_script_to_page_and_returns_result_envelope() {
    let Some(daemon_bin) = workspace_binary("bb-daemon") else {
        eprintln!("跳过：找不到 bb-daemon 二进制");
        return;
    };
    let cli_bin = PathBuf::from(env!("CARGO_BIN_EXE_bb-cli"));
    let home = temp_dir("home");
    let poison = temp_dir("poison");
    std::fs::create_dir_all(&home).expect("home");
    let port = free_port();
    let log = std::fs::File::create(home.join("daemon.err")).expect("log");
    let child = Command::new(&daemon_bin)
        .args(["--port", &port.to_string(), "--foreground"])
        .env("BB_HOME_RS", &home)
        .env("BB_HOME", &poison)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()
        .expect("启动 daemon");
    let daemon = Daemon {
        child,
        home: home.clone(),
        poison,
    };
    wait_json(&daemon.home.join("daemon.json"));

    let mut ws = Ws::connect(port);
    ws.send_json(&json!({
        "type": "hello",
        "role": "extension",
        "protocol": "2.0",
        "browser": "edge",
        "authChallenge": true,
    }));
    let ack = ws.read_json();
    assert_eq!(ack["type"], "hello-ack", "{ack}");

    // session.start → window.newAgent → 登记会话
    let mut starter = Command::new(&cli_bin);
    let starter = starter
        .args(["session", "start", "--json"])
        .env("BB_HOME", &home)
        .env("BB_PORT", port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 session start");
    let cmd = ws.read_json();
    assert_eq!(cmd["method"], "window.newAgent", "{cmd}");
    ws.send_json(&json!({
        "type": "res",
        "id": cmd["id"],
        "ok": true,
        "result": {"tabId": 4242, "windowId": 7, "url": "about:blank", "title": ""},
    }));
    let output = starter.wait_with_output().expect("等待 session start");
    assert!(
        output.status.success(),
        "session start 失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let started: Value = serde_json::from_str(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or("{}"),
    )
    .expect("session start JSON");
    let session = started["result"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();

    // exec --code：扩展收到 evaluate，回结果
    let mut exec = Command::new(&cli_bin);
    let exec = exec
        .args([
            "exec",
            "--code",
            "document.title",
            "--session",
            &session,
            "--json",
        ])
        .env("BB_HOME", &home)
        .env("BB_PORT", port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 exec");
    // 会话建立后 daemon 会先发 dialog.arm（对齐 Node session-start，queue:true）；
    // 假扩展按 fire-and-forget 回 ok，然后继续等 evaluate。
    let mut cmd = ws.read_json();
    while cmd["method"] == "dialog.arm" {
        ws.send_json(&json!({
            "type": "res",
            "id": cmd["id"],
            "ok": true,
            "result": {"armed": true},
        }));
        cmd = ws.read_json();
    }
    assert_eq!(cmd["method"], "evaluate", "{cmd}");
    assert_eq!(cmd["params"]["expression"], "document.title", "{cmd}");
    ws.send_json(&json!({
        "type": "res",
        "id": cmd["id"],
        "ok": true,
        "result": {"result": "BridgeDeck", "type": "string"},
    }));
    let output = exec.wait_with_output().expect("等待 exec");
    assert!(
        output.status.success(),
        "exec 失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body: Value = serde_json::from_str(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or("{}"),
    )
    .expect("exec JSON");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["result"]["logs"], json!([]));
    assert_eq!(body["result"]["result"]["result"], "BridgeDeck", "{body}");
}
