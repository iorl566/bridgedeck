//! daemon RPC 传输层：`daemon.json` 发现 → `POST /rpc`，**不自动拉起 daemon**。
//!
//! 与 `mcp/server.mjs` 的 `daemonInfo()` + `rpc()` 行为一致：
//! - `daemon.json` 只需 `port`（数字）与 `token`（字符串）；缺文件/坏 JSON/字段不对
//!   一律 `E_DAEMON`，消息为 `daemon 未运行（<daemon.json> 不存在）；先运行 bridge status`；
//! - daemon 返回 `{ok:false,error:{code,message}}` → 原样透传 `code`（缺省 `E_INTERNAL`）；
//! - `{ok:true,result}` → 返回 `result`（缺省 `null`）。
//!
//! 关键点：daemon 状态文件在旧版本只有 `{port, token}`。本层先按 Node 的宽松口径校验
//! （只要求这两个字段），再补默认字段交给 `bb-client` 的严格解析器生成 `DaemonInfo`。
//! HTTP 传输由本模块直接实现：Node 的 `http` 服务端默认回 `Transfer-Encoding: chunked`，
//! 而 `bb-client` 的 HTTP 客户端明确拒绝 chunked，因此 MCP 侧单独支持
//! `chunked` / `Content-Length` / 连接关闭三种定界，并映射 401 → `E_AUTH`。
//! 与 Node 的差异：daemon.json 的 `tls:true` 在本层不拒绝（Node 也照常走明文 HTTP）。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use bb_client::{discovery, ClientError};
use serde_json::{json, Value};

use crate::error::Failure;

/// 一次工具调用需要的 RPC 传输能力（可注入 mock，便于离线单测）。
///
/// `Send + Sync`：`serve` 会把 `tools/call` 放到独立线程执行，以便读循环继续接收
/// `notifications/cancelled`。
pub trait RpcTransport: Send + Sync {
    /// 调一次 daemon RPC。
    fn call(&self, method: &str, params: &Value, timeout_ms: u64) -> Result<Value, Failure>;
}

/// 真 daemon 传输（读 `BB_HOME`/`daemon.json` 后 `POST /rpc`）。
#[derive(Debug, Clone)]
pub struct DaemonTransport {
    home: PathBuf,
}

impl DaemonTransport {
    /// 按进程环境（`BB_HOME` 优先，否则 `%USERPROFILE%/.browser-bridge`）构造。
    pub fn from_env() -> Self {
        Self {
            home: discovery::resolve_home(),
        }
    }

    /// 指定状态目录（测试/自测用）。
    pub fn with_home(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// 当前状态目录。
    pub fn home(&self) -> &Path {
        &self.home
    }
}

impl RpcTransport for DaemonTransport {
    fn call(&self, method: &str, params: &Value, timeout_ms: u64) -> Result<Value, Failure> {
        let info = read_daemon_info(&self.home)?;
        let body = post_rpc(&info, method, params, timeout_ms)?;
        interpret_rpc_body(&body)
    }
}

/// 最小 HTTP/1.1 `POST /rpc`：支持 `Content-Length`、`Transfer-Encoding: chunked`
/// 与连接关闭定界（Node 的 `http` 服务端默认回 chunked，MCP 必须能解析）。
fn post_rpc(
    info: &bb_client::DaemonInfo,
    method: &str,
    params: &Value,
    timeout_ms: u64,
) -> Result<Value, Failure> {
    let payload = serde_json::to_vec(&json!({
        "method": method,
        "params": params,
        "timeoutMs": timeout_ms,
    }))
    .map_err(|error| Failure::new("E_INTERNAL", format!("RPC 请求序列化失败：{error}")))?;
    let head = format!(
        "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-bridge-token: {}\r\nconnection: close\r\n\r\n",
        info.port,
        payload.len(),
        info.token()
    );
    let address = SocketAddr::from(([127, 0, 0, 1], info.port));
    let connect_timeout = Duration::from_millis(timeout_ms.clamp(1, 600_000));
    let mut stream = TcpStream::connect_timeout(&address, connect_timeout).map_err(|error| {
        Failure::new(
            "E_DAEMON",
            format!("连接 daemon 失败（127.0.0.1:{}）：{error}", info.port),
        )
    })?;
    let io_timeout = Duration::from_millis(timeout_ms.saturating_add(5_000).max(1));
    let _ = stream.set_read_timeout(Some(io_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(&payload))
        .map_err(|error| io_failure(&error, info))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| io_failure(&error, info))?;
    parse_rpc_response(&raw)
}

fn io_failure(error: &std::io::Error, info: &bb_client::DaemonInfo) -> Failure {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => Failure::new(
            "E_DAEMON_TIMEOUT",
            format!("等待 daemon 响应超时（127.0.0.1:{}）", info.port),
        ),
        _ => Failure::new(
            "E_DAEMON",
            format!("daemon 连接失败（127.0.0.1:{}）：{error}", info.port),
        ),
    }
}

