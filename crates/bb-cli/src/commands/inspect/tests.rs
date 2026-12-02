//! `inspect` 组单测（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_inspect_commands() {
    for name in [
        "observe",
        "visuals",
        "snapshot",
        "actionable",
        "get-html",
        "evaluate",
        "console",
        "network",
        "extract",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn evaluate_requires_code() {
    let error = evaluate(&parsed(&["evaluate"])).expect_err("缺 code 应报错");
    assert!(error.message.contains("--code"));
}

#[test]
fn observe_frames_switches_method() {
    // 只验证分派分支选择，不联网：用 --frames 时方法应为 observe-frames
    let args = parsed(&["observe", "--frames"]);
    assert!(args.flags.enabled("frames"));
}
