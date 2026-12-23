//! `resources/read` 的实现：技能文档 / 更新状态 / 协议摘要 / 观察/证据/时间线快照。

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::freshness;
use crate::resources::ResourceRegistry;
use crate::skill;
use crate::store::SnapshotEntry;
use crate::time::{now_ms, parse_iso8601};
use crate::uri::{
    page_resource_text, parse_resource_uri, uri_text, ParsedResource, ResourceError, ResourceKind,
};

const PROTOCOL_SUMMARY: &str = include_str!("../assets/protocol-summary.txt");

impl ResourceRegistry {
    /// 解析并读取一个资源 URI，返回 MCP `resources/read` 的应答。
    pub fn read(&self, uri: &Value, now: u64) -> Result<Value, ResourceError> {
        let parsed = parse_resource_uri(&uri_text(Some(uri)))?;
        match parsed.kind {
            ResourceKind::SkillMain => {
                let text = skill::read_main(&self.runtime.skill_dir)
                    .ok_or_else(|| ResourceError::not_found("技能文档不存在：SKILL.md"))?;
                self.finish(
                    &parsed,
                    "text/markdown",
                    text,
                    Some("SKILL.md".to_string()),
                    None,
                    now,
                )
            }
            ResourceKind::SkillReference => {
                let name = parsed.key.clone().unwrap_or_default();
                let references = self.skill_references();
                if !references.contains(&name) {
                    return Err(ResourceError::not_found(format!(
                        "技能参考不存在：{name}（可用：{}）",
                        references.join(", ")
                    )));
                }
                let text =
                    skill::read_relative(&self.runtime.skill_dir, &format!("references/{name}"))
                        .ok_or_else(|| {
                            ResourceError::not_found(format!("技能文档不存在：references/{name}"))
                        })?;
                self.finish(&parsed, "text/markdown", text, Some(name), None, now)
            }
            ResourceKind::UpdateState => {
                let text = self.read_update_state();
                self.finish(&parsed, "application/json", text, None, None, now)
            }
            ResourceKind::ProtocolSummary => self.finish(
                &parsed,
                "application/json",
                PROTOCOL_SUMMARY.to_string(),
                None,
                None,
                now,
            ),
            ResourceKind::Observation => {
                let key = parsed.key.clone().unwrap_or_default();
                if key == "latest" && !self.observations.has("latest") {
                    return Err(ResourceError::not_found(
                        "还没有观察快照（先调用 browser_observe / browser_brief）",
                    ));
                }
                let entry = self.observations.get(&key).ok_or_else(|| {
                    ResourceError::not_found(format!(
                        "没有缓存的 observation：{key}（先调用 browser_observe / browser_brief）"
                    ))
                })?;
                self.finish_snapshot(&parsed, entry, now)
            }
            ResourceKind::Evidence => {
                let key = parsed.key.clone().unwrap_or_default();
                if key == "latest" && !self.evidence.has("latest") {
                    return Err(ResourceError::not_found(
                        "还没有调试证据（先调用 browser_debug_evidence）",
                    ));
                }
                let entry = self.evidence.get(&key).ok_or_else(|| {
                    ResourceError::not_found(format!(
                        "没有缓存的 debug-evidence：{key}（先调用 browser_debug_evidence）"
                    ))
                })?;
                self.finish_snapshot(&parsed, entry, now)
            }
            ResourceKind::Journal => {
                let key = parsed.key.clone().unwrap_or_default();
                if key == "latest" && !self.journals.has("latest") {
                    return Err(ResourceError::not_found(
                        "还没有调试时间线（先调用 browser_debug_journal / browser_debug_query）",
                    ));
                }
                let entry = self.journals.get(&key).ok_or_else(|| {
                    ResourceError::not_found(format!(
                        "没有缓存的 debug-journal：{key}（先调用 browser_debug_journal / browser_debug_query）"
                    ))
                })?;
                self.finish_snapshot(&parsed, entry, now)
            }
        }
    }

    fn finish_snapshot(
        &self,
        parsed: &ParsedResource,
        entry: &SnapshotEntry,
        now: u64,
    ) -> Result<Value, ResourceError> {
        let text = json_text(&json!({
            "key": entry.key,
            "capturedAt": entry.at,
            "label": entry.label,
            "payload": entry.payload,
        }));
        self.finish(
            parsed,
            "application/json",
            text,
            Some(entry.key.clone()),
            Some(entry),
            now,
        )
    }

