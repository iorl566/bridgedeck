//! BridgeDeck remote helper library: TLS RPC, HTTPS fetch, and Ed25519 manifest verification.
//!
//! The same logic backs two entry points:
//! - the optional `bb-remote` binary (compatibility for the multi-file install layout);
//! - the hidden `bridge __remote` role of the single executable.
//!
//! Usage (never shown in the top-level help):
//! `__remote <method> <params-json> <timeout-ms>` — one RPC over TLS.
//! `__remote fetch <url>` — HTTP(S) GET with redirects (release manifest downloads).
//! `__remote ed25519-verify <public-key-file> <message-file> <signature-base64>` — manifest signature check.
//!
//! Environment for the RPC form: `BB_DAEMON_URL` (https://host:port), `BB_DAEMON_TOKEN`,
//! optional `BB_DAEMON_FINGERPRINT` (64 hex SHA-256). Output is one line of JSON shaped like an
//! RPC reply; transport/TLS failures use `E_TLS_FINGERPRINT` / `E_TLS` / `E_REMOTE`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde_json::{json, Value};

/// TOFU verifier: accepts any certificate during the handshake; the real check pins the SHA-256
/// digest of the peer certificate before the pairing token is sent.
#[derive(Debug)]
struct AcceptAnyCertificate;

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Open a TLS connection to `host:port` (rustls; certificate validation is delegated to the
/// caller's TOFU fingerprint check).
fn tls_connect(host: &str, port: u16) -> Result<StreamOwned<ClientConnection, TcpStream>, String> {
    let socket = TcpStream::connect((host, port))
        .map_err(|error| format!("连接 {host}:{port} 失败：{error}"))?;
    let config =
        ClientConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .map_err(|error| format!("初始化 TLS 配置失败：{error}"))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate))
            .with_no_client_auth();
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|error| format!("TLS 主机名不合法（{host}）：{error}"))?;
    let connection = ClientConnection::new(Arc::new(config), server_name)
        .map_err(|error| format!("初始化 TLS 会话失败：{error}"))?;
    Ok(StreamOwned::new(connection, socket))
}

/// Run the helper with arguments after the hidden role word (or after argv[0] for `bb-remote`).
/// Returns the process exit code; output goes to stdout/stderr exactly like the binary did.
pub fn run_cli(args: &[String]) -> i32 {
    // Release manifest Ed25519 verification (`update verify` uses it).
    if args.first().map(String::as_str) == Some("ed25519-verify") {
        if args.len() != 4 {
            eprintln!(
                "远程助手 ed25519-verify 需要 <public-key-file> <message-file> <signature-base64>"
            );
            return 2;
        }
        match verify_ed25519_files(&args[1], &args[2], &args[3]) {
            Ok(true) => {
                println!("ok");
                return 0;
            }
            Ok(false) => {
                println!("mismatch");
                return 0;
            }
            Err(message) => {
                eprintln!("{message}");
                return 1;
            }
        }
    }
    // Generic HTTPS GET for release manifests (`update latest` / `update fetch` / `update verify`).
    if args.first().map(String::as_str) == Some("fetch") {
        let Some(url) = args.get(1) else {
            eprintln!("远程助手 fetch 需要 URL");
            return 2;
        };
        return match fetch_url(url) {
            Ok(body) => {
                print!("{body}");
                0
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        };
    }
    let [method, params_json, timeout_raw] = match args {
        [method, params, timeout] => [method, params, timeout],
        _ => {
            println!(
                "{}",
                json!({"ok": false, "error": {"code": "E_BAD_ARG", "message": "用法：<program> __remote <method> <params-json> <timeout-ms>"}})
            );
            return 2;
        }
    };
    let timeout_ms: u64 = timeout_raw.parse().unwrap_or(60_000);
    let params: Value = serde_json::from_str(params_json).unwrap_or_else(|_| json!({}));
    let Some(url) = std::env::var("BB_DAEMON_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        println!(
            "{}",
            json!({"ok": false, "error": {"code": "E_REMOTE", "message": "缺少 BB_DAEMON_URL"}})
        );
        return 0;
    };
    let Some(token) = std::env::var("BB_DAEMON_TOKEN")
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        println!(
            "{}",
            json!({"ok": false, "error": {"code": "E_AUTH", "message": "缺少 BB_DAEMON_TOKEN（配对令牌）"}})
        );
        return 0;
    };
    let fingerprint = std::env::var("BB_DAEMON_FINGERPRINT")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| {
            v.trim()
                .to_lowercase()
                .trim_start_matches("sha256:")
                .replace(':', "")
        });
    let (host, port) = match parse_url(&url) {
        Ok(value) => value,
        Err(message) => {
            println!(
                "{}",
                json!({"ok": false, "error": {"code": "E_REMOTE", "message": message}})
            );
            return 0;
        }
    };
    match call(
        &host,
        port,
        &token,
        fingerprint.as_deref(),
        method,
        &params,
        timeout_ms,
    ) {
        Ok(body) => {
            println!("{body}");
            0
        }
        Err((code, message)) => {
            println!(
                "{}",
                json!({"ok": false, "error": {"code": code, "message": message}})
            );
            0
        }
    }
}

