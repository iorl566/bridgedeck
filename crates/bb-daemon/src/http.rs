//! 手写最小 HTTP/1.1 服务端（Phase 3 / P3.2）。
//!
//! 只覆盖本切片需要的面：`GET /health`、`POST /rpc`（`Content-Length` 定界），响应
//! 固定 `Connection: close`（一次连接一条请求）。理由：不引第三方 HTTP 库，且
//! `crates/bb-client` 已按 `Content-Length` 定界读取，可直接复用做真实往返验证。
//!
//! 明确不支持（意图明确，不静默降级）：`Transfer-Encoding: chunked`（返回 400
//! `E_BAD_REQUEST`）、HTTP/2、TLS。Node daemon 走标准 `http` 模块，这些差异写进
//! Phase 3 差距清单。

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::Value;

/// 请求头上限（Node `BODY_LIMIT` 只限 body；这里额外给头上限）。
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
/// 请求体上限（与 Node `BODY_LIMIT = 32MiB` 一致）。
pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// 单连接读/写超时（防止慢客户端挂住单线程 accept 循环）。
pub const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 解析后的 HTTP 请求（只保留本切片用到的字段）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    /// 取头（名小写，值去首尾空白）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name == name)
            .map(|(_, value)| value.as_str())
    }
}

/// HTTP 层错误。
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("HTTP 读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("请求头超过 {MAX_HEADER_BYTES} 字节")]
    HeaderTooLarge,
    #[error("请求体超过 {MAX_BODY_BYTES} 字节")]
    BodyTooLarge,
    #[error("非法 HTTP 请求：{0}")]
    Malformed(String),
    #[error("不支持的传输编码：本 daemon 只接受 Content-Length 明文请求体")]
    UnsupportedTransferEncoding,
}

/// 请求头解析结果（独立出来便于无 socket 单测）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedHead {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    content_length: usize,
}

fn parse_request_head(head: &str) -> Result<ParsedHead, HttpError> {
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .filter(|line| !line.is_empty())
        .ok_or_else(|| HttpError::Malformed("缺少请求行".to_string()))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| HttpError::Malformed("缺少 method".to_string()))?;
    let target = parts
        .next()
        .ok_or_else(|| HttpError::Malformed("缺少请求目标".to_string()))?;
    let version = parts
        .next()
        .ok_or_else(|| HttpError::Malformed("缺少 HTTP 版本".to_string()))?;
    if !version.starts_with("HTTP/1.") {
        return Err(HttpError::Malformed(format!(
            "不支持的 HTTP 版本：{version}"
        )));
    }
    let path = target.split('?').next().unwrap_or(target).to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length = 0_usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| HttpError::Malformed(format!("非法请求头：{line}")))?;
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        match name.as_str() {
            "content-length" => {
                content_length = value
                    .parse::<usize>()
                    .map_err(|_| HttpError::Malformed(format!("Content-Length 非法：{value}")))?;
                if content_length > MAX_BODY_BYTES {
                    return Err(HttpError::BodyTooLarge);
                }
            }
            "transfer-encoding" => {
                return Err(HttpError::UnsupportedTransferEncoding);
            }
            _ => {}
        }
        headers.push((name, value));
    }
    Ok(ParsedHead {
        method: method.to_string(),
        path,
        headers,
        content_length,
    })
}

/// 从连接读一整条请求（头 + `Content-Length` 定界的 body）。
pub fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, HttpError> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    read_request_from(stream)
}

/// 与 [`read_request`] 相同的解析逻辑，但面向任意 `Read`（TLS 流复用）。
pub fn read_request_from<S: Read>(stream: &mut S) -> Result<HttpRequest, HttpError> {
    let mut buffer: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut chunk = [0_u8; 8 * 1024];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(HttpError::HeaderTooLarge);
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(HttpError::Malformed("连接在请求头结束前关闭".to_string()));
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = std::str::from_utf8(&buffer[..header_end])
        .map_err(|_| HttpError::Malformed("请求头不是 UTF-8".to_string()))?;
    let parsed = parse_request_head(head)?;
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < parsed.content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(HttpError::Malformed(format!(
                "请求体提前结束：{}/{} 字节",
                body.len(),
                parsed.content_length
            )));
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(parsed.content_length);
    Ok(HttpRequest {
        method: parsed.method,
        path: parsed.path,
        headers: parsed.headers,
        body,
    })
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

/// 写一条 JSON 响应（`content-length` 定界 + `connection: close`）。
pub fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    payload: &Value,
) -> Result<(), HttpError> {
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    write_json_response_to(stream, status, payload)
}

