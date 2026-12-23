//! `resources` 单测：快照回填（观察/证据/时间线/归档查询）、列表行、读取与更新事件。

use super::*;
use crate::config::Runtime;
use serde_json::json;

fn registry() -> ResourceRegistry {
    let home = std::env::temp_dir().join(format!("bb-mcp-res-{}-{}", std::process::id(), now_ms()));
    ResourceRegistry::new(Runtime::for_tests(home))
}

#[test]
fn record_observation_normalizes_payload_and_emits_event() {
    let mut registry = registry();
    let recorded = registry
        .record_tool_result(
            "browser_observe",
            &json!({}),
            &json!({
                "session": "s1",
                "url": "https://a.test/",
                "title": "A",
                "refs": 4,
                "elements": [1, 2, 3],
                "observation": "@e1 button",
                "truncated": true,
                "cursor": "c1",
                "truncatedAt": 123
            }),
        )
        .expect("observe 应回填");
    assert_eq!(
        recorded.snapshot,
        Some(json!({"kind": "observation", "key": "s1", "uri": "bridge://observation/s1"}))
    );
    assert_eq!(recorded.updates.len(), 1);
    let event = &recorded.updates[0];
    assert_eq!(event["action"], "record");
    assert_eq!(event["kind"], "observation");
    assert_eq!(event["key"], "s1");
    assert_eq!(event["tool"], "browser_observe");
    assert_eq!(
        event["uris"],
        json!(["bridge://observation/s1", "bridge://observation/latest"])
    );
    assert_eq!(event["evicted"], json!([]));
    assert!(event["at"].is_string());

    let read = registry
        .read(&json!("bridge://observation/s1"), now_ms())
        .unwrap();
    let text = read["contents"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["key"], "s1");
    assert_eq!(payload["label"], "observation");
    assert_eq!(payload["payload"]["tool"], "browser_observe");
    assert_eq!(payload["payload"]["url"], "https://a.test/");
    assert_eq!(payload["payload"]["title"], "A");
    assert_eq!(payload["payload"]["refs"], 4);
    assert_eq!(payload["payload"]["elements"], 3);
    assert_eq!(payload["payload"]["truncated"], true);
    assert_eq!(payload["payload"]["cursor"], "c1");
    assert_eq!(payload["payload"]["observation"], "@e1 button");
    assert_eq!(payload["payload"]["observationChars"], 10);
    assert_eq!(payload["payload"]["truncatedAt"], 123);
    let meta = &read["_meta"]["browser-bridge/resource"];
    assert_eq!(meta["kind"], "observation");
    assert_eq!(meta["key"], "s1");
    assert_eq!(meta["paged"], false);
    assert_eq!(meta["persisted"], false);
    assert_eq!(meta["freshnessState"], "fresh");
    assert!(meta["etag"].as_str().unwrap().starts_with("W/\""));
    // contents[0]._meta 与顶层 _meta 是同一份内容。
    assert_eq!(
        read["contents"][0]["_meta"]["browser-bridge/resource"],
        *meta
    );
}

