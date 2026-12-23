//! `server` 单测：initialize / tools/list / tools/call（成功/失败/审批/本地工具）/ ping /
//! 未知 method / stdio 读循环分帧。

use super::*;
use crate::approval::ApprovalSettings;
use crate::config::Runtime;
use crate::error::Failure;
use crate::tools::contract;
use crate::transport::RpcTransport;
use serde_json::{json, Value};
use std::sync::Mutex;

/// 可注入的假传输：记录调用并回放固定结果。
struct MockTransport {
    calls: Mutex<Vec<(String, Value, u64)>>,
    response: Result<Value, Failure>,
}

impl MockTransport {
    fn ok(value: Value) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: Ok(value),
        }
    }

    fn err(code: &str, message: &str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: Err(Failure::new(code, message)),
        }
    }

    fn calls(&self) -> Vec<(String, Value, u64)> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl RpcTransport for MockTransport {
    fn call(&self, method: &str, params: &Value, timeout_ms: u64) -> Result<Value, Failure> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((method.to_string(), params.clone(), timeout_ms));
        self.response.clone()
    }
}

fn server(transport: &MockTransport) -> Server<'_> {
    Server::with_runtime(
        contract(),
        transport,
        ApprovalSettings { enforced: false },
        Runtime::for_tests("target-test-home"),
    )
}

fn server_with(transport: &MockTransport, enforced: bool) -> Server<'_> {
    Server::with_runtime(
        contract(),
        transport,
        ApprovalSettings { enforced },
        Runtime::for_tests("target-test-home"),
    )
}

fn result_of(outcome: &Outcome) -> &Value {
    let message = outcome.message.as_ref().expect("应有 JSON-RPC 响应");
    message.get("result").expect("响应应带 result")
}

fn error_of(outcome: &Outcome) -> &Value {
    let message = outcome.message.as_ref().expect("应有 JSON-RPC 响应");
    message.get("error").expect("响应应带 error")
}

#[test]
fn initialize_returns_server_info() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {"roots": {"listChanged": true}, "sampling": {}, "experimental": {"weird": 1}},
            "clientInfo": {"name": "t", "version": "1"}
        }
    })
    .to_string();
    let outcome = srv.handle_line(&line);
    let result = result_of(&outcome);
    assert_eq!(result["protocolVersion"], "2024-11-05");
    assert_eq!(result["serverInfo"]["name"], "browser-bridge");
    assert_eq!(result["serverInfo"]["version"], "0.1.1");
    assert_eq!(result["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(
        result["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"]["fallback"],
        false
    );
    assert!(
        result["capabilities"]["experimental"]["browser-bridge/error-map"]["rules"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(!result["instructions"].as_str().unwrap_or("").is_empty());
}

#[test]
fn initialize_echoes_supported_protocol_version() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    for version in ["2025-06-18", "2025-03-26", "2024-11-05"] {
        let request = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":\"{version}\"}}}}"
        );
        let outcome = srv.handle_line(&request);
        assert_eq!(result_of(&outcome)["protocolVersion"], version);
    }
}

#[test]
fn initialize_falls_back_for_unknown_protocol_version() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#;
    let outcome = srv.handle_line(request);
    let result = result_of(&outcome);
    assert_eq!(result["protocolVersion"], "2024-11-05");
    let negotiated = &result["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"];
    assert_eq!(negotiated["supported"], false);
    assert_eq!(negotiated["fallback"], true);
    assert_eq!(negotiated["reason"], "requested-version-unsupported");
}

#[test]
fn initialize_without_params_uses_default_version() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#);
    assert_eq!(result_of(&outcome)["protocolVersion"], "2024-11-05");
}

#[test]
fn ping_returns_empty_object() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#);
    assert_eq!(result_of(&outcome), &json!({}));
}

#[test]
fn unknown_method_returns_method_not_found() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(r#"{"jsonrpc":"2.0","id":4,"method":"no/such/method"}"#);
    let error = error_of(&outcome);
    assert_eq!(error["code"], -32601);
    assert_eq!(error["message"], "Method not found: no/such/method");
}

#[test]
fn invalid_json_line_returns_parse_error() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line("{oops");
    let message = outcome.message.as_ref().expect("应回错误帧");
    assert_eq!(message["error"]["code"], -32700);
    assert_eq!(message["id"], Value::Null);
}