/// 解析 HTTP 响应并取出 `/rpc` 的 JSON 体（chunked / content-length / EOF 三种定界）。
fn parse_rpc_response(raw: &[u8]) -> Result<Value, Failure> {
    let Some(head_end) = find_bytes(raw, b"\r\n\r\n") else {
        return Err(Failure::new("E_DAEMON", "daemon 响应缺少 HTTP 头"));
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let body_raw = &raw[head_end + 4..];
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let header = |name: &str| -> Option<String> {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            if key.trim().eq_ignore_ascii_case(name) {
                Some(value.trim().to_string())
            } else {
                None
            }
        })
    };
    let chunked = header("transfer-encoding")
        .map(|value| value.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    let body = if chunked {
        decode_chunked(body_raw)?
    } else if let Some(length) = header("content-length").and_then(|value| value.parse::<usize>().ok()) {
        body_raw[..body_raw.len().min(length)].to_vec()
    } else {
        body_raw.to_vec()
    };
    if status == 401 {
        return Err(Failure::new(
            "E_AUTH",
            "daemon 拒绝鉴权（HTTP 401）：检查 daemon.json 里的 token",
        ));
    }
    let text = String::from_utf8_lossy(&body);
    serde_json::from_str(&text)
        .map_err(|_| Failure::new("E_DAEMON", "daemon 响应不是 JSON"))
}

/// 解 `Transfer-Encoding: chunked`（`<hex>[;ext]\r\n<data>\r\n...0\r\n`）。
fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find_bytes(data, b"\r\n") else {
            return Err(Failure::new("E_DAEMON", "chunked 响应缺少长度行"));
        };
        let line = String::from_utf8_lossy(&data[..line_end]).to_string();
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            Failure::new("E_DAEMON", format!("chunked 响应长度非法：{size_text}"))
        })?;
        data = &data[line_end + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err(Failure::new("E_DAEMON", "chunked 响应被截断"));
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// 读 `daemon.json` 并按 Node `daemonInfo()` 的宽松口径解析。
///
/// Node 只检查 `port` 是数字、`token` 是字符串；旧 daemon 的状态文件可能没有
/// `pid`/`version`/`startedAt`/`tls`。这里先做同样的检查，再给缺省字段补占位值，
/// 交给 `bb-client::discovery::parse_daemon_json` 生成可复用的 `DaemonInfo`。
fn read_daemon_info(home: &Path) -> Result<bb_client::DaemonInfo, Failure> {
    let path = discovery::daemon_json_path(home);
    let text = std::fs::read(&path)
        .map_err(|_| daemon_failure(&path))
        .and_then(|bytes| {
            String::from_utf8(bytes).map_err(|_| daemon_failure(&path))
        })
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|_| daemon_failure(&path)))?;
    let mut root = text;
    let Some(object) = root.as_object_mut() else {
        return Err(daemon_failure(&path));
    };
    let port_ok = object
        .get("port")
        .and_then(Value::as_u64)
        .map(|port| (1..=65535).contains(&port))
        .unwrap_or(false);
    let token_ok = object.get("token").map(Value::is_string).unwrap_or(false);
    if !port_ok || !token_ok {
        return Err(daemon_failure(&path));
    }
    // MCP 只依赖 port/token；其余字段用占位值覆盖，避免旧文件或脏字段影响解析
    // （Node 的 daemonInfo() 同样不读取这些字段）。
    object.insert("pid".to_string(), json!(1));
    object.insert("version".to_string(), json!("mcp"));
    object.insert("startedAt".to_string(), json!(0));
    object.insert("tls".to_string(), json!(false));
    let synthetic = serde_json::to_string(&root).map_err(|_| daemon_failure(&path))?;
    discovery::parse_daemon_json(&path, &synthetic).map_err(|_| daemon_failure(&path))
}

/// Node `daemonInfo()==null` 时的统一 `E_DAEMON` 失败。
fn daemon_failure(path: &Path) -> Failure {
    Failure::new(
        "E_DAEMON",
        format!(
            "daemon 未运行（{} 不存在）；先运行 bridge status",
            path.display()
        ),
    )
}

/// `bb-client` 错误 → MCP 侧的失败（错误码与恢复建议沿用稳定码）。
pub fn client_failure(error: ClientError) -> Failure {
    // Node 的 daemonInfo() 在 daemon.json 缺失/坏 JSON/字段不对时一律返回 null，
    // 随后 rpc() 抛同一条 E_DAEMON 消息；这里沿用该文本（bb-client 的精确诊断不再外泄）。
    if let ClientError::NoDaemon { ref path, .. }
    | ClientError::BadJson { ref path, .. }
    | ClientError::ConfigInvalid { ref path, .. } = error
    {
        return Failure::new(
            error.code(),
            format!(
                "daemon 未运行（{} 不存在）；先运行 bridge status",
                path.display()
            ),
        );
    }
    Failure::new(error.code(), error.to_string())
}

/// 解释 daemon `/rpc` 响应体（`{ok,result}` / `{ok:false,error}`）。
pub fn interpret_rpc_body(body: &Value) -> Result<Value, Failure> {
    let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok {
        return Ok(body.get("result").cloned().unwrap_or(Value::Null));
    }
    let error = body.get("error");
    let code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or(crate::error::E_INTERNAL);
    let message = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("daemon 返回失败");
    Err(Failure::new(code, message))
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
