//! `uri` 单测：对应 `tests/unit/mcp-resources.test.mjs` / `mcp-resource-paging.test.mjs`。

use super::*;

#[test]
fn parse_skill_and_snapshot_uris() {
    let main = parse_resource_uri("bridge://skill/SKILL.md").unwrap();
    assert_eq!(main.kind, ResourceKind::SkillMain);
    assert_eq!(main.key.as_deref(), Some("SKILL.md"));
    assert!(!main.paging.paged);

    let reference = parse_resource_uri("bridge://skill/references/environment.md").unwrap();
    assert_eq!(reference.kind, ResourceKind::SkillReference);
    assert_eq!(reference.key.as_deref(), Some("environment.md"));

    let observation = parse_resource_uri("bridge://observation/s1").unwrap();
    assert_eq!(observation.kind, ResourceKind::Observation);
    assert_eq!(observation.key.as_deref(), Some("s1"));

    let paged = parse_resource_uri("bridge://observation/s1?limit=100&cursor=5").unwrap();
    assert!(paged.paging.paged);
    assert_eq!(paged.paging.offset, 5);
    assert_eq!(paged.paging.limit, 100);

    let offset = parse_resource_uri("bridge://debug/evidence/s2?offset=3").unwrap();
    assert_eq!(offset.kind, ResourceKind::Evidence);
    assert_eq!(offset.key.as_deref(), Some("s2"));
    assert_eq!(offset.paging.offset, 3);
    assert_eq!(offset.paging.limit, DEFAULT_PAGE_CHARS);

    let journal = parse_resource_uri("bridge://debug/journal/latest").unwrap();
    assert_eq!(journal.kind, ResourceKind::Journal);
    assert_eq!(journal.key.as_deref(), Some("latest"));

    assert_eq!(
        parse_resource_uri("bridge://protocol/summary")
            .unwrap()
            .kind,
        ResourceKind::ProtocolSummary
    );
    assert_eq!(
        parse_resource_uri("bridge://update/state").unwrap().kind,
        ResourceKind::UpdateState
    );
}

#[test]
fn paging_query_defaults_and_aliases() {
    assert_eq!(
        parse_paging_query("", "x").unwrap(),
        Paging {
            paged: false,
            offset: 0,
            limit: DEFAULT_PAGE_CHARS,
            limit_specified: false
        }
    );
    assert_eq!(
        parse_paging_query("limit=5", "x").unwrap(),
        Paging {
            paged: true,
            offset: 0,
            limit: 5,
            limit_specified: true
        }
    );
    assert_eq!(
        parse_paging_query("cursor=9", "x").unwrap(),
        Paging {
            paged: true,
            offset: 9,
            limit: DEFAULT_PAGE_CHARS,
            limit_specified: false
        }
    );
}

#[test]
fn parse_rejects_bad_uris_with_node_codes() {
    let bad: &[(&str, &str)] = &[
        ("http://example.com/x", "E_BAD_ARG"),
        ("bridge://unknown/thing", "E_NOT_FOUND"),
        ("bridge://debug/journal", "E_NOT_FOUND"),
        ("bridge://debug/nope/s1", "E_NOT_FOUND"),
        ("bridge://observation/", "E_NOT_FOUND"),
        ("bridge://observation/s1?limit=0", "E_BAD_ARG"),
        ("bridge://observation/s1?limit=65537", "E_BAD_ARG"),
        ("bridge://observation/s1?limit=abc", "E_BAD_ARG"),
        ("bridge://observation/s1?cursor=-1", "E_BAD_ARG"),
        ("bridge://observation/s1?offset=1&cursor=2", "E_BAD_ARG"),
        ("bridge://observation/s1?nope=1", "E_BAD_ARG"),
        ("bridge://observation/s1?limit=1&limit=2", "E_BAD_ARG"),
        (
            "bridge://skill/references/..%2F..%2Fpackage.json",
            "E_BAD_ARG",
        ),
        ("bridge://skill/references/..%5Cpackage.json", "E_BAD_ARG"),
        ("bridge://skill/other.md", "E_NOT_FOUND"),
    ];
    for (uri, code) in bad {
        let error = parse_resource_uri(uri).expect_err(uri);
        assert_eq!(error.code, *code, "{uri} → {}", error.message);
    }
    // 大小写不敏感的 .MD 仍合法（Node 正则带 i）。
    assert!(parse_resource_uri("bridge://skill/references/ENVIRONMENT.MD").is_ok());
}

