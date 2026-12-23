//! 资源注册表（`mcp/resources.mjs` 的纯 Rust 移植）：只读资源清单、模板、快照回填与更新事件。
//!
//! 读取/分页实现见 [`crate::resource_read`]；URI/分页原语见 [`crate::uri`]。

use serde_json::{json, Map, Value};

use crate::config::Runtime;
use crate::persist::Persistence;
use crate::skill;
use crate::store::{SnapshotEntry, SnapshotStore};
use crate::subscriptions::SubscriptionLimits;
use crate::time::{iso8601, now_ms};
use crate::uri::{encode_uri_component, ResourceKind};

/// 中文分页提示（模板描述后缀）。
pub const PAGING_HINT: &str =
    "；大文本可用 ?limit=<1..65536>&cursor=<offset> 分段读取（cursor 是字符偏移，nextCursor 来自上次结果）";
/// journal 快照最多保留的事件条数。
pub const JOURNAL_MAX_EVENTS: usize = 500;

/// 启动恢复计数。
#[derive(Debug, Clone, Default)]
pub struct Restored {
    /// 观察快照恢复条数。
    pub observation: usize,
    /// 调试证据恢复条数。
    pub evidence: usize,
    /// 调试时间线恢复条数。
    pub journal: usize,
    /// 跳过的非法条目数。
    pub skipped: usize,
    /// 损坏文件数。
    pub corrupt: usize,
}

impl Restored {
    /// 对外 JSON 形状。
    pub fn to_json(&self) -> Value {
        json!({
            "observation": self.observation,
            "evidence": self.evidence,
            "journal": self.journal,
            "skipped": self.skipped,
            "corrupt": self.corrupt,
        })
    }
}

/// 更新事件统计（resources/list 的 `updates` 字段）。
#[derive(Debug, Clone, Default)]
pub struct UpdateState {
    /// 已发出的事件数。
    pub emitted: u64,
    /// sink 错误数（本实现无外部 sink，恒 0）。
    pub sink_errors: u64,
    /// 最近一次事件。
    pub last_update: Option<Value>,
}

/// 资源注册表。
pub struct ResourceRegistry {
    /// 运行时配置。
    pub runtime: Runtime,
    /// 观察快照存储（LRU 32）。
    pub observations: SnapshotStore,
    /// 调试证据存储（LRU 16）。
    pub evidence: SnapshotStore,
    /// 调试时间线存储（LRU 16）。
    pub journals: SnapshotStore,
    /// 磁盘持久化。
    pub persistence: Persistence,
    /// 启动恢复计数。
    pub restored: Restored,
    /// 更新事件统计。
    pub updates: UpdateState,
}

/// `recordToolResult` 的结果。
#[derive(Debug, Clone, Default)]
pub struct RecordResult {
    /// 被回填的资源描述（`{kind,key,uri}`）；不认识的工具为 None。
    pub snapshot: Option<Value>,
    /// 本次写入产生的更新事件（已同步推送给订阅者的同一份数据）。
    pub updates: Vec<Value>,
}

impl ResourceRegistry {
    /// 创建注册表并尝试从磁盘恢复快照。
    pub fn new(runtime: Runtime) -> Self {
        let now = now_ms();
        let limits = runtime.snapshot_limits.clone();
        let mut observations = SnapshotStore::new("observation", 32);
        let mut evidence = SnapshotStore::new("debug-evidence", 16);
        let mut journals = SnapshotStore::new("debug-journal", 16);
        observations.ttl_ms = Some(limits.ttl_ms);
        evidence.ttl_ms = Some(limits.ttl_ms);
        journals.ttl_ms = Some(limits.ttl_ms);
        let persistence = Persistence::new(
            runtime.snapshot_dir.clone(),
            limits.clone(),
            runtime.snapshot_enabled,
        );
        let mut restored = Restored::default();
        if persistence.enabled {
            let loaded = persistence.load("observation", now);
            if loaded.corrupt {
                restored.corrupt += 1;
            } else {
                restored.observation = observations.hydrate(loaded.entries);
            }
            let loaded = persistence.load("debug-evidence", now);
            if loaded.corrupt {
                restored.corrupt += 1;
            } else {
                restored.evidence = evidence.hydrate(loaded.entries);
            }
            let loaded = persistence.load("debug-journal", now);
            if loaded.corrupt {
                restored.corrupt += 1;
            } else {
                restored.journal = journals.hydrate(loaded.entries);
            }
            observations.prune_expired(now);
            evidence.prune_expired(now);
            journals.prune_expired(now);
        }
        Self {
            runtime,
            observations,
            evidence,
            journals,
            persistence,
            restored,
            updates: UpdateState::default(),
        }
    }

