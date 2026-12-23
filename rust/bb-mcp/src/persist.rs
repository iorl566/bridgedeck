//! 快照磁盘持久化（`mcp/snapshots.mjs` 的纯 Rust 移植，简化版）。
//!
//! 目录固定为 `BB_HOME/mcp-snapshots`（`BB_MCP_SNAPSHOT_DIR` 可覆盖）；每个存储一个
//! `<label>.json`；写入走“同目录临时文件 → rename”的原子替换；过期条目在读写时丢弃；
//! 单条超过 `maxEntryBytes` 时只保留可读预览；整文件超过 `maxTotalBytes` 时淘汰最旧条目。
//!
//! 与现有实现相比，这里不实现跨进程 `.lock` 文件锁（并发写退化为 last-writer-wins），
//! 也不做目录级 sweep；这些差异记录在审计文档里。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::store::{PersistedEntry, SnapshotEntry, SNAPSHOT_FRESH_MS};
use crate::time::{iso8601, parse_iso8601};

/// 磁盘快照默认上限。
pub const DEFAULT_TTL_MS: u64 = 24 * 60 * 60 * 1000;
/// 整文件默认上限。
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
/// 单条默认上限。
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 192 * 1024;
/// 清理间隔默认值。
pub const DEFAULT_CLEANUP_INTERVAL_MS: u64 = 60 * 1000;

/// 快照持久化上限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotLimits {
    /// 条目 TTL。
    pub ttl_ms: u64,
    /// 整文件上限。
    pub max_total_bytes: u64,
    /// 单条上限。
    pub max_entry_bytes: u64,
    /// 清理间隔（仅声明，不参与写入）。
    pub cleanup_interval_ms: u64,
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            ttl_ms: DEFAULT_TTL_MS,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            cleanup_interval_ms: DEFAULT_CLEANUP_INTERVAL_MS,
        }
    }
}

impl SnapshotLimits {
    /// 从环境变量解析（非法值回退默认）。
    pub fn from_env() -> Self {
        let defaults = Self::default();
        Self {
            ttl_ms: crate::config::positive_int(
                crate::config::env_value("BB_MCP_SNAPSHOT_TTL_MS").as_deref(),
                defaults.ttl_ms,
            ),
            max_total_bytes: crate::config::positive_int(
                crate::config::env_value("BB_MCP_SNAPSHOT_MAX_BYTES").as_deref(),
                defaults.max_total_bytes,
            ),
            max_entry_bytes: crate::config::positive_int(
                crate::config::env_value("BB_MCP_SNAPSHOT_ENTRY_BYTES").as_deref(),
                defaults.max_entry_bytes,
            ),
            cleanup_interval_ms: crate::config::positive_int(
                crate::config::env_value("BB_MCP_SNAPSHOT_CLEANUP_MS").as_deref(),
                defaults.cleanup_interval_ms,
            ),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "ttlMs": self.ttl_ms,
            "maxTotalBytes": self.max_total_bytes,
            "maxEntryBytes": self.max_entry_bytes,
            "cleanupIntervalMs": self.cleanup_interval_ms,
            "tmpMaxAgeMs": 5 * 60 * 1000,
        })
    }
}

/// 一次加载的结果。
#[derive(Debug, Clone, Default)]
pub struct LoadOutcome {
    /// 未过期的条目。
    pub entries: Vec<PersistedEntry>,
    /// 因 TTL 丢弃的条目数。
    pub expired: usize,
    /// 文件损坏（无法解析/版本不符）。
    pub corrupt: bool,
}

/// 一次保存的结果。
#[derive(Debug, Clone, Default)]
pub struct SaveOutcome {
    /// 写入字节数。
    pub bytes: usize,
    /// 写入条目数。
    pub entries: usize,
    /// 丢弃的过期条目数。
    pub dropped_expired: usize,
    /// 因整文件上限丢弃的条目数。
    pub dropped_for_size: usize,
    /// 被截断的条目数。
    pub truncated_entries: usize,
    /// 失败原因。
    pub error: Option<String>,
}

