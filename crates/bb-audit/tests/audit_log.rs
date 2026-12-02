//! bb-audit 单测（16 条）：行格式 / 序号 / 日期滚动 / 并发 / 失败路径。
//!
//! 纪律：日期滚动与 id 前缀都用 [`AuditLog::with_clock`] 注入时间，
//! **不依赖真实系统时间**（真实时钟只在 `open()` 的默认路径上被用到）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

use serde_json::Value;

use bb_audit::{audit_dir, base36, utc_date, AuditError, AuditLog, AuditOutcome, MILLIS_PER_DAY};

/// lead 用真实 Node daemon 实测到的两条样本（见任务契约）。
const SAMPLE_TS: u64 = 1_796_104_582_038;
const SAMPLE_TS_LATER: u64 = 1_796_104_593_341;
/// 2026-12-01T00:00:00Z（= epoch 第 20788 天，已用 .NET 交叉验证）。
const DAY_2026_12_01: u64 = 20_788 * MILLIS_PER_DAY;
/// 2026-12-02T00:00:00Z。
const DAY_2026_12_02: u64 = 20_789 * MILLIS_PER_DAY;

/// 每个测试独占一个临时 home；panic 时由 Drop 清理。
struct TempHome {
    path: PathBuf,
}

impl TempHome {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "bb-audit-{tag}-{pid}-{seq}",
            pid = std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn audit_files(home: &TempHome) -> Vec<PathBuf> {
    let dir = audit_dir(home.path());
    let mut files: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
            .collect(),
        Err(_) => Vec::new(),
    };
    files.sort();
    files
}

fn read_rows(home: &TempHome) -> Vec<Value> {
    let mut rows = Vec::new();
    for file in audit_files(home) {
        let text = fs::read_to_string(&file).unwrap_or_else(|err| panic!("读 {file:?}：{err}"));
        for line in text.lines() {
            rows.push(serde_json::from_str(line).expect("审计行必须是合法 JSON"));
        }
    }
    rows
}

fn single_file_bytes(home: &TempHome) -> Vec<u8> {
    let files = audit_files(home);
    assert_eq!(files.len(), 1, "应只有一个当日审计文件：{files:?}");
    fs::read(&files[0]).expect("读审计文件")
}

fn ids_in_file_order(rows: &[Value]) -> Vec<u64> {
    rows.iter()
        .map(|row| {
            let id = row["id"].as_str().expect("id 应为字符串");
            id.rsplit_once('-')
                .expect("id 应为 <base36>-<seq>")
                .1
                .parse::<u64>()
                .expect("序号应为十进制整数")
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. 行格式（字段顺序无关，JSON 合法；这里连字段顺序都钉住 Node 实测样本）
//    ---------------------------------------------------------------------------
#[test]
fn success_row_matches_node_contract_byte_for_byte() {
    let home = TempHome::new("ok-row");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
    log.record("status", AuditOutcome::Ok, 3).expect("record");

    let raw = single_file_bytes(&home);
    assert_eq!(
        String::from_utf8(raw).expect("审计文件应为 UTF-8"),
        "{\"id\":\"mx4aal5i-1\",\"ts\":1796104582038,\"method\":\"status\",\"ok\":true,\"durationMs\":3}\n",
        "成功行必须与 Node 实测样本逐字节一致（id/ts/method/ok/durationMs，无 code）"
    );

    let rows = read_rows(&home);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["id"], "mx4aal5i-1");
    assert_eq!(row["ts"], SAMPLE_TS);
    assert_eq!(row["method"], "status");
    assert_eq!(row["ok"], true);
    assert_eq!(row["durationMs"], 3);
    assert!(row.get("code").is_none(), "成功行不得带 code 字段");
    let mut keys: Vec<&str> = row
        .as_object()
        .expect("对象")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["durationMs", "id", "method", "ok", "ts"]);
}

#[test]
fn business_error_row_matches_node_contract_byte_for_byte() {
    let home = TempHome::new("err-row");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS_LATER).expect("open");
    log.record("navigate", AuditOutcome::Failed { code: "E_BAD_ARG" }, 1)
        .expect("record");

    let raw = single_file_bytes(&home);
    assert_eq!(
        String::from_utf8(raw).expect("UTF-8"),
        "{\"id\":\"mx4aatvh-1\",\"ts\":1796104593341,\"method\":\"navigate\",\"ok\":false,\"durationMs\":1,\"code\":\"E_BAD_ARG\"}\n",
        "业务错误行必须与 Node 实测样本逐字节一致（ok:false + code）"
    );

    let rows = read_rows(&home);
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(rows[0]["code"], "E_BAD_ARG");
}

