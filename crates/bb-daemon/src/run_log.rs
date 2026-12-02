//! 会话运行日志（P3/P7：对齐 Node `daemon/run-log-record.js` + `session.run_log`）。
//!
//! 只记录**可回放的步骤摘要**（方法/类型/目标/效果状态），不记录输入值；
//! 供 `session.run_log` 与 `recipe draft` 使用。内存环形（每会话最多 200 条）。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde_json::{json, Value};

pub const DEFAULT_CAP: usize = 200;

pub struct RunLog {
    entries: Mutex<HashMap<String, VecDeque<Value>>>,
    cap: usize,
}

/// 一条运行日志条目的输入（字段与 Node `SessionRunLog.record()` 对齐）。
pub struct EntryInput<'a> {
    pub method: &'a str,
    /// `navigate` / `action` / `read`（recipe draft 依此判断步骤类型）。
    pub kind: &'a str,
    pub tab_id: Option<u64>,
    pub url: Option<&'a str>,
    /// navigate 步骤的 origin（scheme://host[:port]）。
    pub origin: Option<&'a str>,
    /// navigate 步骤的 path（不含 query/fragment）。
    pub path: Option<&'a str>,
    pub target: Value,
    /// 目标的可读名（例如按 name 定位时的 name）。
    pub name: Option<&'a str>,
    pub revision: Option<i64>,
    pub effect_state: &'a str,
    pub ok: bool,
}

impl RunLog {
    pub fn new(cap: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            cap: cap.max(1),
        }
    }

    /// 构造一条标准条目（字段与 Node 尽量对齐）。
    pub fn entry(input: EntryInput<'_>) -> Value {
        json!({
            "method": input.method,
            "kind": input.kind,
            "tabId": input.tab_id,
            "frameId": 0,
            "url": input.url,
            "origin": input.origin,
            "path": input.path,
            "target": input.target,
            "name": input.name,
            "revision": input.revision,
            "effectState": input.effect_state,
            "ok": input.ok,
            "at": crate::state::now_ms(),
        })
    }

    /// 记录一条（session 为空时忽略，与 Node 只记会话内动作一致）。
    pub fn record(&self, session: Option<&str>, entry: Value) {
        let Some(session) = session.filter(|value| !value.trim().is_empty()) else {
            return;
        };
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let queue = map.entry(session.to_string()).or_default();
        queue.push_back(entry);
        while queue.len() > self.cap {
            queue.pop_front();
        }
    }

    /// 当前有运行日志的会话名（三链对账用）。
    pub fn sessions(&self) -> Vec<String> {
        let map = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut names: Vec<String> = map.keys().cloned().collect();
        names.sort();
        names
    }

    /// 取某会话最近 `limit` 条（按时间正序返回）。
    pub fn list(&self, session: &str, limit: usize) -> Vec<Value> {
        let map = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(queue) = map.get(session) else {
            return Vec::new();
        };
        let take = limit.max(1).min(queue.len());
        queue
            .iter()
            .skip(queue.len().saturating_sub(take))
            .cloned()
            .collect()
    }

    /// 会话结束时清理（防止长期运行内存增长）。
    pub fn clear(&self, session: &str) {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        map.remove(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(method: &str, kind: &str) -> Value {
        RunLog::entry(EntryInput {
            method,
            kind,
            tab_id: None,
            url: None,
            origin: None,
            path: None,
            target: Value::Null,
            name: None,
            revision: None,
            effect_state: "committed",
            ok: true,
        })
    }

    #[test]
    fn records_and_limits_per_session() {
        let log = RunLog::new(3);
        for _ in 0..5 {
            log.record(Some("s1"), entry("click", "action"));
        }
        log.record(Some("s2"), entry("observe", "read"));
        let s1 = log.list("s1", 10);
        assert_eq!(s1.len(), 3, "每会话最多 cap 条");
        assert_eq!(s1[2]["method"], "click");
        assert_eq!(s1[2]["kind"], "action");
        assert_eq!(log.list("s2", 10).len(), 1);
        assert!(log.list("missing", 10).is_empty());
        log.clear("s1");
        assert!(log.list("s1", 10).is_empty());
    }

    #[test]
    fn ignores_entries_without_session() {
        let log = RunLog::new(10);
        log.record(None, entry("click", "action"));
        log.record(Some(""), entry("click", "action"));
        assert!(log.list("", 10).is_empty());
    }
}
