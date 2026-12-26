//! `__firefox-enhance`：Firefox Enhanced Mode 的单文件 Rust helper（std-only，无 Node 依赖）。
//!
//! 职责与 `tools/firefox-enhance.mjs` 对齐：
//! 1. 启动 Firefox（临时 profile + RemoteAgent 端口）；
//! 2. 经 BiDi `webExtension.install` 安装 XPI，再建立独占 BiDi 会话；
//! 3. 在 proxy 端口提供本地 HTTP + WebSocket 代理（扩展只连本机回环）；
//! 4. `/native-video/start|stop`：BiDi 文件式 screencast + 本地文件回读。
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

struct Args {
    values: HashMap<String, String>,
    flags: Vec<String>,
}

impl Args {
    fn parse(raw: &[String]) -> Self {
        let mut values = HashMap::new();
        let mut flags = Vec::new();
        let mut index = 0;
        while index < raw.len() {
            let arg = &raw[index];
            if let Some(name) = arg.strip_prefix("--") {
                let next = raw.get(index + 1);
                if next.is_some_and(|value| !value.starts_with("--")) {
                    values.insert(name.to_string(), next.cloned().unwrap_or_default());
                    index += 2;
                    continue;
                }
                flags.push(name.to_string());
            }
            index += 1;
        }
        Self { values, flags }
    }
    fn text(&self, name: &str, fallback: &str) -> String {
        self.values.get(name).cloned().unwrap_or_else(|| fallback.to_string())
    }
    fn port(&self, name: &str, fallback: u16) -> u16 {
        self.values.get(name).and_then(|v| v.parse::<u16>().ok()).unwrap_or(fallback)
    }
    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i] as u32;
        let b1 = if i + 1 < data.len() { data[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] as u32 } else { 0 };
        out.push(TABLE[((b0 >> 2) & 0x3f) as usize] as char);
        out.push(TABLE[(((b0 << 4) | (b1 >> 4)) & 0x3f) as usize] as char);
        if i + 1 < data.len() { out.push(TABLE[(((b1 << 2) | (b2 >> 6)) & 0x3f) as usize] as char); } else { out.push('='); }
        if i + 2 < data.len() { out.push(TABLE[(b2 & 0x3f) as usize] as char); } else { out.push('='); }
        i += 3;
    }
    out
}

fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut data = input.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 { data.push(0); }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, value) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    out
}

fn read_exact_into(stream: &mut TcpStream, buffer: &mut [u8]) -> std::io::Result<()> {
    stream.read_exact(buffer)
}

fn read_http_head(stream: &mut TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut byte = [0u8; 1];
    while buffer.len() < 65536 {
        read_exact_into(stream, &mut byte)?;
        buffer.push(byte[0]);
        if buffer.ends_with(b"\r\n\r\n") { break; }
    }
    let position = buffer.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buffer.len());
    let head = String::from_utf8_lossy(&buffer[..position]).to_string();
    let rest = buffer[position..].to_vec();
    Ok((head, rest))
}

fn write_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8], masked: bool) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(14);
    header.push(0x80 | (opcode & 0x0f));
    let mask_bit = if masked { 0x80u8 } else { 0u8 };
    let len = payload.len();
    if len < 126 {
        header.push(mask_bit | (len as u8));
    } else if len < 65536 {
        header.push(mask_bit | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(mask_bit | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if masked {
        let key = [0x12u8, 0x34, 0x56, 0x78];
        header.extend_from_slice(&key);
        stream.write_all(&header)?;
        let mut data = payload.to_vec();
        for (i, b) in data.iter_mut().enumerate() { *b ^= key[i % 4]; }
        stream.write_all(&data)?;
    } else {
        stream.write_all(&header)?;
        stream.write_all(payload)?;
    }
    stream.flush()
}

fn read_ws_frame(stream: &mut TcpStream) -> Option<(u8, bool, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).ok()?;
    let fin = (head[0] & 0x80) != 0;
    let opcode = head[0] & 0x0f;
    let masked = (head[1] & 0x80) != 0;
    let mut len = (head[1] & 0x7f) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).ok()?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).ok()?;
        len = u64::from_be_bytes(ext);
    }
    if len > 64 * 1024 * 1024 { return None; }
    let mut key = [0u8; 4];
    if masked { stream.read_exact(&mut key).ok()?; }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).ok()?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() { *b ^= key[i % 4]; }
    }
    Some((opcode, fin, payload))
}

