//! 订阅差量 / 覆盖 / 健康 / 流失指标（`mcp/subscription-diff.mjs` 的纯 Rust 移植）。

use serde_json::{json, Map, Value};

use crate::index::{resource_kind_of, DYNAMIC_KINDS};
use crate::time::parse_iso8601;

/// 差量/健康默认阈值。
pub const MAX_SUGGESTIONS: usize = 8;
/// 健康问题最多条数。
pub const MAX_HEALTH_ITEMS: usize = 32;
/// 从未通知且超过该时长 → idle。
pub const IDLE_AFTER_MS: u64 = 5 * 60 * 1000;
/// 订阅超过该时长 → stale。
pub const STALE_AFTER_MS: u64 = 30 * 60 * 1000;
/// 健康统计最多跟踪的订阅数。
pub const MAX_TRACKED_URIS: usize = 512;

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// 浮点数 → JSON 数字（整数形态不带 `.0`，与现有实现的 `Number` 输出一致）。
fn float_json(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn normalize_entries(input: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for item in input {
        let Some(uri) = item.get("uri").and_then(Value::as_str) else {
            continue;
        };
        let uri = uri.trim();
        if uri.is_empty() || !seen.insert(uri.to_string()) {
            continue;
        }
        out.push(json!({
            "uri": uri,
            "subscribedAt": item.get("subscribedAt").and_then(Value::as_str),
            "ageMs": item.get("ageMs").and_then(Value::as_u64),
            "notifications": item.get("notifications").and_then(Value::as_u64).unwrap_or(0),
            "lastNotifiedAt": item.get("lastNotifiedAt").and_then(Value::as_str),
        }));
    }
    out
}

/// 订阅集合差量（`diffSubscriptions`）。
pub fn diff_subscriptions(before: &[Value], after: &[Value]) -> Value {
    let previous = normalize_entries(before);
    let next = normalize_entries(after);
    let mut added: Vec<Value> = Vec::new();
    let mut kept: Vec<Value> = Vec::new();
    let mut changed: Vec<Value> = Vec::new();
    for entry in &next {
        let uri = entry["uri"].as_str().unwrap_or("");
        let old = previous
            .iter()
            .find(|item| item["uri"].as_str() == Some(uri));
        match old {
            None => added.push(json!(uri)),
            Some(old) => {
                kept.push(json!(uri));
                for field in ["notifications", "lastNotifiedAt"] {
                    if old[field] != entry[field] {
                        changed.push(json!({"uri": uri, "field": field, "from": old[field], "to": entry[field]}));
                    }
                }
            }
        }
    }
    let removed: Vec<Value> = previous
        .iter()
        .filter(|item| {
            let uri = item["uri"].as_str().unwrap_or("");
            !next.iter().any(|entry| entry["uri"].as_str() == Some(uri))
        })
        .map(|item| item["uri"].clone())
        .collect();
    let churn = added.len() + removed.len();
    json!({
        "added": added,
        "removed": removed,
        "kept": kept,
        "changed": changed,
        "counts": {
            "before": previous.len(),
            "after": next.len(),
            "added": added.len(),
            "removed": removed.len(),
            "kept": kept.len(),
            "churn": churn,
        },
        "unchanged": churn == 0 && changed.is_empty(),
    })
}

fn is_alias_uri(uri: &str) -> bool {
    let base = uri.split('?').next().unwrap_or("");
    matches!(
        base,
        "bridge://observation/latest"
            | "bridge://debug/evidence/latest"
            | "bridge://debug/journal/latest"
    )
}

fn is_dynamic_uri(uri: &str) -> bool {
    DYNAMIC_KINDS.contains(&resource_kind_of(uri))
}

/// 订阅覆盖报告（`coverageReport`）。
pub fn coverage_report(
    entries: &[Value],
    rows: &[Value],
    graph_fingerprint: Option<&str>,
) -> Value {
    let list = normalize_entries(entries);
    let subscribed: Vec<String> = list
        .iter()
        .map(|entry| entry["uri"].as_str().unwrap_or("").to_string())
        .collect();
    let row_uris: Vec<String> = rows
        .iter()
        .filter_map(|row| row.get("uri").and_then(Value::as_str))
        .map(|uri| uri.split('?').next().unwrap_or("").to_string())
        .collect();
    let dynamic_rows: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            row.get("uri")
                .and_then(Value::as_str)
                .map(is_dynamic_uri)
                .unwrap_or(false)
        })
        .collect();
    let dynamic_uris: Vec<String> = dynamic_rows
        .iter()
        .filter_map(|row| row.get("uri").and_then(Value::as_str))
        .map(|uri| uri.split('?').next().unwrap_or("").to_string())
        .collect();
    let is_subscribed = |uri: &str| subscribed.iter().any(|item| item == uri);
    let subscribed_dynamic = dynamic_uris.iter().filter(|uri| is_subscribed(uri)).count();
    let unsubscribed_dynamic: Vec<String> = dynamic_uris
        .iter()
        .filter(|uri| !is_subscribed(uri))
        .cloned()
        .collect();
    let mut static_subscriptions: Vec<String> = subscribed
        .iter()
        .filter(|uri| row_uris.contains(uri) && !dynamic_uris.contains(uri))
        .cloned()
        .collect();
    static_subscriptions.sort();
    let mut orphan_subscriptions: Vec<String> = subscribed
        .iter()
        .filter(|uri| !row_uris.contains(uri) && !is_alias_uri(uri))
        .cloned()
        .collect();
    orphan_subscriptions.sort();
    let mut by_kind = Map::new();
    for row in &dynamic_rows {
        let kind = resource_kind_of(row.get("uri").and_then(Value::as_str).unwrap_or(""));
        let count = by_kind.get(kind).and_then(Value::as_u64).unwrap_or(0);
        by_kind.insert(kind.to_string(), Value::from(count + 1));
    }
    let mut suggestions: Vec<(f64, String, &'static str)> = unsubscribed_dynamic
        .iter()
        .map(|uri| {
            let alias = is_alias_uri(uri);
            let reason = if alias {
                "latest-alias"
            } else {
                "session-scoped"
            };
            let priority = if alias {
                0.9
            } else if resource_kind_of(uri) == "observation" {
                0.8
            } else {
                0.6
            };
            (priority, uri.clone(), reason)
        })
        .collect();
    suggestions.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    suggestions.truncate(MAX_SUGGESTIONS);
    let total_dynamic = dynamic_uris.len();
    let coverage = if total_dynamic > 0 {
        round4(subscribed_dynamic as f64 / total_dynamic as f64)
    } else {
        1.0
    };
    let aliases_covered = subscribed.iter().filter(|uri| is_alias_uri(uri)).count();
    let suggestions_json: Vec<Value> = suggestions
        .into_iter()
        .map(|(priority, uri, reason)| json!({"uri": uri, "reason": reason, "priority": priority}))
        .collect();
    json!({
        "total": list.len(),
        "subscribedDynamic": subscribed_dynamic,
        "unsubscribedDynamic": unsubscribed_dynamic.len(),
        "coverage": float_json(coverage),
        "aliasesCovered": aliases_covered,
        "staticSubscriptions": static_subscriptions,
        "orphanSubscriptions": orphan_subscriptions,
        "duplicateSubscriptions": [],
        "suggestions": suggestions_json,
        "byKind": Value::Object(by_kind),
        "dynamicResources": total_dynamic,
        "graphFingerprint": graph_fingerprint,
    })
}

