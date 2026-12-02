//! `/rpc` 审计单测（Phase 3 / P3.2，7 条）。
//!
//! 覆盖 lead 实测冻结的审计时机：
//! - 写：token 通过 + body 可解析 + 方法在协议目录中；
//! - 不写：401、400 坏 JSON、404 未知方法、`daemon.stop`；
//! - `ok` 取业务结果；失败带 `code`，成功不带。
//!
//! 时钟经 `bb_audit::AuditLog::with_clock` 注入固定值，不依赖真实系统时间。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use super::handle_rpc;
use crate::state::DaemonState;

/// 测试 token（32 个十六进制字符，与 state 单测同值）。
const VALID_TOKEN: &str = "0123456789abcdef0123456789abcdef";
/// 固定审计时钟（2026-12-01T05:56:22.038Z，= lead 实测样本时间）。
const AUDIT_TS: u64 = 1_796_104_582_038;

/// 带真实 `AuditLog`（注入固定时钟）的 daemon 状态；Drop 清理临时目录。
struct AuditedState {
    state: DaemonState,
    home: PathBuf,
}

impl AuditedState {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!(
            "bb-daemon-rpc-audit-{tag}-{pid}-{seq}",
            pid = std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let audit = bb_audit::AuditLog::with_clock(&home, || AUDIT_TS).expect("创建审计目录应成功");
        let state =
            DaemonState::with_token(45_678, home.clone(), VALID_TOKEN.into()).with_audit(audit);
        Self { state, home }
    }

    fn rows(&self) -> Vec<Value> {
        let dir = bb_audit::audit_dir(&self.home);
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        let mut rows = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).expect("读审计文件");
            for line in text.lines() {
                rows.push(serde_json::from_str(line).expect("审计行应为合法 JSON"));
            }
        }
        rows
    }
}

impl Drop for AuditedState {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn seq_of(row: &Value) -> u64 {
    row["id"]
        .as_str()
        .expect("id 字符串")
        .rsplit_once('-')
        .expect("id 应为 <base36>-<seq>")
        .1
        .parse()
        .expect("序号")
}

#[test]
fn unknown_method_writes_no_audit_row() {
    let audited = AuditedState::new("unknown");
    let response = handle_rpc(
        &audited.state,
        Some(VALID_TOKEN),
        b"{\"method\":\"bogus.method\"}",
    );
    assert_eq!(response.status, 404);
    assert!(
        audited.rows().is_empty(),
        "404 未知方法（目录里没有）不写审计"
    );
}

#[test]
fn auth_failure_writes_no_audit_row() {
    let audited = AuditedState::new("auth");
    for header in [None, Some(""), Some("wrong-token")] {
        let response = handle_rpc(&audited.state, header, b"{\"method\":\"status\"}");
        assert_eq!(response.status, 401);
    }
    assert!(audited.rows().is_empty(), "401 鉴权失败不写审计");
}

#[test]
fn bad_json_writes_no_audit_row() {
    let audited = AuditedState::new("bad-json");
    let response = handle_rpc(&audited.state, Some(VALID_TOKEN), b"{not json");
    assert_eq!(response.status, 400);
    assert!(audited.rows().is_empty(), "400 坏 JSON 不写审计");
}

#[test]
fn business_error_writes_ok_false_with_code() {
    let audited = AuditedState::new("biz-error");
    let response = handle_rpc(
        &audited.state,
        Some(VALID_TOKEN),
        b"{\"method\":\"observe\",\"params\":{}}",
    );
    assert_eq!(response.payload["ok"], false);
    let rows = audited.rows();
    assert_eq!(rows.len(), 1, "已知方法（目录内）必须写一条审计");
    let row = &rows[0];
    assert_eq!(row["method"], "observe");
    assert_eq!(row["ok"], false);
    assert_eq!(row["code"], "E_NO_SESSION");
    assert_eq!(row["ts"], AUDIT_TS);
    assert!(row["durationMs"].is_u64(), "durationMs 必须是整数毫秒");
    assert_eq!(seq_of(row), 1);
}

#[test]
fn success_writes_ok_true_without_code() {
    let audited = AuditedState::new("success");
    let response = handle_rpc(
        &audited.state,
        Some(VALID_TOKEN),
        b"{\"method\":\"status\"}",
    );
    assert_eq!(response.payload["ok"], true);
    let rows = audited.rows();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["method"], "status");
    assert_eq!(row["ok"], true);
    assert!(row.get("code").is_none(), "成功行不得带 code");
    assert_eq!(row["id"], format!("{}-1", bb_audit::base36(AUDIT_TS)));
    assert!(row["durationMs"].is_u64());
}

#[test]
fn daemon_stop_writes_no_audit_row() {
    let audited = AuditedState::new("stop");
    let response = handle_rpc(
        &audited.state,
        Some(VALID_TOKEN),
        b"{\"method\":\"daemon.stop\"}",
    );
    assert!(response.shutdown);
    assert!(
        audited.rows().is_empty(),
        "daemon.stop 不写审计（Node 实测无该行）"
    );
}

#[test]
fn audit_rows_follow_request_order_and_sequence() {
    let audited = AuditedState::new("sequence");
    for body in [
        "{\"method\":\"status\"}",
        "{\"method\":\"session.list\"}",
        "{\"method\":\"navigate\"}",
    ] {
        let response = handle_rpc(&audited.state, Some(VALID_TOKEN), body.as_bytes());
        assert_eq!(response.status, 200);
    }
    let rows = audited.rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["method"], "status");
    assert_eq!(rows[1]["method"], "session.list");
    assert_eq!(rows[2]["method"], "navigate");
    assert_eq!(
        rows.iter().map(seq_of).collect::<Vec<u64>>(),
        vec![1, 2, 3],
        "序号按请求到达顺序递增"
    );
    assert_eq!(
        rows.iter()
            .map(|row| row["ok"].as_bool())
            .collect::<Vec<_>>(),
        vec![Some(true), Some(true), Some(false)]
    );
}