/// Parse `https://host:port` (only https; port defaults to 443).
pub fn parse_url(url: &str) -> Result<(String, u16), String> {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err("远程 daemon 只支持 https://".to_string());
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err("--daemon-url 缺少主机名".to_string());
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() => {
            let port: u16 = port
                .parse()
                .map_err(|_| "--daemon-url 的端口需要 1..65535 的整数".to_string())?;
            Ok((host.to_string(), port))
        }
        Some(_) => Err("--daemon-url 主机/端口格式不合法".to_string()),
        None => Ok((authority.to_string(), 443)),
    }
}

fn call(
    host: &str,
    port: u16,
    token: &str,
    fingerprint: Option<&str>,
    method: &str,
    params: &Value,
    timeout_ms: u64,
) -> Result<String, (&'static str, String)> {
    let mut tls = tls_connect(host, port).map_err(|error| ("E_TLS", error))?;
    let _ = tls
        .sock
        .set_read_timeout(Some(Duration::from_millis(timeout_ms.max(1) + 5_000)));
    let _ = tls
        .sock
        .set_write_timeout(Some(Duration::from_millis(timeout_ms.max(1) + 5_000)));
    // rustls drives the handshake lazily; finish it before reading the peer certificate.
    tls.conn
        .complete_io(&mut tls.sock)
        .map_err(|error| ("E_TLS", format!("TLS 握手失败：{error}")))?;
    let certificate = tls
        .conn
        .peer_certificates()
        .and_then(|certificates| certificates.first())
        .ok_or_else(|| ("E_TLS", "读取对端证书失败（服务器未提供证书）".to_string()))?;
    let actual = sha256_hex(certificate.as_ref());
    if let Some(expected) = fingerprint {
        if expected != actual {
            return Err((
                "E_TLS_FINGERPRINT",
                format!("远程证书指纹不匹配（期望 {expected}，实际 {actual}）"),
            ));
        }
    } else {
        eprintln!("远程证书指纹（未固定，TOFU）sha256:{actual}");
    }
    let body = json!({"method": method, "params": params, "timeoutMs": timeout_ms}).to_string();
    let head = format!(
        "POST /rpc HTTP/1.1\r\nHost: {host}:{port}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-bridge-token: {token}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    tls.write_all(head.as_bytes())
        .and_then(|_| tls.write_all(body.as_bytes()))
        .and_then(|_| tls.flush())
        .map_err(|error| ("E_REMOTE", format!("写远程请求失败：{error}")))?;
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
            Err(error) => return Err(("E_REMOTE", format!("读远程响应失败：{error}"))),
        }
    }
    let Some((head, body)) = split_http(&response) else {
        return Err(("E_REMOTE", "远程响应不是合法 HTTP".to_string()));
    };
    let decoded = decode_body(&head, &body);
    Ok(String::from_utf8_lossy(&decoded).trim().to_string())
}

/// Generic GET (http/https, up to 5 redirects).
pub fn fetch_url(url: &str) -> Result<String, String> {
    let mut current = url.to_string();
    for _ in 0..5 {
        let (scheme, host, port, path) = parse_fetch_url(&current)?;
        let response = fetch_once(&scheme, &host, port, &path)?;
        if (300..400).contains(&response.status) {
            let Some(location) = response.location else {
                return Err(format!(
                    "HTTP {} 缺 Location，无法跟随重定向",
                    response.status
                ));
            };
            current = if location.starts_with("http://") || location.starts_with("https://") {
                location
            } else {
                format!("{scheme}://{host}:{port}{location}")
            };
            continue;
        }
        if response.status != 200 {
            return Err(format!("GET {current} 返回 HTTP {}", response.status));
        }
        return Ok(response.body);
    }
    Err("重定向次数过多".to_string())
}

