//! `session` 组单测：子命令分派与错误码（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_session_family() {
    for name in [
        "session",
        "tab",
        "window",
        "open",
        "close",
        "sync",
        "browsers",
        "cancel",
        "pair",
        "cooperate",
        "agent",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn session_without_sub_is_bad_subcommand() {
    let error = session(&parsed(&["session"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
    assert!(error.message.contains("start|prepare"));
}

#[test]
fn unknown_session_sub_is_bad_subcommand() {
    let error = session(&parsed(&["session", "bogus"])).expect_err("未知子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
    assert!(error.message.contains("bogus"));
}

#[test]
fn tab_without_sub_is_bad_subcommand() {
    let error = tab(&parsed(&["tab"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
}

#[test]
fn window_without_sub_is_arg_usage() {
    let error = window(&parsed(&["window"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_ARG_USAGE");
}

#[test]
fn session_request_requires_request_id() {
    let error = session(&parsed(&["session", "prepare"])).expect_err("缺 request-id 应报错");
    assert!(error.message.contains("--request-id"));
}

#[test]
fn cancel_requires_command_id() {
    let error = cancel(&parsed(&["cancel"])).expect_err("缺 commandId 应报错");
    assert!(error.message.contains("<commandId>"));
}

#[test]
fn classifies_transient_sync_errors() {
    let settling = serde_json::json!({
        "ok": false,
        "error": {"code": "E_CONTROL_DENIED", "data": {"reason": "cooperation_sync_required"}},
    });
    assert!(transient_sync_error(&settling));
    let doc_changed = serde_json::json!({
        "ok": false,
        "error": {"code": "E_STALE_REF", "message": "Document changed during observation"},
    });
    assert!(transient_sync_error(&doc_changed));
    let hard = serde_json::json!({
        "ok": false,
        "error": {"code": "E_NO_SESSION", "message": "no session"},
    });
    assert!(!transient_sync_error(&hard));
}