/// 快照持久化句柄。
#[derive(Debug, Clone)]
pub struct Persistence {
    /// 快照目录。
    pub dir: PathBuf,
    /// 上限。
    pub limits: SnapshotLimits,
    /// 是否开启写入。
    pub enabled: bool,
    /// 最近一次成功写入摘要。
    pub last_save: Option<Value>,
    /// 最近一次错误。
    pub last_error: Option<String>,
    /// 最近一次写入文件路径。
    pub last_save_path: Option<PathBuf>,
}

impl Persistence {
    /// 新建句柄。
    pub fn new(dir: PathBuf, limits: SnapshotLimits, enabled: bool) -> Self {
        Self {
            dir,
            limits,
            enabled,
            last_save: None,
            last_error: None,
            last_save_path: None,
        }
    }

    /// `label.json` 路径。
    pub fn file_path(&self, label: &str) -> PathBuf {
        self.dir.join(snapshot_file_name(label))
    }

    /// 读一个 label 的快照文件；不存在/损坏都不抛异常。
    pub fn load(&self, label: &str, now: u64) -> LoadOutcome {
        if !self.enabled {
            return LoadOutcome::default();
        }
        let path = self.file_path(label);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => return LoadOutcome::default(),
        };
        let document: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                return LoadOutcome {
                    corrupt: true,
                    ..LoadOutcome::default()
                }
            }
        };
        if document.get("version").and_then(Value::as_u64) != Some(1) {
            return LoadOutcome {
                corrupt: true,
                ..LoadOutcome::default()
            };
        }
        let Some(rows) = document.get("entries").and_then(Value::as_array) else {
            return LoadOutcome {
                corrupt: true,
                ..LoadOutcome::default()
            };
        };
        let mut outcome = LoadOutcome::default();
        for row in rows {
            let Some(key) = row
                .get("key")
                .and_then(Value::as_str)
                .filter(|key| !key.is_empty())
            else {
                continue;
            };
            let Some(at) = row.get("at").and_then(Value::as_str) else {
                continue;
            };
            let Some(at_ms) = parse_iso8601(at) else {
                continue;
            };
            if now.saturating_sub(at_ms) > self.limits.ttl_ms {
                outcome.expired += 1;
                continue;
            }
            let meta = row
                .get("meta")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            outcome.entries.push(PersistedEntry {
                key: key.to_string(),
                at: at.to_string(),
                at_ms,
                label: row
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(label)
                    .to_string(),
                meta,
                payload: row.get("payload").cloned().unwrap_or(Value::Null),
                truncated: row
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
        outcome
    }

    /// 原子写一个 label 的全部快照条目。
    pub fn save(&mut self, label: &str, entries: &[SnapshotEntry], now: u64) -> SaveOutcome {
        if !self.enabled {
            return SaveOutcome::default();
        }
        let (rows, dropped_expired, truncated_entries) = build_entries(entries, &self.limits, now);
        let mut rows = rows;
        let mut dropped_for_size = 0usize;
        let limits = self.limits.to_json();
        let make_text = |rows: &[Value], label: &str| {
            let document = json!({
                "version": 1,
                "label": label,
                "savedAt": iso8601(now),
                "limits": limits,
                "entries": rows,
            });
            let mut text = serde_json::to_string(&document).unwrap_or_else(|_| "{}".to_string());
            text.push('\n');
            text
        };
        let mut text = make_text(&rows, label);
        while text.len() as u64 > self.limits.max_total_bytes && !rows.is_empty() {
            rows.remove(0);
            dropped_for_size += 1;
            text = make_text(&rows, label);
        }
        let path = self.file_path(label);
        match write_atomic(&path, &text) {
            Ok(()) => {
                let bytes = text.len();
                let summary = json!({
                    "file": path.to_string_lossy(),
                    "bytes": bytes,
                    "entries": rows.len(),
                    "droppedExpired": dropped_expired,
                    "droppedForSize": dropped_for_size,
                    "truncatedEntries": truncated_entries,
                    "at": iso8601(now),
                });
                self.last_save = Some(summary);
                self.last_save_path = Some(path);
                SaveOutcome {
                    bytes,
                    entries: rows.len(),
                    dropped_expired,
                    dropped_for_size,
                    truncated_entries,
                    error: None,
                }
            }
            Err(error) => {
                self.last_error = Some(error.clone());
                SaveOutcome {
                    error: Some(error),
                    ..SaveOutcome::default()
                }
            }
        }
    }

    /// 持久化统计（resources/list 的 `persistence` 字段）。
    pub fn stats(&self) -> Value {
        let (files, bytes) = self.directory_stats();
        json!({
            "enabled": self.enabled,
            "dir": self.dir.to_string_lossy(),
            "files": files,
            "bytes": bytes,
            "ttlMs": self.limits.ttl_ms,
            "maxTotalBytes": self.limits.max_total_bytes,
            "maxEntryBytes": self.limits.max_entry_bytes,
            "lastSave": self.last_save,
        })
    }

    fn directory_stats(&self) -> (usize, u64) {
        let mut files = 0usize;
        let mut bytes = 0u64;
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.ends_with(".json") {
                    continue;
                }
                files += 1;
                if let Ok(meta) = entry.metadata() {
                    bytes += meta.len();
                }
            }
        }
        (files, bytes)
    }
}

