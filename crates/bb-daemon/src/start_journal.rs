//! 可恢复 `session.start` 的请求 token 与预写日志（`session.request_*`）。
//!
//! 对齐 Node `lib/start-journal.mjs` + `daemon/start-requests.js`：
//! - token 形态 `<expiry-unix-ms>:<8-80 位 id>`，TTL ≤ 10 分钟、不得过期；
//! - `prepare` 只占位（state=prepared），不创建窗口；
//! - `claim`：ready/claimed → claimed（重复 claim 幂等）；
//! - `cancel`：prepared/ready/claimed 可取消；starting 中拒绝（`E_START_PENDING`）；
//! - `status`：返回条目（不存在返回 `entry:null`，不报错）；
//! - 日志持久化到 `<home>/session-starts.json`（写临时文件再 rename，避免半截文件）；
//! - 清理：非 starting 且超过 24h 的条目删除；最多保留 200 条。
//!
//! 说明：Rust daemon 的 `session.start` 走扩展转发，**不会**自己写 ready；
//! 因此这里主要服务"客户端预登记/查询/取消"与恢复语义，ready 由 start 流程回填（后续接）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

/// session.request_* 的错误（错误码与 Node/协议一致）。
#[derive(Debug, PartialEq, Eq)]
pub enum RequestError {
    /// E_BAD_ARG
    BadArg(String),
    /// E_REQUEST_CANCELLED
    Cancelled(String),
    /// E_START_NOT_READY
    NotReady(String),
    /// E_START_PENDING
    Pending(String),
}

impl RequestError {
    pub fn code(&self) -> &'static str {
        match self {
            RequestError::BadArg(_) => "E_BAD_ARG",
            RequestError::Cancelled(_) => "E_REQUEST_CANCELLED",
            RequestError::NotReady(_) => "E_START_NOT_READY",
            RequestError::Pending(_) => "E_START_PENDING",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            RequestError::BadArg(message)
            | RequestError::Cancelled(message)
            | RequestError::NotReady(message)
            | RequestError::Pending(message) => message,
        }
    }
}

/// token 最大 TTL（Node `START_TOKEN_TTL_MS`）。
pub const START_TOKEN_TTL_MS: u64 = 10 * 60 * 1000;
const PRUNE_AFTER_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_ENTRIES: usize = 200;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}

/// 校验并返回规范化 token；失败返回 `E_BAD_ARG`。
pub fn normalize_start_token(value: &str) -> Result<String, RequestError> {
    let raw = value.trim();
    let Some((expiry_text, id)) = raw.split_once(':') else {
        return Err(RequestError::BadArg(
            "requestId 需要 <expiry-unix-ms>:<8-80 位 id> 形式".to_string(),
        ));
    };
    if !(10..=16).contains(&expiry_text.len()) || !expiry_text.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(RequestError::BadArg(
            "requestId 需要 <expiry-unix-ms>:<8-80 位 id> 形式".to_string(),
        ));
    }
    if !(8..=80).contains(&id.chars().count())
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(RequestError::BadArg(
            "requestId 需要 <expiry-unix-ms>:<8-80 位 id> 形式".to_string(),
        ));
    }
    let expiry: u64 = expiry_text
        .parse()
        .map_err(|_| RequestError::BadArg("requestId 过期时间不合法".to_string()))?;
    let now = now_ms();
    if expiry <= now {
        return Err(RequestError::BadArg(
            "requestId 已过期，请重新生成".to_string(),
        ));
    }
    if expiry > now + START_TOKEN_TTL_MS {
        return Err(RequestError::BadArg(
            "requestId 的过期时间不能超过 10 分钟".to_string(),
        ));
    }
    Ok(format!("{expiry}:{id}"))
}

/// 生成一个可直接传入的 token（插件/agent 用）。
pub fn create_start_token(ttl_ms: u64) -> String {
    let id = format!(
        "{}{}",
        &crate::random::random_token_hex()[..8],
        &crate::random::random_token_hex()[..8]
    );
    format!("{}:{}", now_ms() + ttl_ms.min(START_TOKEN_TTL_MS), id)
}

/// 启动请求日志（内存 + `<home>/session-starts.json`）。
pub struct StartJournal {
    path: PathBuf,
    entries: Mutex<BTreeMap<String, Value>>,
}

impl StartJournal {
    pub fn new(home: &Path) -> Self {
        let path = home.join("session-starts.json");
        let entries = Self::load(&path);
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }

    fn load(path: &Path) -> BTreeMap<String, Value> {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let mut entries = BTreeMap::new();
        if let Some(object) = parsed.get("entries").and_then(Value::as_object) {
            for (token, entry) in object {
                if entry.is_object() {
                    entries.insert(token.clone(), entry.clone());
                }
            }
        }
        entries
    }