#[test]
fn rows_have_no_bom_no_cr_and_end_with_lf() {
    let home = TempHome::new("encoding");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
    log.record("status", AuditOutcome::Ok, 0).expect("record");
    log.record("session.list", AuditOutcome::Ok, 0)
        .expect("record");

    let raw = single_file_bytes(&home);
    assert!(!raw.starts_with(&[0xEF, 0xBB, 0xBF]), "不得写 BOM");
    assert!(raw.ends_with(b"\n"), "文件必须以 LF 结尾");
    assert!(!raw.contains(&b'\r'), "必须 LF，不得 CRLF");
    assert_eq!(
        raw.iter().filter(|byte| **byte == b'\n').count(),
        2,
        "每条记录恰好一个 LF"
    );
    let text = String::from_utf8(raw).expect("UTF-8");
    for line in text.lines() {
        serde_json::from_str::<Value>(line).expect("每行都是合法 JSON");
    }
}

// ---------------------------------------------------------------------------
// 2. 序号与 id
//    ---------------------------------------------------------------------------
#[test]
fn sequence_increments_from_one_within_process() {
    let home = TempHome::new("seq");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
    for method in ["status", "session.list", "status"] {
        log.record(method, AuditOutcome::Ok, 1).expect("record");
    }
    let rows = read_rows(&home);
    assert_eq!(
        ids_in_file_order(&rows),
        vec![1, 2, 3],
        "进程内序号从 1 开始递增"
    );
    assert_eq!(rows[0]["id"], "mx4aal5i-1");
    assert_eq!(rows[1]["id"], "mx4aal5i-2");
    assert_eq!(rows[2]["id"], "mx4aal5i-3");
}

#[test]
fn id_prefix_is_base36_of_event_timestamp() {
    let home = TempHome::new("id-prefix");
    let calls = Arc::new(AtomicU64::new(0));
    let clock = Arc::clone(&calls);
    let timestamps = [SAMPLE_TS, SAMPLE_TS_LATER];
    let log = AuditLog::with_clock(home.path(), move || {
        let index = clock.fetch_add(1, Ordering::SeqCst);
        timestamps[index as usize % timestamps.len()]
    })
    .expect("open");
    log.record("status", AuditOutcome::Ok, 1).expect("record");
    log.record("session.list", AuditOutcome::Ok, 1)
        .expect("record");

    let rows = read_rows(&home);
    assert_eq!(rows[0]["ts"], SAMPLE_TS);
    assert_eq!(rows[1]["ts"], SAMPLE_TS_LATER);
    for (row, ts) in rows.iter().zip([SAMPLE_TS, SAMPLE_TS_LATER]) {
        let id = row["id"].as_str().expect("id 应为字符串");
        let (prefix, seq) = id.rsplit_once('-').expect("id 应为 <base36>-<seq>");
        assert_eq!(prefix, base36(ts), "id 前缀必须等于 base36(事件时间戳)");
        assert_eq!(row["id"], format!("{}-{seq}", base36(ts)));
    }
    assert_eq!(rows[0]["id"], format!("{}-1", base36(SAMPLE_TS)));
    assert_eq!(rows[1]["id"], format!("{}-2", base36(SAMPLE_TS_LATER)));
}