    fn read_update_state(&self) -> String {
        let file = self.runtime.update_state_file();
        let present = file.is_file();
        let state = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        json_text(&json!({
            "file": file.to_string_lossy(),
            "present": present,
            "state": state,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        parsed: &ParsedResource,
        mime_type: &str,
        text: String,
        key: Option<String>,
        entry: Option<&SnapshotEntry>,
        now: u64,
    ) -> Result<Value, ResourceError> {
        let paged = page_resource_text(&text, Some(parsed.paging), &parsed.raw)?;
        let mut meta = Map::new();
        meta.insert("kind".to_string(), json!(parsed.kind.as_str()));
        meta.insert("uri".to_string(), json!(parsed.raw));
        meta.insert(
            "capabilities".to_string(),
            json!({
                "subscribe": true,
                "listChanged": false,
                "subscription": {
                    "notification": crate::subscriptions::RESOURCE_UPDATED_NOTIFICATION,
                    "uriScoped": true,
                    "maxSubscriptions": self.runtime.subscription_limits.max_subscriptions,
                    "cleanupOnDisconnect": true,
                },
                "persistence": self.persistence.enabled,
            }),
        );
        if self.persistence.enabled {
            meta.insert(
                "snapshotDir".to_string(),
                json!(self.persistence.dir.to_string_lossy()),
            );
            meta.insert(
                "snapshotTtlMs".to_string(),
                json!(self.persistence.limits.ttl_ms),
            );
        }
        if let Some(entry) = entry {
            if let Value::Object(freshness) = entry.freshness_meta(now) {
                for (name, value) in freshness {
                    meta.insert(name, value);
                }
            }
        }
        if let Some(key_value) = key {
            meta.insert("key".to_string(), json!(key_value));
        }
        if let Value::Object(paged_meta) = paged.meta {
            for (name, value) in paged_meta {
                meta.insert(name, value);
            }
        }
        // server 侧的新鲜度分级（additive）：state/action/hint。
        let captured_at = meta
            .get("capturedAt")
            .and_then(Value::as_str)
            .map(str::to_string);
        let kind = meta.get("kind").and_then(Value::as_str).map(str::to_string);
        let classification = freshness::classify(captured_at.as_deref(), kind.as_deref(), now);
        meta.insert("freshnessState".to_string(), json!(classification.state));
        meta.insert("freshnessAction".to_string(), json!(classification.action));
        meta.insert("freshnessHint".to_string(), json!(classification.hint));
        let meta_value = Value::Object(meta);
        Ok(json!({
            "contents": [{
                "uri": parsed.raw,
                "mimeType": mime_type,
                "text": paged.text,
                "_meta": {"browser-bridge/resource": meta_value.clone()},
            }],
            "_meta": {"browser-bridge/resource": meta_value},
        }))
    }
}

fn json_text(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_string())
}

/// 供 server 使用的错误码 → JSON-RPC 错误码映射（`jsonRpcCodeFor` 的子集）。
pub fn json_rpc_code_for(error_code: &str) -> i64 {
    match error_code {
        "E_BAD_ARG" | "E_ARG_MISSING" | "E_ARG_TYPE" | "E_ARG_ENUM" | "E_ARG_CONFLICT"
        | "E_ARG_REQUIRES" | "E_ARG_RANGE" | "E_ARG_UNEXPECTED" | "E_ARG_USAGE"
        | "E_UNKNOWN_FLAG" => -32602,
        "E_UNKNOWN_METHOD" | "E_UNSUPPORTED" | "E_UNSUPPORTED_CAPABILITY" => -32601,
        "E_NOT_FOUND"
        | "E_STALE_REF"
        | "E_CURSOR_STALE"
        | "E_OBSERVATION_STALE"
        | "E_RESOURCE_NOT_FOUND" => -32002,
        _ => -32603,
    }
}

/// 供测试/诊断：从 path 读取更新状态文件的原始 JSON（不经过注册表）。
pub fn read_update_state_file(home: &Path) -> Value {
    let file = home.join("update-state.json");
    std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// 资源读取时间戳（便于测试注入）。
pub fn current_ms() -> u64 {
    now_ms()
}

/// 解析 ISO 时间（暴露给测试）。
pub fn parse_time(text: &str) -> Option<u64> {
    parse_iso8601(text)
}
