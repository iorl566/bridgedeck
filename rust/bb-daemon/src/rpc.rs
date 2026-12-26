//! `POST /rpc` 分发（阶段 3 / P3.2）。
//!
//! 对齐 `daemon/rpc.js` + `daemon/local-dispatch.js` 的可判定部分：
//! - token 不匹配 => HTTP 401 `{ok:false, error:{code:"E_AUTH", message:"invalid token"}}`；
//! - body 不是 JSON => HTTP 400 `{ok:false, error:{code:"E_BAD_JSON", ...}}`；
//! - 业务失败 => HTTP 200 `{ok:false, error:{code, message, data?}}`（与 Node 一致）；
//! - 成功 => HTTP 200 `{ok:true, result}`。
//!
//! 已实现方法（与 `daemon/local-dispatch.js` 同名）：
//! - `status` -> 与 Node `buildStatus()` 同层（13 键；`auth` / `recovery` / `compatibility`
//!    由冻结模板回填，见 [`DaemonState::status_payload`] 与 [`crate::status_template`]）；
//! - `session.list` -> `{sessions: []}`（阶段 3 无会话表）；
//! - `daemon.stop` -> `{ok:true}`，并由调用方在响应发出后优雅退出。
//!
//! 其它方法：Node 的路由策略是「LOCAL/EXT 都不认识 => 404 `E_UNKNOWN_METHOD`；
//! EXT 方法无浏览器 => 200 `E_NO_BROWSER`；扩展缺能力位 => `E_UNSUPPORTED_CAPABILITY`」。
//! 本切片既没有扩展连接、也没有完整的 165 方法目录，因此对未实现方法统一返回
//! `E_UNSUPPORTED_CAPABILITY`（HTTP 200，业务错误）：它诚实地表达「这个 Rust 影子
//! 构建不支持该方法」，而不是假装「只是没有浏览器」（后者会误导调用方重试连接）。
//! 相关差距逐项写进最终报告，不在此处编造 Node 的 404/能力矩阵。
//!
//! ## 审计（阶段 3 / P3.2，`bb-audit`）
//! 按 lead 用真实 Node daemon 实测冻结的规则写 `<BB_HOME>/audit/YYYY-MM-DD.jsonl`：
//! - **写**：token 通过 + body 可解析 + 方法在协议目录（[`crate::catalog::contains`]）中；
//! - **不写**：401 鉴权失败、400 坏 JSON、404 未知方法、`daemon.stop`（Node 实测没有该行）；
//! - `ok` 取业务结果；业务失败额外写 `code`，成功不写 `code`；
//! - `durationMs` 为派发耗时（与 Node `Date.now() - startedAtMs` 同口径）。
//!
//! 审计写入失败只打 stderr，不改变 RPC 响应。

use std::io::Write as _;
use std::time::Instant;

use bb_audit::AuditOutcome;
use serde_json::{json, Value};

use crate::state::DaemonState;

/// 未实现方法的错误码（Node 中表示"当前构建不支持该能力"）。
pub const UNSUPPORTED_CAPABILITY_CODE: &str = "E_UNSUPPORTED_CAPABILITY";
/// 401 鉴权错误码（与 `daemon/rpc.js` 一致）。
pub const AUTH_CODE: &str = "E_AUTH";
/// 400 JSON 解析错误码（与 `daemon/rpc.js` 一致）。
pub const BAD_JSON_CODE: &str = "E_BAD_JSON";
/// 未知方法错误码（HTTP 404，与 Node daemon 路由一致）。
pub const UNKNOWN_METHOD_CODE: &str = "E_UNKNOWN_METHOD";
/// 400 参数错误码（与 Node 错误码表一致）。
pub const BAD_ARG_CODE: &str = "E_BAD_ARG";

