//! `bridge daemon lease report|conflicts|arbitrate|schema`。
//!
//! 默认只读：`report` / `conflicts` 永远 dry-run；`arbitrate` 默认 dry-run，
//! `--apply` 必须同时给 `--yes`（否则参数层退出码 2，不触达 daemon）。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::batch_cli::{schema_describe, schema_listing};
use super::tables::{render, Col};

const USAGE: &str = "用法：bridge daemon lease report|conflicts|arbitrate [--strategy fifo|lru|priority|holder] [--limit N] [--tab <tabId>] [--apply --yes] [--policy <strategy>] [--include-clean] [--json] [--strict] | schema [<schemaId>]";
const STRATEGIES: [&str; 4] = ["fifo", "lru", "priority", "holder"];

fn num(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

fn s(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn positive_int(args: &Args, name: &str, min: i64, max: i64) -> Result<Option<i64>, ArgError> {
    let Some(raw) = args.flags.text(name) else {
        return Ok(None);
    };
    let text = raw.trim();
    if text.is_empty() || !text.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(ArgError::new(format!("--{name} 需要整数，收到 \"{text}\"")));
    }
    let value = text.parse::<i64>().unwrap_or(i64::MAX);
    if value < min || value > max {
        return Err(ArgError::new(format!("--{name} 需要在 {min}..{max} 之间")));
    }
    Ok(Some(value))
}

fn lease_params(args: &Args) -> Result<serde_json::Map<String, Value>, ArgError> {
    let mut params = serde_json::Map::new();
    if let Some(raw) = args
        .flags
        .text("strategy")
        .or_else(|| args.flags.text("policy"))
    {
        let value = raw.trim().to_ascii_lowercase();
        if !STRATEGIES.contains(&value.as_str()) {
            return Err(ArgError::new(format!(
                "--strategy 需要 {}",
                STRATEGIES.join("|")
            )));
        }
        params.insert("strategy".to_string(), json!(value));
    }
    if let Some(limit) = positive_int(args, "limit", 1, 200)? {
        params.insert("limit".to_string(), json!(limit));
    }
    if let Some(raw) = args.flags.text("tab") {
        let text = raw.trim();
        if text.is_empty() || !text.chars().all(|ch| ch.is_ascii_digit()) {
            return Err(ArgError::new("--tab 需要 >= 0 的整数"));
        }
        let tab: u64 = text
            .parse()
            .map_err(|_| ArgError::new("--tab 需要 >= 0 的整数"))?;
        params.insert("tabId".to_string(), json!(tab));
    }
    if args.flags.enabled("include-clean") {
        params.insert("includeClean".to_string(), Value::Bool(true));
    }
    Ok(params)
}

fn fail_envelope(args: &Args, body: &Value) -> i32 {
    if args.json {
        output::emit_daemon_failure("daemon", body);
    } else {
        output::print_daemon_failure(body);
    }
    1
}

fn rpc_or_exit(args: &Args, method: &str, params: &Value, timeout: u64) -> Result<Value, i32> {
    match crate::rpc::call(method, params, timeout) {
        Ok(body) => {
            if body.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(body)
            } else {
                Err(fail_envelope(args, &body))
            }
        }
        Err(error) => {
            if args.json {
                output::emit_client_failure("daemon", &error);
            } else {
                output::print_text_error(error.code(), &error.to_string());
            }
            Err(1)
        }
    }
}

