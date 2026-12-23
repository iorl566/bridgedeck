//! `flows` 组单测：子命令与必填参数校验（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_flow_commands() {
    for name in [
        "plan",
        "step",
        "view",
        "trace",
        "dialog",
        "operation",
        "refs",
        "replay",
        "recipe",
        "debug",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn trace_requires_subcommand() {
    let error = trace(&parsed(&["trace"])).expect_err("缺子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
}

#[test]
fn trace_diff_is_explicitly_unsupported() {
    let error = trace(&parsed(&["trace", "diff"])).expect_err("应明确拒绝");
    assert_eq!(error.code, "E_UNSUPPORTED_CAPABILITY");
}

#[test]
fn dialog_requires_subcommand() {
    let error = dialog(&parsed(&["dialog"])).expect_err("缺子命令应报错");
    assert!(error.message.contains("arm|disarm"));
}

#[test]
fn operation_requires_id() {
    let error = operation(&parsed(&["operation", "await"])).expect_err("缺 id 应报错");
    assert!(error.message.contains("operation await"));
}

#[test]
fn refs_requires_stable_ref() {
    let error = refs(&parsed(&["refs"])).expect_err("缺 stableRef 应报错");
    assert!(error.message.contains("stableRef"));
}

#[test]
fn replay_without_file_is_bad_arg() {
    // Node：code 是 E_ARG_USAGE，message 是 "E_BAD_ARG"
    let error = replay(&parsed(&["replay"])).expect_err("缺文件应报 E_BAD_ARG");
    assert_eq!(error.code, "E_ARG_USAGE");
    assert_eq!(error.message, "E_BAD_ARG");
}

#[test]
fn debug_local_har_subcommands_are_explicitly_unsupported() {
    // 分析类子命令已改为 RPC 直出；本地 HAR/归档处理仍明确拒绝
    let error = debug(&parsed(&["debug", "har"])).expect_err("应明确拒绝");
    assert_eq!(error.code, "E_UNSUPPORTED_CAPABILITY");
}

#[test]
fn debug_status_maps_to_current() {
    // 只验证认领与分支，不联网
    assert_eq!(parsed(&["debug", "status"]).command_args(), ["status"]);
}
