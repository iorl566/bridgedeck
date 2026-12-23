//! `longshot recover`：RPC 代理 + PNG 落盘 + 恢复摘要（文本 / `--json` 的 `result.summary`）。
//!
//! 与 Node CLI 的行为一致：
//! - `--out` 在发 RPC 之前做本地预校验（坏路径不触达 daemon）；
//! - `longshot.recover` 返回 `dataUrl`，本地解码写成 PNG（`--json` 不输出 base64）；
//! - 文本先打 `已恢复长截图：…`，再打分类/分片校验/警告/下一步；
//! - `--json` 只输出 path/width/height/tiles/complete/bytes（+ 可选 recovered/sealed/gaps/manifest）
//!   与新增的 `summary`；原 `dataUrl` 不再透出；
//! - `--dry-run` 只列 `longshot.recover` + 本机写 PNG 两步，不触达 daemon。

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::video_local::{
    assert_usable_out, build_plan, decode_base64, dry_run_notes, emit_bridge_failure, format_bytes,
    js_num, local_step, node_io_error, render_plan, require_pos, required_flag, resolve_path,
    rpc_step, session_params, unexpected,
};

const USAGE: &str =
    "bridge longshot recover <longshotId> --out <file> [--session <id>] [--dry-run]";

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

fn strings_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| !item.is_null() && item.as_str() != Some(""))
            .map(|item| match item {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|value| value != 0.0).unwrap_or(false),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn value_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(js_num)
            .unwrap_or_else(|| "NaN".to_string()),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Array(_)) => "[object Array]".to_string(),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