    fn save(&self, entries: &BTreeMap<String, Value>) {
        let mut pruned = entries.clone();
        let now = now_ms();
        pruned.retain(|_, entry| {
            if entry.get("state").and_then(Value::as_str) == Some("starting") {
                return true;
            }
            let at = entry.get("at").and_then(Value::as_u64).unwrap_or(0);
            now.saturating_sub(at) <= PRUNE_AFTER_MS
        });
        if pruned.len() > MAX_ENTRIES {
            let mut keys: Vec<(u64, String)> = pruned
                .iter()
                .map(|(token, entry)| {
                    (
                        entry.get("at").and_then(Value::as_u64).unwrap_or(0),
                        token.clone(),
                    )
                })
                .collect();
            keys.sort_by_key(|item| std::cmp::Reverse(item.0));
            let keep: std::collections::BTreeSet<String> = keys
                .into_iter()
                .take(MAX_ENTRIES)
                .map(|(_, token)| token)
                .collect();
            pruned.retain(|token, _| keep.contains(token));
        }
        let payload = json!({"version": 1, "entries": pruned});
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(
            &temp,
            serde_json::to_vec_pretty(&payload).unwrap_or_default(),
        )
        .is_ok()
        {
            let _ = std::fs::rename(&temp, &self.path);
        }
    }

    pub fn get(&self, token: &str) -> Option<Value> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(token)
            .cloned()
    }

    fn set(&self, token: &str, state: &str, patch: Map<String, Value>) -> Value {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut entry = entries.get(token).cloned().unwrap_or_else(|| json!({}));
        let object = entry.as_object_mut().expect("entry 是对象");
        for (key, value) in patch {
            object.insert(key, value);
        }
        object.insert("state".to_string(), Value::String(state.to_string()));
        object.insert("at".to_string(), Value::Number(now_ms().into()));
        let cloned = entry.clone();
        entries.insert(token.to_string(), entry);
        self.save(&entries);
        cloned
    }

    fn meta_of(params: &Value) -> Map<String, Value> {
        let mut meta = Map::new();
        meta.insert(
            "browser".to_string(),
            params.get("browser").cloned().unwrap_or(Value::Null),
        );
        for key in ["focus", "noFocus", "incognito"] {
            meta.insert(
                key.to_string(),
                Value::Bool(params.get(key).and_then(Value::as_bool).unwrap_or(false)),
            );
        }
        meta.insert(
            "tab".to_string(),
            params.get("tab").cloned().unwrap_or(Value::Null),
        );
        meta
    }

    /// `session.request_prepare`：只占位。
    pub fn prepare(&self, params: &Value) -> Result<Value, RequestError> {
        let request_id = normalize_start_token(
            params
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )?;
        if let Some(existing) = self.get(&request_id) {
            if existing.get("state").and_then(Value::as_str) == Some("cancelled") {
                return Err(RequestError::Cancelled(format!(
                    "该 requestId 已被取消：{request_id}"
                )));
            }
            return Ok(json!({"requestId": request_id, "entry": existing}));
        }
        let mut patch = Map::new();
        patch.insert("meta".to_string(), Value::Object(Self::meta_of(params)));
        let entry = self.set(&request_id, "prepared", patch);
        Ok(json!({"requestId": request_id, "entry": entry}))
    }

    /// `session.request_claim`
    pub fn claim(&self, params: &Value) -> Result<Value, RequestError> {
        let request_id = normalize_start_token(
            params
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )?;
        let Some(existing) = self.get(&request_id) else {
            return Err(RequestError::BadArg(format!(
                "requestId 不存在；请先 prepare 或 start：{request_id}"
            )));
        };
        let state = existing.get("state").and_then(Value::as_str).unwrap_or("");
        if state == "cancelled" {
            return Err(RequestError::Cancelled(format!(
                "该 requestId 已被取消：{request_id}"
            )));
        }
        if state != "ready" && state != "claimed" {
            return Err(RequestError::NotReady(format!(
                "会话尚未 ready，不能认领（state={state}）"
            )));
        }
        if state == "claimed" {
            return Ok(json!({"requestId": request_id, "entry": existing}));
        }
        let entry = self.set(&request_id, "claimed", Map::new());
        Ok(json!({"requestId": request_id, "entry": entry}))
    }

    /// `session.request_cancel`
    pub fn cancel(&self, params: &Value) -> Result<Value, RequestError> {
        let request_id = normalize_start_token(
            params
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )?;
        if let Some(existing) = self.get(&request_id) {
            let state = existing.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "cancelled" {
                return Ok(json!({"requestId": request_id, "entry": existing}));
            }
            if state == "starting" {
                return Err(RequestError::Pending(format!(
                    "启动进行中，暂不能取消；稍后用同一 requestId 查询（{request_id}）"
                )));
            }
        }
        let session_id = self
            .get(&request_id)
            .and_then(|entry| {
                entry
                    .get("result")
                    .and_then(|result| result.get("sessionId"))
                    .cloned()
            })
            .unwrap_or(Value::Null);
        let entry = self.set(&request_id, "cancelled", Map::new());
        Ok(json!({"requestId": request_id, "sessionId": session_id, "entry": entry}))
    }

    /// `session.request_status`
    pub fn status(&self, params: &Value) -> Result<Value, RequestError> {
        let request_id = normalize_start_token(
            params
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )?;
        Ok(json!({"requestId": request_id, "entry": self.get(&request_id)}))
    }

    /// `session.request_ready`（start 成功后由 daemon 调用；对外不暴露）。
    pub fn mark_ready(&self, token: &str, result: Value) {
        let mut patch = Map::new();
        patch.insert("result".to_string(), result);
        self.set(token, "ready", patch);
    }
}

#[cfg(test)]
#[path = "start_journal_tests.rs"]
mod tests;