/// 本切片实现的方法清单（也进 `data.implemented` 便于排查）。
pub const IMPLEMENTED_METHODS: [&str; 31] = [
    "status",
    "session.list",
    "session.stop_all",
    "session.start",
    "session.start_tracked",
    "session.request_prepare",
    "session.request_claim",
    "session.request_cancel",
    "session.request_status",
    "session.stop",
    "session.run_log",
    "session.rebind",
    "session.pause",
    "session.resume",
    "session.control_status",
    "session.claim_control",
    "session.release_control",
    "session.handoff",
    "session.control_mode",
    "browsers",
    "settings.get",
    "settings.set",
    "pair.create",
    "pair.list",
    "pair.redeem",
    "pair.revoke",
    "pair.renew",
    "local.pair",
    "local.trust",
    "audit.list",
    "ledger.reconcile",
];

/// 一条 /rpc 响应。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcResponse {
    pub status: u16,
    /// 结构化载荷（错误路径、测试断言用；`raw_body` 存在时仅用于审计判定 `ok`）。
    pub payload: Value,
    /// 已序列化好的响应体。`status` 走这条路径：74 KB 静态块预序列化后直接拼接，
    /// 避免每请求 clone 模板 + 重新序列化（实测 status 延迟的主要来源）。
    pub raw_body: Option<String>,
    /// `daemon.stop` 时为 true：调用方必须先发响应，再退出进程。
    pub shutdown: bool,
}

impl RpcResponse {
    pub(crate) fn ok(result: Value) -> Self {
        Self {
            status: 200,
            payload: json!({"ok": true, "result": result}),
            raw_body: None,
            shutdown: false,
        }
    }

    /// 已经拼好的 `{"ok":true,"result":<json>}` 响应体（跳过序列化）。
    fn ok_raw(result_json: String) -> Self {
        Self {
            status: 200,
            // 审计只需判断 ok；结构断言由测试解析 raw_body。
            payload: json!({"ok": true}),
            raw_body: Some(format!("{{\"ok\":true,\"result\":{result_json}}}")),
            shutdown: false,
        }
    }

    pub(crate) fn error(status: u16, code: &str, message: &str) -> Self {
        Self {
            status,
            payload: json!({"ok": false, "error": {"code": code, "message": message}}),
            raw_body: None,
            shutdown: false,
        }
    }
}

/// 处理一条 /rpc 请求（token 已由调用方从 `x-bridge-token` 头取出）。
pub fn handle_rpc(state: &DaemonState, token_header: Option<&str>, body: &[u8]) -> RpcResponse {
    if !state.token_matches(token_header) {
        return RpcResponse::error(401, AUTH_CODE, "invalid token");
    }
    handle_rpc_body(state, body)
}

/// 已通过调用方鉴权的 RPC 请求体处理（远程 TLS 入口复用）。
pub fn handle_rpc_body(state: &DaemonState, body: &[u8]) -> RpcResponse {
    let message: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return RpcResponse::error(400, BAD_JSON_CODE, "request body is not valid JSON"),
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // Node `daemon/rpc.js`: a body without a method is an unknown method (404), not a bad arg.
        return RpcResponse::error(404, UNKNOWN_METHOD_CODE, "unknown method: ");
    };
    // 与 Node `daemon/rpc.js` 一致：计时从「方法已确定、即将派发」开始。
    let mut params = message
        .get("params")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    // RPC 级 `timeoutMs`（Node 请求体同名字段）：仅当方法参数未显式给 timeoutMs 时，
    // 作为该次命令的执行预算（客户端 `--timeout` 语义），不转发给扩展。
    if params.get("timeoutMs").is_none() {
        if let Some(timeout_ms) = message
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .filter(|value| *value > 0)
        {
            if let Some(object) = params.as_object_mut() {
                object.insert("__rpcTimeoutMs".to_string(), Value::from(timeout_ms));
            }
        }
    }
    let started = Instant::now();
    let response = dispatch(state, method, &params);
    record_audit(state, method, &response, started);
    response
}

