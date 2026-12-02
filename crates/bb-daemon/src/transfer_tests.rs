//! `transfer` 单元测试：覆盖 begin/chunk/finish/read/release 的成功与失败路径。
//!
//! 重点验证"诚实失败"：offset 不连续、续传重叠不一致、整文件摘要不匹配、未写满就 finish
//! 都必须报对应错误码，而不是静默接受。

use serde_json::json;

use super::*;

/// 测试用临时目录（Drop 时删除）。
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

fn store() -> (TransferStore, TempDir) {
    let dir = TempDir::new("bb-transfer");
    (TransferStore::new(dir.path()), dir)
}

#[test]
fn begin_validates_name_and_size() {
    let (store, _dir) = store();
    assert_eq!(
        store.begin(&json!({"name": "../evil.bin", "byteSize": 10})),
        Err(TransferError::BadArg(
            "transfer 需要合法文件名（不能包含路径）".to_string()
        ))
    );
    assert!(matches!(
        store.begin(&json!({"name": "a.bin", "byteSize": 0})),
        Err(TransferError::BadArg(_))
    ));
    assert!(matches!(
        store.begin(&json!({"name": "a.bin", "byteSize": MAX_BYTES + 1})),
        Err(TransferError::BadArg(_))
    ));
    let ok = store
        .begin(&json!({"name": "a.bin", "byteSize": 10, "session": "s1"}))
        .unwrap();
    assert!(ok["transferId"].as_str().unwrap().starts_with("tr_"));
    assert_eq!(ok["byteSize"], json!(10));
    assert_eq!(ok["chunkSize"], json!(CHUNK_BYTES));
}

#[test]
fn chunk_requires_continuous_offset_and_reaches_eof() {
    let (store, _dir) = store();
    let begun = store
        .begin(&json!({"name": "a.bin", "byteSize": 6}))
        .unwrap();
    let id = begun["transferId"].as_str().unwrap().to_string();

    // offset 不连续 → E_TRANSFER_OFFSET
    let bad = store
        .chunk(&json!({"transferId": id, "offset": 3, "dataBase64": base64(b"abc")}))
        .unwrap_err();
    assert_eq!(bad.code(), "E_TRANSFER_OFFSET");

    let first = store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(b"abc")}))
        .unwrap();
    assert_eq!(first["nextOffset"], json!(3));
    assert_eq!(first["eof"], json!(false));

    // 写入超出 byteSize → E_BAD_ARG
    assert!(matches!(
        store.chunk(&json!({"transferId": id, "offset": 3, "dataBase64": base64(b"abcdef")})),
        Err(TransferError::BadArg(_))
    ));

    let second = store
        .chunk(&json!({"transferId": id, "offset": 3, "dataBase64": base64(b"def")}))
        .unwrap();
    assert_eq!(second["eof"], json!(true));

    // 已 EOF 还能继续写（Node 允许，直到 finish）
    let again = store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(b"a"), "resume": true}))
        .unwrap();
    assert_eq!(again["verifiedBytes"], json!(1));
}

#[test]
fn finish_requires_full_size_and_verifies_sha256() {
    let (store, _dir) = store();
    let begun = store
        .begin(&json!({"name": "a.bin", "byteSize": 3}))
        .unwrap();
    let id = begun["transferId"].as_str().unwrap().to_string();
    store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(b"abc")}))
        .unwrap();

    let expected = crate::crypto::sha256_hex(b"abc");
    let finished = store
        .finish(&json!({"transferId": id, "sha256": expected}))
        .unwrap();
    assert_eq!(finished["verified"], json!(true));
    assert_eq!(
        finished["sha256"].as_str().unwrap(),
        crate::crypto::sha256_hex(b"abc")
    );

    // 重复 finish 幂等
    let again = store.finish(&json!({"transferId": id})).unwrap();
    assert_eq!(again["byteSize"], json!(3));

    // 写满前 finish → E_TRANSFER_INCOMPLETE
    let begun2 = store
        .begin(&json!({"name": "b.bin", "byteSize": 4}))
        .unwrap();
    let id2 = begun2["transferId"].as_str().unwrap().to_string();
    store
        .chunk(&json!({"transferId": id2, "offset": 0, "dataBase64": base64(b"ab")}))
        .unwrap();
    assert_eq!(
        store
            .finish(&json!({"transferId": id2}))
            .unwrap_err()
            .code(),
        "E_TRANSFER_INCOMPLETE"
    );
}

