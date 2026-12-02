//! 本地鉴权维护：
//!
//! 我们的本机鉴权沿用 `daemon.json.token` + WS 挑战应答（与 Node 产品一致），
//! 这里补上 local_auth 的维护能力：
//! - `daemon.rotate_token`：生成新 token，立即生效并**原子**写回 `daemon.json`
//!    （旧 token 立刻失效；响应不返回 token 值，调用方重新读 `daemon.json`）；
//! - `daemon.auth_info`：返回 token 指纹（SHA-256 前 16 hex）与 `daemon.json` 状态，
//!    用于核对"本机是否已轮换/是否可写"，绝不泄露 token 本身。

use serde_json::{json, Value};

use crate::state::DaemonState;

/// token 指纹（不泄露 token；与远程证书指纹同风格）。
fn fingerprint(token: &str) -> String {
    crate::crypto::sha256_hex(token.as_bytes())
        .chars()
        .take(16)
        .collect()
}

/// `daemon.rotate_token`
pub fn rotate_token(state: &DaemonState) -> Result<Value, String> {
    let token = crate::random::random_token_hex();
    state.set_token(&token);
    state
        .write_daemon_json()
        .map_err(|error| format!("写 daemon.json 失败：{error}"))?;
    Ok(json!({
        "ok": true,
        "rotated": true,
        "tokenFingerprint": fingerprint(&token),
        "daemonJson": state.daemon_json_path().display().to_string(),
    }))
}

/// `daemon.auth_info`
pub fn auth_info(state: &DaemonState) -> Value {
    let path = state.daemon_json_path();
    let readable = std::fs::read_to_string(&path).is_ok();
    json!({
        "ok": true,
        "scheme": "daemon-json-token+ws-challenge",
        "tokenFingerprint": fingerprint(&state.token()),
        "daemonJson": {
            "path": path.display().to_string(),
            "exists": path.exists(),
            "readable": readable,
        },
        "wsAuth": "hmac-challenge (ws_crypto)",
    })
}
