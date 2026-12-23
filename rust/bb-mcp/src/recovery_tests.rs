//! `recovery` 模块单测：查表、未知码兜底、冻结规模。

use super::*;

#[test]
fn frozen_table_has_all_161_codes() {
    assert_eq!(
        frozen_code_count(),
        161,
        "冻结表应覆盖 lib/error-codes.mjs 的 161 个码"
    );
}

#[test]
fn known_code_returns_its_own_plan() {
    let plan = plan("E_ARG_MISSING");
    assert_eq!(plan["code"], serde_json::json!("E_ARG_MISSING"));
    assert_eq!(plan["category"], serde_json::json!("validation"));
    assert_eq!(plan["source"], serde_json::json!("family"));
    assert!(plan["steps"]
        .as_array()
        .map(|s| !s.is_empty())
        .unwrap_or(false));
}

#[test]
fn unknown_code_falls_back_and_rewrites_code() {
    let plan = plan("E_TOTALLY_MADE_UP");
    assert_eq!(plan["code"], serde_json::json!("E_TOTALLY_MADE_UP"));
    // 兜底模板的其它字段保持不变（category=unknown 等）
    assert_eq!(plan["category"], serde_json::json!("unknown"));
}

#[test]
fn plan_is_deterministic_across_calls() {
    assert_eq!(plan("E_DAEMON"), plan("E_DAEMON"));
}

#[test]
fn every_frozen_plan_reports_its_own_code() {
    // 冻结时的键与内部 code 不一致，说明生成器错了（会导致客户端按错码恢复）
    for (key, planned) in table().codes.iter() {
        assert_eq!(
            &planned["code"],
            &serde_json::json!(key),
            "冻结表键与内部 code 不一致：{key}"
        );
    }
}

#[test]
fn plan_for_injects_tool_name() {
    let planned = plan_for("E_STALE_REF", Some("browser_click"));
    assert_eq!(planned["tool"], serde_json::json!("browser_click"));
    // 不传工具时不注入该字段（与冻结表一致）
    let plain = plan_for("E_STALE_REF", None);
    assert!(plain.get("tool").is_none());
}
