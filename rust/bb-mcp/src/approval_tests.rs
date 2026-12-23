//! `approval` 单测：`BB_MCP_APPROVAL` 语义、确认绕过、approvalAlways、闸门结果形状。

use super::*;
use crate::ledger::ApprovalLedger;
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

fn policy_of(name: &str) -> PolicyView {
    let entry = contract().list_entry(name).expect("list entry");
    PolicyView::from_meta(entry.pointer("/_meta/browser-bridge~1policy"))
}

fn call_params(name: &str, arguments: serde_json::Value) -> serde_json::Value {
    json!({"name": name, "arguments": arguments})
}

#[test]
fn denied_call_is_recorded_with_reason_code() {
    let evaluate = tool("browser_evaluate");
    let mut ledger = ApprovalLedger::new(true, 8);
    let decision = decide(
        evaluate,
        &call_params("browser_evaluate", json!({"expression": "1 + 1"})),
        &ApprovalSettings { enforced: true },
        &mut ledger,
        &policy_of("browser_evaluate"),
    );
    assert!(!decision.allowed);
    assert!(decision.required);
    assert_eq!(decision.record["decision"], "denied");
    assert_eq!(decision.record["reasonCode"], "denied-enforced");
    assert_eq!(decision.record["enforced"], true);
    assert_eq!(decision.record["riskBand"], "critical");
    assert_eq!(decision.record["ledgerSeq"], 1);
    assert!(decision.receipt.is_none());
    assert_eq!(ledger.size(), 1);
    let gate = decision.gate.expect("gate");
    assert_eq!(
        gate["_meta"]["browser-bridge/approval-audit"]["decision"],
        "denied"
    );
    // 账本记录里没有参数明文。
    assert!(!ledger.entries()[0].to_json().to_string().contains("1 + 1"));
}

#[test]
fn confirmed_call_is_approved_and_gets_a_receipt() {
    let evaluate = tool("browser_evaluate");
    let mut ledger = ApprovalLedger::new(true, 8);
    let mut params = call_params("browser_evaluate", json!({"expression": "1 + 1"}));
    params["_meta"] = json!({APPROVAL_META_KEY: APPROVAL_CONFIRMED});
    let decision = decide(
        evaluate,
        &params,
        &ApprovalSettings { enforced: true },
        &mut ledger,
        &policy_of("browser_evaluate"),
    );
    assert!(decision.allowed);
    assert_eq!(decision.record["decision"], "approved");
    assert_eq!(decision.record["reasonCode"], "approved-confirmed");
    let receipt = decision.receipt.expect("receipt");
    assert!(receipt["id"].as_str().unwrap().starts_with("apr_"));
    assert_eq!(receipt["chain"], "sha256");
    assert_eq!(receipt["tool"], "browser_evaluate");
    assert_eq!(decision.record["receiptId"], receipt["id"]);
    assert_eq!(receipt["paramsDigest"].as_str().unwrap().len(), 32);
    assert!(!receipt.to_string().contains("1 + 1"));
    assert!(ledger.verify());
}

#[test]
fn unenforced_confirmed_tool_is_bypassed_but_still_recorded() {
    let evaluate = tool("browser_evaluate");
    let mut ledger = ApprovalLedger::new(true, 8);
    let decision = decide(
        evaluate,
        &call_params("browser_evaluate", json!({"expression": "1 + 1"})),
        &ApprovalSettings { enforced: false },
        &mut ledger,
        &policy_of("browser_evaluate"),
    );
    assert!(decision.allowed);
    assert_eq!(decision.record["decision"], "bypassed");
    assert_eq!(decision.record["reasonCode"], "bypassed-not-enforced");
    assert_eq!(decision.record["enforced"], false);
    assert!(decision.receipt.is_none());
    assert_eq!(ledger.size(), 1, "需要审批的调用即使放行也记账");
}

#[test]
fn read_tool_does_not_touch_the_ledger() {
    let observe = tool("browser_observe");
    let mut ledger = ApprovalLedger::new(true, 8);
    let decision = decide(
        observe,
        &call_params("browser_observe", json!({})),
        &ApprovalSettings { enforced: true },
        &mut ledger,
        &policy_of("browser_observe"),
    );
    assert!(decision.allowed);
    assert!(!decision.required);
    assert_eq!(decision.record["decision"], "not-required");
    assert_eq!(ledger.size(), 0);
}

#[test]
fn approval_always_tool_denies_with_mandatory_reason() {
    let update = tool("browser_update");
    let mut ledger = ApprovalLedger::new(true, 8);
    let denied = decide(
        update,
        &call_params("browser_update", json!({"action": "check"})),
        &ApprovalSettings { enforced: false },
        &mut ledger,
        &policy_of("browser_update"),
    );
    assert!(!denied.allowed);
    assert_eq!(denied.record["decision"], "denied");
    assert_eq!(denied.record["reasonCode"], "denied-mandatory");

    let mut params = call_params("browser_update", json!({"action": "check"}));
    params["_meta"] = json!({APPROVAL_META_KEY: APPROVAL_CONFIRMED});
    let approved = decide(
        update,
        &params,
        &ApprovalSettings { enforced: false },
        &mut ledger,
        &policy_of("browser_update"),
    );
    assert!(approved.allowed);
    assert_eq!(approved.record["decision"], "mandatory-approved");
    assert_eq!(approved.record["reasonCode"], "approved-mandatory");
    assert!(approved.receipt.is_some());
    assert_eq!(ledger.size(), 2);
}

#[test]
fn disabled_audit_still_gates_without_recording() {
    let evaluate = tool("browser_evaluate");
    let mut ledger = ApprovalLedger::new(false, 8);
    let decision = decide(
        evaluate,
        &call_params("browser_evaluate", json!({"expression": "1 + 1"})),
        &ApprovalSettings { enforced: true },
        &mut ledger,
        &policy_of("browser_evaluate"),
    );
    assert!(!decision.allowed, "账本关闭不影响审批闸门");
    assert_eq!(decision.record["ledgerSeq"], serde_json::Value::Null);
    assert_eq!(ledger.size(), 0);
}
