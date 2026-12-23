//! `transport` 单测：daemon `/rpc` 响应解释 + bb-client 错误 → MCP 失败的映射。

use super::*;
use serde_json::json;
use std::path::PathBuf;

#[test]
fn ok_body_returns_result() {
    let body = json!({"ok": true, "result": {"service": "browser-bridge", "pid": 7}});
    let result = interpret_rpc_body(&body).expect("ok:true 应成功");
    assert_eq!(result["pid"], 7);
}

#[test]
fn ok_body_without_result_returns_null() {
    let result = interpret_rpc_body(&json!({"ok": true})).expect("ok:true 应成功");
    assert_eq!(result, serde_json::Value::Null);
}

#[test]
fn missing_ok_is_treated_as_failure() {
    let failure = interpret_rpc_body(&json!({"result": {}})).expect_err("缺 ok 应按失败处理");
    assert_eq!(failure.code, "E_INTERNAL");
    assert_eq!(failure.message, "daemon 返回失败");
}

#[test]
fn daemon_business_error_code_is_passed_through() {
    let body = json!({"ok": false, "error": {"code": "E_SESSION_BUSY", "message": "会话忙"}});
    let failure = interpret_rpc_body(&body).expect_err("ok:false 应失败");
    assert_eq!(failure.code, "E_SESSION_BUSY");
    assert_eq!(failure.message, "会话忙");
}

#[test]
fn error_without_code_or_message_uses_defaults() {
    let failure = interpret_rpc_body(&json!({"ok": false, "error": {}})).expect_err("应失败");
    assert_eq!(failure.code, "E_INTERNAL");
    assert_eq!(failure.message, "daemon 返回失败");
    let failure = interpret_rpc_body(&json!({"ok": false})).expect_err("应失败");
    assert_eq!(failure.code, "E_INTERNAL");
}

#[test]
fn no_daemon_maps_to_node_message_and_e_daemon() {
    let error = ClientError::NoDaemon {
        path: PathBuf::from("C:/tmp/bb-home/daemon.json"),
        detail: "文件不存在".to_string(),
    };
    let failure = client_failure(error);
    assert_eq!(failure.code, "E_DAEMON");
    assert_eq!(
        failure.message,
        "daemon 未运行（C:/tmp/bb-home/daemon.json 不存在）；先运行 bridge status"
    );
}

#[test]
fn corrupted_daemon_json_also_maps_to_e_daemon() {
    // Node 的 daemonInfo() 对坏 JSON 返回 null，随后报同一条 E_DAEMON；这里沿用该行为
    // （bb-client 仍保留 E_CONFIG_INVALID 的精确诊断，但不出现在对外码里）。
    let error = ClientError::BadJson {
        path: PathBuf::from("C:/tmp/bb-home/daemon.json"),
        detail: "expected value".to_string(),
    };
    assert_eq!(client_failure(error).code, "E_DAEMON");
    let error = ClientError::ConfigInvalid {
        path: PathBuf::from("C:/tmp/bb-home/daemon.json"),
        field: "port".to_string(),
        detail: "需要 number".to_string(),
    };
    assert_eq!(client_failure(error).code, "E_DAEMON");
}

#[test]
fn capability_errors_keep_their_own_code() {
    let failure = client_failure(ClientError::TlsUnsupported {
        path: PathBuf::from("C:/tmp/bb-home/daemon.json"),
    });
    assert_eq!(failure.code, "E_UNSUPPORTED_CAPABILITY");
    assert!(failure.message.contains("tls:true"));
}

#[test]
fn lenient_daemon_json_accepts_port_and_token_only() {
    let home = std::env::temp_dir().join(format!(
        "bb-mcp-transport-lenient-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("temp home");
    std::fs::write(
        home.join("daemon.json"),
        r#"{"port":45678,"token":"abc"}"#,
    )
    .expect("write daemon.json");
    let info = read_daemon_info(&home).expect("port/token 足够");
    assert_eq!(info.port, 45678);
    assert_eq!(info.token(), "abc");
    // 缺失/坏 JSON/缺字段都按 Node 的 daemonInfo()==null 处理。
    std::fs::write(home.join("daemon.json"), "{not json").expect("bad json");
    assert_eq!(read_daemon_info(&home).unwrap_err().code, "E_DAEMON");
    std::fs::write(home.join("daemon.json"), r#"{"port":45678}"#).expect("no token");
    assert_eq!(read_daemon_info(&home).unwrap_err().code, "E_DAEMON");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn chunked_rpc_response_is_decoded() {
    // Node 的 http 服务端默认 chunked；MCP 必须能解析，而不是报不支持。
    let body = r#"{"ok":true,"result":{"daemon":"fake"}}"#;
    let raw = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        body.len(),
        body
    );
    let parsed = parse_rpc_response(raw.as_bytes()).expect("chunked should parse");
    assert_eq!(parsed["result"]["daemon"], "fake");
}

#[test]
fn content_length_rpc_response_is_decoded() {
    let body = r#"{"ok":true,"result":{"a":1}}"#;
    let raw = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let parsed = parse_rpc_response(raw.as_bytes()).expect("content-length");
    assert_eq!(parsed["result"]["a"], 1);
}

#[test]
fn rpc_http_errors_map_to_stable_codes() {
    let raw = b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\n\r\n{}";
    assert_eq!(parse_rpc_response(raw).unwrap_err().code, "E_AUTH");
    let raw = b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 5\r\n\r\nhello";
    assert_eq!(parse_rpc_response(raw).unwrap_err().code, "E_DAEMON");
    let raw = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nzz\r\n";
    assert_eq!(parse_rpc_response(raw).unwrap_err().code, "E_DAEMON");
}

#[test]
fn transport_daemon_lookup_does_not_spawn_anything() {
    // 不存在的状态目录 → 只报 E_DAEMON（绝不自动拉起 daemon）。
    let home = std::env::temp_dir().join(format!(
        "bb-mcp-transport-test-{}-missing",
        std::process::id()
    ));
    let transport = DaemonTransport::with_home(&home);
    assert_eq!(transport.home(), home.as_path());
    let failure = transport
        .call("status", &json!({}), 1_000)
        .expect_err("没有 daemon.json 应失败");
    assert_eq!(failure.code, "E_DAEMON");
    assert!(
        failure.message.contains("daemon 未运行"),
        "{}",
        failure.message
    );
}
