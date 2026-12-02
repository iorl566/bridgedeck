//! MCP server 的请求分派 + stdio 读循环。
//!
//! 方法面（Phase 2）：`initialize` / `tools/list` / `tools/call` / `ping` /
//! `notifications/initialized`（静默）/ `shutdown`、`exit`（回 `{}` 后退出）/ 未知 method → -32601。
//!
//! `tools/call` 的流程与 Node 逐步对齐：
//! 1. 未知工具 → `isError:true` 的 result（`未知工具：<name>`）；
//! 2. 入参校验失败 → `isError:true` + `_meta["browser-bridge/validation"]`；
//! 3. 审批闸门 → `E_HUMAN_GATE`（见 [`crate::approval`]）；
//! 4. 用 `tools[i].method[0]` 经 [`RpcTransport`] 透传 `arguments`，包装成 Node 同形状 result。

use std::io::{BufRead, Write};
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::approval::{self, ApprovalSettings};
use crate::args;
use crate::error::Failure;
use crate::result;
use crate::rpc::{self, Decoded, Request};
use crate::tools::{Contract, Tool};
use crate::transport::RpcTransport;

/// initialize 的 `instructions`（Phase 2 的真实能力边界，不抄 Node 的完整清单）。
const INSTRUCTIONS: &str = "BridgeDeck Rust MCP（Phase 2）。先 browser_status 确认环境；read 级工具可直接调用；destructive 工具在开启审批（BB_MCP_APPROVAL）时需要在该次 tools/call 的 params._meta 里传 \"browser-bridge/approval\": \"confirmed\" 才会放行，browser_update 恒定需要确认。tools/call 会把 arguments 原样透传给 daemon 协议方法；失败时 _meta[\"browser-bridge/error\"] 给出 category/retryable/retryDelayMs 恢复建议。已知边界：本地工具（无协议方法映射）与 resources/prompts/completion/progress 尚未实现；多方法工具只透传 method[0]；tools/list 条目与 Node 实测输出逐字一致（含 title/annotations/_meta）。";

/// MCP server（持有冻结契约 + RPC 传输 + 审批设置）。
pub struct Server<'a> {
    contract: &'a Contract,
    transport: &'a dyn RpcTransport,
    approval: ApprovalSettings,
}

/// 一条输入行处理完的产物。
pub struct Outcome {
    /// 要写回 stdout 的 JSON-RPC 消息（`None` = 静默）。
    pub message: Option<Value>,
    /// 是否在写完消息后退出进程（`shutdown` / `exit`）。
    pub exit: bool,
}

impl Outcome {
    /// 不回帧（通知/噪声）。
    pub fn silent() -> Self {
        Self {
            message: None,
            exit: false,
        }
    }

    /// 回一帧。
    pub fn reply(message: Value) -> Self {
        Self {
            message: Some(message),
            exit: false,
        }
    }

    /// 回一帧后退出。
    pub fn exiting(message: Value) -> Self {
        Self {
            message: Some(message),
            exit: true,
        }
    }
}

impl<'a> Server<'a> {
    /// 构造 server。
    pub fn new(
        contract: &'a Contract,
        transport: &'a dyn RpcTransport,
        approval: ApprovalSettings,
    ) -> Self {
        Self {
            contract,
            transport,
            approval,
        }
    }

    /// 处理一行 stdio 文本（解码 + 分派；空行/通知/噪声不回帧）。
    pub fn handle_line(&self, text: &str) -> Outcome {
        match rpc::decode_line(text) {
            Decoded::Empty | Decoded::Ignore | Decoded::Notification { .. } => Outcome::silent(),
            Decoded::Invalid {
                id,
                rpc_code,
                message,
            } => Outcome::reply(rpc::error_message(&id, rpc_code, &message)),
            Decoded::Request(request) => self.handle_request(&request),
        }
    }

    /// 处理一条 JSON-RPC 请求。
    pub fn handle_request(&self, request: &Request) -> Outcome {
        match request.method.as_str() {
            "initialize" => Outcome::reply(rpc::result_message(
                &request.id,
                self.initialize(&request.params),
            )),
            "notifications/initialized" | "initialized" => Outcome::silent(),
            "ping" => Outcome::reply(rpc::result_message(&request.id, json!({}))),
            "tools/list" => Outcome::reply(rpc::result_message(&request.id, self.tools_list())),
            "tools/call" => Outcome::reply(rpc::result_message(
                &request.id,
                self.tools_call(&request.params),
            )),
            "shutdown" | "exit" => Outcome::exiting(rpc::result_message(&request.id, json!({}))),
            other => Outcome::reply(rpc::error_message(
                &request.id,
                rpc::code::METHOD_NOT_FOUND,
                &format!("Method not found: {other}"),
            )),
        }
    }