fn read_ws_message(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut message = Vec::new();
    loop {
        let (opcode, fin, payload) = read_ws_frame(stream)?;
        match opcode {
            0x1 | 0x2 | 0x0 => {
                message.extend_from_slice(&payload);
                if fin { return Some(message); }
            }
            0x8 => return None,
            0x9 => {
                let _ = write_ws_frame(stream, 0xA, &payload, false);
            }
            0xA => {}
            _ => {}
        }
    }
}

struct Remote {
    writer: Mutex<TcpStream>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Value>>>,
    next_id: AtomicU64,
}

impl Remote {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let text = json!({"id": id, "method": method, "params": params}).to_string();
        {
            let mut writer = self.writer.lock().unwrap();
            write_ws_frame(&mut writer, 0x1, text.as_bytes(), true).map_err(|e| e.to_string())?;
        }
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(value) => {
                if value.get("type").and_then(Value::as_str) == Some("error") {
                    Err(format!("{}", value.get("error").cloned().unwrap_or(Value::Null)))
                } else {
                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                }
            }
            Err(_) => Err(format!("BiDi 超时：{method}")),
        }
    }
}

fn ws_client_connect(port: u16) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("连接 RemoteAgent 失败：{e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
    let request = format!("GET /session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let (head, _) = read_http_head(&mut stream).map_err(|e| e.to_string())?;
    if !head.to_lowercase().contains("101") {
        return Err(format!("RemoteAgent WS 握手失败：{}", head.lines().next().unwrap_or("")));
    }
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    Ok(stream)
}

/// 安装阶段：一次性会话装 XPI，装完释放。
fn install_xpi(port: u16, xpi: &Path) -> Result<(), String> {
    let mut stream = ws_client_connect(port)?;
    let send_call = |stream: &mut TcpStream, id: u64, method: &str, params: Value| -> Result<Value, String> {
        let text = json!({"id": id, "method": method, "params": params}).to_string();
        write_ws_frame(stream, 0x1, text.as_bytes(), true).map_err(|e| e.to_string())?;
        loop {
            let message = read_ws_message(stream).ok_or_else(|| "安装会话已关闭".to_string())?;
            let value: Value = serde_json::from_slice(&message).map_err(|e| e.to_string())?;
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if value.get("type").and_then(Value::as_str) == Some("error") {
                    return Err(format!("{}", value.get("error").cloned().unwrap_or(Value::Null)));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    };
    send_call(&mut stream, 1, "session.new", json!({"capabilities": {"alwaysMatch": {}}}))?;
    let path = xpi.to_string_lossy().to_string();
    send_call(&mut stream, 2, "webExtension.install", json!({"extensionData": {"type": "path", "path": path}}))?;
    let _ = send_call(&mut stream, 3, "session.end", json!({}));
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

fn wait_port(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() { return true; }
        thread::sleep(Duration::from_millis(150));
    }
    false
}

fn find_firefox(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(value) = explicit {
        let path = PathBuf::from(value);
        if path.is_file() { return Some(path); }
    }
    if let Ok(value) = std::env::var("FIREFOX") {
        let path = PathBuf::from(value);
        if path.is_file() { return Some(path); }
    }
    for candidate in [
        "C:/Program Files/Mozilla Firefox/firefox.exe",
        "C:/Program Files (x86)/Mozilla Firefox/firefox.exe",
        "/usr/bin/firefox",
        "/Applications/Firefox.app/Contents/MacOS/firefox",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() { return Some(path); }
    }
    None
}

struct Shared {
    remote: Arc<Remote>,
    clients: Mutex<Vec<Arc<Mutex<TcpStream>>>>,
}

fn reply(stream: &Arc<Mutex<TcpStream>>, payload: Value) {
    let _ = write_ws_frame(&mut stream.lock().unwrap(), 0x1, payload.to_string().as_bytes(), false);
}

fn broadcast(shared: &Shared, message: &Value) {
    let text = message.to_string();
    let clients = shared.clients.lock().unwrap().clone();
    for client in clients {
        let _ = write_ws_frame(&mut client.lock().unwrap(), 0x1, text.as_bytes(), false);
    }
}

fn handle_client_text(text: &str, writer: &Arc<Mutex<TcpStream>>, shared: &Arc<Shared>) {
    let message: Value = match serde_json::from_str(text) { Ok(value) => value, Err(_) => return };
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let method = message.get("method").and_then(Value::as_str).unwrap_or("").to_string();
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    match method.as_str() {
        "session.new" => reply(writer, json!({"type": "success", "id": id, "result": {"sessionId": "bridge-bidi-proxy"}})),
        "session.end" => reply(writer, json!({"type": "success", "id": id, "result": {}})),
        "session.subscribe" => reply(writer, json!({"type": "success", "id": id, "result": {}})),
        _ => match shared.remote.call(&method, params) {
            Ok(result) => reply(writer, json!({"type": "success", "id": id, "result": result})),
            Err(error) => reply(writer, json!({"type": "error", "id": id, "error": {"code": "bidi_error", "message": error}})),
        },
    }
}

fn http_respond(stream: &mut TcpStream, status: &str, body: &Value) {
    let text = body.to_string();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn native_video_start(shared: &Arc<Shared>, body: &Value) -> Value {
    let context = body.get("context").and_then(Value::as_str).unwrap_or("").to_string();
    let frame_rate = body.get("frameRate").and_then(Value::as_u64).unwrap_or(15).clamp(1, 30);
    let folder = std::env::temp_dir().join("bridge-native-videos");
    let _ = std::fs::create_dir_all(&folder);
    let base = json!({"context": context, "video": {"frameRate": frame_rate}});
    let mut params = base.clone();
    params["destinationFolder"] = Value::String(folder.to_string_lossy().to_string());
    let mut result = shared.remote.call("browsingContext.startScreencast", params);
    if let Err(error) = &result {
        if error.contains("invalid argument") {
            result = shared.remote.call("browsingContext.startScreencast", base);
        }
    }
    match result {
        Ok(value) => {
            let path = value.get("path").and_then(Value::as_str).unwrap_or("").to_string();
            let screencast = value.get("screencast").or_else(|| value.get("id")).and_then(Value::as_str).unwrap_or("").to_string();
            if path.is_empty() || screencast.is_empty() {
                json!({"ok": false, "error": format!("原生 screencast 未返回 path/screencast：{value}")})
            } else {
                json!({"ok": true, "path": path, "screencast": screencast, "frameRate": frame_rate, "context": context})
            }
        }
        Err(error) => json!({"ok": false, "error": error}),
    }
}

fn native_video_stop(shared: &Arc<Shared>, body: &Value) -> Value {
    let context = body.get("context").and_then(Value::as_str).unwrap_or("").to_string();
    let screencast = body.get("screencast").and_then(Value::as_str).unwrap_or("").to_string();
    let stop_params = if screencast.is_empty() { json!({"context": context}) } else { json!({"screencast": screencast}) };
    let _ = shared.remote.call("browsingContext.stopScreencast", stop_params);
    let file_path = body.get("path").and_then(Value::as_str).unwrap_or("").to_string();
    let mut bytes: Vec<u8> = Vec::new();
    for _ in 0..20 {
        if let Ok(data) = std::fs::read(&file_path) {
            if !data.is_empty() { bytes = data; break; }
        }
        thread::sleep(Duration::from_millis(150));
    }
    if bytes.is_empty() {
        return json!({"ok": false, "error": "原生录制文件为空或不存在", "size": 0, "bytesBase64": "", "mime": "video/webm", "path": file_path});
    }
    json!({"ok": true, "size": bytes.len(), "bytesBase64": base64(&bytes), "mime": "video/webm", "path": file_path, "error": null})
}

fn handle_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    let (head, mut rest) = match read_http_head(&mut stream) { Ok(value) => value, Err(_) => return };
    let lower = head.to_lowercase();
    if lower.contains("upgrade: websocket") {
        let key = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("sec-websocket-key") { Some(value.trim().to_string()) } else { None }
        }).unwrap_or_default();
        let mut data = key.into_bytes();
        data.extend_from_slice(WS_GUID.as_bytes());
        let accept = base64(&sha1(&data));
        let response = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
        if stream.write_all(response.as_bytes()).is_err() { return; }
        let writer = Arc::new(Mutex::new(match stream.try_clone() { Ok(clone) => clone, Err(_) => return }));
        shared.clients.lock().unwrap().push(Arc::clone(&writer));
        // 处理升级请求中已读到的缓冲区（若客户端提前发了帧）。
        loop {
            match read_ws_message(&mut stream) {
                Some(data) => {
                    let text = String::from_utf8_lossy(&data).to_string();
                    handle_client_text(&text, &writer, &shared);
                }
                None => break,
            }
        }
        return;
    }
    // HTTP：/native-video/start|stop
    let first_line = head.lines().next().unwrap_or("").to_string();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let content_length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") { value.trim().parse::<usize>().ok() } else { None }
    }).unwrap_or(0);
    while rest.len() < content_length {
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) { Ok(0) => break, Ok(read) => rest.extend_from_slice(&chunk[..read]), Err(_) => break }
    }
    let body: Value = serde_json::from_slice(&rest[..rest.len().min(content_length)]).unwrap_or_else(|_| json!({}));
    let result = if method == "POST" && path == "/native-video/start" {
        native_video_start(&shared, &body)
    } else if method == "POST" && path == "/native-video/stop" {
        native_video_stop(&shared, &body)
    } else if path == "/health" {
        json!({"ok": true, "service": "bridge-firefox-enhance"})
    } else {
        http_respond(&mut stream, "200 OK", &json!({"ok": true, "service": "BridgeDeck Firefox enhanced BiDi proxy"}));
        return;
    };
    let _ = &mut rest;
    http_respond(&mut stream, "200 OK", &result);
}

