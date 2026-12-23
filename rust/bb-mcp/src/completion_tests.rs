//! `completion` 单测：与 `tests/unit/mcp-completion.test.mjs` / `mcp-prompt-completion.test.mjs` 对应。

use super::*;
use serde_json::json;

fn catalog() -> Catalog {
    Catalog {
        skill_references: vec![
            "environment.md".to_string(),
            "debugging.md".to_string(),
            "audit.md".to_string(),
        ],
        sessions: vec!["s1".to_string(), "s2".to_string()],
        har_files: Vec::new(),
    }
}

fn run(params: Value) -> Value {
    complete(&params, &catalog()).expect("补全应成功")
}

fn err(params: Value) -> CompletionError {
    match complete(&params, &catalog()).expect_err("应失败") {
        CompletionFailure::Completion(error) => error,
        CompletionFailure::Cursor(error) => {
            panic!("预期 CompletionError，实际 CursorError: {}", error.message)
        }
    }
}

#[test]
fn enum_completion_matches_all_prefix_case_and_substring() {
    let all = run(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "focus", "value": ""}}),
    );
    assert_eq!(
        all["completion"]["values"],
        json!(["errors", "payloads", "replay", "timings"])
    );
    assert_eq!(all["completion"]["total"], 4);
    assert_eq!(
        all["_meta"]["browser-bridge/completion"]["matchKind"],
        "all"
    );
    assert_eq!(
        all["_meta"]["browser-bridge/completion"]["source"],
        "prompt-enum"
    );
    assert_eq!(all["_meta"]["browser-bridge/completion"]["freeForm"], false);

    let prefix = run(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "focus", "value": "err"}}),
    );
    assert_eq!(prefix["completion"]["values"], json!(["errors"]));
    assert_eq!(
        prefix["_meta"]["browser-bridge/completion"]["matchKind"],
        "prefix"
    );

    let case = run(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "focus", "value": "ERR"}}),
    );
    assert_eq!(case["completion"]["values"], json!(["errors"]));

    let substring = run(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "focus", "value": "tim"}}),
    );
    assert_eq!(substring["completion"]["values"], json!(["timings"]));
    assert_eq!(
        substring["_meta"]["browser-bridge/completion"]["matchKind"],
        "prefix"
    );

    let none = run(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "focus", "value": "zzz"}}),
    );
    assert!(none["completion"]["values"].as_array().unwrap().is_empty());
    assert_eq!(
        none["_meta"]["browser-bridge/completion"]["matchKind"],
        "none"
    );
    assert_eq!(none["completion"]["total"], 0);
}

#[test]
fn free_form_returns_empty_and_hint() {
    let free = run(
        json!({"ref": {"type": "ref/prompt", "name": "browser_task_brief"}, "argument": {"name": "task", "value": "x"}}),
    );
    assert!(free["completion"]["values"].as_array().unwrap().is_empty());
    let meta = &free["_meta"]["browser-bridge/completion"];
    assert_eq!(meta["freeForm"], true);
    assert_eq!(meta["source"], "prompt-free-form");
    assert_eq!(meta["hint"], "自然语言任务描述：没有固定候选，直接输入");
}

#[test]
fn dynamic_sources_use_catalog() {
    // session：目录里有候选。
    let sessions = run(
        json!({"ref": {"type": "ref/prompt", "name": "cooperation_handoff"}, "argument": {"name": "session", "value": "s"}}),
    );
    assert_eq!(sessions["completion"]["values"], json!(["s1", "s2"]));
    assert_eq!(
        sessions["_meta"]["browser-bridge/completion"]["source"],
        "sessions"
    );
    assert_eq!(
        sessions["_meta"]["browser-bridge/completion"]["freeForm"],
        false
    );

    // session：没有候选 → freeForm + hint（不是错误）。
    let empty = complete(
        &json!({"ref": {"type": "ref/prompt", "name": "cooperation_handoff"}, "argument": {"name": "session", "value": ""}}),
        &Catalog::default(),
    )
    .unwrap();
    assert!(empty["completion"]["values"].as_array().unwrap().is_empty());
    assert_eq!(
        empty["_meta"]["browser-bridge/completion"]["freeForm"],
        true
    );
    assert_eq!(
        empty["_meta"]["browser-bridge/completion"]["hint"],
        "当前没有已知会话 id：先调用 browser_session_start 或 browser_sessions"
    );

    // source：HAR 来源固定有 latest。
    let source = run(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "source", "value": "lat"}}),
    );
    assert_eq!(source["completion"]["values"], json!(["latest"]));
    assert_eq!(
        source["_meta"]["browser-bridge/completion"]["source"],
        "har-sources"
    );
    assert_eq!(
        source["_meta"]["browser-bridge/completion"]["hint"],
        "没有已知 HAR 文件：latest 表示从当前会话导出"
    );
}

