//! 本地方法实现：不依赖扩展连接的那部分 RPC。
//!
//! 语义以 Node daemon 为准（`daemon/server.mjs` + `pairing.mjs` + `transfer.mjs`）。
//! 本模块实现"没有扩展连接时"的行为——这正是 `diff-daemon-matrix` 能逐方法比对的部分：
//!
//! - **真实实现**：`browsers`、`session.list`、`session.stop_all`、`audit.list`、
//!    `operations.list/get`（扫描 `<home>/audit/*.jsonl`）、`pair.create/list/redeem/renew/revoke`、
//!    `local.pair` / `local.trust`、`transfer.begin/chunk/finish/read/release`、
//!    `session.request_prepare/claim/cancel/status`；
//! - **与 Node 一致的错误路径**：`session.*` 无会话 → `E_NO_SESSION`；无扩展 → `E_NO_BROWSER`；
//!    参数缺失 → `E_BAD_ARG`；配对码无效 → `E_PAIR_INVALID`。
//!
//! 仍刻意不做的：`settings.*`（配置在扩展侧，无扩展时返回 `E_NO_BROWSER`）、
//! WS 挑战-应答认证与 TLS（见 `docs/analysis/EXTENSION-WIRE-COMPAT.md` §5.4）。

use serde_json::{json, Value};

use crate::rpc::RpcResponse;
use crate::state::DaemonState;

/// 无扩展时的"没有浏览器"错误（Node `E_NO_BROWSER`）。
fn no_browser() -> RpcResponse {
    RpcResponse::error(
        200,
        "E_NO_BROWSER",
        "没有已连接的浏览器扩展；请在 Chrome/Edge 中启用 BridgeDeck 扩展并刷新页面",
    )
}

/// 无会话（Node `E_NO_SESSION`）。
fn no_session() -> RpcResponse {
    RpcResponse::error(
        200,
        "E_NO_SESSION",
        "没有匹配的会话；先 bridge session start",
    )
}

fn bad_arg(message: &str) -> RpcResponse {
    RpcResponse::error(200, "E_BAD_ARG", message)
}

/// 派发本地方法；返回 `None` 表示不属于本模块（交给上层按"已登记未实现"处理）。
/// P2：通用取消。
///
/// 语义：未知/已结束的 rpc_id 不报错，回 `cancelled:false, reason:'no-inflight'`；
/// 命中则标记在途命令取消并尽力通知扩展停止（不等回包）。
fn cancel_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let key = params
        .get("rpc_id")
        .or_else(|| params.get("rpcId"))
        .or_else(|| params.get("id"))
        .and_then(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
    let Some(key) = key else {
        return bad_arg("cancel 需要 rpc_id（在途命令 id 或 commandId）");
    };
    match state.inflight_cancel(&key) {
        Some(entry) => {
            if let Some(session) = entry.session.as_deref() {
                if let Some(handle) = state.instance_for_session(session) {
                    crate::bridge::cancel_inflight(state, &handle, entry.call_id);
                }
            }
            RpcResponse::ok(json!({
                "ok": true,
                "cancelled": true,
                "rpc_id": key,
                "method": entry.method,
            }))
        }
        None => RpcResponse::ok(json!({
            "ok": true,
            "cancelled": false,
            "rpc_id": key,
            "reason": "no-inflight",
        })),
    }
}

/// `command.cancel`：按 command id 取消在途命令（未知 id → E_NOT_FOUND，与 Node `cancelInflight` 一致）。
fn command_cancel_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let key = params
        .get("id")
        .or_else(|| params.get("rpc_id"))
        .or_else(|| params.get("rpcId"))
        .and_then(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
    let Some(key) = key else {
        return bad_arg("command.cancel 需要 id");
    };
    match state.inflight_cancel(&key) {
        Some(entry) => {
            if let Some(session) = entry.session.as_deref() {
                if let Some(handle) = state.instance_for_session(session) {
                    crate::bridge::cancel_inflight(state, &handle, entry.call_id);
                }
            }
            RpcResponse::ok(json!({
                "accepted": true,
                "forwarded": true,
                "id": key,
                "method": entry.method,
                "boundary": {
                    "allowed": true,
                    "reason": "cancel-forwarded",
                    "requiresResolve": true,
                },
            }))
        }
        None => RpcResponse::error(200, "E_NOT_FOUND", &format!("没有这个在途命令：{key}")),
    }
}

