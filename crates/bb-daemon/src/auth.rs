//! 握手认证原语（challenge-response）。
//!
//! 与 Node `lib/auth-challenge.mjs` / `lib/local-proof.mjs` 同口径：
//! - `keyId = sha256(token)` 的前 32 个 hex（客户端只发 keyId，不发明文 token）；
//! - 客户端证明：`HMAC-SHA256(token, "bridgedeck-auth-v1\n" + challenge)`；
//! - daemon 侧证明：`HMAC-SHA256(token, "bridgedeck-server-v1\n" + challenge)`（双向确认）；
//! - 常量时间比较，避免时序侧信道。
//!
//! 状态机（对齐 `lib/auth-session.mjs`）：idle → challenging → authenticated/failed，
//! challenge 5 秒过期；重复 begin 拒绝（`E_AUTH_BUSY`）。

use std::time::{Duration, Instant};

use crate::crypto::{hmac_sha256_hex, sha256_hex};
use crate::random::random_bytes_hex;

/// 客户端证明域。
pub const CLIENT_PROOF_DOMAIN: &str = "bridgedeck-auth-v1";
/// daemon 侧证明域。
pub const SERVER_PROOF_DOMAIN: &str = "bridgedeck-server-v1";
/// challenge 过期时间（Node `ttlMs = 5000`）。
pub const CHALLENGE_TTL: Duration = Duration::from_secs(5);

/// `keyId`：sha256(token) 前 32 hex。
pub fn auth_key_id(token: &str) -> String {
    sha256_hex(token.as_bytes())[..32].to_string()
}

/// 客户端证明。
pub fn client_proof(token: &str, challenge: &str) -> String {
    hmac_sha256_hex(
        token.as_bytes(),
        format!("{CLIENT_PROOF_DOMAIN}\n{challenge}").as_bytes(),
    )
}

/// daemon 侧证明。
pub fn server_proof(token: &str, challenge: &str) -> String {
    hmac_sha256_hex(
        token.as_bytes(),
        format!("{SERVER_PROOF_DOMAIN}\n{challenge}").as_bytes(),
    )
}

/// 常量时间字符串比较（长度不同直接 false）。
pub fn proof_matches(expected: &str, actual: &str) -> bool {
    let left = expected.as_bytes();
    let right = actual.as_bytes();
    if left.is_empty() || left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 认证阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPhase {
    Idle,
    Challenging,
    Authenticated,
    Failed,
}

/// 握手中的一次 challenge（含原始 hello，验证通过后继续用它注册实例）。
#[derive(Debug, Clone)]
pub struct PendingAuth {
    pub hello: serde_json::Value,
    pub secret: String,
    pub challenge: String,
    pub local: bool,
    started: Instant,
}

/// 认证会话状态机。
#[derive(Debug)]
pub struct AuthSession {
    phase: AuthPhase,
    pending: Option<PendingAuth>,
    error: Option<String>,
}

impl Default for AuthSession {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthSession {
    pub fn new() -> Self {
        Self {
            phase: AuthPhase::Idle,
            pending: None,
            error: None,
        }
    }

    pub fn phase(&self) -> AuthPhase {
        self.phase
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 发起 challenge；已在 challenging/authenticated 时返回 false（`E_AUTH_BUSY`）。
    pub fn begin(
        &mut self,
        hello: serde_json::Value,
        secret: &str,
        challenge: &str,
        local: bool,
    ) -> bool {
        if matches!(
            self.phase,
            AuthPhase::Challenging | AuthPhase::Authenticated
        ) {
            self.error = Some("E_AUTH_BUSY".to_string());
            return false;
        }
        self.phase = AuthPhase::Challenging;
        self.error = None;
        self.pending = Some(PendingAuth {
            hello,
            secret: secret.to_string(),
            challenge: challenge.to_string(),
            local,
            started: Instant::now(),
        });
        true
    }

    /// 新 challenge 值（32 字节随机 → 64 hex）。
    pub fn new_challenge() -> String {
        random_bytes_hex(32)
    }

    /// 校验客户端证明；成功返回 (hello, secret, challenge, local)。
    pub fn verify(
        &mut self,
        challenge: &str,
        proof: &str,
    ) -> Result<(serde_json::Value, String, String, bool), String> {
        let Some(pending) = self.pending.clone() else {
            self.error = Some("E_AUTH_STATE".to_string());
            return Err("E_AUTH_STATE".to_string());
        };
        if pending.started.elapsed() > CHALLENGE_TTL {
            self.phase = AuthPhase::Failed;
            self.error = Some("E_AUTH_EXPIRED".to_string());
            self.pending = None;
            return Err("E_AUTH_EXPIRED".to_string());
        }
        if challenge != pending.challenge {
            self.phase = AuthPhase::Failed;
            self.error = Some("E_AUTH_CHALLENGE".to_string());
            self.pending = None;
            return Err("E_AUTH_CHALLENGE".to_string());
        }
        let expected = client_proof(&pending.secret, &pending.challenge);
        if !proof_matches(&expected, proof) {
            self.phase = AuthPhase::Failed;
            self.error = Some("E_AUTH_PROOF".to_string());
            self.pending = None;
            return Err("E_AUTH_PROOF".to_string());
        }
        self.pending = None;
        self.phase = AuthPhase::Authenticated;
        Ok((
            pending.hello,
            pending.secret.clone(),
            pending.challenge,
            pending.local,
        ))
    }

    /// 标记失败（供上层拒绝路径使用）。
    pub fn fail(&mut self, code: &str) {
        self.phase = AuthPhase::Failed;
        self.error = Some(code.to_string());
        self.pending = None;
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
