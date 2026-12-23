//! 路由单测：参数转发/设备预设/operation id/会话注入/全局查询不建会话。

use std::sync::Mutex;

use serde_json::{json, Value};

use super::*;
use crate::approval::ApprovalSettings;
use crate::config::Runtime;
use crate::error::Failure;
use crate::tools::contract;
use crate::transport::RpcTransport;

/// 记录调用的假传输：`session.start` 返回固定会话，其余回 `{ok:true}`。
struct RecordingTransport {
    calls: Mutex<Vec<(String, Value, u64)>>,
}

impl RecordingTransport {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, Value, u64)> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl RpcTransport for RecordingTransport {
    fn call(&self, method: &str, params: &Value, timeout_ms: u64) -> Result<Value, Failure> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((method.to_string(), params.clone(), timeout_ms));
        if method == "session.start" {
            return Ok(json!({"sessionId": "s-route"}));
        }
        Ok(json!({"ok": true, "method": method}))
    }
}

fn server(transport: &RecordingTransport) -> Server<'_> {
    Server::with_runtime(
        contract(),
        transport,
        ApprovalSettings { enforced: false },
        Runtime::for_tests("target-test-route"),
    )
}

#[test]
fn forward_maps_snake_case_and_drops_envelope() {
    let params = forward_protocol_args(
        "get-html",
        &json!({
            "ref": "@e1",
            "max_bytes": 10,
            "stable_ref": "sr",
            "expect_revision": 3,
            "session": "s",
            "session_id": "ignored",
            "tab_id": 7,
            "bogus": 1,
        }),
    );
    assert_eq!(params["ref"], "@e1");
    assert_eq!(params["maxBytes"], 10);
    assert_eq!(params["stableRef"], "sr");
    assert_eq!(params["expectRevision"], 3);
    assert!(params.get("session").is_none());
    assert!(params.get("session_id").is_none());
    assert!(params.get("tab_id").is_none());
    assert!(params.get("bogus").is_none());
    // 未知方法没有 schema → 空参数。
    assert_eq!(
        forward_protocol_args("no.such.method", &json!({"a": 1})),
        json!({})
    );
}

#[test]
fn snake_names_match_the_reference_table() {
    assert_eq!(snake_name("timeoutMs"), "timeout_ms");
    assert_eq!(snake_name("waitTimeoutMs"), "wait_timeout");
    assert_eq!(snake_name("noClear"), "no_clear");
    assert_eq!(snake_name("tabId"), "tab_id");
    assert_eq!(snake_name("maxBytes"), "max_bytes");
    assert_eq!(snake_name("waitUntil"), "wait_until");
    assert_eq!(snake_name("expectRevision"), "expect_revision");
}

#[test]
fn emulate_device_preset_matches_expected_shape() {
    let params = build_emulate_params(&json!({"device": "iphone-14"})).expect("preset");
    assert_eq!(params["viewport"]["width"], 390);
    assert_eq!(params["viewport"]["height"], 844);
    assert_eq!(params["viewport"]["deviceScaleFactor"], 3.0);
    assert_eq!(params["viewport"]["mobile"], true);
    assert!(params["userAgent"].as_str().unwrap().contains("iPhone"));

    let explicit = build_emulate_params(&json!({
        "width": 400, "height": 800, "dpr": 2.5, "mobile": false, "ua": "UA"
    }))
    .expect("explicit viewport");
    assert_eq!(explicit["viewport"]["width"], 400);
    assert_eq!(explicit["viewport"]["deviceScaleFactor"], 2.5);
    assert_eq!(explicit["viewport"]["mobile"], false);
    assert_eq!(explicit["userAgent"], "UA");
}

#[test]
fn emulate_rejects_bad_inputs_instead_of_ignoring() {
    let error = build_emulate_params(&json!({"device": "not-a-device"})).unwrap_err();
    assert_eq!(error.code, "E_ARG_ENUM");
    assert!(error.message.contains("not-a-device"));
    let error = build_emulate_params(&json!({"width": 390})).unwrap_err();
    assert_eq!(error.code, "E_ARG_MISSING");
    let error = build_emulate_params(&json!({"width": 390, "height": 844, "dpr": -1})).unwrap_err();
    assert_eq!(error.code, "E_ARG_RANGE");
    let error =
        build_emulate_params(&json!({"width": 390, "height": 844, "reset": true})).unwrap_err();
    assert_eq!(error.code, "E_ARG_UNEXPECTED");
    assert_eq!(
        build_emulate_params(&json!({})).unwrap_err().code,
        "E_ARG_MISSING"
    );
    assert_eq!(
        build_emulate_params(&json!({"reset": true})).unwrap()["reset"],
        true
    );
}

