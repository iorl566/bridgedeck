//! `approval` 单测：`BB_MCP_APPROVAL` 语义、确认绕过、approvalAlways、闸门结果形状。

use super::*;
use crate::tools::{contract, Tier, Tool};
use serde_json::json;

fn tool(name: &str) -> &'static Tool {
    contract().tool(name).expect("冻结契约里应有该工具")
}

fn confirmed_params(name: &str) -> serde_json::Value {
    json!({"name": name, "_meta": {APPROVAL_META_KEY: APPROVAL_CONFIRMED}})
}

#[test]
fn settings_parse_env_values() {
    for value in ["on", "required", "strict", "1", "true", "enabled", " ON "] {
        assert!(
            ApprovalSettings::from_value(Some(value)).enforced,
            "{value} 应开启审批"
        );
    }
    for value in ["", "off", "0", "false", "disabled", "yes"] {
        assert!(
            !ApprovalSettings::from_value(Some(value)).enforced,
            "{value} 不应开启审批"
        );
    }
    assert!(!ApprovalSettings::from_value(None).enforced);
}

#[test]
fn disabled_values_match_node() {
    for value in ["off", "0", "false", "disabled"] {
        assert!(is_disabled(Some(value)), "{value} 应视为关闭");
    }
    for value in ["", "on", "required", "1"] {
        assert!(!is_disabled(Some(value)), "{value} 不应视为关闭");
    }
}

#[test]
fn read_tool_never_needs_approval() {
    let read = tool("browser_observe");
    assert_eq!(read.tier, Some(Tier::Read));
    assert!(!required(read));
    assert!(!blocks(
        read,
        &json!({}),
        &ApprovalSettings { enforced: true }
    ));
}

#[test]
fn destructive_tool_blocks_only_when_enforced() {
    let destructive = tool("browser_session_stop");
    assert!(destructive.tier.map(Tier::is_destructive).unwrap_or(false));
    assert!(required(destructive));
    let relaxed = ApprovalSettings { enforced: false };
    assert!(!blocks(destructive, &json!({}), &relaxed));
    assert!(blocks(
        destructive,
        &json!({}),
        &ApprovalSettings { enforced: true }
    ));
}

#[test]
fn confirmation_bypasses_the_gate() {
    let destructive = tool("browser_evaluate");
    let params = confirmed_params("browser_evaluate");
    assert!(is_confirmed(&params));
    assert!(!blocks(
        destructive,
        &params,
        &ApprovalSettings { enforced: true }
    ));
    // `true` 也算确认（与 Node 一致）。
    let truthy = json!({"_meta": {APPROVAL_META_KEY: true}});
    assert!(is_confirmed(&truthy));
    assert!(!blocks(
        destructive,
        &truthy,
        &ApprovalSettings { enforced: true }
    ));
}

#[test]
fn other_meta_values_do_not_confirm() {
    for value in [json!("yes"), json!("CONFIRMED"), json!(1), json!(null)] {
        let params = json!({"_meta": {APPROVAL_META_KEY: value}});
        assert!(!is_confirmed(&params), "{params} 不应算确认");
    }
    assert!(!is_confirmed(&json!({"arguments": {}})));
    assert!(!is_confirmed(&json!({"_meta": "not-an-object"})));
}

#[test]
fn approval_always_blocks_regardless_of_env() {
    let always = tool("browser_update");
    assert!(always.approval_always);
    let relaxed = ApprovalSettings { enforced: false };
    assert!(blocks(always, &json!({}), &relaxed));
    assert!(!blocks(
        always,
        &confirmed_params("browser_update"),
        &relaxed
    ));
}

#[test]
fn gate_result_shape_matches_node() {
    let destructive = tool("browser_tab_close");
    let gate = gate_result(
        destructive,
        &json!({}),
        &ApprovalSettings { enforced: true },
    )
    .expect("应被拦截");
    assert_eq!(gate["isError"], true);
    assert_eq!(gate["content"][0]["type"], "text");
    let text = gate["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("E_HUMAN_GATE: "), "{text}");
    assert!(text.contains("browser_tab_close"), "{text}");
    assert!(text.contains("destructive"), "{text}");
    assert!(text.contains(APPROVAL_META_KEY), "{text}");
    assert!(text.contains(APPROVAL_CONFIRMED), "{text}");
    assert_eq!(gate["_meta"][APPROVAL_META_KEY]["required"], true);
    assert_eq!(
        gate["_meta"][APPROVAL_META_KEY]["tool"],
        "browser_tab_close"
    );
    assert_eq!(gate["_meta"][APPROVAL_META_KEY]["tier"], "destructive");
    assert_eq!(gate["_meta"]["browser-bridge/retry"], "after-action");
}

#[test]
fn gate_result_is_none_when_allowed() {
    let read = tool("browser_status");
    assert!(gate_result(read, &json!({}), &ApprovalSettings { enforced: true }).is_none());
    let destructive = tool("browser_settings");
    assert!(gate_result(
        destructive,
        &confirmed_params("browser_settings"),
        &ApprovalSettings { enforced: true }
    )
    .is_none());
}
