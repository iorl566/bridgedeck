//! `video recover`：RPC 代理 + 与 Node CLI 一致的恢复摘要（文本 / `--json` 的 `result.summary`）。
//!
//! 恢复结果的结构化证据来自扩展（`recording_state` / `recovery` / `recovery_scan` /
//! `recording_state_evidence`）；本模块把结论、警告与下一步归一成稳定摘要：
//! - 分类词表：`recovered-complete` / `recovered-partial` / `recovered-unverified` /
//!   `audit-failed` / `plan-rejected` / `nothing-to-recover` / `no-recording` / `failed`；
//! - `severity`：`ok` / `notice` / `warn` / `error`；
//! - 只做加法：原 `result` 字段全部保留，仅新增 `summary`（JSON）/ `恢复摘要` 等行（文本）。
//!
//! 其余 `video` RPC 子命令仍走 `mod.rs` 的通用代理；这里只覆盖 `recover` 的输出口径。

use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::video_local::{format_bytes, session_params};

const SEVERITY_OK: &str = "ok";
const SEVERITY_NOTICE: &str = "notice";
const SEVERITY_WARN: &str = "warn";
const SEVERITY_ERROR: &str = "error";

const LABEL_RECOVERED_COMPLETE: &str = "已完整恢复";
const LABEL_RECOVERED_PARTIAL: &str = "部分恢复（有分片缺失/截断）";
const LABEL_RECOVERED_UNVERIFIED: &str = "已恢复但未完成独立审计";
const LABEL_AUDIT_FAILED: &str = "恢复产物审计未通过";
const LABEL_PLAN_REJECTED: &str = "存在录制但恢复计划判定不可恢复";
const LABEL_NOTHING_TO_RECOVER: &str = "扫描后没有可恢复的录制";
const LABEL_NO_RECORDING: &str = "没有恢复结果";
const LABEL_FAILED: &str = "恢复失败";

fn is_object(value: &Value) -> bool {
    value.is_object()
}

fn count(value: Option<&Value>) -> u64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
        Some(Value::Null) | None => Some(0.0),
        _ => None,
    };
    match number {
        Some(number) if number.is_finite() && number >= 0.0 => number.floor() as u64,
        _ => 0,
    }
}

fn count_at(object: Option<&Value>, key: &str) -> u64 {
    count(object.and_then(|value| value.get(key)))
}

fn string_at(object: Option<&Value>, key: &str) -> Option<String> {
    object
        .and_then(|value| value.get(key))
        .filter(|value| !value.is_null())
        .map(|value| match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
}

fn object_at<'a>(object: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    object
        .and_then(|value| value.get(key))
        .filter(|value| is_object(value))
}

fn video_recording_id(result: &Value) -> String {
    let record = object_at(Some(result), "record");
    let id = |object: Option<&Value>, key: &str| -> Option<String> {
        object
            .and_then(|value| value.get(key))
            .filter(|value| !value.is_null())
            .and_then(|value| match value {
                Value::String(text) if !text.is_empty() => Some(text.clone()),
                Value::String(_) | Value::Null => None,
                other if other.as_bool() == Some(false) => None,
                other => Some(other.to_string()),
            })
    };
    id(Some(result), "recordingId")
        .or_else(|| id(Some(result), "recording_id"))
        .or_else(|| id(Some(result), "id"))
        .or_else(|| id(record, "id"))
        .or_else(|| id(record, "recordingId"))
        .unwrap_or_default()
}

fn video_audit_summary(result: &Value) -> Option<Value> {
    let recovery = object_at(Some(result), "recovery")?;
    let plan = object_at(Some(recovery), "plan");
    let plan_value = plan.map(|plan| {
        json!({
            "recovered": plan.get("recovered").and_then(Value::as_bool) == Some(true),
            "completeness": string_at(Some(plan), "completeness"),
            "segments": count_at(Some(plan), "segments"),
            "dropped": count_at(Some(plan), "dropped"),
            "truncated": count_at(Some(plan), "truncated"),
        })
    });
    Some(json!({
        "ok": recovery.get("ok").and_then(Value::as_bool) == Some(true),
        "state": string_at(Some(recovery), "state"),
        "bytes": count_at(Some(recovery), "bytes"),
        "completeness": string_at(Some(recovery), "completeness"),
        "issues": count_at(Some(recovery), "issues"),
        "plan": plan_value,
    }))
}

