//! `error` 单测：分类规则、恢复建议、不可重试/终端清单、重试计划、错误信封。
//!
//! 期望值取自 Node 侧实测（`node -e` 调 `mcp/error-map.mjs` 的 classifyErrorCode/
//! errorEnvelope），保证两侧逐字段一致。

use super::*;
use serde_json::json;

#[test]
fn daemon_error_is_transport_and_terminal() {
    let classification = classify("E_DAEMON");
    assert_eq!(classification.category, category::TRANSPORT);
    assert_eq!(classification.retry, "after-action");
    assert_eq!(classification.hint, "daemon 不可用：先启动 daemon");
    assert!(classification.terminal);
    assert!(classification.non_retryable);
    assert_eq!(classification.json_rpc_code, -32603);
    assert!(classification.known_family);
}

#[test]
fn daemon_timeout_is_timeout_category_but_not_non_retryable() {
    let classification = classify("E_DAEMON_TIMEOUT");
    assert_eq!(classification.category, category::TIMEOUT);
    assert_eq!(classification.retry, "no");
    assert_eq!(classification.hint, "");
    assert!(!classification.terminal);
    assert!(!classification.non_retryable);
}

#[test]
fn session_busy_is_retryable_transient() {
    let classification = classify("E_SESSION_BUSY");
    assert_eq!(classification.category, category::SESSION);
    assert_eq!(classification.retry, "transient");
    assert_eq!(classification.hint, "同一会话有进行中的操作，稍等再用");
    assert_eq!(classification.json_rpc_code, -32603);
}

#[test]
fn not_found_maps_to_resource_jsonrpc_code() {
    let classification = classify("E_NOT_FOUND");
    assert_eq!(classification.category, category::RESOURCE);
    assert_eq!(classification.json_rpc_code, -32002);
    assert_eq!(classification.retry, "after-action");
}

#[test]
fn arg_errors_map_to_invalid_params() {
    for code in ["E_BAD_SUBCOMMAND", "E_TOKEN_BAD_ARG", "E_UNKNOWN_FLAG"] {
        assert_eq!(classify(code).category, category::VALIDATION, "{code}");
    }
    // 只有登记在 PROTOCOL_TO_JSONRPC 里的码才映射成 -32602（其余按 Node 落 -32603）。
    for code in [
        "E_ARG_MISSING",
        "E_ARG_TYPE",
        "E_ARG_ENUM",
        "E_ARG_UNEXPECTED",
    ] {
        let classification = classify(code);
        assert_eq!(classification.category, category::VALIDATION, "{code}");
        assert_eq!(classification.json_rpc_code, -32602, "{code}");
    }
    assert_eq!(classify("E_BAD_SUBCOMMAND").json_rpc_code, -32603);
    assert!(classify("E_ARG_MISSING").non_retryable);
    // 与 Node 实测一致：E_BAD_ARG 不在 ^E_(ARG|…) 规则里（正则从 "E_" 之后开始匹配），
    // 因此分类为 unknown（但 JSON-RPC code 仍是 -32602，见 PROTOCOL_TO_JSONRPC）。
    assert_eq!(classify("E_BAD_ARG").category, category::UNKNOWN);
    assert_eq!(classify("E_BAD_ARG").json_rpc_code, -32602);
}

#[test]
fn approval_and_capability_categories() {
    assert_eq!(classify("E_HUMAN_GATE").category, category::APPROVAL);
    let capability = classify("E_UNSUPPORTED_CAPABILITY");
    assert_eq!(capability.category, category::PROTOCOL);
    assert_eq!(capability.json_rpc_code, -32601);
    assert_eq!(capability.hint, "当前版本不支持，换能力");
}

#[test]
fn fallback_categories() {
    assert_eq!(classify("E_INTERNAL").category, category::INTERNAL);
    assert_eq!(classify("").category, category::INTERNAL);
    let unknown = classify("E_AUTH");
    assert_eq!(unknown.category, category::UNKNOWN);
    assert!(!unknown.known_family);
    assert_eq!(unknown.retry, "no");
}

#[test]
fn retry_plan_matches_node() {
    let busy = retry_plan("E_SESSION_BUSY");
    assert!(busy.retryable);
    assert_eq!(busy.reason, "retryable-transient");
    assert_eq!(busy.delay_ms, 237);
    assert_eq!(busy.attempt, 1);
    assert_eq!(busy.max_attempts, 3);

    let daemon = retry_plan("E_DAEMON");
    assert!(!daemon.retryable);
    assert_eq!(daemon.reason, "non-retryable-code");
    assert!(daemon.needs_action, "E_DAEMON 的 recovery 是 after-action");
    assert_eq!(daemon.delay_ms, 0);

    let not_found = retry_plan("E_NOT_FOUND");
    assert!(!not_found.retryable);
    assert_eq!(not_found.reason, "needs-action");

    let timeout = retry_plan("E_DAEMON_TIMEOUT");
    assert_eq!(timeout.reason, "recovery-mode-no");
}