struct FetchedResponse {
    status: u16,
    location: Option<String>,
    body: String,
}

fn fetch_once(scheme: &str, host: &str, port: u16, path: &str) -> Result<FetchedResponse, String> {
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nconnection: close\r\nuser-agent: bridgedeck-remote/1\r\n\r\n"
    );
    let mut buffer = Vec::new();
    if scheme == "https" {
        let mut tls = tls_connect(host, port)?;
        let _ = tls.sock.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = tls.sock.set_write_timeout(Some(Duration::from_secs(30)));
        tls.write_all(request.as_bytes())
            .map_err(|error| format!("写请求失败：{error}"))?;
        let mut chunk = [0_u8; 8192];
        loop {
            match tls.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                Err(error)
                    if error.kind() == std::io::ErrorKind::UnexpectedEof && !buffer.is_empty() =>
                {
                    break;
                }
                Err(error) => return Err(format!("读响应失败：{error}")),
            }
        }
    } else {
        let mut stream = TcpStream::connect((host, port))
            .map_err(|error| format!("连接 {host}:{port} 失败：{error}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        stream
            .write_all(request.as_bytes())
            .map_err(|error| format!("写请求失败：{error}"))?;
        let mut chunk = [0_u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                Err(error)
                    if error.kind() == std::io::ErrorKind::UnexpectedEof && !buffer.is_empty() =>
                {
                    break;
                }
                Err(error) => return Err(format!("读响应失败：{error}")),
            }
        }
    }
    let Some((head, body)) = split_http(&buffer) else {
        return Err("响应不是合法 HTTP".to_string());
    };
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "响应缺少状态行".to_string())?;
    let location = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("location")
            .then(|| value.trim().to_string())
    });
    let decoded = decode_body(&head, &body);
    Ok(FetchedResponse {
        status,
        location,
        body: String::from_utf8_lossy(&decoded).into_owned(),
    })
}

/// Split an HTTP response into (head, body bytes) at the first blank line.
fn split_http(response: &[u8]) -> Option<(String, Vec<u8>)> {
    let index = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")?;
    Some((
        String::from_utf8_lossy(&response[..index]).into_owned(),
        response[index + 4..].to_vec(),
    ))
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Decode a response body: `Transfer-Encoding: chunked` is unwrapped; anything else passes through.
fn decode_body(head: &str, body: &[u8]) -> Vec<u8> {
    let chunked = header_value(head, "transfer-encoding")
        .map(|value| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    if !chunked {
        return body.to_vec();
    }
    decode_chunked(body).unwrap_or_else(|| body.to_vec())
}

fn decode_chunked(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let line_end = rest.windows(2).position(|window| window == b"\r\n")?;
        let size_line = String::from_utf8_lossy(&rest[..line_end]);
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16).ok()?;
        let after = &rest[line_end + 2..];
        if size == 0 {
            break;
        }
        if after.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&after[..size]);
        rest = &after[size + 2..];
    }
    Some(out)
}

fn parse_fetch_url(url: &str) -> Result<(String, String, u16, String), String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err("只支持 http:// / https://".to_string());
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, tail)) => (authority, format!("/{tail}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>()
                .map_err(|_| "URL 端口不合法".to_string())?,
        ),
        None => (
            authority.to_string(),
            if scheme == "https" { 443 } else { 80 },
        ),
    };
    if host.is_empty() {
        return Err("URL 缺少主机名".to_string());
    }
    Ok((scheme.to_string(), host, port, path))
}

/// Release-manifest Ed25519 verification: read the public key file (SPKI PEM/DER or 32 raw
/// bytes), the message file, and the base64 signature.
pub fn verify_ed25519_files(
    key_path: &str,
    message_path: &str,
    signature_base64: &str,
) -> Result<bool, String> {
    let key_bytes = std::fs::read(key_path).map_err(|error| format!("读取公钥失败：{error}"))?;
    let message = std::fs::read(message_path).map_err(|error| format!("读取消息失败：{error}"))?;
    let signature =
        base64_decode(signature_base64).ok_or_else(|| "签名不是合法 base64".to_string())?;
    let public_key = ed25519_public_key(&key_bytes).ok_or_else(|| {
        "公钥格式不识别（需要 Ed25519 SPKI PEM/DER 或 32 字节裸公钥）".to_string()
    })?;
    Ok(
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key)
            .verify(&message, &signature)
            .is_ok(),
    )
}

