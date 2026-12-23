//! 极简 HTTP/1.1 客户端：只面向 `127.0.0.1` 的明文 daemon。
//!
//! - `GET /health`：不需要 token，用于探活。
//! - `POST /rpc`：带 `x-bridge-token` 头，请求体 `{method, params, timeoutMs}`。
//!
//! 响应定界严格按 protocol：有 `Content-Length` 时只读那么多字节；没有时读到 EOF。
//! 遇到 `Transfer-Encoding: chunked` 明确报 `E_UNSUPPORTED_CAPABILITY`，绝不猜着解析。
//! 连接/读写超时全部落到 `E_DAEMON_TIMEOUT`（Node 侧对应场景是 `E_DAEMON`，见 crate 文档）。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;

use crate::discovery::DaemonInfo;
use crate::error::ClientError;

/// 单次响应体上限：防止异常 daemon 把客户端内存打满。
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// 响应头上限。
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// 单次 `read` 的缓冲区大小。
const READ_CHUNK_BYTES: usize = 8 * 1024;

/// 一条 HTTP 响应（只保留状态码与文本 body）。
#[derive(Debug, Clone)]
pub struct Response {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应体（UTF-8 有损解码后的文本）。
    pub body: String,
}

/// `GET /health`（无 token）：解析 JSON 后返回整个 payload。
pub fn get_health(port: u16, timeout_ms: u64) -> Result<Value, ClientError> {
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\naccept: application/json\r\nconnection: close\r\n\r\n"
    );
    let response = send(port, request.as_bytes(), timeout_ms)?;
    serde_json::from_str(&response.body).map_err(|err| ClientError::Protocol {
        detail: format!("/health 响应不是 JSON：{err}"),
    })
}

/// `POST /rpc`：`method`/`params`/`timeoutMs` 与 Node CLI 请求体一致。
///
/// socket 超时按 Node `postRpc` 的规则取 `timeout_ms + 5000`，HTTP 401 映射为
/// `E_AUTH`，响应体不是 JSON 时映射为 `E_DAEMON`（与 Node 的消息一致）。
pub fn post_rpc(
    info: &DaemonInfo,
    method: &str,
    params: &Value,
    timeout_ms: u64,
) -> Result<Value, ClientError> {
    let payload = serde_json::to_vec(&RpcRequest {
        method,
        params,
        timeout_ms,
    })
    .map_err(|err| ClientError::Protocol {
        detail: format!("RPC 请求序列化失败：{err}"),
    })?;
    let head = format!(
        "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-bridge-token: {}\r\nconnection: close\r\n\r\n",
        info.port,
        payload.len(),
        info.token()
    );
    let mut request = Vec::with_capacity(head.len() + payload.len());
    request.extend_from_slice(head.as_bytes());
    request.extend_from_slice(&payload);
    let response = send(info.port, &request, timeout_ms.saturating_add(5_000))?;
    if response.status == 401 {
        return Err(ClientError::Auth {
            path: info.path.clone(),
        });
    }
    serde_json::from_str(&response.body).map_err(|_| ClientError::NonJson {
        status: response.status,
    })
}

/// Node CLI 的 /rpc 请求体。
#[derive(serde::Serialize)]
struct RpcRequest<'a> {
    method: &'a str,
    params: &'a Value,
    #[serde(rename = "timeoutMs")]
    timeout_ms: u64,
}

/// 建立连接、发请求、读响应。
fn send(port: u16, request: &[u8], timeout_ms: u64) -> Result<Response, ClientError> {
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, timeout).map_err(|err| {
        if is_timeout(&err) {
            ClientError::Timeout {
                port,
                timeout_ms,
                detail: "连接超时".to_string(),
            }
        } else {
            ClientError::Connect {
                port,
                detail: err.to_string(),
            }
        }
    })?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    stream
        .write_all(request)
        .and_then(|()| stream.flush())
        .map_err(|err| transport_error(port, timeout_ms, err))?;
    read_response(port, timeout_ms, &mut stream)
}