    /// 技能参考名清单。
    pub fn skill_references(&self) -> Vec<String> {
        skill::references(&self.runtime.skill_dir)
    }

    /// 已知会话 id（来自三个快照存储；排除 `latest` 与 `archive:`）。
    pub fn known_session_ids(&self) -> Vec<String> {
        let mut ids = std::collections::BTreeSet::new();
        for store in [&self.observations, &self.evidence, &self.journals] {
            for key in store.keys() {
                if key == "latest" || key.starts_with("archive:") {
                    continue;
                }
                ids.insert(key);
            }
        }
        ids.into_iter().collect()
    }

    /// 静态资源行（6 条）。
    pub fn static_rows() -> Vec<Value> {
        vec![
            skill_row(),
            json!({
                "uri": "bridge://update/state",
                "name": "update-state",
                "title": "更新状态",
                "description": "本地 update check/fetch/stage/apply/rollback 状态（只读 JSON）",
                "mimeType": "application/json",
                "annotations": {"audience": ["assistant", "user"], "priority": 0.4},
                "dynamic": false,
            }),
            json!({
                "uri": "bridge://protocol/summary",
                "name": "protocol-summary",
                "title": "协议摘要",
                "description": "协议版本、方法数、feature floor、分页/未知态方法清单（只读 JSON；支持 ?limit=&cursor= 分页）",
                "mimeType": "application/json",
                "annotations": {"audience": ["assistant"], "priority": 0.6},
                "dynamic": false,
            }),
            json!({
                "uri": "bridge://observation/latest",
                "name": "latest-observation",
                "title": "最近一次页面观察",
                "description": "最近一次 browser_observe / browser_brief 的页面快照（只读；会话结束后仍保留到淘汰；支持分页）",
                "mimeType": "application/json",
                "annotations": {"audience": ["assistant"], "priority": 0.9},
                "dynamic": true,
            }),
            json!({
                "uri": "bridge://debug/evidence/latest",
                "name": "latest-debug-evidence",
                "title": "最近一次调试证据包",
                "description": "最近一次 browser_debug_evidence 的结果摘要（只读；支持分页）",
                "mimeType": "application/json",
                "annotations": {"audience": ["assistant"], "priority": 0.7},
                "dynamic": true,
            }),
            json!({
                "uri": "bridge://debug/journal/latest",
                "name": "latest-debug-journal",
                "title": "最近一次调试时间线",
                "description": "最近一次 browser_debug_journal / browser_debug_query 的合并时间线（只读；事件数有界，支持分页）",
                "mimeType": "application/json",
                "annotations": {"audience": ["assistant"], "priority": 0.7},
                "dynamic": true,
            }),
        ]
    }

    /// 资源模板（4 条）。
    pub fn templates() -> Vec<Value> {
        vec![
            json!({
                "uriTemplate": "bridge://skill/references/{name}",
                "name": "skill-reference",
                "title": "技能参考文档",
                "description": format!("按名字读取技能参考文档；name 必须是 skill/references 下真实存在的 .md 文件{PAGING_HINT}"),
                "mimeType": "text/markdown",
                "annotations": {"audience": ["assistant", "user"], "priority": 0.7},
            }),
            json!({
                "uriTemplate": "bridge://observation/{session}",
                "name": "session-observation",
                "title": "指定会话的页面观察",
                "description": format!("读取指定会话缓存的最近一次观察快照（session 为 sessionId）{PAGING_HINT}"),
                "mimeType": "application/json",
            }),
            json!({
                "uriTemplate": "bridge://debug/evidence/{session}",
                "name": "session-debug-evidence",
                "title": "指定会话的调试证据",
                "description": format!("读取指定会话缓存的最近一次调试证据结果{PAGING_HINT}"),
                "mimeType": "application/json",
            }),
            json!({
                "uriTemplate": "bridge://debug/journal/{session}",
                "name": "session-debug-journal",
                "title": "指定会话的调试时间线",
                "description": format!("读取指定会话缓存的最近一次调试时间线（请求/控制台/操作合并；事件数有界）{PAGING_HINT}"),
                "mimeType": "application/json",
            }),
        ]
    }

