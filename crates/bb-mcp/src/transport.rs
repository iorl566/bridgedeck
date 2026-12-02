//! daemon RPC 传输层：`bb-client`（发现 `daemon.json` → `POST /rpc`），**不自动拉起 daemon**。
//!
//! 与 Node `mcp/server.mjs` 的 `daemonInfo()` + `rpc()` 对齐：
//! - `daemon.json` 不存在/不可解析 → `E_DAEMON`，消息为
//!    `daemon 未运行（<daemon.json> 不存在）；先运行 bridge status`（与 Node 逐字一致）；
//! - daemon 返回 `{ok:false,error:{code,message}}` → 原样透传 `code`（缺省 `E_INTERNAL`）；
//! - `{ok:true,result}` → 返回 `result`（缺省 `null`）。
//!
//! 差异（如实记录）：bb-client 对 tls:true / chunked 等能力问题有独立错误码
//! （`E_UNSUPPORTED_CAPABILITY`），Node 侧没有等价路径。

use std::path::{Path, PathBuf};

use bb_client::{discovery, http, ClientError};
use serde_json::Value;

use crate::error::Failure;

/// 一次工具调用需要的 RPC 传输能力（可注入 mock，便于离线单测）。
pub trait RpcTransport {
    /// 调一次 daemon RPC；`params` 由 `tools/call` 的 `arguments` 原样透传。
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
        let info = discovery::read_daemon_info(&self.home).map_err(client_failure)?;
        if info.tls {
            return Err(client_failure(ClientError::TlsUnsupported {
                path: info.path.clone(),
            }));
        }
        let body = http::post_rpc(&info, method, params, timeout_ms).map_err(client_failure)?;
        interpret_rpc_body(&body)
    }
}

/// `bb-client` 错误 → MCP 侧的失败（错误码与恢复建议沿用稳定码）。
pub fn client_failure(error: ClientError) -> Failure {
    // Node 的 daemonInfo() 在 daemon.json 缺失/坏 JSON/字段不对时一律返回 null，
    // 随后 rpc() 抛同一条 E_DAEMON 消息；这里对齐该文本（bb-client 的精确诊断不再外泄）。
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
