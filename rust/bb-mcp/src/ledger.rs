//! 审批账本：内存、有界、sha256 哈希链（`mcp/approval-audit.mjs` 的账本部分）。
//!
//! - 每条记录带 `prevHash`/`hash`，哈希输入与现有实现一致（`|` 分隔的字段串）；
//! - 只记录参数摘要（前 32 hex），绝不记录表达式/凭据原文；
//! - 有界（默认 256 条），超出丢弃最旧并推进 `anchorHash`；
//! - 不落盘：账本只存在于 MCP 进程生命周期内。
//!
//! 不依赖 daemon，可单独单测（哈希链、篡改检测、摘要/回执）。

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Map, Value};

use crate::sha256;
use crate::time::{iso8601, now_ms};

/// 账本默认容量（与 `APPROVAL_AUDIT_LIMITS.maxEntries` 一致）。
pub const MAX_ENTRIES: usize = 256;

/// 参数摘要最大长度（与 `maxParamsDigestLength` 一致）。
pub const MAX_PARAMS_DIGEST_LENGTH: usize = 32;

/// 一次 `append` 的输入（字段与账本记录一一对应）。
#[derive(Debug, Clone)]
pub struct AppendInput {
    /// 工具名。
    pub tool: String,
    /// 审批分级（none / confirm / mandatory）。
    pub grade: String,
    /// 决策（not-required / approved / mandatory-approved / bypassed / denied）。
    pub decision: String,
    /// 决策原因码。
    pub reason_code: String,
    /// 工具 tier。
    pub tier: Option<String>,
    /// 风险等级。
    pub risk_band: Option<String>,
    /// 参数摘要（前 32 hex）。
    pub params_digest: Option<String>,
}

/// 账本里的一条记录。
#[derive(Debug, Clone)]
pub struct LedgerEntry {
    /// 递增序号（从 1 开始）。
    pub seq: u64,
    /// ISO-8601 UTC 时间。
    pub at: String,
    /// 工具名。
    pub tool: String,
    /// 审批分级。
    pub grade: String,
    /// 决策。
    pub decision: String,
    /// 原因码。
    pub reason_code: String,
    /// 工具 tier。
    pub tier: Option<String>,
    /// 风险等级。
    pub risk_band: Option<String>,
    /// 参数摘要。
    pub params_digest: Option<String>,
    /// 随机盐（参与哈希，不对外暴露）。
    pub nonce: String,
    /// 上一条哈希（首条为 anchor）。
    pub prev_hash: String,
    /// 本条哈希。
    pub hash: String,
}

impl LedgerEntry {
    /// 账本记录 JSON（不含 nonce；`hash` 仍可由公开字段 + prevHash 校验）。
    pub fn to_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "at": self.at,
            "tool": self.tool,
            "grade": self.grade,
            "decision": self.decision,
            "reasonCode": self.reason_code,
            "tier": self.tier,
            "riskBand": self.risk_band,
            "paramsDigest": self.params_digest,
            "prevHash": self.prev_hash,
            "hash": self.hash,
        })
    }

    /// 审批回执（`receiptFor`）。
    pub fn receipt(&self) -> Value {
        json!({
            "id": format!("apr_{}_{}", self.seq, short_hash(&self.hash)),
            "seq": self.seq,
            "tool": self.tool,
            "grade": self.grade,
            "decision": self.decision,
            "at": self.at,
            "paramsDigest": self.params_digest,
            "hash": self.hash,
            "prevHash": self.prev_hash,
            "chain": "sha256",
            "version": 1,
        })
    }
}

/// 哈希链账本。
#[derive(Debug)]
pub struct ApprovalLedger {
    enabled: bool,
    capacity: usize,
    entries: Vec<LedgerEntry>,
    seq: u64,
    anchor_hash: String,
}

impl ApprovalLedger {
    /// 新建账本；`enabled=false` 时 `append` 直接跳过（`BB_MCP_APPROVAL_AUDIT=off`）。
    pub fn new(enabled: bool, capacity: usize) -> Self {
        let capacity = capacity.clamp(1, 4096);
        Self {
            enabled,
            capacity,
            entries: Vec::new(),
            seq: 0,
            anchor_hash: "genesis".to_string(),
        }
    }

    /// 是否记账。
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// 当前条数。
    pub fn size(&self) -> usize {
        self.entries.len()
    }

    /// 容量。
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// 当前链头（空账本为 `None`）。
    pub fn head_hash(&self) -> Option<String> {
        self.entries.last().map(|entry| entry.hash.clone())
    }

