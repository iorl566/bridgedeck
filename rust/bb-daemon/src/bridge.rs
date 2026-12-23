//! 扩展命令转发：把 session/instance 归属的 RPC 方法变成一次真实的
//! `{type:'call', id, method, params}` → 扩展 → `{type:'call-res', id, ok, result|error}` 往返。
//!
//! 校验顺序与 Node daemon 一致（这样"没有扩展/没有会话/参数不对"的错误码能逐一对齐）：
//! 1. `schema.required` 缺参 → `E_BAD_ARG`；
//! 2. `session` 归属方法缺 session 参数、或 session 未登记 → `E_NO_SESSION`；
//! 3. 没有任何已连接扩展 → `E_NO_BROWSER`；
//! 4. 转发并等待响应；超时 → `E_TIMEOUT`；实例断开 → `E_NO_BROWSER`。
//!
//! 会话登记：`session.start`/`session.start_tracked` 成功后，从响应里取 sessionId 绑定到实例。

use serde_json::{json, Value};

use crate::catalog;
use crate::rpc::RpcResponse;
use crate::state::DaemonState;
use crate::ws::{encode_frame, OpCode};

/// 默认等待扩展响应的上限（Node 用 60s 量级；参数里带 `timeoutMs` 时以参数为准）。
const DEFAULT_TIMEOUT_MS: u64 = 60_000;

fn bad_arg(message: &str) -> RpcResponse {
    RpcResponse::error(200, "E_BAD_ARG", message)
}

fn no_session() -> RpcResponse {
    RpcResponse::error(
        200,
        "E_NO_SESSION",
        "没有匹配的会话；先 bridge session start（或 bridge open <url>）",
    )
}

fn no_browser() -> RpcResponse {
    RpcResponse::error(
        200,
        "E_NO_BROWSER",
        "没有已连接的浏览器扩展；请在 Chrome/Edge 中启用 BridgeDeck 扩展",
    )
}

/// WAL 变更闸门：该 tab 存在崩溃遗留的 unknown 意图时，拒绝新的副作用动作/借用。
fn wal_gate_response(state: &DaemonState, tab_id: u64) -> Option<RpcResponse> {
    if !crate::intent_wal::IntentWal::gate_enabled() {
        return None;
    }
    let unknown = state.intent_wal().unknown_for_tab(tab_id);
    if unknown.is_empty() {
        return None;
    }
    let ids: Vec<String> = unknown
        .iter()
        .map(|intent| {
            intent
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string()
        })
        .collect();
    let mut response = RpcResponse::error(
        200,
        "E_ACTION_BLOCKED",
        &format!(
            "该 tab 上一次副作用动作结果不确定（崩溃遗留）：{}；先执行 bridge ledger resolve <id> 确认后重试",
            ids.join(", ")
        ),
    );
    response.payload["data"] = json!({
        "reason": "uncertain_prior_effect",
        "pending": ids,
        "fix": "bridge ledger resolve <id>",
        "disableGate": "BB_WAL_GATE=0（仅演练用）",
    });
    Some(response)
}

/// 方法是否由扩展执行（`session` / `instance` 归属）。
/// 会话队列旁路方法：这些方法本身在等待/解除另一个命令，排在它后面会死锁。
pub(crate) fn bypasses_queue(method: &str) -> bool {
    matches!(
        method,
        "operation.await"
            | "operation.cancel"
            | "record.await"
            | "dialog.status"
            | "dialog.accept"
            | "dialog.dismiss"
            | "cooperate.wait"
            | "cooperate.handback"
            | "cooperate.sync"
            | "wait-for-navigation"
            | "debug.fetch_probe"
            | "request-help"
            | "session.pause"
            | "session.resume"
            | "session.rebind"
    )
}

pub fn is_extension_method(method: &str) -> bool {
    // `session.start` 在目录里标 local（daemon 管会话），但它必须由扩展开窗，
    // 因此和 session/instance 一样走转发；没有扩展时同样回 E_NO_BROWSER（与 Node 一致）。
    if matches!(method, "session.start" | "session.start_tracked") {
        return true;
    }
    catalog::meta(method)
        .map(|meta| meta.owner == "session" || meta.owner == "instance")
        .unwrap_or(false)
}

/// 变异方法：浏览器状态/瞬时输入，及会话状态机里需要账本的覆盖项（与当前 CLI 口径一致）。
fn is_mutating(method: &str) -> bool {
    matches!(
        catalog::effect(method),
        "transient_input" | "browser_mutation"
    ) || matches!(
        method,
        "session.start"
            | "session.start_tracked"
            | "session.stop"
            | "session.rebind"
            | "session.pause"
            | "plan"
    )
}

/// 成功回包标注 `effectState=committed`（业务失败/只读方法保持原样）。
fn annotate_effect_success(result: &mut Value, method: &str) {
    if !is_mutating(method) {
        return;
    }
    let Some(object) = result.as_object_mut() else {
        return;
    };
    if object.get("ok").and_then(Value::as_bool) == Some(false)
        || object.get("failed").and_then(Value::as_bool) == Some(true)
        || object.contains_key("failedAt")
        || object.contains_key("effectState")
        || object.contains_key("effect_state")
    {
        return;
    }
    object.insert("effectState".to_string(), json!("committed"));
}

/// 通知扩展取消一条在途命令。
pub(crate) fn cancel_inflight(
    state: &DaemonState,
    handle: &std::sync::Arc<crate::state::ExtensionHandle>,
    call_id: u64,
) {
    send_command_no_wait(state, handle, "cancel", &json!({"rpc_id": call_id}));
}

/// 发一条命令但**不等回包**（session.stop 关 tab 这类"尽力而为"的收尾用）。
///
/// 仍走正规 `cmd` 帧；扩展会回一个 `res`，因为没登记 pending 会被静默丢弃。
fn send_command_no_wait(
    state: &DaemonState,
    handle: &std::sync::Arc<crate::state::ExtensionHandle>,
    method: &str,
    params: &Value,
) {
    let call_id = state.next_call_id();
    let frame = json!({
        "type": "cmd",
        "id": call_id,
        "method": method,
        "params": params,
        "timeoutMs": 5_000,
    });
    let _ = handle.write_frame(&encode_frame(
        true,
        OpCode::Text,
        frame.to_string().as_bytes(),
        None,
    ));
}