// ---------------------------------------------------------------------------
// 3. 日期滚动 + 追加语义
//    ---------------------------------------------------------------------------
#[test]
fn date_rolls_over_at_utc_midnight_into_new_file() {
    let home = TempHome::new("rollover");
    let calls = Arc::new(AtomicU64::new(0));
    let clock = Arc::clone(&calls);
    let log = AuditLog::with_clock(home.path(), move || {
        let index = clock.fetch_add(1, Ordering::SeqCst);
        if index == 0 {
            DAY_2026_12_02 - 1 // 2026-12-01T23:59:59.999Z 的最后 1ms
        } else {
            DAY_2026_12_02 // 2026-12-02T00:00:00.000Z
        }
    })
    .expect("open");
    log.record("status", AuditOutcome::Ok, 1).expect("record");
    log.record("status", AuditOutcome::Ok, 1).expect("record");

    let files = audit_files(&home);
    assert_eq!(files.len(), 2, "跨 UTC 零点必须落两个文件：{files:?}");
    let names: Vec<String> = files
        .iter()
        .map(|path| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .expect("文件名")
                .to_string()
        })
        .collect();
    assert_eq!(
        names,
        vec!["2026-12-01".to_string(), "2026-12-02".to_string()]
    );

    let first = fs::read_to_string(&files[0]).expect("读第一日");
    let second = fs::read_to_string(&files[1]).expect("读第二日");
    assert_eq!(first.lines().count(), 1);
    assert_eq!(second.lines().count(), 1);
    let first_row: Value = serde_json::from_str(first.lines().next().unwrap()).expect("JSON");
    let second_row: Value = serde_json::from_str(second.lines().next().unwrap()).expect("JSON");
    assert_eq!(first_row["ts"], DAY_2026_12_02 - 1);
    assert_eq!(second_row["ts"], DAY_2026_12_02);
    // 序号是进程级而非文件级：滚动后继续递增。
    assert!(first_row["id"].as_str().unwrap().ends_with("-1"));
    assert!(second_row["id"].as_str().unwrap().ends_with("-2"));
}

#[test]
fn append_keeps_old_rows_and_new_process_restarts_sequence_at_one() {
    let home = TempHome::new("append");
    {
        let first = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
        first.record("status", AuditOutcome::Ok, 1).expect("record");
    }
    let before = read_rows(&home);
    assert_eq!(before.len(), 1);

    {
        let second = AuditLog::with_clock(home.path(), || SAMPLE_TS_LATER).expect("open");
        second
            .record("session.list", AuditOutcome::Ok, 2)
            .expect("record");
    }
    let after = read_rows(&home);
    assert_eq!(after.len(), 2, "重新 open 必须追加，不能覆盖旧行");
    assert_eq!(after[0], before[0], "旧行内容必须原样保留");
    assert_eq!(after[1]["method"], "session.list");
    assert_eq!(
        after[1]["id"],
        format!("{}-1", base36(SAMPLE_TS_LATER)),
        "文档化语义：序号是进程内计数，重新 open 后从 1 开始（与 Node auditSeq 一致）"
    );
}