#[test]
fn whole_text_truncates_at_byte_limit_with_marker() {
    let huge = "x".repeat(MAX_RESOURCE_BYTES + 1024);
    let result = page_resource_text(&huge, None, "bridge://observation/big").unwrap();
    assert!(result.text.len() <= MAX_RESOURCE_BYTES + 200);
    assert!(result.text.ends_with("请用 CLI 读取完整内容。"));
    assert_eq!(result.meta["truncatedBytes"], true);
    assert_eq!(result.meta["paged"], false);
    assert_eq!(result.meta["returnedChars"], MAX_RESOURCE_BYTES + 1024);
}

#[test]
fn paging_slices_and_reports_meta() {
    let text = "a".repeat(10);
    let paged = page_resource_text(
        &text,
        Some(Paging {
            paged: true,
            offset: 3,
            limit: 4,
            limit_specified: true,
        }),
        "bridge://protocol/summary?limit=4&cursor=3",
    )
    .unwrap();
    assert_eq!(
        paged.text,
        "aaaa\n\n…[paged] 本段字符 3–7 / 10；续读 bridge://protocol/summary?limit=4&cursor=7"
    );
    assert_eq!(paged.meta["hasMore"], true);
    assert_eq!(paged.meta["nextCursor"], "7");
    assert_eq!(
        paged.meta["nextUri"],
        "bridge://protocol/summary?limit=4&cursor=7"
    );
    assert_eq!(paged.meta["returnedChars"], 4);

    // 最后一页：无续读标记。
    let last = page_resource_text(
        &text,
        Some(Paging {
            paged: true,
            offset: 8,
            limit: 4,
            limit_specified: true,
        }),
        "bridge://protocol/summary?limit=4&cursor=8",
    )
    .unwrap();
    assert_eq!(last.text, "aa");
    assert_eq!(last.meta["hasMore"], false);
    assert_eq!(last.meta["nextCursor"], serde_json::Value::Null);
    assert_eq!(last.meta["nextUri"], serde_json::Value::Null);

    // offset 越界。
    let error = page_resource_text(
        &text,
        Some(Paging {
            paged: true,
            offset: 99,
            limit: 4,
            limit_specified: true,
        }),
        "bridge://protocol/summary?limit=4&cursor=99",
    )
    .unwrap_err();
    assert_eq!(error.code, "E_BAD_ARG");
    assert!(error.message.contains("超过内容长度 10"));
}

#[test]
fn utf16_slicing_matches_js_units() {
    let text = "a😀b"; // UTF-16: a, high, low, b → 4 units
    assert_eq!(utf16_len(text), 4);
    assert_eq!(utf16_slice(text, 0, 2), "a\u{FFFD}");
    assert_eq!(utf16_slice(text, 0, 1), "a");
    assert_eq!(utf16_slice(text, 2, 4), "\u{FFFD}b");
}

#[test]
fn encode_uri_component_matches_js_rules() {
    assert_eq!(encode_uri_component("s-fake"), "s-fake");
    assert_eq!(
        encode_uri_component("archive:run-7.json"),
        "archive%3Arun-7.json"
    );
    assert_eq!(encode_uri_component("a b/c"), "a%20b%2Fc");
    assert_eq!(encode_uri_component("测"), "%E6%B5%8B");
}

#[test]
fn decode_component_rejects_bad_percent() {
    assert_eq!(
        decode_component("..%2F..%2Fpackage.json", "u").unwrap(),
        "../../package.json"
    );
    assert!(decode_component("%zz", "u").is_err());
    assert!(decode_component("%E6%B5", "u").is_err());
}
