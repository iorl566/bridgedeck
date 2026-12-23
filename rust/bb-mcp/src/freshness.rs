//! 资源快照新鲜度分级（`mcp/resource-freshness.mjs` 的纯 Rust 移植）。
//!
//! 窗口固定为默认值（fresh 5 分钟 / recent 30 分钟 / expired 2 小时），与现有实现
//! 在 server 派生路径上的行为一致；`BB_MCP_FRESH_MS` 只影响模块级直接调用。

use serde_json::{json, Map, Value};

use crate::time::{iso8601, parse_iso8601};

/// 默认窗口（毫秒）。
pub const FRESH_MS: u64 = 5 * 60 * 1000;
/// recent 窗口。
pub const RECENT_MS: u64 = 30 * 60 * 1000;
/// expired 窗口。
pub const EXPIRED_MS: u64 = 120 * 60 * 1000;

/// 状态集合（顺序与现有实现一致）。
pub const STATES: [&str; 6] = ["fresh", "recent", "stale", "expired", "static", "unknown"];

/// 状态 → 建议动作。
pub fn action_for(state: &str) -> &'static str {
    match state {
        "fresh" | "static" => "use",
        "recent" => "revalidate",
        "stale" => "refresh",
        _ => "recollect",
    }
}

/// 状态 → 一句可读建议。
pub fn hint_for(state: &str) -> &'static str {
    match state {
        "fresh" => "快照新鲜：可直接使用",
        "recent" => "快照较新但已过新鲜窗口：可读，动作前建议复核",
        "stale" => "快照已过期（仍可读）：先用 browser_observe 复核再决策",
        "expired" => "快照超过 TTL：视为无数据，重新采集",
        "static" => "静态资源：不随会话变化，不需要复核",
        _ => "没有可用的 capturedAt：按“无数据”处理，重新采集",
    }
}

/// 单个快照的分级结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// 状态（fresh/recent/stale/expired/static/unknown）。
    pub state: &'static str,
    /// 建议动作。
    pub action: &'static str,
    /// 可读建议。
    pub hint: &'static str,
    /// 采集时间原文。
    pub captured_at: Option<String>,
    /// 年龄（毫秒）。
    pub age_ms: Option<u64>,
}

/// 单个快照的新鲜度分级。
pub fn classify(captured_at: Option<&str>, kind: Option<&str>, now: u64) -> Classification {
    let static_kind = kind
        .map(|kind| !matches!(kind, "observation" | "evidence" | "journal"))
        .unwrap_or(false);
    let timestamp = captured_at.and_then(parse_iso8601);
    let captured = captured_at.map(str::to_string);
    if static_kind {
        return Classification {
            state: "static",
            action: "use",
            hint: hint_for("static"),
            captured_at: captured,
            age_ms: timestamp.map(|at| now.saturating_sub(at)),
        };
    }
    let Some(timestamp) = timestamp else {
        return Classification {
            state: "unknown",
            action: "recollect",
            hint: hint_for("unknown"),
            captured_at: captured,
            age_ms: None,
        };
    };
    let age_ms = now.saturating_sub(timestamp);
    let state = if age_ms <= FRESH_MS {
        "fresh"
    } else if age_ms <= RECENT_MS {
        "recent"
    } else if age_ms <= EXPIRED_MS {
        "stale"
    } else {
        "expired"
    };
    Classification {
        state,
        action: action_for(state),
        hint: hint_for(state),
        captured_at: captured,
        age_ms: Some(age_ms),
    }
}

/// 一条用于汇总的新鲜度条目。
#[derive(Debug, Clone)]
pub struct FreshnessEntry {
    /// 资源 URI（可能带查询串）。
    pub uri: String,
    /// 资源种类。
    pub kind: String,
    /// 采集时间（ISO）。
    pub captured_at: Option<String>,
    /// 年龄（毫秒）。
    pub age_ms: Option<u64>,
    /// 是否从磁盘恢复。
    pub persisted: bool,
    /// 内容 etag。
    pub etag: Option<String>,
    /// 分级状态。
    pub state: &'static str,
    /// 建议动作。
    pub action: &'static str,
}

/// 从一条 `(uri, kind, captured_at)` 构造条目并分级。
pub fn entry_for(
    uri: &str,
    kind: &str,
    captured_at: Option<&str>,
    persisted: bool,
    etag: Option<String>,
    now: u64,
) -> FreshnessEntry {
    let classification = classify(captured_at, Some(kind), now);
    FreshnessEntry {
        uri: uri.to_string(),
        kind: kind.to_string(),
        captured_at: classification.captured_at,
        age_ms: classification.age_ms,
        persisted,
        etag,
        state: classification.state,
        action: classification.action,
    }
}

