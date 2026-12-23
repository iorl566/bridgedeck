//! `serve` 单测：stdio 读循环的分帧/半包/空行/非法输入/退出语义。
//!
//! 只依赖 no-op 传输：这些用例关心的是"读一行 → 回几帧"，不关心 daemon。

use super::*;
use crate::approval::ApprovalSettings;
use crate::config::Runtime;
use crate::error::Failure;
use crate::tools::contract;
use crate::transport::RpcTransport;
use serde_json::{json, Value};
use std::io::Cursor;

/// 只回固定值的 no-op 传输。
struct NoopTransport;

impl RpcTransport for NoopTransport {
    fn call(&self, _method: &str, _params: &Value, _timeout_ms: u64) -> Result<Value, Failure> {
        Ok(json!({}))
    }
}

fn server_without_daemon() -> Server<'static> {
    Server::with_runtime(
        contract(),
        &NoopTransport,
        ApprovalSettings { enforced: false },
        Runtime::for_tests("target-test-home"),
    )
}

#[test]
fn serve_writes_only_protocol_messages() {
    let srv = server_without_daemon();
    let input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n",
        "\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
    );
    let mut output = Vec::new();
    serve(Cursor::new(input.as_bytes()), &mut output, &srv).expect("读循环应成功");
    let text = String::from_utf8(output).expect("stdout 必须是 UTF-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "只有 2 条请求应回 2 帧：{text}");
    let first: Value = serde_json::from_str(lines[0]).expect("第 1 帧是 JSON");
    let second: Value = serde_json::from_str(lines[1]).expect("第 2 帧是 JSON");
    assert_eq!(first["id"], 1);
    assert!(first["result"]["serverInfo"]["name"].is_string());
    assert_eq!(second["id"], 2);
    assert_eq!(second["result"]["tools"].as_array().unwrap().len(), 100);
    assert!(text.ends_with('\n'));
}

#[test]
fn serve_processes_final_line_without_newline() {
    let srv = server_without_daemon();
    let mut output = Vec::new();
    serve(
        Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}".as_slice()),
        &mut output,
        &srv,
    )
    .expect("读循环应成功");
    let text = String::from_utf8(output).expect("UTF-8");
    assert_eq!(text.lines().count(), 1);
    assert!(text.contains(r#""result":{}"#), "{text}");
}

#[test]
fn serve_handles_half_line_chunks() {
    // 半包：一次写入只到半个 JSON，下一次补齐；read_until 必须等换行才处理。
    let srv = server_without_daemon();
    let mut output = Vec::new();
    let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"pi";
    let rest = b"ng\"}\n";
    let mut combined = Vec::new();
    combined.extend_from_slice(input);
    combined.extend_from_slice(rest);
    serve(Cursor::new(combined), &mut output, &srv).expect("读循环应成功");
    let text = String::from_utf8(output).expect("UTF-8");
    assert_eq!(text.lines().count(), 1, "{text}");
    let message: Value = serde_json::from_str(text.trim()).expect("JSON");
    assert_eq!(message["result"], json!({}));
}

#[test]
fn serve_stops_after_shutdown() {
    let srv = server_without_daemon();
    let input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"shutdown\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
    );
    let mut output = Vec::new();
    serve(Cursor::new(input.as_bytes()), &mut output, &srv).expect("读循环应成功");
    let text = String::from_utf8(output).expect("UTF-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "shutdown 后应立即停止读循环：{text}");
    let message: Value = serde_json::from_str(lines[0]).expect("JSON");
    assert_eq!(message["id"], 1);
    assert_eq!(message["result"], json!({}));
}

#[test]
fn serve_returns_error_frame_for_invalid_json() {
    let srv = server_without_daemon();
    let mut output = Vec::new();
    serve(Cursor::new(b"not-json\n".as_slice()), &mut output, &srv).expect("读循环应成功");
    let text = String::from_utf8(output).expect("UTF-8");
    let message: Value = serde_json::from_str(text.trim()).expect("JSON");
    assert_eq!(message["error"]["code"], -32700);
    assert_eq!(message["id"], Value::Null);
}

#[test]
fn serve_tolerates_non_utf8_bytes() {
    let srv = server_without_daemon();
    let mut output = Vec::new();
    serve(Cursor::new([0xff, 0xfe, b'\n']), &mut output, &srv).expect("读循环应成功");
    let text = String::from_utf8(output).expect("UTF-8");
    let message: Value = serde_json::from_str(text.trim()).expect("JSON");
    assert_eq!(message["error"]["code"], -32700);
}
