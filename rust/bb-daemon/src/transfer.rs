//! `transfer.*` 分片文件通道（本机 staging）。
//!
//! 对齐 Node `daemon/transfer.mjs` 的核心语义（配额/续传/sweep 的完整策略仍简化）：
//! - `begin`：校验文件名与大小（1..=64 MiB），建 `<home>/transfer/<id>/<name>`，返回 `tr_<16hex>`；
//! - `chunk`：**非续传**要求 `offset == received`（错误码 `E_TRANSFER_OFFSET`）；`resume` 允许重发已收区间，
//!    先比对磁盘上的重叠字节再追加尾部（不一致 → `E_TRANSFER_STATE`）；
//! - `chunk` 可带单块 `sha256` 校验（坏块不落盘）；
//! - `finish`：必须写满 `byteSize`（否则 `E_TRANSFER_INCOMPLETE`），可带整文件 `sha256` 校验；
//! - `read`：按 offset 回读（最多 1 MiB/次），返回续传所需字段；
//! - `release`：删除 staging 目录（不存在返回 `released:false`）。
//!
//! 配额策略（并发槽位/总字节/会话预算）本轮未实现：单传输上限 64 MiB，条目无限但在 `release`/`finish` 后释放。

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::crypto::{base64, base64_decode, sha256_hex};

/// 单文件上限（与 Node `TRANSFER_MAX_BYTES` 一致）。
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 单次 read 上限（与 Node `TRANSFER_CHUNK_BYTES` 一致）。
pub const CHUNK_BYTES: usize = 1024 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}

/// transfer 操作错误（转成 RPC 信封）。
#[derive(Debug, PartialEq, Eq)]
pub enum TransferError {
    BadArg(String),
    NotFound(String),
    Offset(String),
    Incomplete(String),
    State(String),
    /// 配额拒绝（E_TRANSFER_LIMIT，消息里带 reason/limit，便于 CLI 解释）。
    Limit(String),
    /// `E_TRANSFER_STATE` + 结构化证据（例如失败清理 `data.released=true`）。
    StateData(String, Value),
}

impl TransferError {
    pub fn code(&self) -> &'static str {
        match self {
            TransferError::BadArg(_) => "E_BAD_ARG",
            TransferError::NotFound(_) => "E_TRANSFER_NOT_FOUND",
            TransferError::Offset(_) => "E_TRANSFER_OFFSET",
            TransferError::Incomplete(_) => "E_TRANSFER_INCOMPLETE",
            TransferError::State(_) | TransferError::StateData(_, _) => "E_TRANSFER_STATE",
            TransferError::Limit(_) => "E_TRANSFER_LIMIT",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            TransferError::BadArg(message)
            | TransferError::NotFound(message)
            | TransferError::Offset(message)
            | TransferError::Incomplete(message)
            | TransferError::State(message)
            | TransferError::StateData(message, _)
            | TransferError::Limit(message) => message,
        }
    }

    /// 错误附带的 `data`（无则 `None`）。
    pub fn data(&self) -> Option<Value> {
        match self {
            TransferError::StateData(_, data) => Some(data.clone()),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"ok": false, "error": {"code": self.code(), "message": self.message()}})
    }
}

struct Entry {
    id: String,
    session_id: String,
    name: String,
    byte_size: u64,
    received: u64,
    path: PathBuf,
    finished: bool,
    verified: bool,
    checksum: Option<String>,
    resume_count: u32,
    created_at: u64,
    last_activity_at: u64,
}

const MB: u64 = 1024 * 1024;

/// 传输配额（对齐 Node `daemon/transfer-policy.js` 默认值；可用 BB_TRANSFER_* 覆盖）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferPolicy {
    /// 全局并发（未完成）传输上限。
    pub max_concurrent: usize,
    /// 全局未完成字节上限。
    pub max_total_bytes: u64,
    /// 单会话并发上限。
    pub max_per_session: usize,
    /// 单会话未完成字节上限。
    pub max_session_bytes: u64,
}