    /// 资源清单：6 条静态行 + 三个存储的会话级动态行（按 `store` 插入顺序）。
    pub fn list(&self) -> Vec<Value> {
        let mut rows = Self::static_rows();
        for (kind, label, description, priority) in [
            ("observation", "观察快照", "页面观察快照（只读）", 0.9),
            ("evidence", "调试证据", "调试证据结果（只读）", 0.7),
            (
                "journal",
                "调试时间线",
                "调试时间线（只读；事件数有界）",
                0.7,
            ),
        ] {
            let store = match kind {
                "observation" => &self.observations,
                "evidence" => &self.evidence,
                _ => &self.journals,
            };
            for key in store.keys() {
                rows.push(json!({
                    "uri": resource_uri_for(kind, &key),
                    "name": format!("{kind}-{key}"),
                    "title": format!("{label} {key}"),
                    "description": format!("会话 {key} 的最近一次{description}"),
                    "mimeType": "application/json",
                    "annotations": {"audience": ["assistant"], "priority": priority},
                }));
            }
        }
        rows
    }

    /// 资源更新事件统计（resources/list 的 `updates`）。
    pub fn update_stats(&self) -> Value {
        json!({
            "emitted": self.updates.emitted,
            "sinkErrors": self.updates.sink_errors,
            "sinks": 1,
            "lastUpdate": self.updates.last_update,
        })
    }

    /// 持久化统计（resources/list 的 `persistence`）。
    pub fn persistence_stats(&self) -> Value {
        self.persistence.stats()
    }

    /// 资源读取入口见 [`crate::resource_read`]。
    pub fn record_tool_result(
        &mut self,
        tool: &str,
        args: &Value,
        result: &Value,
    ) -> Option<RecordResult> {
        let now = now_ms();
        let args_bag = args.as_object();
        let result_bag = result.as_object();
        let first_truthy = |value: Option<&Value>| -> Option<String> {
            match value {
                Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
                Some(Value::Number(number)) if number.as_f64() != Some(0.0) => {
                    Some(js_number_text(number))
                }
                Some(Value::Bool(true)) => Some("true".to_string()),
                _ => None,
            }
        };
        let session_key = first_truthy(result_bag.and_then(|bag| bag.get("session")))
            .or_else(|| first_truthy(args_bag.and_then(|bag| bag.get("session"))))
            .unwrap_or_else(|| "latest".to_string());
        let mut out = RecordResult::default();
        match tool {
            "browser_observe" | "browser_brief" => {
                let recorded = self.record_observation(&session_key, result, Some(tool), now);
                out.snapshot = Some(json!({
                    "kind": "observation",
                    "key": recorded.entry.key,
                    "uri": resource_uri_for("observation", &recorded.entry.key),
                }));
                out.updates.extend(self.emit_record_event(
                    "observation",
                    &recorded.entry,
                    &recorded.evicted,
                    Some(tool),
                    now,
                ));
            }
            "browser_debug_evidence" => {
                let recorded = self.record_evidence(&session_key, result, Some(tool), now);
                out.snapshot = Some(json!({
                    "kind": "evidence",
                    "key": recorded.entry.key,
                    "uri": resource_uri_for("evidence", &recorded.entry.key),
                }));
                out.updates.extend(self.emit_record_event(
                    "evidence",
                    &recorded.entry,
                    &recorded.evicted,
                    Some(tool),
                    now,
                ));
            }
            "browser_debug_journal" => {
                let recorded = self.record_journal(&session_key, result, Some(tool), now);
                out.snapshot = Some(json!({
                    "kind": "journal",
                    "key": recorded.entry.key,
                    "uri": resource_uri_for("journal", &recorded.entry.key),
                }));
                out.updates.extend(self.emit_record_event(
                    "journal",
                    &recorded.entry,
                    &recorded.evicted,
                    Some(tool),
                    now,
                ));
            }
            "browser_debug_query" => {
                let file = args
                    .get("file")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let key = if file.is_empty() {
                    if session_key.is_empty() {
                        "archive".to_string()
                    } else {
                        session_key.clone()
                    }
                } else {
                    format!("archive:{}", basename(&file))
                };
                let recorded = self.record_journal(&key, result, Some(tool), now);
                out.snapshot = Some(json!({
                    "kind": "journal",
                    "key": recorded.entry.key,
                    "uri": resource_uri_for("journal", &recorded.entry.key),
                }));
                out.updates.extend(self.emit_record_event(
                    "journal",
                    &recorded.entry,
                    &recorded.evicted,
                    Some(tool),
                    now,
                ));
            }
            _ => return None,
        }
        Some(out)
    }