/// 与 [`write_json_response`] 相同，但面向任意 `Write`（TLS 流复用）。
pub fn write_json_response_to<S: Write>(
    stream: &mut S,
    status: u16,
    payload: &Value,
) -> Result<(), HttpError> {
    let body = serde_json::to_vec(payload)
        .map_err(|err| HttpError::Malformed(format!("响应序列化失败：{err}")))?;
    write_body(stream, status, &body)
}

/// 写一条**已序列化**的 JSON 响应：跳过 `serde_json::to_vec`，直接写字节。
///
/// 用途：`status` 响应里 74 KB 的 `compatibility` 是静态的，预序列化后直接拼接即可，
/// 不必每请求 clone 模板并重新序列化（实测该项占 `status` 延迟的约 2/3）。
pub fn write_raw_json_response(
    stream: &mut TcpStream,
    status: u16,
    body: &str,
) -> Result<(), HttpError> {
    write_body(stream, status, body.as_bytes())
}

/// 写 WebSocket 升级响应（RFC 6455 §4.2.2 的 101 交换）。
///
/// 之后这条连接**不再属于 HTTP**：调用方负责进入帧循环（见 `crate::extension::run`）。
pub fn write_ws_upgrade(stream: &mut TcpStream, accept: &str) -> Result<(), HttpError> {
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(head.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn write_body<S: Write>(stream: &mut S, status: u16, body: &[u8]) -> Result<(), HttpError> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json; charset=utf-8\r\ncontent-length: {length}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n",
        reason = reason_phrase(status),
        length = body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_request_line_headers_and_query_stripping() {
        let parsed = parse_request_head(
            "POST /rpc?trace=1 HTTP/1.1\r\nHost: 127.0.0.1\r\nx-bridge-token: abc\r\nContent-Length: 2\r\n",
        )
        .expect("应解析");
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.path, "/rpc");
        assert_eq!(parsed.content_length, 2);
        assert_eq!(
            parsed
                .headers
                .iter()
                .find(|(name, _)| name == "x-bridge-token")
                .map(|(_, value)| value.as_str()),
            Some("abc")
        );
    }

    #[test]
    fn rejects_bad_request_lines_and_chunked() {
        assert!(matches!(
            parse_request_head("GET\r\n"),
            Err(HttpError::Malformed(_))
        ));
        assert!(matches!(
            parse_request_head("GET / HTTP/2.0\r\n"),
            Err(HttpError::Malformed(_))
        ));
        assert!(matches!(
            parse_request_head("POST /rpc HTTP/1.1\r\ntransfer-encoding: chunked\r\n"),
            Err(HttpError::UnsupportedTransferEncoding)
        ));
        assert!(matches!(
            parse_request_head("POST /rpc HTTP/1.1\r\ncontent-length: nope\r\n"),
            Err(HttpError::Malformed(_))
        ));
    }

    #[test]
    fn rejects_oversized_declared_body() {
        let head = format!(
            "POST /rpc HTTP/1.1\r\ncontent-length: {}\r\n",
            MAX_BODY_BYTES + 1
        );
        assert!(matches!(
            parse_request_head(&head),
            Err(HttpError::BodyTooLarge)
        ));
    }

    /// 起一条 loopback 连接，客户端线程发请求，服务端 read_request 解析。
    #[test]
    fn read_request_roundtrips_over_tcp() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            let body = "{\"method\":\"status\"}";
            let request = format!(
                "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nx-bridge-token: t\r\ncontent-length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(request.as_bytes()).expect("write");
            stream
        });
        let (mut server_stream, _) = listener.accept().expect("accept");
        let request = read_request(&mut server_stream).expect("解析请求");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/rpc");
        assert_eq!(request.header("x-bridge-token"), Some("t"));
        assert_eq!(request.body, b"{\"method\":\"status\"}");
        drop(client.join().expect("client"));
    }

    /// 同一连接上写响应，客户端按 Content-Length 读到完整 body。
    #[test]
    fn write_json_response_is_content_length_delimited() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            write_json_response(&mut stream, 200, &serde_json::json!({"ok": true}))
                .expect("写响应");
        });
        let client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let mut reader = BufReader::new(client);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).expect("读状态行");
        assert!(status_line.starts_with("HTTP/1.1 200 OK"), "{status_line}");
        let mut content_length = 0_usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("读头");
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse().expect("长度");
            }
        }
        let mut body = vec![0_u8; content_length];
        reader.read_exact(&mut body).expect("读 body");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("JSON"),
            serde_json::json!({"ok": true})
        );
        server.join().expect("server");
    }
}
