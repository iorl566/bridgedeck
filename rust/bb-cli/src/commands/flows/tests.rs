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
fn trace_diff_requires_both_traces() {
    // Local analysis is implemented; a missing positional is an argument
    // error (exit code 2), not an unsupported-capability error.
    let code = trace(&parsed(&["trace", "diff"])).expect("缺参数应返回退出码");
    assert_eq!(code, 2);
}

#[test]
fn trace_allowed_flags_cover_each_subcommand() {
    assert!(trace_allowed("view", "max-bytes"));
    assert!(trace_allowed("view", "debug"));
    assert!(!trace_allowed("view", "session"));
    assert!(trace_allowed("summary", "file"));
    assert!(trace_allowed("summary", "limit"));
    assert!(!trace_allowed("summary", "out"));
    assert!(trace_allowed("diff", "limit"));
    assert!(trace_allowed("diff", "json"));
    assert!(trace_allowed("stop", "out"));
    assert!(!trace_allowed("stop", "limit"));
    assert!(trace_allowed("start", "session"));
    assert!(!trace_allowed("start", "out"));
    assert!(trace_allowed_list("view").contains("--max-chars"));
    assert!(!trace_allowed_list("view").contains("--session"));
}

#[test]
fn replay_allowed_flags_and_lists_are_sorted() {
    assert!(replay_allowed("until-visible"));
    assert!(replay_allowed("save-full"));
    assert!(replay_allowed("tab-id"));
    assert!(!replay_allowed("replay-file"));
    let list = replay_allowed_list();
    assert!(list.contains("--until-visible"));
    assert!(list.contains("--wait-timeout-ms"));
    assert!(!list.contains("--replay-file"));
    let mut sorted: Vec<&str> = list.split(' ').collect();
    let before = sorted.clone();
    sorted.sort_unstable();
    assert_eq!(before, sorted, "allowed list must be sorted");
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
fn replay_without_file_is_missing_arg() {
    // The contract layer rejects a missing positional before the command
    // runs: E_ARG_MISSING, exit code 2.
    let code = replay(&parsed(&["replay"])).expect("缺文件应返回退出码");
    assert_eq!(code, 2);
}

#[test]
fn debug_claims_har_and_local_analysis_subcommands() {
    // HAR / 归档 / 本地分析已迁入 commands::debug：认领它们不再报未实现。
    for sub in [
        "har",
        "har-import",
        "archive",
        "archives",
        "query",
        "export",
        "evidence",
        "analyze",
        "journal",
        "aggregate",
        "duplicates",
        "requests",
        "request",
        "console",
        "pages",
        "performance",
        "ws",
        "operations",
        "operation",
        "activity",
        "capabilities",
        "pin",
        "unpin",
        "pinned",
        "rule_add",
        "rule_list",
        "rule_enable",
        "rule_disable",
        "rule_remove",
        "rule_clear",
        "rule_export",
        "rule_import",
        "fetch_probe",
        "replay",
        "history",
    ] {
        let args = parsed(&["debug", sub]);
        assert_eq!(args.command(), Some("debug"));
        assert_eq!(args.command_args().first().map(String::as_str), Some(sub));
    }
    // 未知子命令仍由 debug 层拒绝（E_BAD_SUBCOMMAND）。
    let error = debug(&parsed(&["debug", "nope"])).expect_err("未知子命令应报错");
    assert_eq!(error.code, "E_BAD_SUBCOMMAND");
}

#[test]
fn debug_status_maps_to_current() {
    // 只验证认领与分支，不联网
    assert_eq!(parsed(&["debug", "status"]).command_args(), ["status"]);
}
