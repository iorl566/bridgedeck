//! daemon 运行时状态 + `/health` / `/rpc status` 载荷 + `daemon.json` 生命周期（P3.2）。
//!
//! 字段对齐（只读 Node 实现，不臆造）：
//! - [`DaemonState::health_payload`] 的键集合与 `daemon/health.js` `healthPayload()` 一致
//!    （`ok/service/protocol/version/pid/uptimeMs/port/tls/bind/publicUrl/browsers/sessions`）；
//! - [`DaemonState::status_payload`] 顶层 13 键与 Node `buildStatus()` 一致；其中
//!    `auth` / `compatibility` / `recovery` 由冻结模板回填（见 [`crate::status_template`]），
//!    其余从本进程状态派生；
//! - `daemon.json` 字段与 `daemon/server.mjs writeDaemonJson()` 一致：
//!    `pid/port/token/version/startedAt/tls`，原子写（临时文件 + rename），只清理属于自己的文件。
//!
//! 约束：token 只出现在内存与 `daemon.json`；`Debug` 手工打码，任何日志/错误都不带它。

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bb_audit::AuditLog;
use serde_json::{json, Value};

use crate::random::random_token_hex;
use crate::{DAEMON_JSON_NAME, DAEMON_VERSION, PROTOCOL_VERSION, SERVICE};

/// 当前 epoch 毫秒（与 Node `Date.now()` 同单位）。
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

/// daemon 运行时状态（不含扩展连接/会话表——本切片没有）。
/// 一个已连接的扩展实例：描述 + 写端（reader 线程持有读端，写端 clone 出来共享）。
pub struct ExtensionHandle {
    pub instance_id: String,
    pub info: Value,
    writer: std::sync::Mutex<std::net::TcpStream>,
}

impl ExtensionHandle {
    pub fn new(instance_id: String, info: Value, writer: std::net::TcpStream) -> Self {
        Self {
            instance_id,
            info,
            writer: std::sync::Mutex::new(writer),
        }
    }

    /// 向该实例写一帧文本（frame 由调用方编码好）。
    pub fn write_frame(&self, frame: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| std::io::Error::other("extension writer poisoned"))?;
        guard.write_all(frame)?;
        guard.flush()
    }
}

/// 在途命令登记（P2：in-flight/cancel/abort）。
pub struct InflightEntry {
    pub call_id: u64,
    pub method: String,
    pub session: Option<String>,
    pub started_at: i64,
    pub cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// 等待扩展响应的接收端（发送端存进 `pending`，收到 `call-res` 时投递）。
pub type ReplySender = std::sync::mpsc::Sender<Value>;

/// 当前 daemon 协议的特性矩阵（来自冻结 status 模板的 `compatibility.daemon.features`）。
fn daemon_feature_matrix() -> &'static Value {
    static FEATURES: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        crate::status_template::compatibility_block(json!([]))
            .get("daemon")
            .and_then(|daemon| daemon.get("features"))
            .cloned()
            .unwrap_or_else(|| json!({}))
    });
    &FEATURES
}

/// 构造 `compatibility.browsers`：每个已连接扩展一条 `{instanceId, protocol, features}`。
///
/// `/ws` 握手只接受协议主版本 2 的扩展（见 `extension::protocol_major_supported`），
/// 这些扩展与当前 daemon 的特性可用性相同，因此复用 daemon 特性矩阵并只把每个特性的
/// `actual` 替换成对端实际上报的协议版本；不臆造扩展能力位。
fn compatibility_browsers(extensions: &[Value]) -> Vec<Value> {
    let base = daemon_feature_matrix();
    extensions
        .iter()
        .map(|info| {
            let protocol = info
                .get("protocol")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("2.0")
                .to_string();
            let mut features = base.clone();
            if let Some(object) = features.as_object_mut() {
                for feature in object.values_mut() {
                    if let Some(feature) = feature.as_object_mut() {
                        feature.insert("actual".to_string(), json!(protocol));
                    }
                }
            }
            json!({
                "instanceId": info.get("instanceId").cloned().unwrap_or(Value::Null),
                "protocol": protocol,
                "features": features,
            })
        })
        .collect()
}

