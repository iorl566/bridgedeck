//! MCP server 的请求分派 + stdio 读循环。
//!
//! 方法面：`initialize` / `tools/list` / `tools/call` / `ping` / `notifications/initialized`
//! （静默）/ `resources/list` / `resources/templates/list` / `resources/read` /
//! `resources/subscribe` / `resources/unsubscribe` / `prompts/list` / `prompts/get` /
//! `completion/complete` / `shutdown`、`exit` / 未知 method → -32601。
//!
//! `tools/call`：未知工具 → 校验 → 审批闸门 → 透传 `method[0]` → 包装结果；成功后回填
//! 观察/证据/时间线快照并推送 `notifications/resources/updated`（同一事件源）。

use std::cell::RefCell;
use std::io::{BufRead, Write};
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::approval::{self, ApprovalSettings};
use crate::args;
use crate::config::Runtime;
use crate::error::Failure;
use crate::graph::ResourceGraph;
use crate::resources::{RecordResult, ResourceRegistry};
use crate::result;
use crate::rpc::{self, Decoded, Request};
use crate::subscriptions::SubscriptionRegistry;
use crate::tools::{Contract, Tool};
use crate::transport::RpcTransport;

/// 会话级可变状态。
pub(crate) struct State {
    /// 资源注册表（快照存储 + 持久化 + 更新事件统计）。
    pub(crate) resources: ResourceRegistry,
    /// 资源订阅集合。
    pub(crate) subscriptions: SubscriptionRegistry,
    /// 上一次 resources/list 的图谱（graphDiff 的上一次快照）。
    pub(crate) last_resource_graph: Option<ResourceGraph>,
    /// 上一次 subscribe/unsubscribe 回执时的订阅条目（diff 的上一次条目）。
    pub(crate) last_subscriptions: Vec<Value>,
}

impl State {
    fn new(runtime: &Runtime) -> Self {
        Self {
            resources: ResourceRegistry::new(runtime.clone()),
            subscriptions: SubscriptionRegistry::new(runtime.subscription_limits.clone()),
            last_resource_graph: None,
            last_subscriptions: Vec::new(),
        }
    }
}

/// MCP server（持有冻结契约 + RPC 传输 + 审批设置 + 会话状态）。
pub struct Server<'a> {
    pub(crate) contract: &'a Contract,
    pub(crate) transport: &'a dyn RpcTransport,
    pub(crate) approval: ApprovalSettings,
    pub(crate) runtime: Runtime,
    pub(crate) state: RefCell<State>,
}

/// 一条输入行处理完的产物。
pub struct Outcome {
    /// 主响应消息（`None` 表示纯通知/静默）。
    pub message: Option<Value>,
    /// 主响应之前要写出的通知消息（`notifications/resources/updated` 等）。
    pub notifications: Vec<Value>,
    /// 是否在写完消息后退出进程（`shutdown` / `exit`）。
    pub exit: bool,
}

impl Outcome {
    /// 不回帧（通知/噪声）。
    pub fn silent() -> Self {
        Self {
            message: None,
            notifications: Vec::new(),
            exit: false,
        }
    }

    /// 回一帧。
    pub fn reply(message: Value) -> Self {
        Self {
            message: Some(message),
            notifications: Vec::new(),
            exit: false,
        }
    }

    /// 回一帧并带出通知（通知先写）。
    pub fn reply_with(message: Value, notifications: Vec<Value>) -> Self {
        Self {
            message: Some(message),
            notifications,
            exit: false,
        }
    }

    /// 回一帧后退出。
    pub fn exiting(message: Value) -> Self {
        Self {
            message: Some(message),
            notifications: Vec::new(),
            exit: true,
        }
    }
}

impl<'a> Server<'a> {
    /// 按进程环境构造 server（生产入口）。
    pub fn new(
        contract: &'a Contract,
        transport: &'a dyn RpcTransport,
        approval: ApprovalSettings,
    ) -> Self {
        Self::with_runtime(contract, transport, approval, Runtime::from_env())
    }