/// 向指定扩展实例发一条命令并等待响应（`cmd` → `call-res`）。
///
/// 返回 `Ok(result)` 或 `Err(RpcResponse)`（错误信封已按协议映射）。
pub fn call_extension(
    state: &DaemonState,
    handle: &std::sync::Arc<crate::state::ExtensionHandle>,
    method: &str,
    params: &Value,
    timeout_ms: u64,
) -> Result<Value, RpcResponse> {
    let call_id = state.next_call_id();
    let receiver = state.register_pending(call_id);
    let frame = json!({
        "type": "cmd",
        "id": call_id,
        "method": method,
        "params": params,
        "timeoutMs": timeout_ms,
    });
    if handle
        .write_frame(&encode_frame(
            true,
            OpCode::Text,
            frame.to_string().as_bytes(),
            None,
        ))
        .is_err()
    {
        state.resolve_pending(
            call_id,
            json!({"ok": false, "error": {"code": "E_NO_BROWSER", "message": "写入扩展失败"}}),
        );
    }
    match receiver.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(message) => {
            let ok = message.get("ok").and_then(Value::as_bool) == Some(true);
            if ok {
                Ok(message.get("result").cloned().unwrap_or(Value::Null))
            } else {
                let code = message
                    .get("error")
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("E_INTERNAL")
                    .to_string();
                let text = message
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("扩展返回失败")
                    .to_string();
                Err(RpcResponse::error(200, &code, &text))
            }
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(RpcResponse::error(
            200,
            "E_TIMEOUT",
            &format!("等待扩展响应超时（{timeout_ms} ms）：{method}"),
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(no_browser()),
    }
}

fn new_session_id() -> String {
    // 与 Node `newSessionId` 一致：4 位小写字母。
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    let bytes = crate::random::random_token_hex();
    bytes
        .bytes()
        .take(4)
        .map(|byte| LETTERS[usize::from(byte) % LETTERS.len()] as char)
        .collect()
}

/// 选择目标浏览器实例：显式 id/浏览器名/实例名精确匹配；未指定时优先 edge → chrome → 最新连接。
fn pick_handle(
    state: &DaemonState,
    browser_spec: Option<&str>,
) -> Result<std::sync::Arc<crate::state::ExtensionHandle>, RpcResponse> {
    let handles = state.extension_handles();
    if handles.is_empty() {
        return Err(no_browser());
    }
    let connected_at = |handle: &std::sync::Arc<crate::state::ExtensionHandle>| {
        handle.info.get("connectedAt").and_then(Value::as_u64).unwrap_or(0)
    };
    if let Some(spec) = browser_spec.map(str::trim).filter(|value| !value.is_empty()) {
        for handle in &handles {
            let info = &handle.info;
            let matches = ["instanceId", "browser", "name"].iter().any(|key| {
                info.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.eq_ignore_ascii_case(spec))
            });
            if matches {
                return Ok(handle.clone());
            }
        }
        return Err(RpcResponse::error(
            200,
            "E_NO_BROWSER",
            &format!("没有匹配的浏览器实例：{spec}"),
        ));
    }
    let mut sorted = handles;
    sorted.sort_by_key(|handle| connected_at(handle));
    let pick_last = |pool: Vec<std::sync::Arc<crate::state::ExtensionHandle>>| pool.last().cloned();
    let edge: Vec<_> = sorted
        .iter()
        .filter(|handle| handle.info.get("browser").and_then(Value::as_str) == Some("edge"))
        .cloned()
        .collect();
    if let Some(handle) = pick_last(edge) {
        return Ok(handle);
    }
    let chrome: Vec<_> = sorted
        .iter()
        .filter(|handle| handle.info.get("browser").and_then(Value::as_str) == Some("chrome"))
        .cloned()
        .collect();
    if let Some(handle) = pick_last(chrome) {
        return Ok(handle);
    }
    Ok(sorted
        .last()
        .cloned()
        .expect("handles 非空已在前面检查"))
}

/// `session.start`：daemon 本地编排（选实例 → 扩展 `window.newAgent` / `tab.borrow` → 登记会话）。
///
/// 对齐 Node `daemon/session-start.js` 的三条分支：默认开新 Agent 窗口；`--tab` 借用用户
/// 标签页（扩展开启确认条，daemon 只路由与登记）；`--share` 加入同 tab 已有会话（不抢主会话）。
pub fn start_session(state: &DaemonState, params: &Value) -> RpcResponse {
    // 可恢复启动（requestId）：过期拒绝、已取消墓碑拒绝、已就绪复用同一会话。
    if let Some(raw) = params.get("requestId").and_then(Value::as_str) {
        match crate::start_journal::normalize_start_token(raw) {
            Err(error) => return RpcResponse::error(200, error.code(), error.message()),
            Ok(token) => {
                if let Some(entry) = state.start_journal().get(&token) {
                    if entry.get("state").and_then(Value::as_str) == Some("cancelled") {
                        return RpcResponse::error(
                            200,
                            "E_REQUEST_CANCELLED",
                            &format!("该 requestId 已被取消，不能再次启动：{token}"),
                        );
                    }
                    if let Some(existing) = entry
                        .pointer("/result/sessionId")
                        .and_then(Value::as_str)
                    {
                        if let Some(mut record) = state.session_record(existing) {
                            if let Some(object) = record.as_object_mut() {
                                object.insert("reused".to_string(), Value::Bool(true));
                                object.insert(
                                    "requestId".to_string(),
                                    Value::String(token.clone()),
                                );
                            }
                            return RpcResponse::ok(record);
                        }
                    }
                }
            }
        }
    }
    let share = params
        .get("share")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let wanted_tab = params.get("tab").and_then(Value::as_u64);
    if share && wanted_tab.is_none() {
        return bad_arg("session.start --share 需要 --tab <tabId>");
    }
    let handle = match pick_handle(state, params.get("browser").and_then(Value::as_str)) {
        Ok(handle) => handle,
        Err(response) => return response,
    };
    let timeout_ms = params
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    // --share：加入同 tab 已有会话（不重新借用，不抢主会话）。
    if share {
        let wanted = wanted_tab.unwrap_or(0);
        let owner = state.session_records().into_iter().find(|record| {
            record.get("tabId").and_then(Value::as_u64) == Some(wanted)
                && record.get("shared").and_then(Value::as_bool) != Some(true)
        });
        let Some(owner) = owner else {
            return no_session();
        };
        let session_id = new_session_id();
        let mut record = json!({
            "sessionId": session_id,
            "instanceId": handle.instance_id,
            "tabId": wanted,
            "windowId": owner.get("windowId").cloned().unwrap_or(json!(0)),
            "url": owner.get("url").cloned().unwrap_or(json!("")),
            "title": owner.get("title").cloned().unwrap_or(json!("")),
            "borrowed": false,
            "shared": true,
            "ownerSession": owner.get("sessionId").cloned().unwrap_or(Value::Null),
            "state": "ready",
            "phase": "active",
            "startedAt": crate::state::now_ms(),
            "controlMode": "auto",
            "at": crate::state::now_ms(),
        });
        state.bind_session(&session_id, &handle.instance_id);
        state.put_session_record(&session_id, record.clone());
        apply_started_control(state, wanted, &session_id, params, &mut record);
        state.put_session_record(&session_id, record.clone());
        return RpcResponse::ok(record);
    }
    // --tab：借用用户标签页（扩展负责确认条；daemon 只路由与登记）。
    if let Some(wanted) = wanted_tab {
        // 变更闸门：该 tab 上一次副作用结果不确定时，拒绝再次借用（先 ledger resolve）。
        if let Some(response) = wal_gate_response(state, wanted) {
            return response;
        }
        let mut borrow_params = json!({"tabId": wanted});
        if let Some(confirm) = params.get("borrowConfirm").and_then(Value::as_bool) {
            borrow_params["confirm"] = Value::Bool(confirm);
        }
        let wal_id = format!("i{}", state.next_call_id());
        let _ = state
            .intent_wal()
            .begin(&wal_id, "session.start", None, Some(wanted), &json!({}));
        let info = match call_extension(state, &handle, "tab.borrow", &borrow_params, timeout_ms) {
            Ok(value) => {
                let _ = state.intent_wal().finish(&wal_id, "committed", Some("ok"));
                value
            }
            Err(response) => {
                let code = response
                    .payload
                    .pointer("/error/code")
                    .and_then(Value::as_str);
                let _ = state.intent_wal().finish(&wal_id, "failed", code);
                return response;
            }
        };
        let session_id = new_session_id();
        let mut record = json!({
            "sessionId": session_id,
            "instanceId": handle.instance_id,
            "tabId": wanted,
            "windowId": info.get("windowId").cloned().unwrap_or(json!(0)),
            "url": info.get("url").cloned().unwrap_or(json!("")),
            "title": info.get("title").cloned().unwrap_or(json!("")),
            "borrowed": true,
            "shared": false,
            "state": "ready",
            "phase": "active",
            "startedAt": crate::state::now_ms(),
            "controlMode": "auto",
            "at": crate::state::now_ms(),
        });
        state.bind_session(&session_id, &handle.instance_id);
        state.put_session_record(&session_id, record.clone());
        apply_started_control(state, wanted, &session_id, params, &mut record);
        state.put_session_record(&session_id, record.clone());
        // 与当前 daemon 一致：会话建立后自动挂载对话框拦截（queue 策略），
        // 使后续动作触发原生弹窗时先回 E_DIALOG_PENDING 而不是等待超时。
        send_command_no_wait(
            state,
            &handle,
            "dialog.arm",
            &json!({"tabId": wanted, "policy": {"queue": true}}),
        );
        apply_started_policy(state, &handle, wanted, params);
        if let Some(token) = params.get("requestId").and_then(Value::as_str) {
            if crate::start_journal::normalize_start_token(token).is_ok() {
                state.start_journal().mark_ready(token, record.clone());
            }
        }
        return RpcResponse::ok(record);
    }

    let mut agent_params = json!({
        "focus": params.get("focus").and_then(Value::as_bool).unwrap_or(false),
        "noFocus": params.get("noFocus").and_then(Value::as_bool).unwrap_or(false),
        "incognito": params.get("incognito").and_then(Value::as_bool).unwrap_or(false),
    });
    for key in ["width", "height"] {
        if let Some(value) = params
            .get(key)
            .and_then(Value::as_u64)
            .filter(|value| *value > 0)
        {
            agent_params[key] = Value::Number(value.into());
        }
    }
    let wal_id = format!("i{}", state.next_call_id());
    let _ = state
        .intent_wal()
        .begin(&wal_id, "session.start", None, None, &json!({}));
    let result = match call_extension(state, &handle, "window.newAgent", &agent_params, timeout_ms)
    {
        Ok(value) => {
            let _ = state.intent_wal().finish(&wal_id, "committed", Some("ok"));
            value
        }
        Err(response) => {
            let code = response
                .payload
                .pointer("/error/code")
                .and_then(Value::as_str);
            let _ = state.intent_wal().finish(&wal_id, "failed", code);
            return response;
        }
    };
    let tab_id = result.get("tabId").and_then(Value::as_u64);
    let Some(tab_id) = tab_id else {
        return RpcResponse::error(200, "E_INTERNAL", "window.newAgent 未返回 tabId");
    };
    let session_id = new_session_id();
    state.bind_session(&session_id, &handle.instance_id);
    let mut record = json!({
        "sessionId": session_id,
        "instanceId": handle.instance_id,
        "tabId": tab_id,
        "windowId": result.get("windowId").cloned().unwrap_or(json!(0)),
        "url": result.get("url").cloned().unwrap_or(json!("")),
        "title": result.get("title").cloned().unwrap_or(json!("")),
        "borrowed": false,
        "shared": false,
        "state": "ready",
        "phase": "active",
        "startedAt": crate::state::now_ms(),
        "controlMode": "auto",
        "at": crate::state::now_ms(),
    });
    state.put_session_record(&session_id, record.clone());
    apply_started_control(state, tab_id, &session_id, params, &mut record);
    state.put_session_record(&session_id, record.clone());
    // 自动挂载对话框拦截（queue 策略）：新会话窗口上的原生弹窗先回 dialog_pending。
    send_command_no_wait(
        state,
        &handle,
        "dialog.arm",
        &json!({"tabId": tab_id, "policy": {"queue": true}}),
    );
    apply_started_policy(state, &handle, tab_id, params);
    // 可恢复启动：带合法 requestId 时回填 ready（session.request_status 才能看到）
    if let Some(token) = params.get("requestId").and_then(Value::as_str) {
        if crate::start_journal::normalize_start_token(token).is_ok() {
            state.start_journal().mark_ready(token, record.clone());
        }
    }
    RpcResponse::ok(record)
}

/// `session.stop` / `session.stop_all`：删会话记录 + 解绑；尽力关 tab。
/// 会话启动时登记控制权：`--control exclusive|open|shared`（缺省 open），把控制视图写回记录。
fn apply_started_control(
    state: &DaemonState,
    tab_id: u64,
    session_id: &str,
    params: &Value,
    record: &mut Value,
) {
    let mode = match params.get("control").and_then(Value::as_str) {
        Some("exclusive") => "exclusive",
        Some("shared") => "shared",
        Some("open") => "open",
        _ => "open",
    };
    state.controls().register(tab_id, session_id);
    if let Ok(view) = state.controls().set_mode(tab_id, session_id, mode) {
        if let Some(control) = view.get("control").cloned() {
            if let Some(object) = record.as_object_mut() {
                object.insert("control".to_string(), control);
            }
        }
    }
}

/// `--scope read`：启动时把 tab 置为只读（只读会话的变更动作应回 E_READ_ONLY）。
fn apply_started_policy(
    state: &DaemonState,
    handle: &std::sync::Arc<crate::state::ExtensionHandle>,
    tab_id: u64,
    params: &Value,
) {
    let read_only = params.get("scope").and_then(Value::as_str) == Some("read")
        || params.get("readOnly").and_then(Value::as_bool) == Some(true);
    if read_only {
        send_command_no_wait(
            state,
            handle,
            "tab.policy",
            &json!({"tabId": tab_id, "readOnly": true}),
        );
    }
}

pub fn stop_session(state: &DaemonState, params: &Value, force_all: bool) -> RpcResponse {
    let stop_all = force_all || params.get("all").and_then(Value::as_bool).unwrap_or(false);
    let wanted = params
        .get("session")
        .or_else(|| params.get("sessionId"))
        .and_then(Value::as_str);
    let targets: Vec<String> = if stop_all {
        state
            .session_records()
            .iter()
            .filter_map(|record| {
                record
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect()
    } else if let Some(session) = wanted {
        vec![session.to_string()]
    } else {
        return no_session();
    };
    let mut stopped_ids: Vec<String> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    let mut handed_off: Option<Value> = None;
    for session_id in targets {
        let Some(record) = state.remove_session_record(&session_id) else {
            failed.push(json!({"sessionId": session_id, "code": "E_NO_SESSION"}));
            continue;
        };
        state.unbind_session(&session_id);
        // 先取 record 里的 tabId 再解绑控制权：会话记录已在上一行删除，
        // 不能再通过 session_record 取 tabId（否则 detach 永不执行，租约残留到 TTL）。
        if let Some(tab_id) = record.get("tabId").and_then(Value::as_u64) {
            state.controls().detach_session(tab_id, &session_id);
        }
        state.forget_session_lock(&session_id);
        state.forget_session_queue(&session_id);
        state.run_log().clear(&session_id);
        state.contexts().remove_session(&session_id);
        stopped_ids.push(session_id.clone());
        let shared = record.get("shared").and_then(Value::as_bool) == Some(true);
        let borrowed = record.get("borrowed").and_then(Value::as_bool) == Some(true);
        let tab_id = record.get("tabId").and_then(Value::as_u64);
        // 同一 tab 上的共享会话：主会话停止时提升一个共享会话为持有者，不关 tab。
        if !shared {
            if let Some(tab_id) = tab_id {
                let remaining: Vec<Value> = state
                    .session_records()
                    .into_iter()
                    .filter(|item| item.get("tabId").and_then(Value::as_u64) == Some(tab_id))
                    .collect();
                if let Some(promoted) = remaining.into_iter().find(|item| {
                    item.get("shared").and_then(Value::as_bool) == Some(true)
                }) {
                    if let Some(promoted_id) =
                        promoted.get("sessionId").and_then(Value::as_str).map(str::to_string)
                    {
                        let mut promoted_record = promoted.clone();
                        if let Some(object) = promoted_record.as_object_mut() {
                            object.insert("shared".to_string(), Value::Bool(false));
                            object.insert("ownerSession".to_string(), Value::Null);
                            object.insert("connected".to_string(), Value::Bool(true));
                        }
                        state.put_session_record(&promoted_id, promoted_record);
                        handed_off = Some(json!({
                            "sessionId": promoted_id,
                            "tabId": tab_id,
                            "windowId": record.get("windowId").cloned().unwrap_or(Value::Null),
                            "instanceId": record.get("instanceId").cloned().unwrap_or(Value::Null),
                        }));
                    }
                }
            }
        }
        // 尽力关掉 Agent 窗口开的 tab：共享/借用/仍有其他会话时保持 tab 存活。
        let promoted = handed_off.is_some();
        if !shared && !borrowed && !promoted {
            if let Some(tab_id) = tab_id {
                if let Some(handle) = state.extension_handles().first().cloned() {
                    send_command_no_wait(state, &handle, "tab.close", &json!({"tabId": tab_id}));
                }
            }
        }
    }
    if !stop_all && wanted.is_some() && stopped_ids.is_empty() {
        return no_session();
    }
    if stop_all {
        RpcResponse::ok(json!({
            "ok": true,
            "stopped": stopped_ids,
            "failed": failed,
            "count": stopped_ids.len(),
        }))
    } else {
        RpcResponse::ok(json!({
            "ok": true,
            "borrowed": false,
            "handedOff": handed_off.unwrap_or(Value::Null),
        }))
    }
}

/// `session.rebind`：把会话切到同一实例的新标签页（click --follow / 手工重绑）。
pub fn rebind_session(state: &DaemonState, params: &Value) -> RpcResponse {
    let session = params
        .get("session")
        .or_else(|| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(session) = session else {
        return no_session();
    };
    let Some(wanted) = params
        .get("tab")
        .or_else(|| params.get("tabId"))
        .and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse::<u64>().ok()))
        })
    else {
        return RpcResponse::error(200, "E_BAD_ARG", "session.rebind 需要 --tab <tabId>");
    };
    let Some(mut record) = state.session_record(session) else {
        return no_session();
    };
    let old_tab = record.get("tabId").and_then(Value::as_u64);
    if old_tab != Some(wanted) {
        let follow = params.get("follow").and_then(Value::as_bool) == Some(true);
        let mut listed_tab = Value::Null;
        if follow {
            let listed = forward(state, "tab.list", &json!({"session": session}));
            if let Some(tab) = listed
                .payload
                .pointer("/result/tabs")
                .and_then(Value::as_array)
                .and_then(|tabs| {
                    tabs.iter()
                        .find(|tab| tab.get("tabId").and_then(Value::as_u64) == Some(wanted))
                        .cloned()
                })
            {
                listed_tab = tab;
            }
        }
        // click --follow 打开的新标签页与当前会话同属 Agent 窗口：不走 tab.borrow（会按“借用用户窗口”拒绝），
        // 直接把会话记录与控制切到新标签页；其余重绑仍需 tab.borrow 授权。
        let same_window = follow
            && listed_tab.get("windowId").and_then(Value::as_u64)
                == record.get("windowId").and_then(Value::as_u64);
        let info = if same_window {
            listed_tab
        } else {
            let borrow = forward(
                state,
                "tab.borrow",
                &json!({"session": session, "tabId": wanted}),
            );
            if borrow.payload.get("ok").and_then(Value::as_bool) != Some(true) {
                return borrow;
            }
            borrow.payload.get("result").cloned().unwrap_or(Value::Null)
        };
        if let Some(object) = record.as_object_mut() {
            object.insert("tabId".to_string(), Value::from(wanted));
            if let Some(window) = info.get("windowId").and_then(Value::as_u64) {
                object.insert("windowId".to_string(), Value::from(window));
            }
            if let Some(url) = info.get("url").and_then(Value::as_str) {
                object.insert("url".to_string(), Value::String(url.to_string()));
            }
            if let Some(title) = info.get("title").and_then(Value::as_str) {
                object.insert("title".to_string(), Value::String(title.to_string()));
            }
        }
        if let Some(old) = old_tab {
            state.controls().detach_session(old, session);
        }
        state.put_session_record(session, record.clone());
        let _ = forward(
            state,
            "dialog.arm",
            &json!({"session": session, "tabId": wanted, "policy": {"queue": true}}),
        );
        let _ = forward(
            state,
            "control-hint",
            &json!({"session": session, "tabId": wanted, "enabled": true}),
        );
    }
    let mut view = record;
    if let Some(object) = view.as_object_mut() {
        object.insert("connected".to_string(), Value::Bool(true));
    }
    RpcResponse::ok(view)
}