pub struct DaemonState {
    pid: u32,
    port: u16,
    started_at: i64,
    home: PathBuf,
    /// 审计写入器；`None` 表示审计不可用（daemon 仍正常服务，stderr 已显式报错）。
    audit: Option<AuditLog>,
    token: std::sync::RwLock<String>,
    /// 已连接的扩展实例。`/ws` 握手成功后写入。
    extensions: std::sync::Mutex<Vec<std::sync::Arc<ExtensionHandle>>>,
    /// 在途命令：callId → 响应投递端。
    pending: std::sync::Mutex<std::collections::HashMap<u64, ReplySender>>,
    /// 会话归属：sessionId → instanceId（`session.start` 响应里回填）。
    sessions: std::sync::Mutex<std::collections::HashMap<String, String>>,
    /// 会话记录：sessionId → { tabId/windowId/url/title/... }（`session.list`/`session.stop` 用）。
    session_records: std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>,
    /// 命令序号（`call` 帧的 id）。
    call_seq: std::sync::atomic::AtomicU64,
    /// 配对码/设备存储（pair.*）。
    pairing: crate::pairing::PairingStore,
    /// 文件传输 staging（transfer.*）。
    transfer: crate::transfer::TransferStore,
    /// session.start 预写日志（session.request_*）。
    start_journal: crate::start_journal::StartJournal,
    /// 在途命令：callId/commandId → 登记项（P2 in-flight/cancel）。
    inflight: std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<InflightEntry>>>,
    /// 会话运行日志（P3：session.run_log / recipe draft）。
    run_log: crate::run_log::RunLog,
    /// 意图账本 WAL（P3：intent_wal + ledger.request）。
    intent_wal: crate::intent_wal::IntentWal,
    /// 会话命令队列（优先级/背压；P0 深度）。
    session_queues: std::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<crate::session_queue::SessionQueue>>,
    >,
    /// 协作上下文（P7 深度：cooperate.sync 发放的 context_id）。
    contexts: crate::control_context::ContextRegistry,
    /// 本机 RPC 读限流（P5）。
    rate_limiter: crate::rate_limit::RpcRateLimiter,
    /// Tab 控制权/租约（P4：session.claim_control / release / handoff / mode）。
    controls: crate::tab_control::ControlRegistry,
    /// 会话串行锁：同一会话的命令按顺序执行（P2 queue）。
    session_locks:
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::Mutex<()>>>>,
    /// 命令队列诊断统计（`status views=queues` / `bridge daemon queue`）。
    command_stats: crate::command_stats::CommandStats,
    /// 批处理会话 + 配额（`batch.*`）。
    batch: crate::batch::BatchStore,
}

impl DaemonState {
    /// 生成新 token 并记录启动时间。
    pub fn new(port: u16, home: PathBuf) -> Self {
        Self::with_token(port, home, random_token_hex())
    }

    /// 指定 token（测试用；生产入口走 [`DaemonState::new`]）。
    pub fn with_token(port: u16, home: PathBuf, token: String) -> Self {
        let home_for_stores = home.clone();
        let state = Self {
            pid: std::process::id(),
            port,
            started_at: now_ms(),
            home,
            audit: None,
            token: std::sync::RwLock::new(token),
            extensions: std::sync::Mutex::new(Vec::new()),
            pending: std::sync::Mutex::new(std::collections::HashMap::new()),
            sessions: std::sync::Mutex::new(std::collections::HashMap::new()),
            session_records: std::sync::Mutex::new(std::collections::HashMap::new()),
            call_seq: std::sync::atomic::AtomicU64::new(1),
            pairing: crate::pairing::PairingStore::new(&home_for_stores),
            transfer: crate::transfer::TransferStore::new(&home_for_stores.join("transfer")),
            start_journal: crate::start_journal::StartJournal::new(&home_for_stores),
            inflight: std::sync::Mutex::new(std::collections::HashMap::new()),
            session_locks: std::sync::Mutex::new(std::collections::HashMap::new()),
            run_log: crate::run_log::RunLog::new(
                std::env::var("BB_RUN_LOG_CAP")
                    .ok()
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .filter(|value| *value > 0)
                    .unwrap_or(crate::run_log::DEFAULT_CAP),
            ),
            intent_wal: crate::intent_wal::IntentWal::new(&home_for_stores),
            controls: crate::tab_control::ControlRegistry::new(),
            rate_limiter: crate::rate_limit::RpcRateLimiter::from_env(),
            contexts: crate::control_context::ContextRegistry::new(),
            session_queues: std::sync::Mutex::new(std::collections::HashMap::new()),
            command_stats: crate::command_stats::CommandStats::new(),
            batch: crate::batch::BatchStore::new(),
        };
        state.load_sessions();
        state
    }

    /// 会话持久化文件（与当前 daemon 共用 `sessions.json` 形状）。
    fn sessions_path(&self) -> PathBuf {
        self.home.join("sessions.json")
    }