    /// 指定运行时配置构造 server（测试/自测用，避免读写用户目录）。
    pub fn with_runtime(
        contract: &'a Contract,
        transport: &'a dyn RpcTransport,
        approval: ApprovalSettings,
        runtime: Runtime,
    ) -> Self {
        let state = State::new(&runtime);
        Self {
            contract,
            transport,
            approval,
            runtime,
            state: RefCell::new(state),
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
        let id = &request.id;
        match request.method.as_str() {
            "initialize" => {
                Outcome::reply(rpc::result_message(id, self.initialize(&request.params)))
            }
            "notifications/initialized" | "initialized" => Outcome::silent(),
            "ping" => Outcome::reply(rpc::result_message(id, json!({}))),
            "tools/list" => Outcome::reply(rpc::result_message(id, self.tools_list())),
            "tools/call" => self.tools_call(request),
            "resources/list" => self.resources_list(id, &request.params),
            "resources/templates/list" => self.resources_templates_list(id, &request.params),
            "resources/read" => self.resources_read(id, &request.params),
            "resources/subscribe" => self.resources_subscription(id, &request.params, true),
            "resources/unsubscribe" => self.resources_subscription(id, &request.params, false),
            "prompts/list" => self.prompts_list(id, &request.params),
            "prompts/get" => self.prompts_get(id, &request.params),
            "completion/complete" => self.completion_complete(id, &request.params),
            "shutdown" | "exit" => {
                {
                    let mut state = self.state.borrow_mut();
                    state.subscriptions.clear(&request.method);
                    state.last_subscriptions = Vec::new();
                }
                Outcome::exiting(rpc::result_message(id, json!({})))
            }
            other => Outcome::reply(rpc::error_message(
                id,
                rpc::code::METHOD_NOT_FOUND,
                &format!("Method not found: {other}"),
            )),
        }
    }

    /// `tools/call`：校验 → 审批 → 透传 `method[0]` → 回填快照 → 包装结果。
    fn tools_call(&self, request: &Request) -> Outcome {
        let params = &request.params;
        let name = js_string_of(params.get("name"));
        let Some(tool) = self.contract.tool(&name) else {
            return Outcome::reply(rpc::result_message(
                &request.id,
                result::unknown_tool(&name),
            ));
        };
        let arguments = normalize_arguments(params.get("arguments"));
        if let Err(errors) = args::validate(&tool.input_schema, &arguments) {
            return Outcome::reply(rpc::result_message(
                &request.id,
                result::validation_failure(tool, &errors),
            ));
        }
        if let Some(gate) = approval::gate_result(tool, params, &self.approval) {
            return Outcome::reply(rpc::result_message(&request.id, gate));
        }
        let Some(method) = tool.primary_method() else {
            return Outcome::reply(rpc::result_message(
                &request.id,
                self.unsupported_local(tool),
            ));
        };
        let started = Instant::now();
        let policy = crate::progress::policy_for(self.contract, &tool.name, &self.runtime);
        let token = crate::progress::token_from(params);
        let mut progress = policy.as_ref().map(|policy| {
            crate::progress::ProgressSession::new(policy, token, self.runtime.progress_enabled)
        });
        let mut progress_notifications: Vec<Value> = Vec::new();
        if let Some(session) = progress.as_mut() {
            if let Some(notification) = session.start(0) {
                progress_notifications.push(notification);
            }
        }
        match self.transport.call(method, &arguments, tool.timeout_ms()) {
            Ok(payload) => {
                let elapsed = elapsed_ms(started);
                if let Some(session) = progress.as_mut() {
                    if let Some(notification) = session.finish(elapsed) {
                        progress_notifications.push(notification);
                    }
                }
                let (recorded, resource_notifications) =
                    self.record_tool_result(&tool.name, &arguments, &payload);
                let mut value = result::success(tool, &payload, elapsed);
                apply_recorded_meta(&mut value, &recorded);
                if let Some(session) = &progress {
                    insert_meta(
                        &mut value,
                        "browser-bridge/progress",
                        session.result_meta(elapsed),
                    );
                }
                let mut notifications = progress_notifications;
                notifications.extend(resource_notifications);
                Outcome::reply_with(rpc::result_message(&request.id, value), notifications)
            }
            Err(failure) => {
                let elapsed = elapsed_ms(started);
                if let Some(session) = progress.as_mut() {
                    if let Some(notification) = session.fail(failure.normalized_code(), elapsed) {
                        progress_notifications.push(notification);
                    }
                }
                let mut value = result::failure(&failure, tool, elapsed);
                if let Some(session) = &progress {
                    insert_meta(
                        &mut value,
                        "browser-bridge/progress",
                        session.result_meta(elapsed),
                    );
                }
                Outcome::reply_with(
                    rpc::result_message(&request.id, value),
                    progress_notifications,
                )
            }
        }
    }

    /// 工具成功后的快照回填 + 订阅通知（同一事件源）。
    fn record_tool_result(
        &self,
        tool_name: &str,
        arguments: &Value,
        payload: &Value,
    ) -> (Option<RecordResult>, Vec<Value>) {
        let mut state = self.state.borrow_mut();
        let recorded = state
            .resources
            .record_tool_result(tool_name, arguments, payload);
        let Some(recorded) = recorded else {
            return (None, Vec::new());
        };
        let mut notifications = Vec::new();
        for event in &recorded.updates {
            let uris: Vec<String> = event
                .get("uris")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let (messages, _report) = state.subscriptions.notify_updated(&uris, event);
            notifications.extend(messages);
        }
        (Some(recorded), notifications)
    }

    /// 本地工具（没有协议方法）明确拒绝，而不是假装执行成功。
    fn unsupported_local(&self, tool: &Tool) -> Value {
        let failure = Failure::new(
            "E_UNSUPPORTED_CAPABILITY",
            format!(
                "工具 {} 没有协议方法映射（本地工具）；bb-mcp 尚未实现本地执行",
                tool.name
            ),
        );
        result::failure(&failure, tool, 0)
    }
}

/// 往 `tools/call` 结果的 `_meta` 里写一个字段。
fn insert_meta(value: &mut Value, key: &str, field: Value) {
    if let Some(meta) = value.get_mut("_meta").and_then(Value::as_object_mut) {
        meta.insert(key.to_string(), field);
    }
}

/// 把快照回填结果写进 `tools/call` 的 `_meta`（与现有实现的字段一致）。
fn apply_recorded_meta(value: &mut Value, recorded: &Option<RecordResult>) {
    let Some(recorded) = recorded else { return };
    let Some(meta) = value.get_mut("_meta").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(snapshot) = &recorded.snapshot {
        meta.insert("browser-bridge/snapshot".to_string(), snapshot.clone());
    }
    if !recorded.updates.is_empty() {
        let uris: Vec<Value> = recorded
            .updates
            .iter()
            .flat_map(|event| {
                event
                    .get("uris")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let action = recorded
            .updates
            .last()
            .and_then(|event| event.get("action"))
            .cloned()
            .unwrap_or(Value::Null);
        meta.insert(
            "browser-bridge/resource-updates".to_string(),
            json!({"count": recorded.updates.len(), "uris": uris, "action": action}),
        );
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
        for notification in &outcome.notifications {
            output.write_all(rpc::serialize(notification).as_bytes())?;
        }
        if let Some(message) = &outcome.message {
            output.write_all(rpc::serialize(message).as_bytes())?;
        }
        if !outcome.notifications.is_empty() || outcome.message.is_some() {
            output.flush()?;
        }
        if outcome.exit {
            break;
        }
    }
    Ok(())
}

/// `tools/list` 的 result（条目原样来自冻结契约）。
pub(crate) fn tool_list_result(contract: &Contract) -> Value {
    let mut out = Map::new();
    out.insert(
        "tools".to_string(),
        Value::Array(contract.list_entries.clone()),
    );
    if let Some(meta) = &contract.list_meta {
        out.insert("_meta".to_string(), meta.clone());
    }
    Value::Object(out)
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "server_serve_tests.rs"]
mod serve_tests;