/// 启动 helper 会话（供 daemon 进程内托管）：返回状态与停止标志；accept 线程后台运行。
pub fn start(raw: &[String]) -> Result<(Value, Arc<AtomicBool>), String> {
    let args = Args::parse(raw);
    let bi_di_port = args.port("port", 9345);
    let proxy_port = args.port("proxy-port", 9346);
    let daemon_port = args.port("daemon-port", 52900);
    let xpi = PathBuf::from(args.text("xpi", "dist/bridge-firefox.xpi"));
    let xpi = if xpi.is_absolute() { xpi } else { std::env::current_dir().unwrap_or_default().join(xpi) };
    if !xpi.is_file() {
        return Err(format!("find-xpi: XPI 不存在：{}", xpi.display()));
    }
    let firefox = find_firefox(args.values.get("firefox").map(String::as_str))
        .ok_or_else(|| "find-firefox: 找不到 Firefox".to_string())?;
    let profile = args.values.get("profile").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("bridge-firefox-enhanced-{}", now_ms())));
    let _ = std::fs::create_dir_all(&profile);
    // 保留已有 user.js：首次备份为 user.js.bridge-backup，追加标记块；restore 时恢复/清理。
    let user_js = profile.join("user.js");
    let user_js_backup = profile.join("user.js.bridge-backup");
    let previous = std::fs::read_to_string(&user_js).unwrap_or_default();
    let prefs_text = format!(
        "{}\n{}",
        previous,
        std::fs::read_to_string(profile.join("prefs.js")).unwrap_or_default()
    );
    if prefs_text.lines().any(|line| line.contains("browser.privatebrowsing.autostart") && line.contains("true")) {
        return Err("enhance_unsupported: 永久隐私浏览（browser.privatebrowsing.autostart=true）profile 不支持 Enhanced Mode".to_string());
    }
    if args.flag("force") {
        close_profile_firefox(&profile);
    }
    if !previous.is_empty() && !user_js_backup.exists() {
        let _ = std::fs::copy(&user_js, &user_js_backup);
    }
    let mut content = previous.clone();
    content.push_str("// BridgeDeck Enhanced marker begin\nuser_pref(\"browser.startup.page\", 0);\nuser_pref(\"browser.startup.homepage\", \"about:blank\");\nuser_pref(\"remote.prefs.recommended\", false);\nuser_pref(\"devtools.console.stdout.content\", true);\n// BridgeDeck Enhanced marker end\n");
    let _ = std::fs::write(&user_js, content);
    let _ = std::fs::write(
        profile.join(".bridge-enhanced-marker.json"),
        json!({"backup": user_js_backup.exists(), "created": previous.is_empty()}).to_string(),
    );
    let mut command = Command::new(&firefox);
    command
        .arg("--no-remote")
        .arg("--profile").arg(&profile)
        .arg("--remote-debugging-port").arg(bi_di_port.to_string())
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if args.flag("headless") { command.arg("--headless"); }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0008);
    }
    let mut firefox_child = command.spawn().map_err(|error| format!("spawn-firefox: {error}"))?;
    let firefox_pid = firefox_child.id();
    if !wait_port(bi_di_port, Duration::from_secs(35)) {
        let _ = firefox_child.kill();
        return Err("wait-bidi: RemoteAgent 端口未就绪".to_string());
    }
    if let Err(error) = install_xpi(bi_di_port, &xpi) {
        let _ = firefox_child.kill();
        return Err(format!("install-xpi: {error}"));
    }
    thread::sleep(Duration::from_millis(500));
    let stream = match ws_client_connect(bi_di_port) {
        Ok(value) => value,
        Err(error) => { let _ = firefox_child.kill(); return Err(format!("connect-bidi: {error}")); }
    };
    let writer_stream = stream.try_clone().map_err(|error| format!("clone-bidi: {error}"))?;
    let remote = Arc::new(Remote {
        writer: Mutex::new(writer_stream),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
    });
    let shared = Arc::new(Shared { remote: Arc::clone(&remote), clients: Mutex::new(Vec::new()) });
    // RemoteAgent 读取线程必须先启动：否则 session.new 的响应无人读取。
    let reader_shared = Arc::clone(&shared);
    let mut reader_stream = stream.try_clone().map_err(|error| format!("clone-reader: {error}"))?;
    thread::spawn(move || loop {
        let message = match read_ws_message(&mut reader_stream) { Some(value) => value, None => break };
        let value: Value = match serde_json::from_slice(&message) { Ok(value) => value, Err(_) => continue };
        if let Some(id) = value.get("id").and_then(Value::as_u64) {
            if let Some(tx) = reader_shared.remote.pending.lock().unwrap().remove(&id) {
                let _ = tx.send(value);
            }
        } else if value.get("method").is_some() {
            broadcast(&reader_shared, &value);
        }
    });
    // 会话初始化（unhandledPromptBehavior=ignore 与 Node helper 对齐）
    let init_params = json!({"capabilities": {"alwaysMatch": {"unhandledPromptBehavior": {"default": "ignore", "alert": "ignore", "confirm": "ignore", "prompt": "ignore", "beforeUnload": "ignore"}}}});
    if let Err(error) = remote.call("session.new", init_params) {
        let _ = firefox_child.kill();
        return Err(format!("session-new: {error}"));
    }
    let _ = remote.call("session.subscribe", json!({"events": ["browsingContext.userPromptOpened", "log.entryAdded", "browsingContext.contextCreated", "browsingContext.contextDestroyed"]}));
    let listener = match TcpListener::bind(("127.0.0.1", proxy_port)) {
        Ok(value) => value,
        Err(error) => { let _ = firefox_child.kill(); return Err(format!("bind-proxy: {error}")); }
    };
    let _ = listener.set_nonblocking(true);
    let state_path = args.values.get("state").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("firefox-enhanced.json"));
    if let Some(parent) = state_path.parent() { let _ = std::fs::create_dir_all(parent); }
    let state = json!({
        "pid": std::process::id(),
        "firefoxPid": firefox_pid,
        "profile": profile.to_string_lossy(),
        "biDiPort": bi_di_port,
        "proxyPort": proxy_port,
        "daemonPort": daemon_port,
        "xpi": xpi.to_string_lossy(),
        "firefox": firefox.to_string_lossy(),
        "userProfile": args.values.contains_key("profile"),
        "startedAt": now_ms(),
    });
    let _ = std::fs::write(&state_path, state.to_string());
    let stop = Arc::new(AtomicBool::new(false));
    let accept_stop = Arc::clone(&stop);
    let accept_shared = Arc::clone(&shared);
    thread::spawn(move || loop {
        if accept_stop.load(Ordering::SeqCst) { break; }
        match listener.accept() {
            Ok((stream, _)) => {
                // Windows 上非阻塞监听 socket 的 accept 结果可能继承非阻塞；连接线程必须阻塞读取。
                let _ = stream.set_nonblocking(false);
                let shared = Arc::clone(&accept_shared);
                thread::spawn(move || handle_connection(stream, shared));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(80)),
            Err(_) => thread::sleep(Duration::from_millis(80)),
        }
    });
    Ok((state, stop))
}