/// 订阅健康报告（`subscriptionHealth`）。
pub fn subscription_health(entries: &[Value], now: u64) -> Value {
    let list = normalize_entries(entries);
    let list = &list[..list.len().min(MAX_TRACKED_URIS)];
    let mut idle: Vec<String> = Vec::new();
    let mut stale: Vec<String> = Vec::new();
    let mut issues: Vec<Value> = Vec::new();
    let mut never_notified = 0usize;
    let mut notified = 0usize;
    let mut longest_idle = 0u64;
    for entry in list {
        let uri = entry["uri"].as_str().unwrap_or("");
        let age_ms = match entry.get("ageMs").and_then(Value::as_u64) {
            Some(age) => age,
            None => entry
                .get("subscribedAt")
                .and_then(Value::as_str)
                .and_then(parse_iso8601)
                .map(|at| now.saturating_sub(at))
                .unwrap_or(0),
        };
        longest_idle = longest_idle.max(age_ms);
        let notifications = entry
            .get("notifications")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if notifications > 0 {
            notified += 1;
        } else {
            never_notified += 1;
        }
        let seconds = ((age_ms as f64) / 1000.0).round() as u64;
        if notifications == 0 && age_ms >= IDLE_AFTER_MS {
            idle.push(uri.to_string());
            issues.push(json!({
                "uri": uri,
                "code": "subscription-idle",
                "message": format!("订阅 {seconds}s 未收到任何更新通知（可能资源未变化或订阅失效）"),
            }));
        } else if age_ms >= STALE_AFTER_MS {
            stale.push(uri.to_string());
            issues.push(json!({
                "uri": uri,
                "code": "subscription-stale",
                "message": format!("订阅已存在 {seconds}s，建议重新 read 校验内容"),
            }));
        }
    }
    idle.sort();
    stale.sort();
    let healthy = idle.is_empty() && stale.is_empty();
    issues.truncate(MAX_HEALTH_ITEMS);
    json!({
        "total": list.len(),
        "idle": idle,
        "stale": stale,
        "neverNotified": never_notified,
        "notified": notified,
        "longestIdleMs": longest_idle,
        "issues": issues,
        "healthy": healthy,
    })
}

