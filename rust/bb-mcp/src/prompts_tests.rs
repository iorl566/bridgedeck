//! `prompts` 单测：声明/分页、参数校验、版本协商与渲染要点（逐字节渲染由集成 oracle 覆盖）。

use super::*;
use serde_json::json;

#[test]
fn declarations_cover_nine_prompts_in_order() {
    let names = names();
    assert_eq!(
        names,
        vec![
            "browser_task_brief",
            "debug_investigation",
            "cooperation_handoff",
            "recipe_from_session",
            "page_action_plan",
            "har_analysis",
            "network_diagnosis",
            "longshot_recovery",
            "video_verify",
        ]
    );
    let rows = list_rows();
    for row in &rows {
        assert!(row["description"].is_string());
        assert!(row["arguments"]
            .as_array()
            .map(|items| !items.is_empty())
            .unwrap_or(false));
        assert!(row["_meta"]["browser-bridge/prompt"]["tags"].is_array());
        assert!(row["_meta"]["browser-bridge/prompt-version"]["fingerprint"].is_string());
    }
}

#[test]
fn list_paginates_and_reports_prompt_meta() {
    let all = list(None, None).unwrap();
    assert_eq!(all["prompts"].as_array().unwrap().len(), 9);
    assert_eq!(all["_meta"]["browser-bridge/prompts"]["total"], 9);
    assert_eq!(all["_meta"]["browser-bridge/prompts"]["returned"], 9);
    assert_eq!(
        all["_meta"]["browser-bridge/prompts"]["versioning"]["total"],
        9
    );
    assert_eq!(
        all["_meta"]["browser-bridge/prompts"]["completion"]["supported"],
        true
    );
    assert!(all.get("nextCursor").is_none());

    let first = list(None, Some(&json!(3))).unwrap();
    assert_eq!(first["prompts"].as_array().unwrap().len(), 3);
    let cursor = first["nextCursor"].as_str().expect("nextCursor");
    assert!(cursor.starts_with("bb1.prompts."), "{cursor}");
    let second = list(Some(&json!(cursor)), Some(&json!(3))).unwrap();
    let names: Vec<&str> = first["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["prompts"].as_array().unwrap().iter())
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(names.len(), 6);
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), 6);
    assert_eq!(
        first["_meta"]["browser-bridge/prompts"]["pagination"]["hasMore"],
        true
    );
}