#[test]
fn finish_with_wrong_sha256_releases_staging() {
    let (store, _dir) = store();
    let begun = store
        .begin(&json!({"name": "a.bin", "byteSize": 3}))
        .unwrap();
    let id = begun["transferId"].as_str().unwrap().to_string();
    store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(b"abc")}))
        .unwrap();
    let error = store
        .finish(&json!({"transferId": id, "sha256": "deadbeef"}))
        .unwrap_err();
    assert_eq!(error.code(), "E_TRANSFER_STATE");
    assert_eq!(store.len(), 0, "摘要不符必须释放 staging 条目");
    // 已释放后再操作 → NOT_FOUND
    assert_eq!(
        store.finish(&json!({"transferId": id})).unwrap_err().code(),
        "E_TRANSFER_NOT_FOUND"
    );
}

#[test]
fn resume_overlap_must_match_disk() {
    let (store, _dir) = store();
    let begun = store
        .begin(&json!({"name": "a.bin", "byteSize": 6}))
        .unwrap();
    let id = begun["transferId"].as_str().unwrap().to_string();
    store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(b"abc")}))
        .unwrap();

    // 重叠字节不一致 → E_TRANSFER_STATE
    let error = store
        .chunk(&json!({"transferId": id, "offset": 0, "resume": true, "dataBase64": base64(b"XYZdef")}))
        .unwrap_err();
    assert_eq!(error.code(), "E_TRANSFER_STATE");

    // 重叠一致 → 只追加尾部
    let ok = store
        .chunk(&json!({"transferId": id, "offset": 0, "resume": true, "dataBase64": base64(b"abcdef")}))
        .unwrap();
    assert_eq!(ok["received"], json!(6));
    assert_eq!(ok["verifiedBytes"], json!(3));
    assert_eq!(ok["resumes"], json!(1));
    assert_eq!(store.snapshot(10)["transfers"][0]["received"], json!(6));
}

#[test]
fn read_returns_base64_and_resume_fields() {
    let (store, _dir) = store();
    let begun = store
        .begin(&json!({"name": "a.bin", "byteSize": 3}))
        .unwrap();
    let id = begun["transferId"].as_str().unwrap().to_string();
    store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(b"abc")}))
        .unwrap();
    let read = store
        .read(&json!({"transferId": id, "offset": 0, "maxBytes": 2}))
        .unwrap();
    assert_eq!(read["nextOffset"], json!(2));
    assert_eq!(read["eof"], json!(false));
    assert_eq!(
        base64_decode(read["dataBase64"].as_str().unwrap()).unwrap(),
        b"ab"
    );
    let rest = store.read(&json!({"transferId": id, "offset": 2})).unwrap();
    assert_eq!(rest["eof"], json!(true));
    assert_eq!(
        base64_decode(rest["dataBase64"].as_str().unwrap()).unwrap(),
        b"c"
    );
    assert!(matches!(
        store.read(&json!({"transferId": id, "offset": 99})),
        Err(TransferError::BadArg(_))
    ));
}

#[test]
fn release_removes_entry_and_staging_dir() {
    let (store, dir) = store();
    let begun = store
        .begin(&json!({"name": "a.bin", "byteSize": 3}))
        .unwrap();
    let id = begun["transferId"].as_str().unwrap().to_string();
    let transfer_dir = dir.path().join(&id);
    assert!(transfer_dir.exists());
    assert_eq!(
        store.release(&json!({"transferId": id})).expect("release")["released"],
        json!(true)
    );
    assert!(!transfer_dir.exists());
    assert_eq!(
        store.release(&json!({"transferId": id})).expect("release")["released"],
        json!(false)
    );
}

#[test]
fn safe_name_rejects_paths_and_control_chars() {
    assert!(safe_name("a.bin").is_ok());
    assert!(safe_name("报告 2026.pdf").is_ok());
    for bad in ["../a", "a/b", "a\\b", "a\u{0}b", "a:b", "  "] {
        assert!(safe_name(bad).is_err(), "应拒绝：{bad:?}");
    }
}

