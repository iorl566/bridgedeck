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
}
