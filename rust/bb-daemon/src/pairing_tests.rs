//! 配对模块单测：码/TTL/兑换证明/续期/吊销/持久化。
//!
//! 证明算法用 Node `lib/pair-proof.mjs` 同口径（HMAC-SHA256 冒号换行拼接），
//! 这里用独立计算的期望值校验，避免"自己算自己"。

use serde_json::json;

use super::*;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}", crate::random::random_token_hex()));
        std::fs::create_dir_all(&path).expect("创建临时目录");
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn endpoint_normalization() {
    assert_eq!(
        normalize_endpoint("ws://127.0.0.1:1234/ws/"),
        "ws://127.0.0.1:1234/ws"
    );
    assert_eq!(
        normalize_endpoint("ws://127.0.0.1:1234/ws?a=1#b"),
        "ws://127.0.0.1:1234/ws"
    );
    assert_eq!(normalize_endpoint("  ws://h:1/ws  "), "ws://h:1/ws");
    assert_eq!(normalize_endpoint(""), "");
}

#[test]
fn pair_proof_matches_manual_hmac() {
    // 独立计算：HMAC-SHA256(token, "ws://127.0.0.1:1/ws\ncontrol\ncn\nsn")
    let expected = crate::crypto::hmac_sha256_hex(b"tok", b"ws://127.0.0.1:1/ws\ncontrol\ncn\nsn");
    assert_eq!(
        pair_proof("tok", "ws://127.0.0.1:1/ws", "control", "cn", "sn"),
        expected
    );
    // 缺一不可
    assert_eq!(pair_proof("", "ws://x/ws", "control", "cn", "sn"), "");
    assert_eq!(pair_proof("tok", "", "control", "cn", "sn"), "");
    assert_eq!(pair_proof("tok", "ws://x/ws", "control", "", "sn"), "");
}

#[test]
fn create_list_redeem_renew_revoke_roundtrip() {
    let dir = TempDir::new("bb-pair");
    let store = PairingStore::new(dir.path());

    let created = store
        .create(&json!({"label": "phone", "scope": "read"}), 53421)
        .unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6);
    assert_eq!(created["scope"], json!("read"));
    assert_eq!(created["label"], json!("phone"));
    assert_eq!(created["url"], json!("ws://127.0.0.1:53421/ws"));
    assert!(created["token"].as_str().unwrap().len() == 32);

    let listed = store.list(53421, &[]);
    assert_eq!(listed["pairings"].as_array().unwrap().len(), 1);
    assert_eq!(listed["bind"], json!("127.0.0.1:53421"));

    let redeemed = store
        .redeem(
            &json!({"code": code.to_lowercase(), "clientNonce": "cn1"}),
            53421,
        )
        .unwrap();
    assert_eq!(redeemed["ok"], json!(true));
    assert_eq!(redeemed["clientNonce"], json!("cn1"));
    let proof = redeemed["proof"].as_str().unwrap();
    assert_eq!(proof.len(), 64);
    // 证明可复算
    let manual = pair_proof(
        redeemed["token"].as_str().unwrap(),
        redeemed["endpoint"].as_str().unwrap(),
        "read",
        "cn1",
        redeemed["serverNonce"].as_str().unwrap(),
    );
    assert_eq!(proof, manual);

    let device_id = redeemed["deviceId"].as_str().unwrap().to_string();
    let renewed = store.renew(&json!({"deviceId": device_id}), 53421).unwrap();
    assert_eq!(renewed["pending"], json!(true));
    assert_eq!(renewed["scope"], json!("read"));
    assert!(store.has_token(renewed["token"].as_str().unwrap()));

    // 吊销设备 + 配对码
    let revoked = store.revoke(&json!({"deviceId": device_id}));
    assert_eq!(revoked["revoked"], json!(true));
    assert_eq!(store.revoke(&json!({"code": code}))["revoked"], json!(true));
    assert_eq!(store.list(53421, &[])["pairings"], json!([]));
    assert_eq!(store.list(53421, &[])["knownDevices"], json!([]));
}