#[test]
fn resource_template_completion() {
    let skill = run(
        json!({"ref": {"type": "ref/resource", "uri": "bridge://skill/references/{name}"}, "argument": {"name": "name", "value": ""}}),
    );
    assert_eq!(
        skill["completion"]["values"],
        json!(["audit.md", "debugging.md", "environment.md"])
    );
    assert_eq!(
        skill["_meta"]["browser-bridge/completion"]["source"],
        "skill-references"
    );
    assert_eq!(
        skill["_meta"]["browser-bridge/completion"]["uriTemplate"],
        "bridge://skill/references/{name}"
    );

    let prefix = run(
        json!({"ref": {"type": "ref/resource", "uri": "bridge://skill/references/{name}"}, "argument": {"name": "name", "value": "env"}}),
    );
    assert_eq!(prefix["completion"]["values"], json!(["environment.md"]));

    let sessions = run(
        json!({"ref": {"type": "ref/resource", "uri": "bridge://observation/{session}"}, "argument": {"name": "session", "value": ""}}),
    );
    assert_eq!(sessions["completion"]["values"], json!(["s1", "s2"]));

    let empty_sessions = complete(
        &json!({"ref": {"type": "ref/resource", "uri": "bridge://debug/journal/{session}"}, "argument": {"name": "session", "value": ""}}),
        &Catalog::default(),
    )
    .unwrap();
    assert!(empty_sessions["completion"]["values"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        empty_sessions["_meta"]["browser-bridge/completion"]["hint"],
        "当前没有已知会话 id：先调用 browser_session_start 或 browser_sessions"
    );
}

#[test]
fn errors_use_expected_codes_and_messages() {
    let unknown_prompt = err(
        json!({"ref": {"type": "ref/prompt", "name": "nope"}, "argument": {"name": "x", "value": ""}}),
    );
    assert_eq!(unknown_prompt.code, "E_NOT_FOUND");
    assert!(unknown_prompt
        .message
        .starts_with("未知 prompt：nope（可用：browser_task_brief"));

    let unknown_arg = err(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"name": "nope", "value": ""}}),
    );
    assert_eq!(unknown_arg.code, "E_ARG_UNEXPECTED");
    assert_eq!(
        unknown_arg.message,
        "prompt har_analysis 不接受参数 nope（可用：source, focus）"
    );

    let wrong_variable = err(
        json!({"ref": {"type": "ref/resource", "uri": "bridge://observation/{session}"}, "argument": {"name": "wrong", "value": ""}}),
    );
    assert_eq!(wrong_variable.code, "E_ARG_UNEXPECTED");
    assert_eq!(
        wrong_variable.message,
        "资源模板 bridge://observation/{session} 的变量是 session，不是 wrong"
    );

    let unknown_template = err(
        json!({"ref": {"type": "ref/resource", "uri": "bridge://nope/{x}"}, "argument": {"name": "x", "value": ""}}),
    );
    assert_eq!(unknown_template.code, "E_NOT_FOUND");
    assert!(unknown_template
        .message
        .starts_with("未知资源模板：bridge://nope/{x}"));

    let bad_ref = err(
        json!({"ref": {"type": "ref/other", "name": "x"}, "argument": {"name": "x", "value": ""}}),
    );
    assert_eq!(bad_ref.code, "E_BAD_ARG");
    assert!(bad_ref
        .message
        .contains("ref.type 必须是 ref/prompt|ref/resource"));

    let missing_ref = err(json!({"argument": {"name": "x", "value": ""}}));
    assert_eq!(missing_ref.code, "E_BAD_ARG");

    let missing_argument = err(json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}}));
    assert_eq!(missing_argument.code, "E_ARG_MISSING");

    let missing_name = err(
        json!({"ref": {"type": "ref/prompt", "name": "har_analysis"}, "argument": {"value": ""}}),
    );
    assert_eq!(missing_name.code, "E_ARG_MISSING");

    let missing_uri =
        err(json!({"ref": {"type": "ref/resource"}, "argument": {"name": "x", "value": ""}}));
    assert_eq!(missing_uri.code, "E_BAD_ARG");
}