#[test]
fn blank_lines_and_notifications_are_silent() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    assert!(srv.handle_line("   ").message.is_none());
    assert!(srv
        .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .message
        .is_none());
    // 通知不会触发任何 daemon 调用。
    assert!(transport.calls().is_empty());
}

#[test]
fn tools_list_has_95_tools_in_contract_order() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    let tools = result_of(&outcome)["tools"].as_array().expect("tools 数组");
    let frozen = contract();
    assert_eq!(tools.len(), 100);
    assert_eq!(tools.len(), frozen.list_entries.len());
    for (index, tool) in tools.iter().enumerate() {
        // 逐条与冻结的「Node 实测条目」完全一致（含 title/annotations/_meta），
        // 不再只比三个字段：那会让新增的附加字段差异悄悄漏过。
        assert_eq!(
            tool, &frozen.list_entries[index],
            "第 {index} 个工具条目应与冻结的 listEntries 完全一致"
        );
    }
}

#[test]
fn unknown_tool_returns_is_error_result() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"no_such_tool_xyz","arguments":{}}}"#,
    );
    let result = result_of(&outcome);
    assert_eq!(result["isError"], true);
    assert_eq!(result["content"][0]["text"], "未知工具：no_such_tool_xyz");
    assert!(transport.calls().is_empty());
}

#[test]
fn tools_call_validation_failure_does_not_reach_daemon() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"browser_rule_add","arguments":{}}}"#,
    );
    let result = result_of(&outcome);
    assert_eq!(result["isError"], true);
    assert_eq!(result["_meta"]["browser-bridge/errorCode"], "E_ARG_MISSING");
    assert_eq!(
        result["_meta"]["browser-bridge/validation"][0]["path"],
        "rule"
    );
    assert_eq!(
        result["content"][0]["text"],
        "E_ARG_MISSING rule: 缺少必填参数"
    );
    assert!(transport.calls().is_empty());
}

#[test]
fn tools_call_success_passes_method_and_arguments_through() {
    let payload = json!({"service": "browser-bridge", "ruleId": 7});
    let transport = MockTransport::ok(payload.clone());
    let srv = server(&transport);
    let arguments = json!({"rule": {"match": "*"}, "session": "s1"});
    let request = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {"name": "browser_rule_add", "arguments": arguments}
    })
    .to_string();
    let outcome = srv.handle_line(&request);
    let result = result_of(&outcome);
    assert_eq!(result["isError"], false);
    let calls = transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "debug.rule_add");
    assert_eq!(calls[0].1, arguments);
    assert_eq!(calls[0].2, 120_000);
    let text = result["content"][0]["text"].as_str().expect("text");
    assert_eq!(serde_json::from_str::<Value>(text).expect("JSON"), payload);
    assert_eq!(result["_meta"]["browser-bridge/tier"], "mutate");
    assert_eq!(result["_meta"]["browser-bridge/timeoutMs"], 120_000);
    assert!(result["_meta"]["browser-bridge/elapsedMs"].is_u64());
}

#[test]
fn tools_call_daemon_unavailable_maps_to_e_daemon() {
    let transport = MockTransport::err(
        "E_DAEMON",
        "daemon 未运行（C:/tmp/bb-home/daemon.json 不存在）；先运行 bridge status",
    );
    let srv = server(&transport);
    let outcome = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"browser_observe","arguments":{}}}"#,
    );
    let result = result_of(&outcome);
    assert_eq!(result["isError"], true);
    assert_eq!(result["_meta"]["browser-bridge/errorCode"], "E_DAEMON");
    assert_eq!(
        result["_meta"]["browser-bridge/error"]["category"],
        "transport"
    );
    assert_eq!(result["_meta"]["browser-bridge/error"]["terminal"], true);
    let text = result["content"][0]["text"].as_str().expect("text");
    assert!(text.starts_with("E_DAEMON: daemon 未运行"), "{text}");
    assert!(text.contains("下一步（after-action）"), "{text}");
}

#[test]
fn tools_call_local_tool_is_rejected_explicitly() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let outcome = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"browser_trace_summary","arguments":{"file":"trace.json"}}}"#,
    );
    let result = result_of(&outcome);
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["_meta"]["browser-bridge/errorCode"],
        "E_UNSUPPORTED_CAPABILITY"
    );
    assert!(transport.calls().is_empty());
}

