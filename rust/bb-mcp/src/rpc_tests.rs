//! `rpc` 单测：分帧解码（空行/半包/非法 JSON/批量数组）、信封校验、应答形状、版本协商。

use super::*;
use serde_json::json;

fn line(value: serde_json::Value) -> String {
    value.to_string()
}

#[test]
fn blank_lines_are_ignored() {
    assert_eq!(decode_line(""), Decoded::Empty);
    assert_eq!(decode_line("   "), Decoded::Empty);
    assert_eq!(decode_line("\r\n"), Decoded::Empty);
    assert_eq!(decode_line("\t \r\n"), Decoded::Empty);
}

#[test]
fn valid_request_decodes() {
    let text = line(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    match decode_line(&text) {
        Decoded::Request(request) => {
            assert_eq!(request.id, json!(1));
            assert_eq!(request.method, "ping");
            assert_eq!(request.params, json!({}));
        }
        other => panic!("应为请求：{other:?}"),
    }
}

#[test]
fn string_and_null_ids_are_preserved() {
    match decode_line(&line(json!({"id": "abc", "method": "ping"}))) {
        Decoded::Request(request) => assert_eq!(request.id, json!("abc")),
        other => panic!("应为请求：{other:?}"),
    }
    match decode_line(&line(json!({"id": null, "method": "ping"}))) {
        Decoded::Request(request) => assert_eq!(request.id, serde_json::Value::Null),
        other => panic!("id:null 应被视为请求：{other:?}"),
    }
}

#[test]
fn request_without_params_gets_empty_object() {
    match decode_line(&line(json!({"id": 2, "method": "tools/list"}))) {
        Decoded::Request(request) => assert_eq!(request.params, json!({})),
        other => panic!("应为请求：{other:?}"),
    }
}

#[test]
fn invalid_json_is_parse_error() {
    match decode_line("{not json") {
        Decoded::Invalid {
            id,
            rpc_code,
            message,
        } => {
            assert_eq!(id, serde_json::Value::Null);
            assert_eq!(rpc_code, code::PARSE_ERROR);
            assert!(message.starts_with("Parse error:"), "{message}");
        }
        other => panic!("应为解析错误：{other:?}"),
    }
}

#[test]
fn batch_array_is_rejected() {
    match decode_line("[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]") {
        Decoded::Invalid {
            rpc_code, message, ..
        } => {
            assert_eq!(rpc_code, code::INVALID_REQUEST);
            assert!(message.contains("batch"), "{message}");
        }
        other => panic!("批量数组应被拒绝：{other:?}"),
    }
}

#[test]
fn non_object_message_is_rejected() {
    for text in ["42", "\"hello\"", "true", "null"] {
        match decode_line(text) {
            Decoded::Invalid { rpc_code, .. } => assert_eq!(rpc_code, code::INVALID_REQUEST),
            other => panic!("{text} 应被拒绝：{other:?}"),
        }
    }
}

#[test]
fn object_id_is_rejected() {
    match decode_line(&line(json!({"id": {"a": 1}, "method": "ping"}))) {
        Decoded::Invalid { id, rpc_code, .. } => {
            assert_eq!(id, serde_json::Value::Null);
            assert_eq!(rpc_code, code::INVALID_REQUEST);
        }
        other => panic!("对象 id 应被拒绝：{other:?}"),
    }
}

#[test]
fn empty_string_id_is_rejected() {
    match decode_line(&line(json!({"id": "", "method": "ping"}))) {
        Decoded::Invalid { rpc_code, .. } => assert_eq!(rpc_code, code::INVALID_REQUEST),
        other => panic!("空字符串 id 应被拒绝：{other:?}"),
    }
}

#[test]
fn too_long_id_is_rejected() {
    let id = "x".repeat(MAX_ID_LENGTH + 1);
    match decode_line(&line(json!({"id": id, "method": "ping"}))) {
        Decoded::Invalid { rpc_code, .. } => assert_eq!(rpc_code, code::INVALID_REQUEST),
        other => panic!("超长 id 应被拒绝：{other:?}"),
    }
}

#[test]
fn missing_method_is_rejected_with_id_echoed() {
    match decode_line(&line(json!({"jsonrpc": "2.0", "id": 7}))) {
        Decoded::Invalid {
            id,
            rpc_code,
            message,
        } => {
            assert_eq!(id, json!(7));
            assert_eq!(rpc_code, code::INVALID_REQUEST);
            assert!(message.contains("method"), "{message}");
        }
        other => panic!("缺少 method 应被拒绝：{other:?}"),
    }
}

#[test]
fn wrong_jsonrpc_version_is_rejected() {
    match decode_line(&line(json!({"jsonrpc": "1.0", "id": 1, "method": "ping"}))) {
        Decoded::Invalid { rpc_code, .. } => assert_eq!(rpc_code, code::INVALID_REQUEST),
        other => panic!("jsonrpc 1.0 应被拒绝：{other:?}"),
    }
}

#[test]
fn non_object_params_is_invalid_params() {
    match decode_line(&line(
        json!({"id": 1, "method": "tools/list", "params": [1]}),
    )) {
        Decoded::Invalid { rpc_code, .. } => assert_eq!(rpc_code, code::INVALID_PARAMS),
        other => panic!("数组 params 应报 -32602：{other:?}"),
    }
}

#[test]
fn response_message_is_ignored() {
    assert_eq!(
        decode_line(&line(json!({"jsonrpc": "2.0", "id": 1, "result": {}}))),
        Decoded::Ignore
    );
    assert_eq!(
        decode_line(&line(
            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "x"}})
        )),
        Decoded::Ignore
    );
}