/// 读一整条响应：响应头 + Content-Length 定界（无 Content-Length 时读到 EOF）。
fn read_response(
    port: u16,
    timeout_ms: u64,
    stream: &mut TcpStream,
) -> Result<Response, ClientError> {
    let mut buffer: Vec<u8> = Vec::with_capacity(READ_CHUNK_BYTES);
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(ClientError::Protocol {
                detail: format!("响应头超过 {} 字节", MAX_HEADER_BYTES),
            });
        }
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        let read = stream
            .read(&mut chunk)
            .map_err(|err| transport_error(port, timeout_ms, err))?;
        if read == 0 {
            return Err(ClientError::Protocol {
                detail: "daemon 在响应头结束前关闭了连接".to_string(),
            });
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let (status, headers) = parse_head(&head)?;
    if let Some(value) = header_value(&headers, "transfer-encoding") {
        if value.to_ascii_lowercase().contains("chunked") {
            return Err(ClientError::UnsupportedCapability {
                detail: "daemon 返回 Transfer-Encoding: chunked；本客户端只支持 Content-Length 或连接关闭定界".to_string(),
            });
        }
    }
    let content_length = match header_value(&headers, "content-length") {
        None => None,
        Some(text) => {
            let length = text.parse::<usize>().map_err(|_| ClientError::Protocol {
                detail: format!("Content-Length 不是合法整数：{text}"),
            })?;
            Some(length)
        }
    };
    let mut body = buffer[header_end + 4..].to_vec();
    match content_length {
        Some(length) => {
            if length > MAX_BODY_BYTES {
                return Err(ClientError::Protocol {
                    detail: format!("响应体超过 {} 字节上限", MAX_BODY_BYTES),
                });
            }
            while body.len() < length {
                let mut chunk = [0_u8; READ_CHUNK_BYTES];
                let read = stream
                    .read(&mut chunk)
                    .map_err(|err| transport_error(port, timeout_ms, err))?;
                if read == 0 {
                    return Err(ClientError::Protocol {
                        detail: format!(
                            "daemon 提前关闭连接：body 只读到 {}/{} 字节",
                            body.len(),
                            length
                        ),
                    });
                }
                body.extend_from_slice(&chunk[..read]);
            }
            body.truncate(length);
        }
        None => loop {
            if body.len() > MAX_BODY_BYTES {
                return Err(ClientError::Protocol {
                    detail: format!("响应体超过 {} 字节上限", MAX_BODY_BYTES),
                });
            }
            let mut chunk = [0_u8; READ_CHUNK_BYTES];
            let read = stream
                .read(&mut chunk)
                .map_err(|err| transport_error(port, timeout_ms, err))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        },
    }
    Ok(Response {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// 解析状态行与头（头名小写，值去首尾空白）。
fn parse_head(head: &str) -> Result<(u16, Vec<(String, String)>), ClientError> {
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    let status = parts
        .next()
        .and_then(|text| text.parse::<u16>().ok())
        .filter(|_| version.starts_with("HTTP/"))
        .ok_or_else(|| ClientError::Protocol {
            detail: format!("HTTP 状态行不合法：{status_line}"),
        })?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    Ok((status, headers))
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header_name, _)| header_name == name)
        .map(|(_, value)| value.as_str())
}

/// 找到 `\r\n\r\n` 的起始下标。
fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn is_timeout(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

fn transport_error(port: u16, timeout_ms: u64, err: std::io::Error) -> ClientError {
    if is_timeout(&err) {
        ClientError::Timeout {
            port,
            timeout_ms,
            detail: "读写超时".to_string(),
        }
    } else {
        ClientError::Connect {
            port,
            detail: err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::path::Path;
    use std::thread;

    /// 起一个只回一条固定响应的本地 HTTP 服务，返回端口。
    fn spawn_server(response: String) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind localhost");
        let port = listener.local_addr().expect("local addr").port();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    fn daemon_info(port: u16) -> DaemonInfo {
        let text = format!(
            r#"{{"pid":1,"port":{port},"token":"0123456789abcdef","version":"0.4.5","startedAt":1,"tls":false}}"#
        );
        crate::discovery::parse_daemon_json(Path::new("daemon.json"), &text).expect("daemon info")
    }

    #[test]
    fn post_rpc_reads_exact_content_length() {
        let body = r#"{"ok":true,"result":{"service":"browser-bridge"}}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let value = post_rpc(
            &daemon_info(spawn_server(response)),
            "status",
            &serde_json::json!({}),
            5_000,
        )
        .expect("rpc 应成功");
        assert_eq!(value["ok"], true);
        assert_eq!(value["result"]["service"], "browser-bridge");
    }

    #[test]
    fn post_rpc_accepts_eof_delimited_response() {
        let body = r#"{"ok":true,"result":{"pid":7}}"#;
        let response = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{body}");
        let value = post_rpc(
            &daemon_info(spawn_server(response)),
            "status",
            &serde_json::json!({}),
            5_000,
        )
        .expect("无 Content-Length 时应读到 EOF");
        assert_eq!(value["result"]["pid"], 7);
    }

    #[test]
    fn chunked_response_is_unsupported_capability() {
        let response =
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let error = post_rpc(
            &daemon_info(spawn_server(response.to_string())),
            "status",
            &serde_json::json!({}),
            5_000,
        )
        .expect_err("chunked 必须明确报不支持");
        assert_eq!(error.code(), crate::error::code::UNSUPPORTED_CAPABILITY);
    }

    #[test]
    fn unauthorized_maps_to_auth_code() {
        let response = "HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\n\r\n{}";
        let error = post_rpc(
            &daemon_info(spawn_server(response.to_string())),
            "status",
            &serde_json::json!({}),
            5_000,
        )
        .expect_err("401 应映射为 E_AUTH");
        assert_eq!(error.code(), crate::error::code::AUTH);
    }

    #[test]
    fn get_health_parses_json() {
        let body = r#"{"ok":true,"service":"browser-bridge","pid":9}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let port = spawn_server(response);
        let health = get_health(port, 5_000).expect("health 应成功");
        assert_eq!(health["pid"], 9);
    }
}
