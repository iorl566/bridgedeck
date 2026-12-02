//! `input` 组单测：命令认领与参数校验（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_input_commands() {
    for name in [
        "fill",
        "press",
        "select",
        "hover",
        "focus",
        "scroll-to",
        "blur",
        "wheel",
        "drag",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["navigate"])).is_none());
}

#[test]
fn fill_requires_value() {
    let error = fill(&parsed(&["fill", "@e1"])).expect_err("缺 --value 应报错");
    assert!(error.message.contains("--value"));
}

#[test]
fn select_requires_value() {
    let error = select(&parsed(&["select", "@e1"])).expect_err("缺 --value 应报错");
    assert!(error.message.contains("--value"));
}

#[test]
fn wheel_requires_a_delta() {
    let error = wheel(&parsed(&["wheel"])).expect_err("缺 delta 应报错");
    assert!(error.message.contains("--delta-y"));
}

#[test]
fn drag_rejects_unknown_button() {
    let error =
        drag(&parsed(&["drag", "@e1", "--button", "thumb"])).expect_err("非法 button 应报错");
    assert!(error.message.contains("left|middle|right"));
}

#[test]
fn press_requires_key() {
    let error = press(&parsed(&["press"])).expect_err("缺 key 应报错");
    assert!(error.message.contains("<key>"));
}
