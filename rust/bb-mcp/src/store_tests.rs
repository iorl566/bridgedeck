//! `store` 单测：有界 LRU、latest 别名、etag、新鲜度字段、恢复与过期剪枝。

use super::*;
use serde_json::json;

fn meta(kind: &str, tool: Option<&str>) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("kind".to_string(), json!(kind));
    map.insert("tool".to_string(), json!(tool));
    map
}

#[test]
fn lru_evicts_oldest_and_latest_is_last_written() {
    let mut store = SnapshotStore::new("observation", 2);
    assert_eq!(store.size(), 0);
    let now = 1_700_000_000_000u64;
    store.record("a", json!({"value": 1}), meta("observation", None), now);
    store.record("b", json!({"value": 2}), meta("observation", None), now + 1);
    let refreshed = store.record("a", json!({"value": 3}), meta("observation", None), now + 2);
    assert!(refreshed.evicted.is_empty());
    let evicted = store.record("c", json!({"value": 4}), meta("observation", None), now + 3);
    assert_eq!(evicted.evicted, vec!["b".to_string()]);
    assert_eq!(store.size(), 2);
    assert!(!store.has("b"));
    assert_eq!(store.get("a").unwrap().payload["value"], 3);
    assert_eq!(store.get("latest").unwrap().key, "c");
    assert!(store.get("missing").is_none());
    assert_eq!(store.keys(), vec!["a".to_string(), "c".to_string()]);
}

#[test]
fn entry_describe_and_etag_shapes() {
    let mut store = SnapshotStore::new("observation", 4);
    let now = 1_700_000_000_000u64;
    let recorded = store.record(
        "s1",
        json!({"observation": "@e1"}),
        meta("observation", Some("browser_observe")),
        now,
    );
    let entry = &recorded.entry;
    assert_eq!(entry.at, "2023-11-14T22:13:20.000Z");
    assert_eq!(entry.age_ms(now + 5000), 5000);
    assert_eq!(entry.describe(now)["key"], "s1");
    assert_eq!(entry.describe(now)["ageMs"], 0);
    assert_eq!(entry.describe(now)["persisted"], false);
    let etag = entry.etag();
    assert!(etag.starts_with("W/\""), "{etag}");
    assert_eq!(etag.len(), 12);
    assert_eq!(etag, entry.etag(), "同内容 etag 稳定");
    let freshness = entry.freshness_meta(now + 10_000);
    assert_eq!(freshness["capturedAt"], "2023-11-14T22:13:20.000Z");
    assert_eq!(freshness["ageMs"], 10_000);
    assert_eq!(freshness["stale"], false);
    assert_eq!(freshness["freshMs"], 300_000);
    assert_eq!(freshness["etag"], etag);
    let stale = entry.freshness_meta(now + 300_001);
    assert_eq!(stale["stale"], true);
}

#[test]
fn hydrate_restores_order_and_marks_persisted() {
    let mut store = SnapshotStore::new("observation", 2);
    let now = 1_700_000_000_000u64;
    let loaded = vec![
        PersistedEntry {
            key: "s1".to_string(),
            at: iso8601(now),
            at_ms: now,
            label: "observation".to_string(),
            meta: meta("observation", None),
            payload: json!({"observation": "one"}),
            truncated: false,
        },
        PersistedEntry {
            key: "s2".to_string(),
            at: iso8601(now + 1000),
            at_ms: now + 1000,
            label: "observation".to_string(),
            meta: meta("observation", None),
            payload: json!({"observation": "two"}),
            truncated: true,
        },
    ];
    assert_eq!(store.hydrate(loaded), 2);
    assert_eq!(store.keys(), vec!["s1".to_string(), "s2".to_string()]);
    let s2 = store.get("s2").unwrap();
    assert!(s2.persisted());
    assert!(s2.persisted_truncated());
    assert_eq!(s2.freshness_meta(now + 1000)["persisted"], true);
    assert_eq!(store.get("latest").unwrap().key, "s2");
}

#[test]
fn prune_expired_uses_ttl() {
    let mut store = SnapshotStore::new("observation", 4);
    store.ttl_ms = Some(1000);
    let now = 1_700_000_000_000u64;
    store.record("a", json!({}), meta("observation", None), now);
    store.record("b", json!({}), meta("observation", None), now + 500);
    let removed = store.prune_expired(now + 1500);
    assert_eq!(removed, vec!["a".to_string()]);
    assert_eq!(store.keys(), vec!["b".to_string()]);
    assert!(store.prune_expired(now + 1500).is_empty());
}