    fn record_observation(
        &mut self,
        session_key: &str,
        result: &Value,
        tool: Option<&str>,
        now: u64,
    ) -> crate::store::Recorded {
        let raw = result.as_object();
        let raw_session = raw
            .and_then(|bag| bag.get("session"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        let key = raw_session.unwrap_or(session_key);
        let observation = raw.and_then(|bag| bag.get("observation"));
        let observation_text = match observation {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Object(bag)) => bag.get("text").map(js_string_of).unwrap_or_default(),
            _ => String::new(),
        };
        let page = raw
            .and_then(|bag| bag.get("page"))
            .and_then(Value::as_object);
        let text_field = |name: &str| -> String {
            raw.and_then(|bag| bag.get(name))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    page.and_then(|bag| bag.get(name))
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_default()
        };
        let refs = number_from(raw.and_then(|bag| bag.get("refs")))
            .or_else(|| number_from(observation.and_then(|value| value.get("refs"))))
            .unwrap_or(0);
        let elements = raw
            .and_then(|bag| bag.get("elements"))
            .and_then(Value::as_array)
            .map(|items| items.len());
        let truncated = truthy(raw.and_then(|bag| bag.get("truncated")))
            || truthy(observation.and_then(|value| value.get("truncated")));
        let cursor = raw
            .and_then(|bag| bag.get("cursor"))
            .filter(|value| truthy(Some(value)))
            .cloned()
            .or_else(|| {
                observation
                    .and_then(|value| value.get("cursor"))
                    .filter(|value| truthy(Some(value)))
                    .cloned()
            })
            .unwrap_or(Value::Null);
        let payload = json!({
            "tool": tool,
            "url": text_field("url"),
            "title": text_field("title"),
            "refs": refs,
            "elements": elements,
            "truncated": truncated,
            "cursor": cursor,
            "observation": observation_text,
            "observationChars": observation_text.encode_utf16().count(),
            "truncatedAt": raw
                .and_then(|bag| bag.get("truncatedAt"))
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or(Value::Null),
        });
        let mut meta = Map::new();
        meta.insert(
            "tool".to_string(),
            tool.map_or(Value::Null, |name| json!(name)),
        );
        meta.insert("kind".to_string(), json!("observation"));
        let recorded = self.observations.record(key, payload, meta, now);
        self.persist_store("observation", now);
        recorded
    }

    fn record_evidence(
        &mut self,
        session_key: &str,
        result: &Value,
        tool: Option<&str>,
        now: u64,
    ) -> crate::store::Recorded {
        let raw_session = result
            .get("session")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        let key = raw_session.unwrap_or(session_key);
        let mut payload = Map::new();
        payload.insert(
            "tool".to_string(),
            tool.map_or(Value::Null, |name| json!(name)),
        );
        if let Some(bag) = result.as_object() {
            for (name, value) in bag {
                payload.insert(name.clone(), value.clone());
            }
        }
        let mut meta = Map::new();
        meta.insert(
            "tool".to_string(),
            tool.map_or(Value::Null, |name| json!(name)),
        );
        meta.insert("kind".to_string(), json!("evidence"));
        let recorded = self.evidence.record(key, Value::Object(payload), meta, now);
        self.persist_store("debug-evidence", now);
        recorded
    }

    fn record_journal(
        &mut self,
        session_key: &str,
        result: &Value,
        tool: Option<&str>,
        now: u64,
    ) -> crate::store::Recorded {
        let raw = result.as_object();
        let raw_session = raw
            .and_then(|bag| bag.get("session"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        let key = raw_session.unwrap_or(session_key);
        let events = event_array_of(result);
        let payload = journal_payload(tool, result, events.as_ref(), "raw");
        let mut meta = Map::new();
        meta.insert(
            "tool".to_string(),
            tool.map_or(Value::Null, |name| json!(name)),
        );
        meta.insert("kind".to_string(), json!("journal"));
        let recorded = self.journals.record(key, payload, meta, now);
        self.persist_store("debug-journal", now);
        recorded
    }

    fn persist_store(&mut self, label: &str, now: u64) {
        let entries: Vec<SnapshotEntry> = match label {
            "observation" => self.observations.entries.clone(),
            "debug-evidence" => self.evidence.entries.clone(),
            _ => self.journals.entries.clone(),
        };
        self.persistence.save(label, &entries, now);
    }

    fn emit_record_event(
        &mut self,
        kind: &str,
        entry: &SnapshotEntry,
        evicted: &[String],
        tool: Option<&str>,
        now: u64,
    ) -> Option<Value> {
        let mut uris: Vec<String> = Vec::new();
        let mut push = |uri: String| {
            if !uris.contains(&uri) {
                uris.push(uri);
            }
        };
        if let Some(uri) = resource_uri_for_opt(kind, &entry.key) {
            push(uri);
        }
        if let Some(uri) = resource_uri_for_opt(kind, "latest") {
            push(uri);
        }
        for key in evicted {
            if let Some(uri) = resource_uri_for_opt(kind, key) {
                push(uri);
            }
        }
        let event = json!({
            "action": "record",
            "kind": kind,
            "key": entry.key,
            "uris": uris,
            "evicted": evicted,
            "tool": tool,
            "at": iso8601(now),
        });
        self.updates.emitted += 1;
        self.updates.last_update = Some(event.clone());
        Some(event)
    }
}

fn skill_row() -> Value {
    json!({
        "uri": "bridge://skill/SKILL.md",
        "name": "技能主文档",
        "title": "技能主文档",
        "description": "BridgeDeck 技能文档（只读，按需读取；工具用法/恢复策略/证据约定；支持 ?limit=&cursor= 分页）",
        "mimeType": "text/markdown",
        "annotations": {"audience": ["assistant", "user"], "priority": 0.8},
        "dynamic": false,
        "relative": "SKILL.md",
    })
}

/// `resourceUriFor`：kind/key → URI（未知 kind 返回 None）。
pub fn resource_uri_for_opt(kind: &str, key: &str) -> Option<String> {
    let encoded = encode_uri_component(key);
    match kind {
        "observation" => Some(format!("bridge://observation/{encoded}")),
        "evidence" => Some(format!("bridge://debug/evidence/{encoded}")),
        "journal" => Some(format!("bridge://debug/journal/{encoded}")),
        _ => None,
    }
}

/// `resourceUriFor`（未知 kind 回退到 observation 前缀的防御实现）。
pub fn resource_uri_for(kind: &str, key: &str) -> String {
    resource_uri_for_opt(kind, key).unwrap_or_else(|| format!("bridge://observation/{key}"))
}

/// `resourceUriFor` 的 kind 枚举版本。
pub fn resource_uri_for_kind(kind: ResourceKind, key: &str) -> Option<String> {
    resource_uri_for_opt(kind.as_str(), key)
}

/// 取事件数组（`eventArrayOf`）。
pub fn event_array_of(raw: &Value) -> Option<Vec<Value>> {
    for name in ["events", "journal", "entries", "timeline"] {
        if let Some(items) = raw.get(name).and_then(Value::as_array) {
            return Some(items.clone());
        }
    }
    None
}

/// journal 快照归一化（`journalPayload`）。
pub fn journal_payload(
    tool: Option<&str>,
    raw: &Value,
    events: Option<&Vec<Value>>,
    _raw_sentinel: &str,
) -> Value {
    let list: Vec<Value> = events.cloned().unwrap_or_default();
    let has_events = events.is_some();
    let kept: Vec<Value> = if list.len() > JOURNAL_MAX_EVENTS {
        list[list.len() - JOURNAL_MAX_EVENTS..].to_vec()
    } else {
        list.clone()
    };
    let sequences: Vec<f64> = kept
        .iter()
        .map(|event| {
            let value = event
                .get("seq")
                .filter(|value| !value.is_null())
                .or_else(|| event.get("sequence"));
            number_as_f64(value)
        })
        .flatten()
        .filter(|value| value.is_finite())
        .collect();
    let mut stages: Vec<String> = kept
        .iter()
        .filter_map(|event| {
            event
                .get("stage")
                .filter(|value| !value.is_null())
                .or_else(|| event.get("phase"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        })
        .collect();
    stages.sort();
    stages.dedup();
    let raw_count = number_from(raw.get("count")).unwrap_or(0);
    let count = if !list.is_empty() {
        list.len() as f64
    } else {
        raw_count as f64
    };
    let dropped = (count - kept.len() as f64).max(0.0);
    let truncated = truthy(raw.get("truncated")) || list.len() > JOURNAL_MAX_EVENTS;
    let mut payload = Map::new();
    payload.insert(
        "tool".to_string(),
        tool.map_or(Value::Null, |name| json!(name)),
    );
    payload.insert("count".to_string(), number_value(count));
    payload.insert("kept".to_string(), json!(kept.len()));
    payload.insert("dropped".to_string(), number_value(dropped));
    payload.insert(
        "firstSeq".to_string(),
        sequences
            .iter()
            .cloned()
            .reduce(f64::min)
            .map(number_value)
            .unwrap_or(Value::Null),
    );
    payload.insert(
        "lastSeq".to_string(),
        sequences
            .iter()
            .cloned()
            .reduce(f64::max)
            .map(number_value)
            .unwrap_or(Value::Null),
    );
    payload.insert("stages".to_string(), json!(stages));
    payload.insert(
        "gaps".to_string(),
        raw.get("gaps")
            .filter(|value| value.is_array())
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    payload.insert("truncated".to_string(), json!(truncated));
    payload.insert("events".to_string(), Value::Array(kept));
    if !has_events {
        payload.insert("raw".to_string(), raw.clone());
    }
    Value::Object(payload)
}

/// JS 真值判断（覆盖快照字段用到的类型）。
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(number)) => {
            number.as_f64() != Some(0.0) && !number.as_f64().map(f64::is_nan).unwrap_or(false)
        }
        Some(Value::String(text)) => !text.is_empty(),
        _ => true,
    }
}

/// JS `String(value)` 的近似。
pub fn js_string_of(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number_text(number),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string_of(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn js_number_text(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_i64() {
        value.to_string()
    } else if let Some(value) = number.as_u64() {
        value.to_string()
    } else {
        let value = number.as_f64().unwrap_or(0.0);
        if value.fract() == 0.0 && value.abs() < 1e21 {
            format!("{value:.0}")
        } else {
            value.to_string()
        }
    }
}

/// JS `Number(value)` 的近似（只接受数字/数字字符串/布尔；其他返回 None）。
pub fn number_as_f64(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Some(0.0)
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// `Number(value) || 0`（有限数字，或 0）。
pub fn number_from(value: Option<&Value>) -> Option<i64> {
    let number = number_as_f64(value)?;
    if !number.is_finite() {
        return None;
    }
    Some(number as i64)
}

fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn basename(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

/// 订阅上限（供 initialize/list 使用）。
pub fn subscription_limits(runtime: &Runtime) -> SubscriptionLimits {
    runtime.subscription_limits.clone()
}

#[cfg(test)]
#[path = "resources_tests.rs"]
mod tests;