#[test]
fn render_substitutes_required_and_optional_arguments() {
    let result = get(&json!({
        "name": "browser_task_brief",
        "arguments": {"task": "登录并查看订单", "url": "https://example.test/"}
    }))
    .unwrap();
    let text = result["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.starts_with("# 浏览器任务\n任务：登录并查看订单\n目标 URL：https://example.test/\n约束：无额外约束\n\n"), "{text}");
    assert!(text.contains("1. 调 browser_navigate（mutate 级）到目标 URL；先调 browser_status"));
    assert!(text.contains("资源：需要完整技能说明时按需读取 resource bridge://skill/SKILL.md"));
    assert_eq!(result["messages"][0]["role"], "user");
    assert_eq!(result["messages"][0]["content"]["type"], "text");
    assert_eq!(
        result["_meta"]["browser-bridge/prompt"]["name"],
        "browser_task_brief"
    );
    assert_eq!(
        result["_meta"]["browser-bridge/prompt"]["arguments"],
        json!([
            {"name": "task", "value": "登录并查看订单"},
            {"name": "url", "value": "https://example.test/"},
            {"name": "constraints", "value": ""}
        ])
    );
}

#[test]
fn render_optional_branches_use_default_semantics() {
    let result =
        get(&json!({"name": "browser_task_brief", "arguments": {"task": "检查页面"}})).unwrap();
    let text = result["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.contains("目标页面：沿用当前活动标签页"));
    assert!(text.contains("1. 先调 browser_status"));
    let har = get(&json!({"name": "har_analysis", "arguments": {"source": "latest"}})).unwrap();
    let har_text = har["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(har_text.contains("重点：timings（queueing/TTFB/download 三段耗时）"));
    let video = get(&json!({"name": "video_verify", "arguments": {"recording": "rec-1"}})).unwrap();
    assert!(video["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("校验项：all（时长 / 帧完整性 / sidx-faststart）"));
}

#[test]
fn validation_rejects_missing_enum_unknown_and_bad_arguments() {
    let missing = get(&json!({"name": "debug_investigation", "arguments": {}})).unwrap_err();
    assert_eq!(missing.code, "E_ARG_MISSING");
    assert_eq!(
        missing.message,
        "prompt debug_investigation 缺少必填参数 symptom"
    );

    let enum_error =
        get(&json!({"name": "longshot_recovery", "arguments": {"failure": "nope"}})).unwrap_err();
    assert_eq!(enum_error.code, "E_ARG_ENUM");
    assert_eq!(
        enum_error.message,
        "prompt longshot_recovery 参数 failure 取值必须是 stale|gap|crash|dpi-budget，实际 \"nope\""
    );

    let unknown_arg =
        get(&json!({"name": "browser_task_brief", "arguments": {"task": "x", "extra": "y"}}))
            .unwrap_err();
    assert_eq!(unknown_arg.code, "E_ARG_UNEXPECTED");
    assert_eq!(
        unknown_arg.message,
        "prompt browser_task_brief 不接受参数 extra"
    );

    let unknown_prompt = get(&json!({"name": "nope_prompt", "arguments": {}})).unwrap_err();
    assert_eq!(unknown_prompt.code, "E_NOT_FOUND");
    assert!(unknown_prompt
        .message
        .starts_with("未知 prompt：nope_prompt（可用：browser_task_brief"));

    let array_args = get(&json!({"name": "har_analysis", "arguments": ["latest"]})).unwrap_err();
    assert_eq!(array_args.code, "E_ARG_MISSING");
    assert_eq!(array_args.message, "prompts/get 的 arguments 必须是对象");
}

#[test]
fn version_negotiation_reports_exact_fallback_and_reasons() {
    let exact = get(
        &json!({"name": "har_analysis", "arguments": {"source": "latest"}, "version": "1.0.0"}),
    )
    .unwrap();
    let negotiation = &exact["_meta"]["browser-bridge/prompt-version"]["negotiation"];
    assert_eq!(negotiation["exact"], true);
    assert_eq!(negotiation["fallback"], false);
    assert_eq!(negotiation["reason"], "exact");
    assert_eq!(negotiation["compatible"], true);
    assert_eq!(negotiation["requested"], "1.0.0");
    assert_eq!(
        exact["_meta"]["browser-bridge/prompt-version"]["version"],
        "1.0.0"
    );

    let future = get(
        &json!({"name": "har_analysis", "arguments": {"source": "latest"}, "version": "1.0.1"}),
    )
    .unwrap();
    let negotiation = &future["_meta"]["browser-bridge/prompt-version"]["negotiation"];
    assert_eq!(negotiation["fallback"], true);
    assert_eq!(negotiation["reason"], "future-version");
    assert_eq!(negotiation["exact"], false);
    assert_eq!(negotiation["compatible"], false);

    let major = get(
        &json!({"name": "har_analysis", "arguments": {"source": "latest"}, "version": "9.9.9"}),
    )
    .unwrap();
    assert_eq!(
        major["_meta"]["browser-bridge/prompt-version"]["negotiation"]["reason"],
        "major-mismatch"
    );

    let invalid =
        get(&json!({"name": "har_analysis", "arguments": {"source": "latest"}, "version": "abc"}))
            .unwrap();
    assert_eq!(
        invalid["_meta"]["browser-bridge/prompt-version"]["negotiation"]["reason"],
        "invalid-version"
    );

    let latest = get(
        &json!({"name": "har_analysis", "arguments": {"source": "latest"}, "version": "latest"}),
    )
    .unwrap();
    let negotiation = &latest["_meta"]["browser-bridge/prompt-version"]["negotiation"];
    assert_eq!(negotiation["reason"], "latest");
    assert_eq!(negotiation["requested"], "latest");

    let omitted = get(&json!({"name": "har_analysis", "arguments": {"source": "latest"}})).unwrap();
    let negotiation = &omitted["_meta"]["browser-bridge/prompt-version"]["negotiation"];
    assert_eq!(negotiation["reason"], "latest");
    assert_eq!(negotiation["requested"], serde_json::Value::Null);

    // `_meta.version` 与 `params.version` 等价。
    let meta_version = get(&json!({
        "name": "har_analysis",
        "arguments": {"source": "latest"},
        "_meta": {"version": "1.0.0"}
    }))
    .unwrap();
    assert_eq!(
        meta_version["_meta"]["browser-bridge/prompt-version"]["negotiation"]["reason"],
        "exact"
    );
}