#[test]
fn operation_id_falls_back_to_protocol_id() {
    let args = json!({"operation_id": "op-42"});
    let params = forward_protocol_args("operation.await", &args);
    assert_eq!(operation_id(&args, &params).unwrap(), "op-42");
    let args = json!({"id": "from-protocol"});
    let params = forward_protocol_args("operation.await", &args);
    assert_eq!(operation_id(&args, &params).unwrap(), "from-protocol");
    let args = json!({});
    let params = forward_protocol_args("operation.await", &args);
    assert_eq!(
        operation_id(&args, &params).unwrap_err().code,
        "E_ARG_MISSING"
    );
}

#[test]
fn budgets_are_clamped_like_the_reference() {
    assert_eq!(request_help_budget(&json!({})), 180_000);
    assert_eq!(request_help_budget(&json!({"timeoutMs": 5000})), 5_000);
    assert_eq!(request_help_budget(&json!({"timeoutMs": 1})), 5_000);
    assert_eq!(
        request_help_budget(&json!({"timeoutMs": 9_999_999})),
        600_000
    );
    assert_eq!(operation_wait_budget(&json!({})), 10_000);
    assert_eq!(operation_wait_budget(&json!({"timeoutMs": 5000})), 5_000);
    assert_eq!(operation_wait_budget(&json!({"timeoutMs": 10})), 1_000);
    assert_eq!(
        operation_wait_budget(&json!({"timeoutMs": 9_999_999})),
        300_000
    );
}

#[test]
fn session_is_injected_once_and_global_queries_skip_it() {
    let transport = RecordingTransport::new();
    let srv = server(&transport);
    let observe = contract().tool("browser_observe").unwrap();
    let route = srv
        .resolve_route(observe, &json!({}))
        .expect("observe route");
    assert_eq!(route.method, "observe");
    assert_eq!(route.params["session"], "s-route");
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "session.start");

    // 第二次复用已建立的默认会话，不再 session.start。
    let route = srv
        .resolve_route(observe, &json!({}))
        .expect("observe route again");
    assert_eq!(route.params["session"], "s-route");
    assert_eq!(transport.calls().len(), 1);

    // 调用方显式给 session：不新建会话。
    let route = srv
        .resolve_route(observe, &json!({"session": "explicit"}))
        .expect("explicit session");
    assert_eq!(route.params["session"], "explicit");
    assert_eq!(transport.calls().len(), 1);
}

#[test]
fn global_queries_do_not_create_sessions() {
    let transport = RecordingTransport::new();
    let srv = server(&transport);
    for (name, method) in [
        ("browser_status", "status"),
        ("browser_session_browsers", "browsers"),
        ("browser_session_list", "session.list"),
        ("browser_tabs", "tab.list"),
    ] {
        let tool = contract().tool(name).unwrap();
        let route = srv.resolve_route(tool, &json!({})).expect("global route");
        assert_eq!(route.method, method);
    }
    assert!(
        transport.calls().is_empty(),
        "全局查询不应触发 session.start"
    );
}

#[test]
fn extended_tools_translate_arguments_and_session() {
    let transport = RecordingTransport::new();
    let srv = server(&transport);

    let inspect = contract().tool("browser_inspect_html").unwrap();
    let route = srv
        .resolve_route(inspect, &json!({"ref": "@e1"}))
        .expect("inspect");
    assert_eq!(route.method, "get-html");
    assert_eq!(route.params["ref"], "@e1");
    assert_eq!(route.params["session"], "s-route");

    let emulate = contract().tool("browser_assist_emulate").unwrap();
    let route = srv
        .resolve_route(emulate, &json!({"device": "iphone-14"}))
        .expect("emulate");
    assert_eq!(route.method, "emulate");
    assert_eq!(route.params["viewport"]["width"], 390);
    assert_eq!(route.params["session"], "s-route");
    assert_eq!(route.timeout_ms, 120_000);

    let help = contract().tool("browser_assist_request_help").unwrap();
    let route = srv
        .resolve_route(help, &json!({"reason": "登录", "timeout_ms": 5000}))
        .expect("request help");
    assert_eq!(route.method, "request-help");
    assert_eq!(route.params["reason"], "登录");
    assert_eq!(route.params["timeoutMs"], 5_000);
    assert_eq!(route.timeout_ms, 15_000);

    let await_op = contract().tool("browser_assist_operation_await").unwrap();
    let route = srv
        .resolve_route(
            await_op,
            &json!({"operation_id": "op-42", "timeout_ms": 5000}),
        )
        .expect("operation await");
    assert_eq!(route.method, "operation.await");
    assert_eq!(route.params["id"], "op-42");
    assert_eq!(route.params["timeoutMs"], 5_000);
    assert_eq!(route.params["session"], "s-route");
    assert_eq!(route.timeout_ms, 15_000);

    let cancel_op = contract().tool("browser_assist_operation_cancel").unwrap();
    let route = srv
        .resolve_route(cancel_op, &json!({"operation_id": "op-42"}))
        .expect("operation cancel");
    assert_eq!(route.method, "operation.cancel");
    assert_eq!(route.params["id"], "op-42");
    assert_eq!(route.timeout_ms, 90_000);

    // 缺 operation_id：在发 RPC 前返回 E_ARG_MISSING（不会落到 daemon）。
    assert_eq!(
        srv.resolve_route(await_op, &json!({})).unwrap_err().code,
        "E_ARG_MISSING"
    );
    // 未知设备预设：E_ARG_ENUM。
    assert_eq!(
        srv.resolve_route(emulate, &json!({"device": "not-a-device"}))
            .unwrap_err()
            .code,
        "E_ARG_ENUM"
    );
}