/// Extract the 32-byte Ed25519 public key from SPKI PEM/DER or a raw key.
fn ed25519_public_key(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() == 32 {
        return Some(bytes.to_vec());
    }
    let text = String::from_utf8_lossy(bytes);
    let der = if text.contains("BEGIN PUBLIC KEY") {
        let body: String = text
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .collect();
        base64_decode(body.trim())?
    } else if bytes.len() > 32 {
        bytes.to_vec()
    } else {
        return None;
    };
    // Ed25519 SPKI ends with the 32-byte key after a 12-byte prefix.
    if der.len() < 32 {
        return None;
    }
    Some(der[der.len() - 32..].to_vec())
}

fn base64_decode(value: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let cleaned: Vec<u8> = value
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);
    let mut chunk = [0_u8; 4];
    let mut count = 0;
    for byte in cleaned {
        if byte == b'=' {
            break;
        }
        let index = ALPHABET.iter().position(|candidate| *candidate == byte)? as u8;
        chunk[count] = index;
        count += 1;
        if count == 4 {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
            out.push((chunk[2] << 6) | chunk[3]);
            count = 0;
        }
    }
    match count {
        0 => {}
        2 => out.push((chunk[0] << 2) | (chunk[1] >> 4)),
        3 => {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        _ => return None,
    }
    Some(out)
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[index * 4],
                chunk[index * 4 + 1],
                chunk[index * 4 + 2],
                chunk[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = String::with_capacity(64);
    for word in state {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex"))
            .collect()
    }

    fn base64(value: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in value.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let triple = (b0 << 16) | (b1 << 8) | b2;
            out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
            out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(triple & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn base64_roundtrip() {
        for value in [b"".as_slice(), b"a", b"ab", b"abc", b"hello world!"] {
            let encoded = base64(value);
            assert_eq!(base64_decode(&encoded).expect("decode"), value);
        }
    }

    #[test]
    fn rfc8032_test_vector_verifies() {
        // RFC 8032 §7.1 TEST 1 (empty message).
        let public_key = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let signature = hex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
        let verifier =
            ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &public_key);
        assert!(
            verifier.verify(b"", &signature).is_ok(),
            "RFC8032 TEST 1 应验签通过"
        );
        assert!(verifier.verify(b"tampered", &signature).is_err());
        assert_eq!(
            ed25519_public_key(&public_key).expect("raw key"),
            public_key
        );
    }

    #[test]
    fn parse_url_only_accepts_https() {
        assert_eq!(
            parse_url("https://127.0.0.1:61234").expect("url"),
            ("127.0.0.1".to_string(), 61234)
        );
        assert_eq!(
            parse_url("https://example.test").expect("url"),
            ("example.test".to_string(), 443)
        );
        assert!(parse_url("http://127.0.0.1:1").is_err());
    }

    #[test]
    fn helper_bad_arguments_report_json_or_exit_code() {
        assert_eq!(run_cli(&[]), 2);
        assert_eq!(run_cli(&["fetch".to_string()]), 2);
        assert_eq!(
            run_cli(&[
                "ed25519-verify".to_string(),
                "only-one".to_string()
            ]),
            2
        );
    }

    #[test]
    fn decodes_chunked_and_fixed_length_bodies() {
        // Chunked body split across chunks (including a split between the two JSON lines).
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        let body = b"5\r\n{\"a\":\r\n7\r\n\"value\"\r\n1\r\n}\r\n0\r\n\r\n";
        let (parsed_head, parsed_body) = split_http(&[head.as_bytes(), body].concat()).expect("http");
        assert_eq!(
            String::from_utf8(decode_body(&parsed_head, &parsed_body)).expect("utf8"),
            "{\"a\":\"value\"}"
        );
        let fixed_head = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n";
        let (parsed_head, parsed_body) = split_http(&[fixed_head.as_bytes(), b"{}"].concat()).expect("http");
        assert_eq!(
            String::from_utf8(decode_body(&parsed_head, &parsed_body)).expect("utf8"),
            "{}"
        );
    }

    #[test]
    fn helper_fetch_reads_local_http_server() {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut request = [0_u8; 512];
                let _ = stream.read(&mut request);
                let body = "{\"version\":\"9.9.9\"}";
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let body = fetch_url(&format!("http://127.0.0.1:{port}/release.json")).expect("fetch");
        server.join().expect("server");
        assert_eq!(body, "{\"version\":\"9.9.9\"}");
    }
}