#[test]
fn redeem_rejects_unknown_code_and_mismatched_endpoint() {
    let dir = TempDir::new("bb-pair");
    let store = PairingStore::new(dir.path());
    assert!(store.redeem(&json!({"code": "NOPE00"}), 1).is_err());
    let created = store.create(&json!({}), 53001).unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    let error = store
        .redeem(
            &json!({"code": code, "endpoint": "ws://127.0.0.1:9/ws"}),
            53001,
        )
        .unwrap_err();
    assert_eq!(error.code(), "E_PAIR_INVALID");
    // endpoint 允许省略
    assert!(store.redeem(&json!({"code": code}), 53001).is_ok());
}

#[test]
fn pairings_persist_across_instances() {
    let dir = TempDir::new("bb-pair");
    let code = {
        let store = PairingStore::new(dir.path());
        let created = store.create(&json!({"label": "persist"}), 53002).unwrap();
        created["code"].as_str().unwrap().to_string()
    };
    let reopened = PairingStore::new(dir.path());
    let listed = reopened.list(53002, &[]);
    assert_eq!(listed["pairings"].as_array().unwrap().len(), 1);
    assert_eq!(listed["pairings"][0]["code"], json!(code));
    assert_eq!(listed["pairings"][0]["label"], json!("persist"));
}

#[test]
fn local_pair_and_strict_toggle() {
    let dir = TempDir::new("bb-pair");
    let store = PairingStore::new(dir.path());
    let local = store.local_pair(&json!({}), 53003).unwrap();
    assert_eq!(local["ok"], json!(true));
    assert_eq!(local["strict"], json!(true));
    assert_eq!(local["code"].as_str().map(str::len), Some(6));
    assert!(local["link"]
        .as_str()
        .is_some_and(|link| link.ends_with(local["token"].as_str().unwrap_or(""))));
    assert!(!store.is_strict());
    assert_eq!(
        store.set_trust(&json!({"strict": true}))["strict"],
        json!(true)
    );
    assert!(store.is_strict());
    assert_eq!(store.list(53003, &[])["strict"], json!(true));
}

#[test]
fn renew_then_commit_activates_pending() {
    let dir = TempDir::new("bb-pair-commit");
    let store = PairingStore::new(dir.path());
    let created = store.create(&json!({"label": "phone"}), 53010).unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    let redeemed = store.redeem(&json!({"code": code}), 53010).unwrap();
    let device_id = redeemed["deviceId"].as_str().unwrap().to_string();

    let renewed = store.renew(&json!({"deviceId": device_id}), 53010).unwrap();
    let token = renewed["token"].as_str().unwrap().to_string();
    let txn = renewed["txn"].as_str().unwrap().to_string();
    assert_eq!(renewed["pending"], json!(true));

    let pending = store.pending_commit_for_token(&token).expect("应有待激活");
    assert_eq!(pending.0, txn);
    assert_eq!(pending.1, PairingStore::commit_proof(&token, &txn));

    // 错误 txn / 错误 proof 都拒绝
    assert!(store
        .commit_with_token(&token, "deadbeef", &pending.1)
        .is_err());
    assert!(store.commit_with_token(&token, &txn, "00ff").is_err());

    // 正确证明 → 激活（pending 清空）
    let scope = store
        .commit_with_token(&token, &txn, &pending.1)
        .expect("commit 应成功");
    assert_eq!(scope, "control");
    assert!(store.pending_commit_for_token(&token).is_none());
    // 幂等：再 commit 仍成功
    assert!(store.commit_with_token(&token, &txn, &pending.1).is_ok());
}

