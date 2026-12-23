//! `subscriptions` 单测：幂等、上限淘汰、关闭态、推送批次与白名单元数据。

use super::*;
use serde_json::json;

fn registry(limits: SubscriptionLimits) -> SubscriptionRegistry {
    SubscriptionRegistry::new(limits)
}

#[test]
fn subscribe_is_idempotent_and_unsubscribe_is_tolerant() {
    let mut subs = registry(SubscriptionLimits::default());
    let first = subs.subscribe("bridge://protocol/summary").unwrap();
    assert_eq!(first["added"], true);
    assert_eq!(first["enabled"], true);
    assert_eq!(first["count"], 1);
    assert_eq!(first["max"], 256);
    assert!(first["subscribedAt"].is_string());
    let again = subs.subscribe("  bridge://protocol/summary  ").unwrap();
    assert_eq!(again["added"], false);
    assert!(again["subscribedAt"].is_string());
    assert_eq!(subs.counters.duplicate_subscribes, 1);

    let removed = subs.unsubscribe("bridge://protocol/summary").unwrap();
    assert_eq!(removed["found"], true);
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["count"], 0);
    let missing = subs.unsubscribe("bridge://observation/never").unwrap();
    assert_eq!(missing["found"], false);
    assert_eq!(missing["removed"], false);
    assert_eq!(subs.counters.subscribed, 1);
    assert_eq!(subs.counters.unsubscribed, 1);
}

#[test]
fn cap_evicts_oldest_and_reports_it() {
    let mut subs = registry(SubscriptionLimits {
        max_subscriptions: 2,
        ..SubscriptionLimits::default()
    });
    subs.subscribe("bridge://observation/s1").unwrap();
    subs.subscribe("bridge://observation/s2").unwrap();
    let third = subs.subscribe("bridge://observation/s3").unwrap();
    assert_eq!(third["evicted"], "bridge://observation/s1");
    assert_eq!(third["count"], 2);
    assert_eq!(subs.size(), 2);
    assert_eq!(subs.counters.evicted, 1);
    let uris: Vec<String> = subs
        .list()
        .iter()
        .filter_map(|entry| entry["uri"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        uris,
        vec!["bridge://observation/s2", "bridge://observation/s3"]
    );
}

#[test]
fn disabled_registry_does_not_pretend_success() {
    let mut subs = registry(SubscriptionLimits {
        enabled: false,
        ..SubscriptionLimits::default()
    });
    let report = subs.subscribe("bridge://protocol/summary").unwrap();
    assert_eq!(report["added"], false);
    assert_eq!(report["enabled"], false);
    let (messages, report) =
        subs.notify_updated(&["bridge://protocol/summary".to_string()], &json!({}));
    assert!(messages.is_empty());
    assert_eq!(report["updated"], 0);
    assert_eq!(report["enabled"], false);
}

#[test]
fn notify_only_targets_subscribed_uris_and_dedupes_batch() {
    let mut subs = registry(SubscriptionLimits::default());
    subs.subscribe("bridge://observation/s1").unwrap();
    subs.subscribe("bridge://observation/latest").unwrap();
    let uris = vec![
        "bridge://observation/s1".to_string(),
        "bridge://observation/s1".to_string(),
        "bridge://observation/other".to_string(),
        "bridge://observation/latest".to_string(),
    ];
    let detail = json!({
        "action": "record",
        "kind": "observation",
        "key": "s1",
        "tool": "browser_observe",
        "uris": uris,
        "evicted": [],
        "at": "2026-12-23T00:00:00.000Z",
    });
    let (messages, report) = subs.notify_updated(&uris, &detail);
    assert_eq!(report["updated"], 2);
    assert_eq!(
        report["skipped"], 1,
        "去重后的重复项不计跳过；未订阅的 other 计 1"
    );
    assert_eq!(report["capped"], 0);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["method"], "notifications/resources/updated");
    assert_eq!(messages[0]["params"]["uri"], "bridge://observation/s1");
    let meta = &messages[0]["params"]["_meta"]["browser-bridge/resource-update"];
    assert_eq!(meta["action"], "record");
    assert_eq!(meta["kind"], "observation");
    assert_eq!(meta["key"], "s1");
    assert_eq!(meta["tool"], "browser_observe");
    assert_eq!(meta["at"], "2026-12-23T00:00:00.000Z");
    assert_eq!(meta["sequence"], 1);
    assert_eq!(
        messages[1]["params"]["_meta"]["browser-bridge/resource-update"]["sequence"],
        2
    );
    assert_eq!(subs.counters.notifications, 2);
    assert_eq!(subs.counters.skipped_unsubscribed, 1);
}

#[test]
fn batch_cap_reports_capped_count() {
    let mut subs = registry(SubscriptionLimits {
        max_notifications_per_update: 1,
        ..SubscriptionLimits::default()
    });
    subs.subscribe("bridge://observation/s1").unwrap();
    subs.subscribe("bridge://observation/s2").unwrap();
    let (messages, report) = subs.notify_updated(
        &[
            "bridge://observation/s1".to_string(),
            "bridge://observation/s2".to_string(),
        ],
        &json!({}),
    );
    assert_eq!(messages.len(), 1);
    assert_eq!(report["capped"], 1);
    assert_eq!(subs.counters.capped, 1);
}

#[test]
fn uri_normalization_rejects_bad_input() {
    let subs = registry(SubscriptionLimits::default());
    assert_eq!(subs.normalize_uri("  bridge://x  ").unwrap(), "bridge://x");
    assert!(subs.normalize_uri("   ").is_err());
    assert!(subs.normalize_uri("bridge://x\u{0001}").is_err());
    let long = "bridge://".to_string() + &"x".repeat(2100);
    let error = subs.normalize_uri(&long).unwrap_err();
    assert_eq!(error.code, "E_BAD_ARG");
    assert!(error.message.contains("2048"));
}

#[test]
fn clear_and_stats_reflect_state() {
    let mut subs = registry(SubscriptionLimits::default());
    subs.subscribe("bridge://observation/s1").unwrap();
    let cleared = subs.clear("shutdown");
    assert_eq!(cleared["cleared"], 1);
    assert_eq!(cleared["count"], 0);
    assert_eq!(subs.counters.cleared, 1);
    let stats = subs.stats();
    assert_eq!(stats["active"], 0);
    assert_eq!(stats["enabled"], true);
    assert_eq!(stats["notification"], "notifications/resources/updated");
    assert_eq!(stats["limits"]["maxSubscriptions"], 256);
    let info = subs.info();
    assert_eq!(info["uriScoped"], true);
    assert_eq!(info["cleanupOnDisconnect"], true);
    assert_eq!(info["maxNotificationsPerUpdate"], 64);
    assert_eq!(info["counters"]["cleared"], 1);
}
