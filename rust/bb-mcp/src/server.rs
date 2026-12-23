//! MCP server 的请求分派 + stdio 读循环。
//!
//! 方法面：`initialize` / `tools/list` / `tools/call` / `ping` / `notifications/initialized`
//! （静默）/ `resources/list` / `resources/templates/list` / `resources/read` /
//! `resources/subscribe` / `resources/unsubscribe` / `prompts/list` / `prompts/get` /
//! `completion/complete` / `shutdown`、`exit` / 未知 method → -32601。
//!
//! `tools/call`：未知工具 → 校验 → 审批闸门 → 透传 `method[0]` → 包装结果；成功后回填
//! 观察/证据/时间线快照并推送 `notifications/resources/updated`（同一事件源）。

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::approval::{self, ApprovalSettings};
use crate::args;
use crate::config::{env_value, Runtime};
use crate::graph::ResourceGraph;
use crate::inflight::InFlightCall;
use crate::ledger::ApprovalLedger;
use crate::local_effects::{LocalEffect, LocalPlan, LocalPlanKind};
use crate::resources::{RecordResult, ResourceRegistry};
use crate::result;
use crate::rpc::{self, Decoded, Request};
use crate::subscriptions::SubscriptionRegistry;
use crate::tools::Contract;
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
    /// 当前默认会话（`BB_SESSION` 或 `session.start` 的结果）。
    pub(crate) session_id: Option<String>,
    /// 会话作用域（`BB_SESSION_SCOPE`）；按 scope 解析默认会话。
    pub(crate) session_scope: Option<String>,
}

impl State {
    fn new(runtime: &Runtime) -> Self {
        Self {
            resources: ResourceRegistry::new(runtime.clone()),
            subscriptions: SubscriptionRegistry::new(runtime.subscription_limits.clone()),
            last_resource_graph: None,
            last_subscriptions: Vec::new(),
            session_id: env_value("BB_SESSION"),
            session_scope: env_value("BB_SESSION_SCOPE"),
        }
    }
}