fn number_or_null(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Number(number)) => number
            .as_f64()
            .map(|value| {
                if value.fract() == 0.0 {
                    json!(value as i64)
                } else {
                    json!(value)
                }
            })
            .unwrap_or(Value::Null),
        Some(Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .ok()
            .map(|value| {
                if value.fract() == 0.0 {
                    json!(value as i64)
                } else {
                    json!(value)
                }
            })
            .unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

struct Classification {
    code: &'static str,
    label: &'static str,
    severity: &'static str,
    detail: String,
}

fn classify_longshot_recovery(result: &Value) -> Classification {
    let recovery = object_at(Some(result), "recovery");
    let missing = strings_of(recovery.and_then(|value| value.get("missing")));
    let refetch = recovery
        .and_then(|value| value.get("refetch"))
        .and_then(Value::as_array)
        .map(|items| items.len())
        .unwrap_or(0);
    let checked = count_at(recovery, "checked");
    let hash_verified = recovery
        .and_then(|value| value.get("hashVerified"))
        .and_then(Value::as_bool);
    let gaps = strings_of(result.get("gaps"));
    let complete = result.get("complete").and_then(Value::as_bool) == Some(true);
    let sealed = result.get("sealed").and_then(Value::as_bool) == Some(true);
    let has_image = result
        .get("dataUrl")
        .and_then(Value::as_str)
        .map(|text| !text.is_empty())
        .unwrap_or(false);

    if !has_image {
        return Classification {
            code: "no-image",
            label: "恢复结果没有图像数据",
            severity: "error",
            detail: "dataUrl 为空（可能全部 tile 丢失）".to_string(),
        };
    }
    if sealed
        || recovery
            .and_then(|value| value.get("action"))
            .and_then(Value::as_str)
            == Some("already-sealed")
    {
        return Classification {
            code: "sealed",
            label: "已封存（无需重建）",
            severity: "notice",
            detail: "action=already-sealed".to_string(),
        };
    }
    if recovery.is_none() {
        if !gaps.is_empty() {
            return Classification {
                code: "gaps",
                label: "重建完成但有 gaps（渲染空洞）",
                severity: "warn",
                detail: format!("gaps={}", gaps.len()),
            };
        }
        return if complete {
            Classification {
                code: "complete-legacy",
                label: "已完整重建（旧版结果，无 hash 校验）",
                severity: "notice",
                detail: "旧版结果无 recovery 明细".to_string(),
            }
        } else {
            Classification {
                code: "partial",
                label: "部分重建（缺片/需 refetch）",
                severity: "warn",
                detail: "complete=false".to_string(),
            }
        };
    }
    if hash_verified == Some(false) || refetch > 0 {
        let mut detail = format!("refetch={refetch}");
        if !missing.is_empty() {
            detail.push_str(&format!("，missing={}", missing.len()));
        }
        return Classification {
            code: "hash-mismatch",
            label: "分片与 manifest 不一致（需要补片）",
            severity: "warn",
            detail,
        };
    }
    if !complete || !missing.is_empty() {
        let mut detail = format!("complete={complete}");
        if !missing.is_empty() {
            detail.push_str(&format!("，missing={}", missing.len()));
        }
        return Classification {
            code: "partial",
            label: "部分重建（缺片/需 refetch）",
            severity: "warn",
            detail,
        };
    }
    if !gaps.is_empty() {
        return Classification {
            code: "gaps",
            label: "重建完成但有 gaps（渲染空洞）",
            severity: "warn",
            detail: format!("gaps={}", gaps.len()),
        };
    }
    if checked == 0 || hash_verified.is_none() {
        return Classification {
            code: "complete-legacy",
            label: "已完整重建（旧版结果，无 hash 校验）",
            severity: "notice",
            detail: if checked > 0 {
                "hashVerified 未给出".to_string()
            } else {
                "未执行 hash 校验".to_string()
            },
        };
    }
    Classification {
        code: "complete",
        label: "已完整重建（分片 hash 校验通过）",
        severity: "ok",
        detail: format!("checked={checked}，hashVerified=true"),
    }
}

fn longshot_recovery_warnings(result: &Value, classification: &Classification) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    let recovery = object_at(Some(result), "recovery");
    if classification.severity == "error" {
        warnings.push(format!(
            "{}：{}",
            classification.label, classification.detail
        ));
    }
    if let Some(recovery) = recovery {
        let missing = strings_of(recovery.get("missing"));
        if !missing.is_empty() {
            let shown: Vec<&str> = missing.iter().take(8).map(String::as_str).collect();
            warnings.push(format!(
                "缺 {} 个分片：index {}{}",
                missing.len(),
                shown.join(", "),
                if missing.len() > 8 { " …" } else { "" }
            ));
        }
        let duplicates = strings_of(recovery.get("duplicates"));
        if !duplicates.is_empty() {
            warnings.push(format!(
                "重复分片 {} 个（已按 index 归一）",
                duplicates.len()
            ));
        }
        let invalid = strings_of(recovery.get("invalid"));
        if !invalid.is_empty() {
            warnings.push(format!("无效分片 {} 个（尺寸/hash 不合格）", invalid.len()));
        }
        let refetch = recovery
            .get("refetch")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !refetch.is_empty() {
            let mut reasons: Vec<String> = Vec::new();
            for item in &refetch {
                let reason = item
                    .get("reason")
                    .filter(|value| !value.is_null())
                    .map(|value| match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "unknown".to_string());
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
            let shown: Vec<&str> = reasons.iter().take(4).map(String::as_str).collect();
            warnings.push(format!(
                "需 refetch {} 片（{}）",
                refetch.len(),
                shown.join("/")
            ));
        }
        match recovery.get("hashVerified").and_then(Value::as_bool) {
            Some(false) => warnings.push("hash 校验未通过：恢复图与 manifest 不一致".to_string()),
            None => warnings.push("未执行 hash 校验（manifest 可能缺失）".to_string()),
            Some(true) => {}
        }
    }
    if result.get("complete").and_then(Value::as_bool) != Some(true) {
        warnings.push("complete=false：长截图可能缺少底部内容".to_string());
    }
    let gaps = strings_of(result.get("gaps"));
    if !gaps.is_empty() {
        warnings.push(format!("存在 gaps：{} 处空洞", gaps.len()));
    }
    let mut unique = Vec::new();
    for warning in warnings {
        if !unique.contains(&warning) {
            unique.push(warning);
        }
    }
    unique
}

fn longshot_recovery_next_steps(result: &Value, classification: &Classification) -> Vec<String> {
    let id = string_at(Some(result), "longshotId")
        .or_else(|| string_at(Some(result), "captureId"))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "<longshotId>".to_string());
    if classification.code == "failed" {
        return vec![
            format!("bridge longshot recover {id} --out <file.png>：重试恢复"),
            "bridge screenshot --mode auto：重新截取整页".to_string(),
        ];
    }
    if classification.code == "no-image" {
        return vec![
            format!("bridge longshot recover {id} --out <file.png>：重试（可能分片已清理）"),
            "bridge screenshot --mode auto：重新截取整页".to_string(),
        ];
    }
    let mut steps = vec![format!(
        "bridge longshot recover {id} --out <file.png>：重新导出（--json 查看 summary.verification）"
    )];
    if classification.severity == "warn" {
        steps.push("补齐缺失分片后重跑恢复（missing/refetch 见 --json）".to_string());
        steps.push("bridge screenshot --mode auto：重新截取整页作为兜底".to_string());
    } else if classification.code == "sealed" {
        steps.push(format!(
            "bridge longshot recover {id} --out <file.png>：直接从封存分片导出"
        ));
    }
    steps.into_iter().take(3).collect()
}