pub(crate) fn error_with_data(code: &str, message: &str, data: Value) -> RpcResponse {
    RpcResponse {
        status: 200,
        payload: json!({"ok": false, "error": {"code": code, "message": message, "data": data}}),
        raw_body: None,
        shutdown: false,
    }
}

fn limit_of(params: &Value, fallback: usize) -> usize {
    params
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .map(|value| value as usize)
        .unwrap_or(fallback)
}

/// 派发已通过鉴权 + JSON 解析 + 方法名提取的请求（不含审计）。
fn dispatch(state: &DaemonState, method: &str, params: &Value) -> RpcResponse {
    match method {
        // 默认 status 走预序列化快路径；显式 views/doctor 才叠加增量视图。
        "status" => {
            if crate::views::requested(params) {
                RpcResponse::ok(crate::views::build_status(state, params))
            } else {
                RpcResponse::ok_raw(state.status_payload_text())
            }
        }
        // settings.* 由扩展持有：与 Node 一样转发到已连接扩展（无扩展 → E_NO_BROWSER）。
        "settings.get" | "settings.set" => crate::bridge::forward(state, method, params),
        "ledger.status" => RpcResponse::ok(crate::ledger_report::status(state, params)),
        "ledger.resolve" => match crate::ledger_report::resolve(state, params) {
            Ok(value) => RpcResponse::ok(value),
            Err(error) => match error.data {
                Some(data) => error_with_data(&error.code, &error.message, data),
                None => RpcResponse::error(200, &error.code, &error.message),
            },
        },
        "batch.plan" => match state.batch().plan(state, params) {
            Ok(value) => RpcResponse::ok(value),
            Err(error) => RpcResponse::error(200, &error.code, &error.message),
        },
        "batch.start" => match state.batch().start(state, params) {
            Ok(value) => RpcResponse::ok(value),
            Err(error) => RpcResponse::error(200, &error.code, &error.message),
        },
        "batch.status" => {
            let batch_id = params.get("batchId").and_then(Value::as_str).unwrap_or("");
            match state.batch().status(batch_id) {
                Some(value) => RpcResponse::ok(value),
                None => {
                    RpcResponse::error(200, "E_NOT_FOUND", &format!("没有这个批次：{batch_id}"))
                }
            }
        }
        "batch.list" => {
            let limit = limit_of(params, 20);
            let state_filter = params.get("state").and_then(Value::as_str);
            RpcResponse::ok(state.batch().list(state_filter, limit))
        }
        "batch.cancel" => {
            let batch_id = params.get("batchId").and_then(Value::as_str).unwrap_or("");
            RpcResponse::ok(state.batch().cancel(batch_id))
        }
        "batch.quota" => RpcResponse::ok(state.batch().quota(state, limit_of(params, 50))),
        "lease.report" => {
            let strategy = params.get("strategy").and_then(Value::as_str);
            let limit = params
                .get("limit")
                .and_then(Value::as_u64)
                .map(|value| value as usize);
            let include_clean = params.get("includeClean").and_then(Value::as_bool) == Some(true);
            RpcResponse::ok(crate::lease_ops::report(
                state,
                strategy,
                limit,
                include_clean,
            ))
        }
        "lease.arbitrate" => RpcResponse::ok(crate::lease_ops::arbitrate(state, params)),
        "daemon.stop" => {
            let mut response = RpcResponse::ok(json!({"ok": true}));
            response.shutdown = true;
            response
        }
        // P5：升级交接（拉起替代进程；成功响应后本进程退出）
        "daemon.handover" => match crate::handover::start(state) {
            Ok(result) => {
                let mut response = RpcResponse::ok(result);
                response.shutdown = true;
                response
            }
            Err(error) => RpcResponse::error(200, "E_HANDOVER_FAILED", &error),
        },
        // P5：local_auth 维护
        "daemon.rotate_token" => match crate::local_auth::rotate_token(state) {
            Ok(result) => RpcResponse::ok(result),
            Err(error) => RpcResponse::error(200, "E_INTERNAL", &error),
        },
        // 会话队列可观测性（L3 证据 queue-metrics 使用；非协议能力面方法，不进入 catalog）。
        "queue.metrics" => RpcResponse::ok(json!({"queues": state.session_queue_metrics()})),
        // Firefox Enhanced Mode：daemon 进程内托管 BiDi helper（无外部 helper 进程）。
        "browser.enhance" => match crate::firefox::enhance(state, params) {
            Ok(value) => RpcResponse::ok(value),
            Err(error) => RpcResponse::error(200, "E_INTERNAL", &error),
        },
        "browser.status" => RpcResponse::ok(crate::firefox::status(state)),
        "browser.restore" | "browser.restore_normal" | "browser.restore-normal" => {
            RpcResponse::ok(crate::firefox::restore(state))
        }
        "session.start" | "session.start_tracked" => crate::bridge::start_session(state, params),
        "session.stop" => crate::bridge::stop_session(state, params, false),
        "session.stop_all" => crate::bridge::stop_session(state, params, true),
        "session.rebind" => crate::bridge::rebind_session(state, params),
        "session.list" => crate::bridge::list_sessions(state),
        other if crate::bridge::is_extension_method(other) => {
            crate::bridge::forward(state, other, params)
        }
        other => {
            // 注意：必须只调用一次（此前 is_some() + expect() 调了两次，
            // 会让 ledger.resolve 先写入再报"已终结"、pair.create 重复生成）。
            if let Some(response) = crate::local_ops::dispatch(state, other, params) {
                return response;
            }
            if !crate::catalog::contains(other) {
                return RpcResponse::error(
                    404,
                    UNKNOWN_METHOD_CODE,
                    &format!("unknown method: {other}"),
                );
            }
            {
                let payload = json!({
                    "ok": false,
                    "error": {
                        "code": UNSUPPORTED_CAPABILITY_CODE,
                        "message": format!("Rust 影子 daemon（阶段 3/P3.1）未实现方法：{other}"),
                        "data": {
                            "method": other,
                            "implemented": IMPLEMENTED_METHODS,
                            "phase": "P3.1",
                        },
                    },
                });
                RpcResponse {
                    status: 200,
                    payload,
                    raw_body: None,
                    shutdown: false,
                }
            }
        }
    }
}