#[test]
fn pagination_caps_at_100_and_continues_with_cursor() {
    let mut refs: Vec<String> = (0..120).map(|index| format!("ref-{index:03}.md")).collect();
    refs.sort();
    let catalog = Catalog {
        skill_references: refs,
        ..Catalog::default()
    };
    let first = complete(
        &json!({"ref": {"type": "ref/resource", "uri": "bridge://skill/references/{name}"}, "argument": {"name": "name", "value": ""}}),
        &catalog,
    )
    .unwrap();
    assert_eq!(first["completion"]["values"].as_array().unwrap().len(), 100);
    assert_eq!(first["completion"]["total"], 120);
    assert_eq!(first["completion"]["hasMore"], true);
    let cursor = first["nextCursor"].as_str().expect("nextCursor");
    assert_eq!(cursor, "bb1.completion.2s");

    let second = complete(
        &json!({
            "ref": {"type": "ref/resource", "uri": "bridge://skill/references/{name}"},
            "argument": {"name": "name", "value": ""},
            "cursor": cursor
        }),
        &catalog,
    )
    .unwrap();
    assert_eq!(second["completion"]["values"].as_array().unwrap().len(), 20);
    assert_eq!(second["completion"]["hasMore"], false);
    assert!(second.get("nextCursor").is_none());

    // 显式 limit 与 cursor。
    let page = complete(
        &json!({
            "ref": {"type": "ref/resource", "uri": "bridge://skill/references/{name}"},
            "argument": {"name": "name", "value": ""},
            "limit": 2
        }),
        &catalog,
    )
    .unwrap();
    assert_eq!(page["completion"]["values"].as_array().unwrap().len(), 2);
    assert_eq!(page["nextCursor"], "bb1.completion.2");
    assert_eq!(page["_meta"]["browser-bridge/completion"]["returned"], 2);
    assert_eq!(page["_meta"]["browser-bridge/completion"]["maxValues"], 100);
}

#[test]
fn completion_cursor_errors_are_cursor_failures() {
    let failure = complete(
        &json!({
            "ref": {"type": "ref/prompt", "name": "har_analysis"},
            "argument": {"name": "focus", "value": ""},
            "cursor": "garbage"
        }),
        &catalog(),
    )
    .expect_err("坏游标应失败");
    match failure {
        CompletionFailure::Cursor(error) => {
            assert_eq!(error.code, "E_BAD_ARG");
            assert!(error.message.contains("cursor"));
        }
        other => panic!("预期 CursorError，实际 {other:?}"),
    }
    let bad_limit = complete(
        &json!({
            "ref": {"type": "ref/prompt", "name": "har_analysis"},
            "argument": {"name": "focus", "value": ""},
            "limit": 2.5
        }),
        &catalog(),
    )
    .expect_err("非整数 limit 应失败");
    assert!(matches!(bad_limit, CompletionFailure::Cursor(_)));
}

#[test]
fn candidate_normalization_and_matching() {
    let values = vec![
        "  b  ".to_string(),
        "a".to_string(),
        "b".to_string(),
        "".to_string(),
        "x".repeat(300),
    ];
    assert_eq!(
        normalize_candidates(&values),
        vec!["b".to_string(), "a".to_string()]
    );
    let (matched, kind) =
        match_candidates(&["b".to_string(), "ab".to_string(), "a".to_string()], "A");
    assert_eq!(matched, vec!["a".to_string(), "ab".to_string()]);
    assert_eq!(kind, "exact");
    let (matched, kind) = match_candidates(&["bb".to_string(), "ab".to_string()], "b");
    assert_eq!(kind, "prefix");
    assert_eq!(matched, vec!["bb".to_string(), "ab".to_string()]);
}
