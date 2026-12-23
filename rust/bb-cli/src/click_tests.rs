//! `click` 子命令单测（从 `click.rs` 拆出，保持 src 单文件 ≤400 行）。

use super::*;
use crate::args::{parse, E_UNSUPPORTED_CAPABILITY};

fn parse_args(items: &[&str]) -> Args {
    parse(
        &items
            .iter()
            .map(|item| (*item).to_string())
            .collect::<Vec<_>>(),
    )
    .expect("测试参数语法应合法")
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn options(items: &[&str]) -> Result<Options, ArgError> {
    Options::parse_with(&parse_args(items), &no_env)
}

#[test]
fn builds_params_with_default_trusted_and_ref_target() {
    let parsed = options(&["click", "@e3", "--session", "s1", "--tab-id", "8"]).expect("合法参数");
    assert_eq!(parsed.params["ref"], "@e3");
    assert_eq!(parsed.params["session"], "s1");
    assert_eq!(parsed.params["tabId"], 8);
    assert_eq!(parsed.params["trusted"], true);
    assert_eq!(parsed.click_count, 1);
    assert!(parsed.button.is_none());
    assert!(parsed.params.get("clickCount").is_none());
}

#[test]
fn bare_positional_is_selector() {
    let parsed = options(&["click", "#submit"]).expect("合法参数");
    assert_eq!(parsed.params["selector"], "#submit");
    assert!(parsed.params.get("ref").is_none());
}

#[test]
fn stable_ref_skips_mutual_exclusion_like_node() {
    // Node: `--stable-ref` 存在时直接用它，不再走 resolveTarget（--ref 被忽略）。
    let parsed = options(&["click", "--stable-ref", "sr-9", "--ref", "@e1"]).expect("合法参数");
    assert_eq!(parsed.params["stableRef"], "sr-9");
    assert!(parsed.params.get("ref").is_none());
}

#[test]
fn missing_target_is_usage_error() {
    let error = options(&["click"]).expect_err("缺目标应报错");
    assert_eq!(error.message, "缺少参数 <ref|selector> 或 --text");
    assert_eq!(error.code, crate::args::E_ARG_USAGE);
}

#[test]
fn button_is_lowercased_and_validated() {
    let parsed = options(&["click", "@e1", "--button", "LEFT"]).expect("合法参数");
    assert_eq!(parsed.params["button"], "left");
    assert_eq!(parsed.button.as_deref(), Some("left"));

    let error = options(&["click", "@e1", "--button", "nope"]).expect_err("非法 button 应报错");
    assert_eq!(
        error.message,
        "--button 只支持 left|middle|right，收到 \"nope\""
    );
}

#[test]
fn click_count_accepts_one_to_ten_only() {
    let parsed = options(&["click", "@e1", "--click-count", "3"]).expect("合法参数");
    assert_eq!(parsed.click_count, 3);
    assert_eq!(parsed.params["clickCount"], 3);

    let error = options(&["click", "@e1", "--click-count", "0"]).expect_err("0 应报错");
    assert_eq!(error.message, "--click-count 必须 >= 1");
    let error = options(&["click", "@e1", "--click-count", "11"]).expect_err("11 应报错");
    assert_eq!(error.message, "--click-count 最多 10（连续点击上限）");
    let error = options(&["click", "@e1", "--click-count", "x"]).expect_err("非整数应报错");
    assert_eq!(error.message, "--click-count 需要整数，收到 \"x\"");
}

#[test]
fn modifiers_are_forwarded_verbatim() {
    let parsed = options(&["click", "@e1", "--modifiers", "ctrl+shift"]).expect("合法参数");
    assert_eq!(parsed.params["modifiers"], "ctrl+shift");
}

#[test]
fn force_and_expect_revision_are_forwarded() {
    let parsed = options(&["click", "@e1", "--force", "--expect-revision", "6"]).expect("合法参数");
    assert_eq!(parsed.params["force"], true);
    assert_eq!(parsed.params["expectRevision"], 6);
}

#[test]
fn expect_revision_uses_click_message() {
    let error = options(&["click", "@e1", "--expect-revision", "1.5"]).expect_err("非整数应报错");
    assert_eq!(
        error.message,
        "--expect-revision 需要 ≥0 的整数（取自 observe 的 revision）"
    );
}

#[test]
fn capture_and_image_coordinates_are_rejected() {
    for items in [
        vec!["click", "@e1", "--capture", "shot-1"],
        vec!["click", "@e1", "--image-x", "10"],
        vec!["click", "@e1", "--image-y", "10"],
    ] {
        let error = options(&items).expect_err("未实现能力应拒绝");
        assert_eq!(error.code, E_UNSUPPORTED_CAPABILITY);
        assert!(
            error
                .message
                .contains("尚未在 Rust CLI 实现（阶段 1 进行中）"),
            "{}",
            error.message
        );
    }
}

#[test]
fn closed_shadow_text_routes_to_shadow_click() {
    // Node：`click --closed-shadow-text <text>` 在目标解析前分流到 `shadow.click`。
    let parsed =
        options(&["click", "--closed-shadow-text", "同意", "--session", "s1"]).expect("合法参数");
    assert_eq!(parsed.method, "shadow.click");
    assert_eq!(parsed.params["text"], "同意");
    assert_eq!(parsed.params["session"], "s1");
    assert!(parsed.params.get("ref").is_none());
    assert!(parsed.params.get("selector").is_none());
    assert!(parsed.params.get("trusted").is_none());
}

#[test]
fn follow_and_input_mode_switches_are_rejected() {
    for items in [
        vec!["click", "@e1", "--follow"],
        vec!["click", "@e1", "--wait-navigation"],
        vec!["click", "@e1", "--synthetic"],
    ] {
        let error = options(&items).expect_err("未实现能力应拒绝");
        assert_eq!(error.code, E_UNSUPPORTED_CAPABILITY);
    }
    // 显式 `--trusted` / `--human` 已实现；`--human=false` / `--synthetic=false` 同样合法。
    let trusted = options(&["click", "@e1", "--trusted"]).expect("--trusted 合法参数");
    assert_eq!(trusted.params["trusted"], true);
    let human = options(&["click", "@e1", "--human"]).expect("--human 合法参数");
    assert_eq!(human.params["human"], true);
    let parsed =
        options(&["click", "@e1", "--human=false", "--synthetic=false"]).expect("合法参数");
    assert_eq!(parsed.params["trusted"], true);
}

#[test]
fn session_and_context_control_are_forwarded() {
    let parsed = options(&[
        "click",
        "@e1",
        "--session-id",
        "sess-7",
        "--context",
        "ctx",
        "--observation",
        "obs",
    ])
    .expect("合法参数");
    assert_eq!(parsed.params["session"], "sess-7");
    assert_eq!(parsed.params["context"], "ctx");
    assert_eq!(parsed.params["observation"], "obs");
}
