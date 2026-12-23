//! 配对（pair.*）与本地信任（local.pair/local.trust）。
//!
//! 对齐 Node `daemon/pairing.mjs` + `lib/pair-proof.mjs` 的可移植子集：
//! - `pair.create`：6 位无歧义码 + 32 hex token + serverNonce + ws URL + TTL；
//! - `pair.list`：读回 pending 配对码与已配对设备（持久化到 `<home>/pairings.json` / `devices.json`）；
//! - `pair.redeem`：校验码/endpoint，返回 HMAC-SHA256 证明 `HMAC(token, endpoint\nrole\nclientNonce\nserverNonce)`；
//! - `pair.renew`：按 deviceId 轮换 token（旧 token 在 commit 前仍有效 → 返回 `pending:true` + `txn`）；
//! - `pair.revoke`：按 deviceId/code 吊销，报告 `revoked` 与 `kicked`；
//! - `local.pair` / `local.trust`：本机回环的配对入口与严格模式开关。
//!
//! **未实现**：WS 挑战-应答握手（`auth-challenge`/`commit-*`）与 TLS —— 见
//! `docs/analysis/EXTENSION-WIRE-COMPAT.md` §5.4。配对码/token 目前供客户端调用与诊断，
//! 严格模式的传输层认证仍需后续补齐。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::auth::auth_key_id;
use crate::crypto::{hmac_sha256_hex, sha256_hex};
use crate::random::random_token_hex;

/// 配对错误：协议口径统一 `E_PAIR_INVALID`（与 Node `BridgeError('E_PAIR_INVALID')` 一致）。
#[derive(Debug, PartialEq, Eq)]
pub struct PairingError(pub String);

impl PairingError {
    pub fn code(&self) -> &'static str {
        "E_PAIR_INVALID"
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

/// 配对码最大 TTL（与 Node `PAIR_MAX_TTL_MS` 一致）。
pub const MAX_TTL_MS: u64 = 24 * 60 * 60 * 1000;
/// 默认 TTL（Node `pairTtlMs`）。
pub const DEFAULT_TTL_MS: u64 = 10 * 60 * 1000;
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}

/// 规范化 endpoint（对齐 Node `normalizeEndpoint`：去 hash/search/尾斜杠）。
pub fn normalize_endpoint(value: &str) -> String {
    let trimmed = value.trim();
    let without_fragment = trimmed.split('#').next().unwrap_or("");
    let without_query = without_fragment.split('?').next().unwrap_or("");
    without_query.trim_end_matches('/').to_string()
}

/// 配对证明：HMAC-SHA256(token, endpoint\nrole\nclientNonce\nserverNonce)。
pub fn pair_proof(
    token: &str,
    endpoint: &str,
    role: &str,
    client_nonce: &str,
    server_nonce: &str,
) -> String {
    let endpoint = normalize_endpoint(endpoint);
    if token.is_empty() || endpoint.is_empty() || client_nonce.is_empty() || server_nonce.is_empty()
    {
        return String::new();
    }
    let message = format!("{endpoint}\n{role}\n{client_nonce}\n{server_nonce}");
    hmac_sha256_hex(token.as_bytes(), message.as_bytes())
}

#[derive(Clone)]
struct Pairing {
    code: String,
    token: String,
    server_nonce: String,
    url: String,
    expires_at: u64,
    label: String,
    scope: String,
    created_at: u64,
}

#[derive(Clone)]
struct Device {
    device_id: String,
    /// 明文 token（Node deviceStore 同样保留；仅本机 daemon 内存/600 权限文件里出现）。
    token: String,
    token_hash: String,
    scope: String,
    created_at: u64,
    expires_at: u64,
    label: String,
    /// 分阶段激活：renew 后待 commit 的 txn（None = 已激活/无需激活）。
    pending_commit: Option<String>,
    /// 设备代际：每次成功 commit 后 +1。
    gen: u64,
    /// 已 stage、待 commit 的下一代（崩溃后仍保留，用于代际事务判定）。
    pending_gen: Option<u64>,
}