fn summarize_longshot_recovery(result: &Value) -> Value {
    let classification = classify_longshot_recovery(result);
    let recovery = object_at(Some(result), "recovery");
    let manifest = object_at(Some(result), "manifest");
    let verification = recovery.map(|recovery| {
        let refetch = recovery
            .get("refetch")
            .and_then(Value::as_array)
            .map(|items| items.len())
            .unwrap_or(0);
        let hash_verified = match recovery.get("hashVerified").and_then(Value::as_bool) {
            Some(true) => json!(true),
            Some(false) => json!(false),
            None => Value::Null,
        };
        json!({
            "action": recovery.get("action").filter(|value| !value.is_null()).map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            }),
            "checked": count_at(Some(recovery), "checked"),
            "hashVerified": hash_verified,
            "present": strings_of(recovery.get("present")).len(),
            "missing": strings_of(recovery.get("missing")),
            "duplicates": strings_of(recovery.get("duplicates")),
            "invalid": strings_of(recovery.get("invalid")),
            "refetch": refetch,
            "nextIndex": number_or_null(recovery.get("nextIndex")),
        })
    });
    let manifest_summary = manifest.map(|manifest| {
        json!({
            "segments": count_at(Some(manifest), "segments"),
            "bytes": count_at(Some(manifest), "bytes"),
            "dpr": number_or_null(manifest.get("dpr")),
        })
    });
    let warnings = longshot_recovery_warnings(result, &classification);
    let next_steps = longshot_recovery_next_steps(result, &classification);
    let capture_id = string_at(Some(result), "longshotId")
        .or_else(|| string_at(Some(result), "captureId"))
        .unwrap_or_default();
    json!({
        "kind": "longshot-recovery",
        "captureId": capture_id,
        "width": count_at(Some(result), "width"),
        "height": count_at(Some(result), "height"),
        "tiles": count_at(Some(result), "tiles"),
        "bytes": count_at(Some(result), "bytes"),
        "complete": result.get("complete").and_then(Value::as_bool) == Some(true),
        "recovered": result.get("recovered").and_then(Value::as_bool) == Some(true),
        "sealed": result.get("sealed").and_then(Value::as_bool) == Some(true),
        "gaps": strings_of(result.get("gaps")),
        "verification": verification,
        "manifest": manifest_summary,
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

fn format_longshot_recovery_lines(result: &Value) -> Vec<String> {
    let summary = summarize_longshot_recovery(result);
    let classification = &summary["classification"];
    let mut lines = vec![format!(
        "恢复摘要：{}（{}）",
        classification["code"].as_str().unwrap_or(""),
        classification["label"].as_str().unwrap_or("")
    )];
    let mut facts = Vec::new();
    let capture_id = summary["captureId"].as_str().unwrap_or("");
    if !capture_id.is_empty() {
        facts.push(format!("长截图 {capture_id}"));
    }
    let width = summary["width"].as_u64().unwrap_or(0);
    let height = summary["height"].as_u64().unwrap_or(0);
    if width > 0 && height > 0 {
        facts.push(format!("{width}x{height}"));
    }
    let tiles = summary["tiles"].as_u64().unwrap_or(0);
    if tiles > 0 {
        facts.push(format!("{tiles} tiles"));
    }
    let bytes = summary["bytes"].as_u64().unwrap_or(0);
    if bytes > 0 {
        facts.push(format_bytes(bytes));
    }
    if !facts.is_empty() {
        lines.push(format!("  {}", facts.join(" · ")));
    }
    if let Some(verification) = summary["verification"].as_object() {
        let action = verification
            .get("action")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("-");
        let hash = match verification.get("hashVerified").and_then(Value::as_bool) {
            Some(true) => "ok",
            Some(false) => "mismatch",
            None => "未校验",
        };
        let missing = verification
            .get("missing")
            .and_then(Value::as_array)
            .map(|items| items.len())
            .unwrap_or(0);
        let refetch = verification
            .get("refetch")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut line = format!(
            "  分片校验：action={action} checked={} hash={hash} missing={missing} refetch={refetch}",
            verification.get("checked").and_then(Value::as_u64).unwrap_or(0)
        );
        if let Some(next_index) = verification.get("nextIndex").and_then(Value::as_u64) {
            line.push_str(&format!(" nextIndex={next_index}"));
        }
        lines.push(line);
    }
    if let Some(manifest) = summary["manifest"].as_object() {
        lines.push(format!(
            "  manifest：{} 段 / {}",
            manifest
                .get("segments")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            format_bytes(manifest.get("bytes").and_then(Value::as_u64).unwrap_or(0))
        ));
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

/// 解码 `data:image/<type>;base64,<payload>`（与 Node `writeDataUrl` 的正则口径一致）。
fn decode_image_data_url(data_url: &str) -> Option<Vec<u8>> {
    let Some(prefix) = data_url.get(..11) else {
        return None;
    };
    if !prefix.eq_ignore_ascii_case("data:image/") {
        return None;
    }
    let (meta, payload) = data_url.split_once(',')?;
    let lower = meta.to_ascii_lowercase();
    if !lower.ends_with(";base64") {
        return None;
    }
    let Some(mime) = meta.get("data:image/".len()..meta.len() - ";base64".len()) else {
        return None;
    };
    if mime.is_empty()
        || !mime.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '+' | '-')
        })
    {
        return None;
    }
    Some(decode_base64(payload))
}

fn write_png(target: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(target, bytes).map_err(|error| node_io_error("open", target, &error))
}

fn rpc_failure(args: &Args, body: &Value) -> Result<i32, ArgError> {
    if args.json {
        output::emit_daemon_failure("longshot", body);
    } else {
        output::print_daemon_failure(body);
    }
    Ok(1)
}

/// `longshot recover`（非 `--dry-run`）。参数错误在这里带 `subcommand` 输出。
pub fn run(args: &Args) -> Result<i32, ArgError> {
    match run_inner(args) {
        Ok(code) => Ok(code),
        Err(error) => {
            super::video_local::emit_arg_failure("longshot", args, "recover", &error);
            Ok(2)
        }
    }
}

fn run_inner(args: &Args) -> Result<i32, ArgError> {
    let id = require_pos(args, 1, "<longshotId>")?;
    let out_raw = required_flag(args, "out", "longshot recover 需要 --out <file>")?;
    let target = assert_usable_out(&out_raw, "--out")?;
    let mut params = session_params(args);
    params.insert("longshotId".to_string(), json!(id));
    let body = match crate::rpc::call(
        "longshot.recover",
        &Value::Object(params),
        args.timeout_ms()?,
    ) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("longshot", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        return rpc_failure(args, &body);
    }
    let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
    let result = if result.is_object() {
        result
    } else {
        json!({})
    };
    let summary = summarize_longshot_recovery(&result);
    let data_url = result.get("dataUrl").and_then(Value::as_str).unwrap_or("");
    let Some(png) = decode_image_data_url(data_url) else {
        return Ok(emit_bridge_failure(
            "longshot",
            args,
            "recover",
            "E_INTERNAL",
            "扩展返回的截图数据不是 base64 dataUrl",
            USAGE,
        ));
    };
    if let Err(message) = write_png(&target, &png) {
        return unexpected(&message);
    }
    let target_text = target.display().to_string();

    if args.json {
        let mut out = Map::new();
        out.insert("path".to_string(), json!(target_text));
        for key in ["width", "height", "tiles", "complete"] {
            if let Some(value) = result.get(key) {
                out.insert(key.to_string(), value.clone());
            }
        }
        out.insert("bytes".to_string(), json!(png.len()));
        for key in ["recovered", "sealed"] {
            if result.get(key).is_some() {
                if let Some(value) = result.get(key) {
                    out.insert(key.to_string(), value.clone());
                }
            }
        }
        if let Some(gaps) = result.get("gaps") {
            if gaps
                .as_array()
                .map(|items| !items.is_empty())
                .unwrap_or(false)
            {
                out.insert("gaps".to_string(), gaps.clone());
            }
        }
        if truthy(result.get("manifest")) {
            if let Some(manifest) = result.get("manifest") {
                out.insert("manifest".to_string(), manifest.clone());
            }
        }
        out.insert("summary".to_string(), summary);
        let body = json!({ "ok": true, "result": Value::Object(out) });
        output::emit_subcommand_success("longshot", "recover", &body);
        return Ok(0);
    }

    if !args.quiet {
        println!(
            "已恢复长截图：{}（{}x{}，{} tiles）",
            target_text,
            value_text(result.get("width")),
            value_text(result.get("height")),
            value_text(result.get("tiles"))
        );
        for line in format_longshot_recovery_lines(&result) {
            println!("{line}");
        }
    }
    Ok(0)
}

/// `longshot recover --dry-run`。
pub fn run_dry(args: &Args) -> Result<i32, ArgError> {
    let id = args.command_args().get(1).cloned().unwrap_or_default();
    let out_raw = args.flags.text("out").unwrap_or("");
    let out_abs = if out_raw.is_empty() {
        String::new()
    } else {
        resolve_path(&std::env::current_dir().unwrap_or_default(), out_raw)
            .display()
            .to_string()
    };
    let mut params = session_params(args);
    params.insert("longshotId".to_string(), json!(id));
    let mut steps = vec![rpc_step(
        "longshot.recover",
        Value::Object(params),
        "取回长截图分片并校验 hash",
        json!({"kind": "longshot", "id": id}),
        "read_only",
    )];
    if let Some(step) = local_step(
        "write",
        "把重建的 PNG 落盘",
        vec![out_abs.clone()],
        json!({"kind": "file", "file": out_abs}),
        "local_write",
    ) {
        steps.push(step);
    }
    let mut notes = vec![
        "缺片/截断会在 JSON 的 summary.verification 里给出；dry-run 不发 RPC，无法知道分片是否齐全。"
            .to_string(),
    ];
    notes.extend(dry_run_notes(args));
    let plan = build_plan(
        "longshot",
        "recover",
        steps,
        None,
        Vec::new(),
        Vec::new(),
        notes,
    );
    if args.json {
        let mut envelope = Map::new();
        envelope.insert("ok".to_string(), json!(true));
        envelope.insert("dryRun".to_string(), json!(true));
        envelope.insert("result".to_string(), plan);
        envelope.insert("schema".to_string(), json!("bb.cli/1"));
        envelope.insert("command".to_string(), json!("longshot"));
        envelope.insert("subcommand".to_string(), json!("recover"));
        println!("{}", Value::Object(envelope));
    } else if !args.quiet {
        print!("{}", render_plan("longshot", &plan));
    }
    Ok(0)
}