/// `session.list`：本地会话记录。
pub fn list_sessions(state: &DaemonState) -> RpcResponse {
    RpcResponse::ok(json!({"sessions": state.session_records()}))
}

/// 转发一条方法调用。
pub fn forward(state: &DaemonState, method: &str, params: &Value) -> RpcResponse {
    let Some(meta) = catalog::meta(method) else {
        return RpcResponse::error(
            404,
            "E_UNKNOWN_METHOD",
            &format!("unknown method: {method}"),
        );
    };

    // 1) 必填参数（顺序与 Node 一致：先查 schema.required）
    let required = catalog::required(method);
    if !required.is_empty() {
        let object = params.as_object();
        for name in required {
            let present = object
                .and_then(|map| map.get(name))
                .map(|value| !value.is_null())
                .unwrap_or(false);
            if !present {
                return bad_arg(&format!("缺少参数 {name}"));
            }
        }
    }

    // 2) 实例解析（与 Node 顺序一致：先按会话路由，没有会话时看方法是否"开新会话"）
    let requested_session = params
        .get("session")
        .or_else(|| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let opens_session = matches!(method, "session.start" | "session.start_tracked");
    // Node 语义：只有会话归属方法在没传 session 时才默认用唯一活动会话；
    // 实例/本机方法（tab.list、ui.open、window.* 等）不得隐式绑定会话或注入 tabId，
    // 否则 tab/ui 轮询会被误当作会话动作（影响人工输入归因、窗口焦点等）。
    let session_owned = match requested_session {
        Some(session) => Some(session),
        None if !opens_session && meta.owner == "session" => {
            let records = state.session_records();
            if records.len() == 1 {
                records[0]
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            }
        }
        None => None,
    };
    let session = session_owned.as_deref();
    let handle = match session {
        Some(session) => match state.instance_for_session(session) {
            Some(handle) => handle,
            // 实例级方法（如 ui.open）不依赖具体会话：会话已停止时仍可路由到在线扩展。
            None if meta.owner == "instance" => match state.extension_handles().first() {
                Some(handle) => std::sync::Arc::clone(handle),
                None => return no_browser(),
            },
            None => return no_session(),
        },
        None if opens_session => match state.extension_handles().first() {
            Some(handle) => std::sync::Arc::clone(handle),
            None => return no_browser(),
        },
        None if meta.owner == "session" => {
            // 多会话且未指定 --session：E_NO_SESSION 消息列出候选 id（与 Node 消歧口径一致）。
            let candidates: Vec<String> = state
                .session_records()
                .iter()
                .filter_map(|record| {
                    record
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect();
            if candidates.len() > 1 {
                return RpcResponse::error(
                    200,
                    "E_NO_SESSION",
                    &format!(
                        "多个活动会话，请用 --session 指定；可选：{}",
                        candidates.join("、")
                    ),
                );
            }
            return no_session();
        }
        None => match state.extension_handles().first() {
            Some(handle) => std::sync::Arc::clone(handle),
            None => return no_browser(),
        },
    };

    // 能力降级（与 Node 一致）：扩展未声明 frames 时，`observe-frames` 退回主文档 `observe`。
    let downgraded = method == "observe-frames"
        && !handle
            .info
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("frames")));
    let method = if downgraded { "observe" } else { method };

    // 2.5) Node daemon 语义：仅会话归属方法按 session 解析出 tabId 并注入给扩展
    // （扩展不做会话管理；CLI 传 --session 时由 daemon 补 tabId）。
    let mut forward_params = params.clone();
    if let (Some(session_id), Some(object)) =
        (session.filter(|_| meta.owner == "session"), forward_params.as_object_mut())
    {
        if !object.contains_key("session") && !object.contains_key("sessionId") {
            object.insert("session".to_string(), Value::String(session_id.to_string()));
        }
        if !object.contains_key("tabId") {
            if let Some(tab_id) = state
                .session_record(session_id)
                .and_then(|record| record.get("tabId").and_then(Value::as_u64))
            {
                object.insert("tabId".to_string(), Value::Number(tab_id.into()));
            }
        }
    }

    // 扩展不需要会话字段：与当前 daemon 一致，注入 tabId 后剥离 session/sessionId。
    if let Some(object) = forward_params.as_object_mut() {
        object.remove("session");
        object.remove("sessionId");
    }

    // 大文件上传：把已完成的 transferId 解析成真实 staging 路径注入扩展（chooser/CDP 兜底）。
    if method == "upload" {
        if let Some(session_id) = session {
            if let Err(error) = state
                .transfer()
                .inject_paths(&mut forward_params, session_id)
            {
                return match error.data() {
                    Some(data) => crate::rpc::error_with_data(
                        error.code(),
                        error.message(),
                        data,
                    ),
                    None => RpcResponse::error(200, error.code(), error.message()),
                };
            }
        }
    }

    // 2.8) 控制权闸门：exclusive 下非持有者的变更动作被拒；空闲时写动作自动认领租约。
    let control_admin = matches!(
        method,
        "session.claim_control"
            | "session.release_control"
            | "session.control_mode"
            | "session.handoff"
            | "session.control_status"
            | "session.stop"
            | "session.stop_all"
    );
    if is_mutating(method) && !control_admin && method != "session.start" {
        if let (Some(session_id), Some(tab_id)) = (
            session,
            forward_params.get("tabId").and_then(Value::as_u64),
        ) {
            let status = state.controls().status(tab_id, session_id);
            let mode = status
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("open")
                .to_string();
            let holder = status.get("holder").and_then(Value::as_str).map(str::to_string);
            if mode == "exclusive" && holder.as_deref() != Some(session_id) {
                if holder.is_some() {
                    let epoch = status.get("epoch").and_then(Value::as_u64).unwrap_or(0);
                    return crate::rpc::error_with_data(
                        "E_CONTROL_NOT_HELD",
                        &format!(
                            "会话 {session_id} 未持有 tab {tab_id} 的控制权（当前持有者：{}）",
                            holder.as_deref().unwrap_or("")
                        ),
                        json!({
                            "holder": holder.clone(),
                            "epoch": epoch,
                            "mode": mode,
                            "session": session_id,
                            "tabId": tab_id,
                        }),
                    );
                }
                let _ = state.controls().claim(
                    tab_id,
                    session_id,
                    Some(30_000),
                    None,
                    false,
                    None,
                    0,
                    false,
                );
            } else if holder.is_none() {
                let _ = state.controls().claim(
                    tab_id,
                    session_id,
                    Some(30_000),
                    None,
                    false,
                    None,
                    0,
                    false,
                );
            }
        }
    }

    // 2.9) 暂停会话：只读动作放行，变更动作回 E_SESSION_PAUSED（resume 后恢复）。
    if let Some(session_id) = session {
        let paused = state
            .session_record(session_id)
            .and_then(|record| record.get("paused").and_then(Value::as_bool))
            == Some(true);
        let control_admin = matches!(
            method,
            "session.resume"
                | "session.pause"
                | "session.stop"
                | "session.stop_all"
                | "session.control_mode"
                | "session.claim_control"
                | "session.release_control"
                | "session.handoff"
        );
        if paused && is_mutating(method) && !control_admin {
            return crate::rpc::error_with_data(
                "E_SESSION_PAUSED",
                &format!("会话 {session_id} 已暂停；先 bridge session resume <id>"),
                json!({
                    "session": session_id,
                    "paused": true,
                    "effect_state": "none",
                    "dispatched": false,
                }),
            );
        }
    }

    // 3) 执行策略（P2）：deadline / outcome / 超时取消
    let timeout_ms = params
        .get("timeoutMs")
        .or_else(|| params.get("__rpcTimeoutMs"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    let policy = crate::policy::execution_policy(method, params);
    let wait_ms = crate::policy::deadline_ms(&policy, timeout_ms)
        + if policy.response_grace { 500 } else { 0 };
    let command_id = params
        .get("commandId")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(command_id) = command_id.as_deref() {
        if state.inflight_contains(command_id) {
            return RpcResponse::error(
                200,
                "E_INFLIGHT_DUPLICATE",
                &format!("commandId \"{command_id}\" 已在执行中；等待完成或先取消"),
            );
        }
    }

    // 4) 会话命令队列（P2/P0 深度）：同一会话串行，可选 priority 高者优先；队列满 → E_QUEUE_FULL。
    let priority = params
        .get("priority")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(9);
    let queue = if bypasses_queue(method) {
        None
    } else {
        session.map(|session_id| state.session_queue(session_id))
    };
    let queue_started = std::time::Instant::now();
    let _queue_guard = match queue.as_ref().map(|queue| queue.acquire(priority)) {
        Some(Some(guard)) => Some(guard),
        Some(None) => {
            state
                .command_stats()
                .rejected(session, "E_QUEUE_FULL", "queue-full", method);
            return RpcResponse::error(200, "E_QUEUE_FULL", "会话命令队列已满（背压），请稍后重试");
        }
        None => None,
    };
    let queue_wait_ms = u64::try_from(queue_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    // priority 是 daemon 侧调度提示，不转发给扩展。
    if let Some(object) = forward_params.as_object_mut() {
        object.remove("priority");
    }

    let call_id = state.next_call_id();
    let inflight = state.inflight_register(
        call_id,
        command_id.as_deref(),
        method,
        session.map(str::to_string),
    );
    // P3/P7 深度：副作用类命令先做 WAL 闸门（崩溃遗留的 unknown 必须先对账），再写意图。
    let wal_id = format!("i{call_id}");
    let wal_active = policy.outcome.is_effect_aware_action();
    let session_tab = session.and_then(|session_id| {
        state
            .session_record(session_id)
            .and_then(|record| record.get("tabId").and_then(Value::as_u64))
            .map(|tab_id| (session_id.to_string(), tab_id))
    });
    if wal_active {
        if let Some((_session_id, tab_id)) = session_tab.as_ref() {
            if let Some(response) = wal_gate_response(state, *tab_id) {
                return response;
            }
        }
        let target = json!({
            "ref": params.get("ref").cloned().unwrap_or(Value::Null),
            "selector": params.get("selector").cloned().unwrap_or(Value::Null),
            "text": params.get("text").cloned().unwrap_or(Value::Null),
        });
        let tab_id = session_tab.as_ref().map(|(_, tab_id)| *tab_id);
        let _ = state
            .intent_wal()
            .begin(&wal_id, method, session, tab_id, &target);
    }

    // P7 深度：动作携带 context 时，daemon 侧校验（未知/会话/tab/epoch 失效）。
    if let (Some(context_id), Some(session_id)) =
        (params.get("context").and_then(Value::as_str), session)
    {
        let tab_id = state
            .session_record(session_id)
            .and_then(|record| record.get("tabId").and_then(Value::as_u64));
        if let Some(tab_id) = tab_id {
            let epoch = state.controls().epoch(tab_id, session_id);
            if let Err(reason) = state
                .contexts()
                .validate(context_id, tab_id, session_id, epoch)
            {
                return RpcResponse::error(
                    200,
                    "E_CONTROL_CONTEXT_INVALID",
                    &format!("控制权上下文无效或已过期（{reason}），请重新 cooperate sync"),
                );
            }
        }
    }
    // W3.2：observation 是 sync 发放的一次性基线令牌；动作携带时先消费（单次）。
    if let (Some(observation_id), Some(session_id)) = (
        params
            .get("observation")
            .or_else(|| params.get("observation_id"))
            .and_then(Value::as_str),
        session,
    ) {
        if let Some(tab_id) = session_tab.as_ref().map(|(_, tab_id)| *tab_id) {
            let epoch = state.controls().epoch(tab_id, session_id);
            if let Err(reason) =
                state
                    .contexts()
                    .consume_observation(observation_id, tab_id, session_id, epoch)
            {
                let mut response = RpcResponse::error(
                    200,
                    "E_OBSERVATION_STALE",
                    &format!("observation 无效或已被消费（{reason}），请重新 cooperate sync"),
                );
                response.payload["data"] = json!({
                    "reason": reason,
                    "observation": observation_id,
                    "fix": "bridge cooperate sync",
                });
                return response;
            }
        }
    }
    // dependsOn 字符串形式只接受本 daemon 签发过的 observation；对象条件交给扩展校验。
    if let Some(response) = depends_on_error(state, params) {
        return response;
    }
    if wal_active {
        if let Some(expect) = params.get("expect") {
            if let Some(response) =
                expect_error(state, &handle, &forward_params, expect, timeout_ms)
            {
                return response;
            }
        }
        // W3.3：plan→ref 绑定（ref 失效则零发送）。
        if let Some(response) = plan_ref_error(state, &handle, &forward_params, timeout_ms) {
            return response;
        }
    }
    // planRefs / __rpcTimeoutMs 是 daemon 侧预检参数，不转发给扩展。
    if let Some(object) = forward_params.as_object_mut() {
        object.remove("planRefs");
        object.remove("__rpcTimeoutMs");
    }
    // 队列诊断：命令即将真正写帧，记一次 dispatch（含排队等待 / tab 公平性）。
    let tab_key = session_tab
        .as_ref()
        .map(|(_, tab_id)| format!("tab:{tab_id}"));
    state
        .command_stats()
        .dispatch(session, tab_key.as_deref(), queue_wait_ms);
    let receiver = state.register_pending(call_id);
    // 扩展（apps/extension/src/daemon/ws.ts）只认 `type:'cmd'`；id 用数字，扩展的
    // normalizeId 会把它转成字符串回传，resolve 侧两种都接受。
    let frame = json!({
        "type": "cmd",
        "id": call_id,
        "method": method,
        "params": forward_params,
        // 扩展命令预算用 daemon 的实际等待上限（含宽限），避免命令自身计时器
        // 抢在方法级超时（如 download 的 E_NO_DOWNLOAD）之前报 E_TIMEOUT。
        "timeoutMs": wait_ms,
    });
    if handle
        .write_frame(&encode_frame(
            true,
            OpCode::Text,
            frame.to_string().as_bytes(),
            None,
        ))
        .is_err()
    {
        state.resolve_pending(
            call_id,
            json!({"ok": false, "error": {"code": "E_NO_BROWSER", "message": "写入扩展失败"}}),
        );
    }

    let response = match receiver.recv_timeout(std::time::Duration::from_millis(wait_ms)) {
        Ok(message) => {
            let ok = message.get("ok").and_then(Value::as_bool) == Some(true);
            if ok {
                let mut result = message.get("result").cloned().unwrap_or(Value::Null);
                // 下载成功：把浏览器落盘文件导入 staging，供 CLI `--out` 分块读取（transfer.read）。
                if method == "download" {
                    if let (Some(session_id), Some(filename)) = (
                        session,
                        result.get("filename").and_then(Value::as_str),
                    ) {
                        if let Some(staged) = state
                            .transfer()
                            .stage_download(std::path::Path::new(filename), session_id)
                        {
                            if let (Some(object), Some(staged)) =
                                (result.as_object_mut(), staged.as_object())
                            {
                                for (key, value) in staged {
                                    object.insert(key.clone(), value.clone());
                                }
                            }
                        }
                    }
                }
                annotate_effect_success(&mut result, method);
                bind_session_if_needed(state, method, params, &handle.instance_id, &result);
                // 能力降级响应补证据（与 Node `effectiveMethod !== method` 分支同形）。
                if downgraded {
                    if let Some(object) = result.as_object_mut() {
                        let url = object
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let title = object
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let refs = object.get("refs").cloned().unwrap_or(json!(0));
                        let observation = object
                            .get("observation")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        object.insert("downgraded".to_string(), Value::Bool(true));
                        object.insert(
                            "frames".to_string(),
                            json!([{
                                "frameId": 0, "url": url, "title": title,
                                "refs": refs, "observation": observation,
                            }]),
                        );
                        object.insert("text".to_string(), Value::String(observation));
                    }
                }
                // navigate/observe 等结果里的 url/title 回写 session（status/session.list 可读）。
                if let Some(session_id) = session {
                    let url = result.get("url").and_then(Value::as_str);
                    let title = result.get("title").and_then(Value::as_str);
                    state.update_session_url_title(session_id, url, title);
                }
                RpcResponse::ok(result)
            } else {
                let code = message
                    .get("error")
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("E_INTERNAL")
                    .to_string();
                let text = message
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("扩展返回失败")
                    .to_string();
                // 保留扩展错误里的结构化证据（dialog/operationId、receipt 等）。
                match message
                    .get("error")
                    .and_then(|error| error.get("data"))
                    .cloned()
                {
                    Some(mut data) if !data.is_null() => {
                        // 与当前 daemon 一致：派发前被拦下的变更动作标注 effect_state=none。
                        if is_mutating(method) {
                            let has_effect = data
                                .get("effect_state")
                                .or_else(|| data.get("effectState"))
                                .is_some();
                            if !has_effect {
                                let dispatched = data.get("dispatched").and_then(Value::as_bool);
                                if dispatched == Some(false) || dispatched == Some(true) {
                                    if let Some(object) = data.as_object_mut() {
                                        object.insert(
                                            "effect_state".to_string(),
                                            json!(if dispatched == Some(false) {
                                                "none"
                                            } else {
                                                "unknown"
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                        crate::rpc::error_with_data(&code, &text, data)
                    }
                    _ => RpcResponse::error(200, &code, &text),
                }
            }
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            if policy.cancel_at_deadline {
                // 超时取消：向扩展发一次 cancel 帧（不等回包）。
                send_command_no_wait(state, &handle, "cancel", &json!({"rpc_id": call_id}));
            }
            RpcResponse::error(
                200,
                "E_TIMEOUT",
                &format!("等待扩展响应超时（{wait_ms} ms）：{method}"),
            )
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => no_browser(),
    };
    // 5) 收尾：清理在途登记；若期间被 cancel/cancel 帧标记，统一回 E_CANCELLED。
    state.inflight_finish(call_id, command_id.as_deref());
    let cancelled = inflight.cancelled.load(std::sync::atomic::Ordering::SeqCst);
    let response = if cancelled {
        RpcResponse::error(200, "E_CANCELLED", &format!("命令已取消：{method}"))
    } else {
        response
    };
    state.command_stats().finish(
        session,
        response.payload.get("ok").and_then(Value::as_bool) == Some(true),
    );

    // P3：WAL 终态 + 会话运行日志。
    if wal_active {
        let ok = response.payload.get("ok").and_then(Value::as_bool) == Some(true);
        let code = response
            .payload
            .pointer("/error/code")
            .and_then(Value::as_str)
            .map(str::to_string);
        if ok {
            let _ = state.intent_wal().finish(&wal_id, "committed", Some("ok"));
        } else {
            let _ = state
                .intent_wal()
                .finish(&wal_id, "failed", code.as_deref());
        }
    }
    let response_ok = response.payload.get("ok").and_then(Value::as_bool) == Some(true);
    if response_ok {
        // P7 深度：记录 cooperate.sync 发放的 context_id / observation_id（绑定 session/tab/epoch）。
        if method == "cooperate.sync" {
            let context_id =
                crate::control_context::ContextRegistry::extract_sync_context(&response.payload);
            let observation_id = crate::control_context::ContextRegistry::extract_sync_observation(
                &response.payload,
            );
            if let Some(session_id) = session {
                let tab_id = state
                    .session_record(session_id)
                    .and_then(|record| record.get("tabId").and_then(Value::as_u64));
                if let Some(tab_id) = tab_id {
                    let epoch = state.controls().epoch(tab_id, session_id);
                    if let Some(context_id) = context_id.as_deref() {
                        state
                            .contexts()
                            .record(context_id, tab_id, session_id, epoch);
                    }
                    if let Some(observation_id) = observation_id.as_deref() {
                        state.contexts().record_observation(
                            observation_id,
                            tab_id,
                            session_id,
                            epoch,
                        );
                    }
                }
            }
        }
        if let Some(session_id) = session {
            let tab_id = state
                .session_record(session_id)
                .and_then(|record| record.get("tabId").and_then(Value::as_u64));
            let target = if params.get("ref").is_some()
                || params.get("selector").is_some()
                || params.get("text").is_some()
            {
                json!({
                    "ref": params.get("ref").cloned().unwrap_or(Value::Null),
                    "selector": params.get("selector").cloned().unwrap_or(Value::Null),
                    "text": params.get("text").cloned().unwrap_or(Value::Null),
                })
            } else {
                Value::Null
            };
            let revision = response
                .payload
                .pointer("/result/revision")
                .and_then(Value::as_i64);
            // P7：补充 kind/origin/path/name，供 recipe draft 生成可回放步骤。
            let kind = if matches!(
                method,
                "navigate" | "reload" | "navigate-back" | "navigate-forward" | "back" | "forward"
            ) {
                "navigate"
            } else if policy.outcome.is_effect_aware_action() {
                "action"
            } else {
                "read"
            };
            let (origin, path) = if method == "navigate" {
                params
                    .get("url")
                    .and_then(Value::as_str)
                    .map(split_origin_path)
                    .map(|(origin, path)| (Some(origin), Some(path)))
                    .unwrap_or((None, None))
            } else {
                (None, None)
            };
            let name = params.get("name").and_then(Value::as_str);
            state.run_log().record(
                Some(session_id),
                crate::run_log::RunLog::entry(crate::run_log::EntryInput {
                    method,
                    kind,
                    tab_id,
                    url: None,
                    origin: origin.as_deref(),
                    path: path.as_deref(),
                    target,
                    name,
                    revision,
                    effect_state: "committed",
                    ok: true,
                }),
            );
        }
    } else if let Some(session_id) = session {
        // 失败命令也进 run_log（ok:false），便于诊断与 recipe 跳过失败步骤。
        let tab_id = state
            .session_record(session_id)
            .and_then(|record| record.get("tabId").and_then(Value::as_u64));
        let kind = if matches!(
            method,
            "navigate" | "reload" | "navigate-back" | "navigate-forward" | "back" | "forward"
        ) {
            "navigate"
        } else if policy.outcome.is_effect_aware_action() {
            "action"
        } else {
            "read"
        };
        state.run_log().record(
            Some(session_id),
            crate::run_log::RunLog::entry(crate::run_log::EntryInput {
                method,
                kind,
                tab_id,
                url: None,
                origin: None,
                path: None,
                target: Value::Null,
                name: None,
                revision: None,
                effect_state: "failed",
                ok: false,
            }),
        );
    }
    response
}

/// 把 URL 拆成 (origin, path)，丢弃 query/fragment（Node run log 同口径）。
fn split_origin_path(url: &str) -> (String, String) {
    let after_scheme = url.find("://").map(|index| index + 3).unwrap_or(0);
    let path_start = url[after_scheme..]
        .find('/')
        .map(|index| after_scheme + index)
        .unwrap_or(url.len());
    let origin = url[..path_start].to_string();
    let mut path = if path_start < url.len() {
        url[path_start..].to_string()
    } else {
        "/".to_string()
    };
    if let Some(index) = path.find(['?', '#']) {
        path.truncate(index);
    }
    (origin, path)
}

/// `dependsOn`（决策区域依赖）：只接受本 daemon 发放过的 observation id（不消费）。
fn depends_on_error(state: &DaemonState, params: &Value) -> Option<RpcResponse> {
    let list = params
        .get("dependsOn")
        .or_else(|| params.get("depends_on"))?;
    let Some(items) = list.as_array() else {
        return Some(RpcResponse::error(200, "E_BAD_ARG", "dependsOn 需要数组"));
    };
    if items.len() > 16 {
        return Some(RpcResponse::error(200, "E_BAD_ARG", "dependsOn 最多 16 项"));
    }
    // 对象形式（target/field/equals）是事实依赖条件，由扩展在派发前求值。
    if items.iter().any(|item| !item.is_string()) {
        return None;
    }
    for item in items {
        let Some(id) = item
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Some(RpcResponse::error(
                200,
                "E_BAD_ARG",
                "dependsOn 的每一项都必须是非空字符串",
            ));
        };
        if !state.contexts().observation_known(id) {
            let mut response = RpcResponse::error(
                200,
                "E_CONTEXT_REQUIRED",
                &format!("dependsOn 引用了未签发的 observation：{id}；先 cooperate sync"),
            );
            response.payload["data"] = json!({
                "reason": "depends_on_unknown",
                "id": id,
                "fix": "bridge cooperate sync",
            });
            return Some(response);
        }
    }
    None
}

fn expect_failed(
    index: usize,
    target: &str,
    field: &str,
    expected: &Value,
    actual: &Value,
) -> RpcResponse {
    let data = json!({
        "reason": "expect_failed",
        "index": index,
        "target": target,
        "field": field,
        "expected": expected,
        "actual": actual,
        "mismatch": {
            "reason": "mismatch",
            "target": target,
            "field": field,
            "expected": expected,
            "actual": actual,
        },
        "effect_state": "none",
        "dispatched": false,
    });
    let mut response = crate::rpc::error_with_data(
        "E_EXPECT_FAILED",
        &format!("expect[{index}] 未满足：{field} 期望 {expected}，实际 {actual}"),
        data.clone(),
    );
    // 兼容旧客户端/测试读取顶层 data（新产品形状在 error.data 内）。
    response.payload["data"] = data;
    response
}

fn value_matches(actual: &Value, expected: &Value) -> bool {
    if actual == expected {
        return true;
    }
    match expected {
        Value::String(want) => actual.as_str().map(|got| got == want).unwrap_or(false),
        _ => false,
    }
}

/// `expect`（输入前断言）：用扩展 `read` 读取目标字段并比较，失败返回 `E_EXPECT_FAILED`。
fn expect_error(
    state: &DaemonState,
    handle: &std::sync::Arc<crate::state::ExtensionHandle>,
    forward_params: &Value,
    expect: &Value,
    timeout_ms: u64,
) -> Option<RpcResponse> {
    let Some(items) = expect.as_array() else {
        return Some(RpcResponse::error(200, "E_BAD_ARG", "expect 需要数组"));
    };
    if items.is_empty() {
        return Some(RpcResponse::error(200, "E_BAD_ARG", "expect 不能是空数组"));
    }
    if items.len() > 16 {
        return Some(RpcResponse::error(200, "E_BAD_ARG", "expect 最多 16 项"));
    }
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Some(RpcResponse::error(
                200,
                "E_BAD_ARG",
                &format!("expect[{index}] 必须是对象"),
            ));
        };
        let Some(target) = object
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Some(RpcResponse::error(
                200,
                "E_BAD_ARG",
                &format!("expect[{index}].target 必填（ref 或 selector）"),
            ));
        };
        let Some(expected) = object.get("equals") else {
            return Some(RpcResponse::error(
                200,
                "E_BAD_ARG",
                &format!("expect[{index}].equals 必填"),
            ));
        };
        let field = object
            .get("field")
            .and_then(Value::as_str)
            .unwrap_or("text");
        let attribute = object
            .get("attribute")
            .or_else(|| object.get("attributeName"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let (read, attribute_name) = match field {
            "text" => ("text", None),
            "value" => ("value", None),
            "checked" => ("checked", None),
            "exists" => ("text", None),
            "attribute" => {
                let Some(name) = attribute.clone() else {
                    return Some(RpcResponse::error(
                        200,
                        "E_BAD_ARG",
                        &format!("expect[{index}].attribute 在 field=attribute 时必填"),
                    ));
                };
                ("attribute", Some(name))
            }
            other => {
                return Some(RpcResponse::error(
                    200,
                    "E_BAD_ARG",
                    &format!(
                        "expect[{index}].field 只能是 text/value/checked/attribute/exists（收到 {other}）"
                    ),
                ))
            }
        };
        let mut read_params = json!({
            "fields": [{"key": "v", "read": read, "attribute": attribute_name}],
        });
        if let Some(tab_id) = forward_params.get("tabId") {
            read_params["tabId"] = tab_id.clone();
        }
        if target.starts_with('@') {
            read_params["ref"] = json!(target);
        } else {
            read_params["selector"] = json!(target);
        }
        let outcome = call_extension(
            state,
            handle,
            "read",
            &read_params,
            timeout_ms.clamp(1_000, 5_000),
        );
        let exists = outcome.is_ok();
        let actual = match &outcome {
            Ok(value) => value
                .pointer("/result/fields/0/v")
                .or_else(|| value.pointer("/fields/0/v"))
                .cloned()
                .unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        let matched = if field == "exists" {
            expected.as_bool() == Some(exists)
        } else {
            exists && value_matches(&actual, expected)
        };
        if !matched {
            return Some(expect_failed(index, target, field, expected, &actual));
        }
    }
    None
}

/// `planRefs`（W3.3 plan→ref 绑定）：动作前用扩展 `refs.negotiate` 校验稳定 ref 仍可解析；
/// 任何 ref 失效 → `E_STALE_REF` 且**不发送动作**（零发送）。
fn plan_ref_error(
    state: &DaemonState,
    handle: &std::sync::Arc<crate::state::ExtensionHandle>,
    forward_params: &Value,
    timeout_ms: u64,
) -> Option<RpcResponse> {
    let refs = forward_params.get("planRefs")?.as_array()?;
    if refs.is_empty() {
        return None;
    }
    if refs.len() > 64 {
        return Some(RpcResponse::error(
            200,
            "E_BAD_ARG",
            "planRefs 最多 64 个稳定 ref",
        ));
    }
    let list: Vec<Value> = refs
        .iter()
        .filter(|item| {
            item.as_str()
                .map(|text| !text.trim().is_empty())
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if list.is_empty() {
        return Some(RpcResponse::error(
            200,
            "E_BAD_ARG",
            "planRefs 需要非空字符串数组",
        ));
    }
    let mut negotiate = json!({"refs": list});
    if let Some(tab_id) = forward_params.get("tabId") {
        negotiate["tabId"] = tab_id.clone();
    }
    let outcome = call_extension(
        state,
        handle,
        "refs.negotiate",
        &negotiate,
        timeout_ms.clamp(1_000, 5_000),
    );
    let stale = match &outcome {
        Err(_) => true,
        Ok(value) => {
            let rows = value
                .pointer("/result/refs")
                .or_else(|| value.pointer("/refs"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            rows.iter().any(|row| {
                let bad_flag = row.get("ok").and_then(Value::as_bool) == Some(false)
                    || row.get("found").and_then(Value::as_bool) == Some(false)
                    || row.get("valid").and_then(Value::as_bool) == Some(false);
                let status_bad = row
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|status| status != "ok" && status != "stable")
                    .unwrap_or(false);
                bad_flag || status_bad
            })
        }
    };
    if !stale {
        return None;
    }
    let mut response = RpcResponse::error(
        200,
        "E_STALE_REF",
        "planRefs 中有 ref 已失效（页面可能已变化）；已停止本次动作，请重新 plan/observe",
    );
    response.payload["data"] = json!({
        "reason": "plan_ref_stale",
        "refs": list,
        "fix": "bridge plan（或 observe）后重试",
    });
    Some(response)
}

/// `session.start` 成功后回填会话归属，供后续 session 归属方法路由。
fn bind_session_if_needed(
    state: &DaemonState,
    method: &str,
    params: &Value,
    instance_id: &str,
    result: &Value,
) {
    if method != "session.start" && method != "session.start_tracked" {
        return;
    }
    // P4：新会话加入 tab 控制权状态（holder 默认 primary）。
    if let Some(tab_id) = result.get("tabId").and_then(Value::as_u64) {
        if let Some(session_id) = result
            .get("sessionId")
            .or_else(|| result.get("session"))
            .and_then(Value::as_str)
        {
            state.controls().register(tab_id, session_id);
        }
    }
    let session_id = result
        .get("sessionId")
        .or_else(|| result.get("session"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            params
                .get("session")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    if let Some(session_id) = session_id {
        state.bind_session(&session_id, instance_id);
        // 可恢复启动：客户端传了合法 requestId 时，把结果回填进预写日志，
        // 之后 session.request_status 才能看到 ready（否则永远停在 prepared）。
        if let Some(token) = params.get("requestId").and_then(Value::as_str) {
            if crate::start_journal::normalize_start_token(token).is_ok() {
                let summary = json!({
                    "sessionId": session_id,
                    "tabId": result.get("tabId").cloned().unwrap_or(Value::Null),
                    "windowId": result.get("windowId").cloned().unwrap_or(Value::Null),
                });
                state.start_journal().mark_ready(token, summary);
            }
        }
    }
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