/// 本机信任状态（`<home>/local-trust.json`，与 Node `localTrust` 同字段）。
#[derive(Clone)]
struct LocalTrust {
    token: String,
    strict: bool,
    paired_at: u64,
    pending_until: u64,
    pending_code: String,
    browser_id: String,
    commit_txn: String,
    commit_until: u64,
    rotation_token: String,
    rotation_txn: String,
    rotation_until: u64,
}

impl Default for LocalTrust {
    fn default() -> Self {
        Self {
            token: String::new(),
            strict: false,
            paired_at: 0,
            pending_until: 0,
            pending_code: String::new(),
            browser_id: String::new(),
            commit_txn: String::new(),
            commit_until: 0,
            rotation_token: String::new(),
            rotation_txn: String::new(),
            rotation_until: 0,
        }
    }
}

/// 本机配对码 TTL（Node `LOCAL_PAIR_TTL_MS`）。
const LOCAL_PAIR_TTL_MS: u64 = 5 * 60 * 1000;
/// 本机 rotation pending 窗口（Node `pairRotate`：10 分钟）。
const ROTATE_TTL_MS: u64 = 10 * 60 * 1000;

/// 配对存储：进程内状态 + `<home>/{pairings,devices,local-trust}.json` 持久化。
pub struct PairingStore {
    home: PathBuf,
    pairings: Mutex<HashMap<String, Pairing>>,
    devices: Mutex<HashMap<String, Device>>,
    local: Mutex<LocalTrust>,
}

fn read_json_array(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok())
        .unwrap_or_default()
}

fn write_json_array(path: &Path, rows: &[Value]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, serde_json::to_vec_pretty(rows).unwrap_or_default());
}

impl PairingStore {
    pub fn new(home: &Path) -> Self {
        let store = Self {
            home: home.to_path_buf(),
            pairings: Mutex::new(HashMap::new()),
            devices: Mutex::new(HashMap::new()),
            local: Mutex::new(LocalTrust::default()),
        };
        store.load();
        store
    }