    /// `initialize`：serverInfo 与 Node 对齐；客户端 capabilities 一律忽略（不校验）。
    fn initialize(&self, params: &Value) -> Value {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let negotiated = rpc::negotiate(requested);
        json!({
            "protocolVersion": negotiated.version,
            "capabilities": {
                "tools": {"listChanged": false},
                "experimental": {
                    "browser-bridge/wire": rpc::wire_snapshot(&negotiated),
                    "browser-bridge/error-map": crate::error::error_map_snapshot(),
                },
            },
            "serverInfo": {"name": crate::SERVER_NAME, "version": crate::SERVER_VERSION},
            "instructions": INSTRUCTIONS,
        })
    }

    /// `tools/list`：95 条工具条目**原样**来自冻结契约的 `listEntries`
    /// （与 Node `tools/list` 实测输出一致，含 title / annotations / _meta.policy）。
    fn tools_list(&self) -> Value {
        let mut out = Map::new();
        out.insert(
            "tools".to_string(),
            Value::Array(self.contract.list_entries.clone()),
        );
        // 列表级 _meta 必须嵌在 "_meta" 下（不是平铺到 result 顶层），否则与 Node 结构不符。
        if let Some(meta) = &self.contract.list_meta {
            out.insert("_meta".to_string(), meta.clone());
        }
        Value::Object(out)
    }

    /// `tools/call`：校验 → 审批 → 透传 `method[0]` → 包装结果。
    fn tools_call(&self, params: &Value) -> Value {
        let name = js_string_of(params.get("name"));
        let Some(tool) = self.contract.tool(&name) else {
            return result::unknown_tool(&name);
        };
        let arguments = normalize_arguments(params.get("arguments"));
        if let Err(errors) = args::validate(&tool.input_schema, &arguments) {
            return result::validation_failure(tool, &errors);
        }
        if let Some(gate) = approval::gate_result(tool, params, &self.approval) {
            return gate;
        }
        let Some(method) = tool.primary_method() else {
            return self.unsupported_local(tool);
        };
        let started = Instant::now();
        match self.transport.call(method, &arguments, tool.timeout_ms()) {
            Ok(payload) => result::success(tool, &payload, elapsed_ms(started)),
            Err(failure) => result::failure(&failure, tool, elapsed_ms(started)),
        }
    }

    /// 本地工具（没有协议方法）在 Phase 2 明确拒绝，而不是假装执行成功。
    fn unsupported_local(&self, tool: &Tool) -> Value {
        let failure = Failure::new(
            "E_UNSUPPORTED_CAPABILITY",
            format!(
                "工具 {} 没有协议方法映射（本地工具），Rust MCP Phase 2 未实现本地执行；请用 Node MCP server",
                tool.name
            ),
        );
        result::failure(&failure, tool, 0)
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Node 语义的 `arguments` 归一化：`(params.arguments || {})`。
fn normalize_arguments(raw: Option<&Value>) -> Value {
    if js_falsy(raw) {
        json!({})
    } else {
        raw.cloned().unwrap_or_else(|| json!({}))
    }
}

/// JS 真值语义（只覆盖 `arguments` 归一化用到的假值）。
fn js_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(Value::String(text)) => text.is_empty(),
        _ => false,
    }
}

/// Node `String(value)` 的近似（只用于"未知工具：<name>"与参数归一化的诊断文本）。
fn js_string_of(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => js_number(number),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string_of(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

fn js_number(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_i64() {
        return value.to_string();
    }
    if let Some(value) = number.as_u64() {
        return value.to_string();
    }
    let value = number.as_f64().unwrap_or(0.0);
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// stdio 读循环：一行一条消息；stdout 只写协议消息（flush 每条），EOF 结束。
pub fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    server: &Server<'_>,
) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        if input.read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&buffer);
        let outcome = server.handle_line(&text);
        if let Some(message) = &outcome.message {
            output.write_all(rpc::serialize(message).as_bytes())?;
            output.flush()?;
        }
        if outcome.exit {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "server_serve_tests.rs"]
mod serve_tests;