/// 恢复 profile 的 user.js（恢复备份或移除创建的标记块）；供 restore-normal 调用。
pub fn restore_profile(profile: &Path) {
    let marker_path = profile.join(".bridge-enhanced-marker.json");
    let user_js = profile.join("user.js");
    let backup = profile.join("user.js.bridge-backup");
    if let Ok(text) = std::fs::read_to_string(&marker_path) {
        let marker: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if marker.get("backup").and_then(Value::as_bool) == Some(true) && backup.exists() {
            let _ = std::fs::copy(&backup, &user_js);
            let _ = std::fs::remove_file(&backup);
        } else if marker.get("created").and_then(Value::as_bool) == Some(true) {
            let _ = std::fs::remove_file(&user_js);
        }
        let _ = std::fs::remove_file(&marker_path);
    }
}

/// 用户显式 `--force`：关闭正在使用该 profile 的 Firefox（按命令行匹配 profile 路径）。
fn close_profile_firefox(profile: &Path) {
    let profile_text = profile.to_string_lossy().replace('\'', "''");
    #[cfg(windows)]
    {
        let script = format!(
            "Get-CimInstance Win32_Process -Filter \"Name='firefox.exe'\" | Where-Object {{ $_.CommandLine -like '*{}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
            profile_text
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("pkill").args(["-f", &profile_text.to_string()]).status();
    }
    thread::sleep(Duration::from_millis(1200));
}

/// restore-normal 时以普通模式重新拉起用户的 Firefox（仅 `--profile` 用户 profile）。
pub fn launch_normal(firefox: &str, profile: &Path) {
    let mut command = Command::new(firefox);
    command
        .arg("--no-remote")
        .arg("--profile").arg(profile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0008);
    }
    let _ = command.spawn();
}

/// 隐藏子命令模式：启动并阻塞到进程被终止。
pub fn run(raw: &[String]) -> i32 {
    match start(raw) {
        Ok(_) => loop { thread::sleep(Duration::from_secs(3600)); },
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}