#[test]
fn observe_handles_brief_shape_and_session_fallbacks() {
    let mut registry = registry();
    let recorded = registry
        .record_tool_result(
            "browser_brief",
            &json!({"session": "from-args"}),
            &json!({
                "page": {"url": "https://b.test/", "title": "B"},
                "observation": {"text": "@e9 B", "refs": 9, "truncated": false}
            }),
        )
        .unwrap();
    assert_eq!(recorded.snapshot.as_ref().unwrap()["key"], "from-args");
    let read = registry
        .read(&json!("bridge://observation/latest"), now_ms())
        .unwrap();
    let payload: Value =
        serde_json::from_str(read["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["payload"]["url"], "https://b.test/");
    assert_eq!(payload["payload"]["title"], "B");
    assert_eq!(payload["payload"]["observation"], "@e9 B");
    assert_eq!(payload["payload"]["refs"], 9);
    assert_eq!(payload["payload"]["tool"], "browser_brief");

    // 无 session（result/args 都没有）→ key = latest。
    let recorded = registry
        .record_tool_result(
            "browser_observe",
            &json!({}),
            &json!({"observation": "@e1"}),
        )
        .unwrap();
    assert_eq!(recorded.snapshot.as_ref().unwrap()["key"], "latest");
    assert!(registry
        .read(&json!("bridge://observation/latest"), now_ms())
        .is_ok());
}

#[test]
fn record_evidence_merges_raw_result_and_uses_session() {
    let mut registry = registry();
    let recorded = registry
        .record_tool_result(
            "browser_debug_evidence",
            &json!({"session": "s2"}),
            &json!({"ok": true, "path": "/tmp/e.json", "requests": 12}),
        )
        .unwrap();
    assert_eq!(
        recorded.snapshot,
        Some(json!({"kind": "evidence", "key": "s2", "uri": "bridge://debug/evidence/s2"}))
    );
    let read = registry
        .read(&json!("bridge://debug/evidence/s2"), now_ms())
        .unwrap();
    let payload: Value =
        serde_json::from_str(read["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["payload"]["requests"], 12);
    assert_eq!(payload["payload"]["tool"], "browser_debug_evidence");
    assert_eq!(payload["label"], "debug-evidence");
    assert_eq!(recorded.updates[0]["kind"], "evidence");
    assert_eq!(
        recorded.updates[0]["uris"],
        json!([
            "bridge://debug/evidence/s2",
            "bridge://debug/evidence/latest"
        ])
    );
}

#[test]
fn record_journal_normalizes_events_and_bounds_count() {
    let mut registry = registry();
    let mut events = Vec::new();
    for index in 1..=(JOURNAL_MAX_EVENTS + 100) {
        events.push(json!({
            "seq": index,
            "stage": if index % 2 == 0 { "network" } else { "console" },
            "type": "event",
            "text": format!("e{index}")
        }));
    }
    let recorded = registry
        .record_tool_result(
            "browser_debug_journal",
            &json!({"session": "j1"}),
            &json!({"session": "j1", "gaps": [{"from": 5, "to": 7}], "events": events}),
        )
        .unwrap();
    assert_eq!(
        recorded.snapshot,
        Some(json!({"kind": "journal", "key": "j1", "uri": "bridge://debug/journal/j1"}))
    );
    let read = registry
        .read(&json!("bridge://debug/journal/j1"), now_ms())
        .unwrap();
    let payload: Value =
        serde_json::from_str(read["contents"][0]["text"].as_str().unwrap()).unwrap();
    let journal = &payload["payload"];
    assert_eq!(journal["count"], JOURNAL_MAX_EVENTS + 100);
    assert_eq!(journal["kept"], JOURNAL_MAX_EVENTS);
    assert_eq!(journal["dropped"], 100);
    assert_eq!(journal["firstSeq"], 101);
    assert_eq!(journal["lastSeq"], JOURNAL_MAX_EVENTS + 100);
    assert_eq!(journal["stages"], json!(["console", "network"]));
    assert_eq!(journal["gaps"], json!([{"from": 5, "to": 7}]));
    assert_eq!(journal["truncated"], true);
    assert_eq!(
        journal["events"].as_array().unwrap().last().unwrap()["seq"],
        JOURNAL_MAX_EVENTS + 100
    );
    assert_eq!(journal["tool"], "browser_debug_journal");

    // 非事件结构：保留原样并计数 0（不伪造时间线）。
    registry
        .record_tool_result(
            "browser_debug_journal",
            &json!({"session": "raw"}),
            &json!({"session": "raw", "summary": {"ok": true}}),
        )
        .unwrap();
    let read = registry
        .read(&json!("bridge://debug/journal/raw"), now_ms())
        .unwrap();
    let payload: Value =
        serde_json::from_str(read["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["payload"]["count"], 0);
    assert_eq!(payload["payload"]["truncated"], false);
    assert_eq!(payload["payload"]["raw"]["summary"]["ok"], true);
    assert_eq!(payload["payload"]["kept"], 0);
}

#[test]
fn debug_query_archives_use_basename_key() {
    let mut registry = registry();
    let recorded = registry
        .record_tool_result(
            "browser_debug_query",
            &json!({"file": "/evidence/run-7.json"}),
            &json!({"events": [{"seq": 2}]}),
        )
        .unwrap();
    assert_eq!(
        recorded.snapshot.as_ref().unwrap()["key"],
        "archive:run-7.json"
    );
    assert_eq!(
        recorded.snapshot.as_ref().unwrap()["uri"],
        "bridge://debug/journal/archive%3Arun-7.json"
    );
    let read = registry
        .read(
            &json!("bridge://debug/journal/archive%3Arun-7.json"),
            now_ms(),
        )
        .unwrap();
    assert!(read["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("run-7.json"));
    assert_eq!(
        recorded.updates[0]["uris"][0],
        "bridge://debug/journal/archive%3Arun-7.json"
    );
}

#[test]
fn unknown_tools_do_not_record() {
    let mut registry = registry();
    assert!(registry
        .record_tool_result("browser_status", &json!({}), &json!({"ok": true}))
        .is_none());
    assert!(registry
        .record_tool_result(
            "browser_evaluate",
            &json!({"expression": "1"}),
            &json!({"value": 1})
        )
        .is_none());
    assert_eq!(registry.updates.emitted, 0);
    assert!(registry.list().len() == 6, "只有静态行");
}

#[test]
fn list_includes_session_rows_and_counts_updates() {
    let mut registry = registry();
    registry
        .record_tool_result(
            "browser_observe",
            &json!({"session": "s1"}),
            &json!({"session": "s1", "observation": "@e1 A"}),
        )
        .unwrap();
    registry
        .record_tool_result(
            "browser_debug_evidence",
            &json!({"session": "s2"}),
            &json!({"ok": true}),
        )
        .unwrap();
    let rows = registry.list();
    let uris: Vec<&str> = rows.iter().filter_map(|row| row["uri"].as_str()).collect();
    assert_eq!(rows.len(), 8);
    assert!(uris.contains(&"bridge://observation/s1"));
    assert!(uris.contains(&"bridge://debug/evidence/s2"));
    assert!(uris.contains(&"bridge://observation/latest"));
    let observation = rows
        .iter()
        .find(|row| row["uri"] == "bridge://observation/s1")
        .unwrap();
    assert_eq!(observation["name"], "observation-s1");
    assert_eq!(observation["title"], "观察快照 s1");
    assert_eq!(
        observation["description"],
        "会话 s1 的最近一次页面观察快照（只读）"
    );
    assert_eq!(observation["mimeType"], "application/json");
    assert_eq!(observation["annotations"]["priority"], 0.9);
    let stats = registry.update_stats();
    assert_eq!(stats["emitted"], 2);
    assert_eq!(stats["sinks"], 1);
    assert_eq!(stats["lastUpdate"]["key"], "s2");
}

#[test]
fn missing_snapshot_errors_match_reference_text() {
    let registry = registry();
    let cases = [
        (
            "bridge://observation/latest",
            "还没有观察快照（先调用 browser_observe / browser_brief）",
        ),
        (
            "bridge://debug/evidence/latest",
            "还没有调试证据（先调用 browser_debug_evidence）",
        ),
        (
            "bridge://debug/journal/latest",
            "还没有调试时间线（先调用 browser_debug_journal / browser_debug_query）",
        ),
    ];
    for (uri, expected) in cases {
        let error = registry.read(&json!(uri), now_ms()).expect_err(uri);
        assert_eq!(error.code, "E_NOT_FOUND");
        assert_eq!(error.message, expected);
    }
    let error = registry
        .read(&json!("bridge://observation/nope"), now_ms())
        .unwrap_err();
    assert_eq!(
        error.message,
        "没有缓存的 observation：nope（先调用 browser_observe / browser_brief）"
    );
    let error = registry
        .read(&json!("bridge://debug/evidence/nope"), now_ms())
        .unwrap_err();
    assert_eq!(
        error.message,
        "没有缓存的 debug-evidence：nope（先调用 browser_debug_evidence）"
    );
    let error = registry
        .read(&json!("bridge://debug/journal/nope"), now_ms())
        .unwrap_err();
    assert_eq!(
        error.message,
        "没有缓存的 debug-journal：nope（先调用 browser_debug_journal / browser_debug_query）"
    );
}

#[test]
fn known_session_ids_excludes_latest_and_archives() {
    let mut registry = registry();
    registry
        .record_tool_result("browser_observe", &json!({}), &json!({"observation": "x"}))
        .unwrap();
    registry
        .record_tool_result(
            "browser_observe",
            &json!({"session": "s2"}),
            &json!({"observation": "x"}),
        )
        .unwrap();
    registry
        .record_tool_result(
            "browser_debug_query",
            &json!({"file": "run-1.json"}),
            &json!({"events": []}),
        )
        .unwrap();
    assert_eq!(registry.known_session_ids(), vec!["s2".to_string()]);
}

#[test]
fn skill_references_are_listed_from_repo_skill_dir() {
    let registry = registry();
    let references = registry.skill_references();
    assert_eq!(references.len(), 14, "{references:?}");
    assert!(references.contains(&"environment.md".to_string()));
    assert!(references.windows(2).all(|pair| pair[0] < pair[1]));
}