#[test]
fn tab_tools_map_ids_without_session() {
    let transport = RecordingTransport::new();
    let srv = server(&transport);
    let close = contract().tool("browser_tab_close").unwrap();
    let route = srv
        .resolve_route(close, &json!({"tab_id": 5}))
        .expect("tab close");
    assert_eq!(route.method, "tab.close");
    assert_eq!(route.params, json!({"tabId": 5}));
    let borrow = contract().tool("browser_tab_borrow").unwrap();
    let route = srv
        .resolve_route(borrow, &json!({"tab_id": 5, "confirm": true}))
        .expect("tab borrow");
    assert_eq!(route.method, "tab.borrow");
    assert_eq!(route.params["tabId"], 5);
    assert_eq!(route.params["confirm"], true);
    assert!(route.params.get("session").is_none());
    assert!(transport.calls().is_empty());
    let prepare = contract().tool("browser_session_request_prepare").unwrap();
    let route = srv
        .resolve_route(prepare, &json!({"request_id": "token"}))
        .expect("prepare");
    assert_eq!(route.method, "session.request_prepare");
    assert_eq!(route.params["requestId"], "token");
    // 未给 request_id 时生成可恢复 token（`<expiry>:<id>`）。
    let route = srv
        .resolve_route(prepare, &json!({}))
        .expect("generated token");
    let generated = route.params["requestId"].as_str().unwrap();
    assert!(generated.contains(':'), "{generated}");
}

#[test]
fn multi_method_and_local_tools_keep_explicit_boundaries() {
    let transport = RecordingTransport::new();
    let srv = server(&transport);
    // 多方法动作分派仍只透传 method[0]（本轮未逐个实现），不静默改路由。
    let settings = contract().tool("browser_settings").unwrap();
    let route = srv
        .resolve_route(settings, &json!({"action": "set", "settings": {"a": 1}}))
        .expect("multi-method passthrough");
    assert_eq!(route.method, "settings.get");
    assert_eq!(route.params, json!({"action": "set", "settings": {"a": 1}}));

    // 无协议方法的本地工具明确拒绝。
    let local = contract().tool("browser_trace_summary").unwrap();
    assert_eq!(
        srv.resolve_route(local, &json!({"file": "trace.json"}))
            .unwrap_err()
            .code,
        "E_UNSUPPORTED_CAPABILITY"
    );
}

#[test]
fn scope_resolution_matches_reference_rules() {
    let sessions = vec![
        json!({"sessionId": "s1", "scope": "alpha"}),
        json!({"sessionId": "s2", "controller": {"name": "beta", "project": "p"}}),
        json!({"sessionId": "s3"}),
    ];
    assert_eq!(resolve_session_by_scope(&sessions, "alpha").unwrap(), "s1");
    assert_eq!(resolve_session_by_scope(&sessions, "beta").unwrap(), "s2");
    assert_eq!(resolve_session_by_scope(&sessions, "p").unwrap(), "s2");
    assert_eq!(resolve_session_by_scope(&sessions, "s3").unwrap(), "s3");
    assert_eq!(
        resolve_session_by_scope(&sessions, "nope")
            .unwrap_err()
            .code,
        "E_NO_SESSION"
    );
    assert_eq!(
        resolve_session_by_scope(&sessions, " ").unwrap_err().code,
        "E_BAD_ARG"
    );
}
