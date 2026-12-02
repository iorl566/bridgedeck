//! `wait` 组单测（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_wait_commands() {
    for name in ["wait-ms", "wait-for-navigation", "wait-for-element"] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn default_placeholder_is_skipped() {
    let args = parsed(&["wait-ms", "default", "150"]);
    assert_eq!(positionals(&args), ["150"]);
}

#[test]
fn wait_ms_requires_integer() {
    let error = wait_ms(&parsed(&["wait-ms", "abc"])).expect_err("非整数应报错");
    assert!(error.message.contains("需要整数"));
}

#[test]
fn wait_ms_requires_argument() {
    let error = wait_ms(&parsed(&["wait-ms"])).expect_err("缺参数应报错");
    assert!(error.message.contains("<ms>"));
}
