//! 有界快照存储（`SnapshotStore`）与快照元数据（`mcp/resources.mjs` 的纯 Rust 移植）。
//!
//! - 按 key 做 LRU（读取不改顺序，写入刷新顺序），超过上限淘汰最久未写的一条；
//! - `latest` 是存储里的特殊查询键：指向最后写入的一条（它本身也可以作为普通 key 写入）；
//! - 快照 `etag` 用 FNV-1a 32 位（十六进制）覆盖 `key|at|payload`，客户端轮询时判断变化。

use serde_json::{json, Map, Value};

use crate::time::{iso8601, now_ms, parse_iso8601};

/// 快照新鲜度窗口（毫秒）：超过该时长未更新的动态快照标记 `stale`。
pub const SNAPSHOT_FRESH_MS: u64 = 5 * 60 * 1000;

/// 一条快照。
#[derive(Debug, Clone)]
pub struct SnapshotEntry {
    /// 存储 key（会话 id / `latest` / `archive:<file>`）。
    pub key: String,
    /// 写入时间（ISO-8601 UTC）。
    pub at: String,
    /// 写入时间（毫秒）。
    pub at_ms: u64,
    /// 存储标签（observation / debug-evidence / debug-journal）。
    pub label: String,
    /// 附加元数据（kind / tool / persisted / persistedTruncated）。
    pub meta: Map<String, Value>,
    /// 快照内容。
    pub payload: Value,
}

impl SnapshotEntry {
    /// 条目年龄（毫秒；时钟回拨时钳到 0）。
    pub fn age_ms(&self, now: u64) -> u64 {
        now.saturating_sub(self.at_ms)
    }

    /// 是否从磁盘恢复。
    pub fn persisted(&self) -> bool {
        self.meta
            .get("persisted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 是否因落盘上限被截断。
    pub fn persisted_truncated(&self) -> bool {
        self.meta
            .get("persistedTruncated")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 稳定内容标识（FNV-1a 32 位，`W/"xxxxxxxx"`）。
    pub fn etag(&self) -> String {
        let payload = serde_json::to_string(&self.payload).unwrap_or_else(|_| "null".to_string());
        let text = format!("{}|{}|{}", self.key, self.at, payload);
        let mut hash: u32 = 0x811c_9dc5;
        for unit in text.encode_utf16() {
            hash ^= unit as u32;
            hash = hash.wrapping_mul(0x0100_0193);
        }
        format!("W/\"{hash:08x}\"")
    }

    /// 快照新鲜度字段（`resources/read` 的 `_meta`）。
    pub fn freshness_meta(&self, now: u64) -> Value {
        let age = self.age_ms(now);
        json!({
            "capturedAt": self.at,
            "ageMs": age,
            "stale": age > SNAPSHOT_FRESH_MS,
            "freshMs": SNAPSHOT_FRESH_MS,
            "etag": self.etag(),
            "persisted": self.persisted(),
            "persistedTruncated": self.persisted_truncated(),
        })
    }

    /// `describe()` 形状（不含 payload）。
    pub fn describe(&self, now: u64) -> Value {
        json!({
            "key": self.key,
            "at": self.at,
            "label": self.label,
            "meta": Value::Object(self.meta.clone()),
            "ageMs": self.age_ms(now),
            "persisted": self.persisted(),
        })
    }
}

/// 写入一条快照的结果。
#[derive(Debug, Clone)]
pub struct Recorded {
    /// 新写入的条目。
    pub entry: SnapshotEntry,
    /// 本次被 LRU 淘汰的 key。
    pub evicted: Vec<String>,
}

/// 有界快照存储。
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    /// 存储标签。
    pub label: String,
    /// 最多保留条数。
    pub limit: usize,
    /// 条目超过该 TTL 时在加载/剪枝中丢弃（`None` 表示不过期）。
    pub ttl_ms: Option<u64>,
    /// 按写入顺序排列（最旧在前）。
    pub entries: Vec<SnapshotEntry>,
}

impl SnapshotStore {
    /// 新建空存储。
    pub fn new(label: &str, limit: usize) -> Self {
        Self {
            label: label.to_string(),
            limit,
            ttl_ms: None,
            entries: Vec::new(),
        }
    }

    /// 写入一条快照（同 key 覆盖并刷新 LRU 顺序）。
    pub fn record(
        &mut self,
        key: &str,
        payload: Value,
        meta: Map<String, Value>,
        now: u64,
    ) -> Recorded {
        self.entries.retain(|entry| entry.key != key);
        let entry = SnapshotEntry {
            key: key.to_string(),
            at: iso8601(now),
            at_ms: now,
            label: self.label.clone(),
            meta,
            payload,
        };
        self.entries.push(entry.clone());
        let mut evicted = Vec::new();
        while self.entries.len() > self.limit {
            let oldest = self.entries.remove(0);
            evicted.push(oldest.key);
        }
        Recorded { entry, evicted }
    }

    /// 按 key 取条目；`latest` 指向最后写入的一条。
    pub fn get(&self, key: &str) -> Option<&SnapshotEntry> {
        if key == "latest" {
            return self.entries.last();
        }
        self.entries.iter().find(|entry| entry.key == key)
    }

    /// 是否存在。
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// 全部 key（写入顺序）。
    pub fn keys(&self) -> Vec<String> {
        self.entries.iter().map(|entry| entry.key.clone()).collect()
    }

    /// 条目数。
    pub fn size(&self) -> usize {
        self.entries.len()
    }

    /// 从持久化条目恢复（保持文件顺序；同 key 以文件为准）。
    pub fn hydrate(&mut self, loaded: Vec<PersistedEntry>) -> usize {
        let mut restored = 0;
        for entry in loaded {
            self.entries.retain(|existing| existing.key != entry.key);
            let mut meta = entry.meta;
            meta.insert("persisted".to_string(), Value::Bool(true));
            meta.insert(
                "persistedTruncated".to_string(),
                Value::Bool(entry.truncated),
            );
            self.entries.push(SnapshotEntry {
                key: entry.key,
                at: entry.at,
                at_ms: entry.at_ms,
                label: entry.label,
                meta,
                payload: entry.payload,
            });
            restored += 1;
        }
        while self.entries.len() > self.limit {
            self.entries.remove(0);
        }
        restored
    }

    /// 丢弃超过 TTL 的条目，返回被丢弃的 key。
    pub fn prune_expired(&mut self, now: u64) -> Vec<String> {
        let Some(ttl) = self.ttl_ms else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        self.entries.retain(|entry| {
            let keep = now.saturating_sub(entry.at_ms) <= ttl;
            if !keep {
                removed.push(entry.key.clone());
            }
            keep
        });
        removed
    }
}

/// 持久化恢复出来的一条（尚未附加 persisted 标记）。
#[derive(Debug, Clone)]
pub struct PersistedEntry {
    /// 存储 key。
    pub key: String,
    /// ISO 时间戳。
    pub at: String,
    /// 毫秒时间戳。
    pub at_ms: u64,
    /// 存储标签。
    pub label: String,
    /// 附加元数据。
    pub meta: Map<String, Value>,
    /// 快照内容（可能被截断为 preview 包装）。
    pub payload: Value,
    /// 是否因上限被截断。
    pub truncated: bool,
}

/// 当前毫秒时间（测试注入用）。
pub fn current_ms() -> u64 {
    now_ms()
}

/// 解析快照时间：优先 `at` 字段。
pub fn parse_at(text: &str) -> Option<u64> {
    parse_iso8601(text)
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
