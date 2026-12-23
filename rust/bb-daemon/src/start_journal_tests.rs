//! `session.request_*` 单测：token 校验、prepare/claim/cancel/status、持久化与清理。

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

fn token_in(ms: u64) -> String {
    let id = "abcDEF_12-345678";
    format!("{}:{}", now_ms() + ms, id)
}

#[test]
fn normalize_accepts_valid_and_rejects_invalid() {
    let valid = token_in(60_000);
    assert_eq!(normalize_start_token(&valid).unwrap(), valid);

    let cases = [
        "not-a-token".to_string(),
        format!("abc:{}", now_ms() + 60_000),
        format!("{}:short", now_ms() + 60_000),
        format!("{}:has space", now_ms() + 60_000),
        format!("{}:{}", now_ms().saturating_sub(10), "abcdefgh"),
        format!("{}:{}", now_ms() + START_TOKEN_TTL_MS + 60_000, "abcdefgh"),
    ];
    for bad in cases {
        assert!(normalize_start_token(&bad).is_err(), "应拒绝：{bad}");
    }
}

#[test]
fn create_start_token_is_valid() {
    let token = create_start_token(5 * 60 * 1000);
    assert!(normalize_start_token(&token).is_ok());
    // 超过 10 分钟会被 clamp
    let long = create_start_token(60 * 60 * 1000);
    assert!(normalize_start_token(&long).is_ok());
}

#[test]
fn prepare_claim_cancel_flow() {
    let dir = TempDir::new("bb-start");
    let journal = StartJournal::new(dir.path());
    let token = token_in(120_000);

    let prepared = journal
        .prepare(&json!({"requestId": token, "noFocus": true}))
        .unwrap();
    assert_eq!(prepared["entry"]["state"], json!("prepared"));
    assert_eq!(prepared["entry"]["meta"]["noFocus"], json!(true));

    // 重复 prepare 幂等并返回同一条目
    let again = journal.prepare(&json!({"requestId": token})).unwrap();
    assert_eq!(again["entry"]["state"], json!("prepared"));

    // 未 ready 不能 claim
    let error = journal.claim(&json!({"requestId": token})).unwrap_err();
    assert_eq!(error.code(), "E_START_NOT_READY");

    // 模拟 start 成功 → ready
    journal.mark_ready(&token, json!({"sessionId": "s1", "tabId": 7}));
    let status = journal.status(&json!({"requestId": token})).unwrap();
    assert_eq!(status["entry"]["state"], json!("ready"));
    assert_eq!(status["entry"]["result"]["sessionId"], json!("s1"));

    let claimed = journal.claim(&json!({"requestId": token})).unwrap();
    assert_eq!(claimed["entry"]["state"], json!("claimed"));
    // 重复 claim 幂等
    assert_eq!(
        journal.claim(&json!({"requestId": token})).unwrap()["entry"]["state"],
        json!("claimed")
    );

    let cancelled = journal.cancel(&json!({"requestId": token})).unwrap();
    assert_eq!(cancelled["entry"]["state"], json!("cancelled"));
    assert_eq!(cancelled["sessionId"], json!("s1"));
    // 取消幂等
    assert_eq!(
        journal.cancel(&json!({"requestId": token})).unwrap()["entry"]["state"],
        json!("cancelled")
    );
    // 取消后 prepare → E_REQUEST_CANCELLED
    assert_eq!(
        journal
            .prepare(&json!({"requestId": token}))
            .unwrap_err()
            .code(),
        "E_REQUEST_CANCELLED"
    );
}

#[test]
fn claim_unknown_token_is_bad_arg() {
    let dir = TempDir::new("bb-start");
    let journal = StartJournal::new(dir.path());
    let token = token_in(60_000);
    assert_eq!(
        journal
            .claim(&json!({"requestId": token}))
            .unwrap_err()
            .code(),
        "E_BAD_ARG"
    );
    // status 不存在不报错，entry 为 null
    let status = journal.status(&json!({"requestId": token})).unwrap();
    assert_eq!(status["entry"], json!(null));
}

#[test]
fn cancel_while_starting_is_pending() {
    let dir = TempDir::new("bb-start");
    let journal = StartJournal::new(dir.path());
    let token = token_in(60_000);
    journal.prepare(&json!({"requestId": token})).unwrap();
    {
        let mut entries = journal.entries.lock().unwrap();
        let entry = entries.get_mut(&token).unwrap();
        entry["state"] = json!("starting");
    }
    assert_eq!(
        journal
            .cancel(&json!({"requestId": token}))
            .unwrap_err()
            .code(),
        "E_START_PENDING"
    );
}

#[test]
fn journal_persists_across_instances() {
    let dir = TempDir::new("bb-start");
    let token = token_in(60_000);
    {
        let journal = StartJournal::new(dir.path());
        journal
            .prepare(&json!({"requestId": token, "browser": "edge"}))
            .unwrap();
    }
    let reopened = StartJournal::new(dir.path());
    let entry = reopened.get(&token).expect("重启后仍能读到条目");
    assert_eq!(entry["state"], json!("prepared"));
    assert_eq!(entry["meta"]["browser"], json!("edge"));
}