/// 新鲜度汇总（`summarizeFreshness`；resources/list 的 `_meta.freshness`）。
pub fn summarize(entries: &[FreshnessEntry], now: u64) -> Value {
    let mut by_state = Map::new();
    for state in STATES {
        by_state.insert(state.to_string(), Value::from(0u64));
    }
    let mut stale: Vec<String> = Vec::new();
    let mut expired: Vec<String> = Vec::new();
    let mut oldest_age: Option<u64> = None;
    let mut newest_at: Option<u64> = None;
    let mut dynamic = 0usize;
    for entry in entries {
        let (state, captured_at, age_ms) = if entry.state.is_empty() {
            let classification = classify(entry.captured_at.as_deref(), Some(&entry.kind), now);
            (
                classification.state,
                classification.captured_at,
                classification.age_ms,
            )
        } else {
            (entry.state, entry.captured_at.clone(), entry.age_ms)
        };
        let count = by_state.get(state).and_then(Value::as_u64).unwrap_or(0);
        by_state.insert(state.to_string(), Value::from(count + 1));
        if state == "stale" {
            stale.push(entry.uri.clone());
        }
        if state == "expired" {
            expired.push(entry.uri.clone());
        }
        if let Some(age) = age_ms {
            oldest_age = Some(oldest_age.map_or(age, |current| current.max(age)));
        }
        if let Some(at) = captured_at.as_deref().and_then(parse_iso8601) {
            newest_at = Some(newest_at.map_or(at, |current| current.max(at)));
        }
        if matches!(entry.kind.as_str(), "observation" | "evidence" | "journal") {
            dynamic += 1;
        }
    }
    json!({
        "windows": {"freshMs": FRESH_MS, "recentMs": RECENT_MS, "expiredMs": EXPIRED_MS, "source": "default"},
        "total": entries.len(),
        "byState": Value::Object(by_state),
        "stale": stale,
        "expired": expired,
        "oldestAgeMs": oldest_age,
        "newestCapturedAt": newest_at.map(iso8601),
        "dynamicResources": dynamic,
    })
}

/// 新鲜度能力快照（initialize 的 `experimental["browser-bridge/snapshots"].freshness`）。
pub fn snapshot() -> Value {
    json!({
        "states": STATES,
        "actions": {
            "fresh": "use",
            "recent": "revalidate",
            "stale": "refresh",
            "expired": "recollect",
            "static": "use",
            "unknown": "recollect"
        },
        "windows": {"freshMs": FRESH_MS, "recentMs": RECENT_MS, "expiredMs": EXPIRED_MS, "source": "default"},
        "env": "BB_MCP_FRESH_MS",
        "readMetaKey": "browser-bridge/freshness",
        "listMetaKey": "browser-bridge/resources",
        "staticKinds": ["skill-main", "skill-reference", "update-state", "protocol-summary"],
        "dynamicKinds": ["observation", "evidence", "journal"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::iso8601;

    #[test]
    fn classify_static_and_dynamic_states() {
        let now = 1_000_000_000u64;
        let static_result = classify(None, Some("skill-main"), now);
        assert_eq!(static_result.state, "static");
        assert_eq!(static_result.action, "use");
        assert_eq!(static_result.hint, hint_for("static"));

        let unknown = classify(None, Some("observation"), now);
        assert_eq!(unknown.state, "unknown");
        assert_eq!(unknown.action, "recollect");

        let fresh = classify(Some(&iso8601(now - 1000)), Some("observation"), now);
        assert_eq!(fresh.state, "fresh");
        assert_eq!(fresh.age_ms, Some(1000));
        let recent = classify(Some(&iso8601(now - 10 * 60 * 1000)), Some("evidence"), now);
        assert_eq!(recent.state, "recent");
        let stale = classify(Some(&iso8601(now - 40 * 60 * 1000)), Some("journal"), now);
        assert_eq!(stale.state, "stale");
        let expired = classify(Some(&iso8601(now - 130 * 60 * 1000)), Some("journal"), now);
        assert_eq!(expired.state, "expired");
    }

    #[test]
    fn summarize_counts_states_and_dynamic() {
        let now = 1_000_000_000u64;
        let entries = vec![
            entry_for(
                "bridge://observation/s1",
                "observation",
                Some(&iso8601(now - 1000)),
                false,
                None,
                now,
            ),
            entry_for(
                "bridge://debug/journal/s1",
                "journal",
                Some(&iso8601(now - 40 * 60 * 1000)),
                true,
                None,
                now,
            ),
        ];
        let summary = summarize(&entries, now);
        assert_eq!(summary["total"], 2);
        assert_eq!(summary["byState"]["fresh"], 1);
        assert_eq!(summary["byState"]["stale"], 1);
        assert_eq!(summary["byState"]["expired"], 0);
        assert_eq!(summary["dynamicResources"], 2);
        assert_eq!(summary["stale"][0], "bridge://debug/journal/s1");
        assert_eq!(summary["oldestAgeMs"], 40 * 60 * 1000);
        assert_eq!(summary["windows"]["freshMs"], 300_000);
        assert_eq!(summary["newestCapturedAt"], iso8601(now - 1000));
    }
}