    /// 把会话记录写入 `sessions.json`（原子替换；`connected` 是运行时字段不落盘）。
    fn save_sessions(&self) {
        let mut list: Vec<Value> = self
            .session_records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .cloned()
            .collect();
        for record in &mut list {
            if let Some(object) = record.as_object_mut() {
                object.remove("connected");
            }
        }
        let payload = json!({"version": 1, "sessions": list});
        let target = self.sessions_path();
        let temp = target.with_file_name("sessions.json.tmp");
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&temp, payload.to_string()).is_ok() {
            let _ = std::fs::rename(&temp, &target);
        }
    }

    /// 启动时恢复会话记录并重新绑定实例（扩展带同一 instanceId 重连后即可继续操作）。
    fn load_sessions(&self) {
        let Ok(text) = std::fs::read_to_string(self.sessions_path()) else {
            return;
        };
        let Ok(payload) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let items = payload
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut records = self
            .session_records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut bindings: Vec<(String, String, Option<u64>)> = Vec::new();
        for mut record in items {
            let Some(session_id) = record
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            if let Some(object) = record.as_object_mut() {
                object.insert("restored".to_string(), Value::Bool(true));
                object.remove("connected");
            }
            let instance_id = record
                .get("instanceId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let tab_id = record.get("tabId").and_then(Value::as_u64);
            records.insert(session_id.clone(), record);
            if let Some(instance_id) = instance_id {
                bindings.push((session_id, instance_id, tab_id));
            }
        }
        drop(records);
        for (session_id, instance_id, tab_id) in bindings {
            self.bind_session(&session_id, &instance_id);
            if let Some(tab_id) = tab_id {
                self.controls.register(tab_id, &session_id);
            }
        }
    }

    /// 会话运行日志。
    pub fn run_log(&self) -> &crate::run_log::RunLog {
        &self.run_log
    }

    /// 意图账本 WAL。
    pub fn intent_wal(&self) -> &crate::intent_wal::IntentWal {
        &self.intent_wal
    }

    /// 命令队列诊断统计。
    pub fn command_stats(&self) -> &crate::command_stats::CommandStats {
        &self.command_stats
    }

    /// 批处理会话/配额存储。
    pub fn batch(&self) -> &crate::batch::BatchStore {
        &self.batch
    }

    /// 更新会话记录里的 url/title（navigate 结果回写；与 Node `route.session.url` 同语义）。
    pub fn update_session_url_title(
        &self,
        session_id: &str,
        url: Option<&str>,
        title: Option<&str>,
    ) {
        let mut records = self
            .session_records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(record) = records.get_mut(session_id).and_then(Value::as_object_mut) {
            if let Some(url) = url.filter(|value| !value.is_empty()) {
                record.insert("url".to_string(), Value::String(url.to_string()));
            }
            if let Some(title) = title.filter(|value| !value.is_empty()) {
                record.insert("title".to_string(), Value::String(title.to_string()));
            }
        }
        drop(records);
        self.save_sessions();
    }

    /// Tab 控制权/租约。
    pub fn controls(&self) -> &crate::tab_control::ControlRegistry {
        &self.controls
    }

    /// 取会话命令队列（不存在则创建；容量由 BB_SESSION_QUEUE_MAX 控制，缺省 256）。
    pub fn session_queue(
        &self,
        session: &str,
    ) -> std::sync::Arc<crate::session_queue::SessionQueue> {
        let capacity = std::env::var("BB_SESSION_QUEUE_MAX")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(256);
        let mut queues = self
            .session_queues
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        queues
            .entry(session.to_string())
            .or_insert_with(|| {
                std::sync::Arc::new(crate::session_queue::SessionQueue::new(capacity))
            })
            .clone()
    }

    /// 会话结束时丢弃队列。
    pub fn forget_session_queue(&self, session: &str) {
        let mut queues = self
            .session_queues
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        queues.remove(session);
    }

    /// 全部会话队列指标（`queue.metrics`）：等待分布 / 优先级服务数 / 背压拒绝数。
    pub fn session_queue_metrics(&self) -> Vec<serde_json::Value> {
        let queues = self
            .session_queues
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut rows: Vec<(String, serde_json::Value)> = queues
            .iter()
            .map(|(session, queue)| (session.clone(), queue.metrics()))
            .collect();
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        rows.into_iter()
            .map(|(session, metrics)| serde_json::json!({"session": session, "metrics": metrics}))
            .collect()
    }

    /// 协作上下文注册表。
    pub fn contexts(&self) -> &crate::control_context::ContextRegistry {
        &self.contexts
    }

    /// 本机 RPC 限流器。
    pub fn rate_limiter(&self) -> &crate::rate_limit::RpcRateLimiter {
        &self.rate_limiter
    }

    /// 登记在途命令（callId 与可选 commandId 都指向同一条目）。
    pub fn inflight_register(
        &self,
        call_id: u64,
        command_id: Option<&str>,
        method: &str,
        session: Option<String>,
    ) -> std::sync::Arc<InflightEntry> {
        let entry = std::sync::Arc::new(InflightEntry {
            call_id,
            method: method.to_string(),
            session,
            started_at: now_ms(),
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let mut map = self
            .inflight
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        map.insert(call_id.to_string(), std::sync::Arc::clone(&entry));
        if let Some(command_id) = command_id.filter(|value| !value.is_empty()) {
            map.insert(command_id.to_string(), std::sync::Arc::clone(&entry));
        }
        entry
    }

    /// 完成时清理（callId/commandId 两个键都清）。
    pub fn inflight_finish(&self, call_id: u64, command_id: Option<&str>) {
        let mut map = self
            .inflight
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        map.remove(&call_id.to_string());
        if let Some(command_id) = command_id.filter(|value| !value.is_empty()) {
            map.remove(command_id);
        }
    }

    /// 某个 key（callId/commandId）是否已有在途命令。
    pub fn inflight_contains(&self, key: &str) -> bool {
        let map = self
            .inflight
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        map.contains_key(key)
    }

    /// 按 rpc_id（callId 或调用方 commandId）取消在途命令。
    pub fn inflight_cancel(&self, key: &str) -> Option<std::sync::Arc<InflightEntry>> {
        let map = self
            .inflight
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        map.get(key).map(|entry| {
            entry
                .cancelled
                .store(true, std::sync::atomic::Ordering::SeqCst);
            std::sync::Arc::clone(entry)
        })
    }

    /// 在途命令快照（诊断/测试用）。
    pub fn inflight_snapshot(&self) -> Vec<(String, String, bool)> {
        let map = self
            .inflight
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (key, entry) in map.iter() {
            if !seen.insert(entry.call_id) {
                continue;
            }
            out.push((
                key.clone(),
                entry.method.clone(),
                entry.cancelled.load(std::sync::atomic::Ordering::SeqCst),
            ));
        }
        out
    }

    /// 取会话串行锁（同一会话的命令串行；不同会话并行）。
    pub fn session_lock(&self, session: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
        let mut locks = self
            .session_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        std::sync::Arc::clone(
            locks
                .entry(session.to_string())
                .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(()))),
        )
    }

    /// 会话结束时清理串行锁（避免无界增长）。
    pub fn forget_session_lock(&self, session: &str) {
        let mut locks = self
            .session_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        locks.remove(session);
    }

    /// 登记一条会话记录（同时把它登记进 tab 控制权状态）。
    pub fn put_session_record(&self, session_id: &str, record: serde_json::Value) {
        let tab_id = record.get("tabId").and_then(serde_json::Value::as_u64);
        let mut records = self
            .session_records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        records.insert(session_id.to_string(), record);
        drop(records);
        if let Some(tab_id) = tab_id {
            self.controls.register(tab_id, session_id);
        }
        self.save_sessions();
    }

    /// 读取会话记录。
    pub fn session_record(&self, session_id: &str) -> Option<serde_json::Value> {
        self.session_records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
            .cloned()
    }

    /// 删除会话记录（返回被删记录）。
    pub fn remove_session_record(&self, session_id: &str) -> Option<serde_json::Value> {
        let removed = self
            .session_records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
        self.save_sessions();
        removed
    }

    /// 全部会话记录（附运行时 `connected`；按创建顺序不稳定，调用方自行排序）。
    pub fn session_records(&self) -> Vec<serde_json::Value> {
        let mut records: Vec<Value> = self
            .session_records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(session_id, record)| {
                let mut record = record.clone();
                let connected = self.instance_for_session(session_id).is_some();
                if let Some(object) = record.as_object_mut() {
                    object.insert("connected".to_string(), Value::Bool(connected));
                }
                record
            })
            .collect();
        // 与当前 daemon 一致：稳定按 startedAt 升序，便于列表/恢复顺序判断。
        records.sort_by_key(|record| {
            (
                record.get("startedAt").and_then(Value::as_u64).unwrap_or(0),
                record
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            )
        });
        records
    }

    /// 取消会话归属（instance 断开/stop 时）。
    pub fn unbind_session(&self, session_id: &str) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(session_id);
        }
    }

    /// 配对存储。
    pub fn pairing(&self) -> &crate::pairing::PairingStore {
        &self.pairing
    }

    /// 传输 staging 存储。
    pub fn transfer(&self) -> &crate::transfer::TransferStore {
        &self.transfer
    }

    /// session.start 预写日志。
    pub fn start_journal(&self) -> &crate::start_journal::StartJournal {
        &self.start_journal
    }

    /// 登记一个已通过 `/ws` 握手的扩展实例。
    pub fn register_extension(&self, handle: std::sync::Arc<ExtensionHandle>) {
        if let Ok(mut list) = self.extensions.lock() {
            list.retain(|item| item.instance_id != handle.instance_id);
            list.push(handle);
        }
    }

    /// 注销一条**当前**扩展连接（`handle` 必须仍是该实例的注册句柄），并让它的在途命令失败。
    ///
    /// 同一实例重连时旧连接可能晚于新连接退出：旧连接清理不能移除新连接，也不能清掉
    /// 新连接的在途命令。会话记录按 Node `dropInstance` 语义**保留**（断开只影响
    /// `connected` 计算），这样设置切换/WS 抖动重连后同一实例的会话仍可继续使用。
    pub fn unregister_extension(
        &self,
        instance_id: &str,
        handle: &std::sync::Arc<ExtensionHandle>,
    ) {
        {
            let Ok(mut list) = self.extensions.lock() else {
                return;
            };
            let Some(position) = list.iter().position(|item| item.instance_id == instance_id)
            else {
                return;
            };
            if !std::sync::Arc::ptr_eq(&list[position], handle) {
                // 该实例已经换了新连接：这次是旧连接迟到的清理，什么都不动。
                return;
            }
            list.remove(position);
        }
        if let Ok(mut pending) = self.pending.lock() {
            for sender in pending.values() {
                let _ = sender.send(serde_json::json!({
                    "ok": false,
                    "error": {"code": "E_NO_BROWSER", "message": "浏览器实例已断开"}
                }));
            }
            pending.clear();
        }
    }

    /// 当前已连接的扩展实例描述（`browsers` 方法的数据源）。
    pub fn extensions(&self) -> Vec<Value> {
        self.extensions
            .lock()
            .map(|list| list.iter().map(|item| item.info.clone()).collect())
            .unwrap_or_default()
    }

    /// 已连接实例句柄（转发命令用）。
    pub fn extension_handles(&self) -> Vec<std::sync::Arc<ExtensionHandle>> {
        self.extensions
            .lock()
            .map(|list| list.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 取下一个命令 id。
    pub fn next_call_id(&self) -> u64 {
        self.call_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    /// 登记一个在途命令，返回等待响应的一端。
    pub fn register_pending(&self, id: u64) -> std::sync::mpsc::Receiver<Value> {
        let (sender, receiver) = std::sync::mpsc::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, sender);
        }
        receiver
    }

    /// 扩展回包：按 id 投递给等待方；未知 id 静默丢弃（可能是超时后才到的迟到响应）。
    pub fn resolve_pending(&self, id: u64, message: Value) -> bool {
        let sender = self.pending.lock().ok().and_then(|mut map| map.remove(&id));
        match sender {
            Some(sender) => sender.send(message).is_ok(),
            None => false,
        }
    }

    /// 记录会话归属（`session.start` 成功后调用）。
    pub fn bind_session(&self, session_id: &str, instance_id: &str) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.insert(session_id.to_string(), instance_id.to_string());
        }
    }

    /// 按会话 id 找实例；会话未登记返回 `None`。
    pub fn instance_for_session(
        &self,
        session_id: &str,
    ) -> Option<std::sync::Arc<ExtensionHandle>> {
        let owner = self
            .sessions
            .lock()
            .ok()
            .and_then(|sessions| sessions.get(session_id).cloned())?;
        self.extension_handles()
            .into_iter()
            .find(|handle| handle.instance_id == owner)
    }

    /// 挂上审计写入器（由 `serve()` 在 `AuditLog::open` 成功后调用）。
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = Some(audit);
        self
    }

    /// 审计写入器；审计目录创建失败时为 `None`（请求路径照常工作）。
    pub fn audit(&self) -> Option<&AuditLog> {
        self.audit.as_ref()
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// RPC token（只用于 HTTP 头比较；**不要**写日志）。
    pub fn token(&self) -> String {
        self.token
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// 轮换 token（P5 local_auth maintenance）：调用方负责随后原子写 daemon.json。
    pub fn set_token(&self, token: &str) {
        *self
            .token
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = token.to_string();
    }

    /// 启动时间（epoch 毫秒）。
    pub fn started_at(&self) -> i64 {
        self.started_at
    }

    /// `Date.now() - startedAt`（与 Node `/health.uptimeMs` 同口径）。
    pub fn uptime_ms(&self) -> u64 {
        now_ms().saturating_sub(self.started_at).max(0) as u64
    }

    /// 常量时间风格的 token 比较（长度先比，再逐字节累计差异）。
    pub fn token_matches(&self, header: Option<&str>) -> bool {
        let Some(candidate) = header else {
            return false;
        };
        let token = self
            .token
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let expected = token.as_bytes();
        let candidate = candidate.as_bytes();
        if expected.is_empty() || candidate.len() != expected.len() {
            return false;
        }
        let mut diff = 0_u8;
        for (left, right) in expected.iter().zip(candidate.iter()) {
            diff |= left ^ right;
        }
        diff == 0
    }

    /// `daemon.json` 路径。
    pub fn daemon_json_path(&self) -> PathBuf {
        self.home.join(DAEMON_JSON_NAME)
    }

    /// `daemon.json` 内容（字段顺序与 Node 写入一致；`tls` 固定 false）。
    pub fn daemon_json(&self) -> Value {
        json!({
            "pid": self.pid,
            "port": self.port,
            "token": self.token(),
            "version": DAEMON_VERSION,
            "startedAt": self.started_at,
            "tls": false,
            "protocol": crate::state::PROTOCOL_VERSION,
            "protocolVersion": crate::state::PROTOCOL_VERSION,
            "features": ["context-v1", "lease-v2", "queue-v1", "run-log-failed"],
        })
    }

    /// 原子写 `daemon.json`：先写 `daemon.json.<pid>.tmp` 再 rename。
    pub fn write_daemon_json(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.home)?;
        let path = self.daemon_json_path();
        let temp = self
            .home
            .join(format!("{DAEMON_JSON_NAME}.{pid}.tmp", pid = self.pid));
        let bytes = serde_json::to_vec(&self.daemon_json()).map_err(std::io::Error::other)?;
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }

    /// 只清理属于本进程的 `daemon.json`（Node `removeDaemonJsonOwned()` 同语义）。
    pub fn remove_daemon_json_owned(&self) {
        let Ok(text) = std::fs::read_to_string(self.daemon_json_path()) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if value.get("pid").and_then(Value::as_u64) == Some(u64::from(self.pid)) {
            let _ = std::fs::remove_file(self.daemon_json_path());
        }
    }

    /// `GET /health` 载荷：字段与 Node `health.healthPayload()` 一致。
    pub fn health_payload(&self) -> Value {
        // `browsers` / `sessions` 取本进程实时连接与活动会话数（Node `healthPayload` 同源）。
        let browsers = self.extensions().len();
        let sessions = self.session_records().len();
        json!({
            "ok": true,
            "service": SERVICE,
            "protocol": PROTOCOL_VERSION,
            "version": DAEMON_VERSION,
            "pid": self.pid,
            "uptimeMs": self.uptime_ms(),
            "port": self.port,
            "tls": false,
            "bind": crate::BIND_ADDRESS,
            "publicUrl": Value::Null,
            "browsers": browsers,
            "sessions": sessions,
        })
    }

    /// `/rpc status` 的快路径：静态大块（auth / compatibility）走**预序列化字符串**，
    /// 动态字段（pid/port/uptime/recovery 时间）现场拼接。
    ///
    /// 为什么需要：`status_payload()` 每请求 clone 74 KB 模板 + 序列化 38 KB JSON，
    /// 实测占 status 延迟约 2/3（p50 1.6 ms 里约 1.0 ms）。这里把静态部分在启动时序列化一次，
    /// 之后每请求只做格式串拼接。对外 JSON 结构不变（`diff-daemon` 门禁保证）。
    pub fn status_payload_text(&self) -> String {
        let recovery =
            crate::status_template::recovery_block(now_ms(), self.started_at, self.uptime_ms());
        let recovery_json = serde_json::to_string(&recovery).unwrap_or_else(|_| "null".to_string());
        // 实时字段：扩展/会话/在途/队列。静态大块（auth / compatibility）仍走预序列化，
        // compatibility 里的 browsers 用一次字符串替换注入（避免每请求序列化 74KB 模板）。
        let extensions = self.extensions();
        let browsers_json = serde_json::to_string(&extensions).unwrap_or_else(|_| "[]".to_string());
        let compatibility_browsers_json =
            serde_json::to_string(&compatibility_browsers(&extensions))
                .unwrap_or_else(|_| "[]".to_string());
        let sessions_json =
            serde_json::to_string(&self.session_records()).unwrap_or_else(|_| "[]".to_string());
        let inflight_json = serde_json::to_string(&self.inflight_status_rows())
            .unwrap_or_else(|_| "[]".to_string());
        let queues_json =
            serde_json::to_string(&self.queue_status_rows()).unwrap_or_else(|_| "[]".to_string());
        let compatibility = crate::status_template::compatibility_json_static().replacen(
            "\"browsers\":[]",
            &format!("\"browsers\":{compatibility_browsers_json}"),
            1,
        );
        format!(
            concat!(
                "{{",
                "\"service\":\"{service}\",",
                "\"version\":\"{version}\",",
                "\"protocol\":\"{protocol}\",",
                "\"pid\":{pid},",
                "\"port\":{port},",
                "\"uptimeMs\":{uptime},",
                "\"browsers\":{browsers},",
                "\"sessions\":{sessions},",
                "\"inflight\":{inflight},",
                "\"queues\":{queues},",
                "\"auth\":{auth},",
                "\"recovery\":{recovery},",
                "\"compatibility\":{compatibility}",
                "}}"
            ),
            service = SERVICE,
            version = DAEMON_VERSION,
            protocol = PROTOCOL_VERSION,
            pid = self.pid,
            port = self.port,
            uptime = self.uptime_ms(),
            browsers = browsers_json,
            sessions = sessions_json,
            inflight = inflight_json,
            queues = queues_json,
            auth = crate::status_template::auth_json_static(),
            recovery = recovery_json,
            compatibility = compatibility,
        )
    }

    /// `status.inflight`：在途命令行（id/method/cancelled）。
    pub fn inflight_status_rows(&self) -> Vec<Value> {
        self.inflight_snapshot()
            .into_iter()
            .map(|(id, method, cancelled)| {
                json!({"id": id, "method": method, "cancelled": cancelled})
            })
            .collect()
    }

    /// `status.queues`：每会话队列行（active/pending/capacity/waitP95）。
    pub fn queue_status_rows(&self) -> Vec<Value> {
        self.session_queue_metrics()
            .into_iter()
            .map(|row| {
                let metrics = &row["metrics"];
                json!({
                    "session": row["session"].clone(),
                    "active": metrics["active"].clone(),
                    "pending": metrics["pending"].clone(),
                    "capacity": metrics["capacity"].clone(),
                    "waitP95Ms": metrics["waitP95Ms"].clone(),
                })
            })
            .collect()
    }

    /// `status` 载荷：顶层键与 Node `buildStatus()` 一致（13 个）。
    ///
    /// - `service/version/protocol/pid/port/uptimeMs`：本进程真实值；
    /// - `browsers/sessions/inflight/queues`：本进程真实的扩展连接/会话/在途/队列快照；
    /// - `auth`：冻结模板（空闲 daemon 恒为 `{tracked:0,blocked:[]}`）；
    /// - `compatibility`：冻结的静态特征矩阵，`browsers` 取本进程真实扩展连接并带特性矩阵；
    /// - `recovery`：冻结快照 + 本进程启动/当前时间回填（见 [`crate::status_template`]）。
    pub fn status_payload(&self) -> Value {
        let extensions = self.extensions();
        json!({
            "service": SERVICE,
            "version": DAEMON_VERSION,
            "protocol": PROTOCOL_VERSION,
            "pid": self.pid,
            "port": self.port,
            "uptimeMs": self.uptime_ms(),
            "browsers": extensions.clone(),
            "sessions": self.session_records(),
            "inflight": self.inflight_status_rows(),
            "queues": self.queue_status_rows(),
            "auth": crate::status_template::auth_block(),
            "recovery": crate::status_template::recovery_block(
                now_ms(),
                self.started_at,
                self.uptime_ms(),
            ),
            "compatibility": crate::status_template::compatibility_block(json!(
                compatibility_browsers(&extensions)
            )),
        })
    }
}