#[test]
fn notification_without_id_is_silent() {
    match decode_line(&line(json!({"jsonrpc": "2.0", "method": "tools/call"}))) {
        Decoded::Notification { method, .. } => assert_eq!(method, "tools/call"),
        other => panic!("无 id 应为通知：{other:?}"),
    }
}

#[test]
fn notification_method_with_id_stays_silent() {
    // 与 Node 一致：notifications/initialized 即使带 id 也按通知处理（不回帧）。
    match decode_line(&line(
        json!({"jsonrpc": "2.0", "id": 9, "method": "notifications/initialized"}),
    )) {
        Decoded::Notification { method, .. } => assert_eq!(method, "notifications/initialized"),
        other => panic!("应为通知：{other:?}"),
    }
}

#[test]
fn oversized_line_is_invalid_request() {
    let big = format!("\"{}\"", "a".repeat(MAX_LINE_BYTES + 1));
    match decode_line(&big) {
        Decoded::Invalid { rpc_code, .. } => assert_eq!(rpc_code, code::INVALID_REQUEST),
        other => panic!("超长行应被拒绝：{other:?}"),
    }
}

#[test]
fn responses_have_expected_shape() {
    let ok = result_message(&json!(3), json!({"ok": true}));
    assert_eq!(ok["jsonrpc"], "2.0");
    assert_eq!(ok["id"], 3);
    assert_eq!(ok["result"]["ok"], true);
    let error = error_message(
        &serde_json::Value::Null,
        code::METHOD_NOT_FOUND,
        "Method not found: x",
    );
    assert_eq!(error["error"]["code"], -32601);
    assert_eq!(error["error"]["message"], "Method not found: x");
    assert_eq!(error["id"], serde_json::Value::Null);
}

#[test]
fn serialize_is_one_line_with_newline() {
    let text = serialize(&json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
    assert!(text.ends_with('\n'));
    assert_eq!(text.matches('\n').count(), 1);
    assert!(serde_json::from_str::<serde_json::Value>(text.trim()).is_ok());
}

#[test]
fn negotiate_accepts_supported_versions() {
    for version in SUPPORTED_PROTOCOL_VERSIONS {
        let negotiated = negotiate(Some(version));
        assert_eq!(negotiated.version, version);
        assert!(negotiated.supported);
        assert!(!negotiated.fallback);
        assert_eq!(negotiated.reason, "requested-version-supported");
    }
}

#[test]
fn negotiate_falls_back_for_unknown_version() {
    let negotiated = negotiate(Some("1999-01-01"));
    assert_eq!(negotiated.version, DEFAULT_PROTOCOL_VERSION);
    assert!(!negotiated.supported);
    assert!(negotiated.fallback);
    assert_eq!(negotiated.reason, "requested-version-unsupported");
    assert_eq!(negotiated.requested.as_deref(), Some("1999-01-01"));
}

#[test]
fn negotiate_omitted_or_blank_version() {
    for requested in [None, Some(""), Some("   ")] {
        let negotiated = negotiate(requested);
        assert_eq!(negotiated.version, DEFAULT_PROTOCOL_VERSION);
        assert!(!negotiated.supported);
        assert!(!negotiated.fallback);
        assert_eq!(negotiated.reason, "client-omitted-version");
    }
}

#[test]
fn wire_snapshot_declares_the_full_method_surface() {
    let snapshot = wire_snapshot(&negotiate(Some(DEFAULT_PROTOCOL_VERSION)));
    assert_eq!(snapshot["jsonrpc"], "2.0");
    assert_eq!(snapshot["batch"], false);
    assert_eq!(snapshot["batchErrorCode"], -32600);
    assert_eq!(snapshot["limits"]["maxLineBytes"], MAX_LINE_BYTES);
    assert_eq!(snapshot["limits"]["maxIdLength"], MAX_ID_LENGTH);
    assert_eq!(snapshot["negotiated"]["version"], DEFAULT_PROTOCOL_VERSION);
    assert_eq!(snapshot["negotiated"]["supported"], true);
    assert_eq!(snapshot["methods"].as_array().unwrap().len(), 17);
    let methods = snapshot["methods"].as_array().unwrap();
    for expected in [
        "tools/call",
        "tools/list",
        "resources/list",
        "resources/templates/list",
        "resources/read",
        "resources/subscribe",
        "resources/unsubscribe",
        "prompts/list",
        "prompts/get",
        "completion/complete",
        "notifications/cancelled",
    ] {
        assert!(
            methods.iter().any(|method| method == expected),
            "缺 {expected}"
        );
    }
    assert_eq!(
        snapshot["notificationMethods"].as_array().unwrap().len(),
        NOTIFICATION_METHODS.len()
    );
}