#[test]
fn prune_persists_removed_expired_pairing() {
    let dir = TempDir::new("bb-pair-prune");
    let store = PairingStore::new(dir.path());
    let created = store
        .create(&json!({"label": "prune"}), 52900)
        .expect("create");
    let code = created["code"].as_str().expect("code").to_string();
    {
        let mut pairings = store
            .pairings
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(pairing) = pairings.get_mut(&code) {
            pairing.expires_at = 0;
        }
    }
    let _ = store.list(52900, &[]);
    let text = std::fs::read_to_string(dir.path().join("pairings.json")).unwrap_or_default();
    assert!(
        !text.contains(&code),
        "prune 后应持久化移除过期配对：{text}"
    );
}

#[test]
fn revoke_by_token_removes_pairing() {
    let dir = TempDir::new("bb-pair-revoke-token");
    let store = PairingStore::new(dir.path());
    let created = store
        .create(&json!({"label": "revoke-token"}), 52900)
        .expect("create");
    let token = created["token"].as_str().expect("token").to_string();
    assert!(store.has_token(&token), "创建后 token 应有效");
    let revoked = store.revoke(&json!({"token": token}));
    assert_eq!(revoked["revoked"], true, "{revoked}");
    assert!(!store.has_token(&token), "吊销后 token 应失效");
}

#[test]
fn device_generation_stage_commit_and_persist() {
    let dir = TempDir::new("bb-pair-gen");
    let store = PairingStore::new(dir.path());
    let created = store.create(&json!({"label": "gen"}), 0).expect("create");
    let code = created["code"].as_str().expect("code").to_string();
    let redeemed = store.redeem(&json!({"code": code}), 0).expect("redeem");
    let device_id = redeemed["deviceId"].as_str().expect("deviceId").to_string();

    // stage：expectedGen=0 通过，pendingGen=1，但 gen 仍为 0（未 commit）。
    let renewed = store
        .renew(&json!({"deviceId": device_id, "expectedGen": 0}), 0)
        .expect("renew expectedGen=0");
    assert_eq!(renewed["pending"], true, "{renewed}");
    assert_eq!(renewed["gen"], 0, "{renewed}");
    assert_eq!(renewed["pendingGen"], 1, "{renewed}");
    let token = renewed["token"].as_str().expect("token").to_string();
    let txn = renewed["txn"].as_str().expect("txn").to_string();

    // 过期代际必须被拒。
    let stale = store.renew(&json!({"deviceId": device_id, "expectedGen": 0}), 0);
    assert!(
        stale.is_err(),
        "stage 后 gen 仍是 0，但 pending 未提交；重复 stage 应保持可判定"
    );
    // 重新 stage 会覆盖 pending_gen，这里不深究；下面用第一次 token/txn 尝试 commit。
    let _ = stale;

    // 崩溃持久化：重新打开 store 后 pendingGen 仍在。
    drop(store);
    let store = PairingStore::new(dir.path());
    let list = store.list(0, &[]);
    let device = list["knownDevices"]
        .as_array()
        .expect("knownDevices")
        .iter()
        .find(|row| row["deviceId"].as_str() == Some(device_id.as_str()))
        .cloned()
        .expect("device");
    assert_eq!(device["gen"], 0, "{device}");
    assert_eq!(device["pendingGen"], 1, "{device}");

    // commit：gen 严格 +1，pendingGen 清空；同一 txn 再提交幂等。
    let proof = PairingStore::commit_proof(&token, &txn);
    let fresh = PairingStore::new(dir.path());
    let _ = fresh;
    store
        .commit_with_token(&token, &txn, &proof)
        .expect("commit with proof");
    let list = store.list(0, &[]);
    let device = list["knownDevices"]
        .as_array()
        .expect("knownDevices")
        .iter()
        .find(|row| row["deviceId"].as_str() == Some(device_id.as_str()))
        .cloned()
        .expect("device");
    assert_eq!(device["gen"], 1, "{device}");
    assert!(device["pendingGen"].is_null(), "{device}");
}