#[test]
fn quota_rejects_when_concurrent_limit_reached() {
    let dir = TempDir::new("bb-transfer-quota");
    let policy = TransferPolicy {
        max_concurrent: 2,
        max_total_bytes: 1024,
        max_per_session: 1,
        max_session_bytes: 1024,
    };
    let store = TransferStore::new_with_policy(dir.path(), policy);
    let ok = store
        .begin(&json!({"name": "a.bin", "byteSize": 10, "session": "s1"}))
        .unwrap();
    let id = ok["transferId"].as_str().unwrap().to_string();

    // 单会话并发上限 1：第二个同会话被拒
    let error = store
        .begin(&json!({"name": "b.bin", "byteSize": 10, "session": "s1"}))
        .unwrap_err();
    assert_eq!(error.code(), "E_TRANSFER_LIMIT");
    assert!(error.message().contains("max-session-concurrent"));

    // 换会话可以再开一个（全局并发 2）
    let ok2 = store
        .begin(&json!({"name": "c.bin", "byteSize": 10, "session": "s2"}))
        .unwrap();
    let id2 = ok2["transferId"].as_str().unwrap().to_string();

    // 全局并发上限 2：第三个被拒
    let error = store
        .begin(&json!({"name": "d.bin", "byteSize": 10, "session": "s3"}))
        .unwrap_err();
    assert_eq!(error.code(), "E_TRANSFER_LIMIT");
    assert!(error.message().contains("max-concurrent"));

    // 完成一个后释放并发额度
    store
        .chunk(&json!({"transferId": id, "offset": 0, "dataBase64": base64(&[0_u8; 10])}))
        .unwrap();
    store.finish(&json!({"transferId": id})).unwrap();
    assert!(store
        .begin(&json!({"name": "e.bin", "byteSize": 10, "session": "s3"}))
        .is_ok());
    let _ = id2;
}

#[test]
fn quota_rejects_when_byte_limits_reached() {
    let dir = TempDir::new("bb-transfer-quota-bytes");
    let policy = TransferPolicy {
        max_concurrent: 8,
        max_total_bytes: 100,
        max_per_session: 8,
        max_session_bytes: 60,
    };
    let store = TransferStore::new_with_policy(dir.path(), policy);
    assert!(store
        .begin(&json!({"name": "a.bin", "byteSize": 50, "session": "s1"}))
        .is_ok());
    // 会话字节上限 60：50 + 20 超限
    let error = store
        .begin(&json!({"name": "b.bin", "byteSize": 20, "session": "s1"}))
        .unwrap_err();
    assert_eq!(error.code(), "E_TRANSFER_LIMIT");
    assert!(error.message().contains("max-session-bytes"));
    // 另一会话 50 + 40 = 90 ≤ 全局 100 可开
    assert!(store
        .begin(&json!({"name": "c.bin", "byteSize": 40, "session": "s2"}))
        .is_ok());
    // 再来 20：90 + 20 > 100 → 全局字节超限
    let error = store
        .begin(&json!({"name": "d.bin", "byteSize": 20, "session": "s3"}))
        .unwrap_err();
    assert_eq!(error.code(), "E_TRANSFER_LIMIT");
    assert!(error.message().contains("max-total-bytes"));
}

#[test]
fn sweep_removes_idle_and_finished_stale_entries() {
    let dir = TempDir::new("bb-transfer-sweep");
    let store = TransferStore::new_with_policy(dir.path(), TransferPolicy::default());
    let a = store
        .begin(&json!({"name": "a.bin", "byteSize": 4}))
        .unwrap();
    let id_a = a["transferId"].as_str().unwrap().to_string();
    let b = store
        .begin(&json!({"name": "b.bin", "byteSize": 2}))
        .unwrap();
    let id_b = b["transferId"].as_str().unwrap().to_string();
    store
        .chunk(&json!({"transferId": id_b, "offset": 0, "dataBase64": base64(b"xy")}))
        .unwrap();
    store.finish(&json!({"transferId": id_b})).unwrap();
    assert_eq!(store.len(), 2);

    // 未到 TTL：不清理；TTL=0 表示关闭清理
    assert_eq!(store.sweep(60 * 60 * 1000, 60 * 60 * 1000), 0);
    assert_eq!(store.sweep(0, 0), 0);

    // 回拨 last_activity_at 20 分钟，模拟空闲超时
    {
        let mut entries = store.entries.lock().unwrap();
        for entry in entries.values_mut() {
            entry.last_activity_at = entry.last_activity_at.saturating_sub(20 * 60 * 1000);
        }
    }
    assert_eq!(store.sweep(10 * 60 * 1000, 10 * 60 * 1000), 2);
    assert!(store.is_empty());
    let _ = (id_a, id_b);
}

#[test]
fn release_without_transfer_id_is_bad_arg() {
    let (store, _dir) = store();
    let error = store.release(&json!({})).expect_err("缺 transferId 应报错");
    assert!(matches!(error, TransferError::BadArg(_)), "{error:?}");
}