/// MCP server（持有冻结契约 + RPC 传输 + 审批设置 + 会话状态）。
pub struct Server<'a> {
    pub(crate) contract: &'a Contract,
    pub(crate) transport: &'a dyn RpcTransport,
    pub(crate) approval: ApprovalSettings,
    pub(crate) runtime: Runtime,
    pub(crate) state: Mutex<State>,
    /// 审批哈希链账本（内存、有界）。
    pub(crate) ledger: Mutex<ApprovalLedger>,
    /// 在途 `tools/call`（`notifications/cancelled` 用）。
    pub(crate) in_flight: Mutex<HashMap<String, Arc<InFlightCall>>>,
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
        let ledger =
            ApprovalLedger::new(runtime.approval_audit_enabled, crate::ledger::MAX_ENTRIES);
        Self {
            contract,
            transport,
            approval,
            runtime,
            state: Mutex::new(state),
            ledger: Mutex::new(ledger),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    /// 取会话状态锁（锁中毒时继续使用已有值，避免一次 panic 永久不可用）。
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// 取审批账本锁。
    pub(crate) fn ledger_lock(&self) -> MutexGuard<'_, ApprovalLedger> {
        self.ledger
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// 处理一行 stdio 文本（解码 + 分派；空行/通知/噪声不回帧）。
    pub fn handle_line(&self, text: &str) -> Outcome {
        match rpc::decode_line(text) {
            Decoded::Empty | Decoded::Ignore => Outcome::silent(),
            Decoded::Notification { method, params } => {
                if method == "notifications/cancelled" {
                    let notifications = self.cancel_request(&params);
                    Outcome {
                        message: None,
                        notifications,
                        exit: false,
                    }
                } else {
                    Outcome::silent()
                }
            }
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
                    let mut state = self.state();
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

    /// `tools/call`：校验 → 审批（记账/回执）→ 路由（会话注入/参数换算）→ 在途登记 →
    /// 调 daemon → 回填快照 → 包装结果。被取消的调用不回响应。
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
        // 审批闸门 + 账本/回执（需要审批的工具才产生审计字段）。
        let policy_meta = self
            .contract
            .list_entry(&name)
            .and_then(|entry| entry.get("_meta"))
            .and_then(|meta| meta.get("browser-bridge/policy"));
        let policy_view = approval::PolicyView::from_meta(policy_meta);
        let decision = {
            let mut ledger = self.ledger_lock();
            approval::decide(tool, params, &self.approval, &mut ledger, &policy_view)
        };
        if !decision.allowed {
            let gate = decision
                .gate
                .clone()
                .unwrap_or_else(|| result::unknown_tool(&name));
            return Outcome::reply(rpc::result_message(&request.id, gate));
        }
        let mut approval_meta: Vec<(&'static str, Value)> = Vec::new();
        if decision.required {
            approval_meta.push(("browser-bridge/approval-audit", decision.record.clone()));
            if let Some(receipt) = &decision.receipt {
                approval_meta.push(("browser-bridge/approval-receipt", receipt.clone()));
            }
        }
        let started = Instant::now();
        let progress_policy = crate::progress::policy_for(self.contract, &tool.name, &self.runtime);
        let token = crate::progress::token_from(params);
        let mut progress = progress_policy.as_ref().map(|policy| {
            crate::progress::ProgressSession::new(
                policy,
                token.clone(),
                self.runtime.progress_enabled,
            )
        });
        // 需要本地读盘/写盘/CLI 的工具先走本地计划；其余走通用 RPC 路由。
        let planned = match self.plan_local_tool(tool, &arguments) {
            Some(result) => result,
            None => self.resolve_route(tool, &arguments).map(|route| LocalPlan {
                kind: LocalPlanKind::Rpc {
                    method: route.method,
                    params: route.params,
                    timeout_ms: route.timeout_ms,
                },
                effect: match route.out {
                    Some(out) => LocalEffect::OperationOut(out),
                    None => LocalEffect::None,
                },
            }),
        };
        let plan = match planned {
            Ok(plan) => plan,
            Err(failure) => {
                let elapsed = elapsed_ms(started);
                let mut progress_notifications: Vec<Value> = Vec::new();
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
                apply_approval_meta(&mut value, &approval_meta);
                return Outcome::reply_with(
                    rpc::result_message(&request.id, value),
                    progress_notifications,
                );
            }
        };
        // 在途登记：取消通知按请求 id 找到这次调用。
        let key = crate::inflight::request_key(&request.id);
        let progress_enabled = progress
            .as_ref()
            .map(|session| session.enabled)
            .unwrap_or(false);
        let progress_class = progress
            .as_ref()
            .map(|session| session.class.clone())
            .unwrap_or_default();
        let call = Arc::new(InFlightCall::new(
            &tool.name,
            &tool.methods,
            token.clone(),
            progress_enabled,
            &progress_class,
        ));
        self.in_flight
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key.clone(), Arc::clone(&call));
        let mut progress_notifications: Vec<Value> = Vec::new();
        if let Some(session) = progress.as_mut() {
            if let Some(notification) = session.start(0) {
                progress_notifications.push(notification);
            }
        }
        let transport_result = match &plan.kind {
            LocalPlanKind::Rpc {
                method,
                params,
                timeout_ms,
            } => self.transport.call(method, params, *timeout_ms),
            LocalPlanKind::Cli { args } => crate::local_effects::run_cli_json(args),
            LocalPlanKind::Value(value) => Ok(value.clone()),
        };
        // 先判定终局：已取消 → 丢弃结果、不回响应；取消处理方已发出最终进度通知。
        let finished = call.finish();
        self.in_flight
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
        if !finished {
            return Outcome::silent();
        }
        let result =
            transport_result.and_then(|payload| self.apply_local_effect(plan.effect, payload));
        match result {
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
                apply_approval_meta(&mut value, &approval_meta);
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
                apply_approval_meta(&mut value, &approval_meta);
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
        let mut state = self.state();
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
}

/// 往 `tools/call` 结果的 `_meta` 里写一个字段。
fn insert_meta(value: &mut Value, key: &str, field: Value) {
    if let Some(meta) = value.get_mut("_meta").and_then(Value::as_object_mut) {
        meta.insert(key.to_string(), field);
    }
}

/// 把审批审计/回执字段写进结果 `_meta`（read/mutate 工具传空列表，不产生噪声）。
fn apply_approval_meta(value: &mut Value, entries: &[(&'static str, Value)]) {
    for (key, field) in entries {
        insert_meta(value, key, field.clone());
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

impl Server<'_> {
    /// 处理 `notifications/cancelled`：停止等待并 best-effort 转发 daemon 取消。
    ///
    /// 返回要写出的最终进度通知（没有令牌/未命中/已完成时为空）。未知请求静默忽略。
    pub fn cancel_request(&self, params: &Value) -> Vec<Value> {
        let Some(request_id) = params.get("requestId") else {
            return Vec::new();
        };
        let key = crate::inflight::request_key(request_id);
        let call = {
            let inflight = self
                .in_flight
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            inflight.get(&key).cloned()
        };
        let Some(call) = call else {
            return Vec::new();
        };
        let reason = match params.get("reason") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(value) => js_string_of(Some(value)),
        };
        // 已完成/已取消：不重复发通知、不重复转发。
        if !call.cancel(&reason) {
            return Vec::new();
        }
        self.cancel_remote(&call);
        call.cancel_notification(&reason).into_iter().collect()
    }

    /// 向 daemon 转发取消：`inflight.list` → 按方法筛选 → `command.cancel` 最近 N 个。
    /// 任何一步失败都忽略（取消是通知，不能把 server 打挂）。
    fn cancel_remote(&self, call: &InFlightCall) {
        let disabled = env_value("BB_MCP_CANCEL_REMOTE")
            .map(|value| {
                matches!(
                    value.to_ascii_lowercase().as_str(),
                    "off" | "0" | "false" | "disabled"
                )
            })
            .unwrap_or(false);
        if disabled || call.methods.is_empty() {
            return;
        }
        let limit = env_value("BB_MCP_CANCEL_MAX")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value >= 1)
            .map(|value| value.min(8) as usize)
            .unwrap_or(3);
        let Ok(listed) = self.transport.call("inflight.list", &json!({}), 3_000) else {
            return;
        };
        let rows: Vec<Value> = match &listed {
            Value::Array(items) => items.clone(),
            Value::Object(bag) => ["inflight", "commands", "entries"]
                .iter()
                .find_map(|key| bag.get(*key).and_then(Value::as_array).cloned())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let mut matched: Vec<Value> = rows
            .into_iter()
            .filter(|row| {
                row.get("method")
                    .and_then(Value::as_str)
                    .map(|method| call.methods.iter().any(|wanted| wanted == method))
                    .unwrap_or(false)
            })
            .collect();
        let started = |row: &Value| row.get("startedAt").and_then(Value::as_f64).unwrap_or(0.0);
        matched.sort_by(|left, right| {
            started(right)
                .partial_cmp(&started(left))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for row in matched.into_iter().take(limit) {
            let Some(id) = row.get("id") else {
                continue;
            };
            let _ = self
                .transport
                .call("command.cancel", &json!({"id": id}), 2_000);
        }
    }
}

/// 读循环交给执行线程的一项工作。
enum Work {
    /// 一条 JSON-RPC 请求（按到达顺序串行执行）。
    Request(Request),
    /// 一条非法信封（在队列里回错误帧，保持相对顺序）。
    Invalid {
        id: Value,
        rpc_code: i64,
        message: String,
    },
}

/// stdio 读循环：一行一条消息；stdout 只写协议消息（flush 每条），EOF 结束。
///
/// 所有请求按到达顺序交给执行线程串行处理（与同步读循环的输出顺序一致）；
/// 读线程只额外直接处理 `notifications/cancelled`，因此可以在 `tools/call` 阻塞在
/// daemon 调用期间立即停止等待、转发取消并发出最终进度通知。写 stdout 用互斥锁串行化
/// （每条消息一次完整写入），保证帧不交错。
pub fn serve(
    mut input: impl BufRead,
    output: impl Write + Send,
    server: &Server<'_>,
) -> std::io::Result<()> {
    let output = Mutex::new(output);
    let write_error: Mutex<Option<std::io::Error>> = Mutex::new(None);
    let stopped = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| -> std::io::Result<()> {
        let output = &output;
        let write_error = &write_error;
        let stopped = &stopped;
        let (sender, receiver) = std::sync::mpsc::channel::<Work>();
        let executor = scope.spawn(move || {
            for work in receiver {
                let outcome = match work {
                    Work::Request(request) => server.handle_request(&request),
                    Work::Invalid {
                        id,
                        rpc_code,
                        message,
                    } => Outcome::reply(rpc::error_message(&id, rpc_code, &message)),
                };
                write_outcome(output, write_error, &outcome);
                if outcome.exit {
                    stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            }
        });
        let mut buffer = Vec::new();
        loop {
            if stopped.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            buffer.clear();
            if input.read_until(b'\n', &mut buffer)? == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&buffer);
            match rpc::decode_line(&text) {
                Decoded::Empty | Decoded::Ignore => {}
                // 取消通知由读线程直接处理：不能被排在在途调用后面。
                Decoded::Notification { method, params } => {
                    if method == "notifications/cancelled" {
                        let notifications = server.cancel_request(&params);
                        let outcome = Outcome {
                            message: None,
                            notifications,
                            exit: false,
                        };
                        write_outcome(output, write_error, &outcome);
                    }
                }
                Decoded::Invalid {
                    id,
                    rpc_code,
                    message,
                } => {
                    let _ = sender.send(Work::Invalid {
                        id,
                        rpc_code,
                        message,
                    });
                }
                Decoded::Request(request) => {
                    let _ = sender.send(Work::Request(request));
                }
            }
        }
        drop(sender);
        let _ = executor.join();
        Ok(())
    })?;
    let error = write_error
        .into_inner()
        .unwrap_or_else(|error| error.into_inner());
    match error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// 把一条 outcome 的通知与主响应按顺序写出（锁内完成一次完整帧写入 + flush）。
fn write_outcome<W: Write>(
    output: &Mutex<W>,
    errors: &Mutex<Option<std::io::Error>>,
    outcome: &Outcome,
) {
    if outcome.notifications.is_empty() && outcome.message.is_none() {
        return;
    }
    let mut guard = output.lock().unwrap_or_else(|error| error.into_inner());
    let written = (|| -> std::io::Result<()> {
        for notification in &outcome.notifications {
            guard.write_all(rpc::serialize(notification).as_bytes())?;
        }
        if let Some(message) = &outcome.message {
            guard.write_all(rpc::serialize(message).as_bytes())?;
        }
        guard.flush()
    })();
    if let Err(error) = written {
        let mut slot = errors.lock().unwrap_or_else(|error| error.into_inner());
        if slot.is_none() {
            *slot = Some(error);
        }
    }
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