fn video_scan_summary(result: &Value) -> Option<Value> {
    let scan = object_at(Some(result), "recovery_scan")?;
    let recordings: Vec<Value> = scan
        .get("recordings")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(8)
                .map(|item| {
                    let manifest = object_at(Some(item), "manifest");
                    let plan = object_at(Some(item), "plan");
                    let entry = item;
                    let id = string_at(Some(entry), "recordingId")
                        .or_else(|| string_at(Some(entry), "id"))
                        .unwrap_or_default();
                    json!({
                        "recordingId": id,
                        "sealed": entry.get("sealed").and_then(Value::as_bool) == Some(true),
                        "parts": count_at(Some(entry), "parts"),
                        "segments": count_at(manifest, "segments"),
                        "bytes": count_at(manifest, "bytes"),
                        "planRecovered": plan.map(|value| value.get("recovered").and_then(Value::as_bool) == Some(true)),
                        "planCompleteness": plan.and_then(|value| string_at(Some(value), "completeness")),
                        "planReason": plan.and_then(|value| string_at(Some(value), "reason")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(json!({
        "ok": scan.get("ok").and_then(Value::as_bool) == Some(true),
        "skipped": scan.get("skipped").and_then(Value::as_bool) == Some(true),
        "candidates": count_at(Some(scan), "candidates"),
        "unsealed": count_at(Some(scan), "unsealed"),
        "recoverable": count_at(Some(scan), "recoverable"),
        "recordings": recordings,
    }))
}

struct Classification {
    code: &'static str,
    label: &'static str,
    severity: &'static str,
    detail: String,
}

fn audit_plan_field<'a>(audit: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    audit.and_then(|value| value.get("plan")).and_then(|plan| {
        if plan.is_null() {
            None
        } else {
            Some(plan.get(key).unwrap_or(&Value::Null))
        }
    })
}

fn classify_video_recovery(result: &Value) -> Classification {
    if result.get("ok").and_then(Value::as_bool) == Some(false) {
        let code = result
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        return Classification {
            code: "failed",
            label: LABEL_FAILED,
            severity: SEVERITY_ERROR,
            detail: if code.is_empty() {
                "ok=false".to_string()
            } else {
                format!("错误码 {code}")
            },
        };
    }
    let scan = video_scan_summary(result);
    let audit = video_audit_summary(result);
    let recording_id = video_recording_id(result);
    let raw_completeness = string_at(Some(result), "completeness");
    let audit_completeness = audit
        .as_ref()
        .and_then(|value| string_at(Some(value), "completeness"))
        .filter(|value| !value.is_empty());
    let completeness = audit_completeness
        .clone()
        .or_else(|| raw_completeness.clone());
    let degraded = [raw_completeness.as_deref(), audit_completeness.as_deref()]
        .iter()
        .any(|value| matches!(*value, Some("partial") | Some("failed")));
    let state = string_at(Some(result), "recording_state")
        .or_else(|| {
            audit
                .as_ref()
                .and_then(|value| string_at(Some(value), "state"))
        })
        .unwrap_or_default();

    if let Some(scan) = &scan {
        if count_at(Some(scan), "candidates") == 0 {
            return Classification {
                code: "nothing-to-recover",
                label: LABEL_NOTHING_TO_RECOVER,
                severity: SEVERITY_NOTICE,
                detail: if scan.get("skipped").and_then(Value::as_bool) == Some(true) {
                    "扫描被跳过".to_string()
                } else {
                    "扫描到 0 个录制".to_string()
                },
            };
        }
    }
    if recording_id.is_empty() && audit.is_none() && scan.is_none() {
        return Classification {
            code: "no-recording",
            label: LABEL_NO_RECORDING,
            severity: SEVERITY_ERROR,
            detail: "结果里没有 recordingId/recovery/recovery_scan".to_string(),
        };
    }
    if let Some(audit) = &audit {
        if audit.get("ok").and_then(Value::as_bool) != Some(true) {
            let issues = count_at(Some(audit), "issues");
            return Classification {
                code: "audit-failed",
                label: LABEL_AUDIT_FAILED,
                severity: SEVERITY_WARN,
                detail: if issues > 0 {
                    format!("审计 ok=false，问题 {issues} 条")
                } else {
                    "审计 ok=false".to_string()
                },
            };
        }
        let recovered = audit_plan_field(Some(audit), "recovered").and_then(Value::as_bool);
        if recovered == Some(false) {
            let plan_completeness =
                audit_plan_field(Some(audit), "completeness").and_then(Value::as_str);
            return Classification {
                code: "plan-rejected",
                label: LABEL_PLAN_REJECTED,
                severity: SEVERITY_WARN,
                detail: match plan_completeness {
                    Some(value) if !value.is_empty() => {
                        format!("恢复计划 recovered=false（{value}）")
                    }
                    _ => "恢复计划 recovered=false".to_string(),
                },
            };
        }
    }
    let dropped_by_plan = audit
        .as_ref()
        .map(|value| {
            audit_plan_field(Some(value), "dropped")
                .map(|field| count(Some(field)))
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let truncated_by_plan = audit
        .as_ref()
        .map(|value| {
            audit_plan_field(Some(value), "truncated")
                .map(|field| count(Some(field)))
                .unwrap_or(0)
        })
        .unwrap_or(0);
    if degraded || dropped_by_plan > 0 || truncated_by_plan > 0 {
        let mut detail = format!("完整度 {}", completeness.as_deref().unwrap_or("partial"));
        if dropped_by_plan > 0 {
            detail.push_str(&format!("，丢弃 {dropped_by_plan} 片"));
        }
        if truncated_by_plan > 0 {
            detail.push_str(&format!("，截断 {truncated_by_plan} 片"));
        }
        return Classification {
            code: "recovered-partial",
            label: LABEL_RECOVERED_PARTIAL,
            severity: SEVERITY_WARN,
            detail,
        };
    }
    if audit.is_none() {
        return Classification {
            code: "recovered-unverified",
            label: LABEL_RECOVERED_UNVERIFIED,
            severity: SEVERITY_NOTICE,
            detail: "扩展没有返回 recovery 审计摘要".to_string(),
        };
    }
    Classification {
        code: "recovered-complete",
        label: LABEL_RECOVERED_COMPLETE,
        severity: SEVERITY_OK,
        detail: if state.is_empty() {
            "审计通过".to_string()
        } else {
            format!("状态 {state}")
        },
    }
}

fn video_recovery_warnings(result: &Value, classification: &Classification) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    let audit = video_audit_summary(result);
    let scan = video_scan_summary(result);
    if classification.severity == SEVERITY_ERROR {
        warnings.push(format!(
            "{}：{}",
            classification.label, classification.detail
        ));
    }
    if let Some(audit) = &audit {
        let issues = count_at(Some(audit), "issues");
        if issues > 0 {
            warnings.push(format!(
                "恢复审计记录 {issues} 条问题（--json 见 result.recovery）"
            ));
        }
        let plan = audit.get("plan");
        let dropped = plan
            .and_then(|value| value.get("dropped"))
            .map(|value| count(Some(value)))
            .unwrap_or(0);
        if dropped > 0 {
            warnings.push(format!("丢弃 {dropped} 个分片（缺失或损坏）"));
        }
        let truncated = plan
            .and_then(|value| value.get("truncated"))
            .map(|value| count(Some(value)))
            .unwrap_or(0);
        if truncated > 0 {
            warnings.push(format!("截断 {truncated} 个分片（尾部不完整）"));
        }
        if string_at(Some(audit), "completeness").as_deref() == Some("failed") {
            warnings.push("审计完整度=failed：产物可能不可播放".to_string());
        }
    }
    if let Some(scan) = &scan {
        let unsealed = count_at(Some(scan), "unsealed");
        let candidates = count_at(Some(scan), "candidates");
        if unsealed > 0 && unsealed >= candidates && candidates > 0 {
            warnings.push(format!(
                "扫描到 {unsealed} 个未封存录制（崩溃前未正常 stop）"
            ));
        }
    }
    let evidence = result
        .get("recording_state_evidence")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if evidence.iter().any(|item| {
        item.get("ok").and_then(Value::as_bool) == Some(false)
            || item.get("error").is_some_and(|error| !error.is_null())
    }) {
        warnings.push("状态机证据里有失败记录（--json 见 recording_state_evidence）".to_string());
    }
    let scan_candidates = scan
        .as_ref()
        .map(|value| count_at(Some(value), "candidates"))
        .unwrap_or(0);
    let has_product =
        audit.is_some() || !video_recording_id(result).is_empty() || scan_candidates > 0;
    if audit.is_none() && has_product {
        warnings.push("没有 recovery 审计摘要：无法确认分片完整性".to_string());
    }
    let mut unique = Vec::new();
    for warning in warnings {
        if !unique.contains(&warning) {
            unique.push(warning);
        }
    }
    unique
}

fn video_recovery_next_steps(result: &Value, classification: &Classification) -> Vec<String> {
    let id = {
        let id = video_recording_id(result);
        if id.is_empty() {
            "<recordingId>".to_string()
        } else {
            id
        }
    };
    if classification.code == "nothing-to-recover" {
        return vec![
            "bridge video list：确认是否已有录制（可能已正常 stop）".to_string(),
            "bridge video start：重新录制".to_string(),
        ];
    }
    if classification.severity == SEVERITY_ERROR {
        return vec![
            "bridge video list：确认有哪些录制".to_string(),
            "bridge video status <recordingId>：查看录制状态".to_string(),
            "bridge video recover：重试恢复".to_string(),
        ];
    }
    let mut steps = vec![format!(
        "bridge video save {id} --out <file.mp4>：导出恢复的录制"
    )];
    if classification.severity == SEVERITY_WARN {
        steps.push(format!("bridge video verify {id}：逐片核对完整性"));
        steps.push("bridge video recover --json：查看 recovery.plan 的丢弃/截断明细".to_string());
    } else {
        steps.push(format!("bridge video verify {id}：确认分片校验通过"));
    }
    if let Some(scan) = video_scan_summary(result) {
        let others = scan
            .get("recordings")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| {
                        let item_id = item
                            .get("recordingId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        !item_id.is_empty()
                            && item_id != id
                            && item.get("planRecovered").and_then(Value::as_bool) != Some(false)
                    })
                    .count()
            })
            .unwrap_or(0);
        if others > 0 {
            steps.push(format!(
                "bridge video recover --json：还有 {others} 个候选录制可检查"
            ));
        }
    }
    steps.into_iter().take(4).collect()
}

fn summarize_video_recovery(result: &Value) -> Value {
    let classification = classify_video_recovery(result);
    let audit = video_audit_summary(result);
    let scan = video_scan_summary(result);
    let state = string_at(Some(result), "recording_state")
        .or_else(|| {
            audit
                .as_ref()
                .and_then(|value| string_at(Some(value), "state"))
        })
        .unwrap_or_default();
    let completeness = audit
        .as_ref()
        .and_then(|value| string_at(Some(value), "completeness"))
        .or_else(|| string_at(Some(result), "completeness"));
    let bytes = {
        let raw = count_at(Some(result), "bytes");
        if raw > 0 {
            raw
        } else {
            audit
                .as_ref()
                .map(|value| count_at(Some(value), "bytes"))
                .unwrap_or(0)
        }
    };
    let recovered =
        result.get("recovered").and_then(Value::as_bool) == Some(true) || audit.is_some();
    let warnings = video_recovery_warnings(result, &classification);
    let next_steps = video_recovery_next_steps(result, &classification);
    json!({
        "kind": "video-recovery",
        "recordingId": video_recording_id(result),
        "state": state,
        "completeness": completeness,
        "bytes": bytes,
        "recovered": recovered,
        "audit": audit,
        "scan": scan,
        "classification": {
            "code": classification.code,
            "label": classification.label,
            "severity": classification.severity,
            "detail": classification.detail,
        },
        "warnings": warnings,
        "nextSteps": next_steps,
    })
}

fn format_video_recovery_lines(result: &Value) -> Vec<String> {
    let summary = summarize_video_recovery(result);
    let classification = &summary["classification"];
    let mut lines = vec![format!(
        "恢复摘要：{}（{}）",
        classification["code"].as_str().unwrap_or(""),
        classification["label"].as_str().unwrap_or("")
    )];
    let mut facts = Vec::new();
    let recording_id = summary["recordingId"].as_str().unwrap_or("");
    if !recording_id.is_empty() {
        facts.push(format!("录制 {recording_id}"));
    }
    let bytes = summary["bytes"].as_u64().unwrap_or(0);
    if bytes > 0 {
        facts.push(format_bytes(bytes));
    }
    let state = summary["state"].as_str().unwrap_or("");
    if !state.is_empty() {
        facts.push(format!("状态 {state}"));
    }
    let completeness = summary["completeness"].as_str().unwrap_or("");
    if !completeness.is_empty() {
        facts.push(format!("完整度 {completeness}"));
    }
    if !facts.is_empty() {
        lines.push(format!("  {}", facts.join(" · ")));
    }
    if let Some(plan) = summary["audit"].get("plan").filter(|plan| !plan.is_null()) {
        lines.push(format!(
            "  分片计划：保留 {} / 丢弃 {} / 截断 {}（recovered={}）",
            count(plan.get("segments")),
            count(plan.get("dropped")),
            count(plan.get("truncated")),
            if plan.get("recovered").and_then(Value::as_bool) == Some(true) {
                "true"
            } else {
                "false"
            }
        ));
    }
    if let Some(scan) = summary["scan"].as_object() {
        lines.push(format!(
            "  扫描：候选 {}，未封存 {}，可恢复 {}",
            count(scan.get("candidates")),
            count(scan.get("unsealed")),
            count(scan.get("recoverable"))
        ));
        let others: Vec<String> = scan
            .get("recordings")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| {
                        let id = item
                            .get("recordingId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        !id.is_empty() && id != recording_id
                    })
                    .map(|item| {
                        let mut text = item
                            .get("recordingId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        text.push_str(
                            if item.get("sealed").and_then(Value::as_bool) == Some(true) {
                                "(sealed)"
                            } else {
                                "(unsealed)"
                            },
                        );
                        let plan_completeness = item
                            .get("planCompleteness")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !plan_completeness.is_empty() && plan_completeness != "sealed" {
                            text.push(' ');
                            text.push_str(plan_completeness);
                        }
                        text
                    })
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        if !others.is_empty() {
            lines.push(format!("  其它候选：{}", others.join("、")));
        }
    }
    let warnings = summary["warnings"].as_array().cloned().unwrap_or_default();
    if !warnings.is_empty() {
        lines.push("  警告：".to_string());
        for warning in warnings.iter().take(6) {
            lines.push(format!("    - {}", warning.as_str().unwrap_or("")));
        }
    }
    let next_steps = summary["nextSteps"].as_array().cloned().unwrap_or_default();
    if !next_steps.is_empty() {
        lines.push("  下一步：".to_string());
        for step in next_steps {
            lines.push(format!("    - {}", step.as_str().unwrap_or("")));
        }
    }
    lines
}

fn recovery_failure_hint(error: &Value) -> Vec<String> {
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    let (classification, steps): (&str, Vec<&str>) = if message.contains("没有可恢复") {
        (
            "nothing-to-recover（扫描后没有可恢复的录制）",
            vec![
                "bridge video list：确认是否已有录制",
                "bridge video status：查看当前录制状态",
                "bridge video start：重新录制",
            ],
        )
    } else if code == "E_UNKNOWN_METHOD" || code == "E_UNSUPPORTED" {
        (
            "failed（恢复失败）",
            vec!["扩展版本过旧：更新扩展后重试（bridge doctor 查看扩展版本）"],
        )
    } else {
        (
            "failed（恢复失败）",
            vec![
                "bridge video list：确认录制是否存在",
                "bridge video recover：重试恢复",
            ],
        )
    };
    let mut lines = vec![
        format!("恢复摘要：{classification}"),
        "  下一步：".to_string(),
    ];
    for step in steps {
        lines.push(format!("    - {step}"));
    }
    lines
}

fn rpc_failure(args: &Args, body: &Value) -> Result<i32, ArgError> {
    if args.json {
        output::emit_daemon_failure("video", body);
    } else {
        output::print_daemon_failure(body);
    }
    Ok(1)
}

/// `video recover`（非 `--dry-run`）：调用 `video.recover`，成功时输出/追加恢复摘要。
pub fn run(args: &Args) -> Result<i32, ArgError> {
    let timeout = args.timeout_ms()?.max(30_000);
    let params = Value::Object(session_params(args));
    let body = match crate::rpc::call("video.recover", &params, timeout) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("video", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if !args.json {
            let error = body.get("error").cloned().unwrap_or_else(|| json!({}));
            for line in recovery_failure_hint(&error) {
                println!("{line}");
            }
        }
        return rpc_failure(args, &body);
    }
    let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
    let result = if result.is_object() {
        result
    } else {
        json!({})
    };
    let summary = summarize_video_recovery(&result);
    let mut merged = result.as_object().cloned().unwrap_or_else(Map::new);
    merged.insert("summary".to_string(), summary.clone());
    let merged_value = Value::Object(merged);
    if args.json {
        let body = json!({ "ok": true, "result": merged_value });
        output::emit_subcommand_success("video", "recover", &body);
    } else if !args.quiet {
        let recording_id = summary["recordingId"].as_str().unwrap_or("");
        let bytes = summary["bytes"].as_u64().unwrap_or(0);
        println!("已恢复录制：{}（{}）", recording_id, format_bytes(bytes));
        for line in format_video_recovery_lines(&result) {
            println!("{line}");
        }
    }
    Ok(0)
}