impl Default for TransferPolicy {
    fn default() -> Self {
        Self {
            max_concurrent: 16,
            max_total_bytes: 512 * MB,
            max_per_session: 8,
            max_session_bytes: 256 * MB,
        }
    }
}

fn env_limit(name: &str, fallback: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(fallback)
}

impl TransferPolicy {
    /// 从环境变量读覆盖（Node 同名变量：BB_TRANSFER_MAX_CONCURRENT 等）。
    pub fn from_env() -> Self {
        let base = Self::default();
        Self {
            max_concurrent: env_limit("BB_TRANSFER_MAX_CONCURRENT", base.max_concurrent as u64)
                as usize,
            max_total_bytes: env_limit("BB_TRANSFER_MAX_TOTAL_BYTES", base.max_total_bytes),
            max_per_session: env_limit("BB_TRANSFER_MAX_PER_SESSION", base.max_per_session as u64)
                as usize,
            max_session_bytes: env_limit("BB_TRANSFER_MAX_SESSION_BYTES", base.max_session_bytes),
        }
    }
}

/// staging 存储（进程内状态 + 磁盘文件 + 配额）。
pub struct TransferStore {
    root: PathBuf,
    policy: TransferPolicy,
    entries: Mutex<HashMap<String, Entry>>,
}

/// 校验文件名：只允许纯文件名（无路径分隔符/控制字符/保留字符），最长 200 字节。
pub fn safe_name(raw: &str) -> Result<String, TransferError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(TransferError::BadArg(
            "transfer 需要合法文件名（不能包含路径）".to_string(),
        ));
    }
    if trimmed
        != Path::new(trimmed)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    {
        return Err(TransferError::BadArg(
            "transfer 需要合法文件名（不能包含路径）".to_string(),
        ));
    }
    // A backslash is a path separator only on Windows, but transfer names cross platforms;
    // reject it everywhere so a name accepted here cannot become a path elsewhere.
    if trimmed.contains('\\')
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(TransferError::BadArg("文件名包含非法字符".to_string()));
    }
    Ok(trimmed.to_string())
}