/// 按 Node 规则落一条审计；写失败只打 stderr，绝不改变响应。
fn record_audit(state: &DaemonState, method: &str, response: &RpcResponse, started: Instant) {
    let Some(audit) = state.audit() else {
        return;
    };
    // 401/400/404 在更早的分支已返回，天然到不了这里；此处只排除 `daemon.stop`
    // 与目录外方法（Node 实测两者都不落行）。
    if method == "daemon.stop" || !crate::catalog::contains(method) {
        return;
    }
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let ok = response.payload.get("ok").and_then(Value::as_bool) == Some(true);
    let outcome = if ok {
        AuditOutcome::Ok
    } else {
        let code = response
            .payload
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("E_INTERNAL");
        AuditOutcome::Failed { code }
    };
    if let Err(err) = audit.record(method, outcome, duration_ms) {
        let _ = std::io::stderr()
            .write_all(format!("bb-daemon audit write failed: {err}\n").as_bytes());
    }
}

#[cfg(test)]
mod audit_tests;
#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> DaemonState {
        DaemonState::with_token(
            45_678,
            std::env::temp_dir().join("bb-daemon-rpc-tests"),
            "0123456789abcdef0123456789abcdef".into(),
        )
    }

    fn valid_token() -> &'static str {
        "0123456789abcdef0123456789abcdef"
    }

    #[test]
    fn missing_or_wrong_token_is_401_auth() {
        let state = state();
        for header in [None, Some(""), Some("wrong-token")] {
            let response = handle_rpc(&state, header, b"{\"method\":\"status\"}");
            assert_eq!(response.status, 401);
            assert_eq!(response.payload["ok"], false);
            assert_eq!(response.payload["error"]["code"], AUTH_CODE);
            assert_eq!(response.payload["error"]["message"], "invalid token");
            assert!(!response.shutdown);
        }
    }

    #[test]
    fn status_requires_valid_token_then_returns_derived_result() {
        let response = handle_rpc(&state(), Some(valid_token()), b"{\"method\":\"status\"}");
        assert_eq!(response.status, 200);
        // status 走预序列化快路径：结果体在 raw_body 里，payload 只保留 ok 供审计判定。
        assert_eq!(response.payload["ok"], true);
        let raw = response.raw_body.as_deref().expect("status 应有预序列化体");
        let parsed: Value = serde_json::from_str(raw).expect("raw_body 是合法 JSON");
        let result = parsed["result"].as_object().expect("result 对象");
        for key in [
            "service",
            "version",
            "protocol",
            "pid",
            "port",
            "uptimeMs",
            "browsers",
            "sessions",
            "inflight",
            "queues",
            "auth",
            "recovery",
            "compatibility",
        ] {
            assert!(result.contains_key(key), "缺少顶层键 {key}");
        }
        assert_eq!(result["auth"]["tracked"], 0);
        let rendered = serde_json::to_string(&result).expect("序列化");
        for placeholder in crate::status_template::PLACEHOLDERS {
            assert!(!rendered.contains(placeholder), "残留占位符 {placeholder}");
        }
    }

    #[test]
    fn session_list_is_empty_in_phase3() {
        let response = handle_rpc(
            &state(),
            Some(valid_token()),
            b"{\"method\":\"session.list\"}",
        );
        assert_eq!(response.status, 200);
        assert_eq!(response.payload["ok"], true);
        assert_eq!(response.payload["result"], json!({"sessions": []}));
    }

    #[test]
    fn daemon_stop_returns_ok_and_requests_shutdown() {
        let response = handle_rpc(
            &state(),
            Some(valid_token()),
            b"{\"method\":\"daemon.stop\"}",
        );
        assert_eq!(response.status, 200);
        assert_eq!(response.payload["ok"], true);
        assert_eq!(response.payload["result"]["ok"], true);
        assert!(response.shutdown);
    }

    #[test]
    fn catalog_method_without_extension_reports_no_session() {
        // 目录内、扩展归属、无必填参数：没有扩展时与 Node 一致返回 E_NO_SESSION
        let response = handle_rpc(
            &state(),
            Some(valid_token()),
            b"{\"method\":\"observe\",\"params\":{}}",
        );
        assert_eq!(response.status, 200);
        assert_eq!(response.payload["ok"], false);
        assert_eq!(response.payload["error"]["code"], "E_NO_SESSION");
        assert!(!response.shutdown);
    }

    #[test]
    fn invalid_json_is_400_bad_json() {
        let response = handle_rpc(&state(), Some(valid_token()), b"{not json");
        assert_eq!(response.status, 400);
        assert_eq!(response.payload["error"]["code"], BAD_JSON_CODE);
        assert_eq!(
            response.payload["error"]["message"],
            "request body is not valid JSON"
        );
    }

    #[test]
    fn missing_method_is_unknown_method() {
        let response = handle_rpc(&state(), Some(valid_token()), b"{\"params\":{}}");
        assert_eq!(response.status, 404);
        assert_eq!(response.payload["error"]["code"], UNKNOWN_METHOD_CODE);
    }

    #[test]
    fn implemented_methods_list_is_stable() {
        assert_eq!(IMPLEMENTED_METHODS.len(), 31);
        for method in IMPLEMENTED_METHODS {
            let body = format!("{{\"method\":\"{method}\"}}");
            let response = handle_rpc(&state(), Some(valid_token()), body.as_bytes());
            assert_eq!(response.status, 200, "{method}");
            assert_ne!(
                response.payload["error"]["code"], UNSUPPORTED_CAPABILITY_CODE,
                "{method} 不应落到未实现分支"
            );
        }
    }
}
