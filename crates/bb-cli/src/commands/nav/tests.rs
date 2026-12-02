//! `nav` 组单测：只测纯逻辑（命令认领、wait-until 校验、缺参文案），不联网。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_navigation_commands_only() {
    for name in [
        "navigate",
        "back",
        "forward",
        "navigate-back",
        "navigate-forward",
        "reload",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
    assert!(dispatch(&parsed(&["click", "@e1"])).is_none());
}

#[test]
fn wait_until_only_accepts_three_values() {
    assert_eq!(normalize_wait_until("load").expect("load"), "load");
    assert_eq!(
        normalize_wait_until("domcontentloaded").expect("dcl"),
        "domcontentloaded"
    );
    assert_eq!(normalize_wait_until("commit").expect("commit"), "commit");
    let error = normalize_wait_until("networkidle").expect_err("networkidle 应被拒绝");
    assert!(error.message.contains("load|domcontentloaded|commit"));
}

#[test]
fn navigate_without_url_reports_node_message() {
    let error = navigate(&parsed(&["navigate"])).expect_err("缺 url 应报参数错误");
    assert_eq!(error.message, "缺少参数 <url>");
}

#[test]
fn navigate_rejects_bad_wait_until_before_any_rpc() {
    let error = navigate(&parsed(&[
        "navigate",
        "https://example.com",
        "--wait-until",
        "networkidle",
    ]))
    .expect_err("非法 wait-until 应报参数错误");
    assert!(error.message.contains("load|domcontentloaded|commit"));
}
