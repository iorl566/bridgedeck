//! `read` 子命令单测（从 `read.rs` 拆出，保持 src 单文件 ≤400 行）。

use super::*;
use crate::args::parse;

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
fn builds_rpc_params_with_target_and_limits() {
    let parsed = options(&[
        "read",
        "@e7",
        "--max-nodes",
        "9",
        "--max-bytes",
        "1024",
        "--expect-revision",
        "4",
        "--session",
        "s1",
        "--tab-id",
        "3",
        "--context",
        "c1",
        "--observation",
        "o1",
    ])
    .expect("合法参数");
    assert_eq!(parsed.params["ref"], "@e7");
    assert_eq!(parsed.params["maxNodes"], 9);
    assert_eq!(parsed.params["maxBytes"], 1024);
    assert_eq!(parsed.params["expectRevision"], 4);
    assert_eq!(parsed.params["session"], "s1");
    assert_eq!(parsed.params["tabId"], 3);
    assert_eq!(parsed.params["context"], "c1");
    assert_eq!(parsed.params["observation"], "o1");
    assert!(parsed.params.get("selector").is_none());
}

#[test]
fn all_flag_sets_all_without_target() {
    let parsed = options(&["read", "--all"]).expect("合法参数");
    assert_eq!(parsed.params["all"], true);
    assert!(parsed.params.get("ref").is_none());
    assert!(parsed.params.get("selector").is_none());
}

#[test]
fn fields_json_is_forwarded_with_target() {
    let parsed = options(&[
        "read",
        "--selector",
        "#login",
        "--fields-json",
        r#"[{"key":"user","read":"value"}]"#,
    ])
    .expect("合法参数");
    assert_eq!(parsed.params["selector"], "#login");
    assert_eq!(parsed.params["fields"][0]["key"], "user");
}

#[test]
fn rejects_out_of_range_integers() {
    let error = options(&["read", "--max-nodes", "0"]).expect_err("max-nodes=0 应报错");
    assert_eq!(error.message, "--max-nodes 必须 >= 1");
    let error = options(&["read", "--max-bytes", "0"]).expect_err("max-bytes=0 应报错");
    assert_eq!(error.message, "--max-bytes 必须 >= 1");
    let error = options(&["read", "--expect-revision", "-1"]).expect_err("负 revision 应报错");
    assert_eq!(error.message, REVISION_MESSAGE);
}

#[test]
fn rejects_invalid_fields_json() {
    let error = options(&["read", "--fields-json", "x", "@e1"]).expect_err("坏 JSON 应报错");
    assert!(
        error.message.starts_with("--fields-json 不是合法 JSON："),
        "{}",
        error.message
    );
    let error = options(&["read", "--fields-json", "[]", "@e1"]).expect_err("空数组应报错");
    assert_eq!(error.message, "--fields-json 需要非空数组");
}

#[test]
fn fields_json_requires_target() {
    let error = options(&["read", "--fields-json", r#"[{"key":"a"}]"#]).expect_err("缺目标应报错");
    assert_eq!(error.message, "缺少参数 <ref|selector> 或 --text");
}

#[test]
fn mutual_exclusion_between_target_flags() {
    let error = options(&["read", "--ref", "@e1", "--text", "登录"]).expect_err("互斥应报错");
    assert_eq!(
        error.message,
        "--ref、--selector、--text、--stable-ref 只能给一个"
    );
}

#[test]
fn closed_shadow_text_is_rejected_explicitly() {
    let error =
        options(&["read", "--closed-shadow-text", "退款"]).expect_err("闭环 shadow 未实现应拒绝");
    assert_eq!(error.code, crate::args::E_UNSUPPORTED_CAPABILITY);
    assert!(
        error
            .message
            .contains("尚未在 Rust CLI 实现（Phase 1 进行中）"),
        "{}",
        error.message
    );
}

#[test]
fn empty_fields_render_placeholder() {
    assert_eq!(render_fields(&json!({"fields": []})), "(没有可读字段)");
    assert_eq!(render_fields(&json!({})), "(没有可读字段)");
}

#[test]
fn renders_node_read_table_with_masks_and_flags() {
    let result = json!({
        "fields": [
            {"ref": "@e1", "tag": "input", "type": "text", "name": "user", "value": "alice", "required": true},
            {"ref": "@e2", "tag": "input", "type": "password", "name": "pwd", "value": "secret"},
            {"ref": "@e3", "tag": "select", "type": "select-one", "name": "city",
             "selectedOptions": [{"label": "上海", "value": "sh"}, {"value": "bj"}]},
            {"ref": "@e4", "tag": "input", "type": "file", "name": "attachment", "files": ["a.txt", "b.txt"]},
            {"ref": "@e5", "tag": "input", "type": "checkbox", "name": "agree", "checked": true, "disabled": true}
        ]
    });
    let table = render_fields(&result);
    let header = table.lines().next().unwrap_or_default();
    assert_eq!(
        header.split_whitespace().collect::<Vec<_>>(),
        vec!["ref", "tag", "type", "name", "value", "flags"]
    );
    assert!(table.contains("@e1"), "{table}");
    assert!(table.contains("disabled"), "{table}");
    assert!(table.contains("********"), "{table}");
    assert!(!table.contains("secret"), "password 必须掩码：{table}");
    assert!(table.contains("上海 | bj"), "{table}");
    assert!(table.contains("a.txt | b.txt"), "{table}");
    assert!(table.contains("checked"), "{table}");
}

#[test]
fn truncates_name_at_twenty_chars() {
    let long_name = "n".repeat(25);
    let result = json!({"fields": [{"ref": "@e1", "name": long_name, "value": ""}]});
    let table = render_fields(&result);
    let expected = format!("{}…", "n".repeat(19));
    assert!(table.contains(&expected), "{table}");
    assert!(!table.contains(&"n".repeat(20)), "{table}");
}

#[test]
fn truncates_long_value_at_sixty_chars() {
    let long_value = "值".repeat(70);
    let result = json!({"fields": [{"ref": "@e1", "value": long_value}]});
    let table = render_fields(&result);
    assert!(table.contains(&format!("{}…", "值".repeat(59))), "{table}");
    assert!(!table.contains(&"值".repeat(60)), "{table}");
}
