//! `input_extra` 组单测（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_extra_commands() {
    for name in [
        "download",
        "upload",
        "emulate",
        "click-backend",
        "visual-click",
        "visual-drag",
        "visual-gesture",
        "request-help",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn click_backend_requires_integer() {
    let error = click_backend(&parsed(&["click-backend", "abc"])).expect_err("非整数应报错");
    assert!(error.message.contains("需要整数"));
}

#[test]
fn request_help_requires_reason() {
    let error = request_help(&parsed(&["request-help"])).expect_err("缺 reason 应报错");
    assert!(error.message.contains("--reason"));
}