/// 资源 label → 磁盘文件名（只允许安全字符）。
pub fn snapshot_file_name(label: &str) -> String {
    let safe: String = label
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    format!("{safe}.json")
}

fn build_entries(
    entries: &[SnapshotEntry],
    limits: &SnapshotLimits,
    now: u64,
) -> (Vec<Value>, usize, usize) {
    let mut rows = Vec::new();
    let mut dropped_expired = 0usize;
    let mut truncated_entries = 0usize;
    for entry in entries {
        if now.saturating_sub(entry.at_ms) > limits.ttl_ms {
            dropped_expired += 1;
            continue;
        }
        let serialized =
            serde_json::to_string(&entry.payload).unwrap_or_else(|_| "null".to_string());
        let payload_bytes = serialized.len() as u64;
        let mut payload = entry.payload.clone();
        let mut truncated = false;
        if payload_bytes > limits.max_entry_bytes {
            truncated = true;
            truncated_entries += 1;
            let preview_len = limits.max_entry_bytes.saturating_sub(256).max(64) as usize;
            payload = json!({
                "persistedTruncated": true,
                "originalBytes": payload_bytes,
                "preview": clip_utf8(&serialized, preview_len),
            });
        }
        rows.push(json!({
            "key": entry.key,
            "at": entry.at,
            "label": entry.label,
            "meta": Value::Object(entry.meta.clone()),
            "payload": payload,
            "payloadBytes": payload_bytes,
            "truncated": truncated,
        }));
    }
    (rows, dropped_expired, truncated_entries)
}

/// 按 UTF-8 字节截断，不切断多字节字符。
fn clip_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && (text.as_bytes()[end] & 0xc0) == 0x80 {
        end -= 1;
    }
    text[..end].to_string()
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "snapshot.json".to_string());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all().ok();
        drop(file);
        fs::rename(&tmp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(error.to_string());
    }
    Ok(())
}

/// 新鲜度窗口（供 `freshness` 复用；避免魔法数字散落）。
pub fn fresh_window_ms() -> u64 {
    SNAPSHOT_FRESH_MS
}

/// 把持久化条目附加到 map（测试/诊断用）。
pub fn entry_to_map(entry: &SnapshotEntry) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("key".to_string(), json!(entry.key));
    map
}