/// 由订阅计数派生的 churn 指标（`churnReport`）。
pub fn churn_report(counters: &Value) -> Value {
    let pick = |name: &str| counters.get(name).and_then(Value::as_u64).unwrap_or(0);
    let subscribed = pick("subscribed");
    let unsubscribed = pick("unsubscribed");
    let evicted = pick("evicted");
    let capped = pick("capped");
    let failed = pick("failed");
    let cleared = pick("cleared");
    let churn_rate = if subscribed > 0 {
        round4((evicted + unsubscribed) as f64 / subscribed as f64)
    } else {
        0.0
    };
    let cleanup_rate = if subscribed > 0 {
        round4((unsubscribed + cleared) as f64 / subscribed as f64)
    } else {
        0.0
    };
    json!({
        "subscribed": subscribed,
        "unsubscribed": unsubscribed,
        "evicted": evicted,
        "capped": capped,
        "failed": failed,
        "cleared": cleared,
        "churnRate": float_json(churn_rate),
        "cleanupRate": float_json(cleanup_rate),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_detects_added_removed_and_changed() {
        let before = vec![
            json!({"uri": "bridge://observation/s1", "notifications": 1}),
            json!({"uri": "bridge://observation/latest"}),
        ];
        let after = vec![
            json!({"uri": "bridge://observation/s1", "notifications": 3}),
            json!({"uri": "bridge://observation/s2"}),
        ];
        let result = diff_subscriptions(&before, &after);
        assert_eq!(result["counts"]["added"], 1);
        assert_eq!(result["added"][0], "bridge://observation/s2");
        assert_eq!(result["counts"]["removed"], 1);
        assert_eq!(result["removed"][0], "bridge://observation/latest");
        assert_eq!(result["counts"]["kept"], 1);
        assert_eq!(result["changed"].as_array().unwrap().len(), 1);
        let identity = diff_subscriptions(&after, &after);
        assert_eq!(identity["unchanged"], true);
        assert_eq!(identity["counts"]["churn"], 0);
    }

    #[test]
    fn coverage_math_and_orphans() {
        let rows = vec![
            json!({"uri": "bridge://observation/latest"}),
            json!({"uri": "bridge://observation/s1"}),
            json!({"uri": "bridge://debug/journal/s1"}),
            json!({"uri": "bridge://skill/SKILL.md"}),
        ];
        let coverage = coverage_report(
            &[
                json!({"uri": "bridge://observation/s1"}),
                json!({"uri": "bridge://observation/gone"}),
            ],
            &rows,
            None,
        );
        assert_eq!(coverage["subscribedDynamic"], 1);
        assert_eq!(coverage["dynamicResources"], 3);
        assert_eq!(
            coverage["orphanSubscriptions"].as_array().unwrap(),
            &vec![json!("bridge://observation/gone")]
        );
        assert_eq!(coverage["staticSubscriptions"].as_array().unwrap().len(), 0);
        let suggestions = coverage["suggestions"].as_array().unwrap();
        assert!(suggestions
            .iter()
            .any(|item| item["uri"] == "bridge://observation/latest"));
        assert_eq!(suggestions[0]["reason"], "latest-alias");
        assert_eq!(coverage["coverage"], 0.3333);
    }

    #[test]
    fn health_thresholds() {
        let healthy = subscription_health(
            &[json!({"uri": "bridge://observation/s1", "ageMs": 1000, "notifications": 2})],
            10_000,
        );
        assert_eq!(healthy["healthy"], true);
        let idle = subscription_health(
            &[json!({"uri": "bridge://observation/s1", "ageMs": 600_000, "notifications": 0})],
            0,
        );
        assert_eq!(idle["idle"].as_array().unwrap().len(), 1);
        assert_eq!(idle["healthy"], false);
        let stale = subscription_health(
            &[json!({"uri": "bridge://observation/s1", "ageMs": 1_800_000, "notifications": 2})],
            0,
        );
        assert_eq!(stale["stale"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn churn_rates() {
        let churn = churn_report(
            &json!({"subscribed": 10, "unsubscribed": 2, "evicted": 3, "capped": 1, "failed": 0, "cleared": 0}),
        );
        assert_eq!(churn["churnRate"], 0.5);
        assert_eq!(churn["cleanupRate"], 0.2);
    }
}