impl fmt::Debug for DaemonState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DaemonState")
            .field("pid", &self.pid)
            .field("port", &self.port)
            .field("started_at", &self.started_at)
            .field("home", &self.home)
            .field("audit", &self.audit.is_some())
            .field("token", &"<redacted>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn temp_home(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "bb-daemon-state-{name}-{}-{stamp}",
            std::process::id()
        ))
    }

    fn keys(value: &Value) -> BTreeSet<String> {
        value
            .as_object()
            .expect("应为 JSON 对象")
            .keys()
            .cloned()
            .collect()
    }

    fn state() -> DaemonState {
        DaemonState::with_token(
            45_678,
            temp_home("basic"),
            "0123456789abcdef0123456789abcdef".into(),
        )
    }

    #[test]
    fn health_payload_has_node_key_set() {
        let health = state().health_payload();
        let expected: BTreeSet<String> = [
            "ok",
            "service",
            "protocol",
            "version",
            "pid",
            "uptimeMs",
            "port",
            "tls",
            "bind",
            "publicUrl",
            "browsers",
            "sessions",
        ]
        .iter()
        .map(|key| (*key).to_string())
        .collect();
        assert_eq!(keys(&health), expected);
    }

    #[test]
    fn health_payload_values_are_derived_not_invented() {
        let state = state();
        let health = state.health_payload();
        assert_eq!(health["ok"], true);
        assert_eq!(health["service"], SERVICE);
        assert_eq!(health["protocol"], PROTOCOL_VERSION);
        assert_eq!(health["version"], DAEMON_VERSION);
        assert_eq!(health["pid"], state.pid());
        assert_eq!(health["port"], 45_678);
        assert_eq!(health["tls"], false);
        assert_eq!(health["bind"], "127.0.0.1");
        assert!(health["publicUrl"].is_null());
        assert_eq!(health["browsers"], 0);
        assert_eq!(health["sessions"], 0);
        assert!(health["uptimeMs"].as_u64().is_some());
        assert!(!health.to_string().contains("token"));
    }

    #[test]
    fn compatibility_browsers_carry_feature_obligations() {
        let rows = compatibility_browsers(&[json!({
            "instanceId": "abcd1234",
            "protocol": "2.0",
        })]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["instanceId"], "abcd1234");
        assert_eq!(rows[0]["protocol"], "2.0");
        assert_eq!(
            rows[0]["features"]["har"]["obligations"]["counts"]["obligations"],
            7
        );
        assert_eq!(rows[0]["features"]["video"]["actual"], "2.0");
        assert_eq!(rows[0]["features"]["video"]["support"]["monotone"], true);
        assert_eq!(rows[0]["features"]["video"]["available"], true);

        let newer = compatibility_browsers(&[json!({
            "instanceId": "abcd1234",
            "protocol": "2.1",
        })]);
        assert_eq!(newer[0]["features"]["video"]["actual"], "2.1");
        assert_eq!(newer[0]["features"]["video"]["available"], true);
    }

    #[test]
    fn status_payload_has_node_top_level_keys() {
        let status = state().status_payload();
        let expected: BTreeSet<String> = [
            "service",
            "version",
            "protocol",
            "pid",
            "port",
            "uptimeMs",
            "browsers",
            "sessions",
            "inflight",
            "queues",
            "auth",
            "recovery",
            "compatibility",
        ]
        .iter()
        .map(|key| (*key).to_string())
        .collect();
        assert_eq!(keys(&status), expected);
        for empty in ["browsers", "sessions", "inflight", "queues"] {
            assert_eq!(status[empty], json!([]), "{empty} 本切片恒为空数组");
        }
    }

    #[test]
    fn daemon_json_has_node_fields_and_plaintext_tls() {
        let state = state();
        let value = state.daemon_json();
        // Node 六个字段必须存在（旧客户端兼容）；daemon 额外声明协议版本/能力位。
        let node_fields: BTreeSet<String> = ["pid", "port", "token", "version", "startedAt", "tls"]
            .iter()
            .map(|key| (*key).to_string())
            .collect();
        assert!(
            node_fields.is_subset(&keys(&value)),
            "缺少 Node 必需字段：{:?}",
            keys(&value)
        );
        let allowed: BTreeSet<String> = node_fields
            .iter()
            .cloned()
            .chain(
                ["protocol", "protocolVersion", "features"]
                    .iter()
                    .map(|key| key.to_string()),
            )
            .collect();
        assert!(
            keys(&value).is_subset(&allowed),
            "出现未知字段：{:?}",
            keys(&value)
        );
        assert_eq!(value["protocolVersion"], PROTOCOL_VERSION);
        assert!(value["features"].as_array().is_some());
        assert_eq!(value["pid"], state.pid());
        assert_eq!(value["port"], 45_678);
        assert_eq!(value["version"], DAEMON_VERSION);
        assert_eq!(value["startedAt"], state.started_at());
        assert_eq!(value["tls"], false);
        assert_eq!(value["token"], "0123456789abcdef0123456789abcdef");
    }

    #[test]
    fn token_matching_is_exact_and_length_sensitive() {
        let state = state();
        assert!(state.token_matches(Some("0123456789abcdef0123456789abcdef")));
        assert!(!state.token_matches(Some("0123456789abcdef0123456789abcdee")));
        assert!(!state.token_matches(Some("0123456789abcdef")));
        assert!(!state.token_matches(Some("")));
        assert!(!state.token_matches(None));
        assert!(!state.token_matches(Some("0123456789ABCDEF0123456789ABCDEF")));
    }

    #[test]
    fn daemon_json_write_and_owned_cleanup_roundtrip() {
        let state = state();
        let home = state.home().to_path_buf();
        state.write_daemon_json().expect("写 daemon.json");
        let path = state.daemon_json_path();
        assert!(path.exists());
        let parsed: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("读回")).expect("JSON");
        assert_eq!(parsed["pid"], state.pid());
        assert!(!home
            .join(format!("{DAEMON_JSON_NAME}.{}.tmp", state.pid()))
            .exists());
        state.remove_daemon_json_owned();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn foreign_daemon_json_is_not_removed() {
        let state = state();
        let home = state.home().to_path_buf();
        std::fs::create_dir_all(&home).expect("建目录");
        let foreign = json!({"pid": 999_999_u64, "port": 1, "token": "x", "version": "0", "startedAt": 0, "tls": false});
        std::fs::write(state.daemon_json_path(), foreign.to_string()).expect("写文件");
        state.remove_daemon_json_owned();
        assert!(
            state.daemon_json_path().exists(),
            "不能误删新 daemon 的状态文件"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn debug_never_prints_token() {
        let state = state();
        let debug = format!("{state:?}");
        assert!(!debug.contains("0123456789abcdef0123456789abcdef"));
        assert!(debug.contains("<redacted>"));
    }
}