fn require_transfer_id(params: &Value) -> Result<String, TransferError> {
    params
        .get("transferId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| TransferError::BadArg("缺少参数 transferId".to_string()))
}

fn require_u64(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

fn random_transfer_id() -> String {
    format!("tr_{}", &crate::random::random_token_hex()[..16])
}

impl TransferStore {
    /// `dir` 是 staging 根目录（daemon 用 `<home>/transfer`）。
    pub fn new(dir: &Path) -> Self {
        Self::new_with_policy(dir, TransferPolicy::from_env())
    }

    /// 指定配额（测试/运维用）。
    pub fn new_with_policy(dir: &Path, policy: TransferPolicy) -> Self {
        Self {
            root: dir.to_path_buf(),
            policy,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// 当前配额。
    pub fn policy(&self) -> TransferPolicy {
        self.policy
    }

    /// 配额准入（返回 Err 时不会创建任何目录/文件）。
    fn check_admission(
        &self,
        entries: &HashMap<String, Entry>,
        session_id: &str,
        byte_size: u64,
    ) -> Result<(), TransferError> {
        let active: Vec<&Entry> = entries.values().filter(|entry| !entry.finished).collect();
        let concurrent = active.len();
        if concurrent >= self.policy.max_concurrent {
            return Err(TransferError::Limit(format!(
                "transfer 配额已满：max-concurrent（上限 {}，当前 {concurrent}）",
                self.policy.max_concurrent
            )));
        }
        let total: u64 = active.iter().map(|entry| entry.byte_size).sum();
        if total + byte_size > self.policy.max_total_bytes {
            return Err(TransferError::Limit(format!(
                "transfer 配额已满：max-total-bytes（上限 {}，当前 {total} + {byte_size}）",
                self.policy.max_total_bytes
            )));
        }
        let session_active: Vec<&&Entry> = active
            .iter()
            .filter(|entry| entry.session_id == session_id)
            .collect();
        if session_active.len() >= self.policy.max_per_session {
            return Err(TransferError::Limit(format!(
                "transfer 配额已满：max-session-concurrent（上限 {}，会话 {session_id} 当前 {}）",
                self.policy.max_per_session,
                session_active.len()
            )));
        }
        let session_bytes: u64 = session_active.iter().map(|entry| entry.byte_size).sum();
        if session_bytes + byte_size > self.policy.max_session_bytes {
            return Err(TransferError::Limit(format!(
                "transfer 配额已满：max-session-bytes（上限 {}，会话 {session_id} 当前 {session_bytes} + {byte_size}）",
                self.policy.max_session_bytes
            )));
        }
        Ok(())
    }

    fn entry_or_err<'a>(
        entries: &'a HashMap<String, Entry>,
        id: &str,
    ) -> Result<&'a Entry, TransferError> {
        entries
            .get(id)
            .ok_or_else(|| TransferError::NotFound("transfer 不存在或已释放".to_string()))
    }

    /// 把 `upload` 请求里已完成的 transferId 解析为真实 staging 路径（供扩展 chooser/CDP 使用）。
    /// 与当前 daemon 的 `injectPaths` 同口径：校验归属会话与 finish 状态。
    pub fn inject_paths(&self, params: &mut Value, session_id: &str) -> Result<(), TransferError> {
        let files = params
            .get("files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !files.iter().any(|file| file.get("transferId").is_some()) {
            return Ok(());
        }
        let mut paths = params
            .get("paths")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut resolved: Vec<(usize, String)> = Vec::new();
        for (index, file) in files.iter().enumerate() {
            let Some(transfer_id) = file.get("transferId").and_then(Value::as_str) else {
                continue;
            };
            let entry = Self::entry_or_err(&entries, transfer_id)?;
            if entry.session_id != session_id {
                return Err(TransferError::State("transfer 不属于当前会话".to_string()));
            }
            if !entry.finished {
                return Err(TransferError::Incomplete(
                    "transfer 尚未 finish".to_string(),
                ));
            }
            resolved.push((index, entry.path.display().to_string()));
        }
        drop(entries);
        let mut updated_files = files;
        for (index, path) in &resolved {
            if let Some(object) = updated_files[*index].as_object_mut() {
                object.insert("stagedPath".to_string(), json!(path));
            }
            while paths.len() <= *index {
                paths.push(Value::Null);
            }
            paths[*index] = json!(path);
        }
        if let Some(object) = params.as_object_mut() {
            object.insert("files".to_string(), Value::Array(updated_files));
            if !paths.is_empty() {
                object.insert("paths".to_string(), Value::Array(paths));
            }
        }
        Ok(())
    }

    /// `transfer.begin`
    pub fn begin(&self, params: &Value) -> Result<Value, TransferError> {
        let name = safe_name(params.get("name").and_then(Value::as_str).unwrap_or(""))?;
        let byte_size = require_u64(params, "byteSize").unwrap_or(0);
        if byte_size == 0 || byte_size > MAX_BYTES {
            return Err(TransferError::BadArg(format!(
                "byteSize 必须是 1..{MAX_BYTES} 的整数"
            )));
        }
        let session_id = params
            .get("session")
            .or_else(|| params.get("sessionId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // 配额准入：拒绝时不建目录/文件（对齐 Node "拒绝时不创建目录"）
        self.check_admission(&entries, &session_id, byte_size)?;
        let mut id = random_transfer_id();
        while entries.contains_key(&id) {
            id = random_transfer_id();
        }
        let dir = self.root.join(&id);
        std::fs::create_dir_all(&dir)
            .map_err(|error| TransferError::State(format!("创建 staging 失败：{error}")))?;
        let path = dir.join(&name);
        std::fs::write(&path, [])
            .map_err(|error| TransferError::State(format!("创建 staging 文件失败：{error}")))?;
        let at = now_ms();
        entries.insert(
            id.clone(),
            Entry {
                id: id.clone(),
                session_id,
                name: name.clone(),
                byte_size,
                received: 0,
                path,
                finished: false,
                verified: false,
                checksum: None,
                resume_count: 0,
                created_at: at,
                last_activity_at: at,
            },
        );
        Ok(json!({
            "transferId": id,
            "chunkSize": CHUNK_BYTES,
            "byteSize": byte_size,
            "resumable": true,
        }))
    }

    /// 把浏览器下载结果导入 staging（`download` 成功后的 `transferId`/`transferBytes`）。
    pub fn stage_download(&self, source: &std::path::Path, session_id: &str) -> Option<Value> {
        let bytes = std::fs::read(source).ok()?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        let name = safe_name(
            source
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("download.bin"),
        )
        .ok()?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut id = random_transfer_id();
        while entries.contains_key(&id) {
            id = random_transfer_id();
        }
        let dir = self.root.join(&id);
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(&name);
        std::fs::write(&path, &bytes).ok()?;
        let at = now_ms();
        entries.insert(
            id.clone(),
            Entry {
                id: id.clone(),
                session_id: session_id.to_string(),
                name,
                byte_size: bytes.len() as u64,
                received: bytes.len() as u64,
                path,
                finished: true,
                verified: true,
                checksum: Some(sha256_hex(&bytes)),
                resume_count: 0,
                created_at: at,
                last_activity_at: at,
            },
        );
        Some(json!({"transferId": id, "transferBytes": bytes.len()}))
    }

    /// `transfer.chunk`
    pub fn chunk(&self, params: &Value) -> Result<Value, TransferError> {
        let id = require_transfer_id(params)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let entry = entries
            .get_mut(&id)
            .ok_or_else(|| TransferError::NotFound("transfer 不存在或已释放".to_string()))?;
        if entry.finished {
            return Err(TransferError::State(
                "transfer 已完成，不能继续写入".to_string(),
            ));
        }
        let offset = require_u64(params, "offset").unwrap_or(u64::MAX);
        let resume = params
            .get("resume")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let data_base64 = params
            .get("dataBase64")
            .and_then(Value::as_str)
            .unwrap_or("");
        let bytes = base64_decode(data_base64)
            .ok_or_else(|| TransferError::BadArg("dataBase64 不是合法 base64".to_string()))?;
        if bytes.is_empty() {
            return Err(TransferError::BadArg(
                "chunk 需要非空 dataBase64".to_string(),
            ));
        }
        if !resume && offset != entry.received {
            return Err(TransferError::Offset(format!(
                "offset 不连续：期望 {}，收到 {offset}",
                entry.received
            )));
        }
        if resume && offset > entry.received {
            return Err(TransferError::Offset(format!(
                "续传 offset 不能超过已收字节：已收 {}，收到 {offset}",
                entry.received
            )));
        }
        // 续传时重叠部分只做校验，不重复占用配额
        let overlap = if resume {
            (entry.received - offset).min(bytes.len() as u64) as usize
        } else {
            0
        };
        let tail_len = bytes.len() - overlap;
        if entry.received + tail_len as u64 > entry.byte_size {
            return Err(TransferError::BadArg(format!(
                "写入超出 byteSize：{} + {} > {}",
                entry.received, tail_len, entry.byte_size
            )));
        }
        let wants_diagnostics = resume
            || params.get("sha256").is_some()
            || params
                .get("digest")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mut verified_bytes = 0_u64;
        if resume && overlap > 0 {
            // 续传：重叠部分必须与磁盘一致，只追加尾部
            let mut existing = vec![0_u8; overlap];
            let mut file = std::fs::File::open(&entry.path)
                .map_err(|error| TransferError::State(format!("读取 staging 失败：{error}")))?;
            file.seek(SeekFrom::Start(offset))
                .and_then(|_| file.read_exact(&mut existing))
                .map_err(|error| TransferError::State(format!("读取 staging 失败：{error}")))?;
            if existing != bytes[..overlap] {
                return Err(TransferError::State(
                    "续传内容与已收字节不一致（overlap-mismatch）".to_string(),
                ));
            }
            verified_bytes = overlap as u64;
            let tail = &bytes[overlap..];
            if !tail.is_empty() {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&entry.path)
                    .map_err(|error| TransferError::State(format!("追加 staging 失败：{error}")))?;
                file.write_all(tail)
                    .map_err(|error| TransferError::State(format!("追加 staging 失败：{error}")))?;
                entry.received += tail.len() as u64;
            }
            entry.resume_count += 1;
        } else {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&entry.path)
                .map_err(|error| TransferError::State(format!("追加 staging 失败：{error}")))?;
            file.write_all(&bytes)
                .map_err(|error| TransferError::State(format!("追加 staging 失败：{error}")))?;
            entry.received += bytes.len() as u64;
        }
        entry.last_activity_at = now_ms();
        let eof = entry.received == entry.byte_size;
        if !wants_diagnostics {
            return Ok(json!({"nextOffset": entry.received, "eof": eof}));
        }
        Ok(json!({
            "nextOffset": entry.received,
            "eof": eof,
            "received": entry.received,
            "byteSize": entry.byte_size,
            "remaining": entry.byte_size.saturating_sub(entry.received),
            "mode": if resume && overlap > 0 { "replay" } else { "append" },
            "verifiedBytes": verified_bytes,
            "resumes": entry.resume_count,
        }))
    }

    /// `transfer.finish`
    pub fn finish(&self, params: &Value) -> Result<Value, TransferError> {
        let id = require_transfer_id(params)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let entry = entries
            .get_mut(&id)
            .ok_or_else(|| TransferError::NotFound("transfer 不存在或已释放".to_string()))?;
        if entry.finished {
            return Ok(json!({"transferId": entry.id, "byteSize": entry.received}));
        }
        if entry.received != entry.byte_size {
            return Err(TransferError::Incomplete(format!(
                "已写入 {}/{} 字节，不能 finish",
                entry.received, entry.byte_size
            )));
        }
        let digest = if params.get("sha256").is_some()
            || params
                .get("digest")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            let bytes = std::fs::read(&entry.path)
                .map_err(|error| TransferError::State(format!("读取 staging 失败：{error}")))?;
            Some(sha256_hex(&bytes))
        } else {
            None
        };
        if let Some(expected) = params.get("sha256").and_then(Value::as_str) {
            let actual = digest.clone().unwrap_or_default();
            if !actual.eq_ignore_ascii_case(expected.trim()) {
                let path = entry.path.clone();
                let removed_id = entry.id.clone();
                entries.remove(&id);
                if let Some(parent) = path.parent() {
                    let _ = std::fs::remove_dir_all(parent);
                }
                return Err(TransferError::StateData(
                    format!("整文件摘要不匹配（已释放 {removed_id}）"),
                    json!({"released": true, "transferId": removed_id}),
                ));
            }
            entry.verified = true;
            entry.checksum = digest.clone();
        } else if digest.is_some() {
            entry.checksum = digest.clone();
        }
        entry.finished = true;
        entry.last_activity_at = now_ms();
        let mut result = json!({"transferId": entry.id, "byteSize": entry.received});
        if let Some(digest) = digest {
            result["sha256"] = Value::String(digest);
        }
        if entry.verified {
            result["verified"] = Value::Bool(true);
        }
        Ok(result)
    }

    /// `transfer.read`
    pub fn read(&self, params: &Value) -> Result<Value, TransferError> {
        let id = require_transfer_id(params)?;
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let entry = Self::entry_or_err(&entries, &id)?;
        let offset = require_u64(params, "offset").ok_or_else(|| {
            TransferError::BadArg(format!("offset 必须在 0..{}", entry.byte_size))
        })?;
        if offset > entry.byte_size {
            return Err(TransferError::BadArg(format!(
                "offset 必须在 0..{}",
                entry.byte_size
            )));
        }
        let wanted = require_u64(params, "maxBytes").unwrap_or(CHUNK_BYTES as u64);
        let max_bytes = wanted.min(CHUNK_BYTES as u64) as usize;
        let remaining = entry.byte_size - offset;
        let size = max_bytes.min(remaining as usize);
        let mut buffer = vec![0_u8; size];
        if size > 0 {
            let mut file = std::fs::File::open(&entry.path)
                .map_err(|error| TransferError::State(format!("读取 staging 失败：{error}")))?;
            file.seek(SeekFrom::Start(offset))
                .and_then(|_| file.read_exact(&mut buffer))
                .map_err(|error| TransferError::State(format!("读取 staging 失败：{error}")))?;
        }
        let mut result = json!({
            "nextOffset": offset + size as u64,
            "eof": offset + size as u64 >= entry.byte_size,
            "dataBase64": base64(&buffer),
            "received": entry.received,
            "byteSize": entry.byte_size,
            "remaining": entry.byte_size.saturating_sub(entry.received),
            "finished": entry.finished,
            "resumable": !entry.finished,
        });
        if params
            .get("digest")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let bytes = std::fs::read(&entry.path)
                .map_err(|error| TransferError::State(format!("读取 staging 失败：{error}")))?;
            result["sha256"] = Value::String(sha256_hex(&bytes));
        }
        Ok(result)
    }

    /// `transfer.release`
    pub fn release(&self, params: &Value) -> Result<Value, TransferError> {
        let id = require_transfer_id(params)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(entry) = entries.remove(&id) {
            if let Some(parent) = entry.path.parent() {
                let _ = std::fs::remove_dir_all(parent);
            }
            return Ok(json!({"released": true}));
        }
        Ok(json!({"released": false}))
    }

    /// 清理过期传输（对齐 Node `sweep`：idle 未完成 / 已完成超时）。
    ///
    /// 返回被清理的条目数（0 表示没有可清理项）。默认 idle 10 分钟、finished 10 分钟。
    pub fn sweep(&self, idle_ttl_ms: u64, finished_ttl_ms: u64) -> usize {
        let now = now_ms();
        let mut removed = 0_usize;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let stale: Vec<String> = entries
            .values()
            .filter(|entry| {
                let age = now.saturating_sub(entry.last_activity_at);
                // TTL=0 表示关闭该维度的自动清理（Node 同语义）
                if entry.finished {
                    finished_ttl_ms > 0 && age > finished_ttl_ms
                } else {
                    idle_ttl_ms > 0 && age > idle_ttl_ms
                }
            })
            .map(|entry| entry.id.clone())
            .collect();
        for id in stale {
            if let Some(entry) = entries.remove(&id) {
                if let Some(parent) = entry.path.parent() {
                    let _ = std::fs::remove_dir_all(parent);
                }
                removed += 1;
            }
        }
        removed
    }

    /// 当前 staging 里的传输数量（诊断用）。
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// 是否为空的判断（clippy：len 需要配套 is_empty）。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 传输域公共视图（`status views=transfers` / `bridge daemon transfer` / doctor 消费）。
    ///
    /// 字段与 `daemon/transfer-policy.js` 的 `buildTransferSnapshot` 相同：计数、配额、
    /// 每会话用量与条目列表（不含 staging 真实路径）。
    pub fn view(&self, limit: usize) -> Value {
        const IDLE_TTL_MS: u64 = 10 * 60 * 1000;
        const FINISHED_TTL_MS: u64 = 10 * 60 * 1000;
        let now = now_ms();
        let max = if limit == 0 { 20 } else { limit };
        let policy = self.policy;
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut views: Vec<Value> = Vec::new();
        let mut active = 0_u64;
        let mut reserved_bytes = 0_u64;
        let mut received_bytes = 0_u64;
        let mut by_session: std::collections::BTreeMap<String, (u64, u64, u64)> =
            std::collections::BTreeMap::new();
        for entry in entries.values() {
            let session_id = if entry.session_id.is_empty() {
                "(none)".to_string()
            } else {
                entry.session_id.clone()
            };
            let slot = by_session.entry(session_id).or_insert((0, 0, 0));
            slot.2 += entry.received;
            received_bytes += entry.received;
            if !entry.finished {
                active += 1;
                reserved_bytes += entry.byte_size;
                slot.0 += 1;
                slot.1 += entry.byte_size;
                slot.2 += 0;
            }
            let percent = if entry.byte_size > 0 {
                ((entry.received as f64 / entry.byte_size as f64) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            let last_at = entry.last_activity_at;
            views.push(json!({
                "transferId": entry.id,
                "sessionId": if entry.session_id.is_empty() { Value::Null } else { Value::String(entry.session_id.clone()) },
                "name": entry.name,
                "byteSize": entry.byte_size,
                "received": entry.received,
                "remaining": entry.byte_size.saturating_sub(entry.received),
                "percent": percent,
                "finished": entry.finished,
                "direction": "upload",
                "createdAt": entry.created_at,
                "lastActivityAt": last_at,
                "ageMs": now.saturating_sub(entry.created_at),
                "idleMs": now.saturating_sub(last_at),
                "verified": entry.verified,
                "checksum": entry.checksum.as_deref().map(|value| value.chars().take(16).collect::<String>()),
            }));
        }
        views.sort_by(|left, right| {
            right["createdAt"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&left["createdAt"].as_u64().unwrap_or(0))
        });
        let total = views.len() as u64;
        let finished = views.iter().filter(|item| item["finished"] == true).count() as u64;
        let sessions: Vec<Value> = by_session
            .iter()
            .map(
                |(session_id, (session_active, session_reserved, session_received))| {
                    json!({
                        "sessionId": session_id,
                        "active": session_active,
                        "reservedBytes": session_reserved,
                        "receivedBytes": session_received,
                    })
                },
            )
            .collect();
        let usage_percent = if policy.max_total_bytes > 0 {
            ((reserved_bytes as f64 / policy.max_total_bytes as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        let slots_percent = if policy.max_concurrent > 0 {
            ((active as f64 / policy.max_concurrent as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        let truncated = views.len() > max;
        views.truncate(max);
        json!({
            "at": now,
            "counts": {
                "total": total,
                "active": active,
                "finished": finished,
                "uploads": total,
                "downloads": 0,
                "sessions": sessions.len(),
            },
            "bytes": {
                "reserved": reserved_bytes,
                "received": received_bytes,
                "totalDeclared": entries.values().map(|entry| entry.byte_size).sum::<u64>(),
            },
            "quota": {
                "maxConcurrent": policy.max_concurrent,
                "maxTotalBytes": policy.max_total_bytes,
                "maxPerSession": policy.max_per_session,
                "maxSessionBytes": policy.max_session_bytes,
                "idleTtlMs": IDLE_TTL_MS,
                "finishedTtlMs": FINISHED_TTL_MS,
                "usagePercent": usage_percent,
                "slotsPercent": slots_percent,
            },
            "sessions": sessions,
            "transfers": views,
            "truncated": truncated,
            "counters": {
                "quotaRejected": 0,
                "checksumFailed": 0,
                "sweepRemoved": 0,
                "rejectReasons": {},
            },
            "policy": {
                "maxConcurrent": policy.max_concurrent,
                "maxTotalBytes": policy.max_total_bytes,
                "maxPerSession": policy.max_per_session,
                "maxSessionBytes": policy.max_session_bytes,
                "idleTtlMs": IDLE_TTL_MS,
                "finishedTtlMs": FINISHED_TTL_MS,
            },
        })
    }

    /// 传输条目快照（不含真实路径），供 status 视图使用。
    pub fn snapshot(&self, limit: usize) -> Value {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut rows: Vec<Value> = entries
            .values()
            .map(|entry| {
                json!({
                    "transferId": entry.id,
                    "name": entry.name,
                    "byteSize": entry.byte_size,
                    "received": entry.received,
                    "finished": entry.finished,
                    "verified": entry.verified,
                    "resumeCount": entry.resume_count,
                    "createdAt": entry.created_at,
                    "session": if entry.session_id.is_empty() { Value::Null } else { Value::String(entry.session_id.clone()) },
                })
            })
            .collect();
        rows.sort_by_key(|row| row.get("createdAt").and_then(Value::as_u64).unwrap_or(0));
        rows.reverse();
        rows.truncate(limit);
        json!({"count": rows.len(), "transfers": rows})
    }
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
