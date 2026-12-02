//! `result` 单测：未知工具、成功/校验失败/daemon 失败三种包装的形状与文本。

use super::*;
use crate::args::ArgError;
use crate::tools::{contract, Tool};
use serde_json::json;

fn tool(name: &str) -> &'static Tool {
    contract().tool(name).expect("冻结契约里应有该工具")
}

#[test]
fn unknown_tool_text_is_byte_identical() {
    let result = unknown_tool("no_such_tool_xyz");
    assert_eq!(result["isError"], true);
    assert_eq!(result["content"][0]["type"], "text");
    assert_eq!(result["content"][0]["text"], "未知工具：no_such_tool_xyz");
    assert!(result.get("_meta").is_none(), "未知工具不带 _meta");
}

#[test]
fn success_wraps_payload_as_pretty_json() {
    let payload = json!({"b": 1, "a": [1, 2, 3]});
    let result = super::success(tool("browser_brief"), &payload, 12);
    assert_eq!(result["isError"], false);
    assert_eq!(result["content"][0]["type"], "text");
    let text = result["content"][0]["text"].as_str().expect("text 字段");
    // 与 `JSON.stringify(payload, null, 2)` 同形状（serde_json 键序为字典序）。
    let expected = serde_json::to_string_pretty(&payload).expect("pretty");
    assert_eq!(text, expected);
    assert!(text.contains("\n  \"a\""), "{text}");
    let parsed: serde_json::Value = serde_json::from_str(text).expect("text 应是 JSON");
    assert_eq!(parsed, payload);
    assert_eq!(result["_meta"]["browser-bridge/tier"], "read");
    assert_eq!(result["_meta"]["browser-bridge/timeoutMs"], 60_000);
    assert_eq!(result["_meta"]["browser-bridge/elapsedMs"], 12);
}

#[test]
fn success_preserves_null_payload() {
    let result = super::success(tool("browser_brief"), &serde_json::Value::Null, 1);
    assert_eq!(result["content"][0]["text"], "null");
}

#[test]
fn validation_failure_reports_errors_and_first_code() {
    let errors = vec![
        ArgError {
            code: "E_ARG_MISSING",
            path: "rule".to_string(),
            message: "缺少必填参数".to_string(),
        },
        ArgError {
            code: "E_ARG_UNEXPECTED",
            path: "nope".to_string(),
            message: "schema 未声明该参数".to_string(),
        },
    ];
    let result = super::validation_failure(tool("browser_rule_add"), &errors);
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["content"][0]["text"],
        "E_ARG_MISSING rule: 缺少必填参数\nE_ARG_UNEXPECTED nope: schema 未声明该参数"
    );
    assert_eq!(result["_meta"]["browser-bridge/errorCode"], "E_ARG_MISSING");
    assert_eq!(result["_meta"]["browser-bridge/tier"], "mutate");
    assert_eq!(
        result["_meta"]["browser-bridge/validation"][0]["code"],
        "E_ARG_MISSING"
    );
    assert_eq!(
        result["_meta"]["browser-bridge/validation"][1]["path"],
        "nope"
    );
}

#[test]
fn daemon_failure_reports_code_and_record() {
    let failure = Failure::new("E_DAEMON", "daemon 未运行（x）；先运行 bridge status");
    let result = super::failure(&failure, tool("browser_brief"), 5);
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().expect("text");
    assert!(text.starts_with("E_DAEMON: daemon 未运行"), "{text}");
    assert!(text.contains("下一步（after-action）：daemon 不可用：先启动 daemon"));
    assert_eq!(result["_meta"]["browser-bridge/errorCode"], "E_DAEMON");
    assert_eq!(result["_meta"]["browser-bridge/elapsedMs"], 5);
    assert_eq!(
        result["_meta"]["browser-bridge/error"]["category"],
        "transport"
    );
    assert_eq!(result["_meta"]["browser-bridge/error"]["terminal"], true);
    assert_eq!(
        result["_meta"]["browser-bridge/error"]["tool"],
        "browser_brief"
    );
}

#[test]
fn failures_never_hide_the_error_code() {
    let result = super::failure(&Failure::new("", "boom"), tool("browser_status"), 0);
    assert_eq!(result["_meta"]["browser-bridge/errorCode"], "E_INTERNAL");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("E_INTERNAL: boom"), "{text}");
}