fn render_arbitration_plan(
    plan: &Value,
    verdict_limit: usize,
    applied: Option<&Value>,
    residual: Option<&Value>,
) -> String {
    if !plan.is_object() {
        return "（空裁决计划）".to_string();
    }
    let summary = plan.get("summary").cloned().unwrap_or_else(|| json!({}));
    let policy = plan.get("policy").cloned().unwrap_or_else(|| json!({}));
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "租约裁决：{} 个 tab（高 {}，警告 {}，信息 {}）{}",
        num(summary.get("verdicts")) as i64,
        num(summary.get("highSeverity")) as i64,
        num(summary.get("warnSeverity")) as i64,
        num(summary.get("infoSeverity")) as i64,
        if plan.get("truncated").and_then(Value::as_bool) == Some(true) {
            "（结果已截断）"
        } else {
            ""
        }
    ));
    let by_action = summary
        .get("byAction")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(key, value)| format!("{key}={}", num(Some(value)) as i64))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    lines.push(super::tables::key_values(&[
        (
            "策略",
            format!(
                "strategy={}，preempt={}，force={}",
                policy
                    .get("strategy")
                    .and_then(Value::as_str)
                    .unwrap_or("?"),
                policy.get("preempt").and_then(Value::as_bool) == Some(true),
                policy.get("allowForce").and_then(Value::as_bool) == Some(true)
            ),
        ),
        (
            "冲突",
            format!(
                "总数 {}（租约 {}，会话 {}）",
                num(summary.get("conflicts")) as i64,
                num(summary.get("leases")) as i64,
                num(summary.get("sessions")) as i64
            ),
        ),
        (
            "可执行",
            format!(
                "{}，仅报告 {}，延后 {}，步骤 {}",
                num(summary.get("actionable")) as i64,
                num(summary.get("reportOnly")) as i64,
                num(summary.get("deferred")) as i64,
                num(summary.get("steps")) as i64
            ),
        ),
        (
            "动作分布",
            if by_action.is_empty() {
                "无".to_string()
            } else {
                by_action
            },
        ),
    ]));
    let verdicts = plan
        .get("verdicts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    lines.push(String::new());
    lines.push("裁决：".to_string());
    if verdicts.is_empty() {
        lines.push("（没有需要裁决的 tab）".to_string());
    } else {
        let rows: Vec<Vec<String>> = verdicts
            .iter()
            .map(|verdict| {
                let winner = verdict
                    .get("winner")
                    .and_then(|value| value.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("—")
                    .to_string();
                let losers = verdict
                    .get("losers")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| {
                                format!(
                                    "{}:{}",
                                    s(item.get("sessionId")),
                                    s(item.get("disposition"))
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default();
                let conflicts = verdict
                    .get("conflictCodes")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default();
                let confidence = verdict
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .map(|value| format!("{value:.2}"))
                    .unwrap_or_else(|| "—".to_string());
                vec![
                    s(verdict.get("tabId")),
                    s(verdict.get("severity")),
                    s(verdict.get("action")),
                    conflicts,
                    winner,
                    losers,
                    if verdict.get("reportOnly").and_then(Value::as_bool) == Some(true) {
                        "only".to_string()
                    } else {
                        String::new()
                    },
                    confidence,
                    verdict
                        .get("steps")
                        .and_then(Value::as_array)
                        .map(|items| items.len().to_string())
                        .unwrap_or_else(|| "0".to_string()),
                ]
            })
            .collect();
        lines.push(render(
            &rows,
            &[
                Col::right("tab"),
                Col::left("severity", 6),
                Col::left("action", 12),
                Col::left("冲突", 40),
                Col::left("winner", 14),
                Col::left("losers", 24),
                Col::left("report", 6),
                Col::right("conf"),
                Col::right("steps"),
            ],
            "（没有需要裁决的 tab）",
            verdict_limit,
        ));
    }
    let steps = plan
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !steps.is_empty() {
        lines.push(String::new());
        lines.push("步骤：".to_string());
        let rows: Vec<Vec<String>> = steps
            .iter()
            .map(|step| {
                vec![
                    s(step.get("index")),
                    s(step.get("tabId")),
                    s(step.get("op")),
                    s(step.get("reason")),
                    serde_json::to_string(step.get("args").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".to_string()),
                ]
            })
            .collect();
        lines.push(render(
            &rows,
            &[
                Col::right("#"),
                Col::right("tab"),
                Col::left("op", 14),
                Col::left("reason", 26),
                Col::left("args", 52),
            ],
            "（没有可执行步骤）",
            20,
        ));
    }
    let report_only: Vec<&Value> = verdicts
        .iter()
        .filter(|verdict| verdict.get("reportOnly").and_then(Value::as_bool) == Some(true))
        .take(10)
        .collect();
    if !report_only.is_empty() {
        lines.push(String::new());
        lines.push("仅报告（需人工确认，不会自动改结构）：".to_string());
        for verdict in report_only {
            let reason = verdict
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    verdict
                        .get("conflictCodes")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default()
                });
            lines.push(format!("  tab {}  {reason}", s(verdict.get("tabId"))));
        }
    }
    if let Some(applied) = applied.filter(|value| value.is_object()) {
        let applied_summary = applied.get("summary").cloned().unwrap_or_else(|| json!({}));
        lines.push(String::new());
        lines.push(format!(
            "执行结果：{} 步成功，{} 步失败，{} 步跳过{}",
            num(applied_summary.get("ok")) as i64,
            num(applied_summary.get("failed")) as i64,
            num(applied_summary.get("skipped")) as i64,
            applied_summary
                .get("unsupported")
                .and_then(Value::as_u64)
                .map(|value| format!("（不支持 {value}）"))
                .unwrap_or_default()
        ));
        for item in applied
            .get("failed")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .take(10)
        {
            lines.push(format!(
                "  [失败] {} tab={}  {} {}",
                s(item.get("op")),
                s(item.get("tabId")),
                s(item.get("code")),
                s(item.get("message"))
            ));
        }
        for item in applied
            .get("applied")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .take(10)
        {
            let reason = item
                .get("reason")
                .and_then(Value::as_str)
                .map(|value| format!("  {value}"))
                .unwrap_or_default();
            lines.push(format!(
                "  [ok]   {} tab={}{}",
                s(item.get("op")),
                s(item.get("tabId")),
                reason
            ));
        }
    }
    if let Some(residual) = residual.filter(|value| value.is_object()) {
        lines.push(String::new());
        lines.push(format!(
            "应用后残留：冲突 {}（已解决 {}）",
            num(residual.get("residualConflicts")) as i64,
            num(residual.get("resolved")) as i64
        ));
    }
    lines.join("\n")
}

fn strict_check(args: &Args, schema_id: &str, value: &Value) -> Option<i32> {
    let required: &[&str] = match schema_id {
        "bb.lease-arbitration/1" => &["kind", "verdicts", "steps", "summary"],
        _ => &[],
    };
    let problems: Vec<String> = required
        .iter()
        .filter(|key| value.get(**key).is_none())
        .map(|key| format!("缺少必填字段 {key}"))
        .collect();
    if problems.is_empty() {
        return None;
    }
    let body = json!({
        "ok": false,
        "error": {
            "code": "E_INTERNAL",
            "message": format!("daemon 返回的裁决结果不符合 {schema_id}"),
            "problems": problems,
        }
    });
    if args.json {
        output::emit_daemon_failure("daemon", &body);
    } else {
        eprintln!("schema 校验失败（{schema_id}）：");
        for problem in &problems {
            eprintln!("  - {problem}");
        }
    }
    Some(1)
}

fn emit(args: &Args, body: &Value) {
    if args.json {
        output::emit_page_success("daemon", body);
    }
}

fn print(args: &Args, text: String) {
    if !args.quiet {
        println!("{text}");
    }
}

/// 入口：`bridge daemon lease ...`。
pub fn run(args: &Args) -> Result<i32, ArgError> {
    let action = args
        .command_args()
        .get(1)
        .map(String::as_str)
        .unwrap_or("report");
    match action {
        "report" | "conflicts" => {
            let params = lease_params(args)?;
            let timeout = args.timeout_ms()?.max(10_000);
            let body = match rpc_or_exit(
                args,
                "lease.report",
                &Value::Object(params.clone()),
                timeout,
            ) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            let mut result = body.get("result").cloned().unwrap_or_else(|| json!({}));
            if action == "conflicts" {
                let verdicts: Vec<Value> = result
                    .get("verdicts")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|verdict| {
                        verdict
                            .get("conflictCodes")
                            .and_then(Value::as_array)
                            .is_some_and(|codes| !codes.is_empty())
                    })
                    .collect();
                let mut summary = result.get("summary").cloned().unwrap_or_else(|| json!({}));
                summary["verdicts"] = json!(verdicts.len());
                summary["filtered"] = Value::Bool(true);
                result["verdicts"] = json!(verdicts);
                result["summary"] = summary;
            }
            if args.flags.enabled("strict") {
                if let Some(code) = strict_check(args, "bb.lease-arbitration/1", &result) {
                    return Ok(code);
                }
            }
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
            if args.json {
                let mut out = body.clone();
                out["result"] = result.clone();
                emit(args, &out);
            } else {
                print(args, render_arbitration_plan(&result, limit, None, None));
                if num(result.pointer("/summary/reportOnly")) > 0.0 {
                    print(args, "\n提示：report-only 冲突不会被自动修复；核对后可用 bridge daemon lease arbitrate --apply --yes 执行安全步骤。".to_string());
                }
            }
            Ok(0)
        }
        "arbitrate" => {
            let apply = args.flags.enabled("apply");
            if apply && !args.flags.enabled("yes") {
                return Err(ArgError::new(format!(
                    "{USAGE}（--apply 需要同时给 --yes 确认）"
                )));
            }
            let mut params = lease_params(args)?;
            params.insert("apply".to_string(), Value::Bool(apply));
            if !apply {
                params.insert("dryRun".to_string(), Value::Bool(true));
            }
            let timeout = args.timeout_ms()?.max(15_000);
            let body = match rpc_or_exit(
                args,
                "lease.arbitrate",
                &Value::Object(params.clone()),
                timeout,
            ) {
                Ok(body) => body,
                Err(code) => return Ok(code),
            };
            let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
            if args.flags.enabled("strict") {
                if let Some(code) = strict_check(args, "bb.lease-arbitration/1", &result) {
                    return Ok(code);
                }
            }
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
            if args.json {
                emit(args, &body);
            } else {
                let applied = result.get("applied").filter(|value| value.is_object());
                let residual = result.get("residual").filter(|value| value.is_object());
                print(
                    args,
                    render_arbitration_plan(&result, limit, applied, residual),
                );
                if !apply {
                    print(
                        args,
                        "\n（dry-run：没有执行任何步骤；确认后加 --apply --yes）".to_string(),
                    );
                }
            }
            let failed = if apply {
                result
                    .pointer("/applied/summary/failed")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            } else {
                0
            };
            Ok(if failed > 0 { 1 } else { 0 })
        }
        "schema" => {
            let schema_id = args.command_args().get(2).cloned().unwrap_or_default();
            if !schema_id.is_empty() {
                let Some(described) = schema_describe(&schema_id) else {
                    let ids = schema_listing()
                        .get("schemas")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.get("id").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    return Err(ArgError::new(format!(
                        "未知 schema id：{schema_id}（可用：{ids}）"
                    )));
                };
                let body = json!({"ok": true, "result": described});
                if args.json {
                    output::emit_page_success("daemon", &body);
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&described)
                            .unwrap_or_else(|_| "null".to_string())
                    );
                }
                return Ok(0);
            }
            let listing = schema_listing();
            let body = json!({"ok": true, "result": listing});
            if args.json {
                output::emit_page_success("daemon", &body);
            } else {
                println!("登记的 JSON schema（cli/lib/json-schema.mjs）：");
                for row in listing
                    .get("table")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    println!("  {:<26}  {}", s(row.get("id")), s(row.get("title")));
                    if let Some(required) = row.get("required").and_then(Value::as_str) {
                        if !required.is_empty() {
                            println!("    required: {required}");
                        }
                    }
                }
            }
            Ok(0)
        }
        other => Err(ArgError::new(format!(
            "未知 lease 子命令：{other}\n{USAGE}"
        ))),
    }
}