// ---------------------------------------------------------------------------
// 4. 并发
//    ---------------------------------------------------------------------------
#[test]
fn ten_threads_write_ten_rows_each_without_loss_or_interleaving() {
    let home = TempHome::new("concurrent");
    let log = Arc::new(AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open"));
    let mut handles = Vec::new();
    for worker in 0..10_u64 {
        let log = Arc::clone(&log);
        handles.push(thread::spawn(move || {
            for offset in 0..10_u64 {
                log.record("status", AuditOutcome::Ok, worker * 10 + offset)
                    .expect("并发写入不应失败");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("线程不应 panic");
    }

    let rows = read_rows(&home);
    assert_eq!(rows.len(), 100, "10 线程 × 10 条必须一行不少");
    let ids = ids_in_file_order(&rows);
    assert_eq!(
        ids,
        (1..=100).collect::<Vec<u64>>(),
        "文件行序必须等于序号序"
    );

    let raw = single_file_bytes(&home);
    assert!(raw.ends_with(b"\n"));
    assert!(!raw.contains(&b'\r'));
    let text = String::from_utf8(raw).expect("UTF-8");
    assert_eq!(text.lines().count(), 100);
    for line in text.lines() {
        let row: Value = serde_json::from_str(line).expect("并发写入的每一行都必须是完整 JSON");
        assert_eq!(row["ok"], true);
    }
}

// ---------------------------------------------------------------------------
// 5. 目录与失败路径
//    ---------------------------------------------------------------------------
#[test]
fn open_creates_missing_home_and_audit_dir() {
    let home = TempHome::new("create-dir");
    assert!(!home.path().exists(), "前置：home 不存在");
    let log = AuditLog::open(home.path()).expect("应创建 home/audit");
    assert!(home.path().is_dir(), "home 应被创建");
    assert!(audit_dir(home.path()).is_dir(), "<home>/audit 应被创建");
    assert_eq!(log.dir(), audit_dir(home.path()));
}

#[test]
fn open_fails_when_audit_path_is_a_file() {
    let home = TempHome::new("audit-is-file");
    fs::create_dir_all(home.path()).expect("建 home");
    fs::write(audit_dir(home.path()), b"not a directory").expect("占位文件");
    let error = AuditLog::open(home.path()).expect_err("audit 路径是文件时必须报错");
    match error {
        AuditError::Dir { path, .. } => assert!(path.contains("audit"), "{path}"),
        other => panic!("应为 AuditError::Dir，实际 {other:?}"),
    }
}

#[test]
fn record_returns_error_instead_of_panicking_when_dir_cannot_be_used() {
    let home = TempHome::new("write-fail");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
    let dir = audit_dir(home.path());
    fs::remove_dir_all(&dir).expect("删掉审计目录");
    fs::write(&dir, b"blocked").expect("用同名文件占位，使追加写无法完成");

    let error = log
        .record("status", AuditOutcome::Ok, 1)
        .expect_err("写失败必须返回 Err");
    match error {
        AuditError::Write { path, .. } => assert!(path.ends_with(".jsonl"), "{path}"),
        other => panic!("应为 AuditError::Write，实际 {other:?}"),
    }
    // 再接一次仍返回错误，不 panic、不破坏进程。
    assert!(log.record("status", AuditOutcome::Ok, 1).is_err());
}

// ---------------------------------------------------------------------------
// 6. 转义 / 纯函数锚点 / 线程安全
//    ---------------------------------------------------------------------------
#[test]
fn method_is_json_escaped_so_each_row_stays_one_line() {
    let home = TempHome::new("escape");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
    let weird = "weird\"method\\with\nnewline";
    log.record(weird, AuditOutcome::Failed { code: "E\"BAD" }, 7)
        .expect("record");

    let raw = single_file_bytes(&home);
    assert_eq!(
        raw.iter().filter(|byte| **byte == b'\n').count(),
        1,
        "方法名里的换行必须被转义，不能变成两条记录"
    );
    let rows = read_rows(&home);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["method"], weird);
    assert_eq!(rows[0]["code"], "E\"BAD");
}

#[test]
fn failed_outcome_with_empty_code_still_carries_code_field() {
    let home = TempHome::new("empty-code");
    let log = AuditLog::with_clock(home.path(), || SAMPLE_TS).expect("open");
    log.record("status", AuditOutcome::Failed { code: "" }, 1)
        .expect("record");
    let row = &read_rows(&home)[0];
    assert_eq!(row["ok"], false);
    assert_eq!(row["code"], "", "失败行必须带 code（空字符串也要带）");
    let keys: Vec<&str> = row
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert!(keys.contains(&"code"));
}

#[test]
fn utc_date_matches_known_anchors() {
    assert_eq!(utc_date(0), "1970-01-01");
    assert_eq!(utc_date(MILLIS_PER_DAY - 1), "1970-01-01");
    assert_eq!(utc_date(MILLIS_PER_DAY), "1970-01-02");
    assert_eq!(utc_date(SAMPLE_TS), "2026-12-01");
    assert_eq!(utc_date(DAY_2026_12_01), "2026-12-01");
    assert_eq!(utc_date(DAY_2026_12_01 - 1), "2026-11-30");
    assert_eq!(utc_date(DAY_2026_12_02), "2026-12-02");
    // 闰年 2 月 29 日（2024-02-29T00:00:00Z = epoch 第 19782 天）。
    assert_eq!(utc_date(19_782 * MILLIS_PER_DAY), "2024-02-29");
}

#[test]
fn base36_matches_node_number_to_string_36() {
    assert_eq!(base36(0), "0");
    assert_eq!(base36(35), "z");
    assert_eq!(base36(36), "10");
    assert_eq!(base36(1_295), "zz");
    assert_eq!(base36(1_296), "100");
    // lead 实测样本：id 前缀 = base36(事件毫秒时间戳)。
    assert_eq!(base36(SAMPLE_TS), "mx4aal5i");
    assert_eq!(base36(SAMPLE_TS_LATER), "mx4aatvh");
}

#[test]
fn audit_log_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AuditLog>();
}
