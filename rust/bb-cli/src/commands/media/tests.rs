//! `media` 组单测：子命令与必填参数校验（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_media_commands() {
    for name in ["screenshot", "pdf", "longshot", "video", "record"] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn screenshot_requires_out() {
    let error = screenshot(&parsed(&["screenshot"])).expect_err("缺 --out 应报错");
    assert!(error.message.contains("--out"));
}

#[test]
fn pdf_requires_out() {
    let error = pdf(&parsed(&["pdf"])).expect_err("缺 --out 应报错");
    assert!(error.message.contains("--out"));
}

#[test]
fn longshot_requires_subcommand() {
    let error = longshot(&parsed(&["longshot"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
}

#[test]
fn video_requires_subcommand() {
    let error = video(&parsed(&["video"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
}

#[test]
fn video_local_processing_is_explicitly_unsupported() {
    let error = video(&parsed(&["video", "merge"])).expect_err("应明确拒绝");
    assert_eq!(error.code, "E_UNSUPPORTED_CAPABILITY");
}

#[test]
fn record_requires_subcommand() {
    let error = record(&parsed(&["record"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
    assert_eq!(
        error.message,
        "bridge record 需要子命令：start|stop|status|await|list|export"
    );
}

#[test]
fn record_unknown_subcommand_matches_node() {
    let error = record(&parsed(&["record", "nosuch"])).expect_err("未知子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
    assert_eq!(error.message, "bridge record 没有子命令 \"nosuch\"");
    assert_eq!(error.usage.as_deref(), Some("bridge record <子命令>"));
}

#[test]
fn record_export_flag_table_matches_spec() {
    for name in ["out", "screenshot", "session", "session-scope", "json", "dry-run", "timeout"] {
        assert!(record_export_allowed(name), "{name} should be allowed");
    }
    for name in ["limit", "file", "debug", "replay-file"] {
        assert!(!record_export_allowed(name), "{name} should be rejected");
    }
    assert_eq!(
        RECORD_EXPORT_ALLOWED_LIST,
        "--dry-run --help --json --out --port --quiet --screenshot --session --session-scope --timeout --verbose"
    );
}

#[test]
fn record_await_text_matches_node_branches() {
    let body = serde_json::json!({"ok": true, "result": {"timedOut": true, "waitedMs": 30000}});
    assert_eq!(
        record_await_text(&body),
        "仍在录制：已等待 30000ms，录制尚未结束（可延长 --timeout 再等）"
    );
    let body = serde_json::json!({"ok": true, "result": {"found": false, "recording": {"id": "r1"}, "waitedMs": 12}});
    assert_eq!(record_await_text(&body), "没有找到该录制：r1");
    let body = serde_json::json!({"ok": true, "result": {"active": false, "waitedMs": 250, "recording": {"id": "r1", "events": 7}}});
    assert_eq!(record_await_text(&body), "录制已结束：r1（7 条事件，等待 250ms）");
    let body = serde_json::json!({"ok": true, "result": {}});
    assert_eq!(record_await_text(&body), "(没有进行中的记录)");
}