    /// 全部记录（按追加顺序）。
    pub fn entries(&self) -> &[LedgerEntry] {
        &self.entries
    }

    /// 追加一条；账本关闭时返回 `None`。
    pub fn append(&mut self, input: AppendInput) -> Option<LedgerEntry> {
        if !self.enabled {
            return None;
        }
        let at_ms = now_ms();
        let seq = self.seq + 1;
        self.seq = seq;
        let nonce = nonce_for(seq, at_ms);
        let previous = self
            .entries
            .last()
            .map(|entry| entry.hash.clone())
            .unwrap_or_else(|| self.anchor_hash.clone());
        let mut entry = LedgerEntry {
            seq,
            at: iso8601(at_ms),
            tool: if input.tool.is_empty() {
                "<unknown>".to_string()
            } else {
                input.tool
            },
            grade: if input.grade.is_empty() {
                "none".to_string()
            } else {
                input.grade
            },
            decision: input.decision,
            reason_code: truncate(&input.reason_code, 200),
            tier: input.tier,
            risk_band: input.risk_band,
            params_digest: input.params_digest,
            nonce,
            prev_hash: previous,
            hash: String::new(),
        };
        entry.hash = hash_entry(&entry, &entry.prev_hash);
        self.entries.push(entry);
        if self.entries.len() > self.capacity {
            let overflow = self.entries.len() - self.capacity;
            let dropped = self.entries.drain(..overflow).collect::<Vec<_>>();
            if let Some(last) = dropped.last() {
                self.anchor_hash = last.hash.clone();
            }
        }
        self.entries.last().cloned()
    }

    /// 校验整条链（哈希 + 连续性 + prevHash）。
    pub fn verify(&self) -> bool {
        let mut previous = self.anchor_hash.clone();
        let mut previous_seq: Option<u64> = None;
        for entry in &self.entries {
            if entry.prev_hash != previous {
                return false;
            }
            if let Some(seq) = previous_seq {
                if entry.seq != seq + 1 {
                    return false;
                }
            }
            if entry.hash != hash_entry(entry, &entry.prev_hash) {
                return false;
            }
            previous = entry.hash.clone();
            previous_seq = Some(entry.seq);
        }
        true
    }

    /// `tools/list` / `initialize` 里的账本摘要（`ledgerMeta`）。
    pub fn meta(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "size": self.entries.len(),
            "capacity": self.capacity,
            "headHash": self.head_hash(),
            "chainAlgorithm": "sha256",
            "retention": "memory-only",
        })
    }
}

/// 单条记录的哈希：字段串与现有实现一致（`String(...)` 后以 `|` 连接）。
pub fn hash_entry(entry: &LedgerEntry, prev_hash: &str) -> String {
    let parts = [
        entry.seq.to_string(),
        entry.at.clone(),
        entry.tool.clone(),
        entry.grade.clone(),
        entry.decision.clone(),
        entry.reason_code.clone(),
        entry.tier.clone().unwrap_or_default(),
        entry.risk_band.clone().unwrap_or_default(),
        entry.params_digest.clone().unwrap_or_default(),
        entry.nonce.clone(),
        prev_hash.to_string(),
    ];
    sha256::hex_digest(parts.join("|").as_bytes())
}

/// 参数摘要：只哈希 `params.arguments`（不含 approval 令牌），前 32 hex。
pub fn params_digest(params: &Value) -> String {
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(value) => value.clone(),
    };
    let canonical = canonicalize(&arguments, 0);
    let text = serde_json::to_string(&canonical).unwrap_or_else(|_| "null".to_string());
    sha256::hex_digest(text.as_bytes())
        .chars()
        .take(MAX_PARAMS_DIGEST_LENGTH)
        .collect()
}

