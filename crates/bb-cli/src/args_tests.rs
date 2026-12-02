//! `args` 模块单测（从 `args.rs` 拆出，保持 src 单文件 ≤400 行）。

use super::*;

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

#[test]
fn parses_status_json() {
    let args = parse(&argv(&["status", "--json"])).expect("合法参数");
    assert!(args.json);
    assert_eq!(args.command(), Some("status"));
    assert_eq!(args.command_args(), &[] as &[String]);
}

#[test]
fn parses_read_flags() {
    let args = parse(&argv(&[
        "read",
        "@e1",
        "--max-nodes",
        "5",
        "--max-bytes=2048",
        "--expect-revision",
        "3",
        "--json",
    ]))
    .expect("合法参数");
    assert_eq!(args.command(), Some("read"));
    assert_eq!(args.command_args(), &["@e1".to_string()]);
    assert_eq!(args.flags.text("max-nodes"), Some("5"));
    assert_eq!(args.flags.text("max-bytes"), Some("2048"));
    assert_eq!(args.flags.text("expect-revision"), Some("3"));
}

#[test]
fn parses_click_flags_and_switches() {
    let args = parse(&argv(&[
        "click",
        "--button",
        "right",
        "--click-count",
        "2",
        "--modifiers",
        "ctrl+shift",
        "--force",
        "--json",
    ]))
    .expect("合法参数");
    assert_eq!(args.flags.text("button"), Some("right"));
    assert_eq!(args.flags.text("click-count"), Some("2"));
    assert_eq!(args.flags.text("modifiers"), Some("ctrl+shift"));
    assert!(args.flags.enabled("force"));
    assert!(args.json);
}

#[test]
fn switch_false_form_disables_flag() {
    let args = parse(&argv(&["read", "--all=false"])).expect("合法参数");
    assert!(args.flags.is_set("all"));
    assert!(!args.flags.enabled("all"));
}

#[test]
fn double_dash_stops_flag_parsing() {
    let args = parse(&argv(&["read", "--", "--json", "@e1"])).expect("合法参数");
    assert!(!args.json);
    assert_eq!(
        args.command_args(),
        &["--json".to_string(), "@e1".to_string()]
    );
}

#[test]
fn missing_value_is_usage_error() {
    let error = parse(&argv(&["read", "--ref"])).expect_err("缺值应报错");
    assert_eq!(error.code, E_ARG_USAGE);
    assert_eq!(error.message, "选项 --ref 需要一个值");
}

#[test]
fn unknown_flag_is_usage_error() {
    let error = parse(&argv(&["status", "--nope=1"])).expect_err("未知选项应报错");
    assert_eq!(error.code, E_ARG_USAGE);
    assert_eq!(error.message, "未知选项：--nope");
}

#[test]
fn short_unknown_option_is_usage_error() {
    let error = parse(&argv(&["read", "-x"])).expect_err("未知短选项应报错");
    assert_eq!(error.message, "未知选项：-x");
}

#[test]
fn timeout_is_parsed_lazily() {
    let args = parse(&argv(&["read", "--timeout", "5x"])).expect("语法合法");
    let error = args.timeout_ms().expect_err("格式非法应报错");
    assert!(error.message.contains("时间格式应为"), "{}", error.message);
    let args = parse(&argv(&["read", "--timeout", "2s"])).expect("合法参数");
    assert_eq!(args.timeout_ms().expect("合法时长"), 2_000);
    let args = parse(&argv(&["read"])).expect("合法参数");
    assert_eq!(args.timeout_ms().expect("默认时长"), DEFAULT_TIMEOUT_MS);
}

#[test]
fn int_flag_enforces_integer_and_min() {
    let args = parse(&argv(&["read", "--max-nodes", "-3"])).expect("语法合法");
    let error = int_flag(&args.flags, "max-nodes", 1).expect_err("负数应报错");
    assert_eq!(error.message, "--max-nodes 必须 >= 1");
    let args = parse(&argv(&["read", "--max-nodes", "x"])).expect("语法合法");
    let error = int_flag(&args.flags, "max-nodes", 1).expect_err("非整数应报错");
    assert_eq!(error.message, "--max-nodes 需要整数，收到 \"x\"");
    let args = parse(&argv(&["read", "--max-nodes", "7"])).expect("语法合法");
    assert_eq!(
        int_flag(&args.flags, "max-nodes", 1).expect("合法整数"),
        Some(7)
    );
}

#[test]
fn expect_revision_uses_js_number_semantics() {
    let args = parse(&argv(&["read", "--expect-revision", "2.0"])).expect("语法合法");
    assert_eq!(
        expect_revision(&args.flags, "需要 ≥0 的整数").expect("2.0 是整数"),
        Some(2)
    );
    let args = parse(&argv(&["read", "--expect-revision", "-1"])).expect("语法合法");
    let error = expect_revision(&args.flags, "需要 ≥0 的整数").expect_err("负数应报错");
    assert_eq!(error.message, "需要 ≥0 的整数");
    let args = parse(&argv(&["read", "--expect-revision", "1.5"])).expect("语法合法");
    assert!(expect_revision(&args.flags, "m").is_err());
}

#[test]
fn unsupported_flags_are_rejected_with_capability_code() {
    let args = parse(&argv(&[
        "click",
        "@e1",
        "--capture",
        "shot-1",
        "--image-x",
        "3",
    ]))
    .expect("语法合法");
    let error = reject_unsupported(&args.flags, &["capture", "image-x", "image-y"])
        .expect_err("未实现能力应拒绝");
    assert_eq!(error.code, E_UNSUPPORTED_CAPABILITY);
    assert!(
        error
            .message
            .contains("尚未在 Rust CLI 实现（Phase 1 进行中）"),
        "{}",
        error.message
    );
    assert!(error.message.contains("--capture"), "{}", error.message);
}