/// P3：session.run_log —— 返回该会话最近的可回放步骤。
fn run_log_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let session = params
        .get("session")
        .or_else(|| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(session) = session else {
        return no_session();
    };
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(200);
    let entries = state.run_log().list(session, limit);
    RpcResponse::ok(json!({
        "ok": true,
        "session": session,
        "entries": entries,
        "count": entries.len(),
    }))
}

/// E_BAD_ARG + data（通用账本入口的 `allowedActions` 等证据）。
fn bad_arg_with_data(message: &str, data: Value) -> RpcResponse {
    RpcResponse {
        status: 200,
        payload: json!({
            "ok": false,
            "error": {"code": "E_BAD_ARG", "message": message, "data": data},
        }),
        raw_body: None,
        shutdown: false,
    }
}

/// 把 `ledger_report::resolve` 的错误映射成 RPC 信封（保留 data.allowedOutcomes）。
fn resolve_error_response(error: crate::ledger_report::ResolveError) -> RpcResponse {
    match error.data {
        Some(data) => bad_arg_with_data(&error.message, data),
        None => RpcResponse::error(200, &error.code, &error.message),
    }
}

/// P3：ledger.request —— 意图账本查询/人工确认。
fn ledger_request_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let action = params
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("status");
    match action {
        "status" => RpcResponse::ok(crate::ledger_report::request_status(state, params)),
        "resolve" => {
            // 通用账本入口的 resolve：operation_id（单条，带结论）优先；ids 走人工两段式；
            // 旧的 id/target + note 语义保持兼容（0.3.0 / 既有调用方）。
            if params.get("ids").is_some_and(Value::is_array) {
                return match crate::ledger_report::resolve(state, params) {
                    Ok(value) => {
                        let legacy = state.intent_wal().status();
                        let mut result = value;
                        result["action"] = json!("resolve");
                        result["result"] = legacy["counts"].clone();
                        RpcResponse::ok(result)
                    }
                    Err(error) => resolve_error_response(error),
                };
            }
            let operation_id = params
                .get("operation_id")
                .or_else(|| params.get("operationId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            if let Some(operation_id) = operation_id {
                let outcome = params
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("abandoned");
                let by = params.get("by").and_then(Value::as_str);
                let dry_run = params.get("dryRun").and_then(Value::as_bool) == Some(true)
                    || params.get("dry_run").and_then(Value::as_bool) == Some(true);
                let session_id = params
                    .get("session_id")
                    .or_else(|| params.get("sessionId"))
                    .or_else(|| params.get("session"))
                    .and_then(Value::as_str);
                if dry_run {
                    let plan = crate::ledger_report::resolve(
                        state,
                        &json!({"id": operation_id, "outcome": outcome, "by": by, "dryRun": true}),
                    );
                    return match plan {
                        Ok(mut value) => {
                            value["action"] = json!("resolve");
                            value["session_id"] = json!(session_id);
                            value["dry_run"] = Value::Bool(true);
                            RpcResponse::ok(value)
                        }
                        Err(error) => resolve_error_response(error),
                    };
                }
                return match state
                    .intent_wal()
                    .resolve_outcome(&operation_id, outcome, by)
                {
                    Ok(entry) => {
                        let legacy = state.intent_wal().status();
                        let mut payload = json!({
                            "action": "resolve",
                            "session_id": session_id,
                            "operation_id": operation_id,
                            "resolved_count": 1,
                            "resolved": [entry.clone()],
                            "entry": entry,
                        });
                        payload["result"] = legacy["counts"].clone();
                        payload["counts"] = legacy["counts"].clone();
                        RpcResponse::ok(payload)
                    }
                    Err((code, message)) => RpcResponse::error(200, &code, &message),
                };
            }
            let id = params
                .get("id")
                .or_else(|| params.get("target"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let Some(id) = id else {
                return RpcResponse::error(
                    200,
                    "E_BAD_ARG",
                    "ledger.request resolve 需要 operation_id、tab_id、session_id 或 all=true",
                );
            };
            let note = params.get("note").and_then(Value::as_str);
            match state.intent_wal().resolve(id, note) {
                Ok(status) => RpcResponse::ok(json!({"ok": true, "result": status})),
                Err(message) => bad_arg(&message),
            }
        }
        other => bad_arg_with_data(
            &format!("ledger.request 不支持 action '{other}'；可用：status|resolve"),
            json!({"allowedActions": ["status", "resolve"]}),
        ),
    }
}

/// P3：probe —— daemon/扩展探活概览。
fn probe_response(state: &DaemonState) -> RpcResponse {
    let instances = state.extensions();
    let remote_enabled = std::env::var_os("BB_REMOTE_PORT").is_some();
    RpcResponse::ok(json!({
        "ok": true,
        "extensions": instances,
        "count": instances.len(),
        "remote": {"enabled": remote_enabled},
        "home": state.home().display().to_string(),
        "pid": state.pid(),
    }))
}

/// 解析 (session, tabId)；缺 session 或没有会话记录 → None（调用方给 E_NO_SESSION/bad_arg）。
fn session_tab(state: &DaemonState, params: &Value) -> Option<(String, u64)> {
    let session = params
        .get("session")
        .or_else(|| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let tab_id = state
        .session_record(&session)
        .and_then(|record| record.get("tabId").and_then(Value::as_u64))?;
    Some((session, tab_id))
}

fn control_error(error: (&'static str, String)) -> RpcResponse {
    RpcResponse::error(200, error.0, &error.1)
}

fn control_status_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let Some((session, tab_id)) = session_tab(state, params) else {
        return no_session();
    };
    RpcResponse::ok(state.controls().status(tab_id, &session))
}

fn control_claim_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let Some((session, tab_id)) = session_tab(state, params) else {
        return no_session();
    };
    let lease_ms = params.get("leaseMs").and_then(Value::as_u64);
    let expect_epoch = params.get("expectEpoch").and_then(Value::as_u64);
    // 深度：显式排队 / 优先级 / 排队超时 / 显式抢占（缺省保持 Node 的 E_CONTROL_BUSY 行为）。
    let queue = params
        .get("queue")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let queue_timeout_ms = params.get("queueTimeoutMs").and_then(Value::as_u64);
    let priority = params.get("priority").and_then(Value::as_u64).unwrap_or(0);
    let preempt = params
        .get("preempt")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match state.controls().claim(
        tab_id,
        &session,
        lease_ms,
        expect_epoch,
        queue,
        queue_timeout_ms,
        priority,
        preempt,
    ) {
        Ok(view) => RpcResponse::ok(view),
        Err(error) => control_error(error),
    }
}

fn control_release_response(state: &DaemonState, params: &Value) -> RpcResponse {
    let Some((session, tab_id)) = session_tab(state, params) else {
        return no_session();
    };
    let expect_epoch = params.get("expectEpoch").and_then(Value::as_u64);
    match state.controls().release(tab_id, &session, expect_epoch) {
        Ok(view) => RpcResponse::ok(view),
        Err(error) => control_error(error),
    }
}

fn control_mode_response(state: &DaemonState, params: &Value) -> RpcResponse {
    // 与 Node 一致：必填参数先于会话解析（空参数应回 E_BAD_ARG，而不是 E_NO_SESSION）。
    let Some(mode) = params.get("mode").and_then(Value::as_str) else {
        return bad_arg("session.control_mode 需要 mode（open|shared|exclusive）");
    };
    let Some((session, tab_id)) = session_tab(state, params) else {
        return no_session();
    };
    match state.controls().set_mode(tab_id, &session, mode) {
        Ok(view) => RpcResponse::ok(view),
        Err(error) => control_error(error),
    }
}

/// `session.pause` / `session.resume`：记录暂停状态（写动作在暂停期间被拒绝）。
fn pause_response(state: &DaemonState, params: &Value, paused: bool) -> RpcResponse {
    let wanted = params
        .get("session")
        .or_else(|| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let session = wanted.or_else(|| {
        let records = state.session_records();
        if records.len() == 1 {
            records[0]
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
        } else {
            None
        }
    });
    let Some(session) = session else {
        return no_session();
    };
    let Some(mut record) = state.session_record(&session) else {
        return no_session();
    };
    if let Some(object) = record.as_object_mut() {
        object.insert("paused".to_string(), Value::Bool(paused));
        object.insert(
            "phase".to_string(),
            Value::String(if paused { "paused" } else { "active" }.to_string()),
        );
    }
    state.put_session_record(&session, record);
    RpcResponse::ok(json!({
        "ok": true,
        "sessionId": session,
        "session": session,
        "paused": paused,
        "phase": if paused { "paused" } else { "active" },
    }))
}

fn control_handoff_response(state: &DaemonState, params: &Value) -> RpcResponse {
    // 与 Node 一致：必填参数先于会话解析（空参数应回 E_BAD_ARG，而不是 E_NO_SESSION）。
    let target = params
        .get("target")
        .or_else(|| params.get("targetSession"))
        .or_else(|| params.get("to"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(target) = target else {
        return bad_arg("session.handoff 需要 target（目标会话 id）");
    };
    let Some((session, tab_id)) = session_tab(state, params) else {
        return no_session();
    };
    match state.controls().handoff(tab_id, &session, target) {
        Ok(view) => {
            // handoff 可带租约（`--lease`）：新持有者按 leaseMs 持有，到期后 holder 变空。
            if let Some(lease) = params
                .get("leaseMs")
                .and_then(Value::as_u64)
                .filter(|value| *value > 0)
            {
                let _ = state.controls().claim(
                    tab_id,
                    target,
                    Some(lease),
                    None,
                    false,
                    None,
                    0,
                    false,
                );
            }
            RpcResponse::ok(view)
        }
        Err(error) => control_error(error),
    }
}

pub fn dispatch(state: &DaemonState, method: &str, params: &Value) -> Option<RpcResponse> {
    let response = match method {
        "browsers" => RpcResponse::ok(json!({"browsers": state.extensions()})),
        "cancel" => cancel_response(state, params),
        "command.cancel" => command_cancel_response(state, params),
        "session.list" => RpcResponse::ok(json!({"sessions": []})),
        "session.stop_all" => RpcResponse::ok(json!({
            "ok": true, "stopped": [], "failed": [], "count": 0
        })),
        // `session.start` 已由 `bridge` 转发给扩展（这里不再重复处理）
        "session.request_prepare" => request_response(state.start_journal().prepare(params)),
        "session.request_claim" => request_response(state.start_journal().claim(params)),
        "session.request_cancel" => request_response(state.start_journal().cancel(params)),
        "session.request_status" => request_response(state.start_journal().status(params)),
        "session.run_log" => run_log_response(state, params),
        "ledger.request" => ledger_request_response(state, params),
        // W2.4/三链对账：审计行 ↔ WAL 意图 ↔ 会话运行日志，孤儿清单一次给出。
        "ledger.reconcile" => RpcResponse::ok(crate::reconcile::run(
            state.home(),
            state.intent_wal(),
            state.run_log(),
        )),
        "probe" => probe_response(state),
        "session.control_status" => control_status_response(state, params),
        "session.claim_control" => control_claim_response(state, params),
        "session.release_control" => control_release_response(state, params),
        "session.control_mode" => control_mode_response(state, params),
        "session.handoff" => control_handoff_response(state, params),
        // 会话暂停/恢复：`session.pause {paused:false}` 等价恢复（sessions 状态机口径）。
        "session.pause" => pause_response(
            state,
            params,
            params
                .get("paused")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        ),
        "session.resume" => pause_response(state, params, false),
        "session.stop" | "session.rebind" | "view" => no_session(),
        "settings.get" | "settings.set" => no_browser(),
        "pair.create" => pair_response(state.pairing().create(params, state.port())),
        "pair.list" => RpcResponse::ok(state.pairing().list(state.port(), &[])),
        "pair.redeem" => pair_response(state.pairing().redeem(params, state.port())),
        "pair.renew" => pair_response(state.pairing().renew(params, state.port())),
        "pair.revoke" => RpcResponse::ok(state.pairing().revoke(params)),
        "pair.rotate" => pair_response(state.pairing().rotate(state.port())),
        "local.pair" => pair_response(state.pairing().local_pair(params, state.port())),
        "local.trust" => RpcResponse::ok(state.pairing().set_trust(params)),
        "audit.list" => list_audit(state, params),
        "operations.list" => list_audit(state, params),
        "operations.get" => operations_get(state, params),
        "transfer.begin" => transfer_response(state.transfer().begin(params)),
        "transfer.chunk" => transfer_response(state.transfer().chunk(params)),
        "transfer.finish" => transfer_response(state.transfer().finish(params)),
        "transfer.read" => transfer_response(state.transfer().read(params)),
        "transfer.release" => transfer_response(state.transfer().release(params)),
        _ => return None,
    };
    Some(response)
}

/// pair.* 结果 → RPC 信封（成功 ok，失败带协议错误码）。
fn pair_response(result: Result<Value, crate::pairing::PairingError>) -> RpcResponse {
    match result {
        Ok(value) => RpcResponse::ok(value),
        Err(error) => RpcResponse::error(200, error.code(), error.message()),
    }
}

/// session.request_* 结果 → RPC 信封。
fn request_response(result: Result<Value, crate::start_journal::RequestError>) -> RpcResponse {
    match result {
        Ok(value) => RpcResponse::ok(value),
        Err(error) => RpcResponse::error(200, error.code(), error.message()),
    }
}

/// transfer.* 结果 → RPC 信封（错误附带 data 时保留）。
fn transfer_response(result: Result<Value, crate::transfer::TransferError>) -> RpcResponse {
    match result {
        Ok(value) => RpcResponse::ok(value),
        Err(error) => match error.data() {
            Some(data) => RpcResponse {
                status: 200,
                payload: json!({
                    "ok": false,
                    "error": {"code": error.code(), "message": error.message(), "data": data},
                }),
                raw_body: None,
                shutdown: false,
            },
            None => RpcResponse::error(200, error.code(), error.message()),
        },
    }
}

/// `audit.list` / `operations.list`：审计行（Node `listAudit`：`{dir,total,entries}`，按 ts 倒序）。
fn list_audit(state: &DaemonState, params: &Value) -> RpcResponse {
    let entries = read_audit_entries(state);
    let limit = match params.get("limit").and_then(Value::as_f64) {
        Some(value) if value.is_finite() && value > 0.0 => {
            (value.floor() as i64).clamp(1, 500) as usize
        }
        _ => 100,
    };
    let since = match params.get("since").and_then(Value::as_f64) {
        Some(value) if value.is_finite() && value > 0.0 => value,
        _ => 0.0,
    };
    let mut rows: Vec<Value> = entries
        .into_iter()
        .filter(|row| {
            row.get("ts")
                .and_then(Value::as_f64)
                .is_some_and(|ts| ts >= since)
        })
        .collect();
    rows.sort_by(|left, right| {
        let ts = |row: &Value| row.get("ts").and_then(Value::as_f64).unwrap_or(0.0);
        ts(right)
            .partial_cmp(&ts(left))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total = rows.len();
    rows.truncate(limit);
    RpcResponse::ok(json!({
        "dir": state.home().join("audit").display().to_string(),
        "total": total,
        "entries": rows,
    }))
}

/// `operations.get`：按 id 在 audit jsonl 里查找单条（与 Node `getOperation` 同源）。
fn operations_get(state: &DaemonState, params: &Value) -> RpcResponse {
    let wanted = params
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if wanted.is_empty() {
        return bad_arg("需要 operation id");
    }
    for row in read_audit_entries(state) {
        if row.get("id").and_then(Value::as_str) == Some(wanted.as_str()) {
            return RpcResponse::ok(json!({"entry": row}));
        }
    }
    RpcResponse::error(200, "E_NOT_FOUND", &format!("找不到 operation {wanted}"))
}

/// 读取全部 audit JSONL 行（坏行跳过，与 Node 一致）。
fn read_audit_entries(state: &DaemonState) -> Vec<Value> {
    let dir = state.home().join("audit");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .map(|read| {
            read.flatten()
                .map(|item| item.path())
                .filter(|path| path.extension().map(|ext| ext == "jsonl").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files.reverse();
    let mut rows = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(row) = serde_json::from_str::<Value>(line) {
                rows.push(row);
            }
        }
    }
    rows
}

/// `audit.list` / `operations.list`：读 `<home>/<dir>` 下的文件清单与行数。
fn list_dir(state: &DaemonState, dir: &str) -> RpcResponse {
    let path = state.home().join(dir);
    let mut entries: Vec<Value> = Vec::new();
    let mut total = 0_u64;
    if let Ok(read) = std::fs::read_dir(&path) {
        for item in read.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let lines = std::fs::read_to_string(item.path())
                .map(|text| text.lines().count() as u64)
                .unwrap_or(0);
            total += lines;
            entries.push(json!({"file": name, "lines": lines}));
        }
    }
    RpcResponse::ok(json!({
        "dir": path.display().to_string(),
        "total": total,
        "entries": entries,
    }))
}

#[cfg(test)]
#[path = "local_ops_tests.rs"]
mod tests;