/// 稳定 JSON：对象键排序、数组保序、深度/长度有界（同 `canonicalize`）。
fn canonicalize(value: &Value, depth: usize) -> Value {
    if depth >= 6 {
        return json!("[max-depth]");
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => {
            if text.chars().count() > 4096 {
                let clipped: String = text.chars().take(4096).collect();
                json!(format!("{clipped}…"))
            } else {
                value.clone()
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(64)
                .map(|item| canonicalize(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                if let Some(item) = map.get(key) {
                    out.insert(key.clone(), canonicalize(item, depth + 1));
                }
            }
            Value::Object(out)
        }
    }
}

fn short_hash(hash: &str) -> String {
    hash.chars().take(16).collect()
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        text.chars().take(max).collect()
    } else {
        text.to_string()
    }
}

/// 账本 nonce：进程/序号/时间/计数器派生（不引入随机数依赖；不对外暴露）。
fn nonce_for(seq: u64, at_ms: u64) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{}:{}:{}:{}", std::process::id(), seq, at_ms, counter);
    sha256::hex_digest(seed.as_bytes())
        .chars()
        .take(32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(tool: &str, decision: &str, reason: &str) -> AppendInput {
        AppendInput {
            tool: tool.to_string(),
            grade: "confirm".to_string(),
            decision: decision.to_string(),
            reason_code: reason.to_string(),
            tier: Some("destructive".to_string()),
            risk_band: Some("critical".to_string()),
            params_digest: Some("0123456789abcdef0123456789abcdef".to_string()),
        }
    }

    #[test]
    fn chain_is_append_only_and_verifies() {
        let mut ledger = ApprovalLedger::new(true, 8);
        assert!(ledger.head_hash().is_none());
        let first = ledger
            .append(input("browser_evaluate", "denied", "denied-enforced"))
            .expect("entry");
        assert_eq!(first.seq, 1);
        assert_eq!(first.prev_hash, "genesis");
        let second = ledger
            .append(input("browser_evaluate", "approved", "approved-confirmed"))
            .expect("entry");
        assert_eq!(second.seq, 2);
        assert_eq!(second.prev_hash, first.hash);
        assert_eq!(ledger.size(), 2);
        assert_eq!(ledger.head_hash().as_deref(), Some(second.hash.as_str()));
        assert!(ledger.verify());
        assert_eq!(ledger.meta()["size"], 2);
        assert_eq!(ledger.meta()["chainAlgorithm"], "sha256");
    }

    #[test]
    fn tampering_breaks_verification() {
        let mut ledger = ApprovalLedger::new(true, 8);
        ledger.append(input("browser_evaluate", "denied", "denied-enforced"));
        ledger.append(input("browser_evaluate", "approved", "approved-confirmed"));
        let mut entries = ledger.entries().to_vec();
        entries[1].decision = "bypassed".to_string();
        let mut tampered = ApprovalLedger::new(true, 8);
        tampered.entries = entries;
        tampered.seq = 2;
        assert!(!tampered.verify());
    }

    #[test]
    fn capacity_is_bounded_and_anchor_moves() {
        let mut ledger = ApprovalLedger::new(true, 2);
        for index in 0..4 {
            ledger
                .append(input(
                    &format!("tool-{index}"),
                    "approved",
                    "approved-confirmed",
                ))
                .expect("entry");
        }
        assert_eq!(ledger.size(), 2);
        assert_eq!(ledger.entries()[0].seq, 3);
        assert_eq!(ledger.entries()[1].seq, 4);
        assert!(ledger.verify());
    }

    #[test]
    fn disabled_ledger_records_nothing() {
        let mut ledger = ApprovalLedger::new(false, 8);
        assert!(ledger
            .append(input("browser_evaluate", "denied", "denied-enforced"))
            .is_none());
        assert_eq!(ledger.size(), 0);
        assert_eq!(ledger.meta()["enabled"], false);
    }

    #[test]
    fn params_digest_hides_plaintext_and_is_stable() {
        let params = json!({"arguments": {"expression": "1 + 1", "b": 2, "a": 1}});
        let digest = params_digest(&params);
        assert_eq!(digest.len(), 32);
        assert!(!digest.contains("1 + 1"));
        let reordered = json!({"arguments": {"a": 1, "b": 2, "expression": "1 + 1"}});
        assert_eq!(digest, params_digest(&reordered));
        assert_eq!(
            params_digest(&json!({})),
            params_digest(&json!({"arguments": null}))
        );
        assert_ne!(
            digest,
            params_digest(&json!({"arguments": {"expression": "2 + 2"}}))
        );
    }

    #[test]
    fn receipt_has_hash_chain_fields() {
        let mut ledger = ApprovalLedger::new(true, 8);
        let entry = ledger
            .append(input("browser_evaluate", "approved", "approved-confirmed"))
            .expect("entry");
        let receipt = entry.receipt();
        assert!(receipt["id"].as_str().unwrap().starts_with("apr_"));
        assert_eq!(receipt["chain"], "sha256");
        assert_eq!(receipt["seq"], 1);
        assert_eq!(receipt["hash"], entry.hash);
        assert_eq!(receipt["prevHash"], "genesis");
        assert_eq!(receipt["paramsDigest"].as_str().unwrap().len(), 32);
        assert!(!receipt.to_string().contains("1 + 1"));
    }
}
