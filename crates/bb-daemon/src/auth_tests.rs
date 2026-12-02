//! 握手认证单测：keyId/双向证明/常量时间比较/状态机（含过期与重复 begin）。

use super::*;

#[test]
fn key_id_is_first_32_hex_of_sha256() {
    let key_id = auth_key_id("secret-token");
    assert_eq!(key_id.len(), 32);
    assert!(key_id
        .chars()
        .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    assert_eq!(
        key_id,
        crate::crypto::sha256_hex(b"secret-token")[..32].to_string()
    );
}

#[test]
fn client_and_server_proofs_differ_and_match_manual_hmac() {
    let token = "tok-1";
    let challenge = "c0ffee";
    let client = client_proof(token, challenge);
    let server = server_proof(token, challenge);
    assert_ne!(client, server);
    assert_eq!(
        client,
        crate::crypto::hmac_sha256_hex(token.as_bytes(), b"bridgedeck-auth-v1\nc0ffee")
    );
    assert_eq!(
        server,
        crate::crypto::hmac_sha256_hex(token.as_bytes(), b"bridgedeck-server-v1\nc0ffee")
    );
    assert_eq!(client.len(), 64);
}

#[test]
fn proof_matches_is_length_safe() {
    assert!(proof_matches("abcd", "abcd"));
    assert!(!proof_matches("abcd", "abce"));
    assert!(!proof_matches("abcd", "abc"));
    assert!(!proof_matches("", ""));
}

#[test]
fn session_flow_happy_path() {
    let mut session = AuthSession::new();
    let challenge = AuthSession::new_challenge();
    assert_eq!(challenge.len(), 64);
    assert!(session.begin(
        serde_json::json!({"type": "hello"}),
        "tok",
        &challenge,
        true
    ));
    assert_eq!(session.phase(), AuthPhase::Challenging);
    let proof = client_proof("tok", &challenge);
    let (hello, secret, value, local) = session.verify(&challenge, &proof).expect("验证通过");
    assert_eq!(hello["type"], "hello");
    assert_eq!(secret, "tok");
    assert_eq!(value, challenge);
    assert!(local);
    assert_eq!(session.phase(), AuthPhase::Authenticated);
}

#[test]
fn session_rejects_bad_challenge_and_bad_proof() {
    // 错误 challenge
    let mut session = AuthSession::new();
    let challenge = AuthSession::new_challenge();
    session.begin(serde_json::json!({}), "tok", &challenge, false);
    assert_eq!(
        session.verify("deadbeef", &client_proof("tok", &challenge)),
        Err("E_AUTH_CHALLENGE".to_string())
    );
    assert_eq!(session.phase(), AuthPhase::Failed);

    // 错误 proof
    let mut session = AuthSession::new();
    let challenge = AuthSession::new_challenge();
    session.begin(serde_json::json!({}), "tok", &challenge, false);
    assert_eq!(
        session.verify(&challenge, "00ff"),
        Err("E_AUTH_PROOF".to_string())
    );

    // 没有 challenge 就 verify
    let mut session = AuthSession::new();
    assert_eq!(session.verify("x", "y"), Err("E_AUTH_STATE".to_string()));
}

#[test]
fn session_rejects_concurrent_begin() {
    let mut session = AuthSession::new();
    let first = AuthSession::new_challenge();
    assert!(session.begin(serde_json::json!({}), "tok", &first, false));
    assert!(!session.begin(
        serde_json::json!({}),
        "tok",
        &AuthSession::new_challenge(),
        false
    ));
    assert_eq!(session.error(), Some("E_AUTH_BUSY"));
}

#[test]
fn challenge_expires_after_ttl() {
    let mut session = AuthSession::new();
    let challenge = AuthSession::new_challenge();
    session.begin(serde_json::json!({}), "tok", &challenge, false);
    // 直接改 started 模拟 6 秒前
    if let Some(pending) = session.pending.as_mut() {
        pending.started = Instant::now() - Duration::from_secs(6);
    }
    assert_eq!(
        session.verify(&challenge, &client_proof("tok", &challenge)),
        Err("E_AUTH_EXPIRED".to_string())
    );
    assert_eq!(session.phase(), AuthPhase::Failed);
}