#[test]
fn destructive_tool_is_gated_when_approval_enforced() {
    let transport = MockTransport::ok(json!({"stopped": true}));
    let srv = server_with(&transport, true);
    let blocked = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"browser_session_stop","arguments":{}}}"#,
    );
    let result = result_of(&blocked);
    assert_eq!(result["isError"], true);
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .starts_with("E_HUMAN_GATE: "));
    assert!(transport.calls().is_empty());

    let confirmed = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"browser_session_stop","arguments":{},"_meta":{"browser-bridge/approval":"confirmed"}}}"#,
    );
    let result = result_of(&confirmed);
    assert_eq!(result["isError"], false);
    assert_eq!(transport.calls()[0].0, "session.stop");
}

#[test]
fn approval_always_tool_is_gated_without_env() {
    let transport = MockTransport::ok(json!({"ok": true}));
    let srv = server(&transport);
    let outcome = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"browser_update","arguments":{"action":"check"}}}"#,
    );
    let result = result_of(&outcome);
    assert_eq!(result["isError"], true);
    assert_eq!(result["_meta"]["browser-bridge/approval"]["required"], true);
    assert!(transport.calls().is_empty());
}

#[test]
fn cancel_notification_stops_call_and_forwards_to_daemon() {
    let transport = MockTransport::ok(json!({
        "inflight": [
            {"id": "cmd-1", "method": "observe", "startedAt": 10},
            {"id": "cmd-2", "method": "click", "startedAt": 20}
        ]
    }));
    let srv = server(&transport);
    let call = std::sync::Arc::new(crate::inflight::InFlightCall::new(
        "browser_observe",
        &["observe".to_string()],
        Some(json!("tok")),
        true,
        "observe",
    ));
    srv.in_flight
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(crate::inflight::request_key(&json!(9002)), call.clone());

    let notifications = srv.cancel_request(&json!({"requestId": 9002, "reason": "用户取消"}));
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["method"], "notifications/progress");
    assert_eq!(notifications[0]["params"]["progressToken"], "tok");
    let message = notifications[0]["params"]["message"].as_str().unwrap();
    assert!(message.contains("已取消"), "{message}");
    assert!(message.contains("用户取消"), "{message}");
    assert_eq!(
        notifications[0]["params"]["_meta"]["browser-bridge/progress"]["phase"],
        "final"
    );
    assert!(call.cancelled());
    assert!(!call.finish(), "已取消的调用不能再回响应");

    let calls = transport.calls();
    let methods: Vec<&str> = calls.iter().map(|(method, _, _)| method.as_str()).collect();
    assert_eq!(methods, vec!["inflight.list", "command.cancel"]);
    assert_eq!(calls[0].1, json!({}));
    assert_eq!(
        calls[1].1,
        json!({"id": "cmd-1"}),
        "只取消匹配方法的在途命令"
    );
    // 幂等：重复取消不重复转发、不重复发通知。
    assert!(srv
        .cancel_request(&json!({"requestId": 9002, "reason": "again"}))
        .is_empty());
    assert_eq!(transport.calls().len(), 2);
    // 未知请求静默忽略。
    assert!(srv.cancel_request(&json!({"requestId": 123456})).is_empty());
    assert_eq!(transport.calls().len(), 2);
}

#[test]
fn cancel_after_finish_is_ignored() {
    let transport = MockTransport::ok(json!({}));
    let srv = server(&transport);
    let call = std::sync::Arc::new(crate::inflight::InFlightCall::new(
        "browser_observe",
        &["observe".to_string()],
        Some(json!("tok")),
        true,
        "observe",
    ));
    srv.in_flight
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(crate::inflight::request_key(&json!(7)), call.clone());
    assert!(call.finish(), "先完成的调用可以回响应");
    assert!(srv.cancel_request(&json!({"requestId": 7})).is_empty());
    assert!(transport.calls().is_empty(), "已完成的调用不转发取消");
}

#[test]
fn tools_call_establishes_default_session_and_injects_it() {
    // Node 语义：没有显式 session 时先 session.start，再把会话注入协议参数。
    let transport = MockTransport::ok(json!({"sessionId": "s-auto"}));
    let srv = server(&transport);
    let outcome = srv.handle_line(
        r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"browser_observe"}}"#,
    );
    let result = result_of(&outcome);
    assert_eq!(result["isError"], false);
    let calls = transport.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "session.start");
    assert_eq!(calls[0].1, json!({}));
    assert_eq!(calls[1].0, "observe");
    assert_eq!(calls[1].1, json!({"session": "s-auto"}));
}
