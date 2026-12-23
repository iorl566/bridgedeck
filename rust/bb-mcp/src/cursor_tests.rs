//! `cursor` 单测：与 `tests/unit/mcp-cursor.test.mjs` 的语义逐条对应。

use super::*;
use serde_json::json;

fn text(value: &str) -> Value {
    Value::String(value.to_string())
}

#[test]
fn normalize_limit_defaults_and_bounds() {
    assert_eq!(normalize_limit(None, 50, 200).unwrap(), 50);
    assert_eq!(normalize_limit(Some(&Value::Null), 50, 200).unwrap(), 50);
    assert_eq!(normalize_limit(Some(&text("")), 50, 200).unwrap(), 50);
    assert_eq!(normalize_limit(Some(&json!(7)), 50, 200).unwrap(), 7);
    assert_eq!(normalize_limit(Some(&text(" 12 ")), 50, 200).unwrap(), 12);
    assert_eq!(normalize_limit(Some(&json!(200)), 50, 200).unwrap(), 200);
    for bad in [json!(0), json!(-1), json!(2.5), json!(201), text("abc")] {
        let error = normalize_limit(Some(&bad), 50, 200).expect_err("应拒绝");
        assert_eq!(error.code, "E_BAD_ARG");
    }
    let error = normalize_limit(Some(&json!(201)), 50, 200).unwrap_err();
    assert!(error.message.contains("最大 200"), "{}", error.message);
}

#[test]
fn cursor_roundtrip_and_opacity() {
    let cursor = encode_cursor(75, "resources").unwrap();
    assert_eq!(cursor, "bb1.resources.23");
    assert_eq!(decode_cursor(&cursor, "resources").unwrap(), 75);
    assert_eq!(encode_cursor(0, "prompts").unwrap(), "bb1.prompts.0");
    assert_eq!(decode_cursor("bb1.prompts.0", "prompts").unwrap(), 0);
}

#[test]
fn cursor_rejects_bad_shapes() {
    for (cursor, label, needle) in [
        ("", "resources", "非空字符串"),
        ("garbage", "resources", "格式非法"),
        ("bb2.resources.0", "resources", "版本不匹配"),
        ("bb1.prompts.0", "resources", "不能用于"),
        ("bb1.resources.XYZ", "resources", "偏移非法"),
        ("bb1.resources.", "resources", "偏移非法"),
    ] {
        let error = decode_cursor(cursor, label).expect_err(cursor);
        assert_eq!(error.code, "E_BAD_ARG");
        assert!(
            error.message.contains(needle),
            "{cursor} → {}",
            error.message
        );
    }
    assert!(assert_label("Resources").is_err());
    assert!(assert_label("a".repeat(33).as_str()).is_err());
    assert!(assert_label("resources-1").is_ok());
}

#[test]
fn paginate_first_middle_last_and_defaults() {
    let items: Vec<usize> = (0..5).collect();
    let first = paginate(&items, None, Some(&json!(2)), "resources", 50, 200).unwrap();
    assert_eq!(first.page, vec![0, 1]);
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("bb1.resources.2"));

    let second = paginate(
        &items,
        Some(&text("bb1.resources.2")),
        Some(&json!(2)),
        "resources",
        50,
        200,
    )
    .unwrap();
    assert_eq!(second.page, vec![2, 3]);
    assert_eq!(second.offset, 2);

    let last = paginate(
        &items,
        Some(&text("bb1.resources.4")),
        Some(&json!(2)),
        "resources",
        50,
        200,
    )
    .unwrap();
    assert_eq!(last.page, vec![4]);
    assert!(!last.has_more);
    assert_eq!(last.next_cursor, None);

    // 默认上限 50：无 limit 时不截断 5 条。
    let all = paginate(&items, None, None, "resources", 50, 200).unwrap();
    assert_eq!(all.page.len(), 5);
    assert_eq!(all.limit, 50);
    assert!(!all.has_more);

    // 越界游标：空页、不报错。
    let beyond = paginate(
        &items,
        Some(&text("bb1.resources.99")),
        None,
        "resources",
        50,
        200,
    )
    .unwrap();
    assert!(beyond.page.is_empty());
    assert!(!beyond.has_more);

    // 空集合。
    let empty: Vec<usize> = Vec::new();
    let page = paginate(&empty, None, None, "prompts", 50, 200).unwrap();
    assert_eq!(page.total, 0);
    assert!(!page.has_more);
}

#[test]
fn filter_rows_matches_query_kind_and_mime() {
    let rows = vec![
        json!({"uri": "bridge://skill/SKILL.md", "name": "技能主文档", "mimeType": "text/markdown"}),
        json!({"uri": "bridge://protocol/summary", "name": "protocol-summary", "mimeType": "application/json"}),
    ];
    assert_eq!(filter_rows(&rows, Some("PROTOCOL"), None, None).len(), 1);
    assert_eq!(filter_rows(&rows, Some("技能"), None, None).len(), 1);
    assert_eq!(filter_rows(&rows, None, Some("skill-main"), None).len(), 0);
    assert_eq!(
        filter_rows(&rows, None, None, Some("text/markdown")).len(),
        1
    );
    assert_eq!(
        filter_rows(&rows, None, None, Some("APPLICATION/JSON")).len(),
        1
    );
    assert_eq!(filter_rows(&rows, Some("zzz"), None, None).len(), 0);
    // 空过滤条件视为不过滤。
    assert_eq!(filter_rows(&rows, Some(""), Some(""), Some("")).len(), 2);
}

#[test]
fn page_meta_matches_node_shape() {
    let items: Vec<usize> = (0..5).collect();
    let page = paginate(&items, None, Some(&json!(2)), "resources", 50, 200).unwrap();
    let meta = paging_meta(&page);
    assert_eq!(meta["total"], 5);
    assert_eq!(meta["returned"], 2);
    assert_eq!(meta["limit"], 2);
    assert_eq!(meta["hasMore"], true);
    assert_eq!(meta["nextCursor"], "bb1.resources.2");
    assert_eq!(meta["cursorParam"], "cursor");
    assert_eq!(meta["defaultLimit"], 50);
    assert_eq!(meta["maxLimit"], 200);
}

#[test]
fn cursor_snapshot_matches_declared_capability() {
    let snap = cursor_snapshot();
    assert_eq!(snap["supported"], true);
    assert_eq!(snap["version"], "bb1");
    assert_eq!(snap["defaultLimit"], 50);
    assert_eq!(snap["maxLimit"], 200);
    assert_eq!(snap["maxCursorLength"], 512);
    assert_eq!(snap["opaque"], true);
    assert_eq!(snap["labelScoped"], true);
    let methods = snap["methods"].as_array().expect("methods");
    assert_eq!(methods.len(), 3);
    assert!(methods.iter().any(|item| item == "prompts/list"));
}