    fn load(&self) {
        let now = now_ms();
        for row in read_json_array(&self.home.join("pairings.json")) {
            let Some(code) = row.get("code").and_then(Value::as_str) else {
                continue;
            };
            let Some(token) = row.get("token").and_then(Value::as_str) else {
                continue;
            };
            let expires_at = row.get("expiresAt").and_then(Value::as_u64).unwrap_or(0);
            if expires_at <= now {
                continue;
            }
            let pairing = Pairing {
                code: code.to_string(),
                token: token.to_string(),
                server_nonce: row
                    .get("serverNonce")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                url: row
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                expires_at,
                label: row
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                scope: row
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("control")
                    .to_string(),
                created_at: row.get("createdAt").and_then(Value::as_u64).unwrap_or(now),
            };
            self.pairings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert(pairing.code.clone(), pairing);
        }
        for row in read_json_array(&self.home.join("devices.json")) {
            let Some(device_id) = row.get("deviceId").and_then(Value::as_str) else {
                continue;
            };
            let Some(token_hash) = row.get("tokenHash").and_then(Value::as_str) else {
                continue;
            };
            let device = Device {
                device_id: device_id.to_string(),
                token: row
                    .get("token")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                token_hash: token_hash.to_string(),
                scope: row
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("control")
                    .to_string(),
                created_at: row.get("createdAt").and_then(Value::as_u64).unwrap_or(now),
                expires_at: row.get("expiresAt").and_then(Value::as_u64).unwrap_or(0),
                label: row
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                pending_commit: row
                    .get("pendingCommit")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string),
                gen: row.get("gen").and_then(Value::as_u64).unwrap_or(0),
                pending_gen: row.get("pendingGen").and_then(Value::as_u64),
            };
            self.devices
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert(device.device_id.clone(), device);
        }
        self.load_local_trust();
    }

    fn load_local_trust(&self) {
        let Ok(text) = std::fs::read_to_string(self.home.join("local-trust.json")) else {
            return;
        };
        let Ok(row) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let mut local = self
            .local
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let text_of = |key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let number_of = |key: &str| row.get(key).and_then(Value::as_u64).unwrap_or(0);
        *local = LocalTrust {
            token: text_of("token"),
            strict: row.get("strict").and_then(Value::as_bool).unwrap_or(false),
            paired_at: number_of("pairedAt"),
            pending_until: number_of("pendingUntil"),
            pending_code: text_of("pendingCode"),
            browser_id: text_of("browserId"),
            commit_txn: text_of("commitTxn"),
            commit_until: number_of("commitUntil"),
            rotation_token: text_of("rotationToken"),
            rotation_txn: text_of("rotationTxn"),
            rotation_until: number_of("rotationUntil"),
        };
    }

    fn persist_local_trust(&self) {
        let local = self
            .local
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        let payload = json!({
            "token": local.token,
            "strict": local.strict,
            "pairedAt": local.paired_at,
            "pendingUntil": local.pending_until,
            "pendingCode": local.pending_code,
            "browserId": local.browser_id,
            "commitTxn": local.commit_txn,
            "commitUntil": local.commit_until,
            "rotationToken": local.rotation_token,
            "rotationTxn": local.rotation_txn,
            "rotationUntil": local.rotation_until,
        });
        if let Some(parent) = self.home.join("local-trust.json").parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(
            self.home.join("local-trust.json"),
            serde_json::to_vec_pretty(&payload).unwrap_or_default(),
        );
    }

    fn persist(&self) {
        let now = now_ms();
        let pairings: Vec<Value> = {
            let mut list: Vec<Value> = self
                .pairings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .values()
                .filter(|pairing| pairing.expires_at > now)
                .map(|pairing| {
                    json!({
                        "code": pairing.code,
                        "token": pairing.token,
                        "serverNonce": pairing.server_nonce,
                        "url": pairing.url,
                        "expiresAt": pairing.expires_at,
                        "label": pairing.label,
                        "scope": pairing.scope,
                        "createdAt": pairing.created_at,
                    })
                })
                .collect();
            list.sort_by_key(|row| row.get("createdAt").and_then(Value::as_u64).unwrap_or(0));
            list.reverse();
            list
        };
        write_json_array(&self.home.join("pairings.json"), &pairings);
        let devices: Vec<Value> = self
            .devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .map(|device| {
                json!({
                    "deviceId": device.device_id,
                    "token": device.token,
                    "tokenHash": device.token_hash,
                    "scope": device.scope,
                    "createdAt": device.created_at,
                    "expiresAt": device.expires_at,
                    "label": device.label,
                    "pendingCommit": device.pending_commit,
                    "gen": device.gen,
                    "pendingGen": device.pending_gen,
                })
            })
            .collect();
        write_json_array(&self.home.join("devices.json"), &devices);
        self.persist_local_trust();
    }

    fn prune(&self) {
        let now = now_ms();
        let mut changed = false;
        {
            let mut pairings = self
                .pairings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let before = pairings.len();
            pairings.retain(|_, pairing| pairing.expires_at > now);
            changed |= pairings.len() != before;
        }
        {
            let mut devices = self
                .devices
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let before = devices.len();
            devices.retain(|_, device| device.expires_at > now);
            changed |= devices.len() != before;
        }
        // prune 之后持久化，避免 devices.json/pairings.json 长期保留已过期项。
        if changed {
            self.persist();
        }
    }

    fn ws_url(&self, port: u16) -> String {
        format!("ws://127.0.0.1:{port}/ws")
    }

    fn allocate_code(&self, pairings: &HashMap<String, Pairing>) -> String {
        let bytes = crate::random::random_token_hex();
        let seed: Vec<u8> = bytes.bytes().collect();
        let mut code = String::new();
        for (index, ch) in seed.iter().take(6).enumerate() {
            let spot = (usize::from(*ch) + index) % CODE_ALPHABET.len();
            code.push(CODE_ALPHABET[spot] as char);
        }
        if pairings.contains_key(&code) || code.len() != 6 {
            // 极低概率冲突：再取一次随机
            return format!("{:0<6}", &random_token_hex()[..6]).to_uppercase();
        }
        code
    }

    /// `pair.create`：生成配对码。
    pub fn create(&self, params: &Value, port: u16) -> Result<Value, PairingError> {
        self.prune();
        let ttl_raw = params
            .get("ttlMs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TTL_MS);
        let ttl = ttl_raw.clamp(60_000, MAX_TTL_MS);
        let mut pairings = self
            .pairings
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if params
            .get("replace")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            pairings.clear();
        }
        let code = self.allocate_code(&pairings);
        let pairing = Pairing {
            code: code.clone(),
            token: random_token_hex(),
            server_nonce: random_token_hex(),
            url: self.ws_url(port),
            expires_at: now_ms() + ttl,
            label: params
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(40)
                .collect(),
            scope: if params.get("scope").and_then(Value::as_str) == Some("read") {
                "read".to_string()
            } else {
                "control".to_string()
            },
            created_at: now_ms(),
        };
        let link = format!("{}#{}", pairing.url, pairing.token);
        pairings.insert(code.clone(), pairing.clone());
        drop(pairings);
        self.persist();
        Ok(json!({
            "code": pairing.code,
            "token": pairing.token,
            "serverNonce": pairing.server_nonce,
            "url": pairing.url,
            "expiresAt": pairing.expires_at,
            "label": pairing.label,
            "scope": pairing.scope,
            "createdAt": pairing.created_at,
            "link": link,
        }))
    }

    /// `pair.list`：pending 配对码 + 已配对设备 + 本机绑定地址。
    pub fn list(&self, port: u16, remote_instances: &[Value]) -> Value {
        self.prune();
        let pairings: Vec<Value> = {
            let mut rows: Vec<(u64, Value)> = self
                .pairings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .values()
                .map(|pairing| {
                    (
                        pairing.created_at,
                        json!({
                            "code": pairing.code,
                            "url": pairing.url,
                            "label": pairing.label,
                            "scope": pairing.scope,
                            "expiresAt": pairing.expires_at,
                        }),
                    )
                })
                .collect();
            rows.sort_by(|left, right| right.0.cmp(&left.0));
            rows.into_iter().map(|(_, row)| row).collect()
        };
        let known_devices: Vec<Value> = self
            .devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .map(|device| {
                json!({
                    "deviceId": device.device_id,
                    "scope": device.scope,
                    "createdAt": device.created_at,
                    "expiresAt": device.expires_at,
                    "label": device.label,
                    "gen": device.gen,
                    "pendingGen": device.pending_gen,
                })
            })
            .collect();
        json!({
            "devices": remote_instances,
            "pairings": pairings,
            "bind": format!("127.0.0.1:{port}"),
            "strict": self.is_strict(),
            "knownDevices": known_devices,
        })
    }

    /// `pair.redeem`：校验配对码并返回证明。
    pub fn redeem(&self, params: &Value, port: u16) -> Result<Value, PairingError> {
        self.prune();
        let code = params
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_uppercase();
        let pairing = self
            .pairings
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&code)
            .cloned()
            .ok_or_else(|| PairingError("配对码无效或已过期".to_string()))?;
        let requested = params.get("endpoint").and_then(Value::as_str).unwrap_or("");
        if !requested.is_empty()
            && normalize_endpoint(requested) != normalize_endpoint(&pairing.url)
        {
            return Err(PairingError("配对码与 endpoint 不匹配".to_string()));
        }
        let endpoint = normalize_endpoint(&pairing.url);
        let client_nonce = params
            .get("clientNonce")
            .and_then(Value::as_str)
            .map(|value| value.chars().take(128).collect::<String>())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(random_token_hex);
        let proof = pair_proof(
            &pairing.token,
            &endpoint,
            &pairing.scope,
            &client_nonce,
            &pairing.server_nonce,
        );
        // 兑换成功即登记设备（供 renew/revoke 使用）
        let device_id = format!("dev_{}", &sha256_hex(pairing.token.as_bytes())[..16]);
        {
            let mut devices = self
                .devices
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            devices.insert(
                device_id.clone(),
                Device {
                    device_id: device_id.clone(),
                    token: pairing.token.clone(),
                    token_hash: sha256_hex(pairing.token.as_bytes()),
                    scope: pairing.scope.clone(),
                    created_at: now_ms(),
                    expires_at: now_ms() + MAX_TTL_MS,
                    label: pairing.label.clone(),
                    pending_commit: None,
                    gen: 0,
                    pending_gen: None,
                },
            );
        }
        self.persist();
        let _ = port;
        Ok(json!({
            "ok": true,
            "code": pairing.code,
            "url": pairing.url,
            "token": pairing.token,
            "scope": pairing.scope,
            "expiresAt": pairing.expires_at,
            "endpoint": endpoint,
            "clientNonce": client_nonce,
            "serverNonce": pairing.server_nonce,
            "proof": proof,
            "deviceId": device_id,
        }))
    }

    /// `pair.renew`：轮换设备 token（`pending:true`，旧 token 在 commit 前仍有效）。
    pub fn renew(&self, params: &Value, port: u16) -> Result<Value, PairingError> {
        self.prune();
        let device_id = params
            .get("deviceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut devices = self
            .devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(device) = devices.get_mut(&device_id) else {
            return Err(PairingError(format!("设备不存在：{device_id}")));
        };
        // 已有待提交轮换时拒绝再次 stage：避免覆盖 txn 导致旧客户端 commit 永远失败。
        if device.pending_commit.is_some() {
            return Err(PairingError(
                "该设备已有待提交的代际轮换；先完成 commit（或等待其过期）后重试".to_string(),
            ));
        }
        // 设备代际（stage/commit 两阶段）：调用方若声明 expectedGen，必须与当前代际一致。
        if let Some(expected) = params.get("expectedGen").and_then(Value::as_u64) {
            if expected != device.gen {
                return Err(PairingError(format!(
                    "设备代际不匹配：期望 {expected}，当前 {}（可能已被其它客户端轮换）",
                    device.gen
                )));
            }
        }
        let token = random_token_hex();
        let txn = random_token_hex();
        device.token = token.clone();
        device.token_hash = sha256_hex(token.as_bytes());
        device.expires_at = now_ms() + MAX_TTL_MS;
        device.pending_commit = Some(txn.clone());
        device.pending_gen = Some(device.gen + 1);
        let scope = device.scope.clone();
        let gen = device.gen;
        let pending_gen = device.pending_gen;
        drop(devices);
        self.persist();
        let url = self.ws_url(port);
        let link = format!("{url}#{token}");
        Ok(json!({
            "ok": true,
            "deviceId": device_id,
            "token": token,
            "txn": txn,
            "expiresAt": now_ms() + MAX_TTL_MS,
            "url": url,
            "link": link,
            "scope": scope,
            "pending": true,
            "gen": gen,
            "pendingGen": pending_gen,
        }))
    }

    /// `pair.revoke`：按 deviceId 或 code 吊销。
    pub fn revoke(&self, params: &Value) -> Value {
        self.prune();
        let mut raw = params
            .get("deviceId")
            .or_else(|| params.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        // 也支持按 token 吊销（远程设备只持有 token 时用）。
        let token = params
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if raw.is_empty() && !token.is_empty() {
            let pairing_code = {
                let pairings = self
                    .pairings
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                pairings
                    .values()
                    .find(|pairing| pairing.token == token)
                    .map(|pairing| pairing.code.clone())
            };
            if let Some(code) = pairing_code {
                raw = code;
            } else {
                let digest = sha256_hex(token.as_bytes());
                let devices = self
                    .devices
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if let Some(device_id) = devices
                    .values()
                    .find(|device| device.token_hash == digest)
                    .map(|device| device.device_id.clone())
                {
                    raw = device_id;
                }
            }
        }
        let code = raw.to_uppercase();
        let removed_pairing = {
            let mut pairings = self
                .pairings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            pairings.remove(&code).is_some()
        };
        let removed_device = {
            let mut devices = self
                .devices
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            devices.remove(&raw).is_some()
        };
        self.persist();
        json!({
            "ok": true,
            "revoked": removed_pairing || removed_device,
            "code": if removed_pairing { code } else { String::new() },
            "deviceId": if removed_device { Value::String(raw) } else { Value::Null },
            "kicked": 0,
        })
    }

    /// `local.pair`：本机配对（Node `localPairCreate`：写入 local-trust.json 并返回 6 字段）。
    pub fn local_pair(&self, params: &Value, port: u16) -> Result<Value, PairingError> {
        let token = random_token_hex();
        let code = self.allocate_local_code();
        let now = now_ms();
        let expires_at = now + LOCAL_PAIR_TTL_MS;
        let strict = {
            let mut local = self
                .local
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            local.token = token.clone();
            local.pending_until = expires_at;
            local.pending_code = code.clone();
            if params
                .get("replace")
                .and_then(|value| match value {
                    Value::Bool(flag) => Some(*flag),
                    Value::String(text) => Some(!text.is_empty()),
                    _ => None,
                })
                .unwrap_or(false)
            {
                local.paired_at = 0;
            }
            local.strict
        };
        self.persist_local_trust();
        Ok(json!({
            "ok": true,
            "link": format!("{}#{}", self.ws_url(port), token),
            "token": token,
            "code": code,
            "expiresAt": expires_at,
            "strict": !strict,
        }))
    }

    /// `pair.rotate`：分阶段轮换本机 token（Node `pairRotate`：pending 10 分钟）。
    pub fn rotate(&self, port: u16) -> Result<Value, PairingError> {
        let token = format!("{}{}", random_token_hex(), &random_token_hex()[..16]);
        let txn = random_token_hex()[..16].to_string();
        let expires_at = now_ms() + ROTATE_TTL_MS;
        {
            let mut local = self
                .local
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            local.rotation_token = token.clone();
            local.rotation_txn = txn.clone();
            local.rotation_until = expires_at;
        }
        self.persist_local_trust();
        Ok(json!({
            "ok": true,
            "rotated": true,
            "pending": true,
            "token": token,
            "txn": txn,
            "expiresAt": expires_at,
            "link": format!("{}#{}", self.ws_url(port), token),
        }))
    }

    fn allocate_local_code(&self) -> String {
        let bytes = crate::random::random_token_hex();
        let seed: Vec<u8> = bytes.bytes().collect();
        let mut code = String::new();
        for (index, ch) in seed.iter().take(6).enumerate() {
            let spot = (usize::from(*ch) + index) % CODE_ALPHABET.len();
            code.push(CODE_ALPHABET[spot] as char);
        }
        code
    }

    /// `local.trust`：设置严格模式（写入 local-trust.json）。
    pub fn set_trust(&self, params: &Value) -> Value {
        let strict = params
            .get("strict")
            .and_then(Value::as_bool)
            .or_else(|| params.get("trust").and_then(Value::as_bool))
            .unwrap_or(true);
        {
            let mut local = self
                .local
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            local.strict = strict;
        }
        self.persist_local_trust();
        json!({"ok": true, "strict": strict})
    }

    pub fn is_strict(&self) -> bool {
        self.local
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .strict
    }

    /// commit 证明：HMAC(token, "bridgedeck-commit-v1\n"+txn)（与 Node `commitProofFor` 同口径）。
    pub fn commit_proof(token: &str, txn: &str) -> String {
        hmac_sha256_hex(
            token.as_bytes(),
            format!("bridgedeck-commit-v1\n{txn}").as_bytes(),
        )
    }

    /// 该 token 对应设备是否有待激活的轮换（hello-ack 里回 deviceStatus/commitTxn/commitProof）。
    pub fn pending_commit_for_token(&self, token: &str) -> Option<(String, String)> {
        if token.is_empty() {
            return None;
        }
        self.prune();
        let digest = sha256_hex(token.as_bytes());
        let devices = self
            .devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        devices.values().find_map(|device| {
            if device.token_hash == digest && device.expires_at > now_ms() {
                device
                    .pending_commit
                    .as_ref()
                    .map(|txn| (txn.clone(), Self::commit_proof(token, txn)))
            } else {
                None
            }
        })
    }

    /// 校验 auth-commit 并完成 pending → active。
    pub fn commit_with_token(
        &self,
        token: &str,
        txn: &str,
        proof: &str,
    ) -> Result<String, PairingError> {
        if token.is_empty() || txn.is_empty() {
            return Err(PairingError("auth-commit 需要 token/txn".to_string()));
        }
        self.prune();
        let digest = sha256_hex(token.as_bytes());
        let mut devices = self
            .devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(device) = devices
            .values_mut()
            .find(|device| device.token_hash == digest && device.expires_at > now_ms())
        else {
            return Err(PairingError("设备不存在或 token 已失效".to_string()));
        };
        let Some(pending) = device.pending_commit.clone() else {
            // 没有 pending：幂等成功（已激活）
            return Ok(device.scope.clone());
        };
        if pending != txn {
            return Err(PairingError("commitTxn 不匹配".to_string()));
        }
        let expected = Self::commit_proof(token, txn);
        if !crate::auth::proof_matches(&expected, proof) {
            return Err(PairingError("commit 证明校验失败".to_string()));
        }
        device.pending_commit = None;
        // 代际事务提交：gen 严格 +1（pending_gen 在 stage 时写入，崩溃后重启仍可判定）。
        if let Some(pending_gen) = device.pending_gen.take() {
            device.gen = pending_gen;
        }
        let scope = device.scope.clone();
        drop(devices);
        self.persist();
        Ok(scope)
    }

    /// 按 keyId（sha256(token) 前 32 hex）找回明文 token 与 scope（握手认证用）。
    ///
    /// 返回 `(token, scope, local)`：`local=true` 表示本机配对（`local.pair` 创建）。
    pub fn find_secret_by_key_id(&self, key_id: &str) -> Option<(String, String, bool)> {
        if key_id.is_empty() {
            return None;
        }
        self.prune();
        let now = now_ms();
        {
            let pairings = self
                .pairings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for pairing in pairings.values() {
                if pairing.expires_at > now && auth_key_id(&pairing.token) == key_id {
                    return Some((
                        pairing.token.clone(),
                        pairing.scope.clone(),
                        pairing.label == "local",
                    ));
                }
            }
        }
        let devices = self
            .devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for device in devices.values() {
            if device.expires_at > now && device.token_hash.starts_with(key_id) {
                return Some((device.token.clone(), device.scope.clone(), false));
            }
        }
        None
    }
    /// 是否持有该 token（配对码 token 或设备轮换后的 token；当前 WS 握手未接入）。
    pub fn has_token(&self, token: &str) -> bool {
        self.prune();
        let now = now_ms();
        let in_pairings = self
            .pairings
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .any(|pairing| pairing.token == token && pairing.expires_at > now);
        if in_pairings {
            return true;
        }
        let digest = sha256_hex(token.as_bytes());
        self.devices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .any(|device| device.token_hash == digest && device.expires_at > now)
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