#[test]
fn retry_delay_uses_deterministic_jitter() {
    assert_eq!(retry_delay_ms(0, "E_SESSION_BUSY"), 237);
    assert_eq!(retry_delay_ms(0, "E_DAEMON"), 247);
    assert_eq!(retry_delay_ms(1, "E_SESSION_BUSY"), 475);
    assert_eq!(
        retry_delay_ms(0, "E_SESSION_BUSY"),
        retry_delay_ms(0, "E_SESSION_BUSY"),
        "抖动必须确定性（同输入同输出）"
    );
}

#[test]
fn envelope_text_and_record_match_node() {
    let failure = Failure::new("E_DAEMON", "无法连接");
    let envelope = envelope(&failure, "browser_observe", &json!("read"), 7);
    assert_eq!(
        envelope.text,
        "E_DAEMON: 无法连接\n下一步（after-action）：daemon 不可用：先启动 daemon"
    );
    assert_eq!(envelope.record["code"], "E_DAEMON");
    assert_eq!(envelope.record["category"], "transport");
    assert_eq!(envelope.record["retry"], "after-action");
    assert_eq!(envelope.record["hint"], "daemon 不可用：先启动 daemon");
    assert_eq!(envelope.record["terminal"], true);
    assert_eq!(envelope.record["nonRetryable"], true);
    assert_eq!(envelope.record["jsonRpcCode"], -32603);
    assert_eq!(envelope.record["tool"], "browser_observe");
    assert_eq!(envelope.record["tier"], "read");
    assert_eq!(envelope.record["elapsedMs"], 7);
    assert_eq!(envelope.record["attempt"], 1);
    assert_eq!(envelope.record["retryable"], false);
    assert_eq!(envelope.record["retryDelayMs"], 0);
    assert_eq!(envelope.record["retryReason"], "non-retryable-code");
}

#[test]
fn envelope_without_hint_has_no_next_step_line() {
    let envelope = envelope(
        &Failure::new("E_INTERNAL", "boom"),
        "browser_observe",
        &json!("read"),
        0,
    );
    assert_eq!(envelope.text, "E_INTERNAL: boom");
    assert!(!envelope.text.contains("下一步"));
}

#[test]
fn empty_code_falls_back_to_internal() {
    let failure = Failure::new("", "boom");
    assert_eq!(failure.normalized_code(), E_INTERNAL);
    let envelope = envelope(&failure, "browser_observe", &json!("read"), 0);
    assert!(envelope.text.starts_with("E_INTERNAL: boom"));
}

#[test]
fn error_map_snapshot_matches_node_shape() {
    let snapshot = error_map_snapshot();
    assert_eq!(snapshot["categories"].as_array().unwrap().len(), 11);
    assert_eq!(snapshot["categories"][0], "validation");
    assert_eq!(snapshot["categories"][10], "unknown");
    assert_eq!(snapshot["rules"], 10);
    assert_eq!(snapshot["retryPolicy"]["maxAttempts"], 3);
    assert_eq!(snapshot["retryPolicy"]["baseDelayMs"], 250);
    assert_eq!(snapshot["retryPolicy"]["maxDelayMs"], 4000);
    assert_eq!(snapshot["retryPolicy"]["jitter"], true);
    assert_eq!(snapshot["nonRetryable"].as_array().unwrap().len(), 17);
    assert_eq!(snapshot["terminal"].as_array().unwrap().len(), 5);
    assert_eq!(snapshot["metaKey"], "browser-bridge/error");
    assert_eq!(snapshot["recoverySource"], "lib/error-codes.mjs");
}

#[test]
fn frozen_error_catalog_is_consistent() {
    assert_eq!(PROTOCOL_TO_JSONRPC.len(), 18);
    assert!(NON_RETRYABLE_CODES.contains(&"E_DAEMON"));
    assert!(TERMINAL_CODES.contains(&"E_NO_SESSION"));
    for code in TERMINAL_CODES {
        assert!(
            NON_RETRYABLE_CODES.contains(&code),
            "终端错误 {code} 必须在不可重试清单里"
        );
    }
}
