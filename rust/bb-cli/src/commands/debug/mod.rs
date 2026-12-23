//! `debug` command group: capture lifecycle, local request/console/performance
//! shaping, diagnostics, journal/evidence/archive/HAR handling and dry-run plans.
//!
//! Node reference: `cli/commands/debug.mjs` plus the debug libraries under
//! `lib/` and `cli/lib/`. Everything local is built with `bb_trace::JsValue` so
//! `--json` output follows JavaScript object ordering / number / string rules.

mod diagnostic;
mod dryrun;
mod har;
mod local;
mod util;

use bb_trace::cli as envelope;
use bb_trace::js::{format_number, js_number, js_string, to_compact, to_pretty, JsValue};

use crate::args::{ArgError, Args};
use crate::commands::common;

use util::{
    array_of, assert_usable_out, call_rpc, count, format_bytes, format_bytes_short, is_object,
    js_entries, map_object, now_ms, object, parse_time, resolve_path, s, session_params, text_or,
    truncate_text, truthy, with_session, write_file_atomic,
};

/// Subcommand list used by the missing/unknown subcommand errors.
pub const DEBUG_USAGE: &str = "bridge debug 需要子命令：start|stop|status|requests|request|console|pages|performance|aggregate|duplicates|coverage|capabilities|pinned|pin|unpin|activity|operations|operation|journal|history|har|har-import|ws|export|archive|archives|query|evidence|analyze|rule_add|rule_list|rule_enable|rule_disable|rule_remove|rule_clear|rule_export|rule_import|fetch_probe|replay";

fn usage(sub: &str) -> &'static str {
    match sub {
        "start" => "bridge debug start [--name <名字>] [--bodies] [--session <id>] [--dry-run]",
        "stop" => "bridge debug stop [--session <id>] [--dry-run]",
        "status" => "bridge debug status [--session <id>] [--dry-run]",
        "requests" => "bridge debug requests [--filter <子串>] [--method GET] [--status 200] [--kind all|business|resource|extension] [--state all|pending|complete|failed] [--resource-type <t>] [--offset N] [--limit N] [--since N] [--fields a,b] [--full] [--out <file>] [--overwrite] [--session <id>] [--dry-run]",
        "request" => "bridge debug request <id> [--part all|headers|timing|request|response|metadata] [--pointer <jsonPointer>] [--max-chars N] [--offset N] [--session <id>] [--dry-run]",
        "console" => "bridge debug console [--session <id>] [--dry-run]",
        "pages" => "bridge debug pages [--session <id>] [--dry-run]",
        "performance" => "bridge debug performance [--insight] [--session <id>] [--dry-run]",
        "aggregate" => "bridge debug aggregate [--filter <子串>] [--slow-ms N] [--session <id>] [--dry-run]",
        "duplicates" => "bridge debug duplicates [--window-ms N] [--filter <子串>] [--session <id>] [--dry-run]",
        "coverage" => "bridge debug coverage [--session <id>] [--dry-run]",
        "capabilities" => "bridge debug capabilities [--session <id>] [--dry-run]",
        "pinned" => "bridge debug pinned [--session <id>] [--dry-run]",
        "pin" => "bridge debug pin <id> [--session <id>] [--dry-run]",
        "unpin" => "bridge debug unpin <id> [--session <id>] [--dry-run]",
        "activity" => "bridge debug activity [--limit N] [--session <id>] [--dry-run]",
        "operations" => "bridge debug operations [--limit N] [--since 1h] [--session <id>] [--dry-run]",
        "operation" => "bridge debug operation <id> [--with-requests] [--session <id>] [--dry-run]",
        "journal" => "bridge debug journal [--limit N] [--merged] [--session <id>] [--dry-run]",
        "history" => "bridge debug history [--session <id>] [--dry-run]",
        "har" => "bridge debug har --output <har.json> [--limit 100] [--session <id>] [--dry-run]",
        "har-import" => "bridge debug har-import <har.json> --output <archive.json> [--name <id>] [--dry-run]",
        "ws" => "bridge debug ws [--output <file>] [--limit N] [--session <id>] [--dry-run]",
        "export" => "bridge debug export --output <file> [--session <id>] [--dry-run]",
        "archive" => "bridge debug archive --output <file> [--name <id>] [--max-requests N] [--max-console N] [--max-bytes N] [--session <id>] [--dry-run]",
        "archives" => "bridge debug archives --dir <dir> [--prune] [--max N] [--session <id>] [--dry-run]",
        "query" => "bridge debug query --file <archive.json> | --dir <dir> [--filter <子串>] [--method GET] [--status 200] [--kind all|business|resource|extension] [--min-duration N] [--limit N] [--dry-run]",
        "evidence" => "bridge debug evidence [--file <archive.json>] [--output <file>] [--session <id>] [--dry-run]",
        "analyze" => "bridge debug analyze [--file <archive.json>] [--min-duration N] [--session <id>] [--dry-run]",
        "rule_add" => "bridge debug rule_add --rule '<json>' | --rule-file <file> [--session <id>] [--dry-run]",
        "rule_list" => "bridge debug rule_list [--session <id>] [--dry-run]",
        "rule_enable" => "bridge debug rule_enable <id> [--session <id>] [--dry-run]",
        "rule_disable" => "bridge debug rule_disable <id> [--session <id>] [--dry-run]",
        "rule_remove" => "bridge debug rule_remove <id> [--session <id>] [--dry-run]",
        "rule_clear" => "bridge debug rule_clear [--session <id>] [--dry-run]",
        "rule_export" => "bridge debug rule_export --output <file> [--session <id>] [--dry-run]",
        "rule_import" => "bridge debug rule_import --file <rules.json> [--session <id>] [--dry-run]",
        "fetch_probe" => "bridge debug fetch_probe [--ms 1500] [--session <id>] [--dry-run]",
        "replay" => "bridge debug replay <id> | --replay-file <har.json> [--method GET] [--url <substr>] [--session <id>] [--dry-run]",
        _ => "bridge debug <子命令>",
    }
}

// ---------------------------------------------------------------------------
// Output / failure helpers
// ---------------------------------------------------------------------------

/// `normalizePage`: `{returned,total,totalExact,hasMore,truncated,offset,cursor}`.
fn normalized_page(
    returned: Option<f64>,
    total: Option<f64>,
    limit: Option<f64>,
    offset: Option<f64>,
    has_more: Option<bool>,
    truncated: Option<bool>,
    cursor: Option<String>,
) -> Option<JsValue> {
    let mut has_more = has_more;
    if has_more.is_none() {
        if let (Some(returned), Some(limit)) = (returned, limit) {
            if limit > 0.0 {
                has_more = Some(returned >= limit);
            }
        }
        if has_more.is_none() {
            if let Some(truncated) = truncated {
                has_more = Some(truncated);
            } else if returned.is_some() {
                has_more = Some(false);
            }
        }
    }
    let mut pairs: Vec<(String, JsValue)> = Vec::new();
    let mut meaningful = false;
    if let Some(returned) = returned {
        pairs.push(("returned".to_string(), JsValue::Number(returned)));
        meaningful = true;
    }
    match (total, returned) {
        (Some(total), _) => {
            pairs.push(("total".to_string(), JsValue::Number(total)));
            pairs.push(("totalExact".to_string(), JsValue::Bool(true)));
            meaningful = true;
        }
        (None, Some(returned)) => {
            pairs.push(("total".to_string(), JsValue::Number(returned)));
            pairs.push(("totalExact".to_string(), JsValue::Bool(false)));
            meaningful = true;
        }
        (None, None) => {}
    }
    if let Some(has_more) = has_more {
        pairs.push(("hasMore".to_string(), JsValue::Bool(has_more)));
        meaningful = true;
    }
    if let Some(truncated) = truncated {
        pairs.push(("truncated".to_string(), JsValue::Bool(truncated)));
        meaningful = true;
    }
    if let Some(offset) = offset {
        pairs.push(("offset".to_string(), JsValue::Number(offset)));
        meaningful = true;
    }
    if let Some(cursor) = cursor {
        pairs.push(("cursor".to_string(), JsValue::String(cursor)));
        meaningful = true;
    }
    if meaningful {
        Some(map_object(pairs))
    } else {
        None
    }
}

fn bool_field(value: &JsValue, key: &str) -> Option<bool> {
    match value.get(key) {
        Some(JsValue::Bool(flag)) => Some(*flag),
        _ => None,
    }
}

/// `derivePage(command, subcommand, flags, result)` for debug.
fn derive_page(args: &Args, sub: &str, result: Option<&JsValue>) -> Option<JsValue> {
    let result = result.filter(|value| is_object(Some(value)))?;
    let limit = args
        .flags
        .text("limit")
        .map(|raw| js_number(&JsValue::String(raw.to_string())));
    match sub {
        "requests" => {
            let returned = result
                .get("entries")
                .and_then(JsValue::as_array)
                .map(|items| items.len() as f64);
            normalized_page(
                returned,
                None,
                limit,
                None,
                bool_field(result, "hasMore"),
                None,
                None,
            )
        }
        "console" => {
            let returned = result
                .get("entries")
                .and_then(JsValue::as_array)
                .map(|items| items.len() as f64);
            normalized_page(
                returned,
                None,
                limit,
                None,
                bool_field(result, "hasMore"),
                None,
                None,
            )
        }
        _ => {
            let has_more = bool_field(result, "hasMore");
            let truncated = bool_field(result, "truncated");
            if has_more.is_none() && truncated.is_none() {
                return None;
            }
            normalized_page(None, None, None, None, has_more, truncated, None)
        }
    }
}

fn add_page(envelope_text: String, page: Option<JsValue>) -> String {
    let Some(page) = page else {
        return envelope_text;
    };
    let mut out = envelope_text;
    if out.ends_with('}') {
        out.pop();
        out.push_str(",\"page\":");
        out.push_str(&to_compact(&page));
        out.push('}');
    }
    out
}

fn emit_success(args: &Args, sub: &str, result: &JsValue) {
    if args.json {
        let text = envelope::success_envelope("debug", Some(sub), result);
        println!("{}", add_page(text, derive_page(args, sub, Some(result))));
    }
}

fn emit_body(args: &Args, sub: &str, body: &JsValue) {
    if args.json {
        let text = envelope::passthrough_envelope("debug", Some(sub), body);
        let page = derive_page(args, sub, body.get("result"));
        println!("{}", add_page(text, page));
    }
}

fn print_text(args: &Args, text: &str) {
    if !args.quiet {
        println!("{text}");
    }
}

fn fail_daemon(args: &Args, sub: &str, body: &JsValue) -> i32 {
    if args.json {
        println!(
            "{}",
            envelope::daemon_failure_envelope("debug", Some(sub), body, usage(sub))
        );
    } else {
        eprint!("{}", envelope::daemon_failure_text(body));
    }
    1
}

fn fail_client(args: &Args, sub: &str, error: &bb_client::ClientError) -> i32 {
    if args.json {
        println!(
            "{}",
            envelope::bridge_failure_envelope_opt(
                "debug",
                Some(sub),
                error.code(),
                &error.to_string(),
                usage(sub)
            )
        );
    } else {
        eprint!(
            "{}",
            envelope::bridge_failure_text(error.code(), &error.to_string())
        );
    }
    1
}

fn fail_arg(args: &Args, sub: &str, error: ArgError) -> i32 {
    let info = envelope::FailureInfo {
        code: error.code,
        message: &error.message,
        hint: error.hint.as_deref(),
        usage: error.usage.as_deref(),
    };
    if args.json {
        println!(
            "{}",
            envelope::arg_failure_envelope(Some("debug"), Some(sub), &info, Some(usage(sub)))
        );
    }
    // The JavaScript CLI writes the four-part argument error to stderr even in
    // JSON mode (stdout stays a single envelope line).
    eprint!("{}", envelope::arg_failure_text(&info, Some(usage(sub))));
    2
}

fn fail_bridge(args: &Args, sub: &str, code: &str, message: &str) -> i32 {
    if args.json {
        println!(
            "{}",
            envelope::bridge_failure_envelope("debug", sub, code, message, usage(sub))
        );
    } else {
        eprint!("{}", envelope::bridge_failure_text(code, message));
    }
    1
}

/// Text for a value the way a template literal would render it
/// (`undefined`/`null` become those words).
fn js_text(value: Option<&JsValue>) -> String {
    js_string(value.unwrap_or(&JsValue::Undefined))
}

macro_rules! timeout_ms {
    ($args:expr, $sub:expr) => {
        match $args.timeout_ms() {
            Ok(value) => value,
            Err(error) => return Ok(fail_arg($args, $sub, error)),
        }
    };
}

macro_rules! int_flag {
    ($args:expr, $sub:expr, $name:expr, $min:expr) => {
        match crate::args::int_flag(&$args.flags, $name, $min) {
            Ok(value) => value,
            Err(error) => return Ok(fail_arg($args, $sub, error)),
        }
    };
}

fn require_pos(args: &Args, sub: &str, index: usize, message: &str) -> Result<String, i32> {
    common::require_positional(args, index, message).map_err(|error| fail_arg(args, sub, error))
}

fn call_checked(
    args: &Args,
    sub: &str,
    method: &str,
    params: &JsValue,
    timeout: u64,
) -> Result<JsValue, i32> {
    match call_rpc(method, params, timeout) {
        Ok(body) => {
            if body.get("ok").and_then(JsValue::as_bool) == Some(true) {
                Ok(body)
            } else {
                Err(fail_daemon(args, sub, &body))
            }
        }
        Err(error) => Err(fail_client(args, sub, &error)),
    }
}

fn result_of(body: &JsValue) -> JsValue {
    body.get("result")
        .filter(|value| is_object(Some(value)))
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()))
}

fn with_result(body: &JsValue, result: JsValue) -> JsValue {
    let mut out = body.clone();
    out.insert("result", result);
    out
}

// ---------------------------------------------------------------------------
// Small JS helpers
// ---------------------------------------------------------------------------

fn parse_since(raw: &str) -> Result<f64, ArgError> {
    let text = raw.trim();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 {
        let suffix = *bytes.last().unwrap_or(&0);
        if matches!(suffix, b's' | b'm' | b'h' | b'd')
            && bytes[..bytes.len() - 1].iter().all(u8::is_ascii_digit)
        {
            let amount: f64 = text[..text.len() - 1].parse().unwrap_or(0.0);
            let factor = match suffix {
                b's' => 1000.0,
                b'm' => 60_000.0,
                b'h' => 3_600_000.0,
                _ => 86_400_000.0,
            };
            return Ok(now_ms() - amount * factor);
        }
    }
    match parse_time(Some(&JsValue::String(text.to_string()))) {
        Some(value) => Ok(value),
        None => Err(ArgError::new("--since 需要 24h / 30m / 7d 或 ISO 时间")),
    }
}

fn slice_utf16(text: &str, offset: usize, max_chars: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = offset.min(units.len());
    let end = (start + max_chars).min(units.len());
    String::from_utf16_lossy(&units[start..end])
}

fn pick_json_pointer(value: &JsValue, pointer: &str) -> JsValue {
    if pointer.is_empty() {
        return value.clone();
    }
    let mut current = value.clone();
    for raw in pointer.split('/').skip(1) {
        let key = raw.replace("~1", "/").replace("~0", "~");
        let next = match &current {
            JsValue::Array(items) => {
                let index = js_number(&JsValue::String(key));
                if index.is_finite()
                    && index >= 0.0
                    && index.fract() == 0.0
                    && (index as usize) < items.len()
                {
                    Some(items[index as usize].clone())
                } else {
                    None
                }
            }
            JsValue::Object(_) => current.get(&key).cloned(),
            _ => None,
        };
        match next {
            Some(value) => current = value,
            None => return JsValue::Undefined,
        }
    }
    current
}

/// `capHumanText(text, maxBytes, {label, hint})` from `cli/lib/output-budget.mjs`.
fn cap_human_text(text: &str, limit: usize, label: &str, hint: &str) -> String {
    let total = text.len();
    if limit == 0 || total <= limit {
        return text.to_string();
    }
    let mut cut = String::new();
    let mut used = 0usize;
    for character in text.chars() {
        let size = character.len_utf8();
        if used + size > limit {
            break;
        }
        used += size;
        cut.push(character);
    }
    format!(
        "{cut}\n…（{label}已截断：显示 {} / 共 {}；{hint}）",
        format_bytes_short(used as f64),
        format_bytes_short(total as f64)
    )
}

fn strip_first_token(text: &str) -> String {
    match text.find(' ') {
        Some(index) => text[index + 1..].to_string(),
        None => text.to_string(),
    }
}

fn build_requests_human(
    entries: &[JsValue],
    summary: &JsValue,
    cursor_lines: &[String],
    empty_message: &str,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in cursor_lines {
        if !line.is_empty() {
            lines.push(line.clone());
        }
    }
    if entries.is_empty() {
        lines.push(empty_message.to_string());
    } else {
        let rows: Vec<Vec<String>> = entries.iter().map(local::request_row).collect();
        lines.push(crate::format::render_table(
            &["id", "method", "status", "ms", "type", "url"],
            &rows,
        ));
    }
    lines.extend(diagnostic::format_debug_requests_lines(summary));
    lines.join("\n")
}

/// Read a file and parse it as JSON, returning a Node-style message on failure.
fn read_json_file(path: &std::path::Path) -> Result<JsValue, String> {
    let text = util::read_text(path)?;
    util::parse_json(&text)
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Entry point for `bridge debug ...` (called from `flows`).
pub fn run(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", DEBUG_USAGE)
            .with_hint("用法：bridge debug <子命令>；用 bridge help debug 查看每个子命令的参数。")
            .with_usage("bridge debug <子命令>"));
    };
    if !KNOWN.contains(&sub) {
        return Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge debug 没有子命令 \"{sub}\""),
        )
        .with_hint("可用子命令：start|stop|status|requests|request|console|pages|performance|aggregate|duplicates|coverage|capabilities|pinned|pin|unpin|activity|operations|operation|journal|history|har|har-import|ws|export|archive|archives|query|evidence|analyze|rule_add|rule_list|rule_enable|rule_disable|rule_remove|rule_clear|rule_export|rule_import|fetch_probe|replay。")
        .with_usage("bridge debug <子命令>"));
    }
    run_sub(args, sub)
}

/// Run one subcommand (also used by `flows::debug_status` for `debug status`).
pub fn run_sub(args: &Args, sub: &str) -> Result<i32, ArgError> {
    // `--dry-run` is handled here (not only in `run`), because `flows` calls
    // `run_sub` directly for `debug status`.
    if args.flags.enabled("dry-run") {
        if let Some(plan) = dryrun::plan(args, sub) {
            if args.json {
                println!(
                    "{}",
                    envelope::dry_run_envelope("debug", Some(sub), &dryrun::result_value(&plan))
                );
            } else if !args.quiet {
                for line in dryrun::render(&plan) {
                    println!("{line}");
                }
            }
            return Ok(0);
        }
    }
    match sub {
        "start" => cmd_start(args),
        "stop" => cmd_stop(args),
        "status" => cmd_status(args),
        "requests" => cmd_requests(args),
        "request" => cmd_request(args),
        "console" => cmd_console(args),
        "pages" => cmd_pages(args),
        "performance" => cmd_performance(args),
        "aggregate" => cmd_aggregate(args),
        "duplicates" => cmd_duplicates(args),
        "coverage" => cmd_coverage(args),
        "capabilities" => cmd_capabilities(args),
        "pin" | "unpin" => cmd_pin(args, sub),
        "pinned" => cmd_pinned(args),
        "activity" => cmd_activity(args),
        "operations" => cmd_operations(args),
        "operation" => cmd_operation(args),
        "journal" => cmd_journal(args),
        "history" => cmd_history(args),
        "har" => cmd_har(args),
        "har-import" => cmd_har_import(args),
        "ws" => cmd_ws(args),
        "export" => cmd_export(args),
        "archive" => cmd_archive(args),
        "archives" => cmd_archives(args),
        "query" => cmd_query(args),
        "evidence" => cmd_evidence(args),
        "analyze" => cmd_analyze(args),
        "rule_add" => cmd_rule_add(args),
        "rule_list" => cmd_rule_list(args),
        "rule_enable" | "rule_disable" | "rule_remove" => cmd_rule_toggle(args, sub),
        "rule_clear" => cmd_rule_clear(args),
        "rule_export" => cmd_rule_export(args),
        "rule_import" => cmd_rule_import(args),
        "fetch_probe" => cmd_fetch_probe(args),
        "replay" => cmd_replay(args),
        other => Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge debug 没有子命令 \"{other}\""),
        )),
    }
}

const KNOWN: &[&str] = &[
    "start",
    "stop",
    "status",
    "requests",
    "request",
    "console",
    "pages",
    "performance",
    "aggregate",
    "duplicates",
    "coverage",
    "capabilities",
    "pin",
    "unpin",
    "pinned",
    "activity",
    "operations",
    "operation",
    "journal",
    "history",
    "har",
    "har-import",
    "ws",
    "export",
    "archive",
    "archives",
    "query",
    "evidence",
    "analyze",
    "rule_add",
    "rule_list",
    "rule_enable",
    "rule_disable",
    "rule_remove",
    "rule_clear",
    "rule_export",
    "rule_import",
    "fetch_probe",
    "replay",
];

// ---------------------------------------------------------------------------
// Capture lifecycle
// ---------------------------------------------------------------------------

fn cmd_start(args: &Args) -> Result<i32, ArgError> {
    let sub = "start";
    let timeout = timeout_ms!(args, sub);
    let mut params = session_params(args);
    if let Some(name) = args.flags.text("name") {
        params.insert("name", s(name));
    } else if let Some(run_id) = args.flags.text("run-id") {
        params.insert("name", s(run_id));
    }
    if args.flags.enabled("bodies") {
        params.insert("bodies", JsValue::Bool(true));
    }
    let body = match call_checked(args, sub, "debug.start", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let mut text = "调试采集已开始".to_string();
    if let Some(name) = params.get("name").filter(|value| value.truthy()) {
        text.push('：');
        text.push_str(&js_string(name));
    }
    text.push_str(if args.flags.enabled("bodies") {
        "（含正文）"
    } else {
        "（只采集元数据）"
    });
    print_text(args, &text);
    Ok(0)
}

fn cmd_stop(args: &Args) -> Result<i32, ArgError> {
    let sub = "stop";
    let timeout = timeout_ms!(args, sub).max(30_000);
    let body = match call_checked(args, sub, "debug.stop", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let summary = diagnostic::summarize_debug_stop(&result);
    let mut enriched = result.clone();
    enriched.insert("summary", summary);
    if args.json {
        emit_body(args, sub, &with_result(&body, enriched));
        return Ok(0);
    }
    print_text(
        args,
        &format!(
            "已停止：{} 请求 / {} 条控制台输出",
            js_text(result.get("requests")),
            js_text(result.get("console"))
        ),
    );
    for line in diagnostic::format_debug_stop_lines(&result) {
        print_text(args, &line);
    }
    Ok(0)
}

fn cmd_status(args: &Args) -> Result<i32, ArgError> {
    let sub = "status";
    let timeout = timeout_ms!(args, sub);
    let session = session_params(args);
    let body = match call_rpc("debug.current", &session, timeout) {
        Ok(body) => body,
        Err(error) => return Ok(fail_client(args, sub, &error)),
    };
    if body.get("ok").and_then(JsValue::as_bool) != Some(true) {
        // No capture: fall back to history. A transport failure still exits 1
        // (matching the JavaScript CLI); a daemon-side failure yields an empty
        // list and the "nothing active" result.
        let list = match call_rpc("debug.history", &session, timeout) {
            Ok(history) if history.get("ok").and_then(JsValue::as_bool) == Some(true) => {
                array_of(history.get("result").and_then(|value| value.get("history")))
            }
            Ok(_) => Vec::new(),
            Err(error) => return Ok(fail_client(args, sub, &error)),
        };
        let summary = diagnostic::summarize_debug_history(&list);
        let top: Vec<JsValue> = list.iter().take(5).cloned().collect();
        let result = object(vec![
            ("active", JsValue::Bool(false)),
            ("history", JsValue::Array(top)),
            ("summary", summary),
        ]);
        if args.json {
            emit_success(args, sub, &result);
            return Ok(0);
        }
        print_text(args, "当前没有进行中的调试采集");
        if !list.is_empty() {
            let names: Vec<String> = list
                .iter()
                .take(5)
                .map(|item| {
                    let id = text_or(item.get("id"), "");
                    let short: String = id.chars().take(8).collect();
                    let name = text_or(item.get("name"), "");
                    if name.is_empty() {
                        short
                    } else {
                        format!("{short}({name})")
                    }
                })
                .collect();
            print_text(args, &format!("最近记录：{}", names.join(", ")));
        }
        for line in diagnostic::format_debug_history_lines(&list) {
            print_text(args, &line);
        }
        return Ok(0);
    };
    let result = result_of(&body);
    let summary = diagnostic::summarize_debug_status(&result);
    let mut enriched = result.clone();
    enriched.insert("summary", summary);
    if args.json {
        emit_body(args, sub, &with_result(&body, enriched));
        return Ok(0);
    }
    print_text(
        args,
        &format!(
            "采集中：{} 请求 / {} 条控制台",
            array_of(result.get("requests")).len(),
            array_of(result.get("console")).len()
        ),
    );
    print_text(args, &format!("url: {}", text_or(result.get("url"), "")));
    for line in diagnostic::format_debug_status_lines(&result) {
        print_text(args, &line);
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// Request views
// ---------------------------------------------------------------------------

fn request_filters(args: &Args) -> local::DebugFilters {
    let url = match args.flags.text("url") {
        Some(value) => Some(value.to_string()),
        None => args.flags.text("filter").map(str::to_string),
    };
    local::DebugFilters {
        url,
        method: args.flags.text("method").map(str::to_string),
        resource_type: args.flags.text("resource-type").map(str::to_string),
        status: args.flags.text("status").map(str::to_string),
        state: args.flags.text("state").map(str::to_string),
        kind: args.flags.text("kind").map(str::to_string),
        offset: None,
        limit: None,
        fields: args.flags.text("fields").map(str::to_string),
    }
}

fn cmd_requests(args: &Args) -> Result<i32, ArgError> {
    let sub = "requests";
    let timeout = timeout_ms!(args, sub);
    let out_target = if let Some(raw) = args.flags.text("out") {
        match assert_usable_out(raw, "--out") {
            Ok(target) => Some(target),
            Err(error) => return Ok(fail_arg(args, sub, error)),
        }
    } else {
        None
    };
    let offset = int_flag!(args, sub, "offset", 0).unwrap_or(0);
    let explicit_limit = int_flag!(args, sub, "limit", 1);
    let full = args.flags.enabled("full");
    let to_file = args.flags.is_set("out");
    let limit: Option<i64> = match explicit_limit {
        Some(value) => Some(value),
        None => {
            if full || to_file {
                None
            } else {
                Some(25)
            }
        }
    };
    let since = if args.flags.is_set("since") {
        int_flag!(args, sub, "since", 0)
    } else {
        None
    };
    let mut params = session_params(args);
    if let Some(since) = since {
        params.insert("since", JsValue::Number(since as f64));
    }
    let body = match call_checked(args, sub, "debug.current", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let all_requests = array_of(result.get("requests"));
    let filters = request_filters(args);
    let matched = local::filter_debug_entries(&all_requests, &filters.without_paging());
    // `pageDebugRequests`
    let requested_offset = offset.max(0);
    let start = (requested_offset as usize).min(matched.len());
    let end = match limit {
        Some(limit) => (start + limit.max(1) as usize).min(matched.len()),
        None => matched.len(),
    };
    let entries: Vec<JsValue> = matched[start..end].to_vec();
    let has_more = end < matched.len();
    let next_offset = if has_more {
        JsValue::Number(end as f64)
    } else {
        JsValue::Null
    };
    let page_limit = limit.map(|value| value.max(1) as f64);
    let mut summary = diagnostic::summarize_debug_requests(
        &all_requests,
        &entries,
        page_limit,
        Some(start as f64),
    );
    summary.insert("truncated", JsValue::Bool(has_more));
    let next_since = debug_requests_next_since(&result);
    let mut cursor: Vec<(String, JsValue)> = vec![
        (
            "total".to_string(),
            JsValue::Number(all_requests.len() as f64),
        ),
        ("matched".to_string(), JsValue::Number(matched.len() as f64)),
        ("offset".to_string(), JsValue::Number(start as f64)),
        (
            "limit".to_string(),
            page_limit.map(JsValue::Number).unwrap_or(JsValue::Null),
        ),
        (
            "returned".to_string(),
            JsValue::Number(entries.len() as f64),
        ),
        ("hasMore".to_string(), JsValue::Bool(has_more)),
        ("next_offset".to_string(), next_offset),
        (
            "next_since".to_string(),
            next_since.map(JsValue::Number).unwrap_or(JsValue::Null),
        ),
    ];
    if let Some(since) = since {
        cursor.push(("since".to_string(), JsValue::Number(since as f64)));
    }
    let mut cursor_lines: Vec<String> = Vec::new();
    if has_more {
        cursor_lines.push(format!(
            "下一批：bridge debug requests --offset {}{}（保留当前过滤参数；--json 取完整字段、--out 保存完整表格）",
            end,
            match since {
                Some(since) => format!(" --since {since}"),
                None => String::new(),
            }
        ));
    }
    if let Some(next_since) = next_since {
        cursor_lines.push(format!(
            "next_since={}（续读：bridge debug requests --since {}）",
            format_number(next_since),
            format_number(next_since)
        ));
    }
    let empty_message = if matched.len() > 0 && start > 0 {
        format!(
            "(当前 offset 之后没有更多请求；共 {} 条匹配，可用 --offset 0 重置)",
            matched.len()
        )
    } else {
        "(没有匹配的请求)".to_string()
    };
    if let Some(target) = out_target {
        let human = build_requests_human(&entries, &summary, &cursor_lines, &empty_message);
        let content = format!("{human}\n");
        if let Err(error) =
            common::write_out_noclobber(&target, &content, args.flags.enabled("overwrite"))
        {
            return Ok(fail_arg(args, sub, error));
        }
        let written = target.display().to_string();
        let bytes = content.len() as f64;
        let mut receipt = vec![
            ("path".to_string(), s(written.clone())),
            ("bytes".to_string(), JsValue::Number(bytes)),
        ];
        receipt.extend(cursor);
        receipt.push(("truncated".to_string(), JsValue::Bool(has_more)));
        if args.json {
            emit_success(args, sub, &map_object(receipt));
            return Ok(0);
        }
        print_text(
            args,
            &format!(
                "完整请求列表已保存：{written}（{} 条，{}）",
                entries.len(),
                format_bytes_short(bytes)
            ),
        );
        if has_more {
            print_text(
                args,
                &format!(
                    "还有 {} 条匹配未写入；用 --offset {} 继续读取，或加 --limit 取更多。",
                    matched.len().saturating_sub(start + entries.len()),
                    end
                ),
            );
        }
        return Ok(0);
    }
    if args.json {
        let mut result_pairs: Vec<(String, JsValue)> = vec![
            ("entries".to_string(), JsValue::Array(entries)),
            ("summary".to_string(), summary),
        ];
        result_pairs.extend(cursor);
        emit_success(args, sub, &map_object(result_pairs));
        return Ok(0);
    }
    let human = build_requests_human(&entries, &summary, &cursor_lines, &empty_message);
    let budget = if args.flags.enabled("full") {
        0
    } else {
        16 * 1024
    };
    let text = cap_human_text(
        &human,
        budget,
        "debug requests 输出",
        "用 --full 取消上限、--out <file> 保存完整表格，或 --json 取完整数据",
    );
    print_text(args, &text);
    Ok(0)
}

fn debug_requests_next_since(result: &JsValue) -> Option<f64> {
    for key in ["next_since", "nextSince"] {
        let Some(value) = result.get(key).filter(|value| !value.is_nullish()) else {
            continue;
        };
        let number = js_number(value);
        if number.is_finite() && number >= 0.0 {
            return Some(number.floor());
        }
    }
    None
}

fn cmd_request(args: &Args) -> Result<i32, ArgError> {
    let sub = "request";
    let timeout = timeout_ms!(args, sub);
    let id = match require_pos(args, sub, 1, "缺少参数 <id>") {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let params = with_session(
        args,
        object(vec![(
            "id",
            JsValue::Number(js_number(&JsValue::String(id.clone()))),
        )]),
    );
    let body = match call_checked(args, sub, "debug.request", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let max_chars = match args.flags.text("max-chars") {
        Some(raw) => (js_number(&JsValue::String(raw.to_string())) as i64).clamp(1, 16384) as usize,
        None => 4096,
    };
    let offset = match args.flags.text("offset") {
        Some(raw) => (js_number(&JsValue::String(raw.to_string())) as i64).clamp(0, 65536) as usize,
        None => 0,
    };
    let slice_body = |text: &str| slice_utf16(text, offset, max_chars);
    let pointer = args.flags.text("pointer");
    if args.json {
        if pointer.is_some() || args.flags.is_set("max-chars") || offset > 0 {
            let mut result = result_of(&body);
            for key in ["responseBody", "requestBody"] {
                let Some(value) = result
                    .get(key)
                    .filter(|value| !matches!(value, JsValue::Undefined))
                    .cloned()
                else {
                    continue;
                };
                let text = match &value {
                    JsValue::String(text) => text.clone(),
                    JsValue::Undefined | JsValue::Null => String::new(),
                    other => js_string(other),
                };
                let new_value = if let Some(pointer) = pointer {
                    match util::parse_json(&text) {
                        Ok(parsed) => pick_json_pointer(&parsed, pointer),
                        Err(_) => object(vec![(
                            "pointerError",
                            s("正文不是合法 JSON 或 pointer 无效"),
                        )]),
                    }
                } else {
                    s(slice_body(&text))
                };
                result.insert(key, new_value);
            }
            emit_body(args, sub, &with_result(&body, result));
            return Ok(0);
        }
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let result = result_of(&body);
    let part = args.flags.text("part").unwrap_or("all");
    if part == "metadata" {
        print_text(
            args,
            &to_pretty(
                &result
                    .get("entry")
                    .cloned()
                    .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new())),
            ),
        );
        return Ok(0);
    }
    if part == "headers" || part == "all" {
        let request_headers: Vec<JsValue> = array_of(result.get("requestHeaders"))
            .into_iter()
            .take(30)
            .collect();
        let response_headers: Vec<JsValue> = array_of(result.get("responseHeaders"))
            .into_iter()
            .take(30)
            .collect();
        print_text(
            args,
            &format!("请求头：{}", to_compact(&JsValue::Array(request_headers))),
        );
        print_text(
            args,
            &format!("响应头：{}", to_compact(&JsValue::Array(response_headers))),
        );
    }
    if part == "timing" || part == "all" {
        print_text(
            args,
            &format!(
                "timing：{}",
                to_compact(result.get("timing").unwrap_or(&JsValue::Null))
            ),
        );
    }
    if part == "response" || part == "all" {
        if let Some(value) = result
            .get("responseBody")
            .filter(|value| !matches!(value, JsValue::Undefined))
        {
            let text = match value {
                JsValue::String(text) => text.clone(),
                JsValue::Undefined | JsValue::Null => String::new(),
                other => js_string(other),
            };
            let mut shown = slice_body(&text);
            if let Some(pointer) = pointer {
                shown = match util::parse_json(&text) {
                    Ok(parsed) => to_pretty(&pick_json_pointer(&parsed, pointer)),
                    Err(_) => "(pointer 无法应用：正文不是合法 JSON)".to_string(),
                };
            }
            print_text(args, &format!("响应正文：{shown}"));
        } else {
            print_text(args, "(没有响应正文；debug start 需要 --bodies)");
        }
    }
    if part == "request" || part == "all" {
        if let Some(value) = result
            .get("requestBody")
            .filter(|value| !matches!(value, JsValue::Undefined))
        {
            let text = match value {
                JsValue::String(text) => text.clone(),
                JsValue::Undefined | JsValue::Null => String::new(),
                other => js_string(other),
            };
            print_text(args, &format!("请求正文：{}", slice_body(&text)));
        } else {
            print_text(args, "(没有请求正文)");
        }
    }
    print_text(args, "");
    print_text(
        args,
        &to_pretty(
            &result
                .get("entry")
                .cloned()
                .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new())),
        ),
    );
    Ok(0)
}

fn cmd_console(args: &Args) -> Result<i32, ArgError> {
    let sub = "console";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let all = array_of(result_of(&body).get("console"));
    let entries: Vec<JsValue> = if all.len() > 100 {
        all[all.len() - 100..].to_vec()
    } else {
        all
    };
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![("entries", JsValue::Array(entries))]),
        );
        return Ok(0);
    }
    if entries.is_empty() {
        print_text(args, "(没有控制台输出)");
        return Ok(0);
    }
    let lines: Vec<String> = entries
        .iter()
        .map(|entry| {
            format!(
                "[{}] {}",
                text_or(entry.get("level"), "log"),
                truncate_text(&text_or(entry.get("text"), ""), 300)
            )
        })
        .collect();
    print_text(args, &lines.join("\n"));
    Ok(0)
}

fn cmd_pages(args: &Args) -> Result<i32, ArgError> {
    let sub = "pages";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let context = result_of(&body)
        .get("context")
        .cloned()
        .unwrap_or(JsValue::Null);
    if args.json {
        emit_success(args, sub, &object(vec![("context", context.clone())]));
        return Ok(0);
    }
    print_text(args, &to_pretty(&context));
    Ok(0)
}

fn cmd_performance(args: &Args) -> Result<i32, ArgError> {
    let sub = "performance";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(
        args,
        sub,
        "debug.performance",
        &session_params(args),
        timeout,
    ) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let metrics = result
        .get("metrics")
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let insights = if args.flags.enabled("insight") {
        Some(local::analyze_performance(&metrics))
    } else {
        None
    };
    let summary = insights
        .as_ref()
        .map(|insights| diagnostic::summarize_performance_insights(insights));
    if args.json {
        let mut enriched = result.clone();
        if let Some(insights) = &insights {
            enriched.insert("insights", JsValue::Array(insights.clone()));
        }
        if let Some(summary) = &summary {
            enriched.insert("summary", summary.clone());
        }
        emit_body(args, sub, &with_result(&body, enriched));
        return Ok(0);
    }
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "TTFB: {}",
        match metrics.get("ttfb").filter(|value| !value.is_nullish()) {
            Some(value) => format!("{}ms", js_string(value)),
            None => "—".to_string(),
        }
    ));
    lines.push(format!(
        "DOMContentLoaded: {}",
        match metrics
            .get("domContentLoaded")
            .filter(|value| !value.is_nullish())
        {
            Some(value) => format!("{}ms", js_string(value)),
            None => "—".to_string(),
        }
    ));
    lines.push(format!(
        "load: {}",
        match metrics.get("load").filter(|value| !value.is_nullish()) {
            Some(value) => format!("{}ms", js_string(value)),
            None => "—".to_string(),
        }
    ));
    let fcp = array_of(metrics.get("paints"))
        .into_iter()
        .find(|item| text_or(item.get("name"), "") == "first-contentful-paint")
        .and_then(|item| item.get("startTime").cloned());
    lines.push(format!(
        "FCP: {}",
        match fcp.filter(|value| !value.is_nullish()) {
            Some(value) => js_string(&value),
            None => "—".to_string(),
        }
    ));
    lines.push(format!(
        "LCP: {}",
        match metrics.get("lcp").filter(|value| !value.is_nullish()) {
            Some(value) => format!("{}ms", js_string(value)),
            None => "—".to_string(),
        }
    ));
    let resources = metrics.get("resources");
    lines.push(format!(
        "资源: {} 个 / {} 字节",
        resources
            .and_then(|value| value.get("count"))
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_else(|| "0".to_string()),
        resources
            .and_then(|value| value.get("transferBytes"))
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_else(|| "0".to_string()),
    ));
    lines.push(format!(
        "CLS: {}",
        match metrics.get("cls").filter(|value| !value.is_nullish()) {
            Some(value) => js_string(value),
            None => "—".to_string(),
        }
    ));
    let long_tasks = metrics.get("longTasks");
    lines.push(format!(
        "长任务: {} 个，最长 {}ms",
        long_tasks
            .and_then(|value| value.get("count"))
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_else(|| "0".to_string()),
        long_tasks
            .and_then(|value| value.get("maxMs"))
            .filter(|value| value.truthy())
            .map(js_string)
            .unwrap_or_else(|| "0".to_string()),
    ));
    if let Some(insights) = &insights {
        lines.push(String::new());
        for item in insights {
            lines.push(format!(
                "  [{}] {}: {}",
                text_or(item.get("level"), ""),
                text_or(item.get("code"), ""),
                text_or(item.get("message"), "")
            ));
        }
        lines.extend(diagnostic::format_debug_performance_lines(insights));
    }
    print_text(args, &lines.join("\n"));
    Ok(0)
}

fn cmd_aggregate(args: &Args) -> Result<i32, ArgError> {
    let sub = "aggregate";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let mut entries = array_of(result_of(&body).get("requests"));
    if let Some(filter) = args.flags.text("filter") {
        entries.retain(|item| text_or(item.get("url"), "").contains(filter));
    }
    let slow_ms = int_flag!(args, sub, "slow-ms", 1).unwrap_or(1000) as f64;
    struct Group {
        key: String,
        count: f64,
        total: f64,
        max: f64,
        slow: f64,
        statuses: Vec<(String, JsValue)>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for entry in &entries {
        let key = format!(
            "{} {}",
            text_or(entry.get("method"), "GET"),
            util::path_of_url(&text_or(entry.get("url"), ""))
        );
        let index = match groups.iter().position(|group| group.key == key) {
            Some(index) => index,
            None => {
                groups.push(Group {
                    key: key.clone(),
                    count: 0.0,
                    total: 0.0,
                    max: 0.0,
                    slow: 0.0,
                    statuses: Vec::new(),
                });
                groups.len() - 1
            }
        };
        let group = &mut groups[index];
        group.count += 1.0;
        let duration = js_number(entry.get("durationMs").unwrap_or(&JsValue::Undefined));
        let duration = if duration.is_finite() { duration } else { 0.0 };
        group.total += duration;
        group.max = group.max.max(duration);
        if duration >= slow_ms {
            group.slow += 1.0;
        }
        let status = match entry.get("status") {
            None | Some(JsValue::Null) | Some(JsValue::Undefined) => "—".to_string(),
            Some(value) => js_string(value),
        };
        if let Some((_, value)) = group.statuses.iter_mut().find(|(name, _)| *name == status) {
            if let JsValue::Number(number) = value {
                *number += 1.0;
            }
        } else {
            group.statuses.push((status, JsValue::Number(1.0)));
        }
    }
    groups.sort_by(|a, b| {
        b.max
            .partial_cmp(&a.max)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let rows: Vec<JsValue> = groups
        .iter()
        .map(|group| {
            object(vec![
                ("key", s(group.key.clone())),
                ("count", JsValue::Number(group.count)),
                ("total", JsValue::Number(group.total)),
                ("max", JsValue::Number(group.max)),
                ("slow", JsValue::Number(group.slow)),
                ("statuses", map_object(group.statuses.clone())),
            ])
        })
        .collect();
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("slowMs", JsValue::Number(slow_ms)),
                ("groups", JsValue::Array(rows)),
            ]),
        );
        return Ok(0);
    }
    if groups.is_empty() {
        print_text(args, "(没有请求可聚合)");
        return Ok(0);
    }
    let table_rows: Vec<Vec<String>> = groups
        .iter()
        .map(|group| {
            vec![
                format_number(group.count),
                format!(
                    "{}ms",
                    format_number(bb_trace::js::js_round(group.total / group.count))
                ),
                format!("{}ms", format_number(group.max)),
                format_number(group.slow),
                to_compact(&map_object(group.statuses.clone())),
                truncate_text(&group.key, 60),
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(
            &["count", "avg", "max", "slow", "status", "method+path"],
            &table_rows,
        ),
    );
    Ok(0)
}

fn cmd_duplicates(args: &Args) -> Result<i32, ArgError> {
    let sub = "duplicates";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let mut entries = array_of(result_of(&body).get("requests"));
    if let Some(filter) = args.flags.text("filter") {
        entries.retain(|item| text_or(item.get("url"), "").contains(filter));
    }
    let window_ms = int_flag!(args, sub, "window-ms", 1).unwrap_or(1000) as f64;
    let mut keys: Vec<String> = Vec::new();
    let mut by_key: Vec<(String, Vec<JsValue>)> = Vec::new();
    for entry in entries {
        let key = format!(
            "{} {}",
            text_or(entry.get("method"), "GET"),
            util::path_of_url(&text_or(entry.get("url"), ""))
        );
        if !keys.contains(&key) {
            keys.push(key.clone());
            by_key.push((key.clone(), Vec::new()));
        }
        if let Some((_, list)) = by_key.iter_mut().find(|(name, _)| *name == key) {
            list.push(entry);
        }
    }
    let mut groups: Vec<(String, f64, JsValue, f64)> = Vec::new();
    for (key, mut list) in by_key {
        list.sort_by(|a, b| {
            let left = js_number(a.get("startedAt").unwrap_or(&JsValue::Undefined));
            let right = js_number(b.get("startedAt").unwrap_or(&JsValue::Undefined));
            let left = if left.is_finite() { left } else { 0.0 };
            let right = if right.is_finite() { right } else { 0.0 };
            left.partial_cmp(&right)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut cluster: Vec<JsValue> = Vec::new();
        for entry in list {
            let started = js_number(entry.get("startedAt").unwrap_or(&JsValue::Undefined));
            let started = if started.is_finite() { started } else { 0.0 };
            if let Some(previous) = cluster.last() {
                let prev_started =
                    js_number(previous.get("startedAt").unwrap_or(&JsValue::Undefined));
                let prev_started = if prev_started.is_finite() {
                    prev_started
                } else {
                    0.0
                };
                if started - prev_started > window_ms {
                    if cluster.len() >= 2 {
                        let first = cluster[0]
                            .get("startedAt")
                            .cloned()
                            .unwrap_or(JsValue::Null);
                        let first_ms = cluster[0]
                            .get("startedAt")
                            .map(|value| js_number(value))
                            .unwrap_or(0.0);
                        let last_ms = cluster
                            .last()
                            .and_then(|item| item.get("startedAt"))
                            .map(|value| js_number(value))
                            .unwrap_or(0.0);
                        groups.push((key.clone(), cluster.len() as f64, first, last_ms - first_ms));
                    }
                    cluster = Vec::new();
                }
            }
            cluster.push(entry);
        }
        if cluster.len() >= 2 {
            let first = cluster[0]
                .get("startedAt")
                .cloned()
                .unwrap_or(JsValue::Null);
            let first_ms = cluster[0]
                .get("startedAt")
                .map(|value| js_number(value))
                .unwrap_or(0.0);
            let last_ms = cluster
                .last()
                .and_then(|item| item.get("startedAt"))
                .map(|value| js_number(value))
                .unwrap_or(0.0);
            groups.push((key.clone(), cluster.len() as f64, first, last_ms - first_ms));
        }
    }
    groups.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let rows: Vec<JsValue> = groups
        .iter()
        .map(|(key, count, first_at, span_ms)| {
            object(vec![
                ("key", s(key.clone())),
                ("count", JsValue::Number(*count)),
                ("firstAt", first_at.clone()),
                ("spanMs", JsValue::Number(*span_ms)),
            ])
        })
        .collect();
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("windowMs", JsValue::Number(window_ms)),
                ("groups", JsValue::Array(rows)),
            ]),
        );
        return Ok(0);
    }
    if groups.is_empty() {
        print_text(
            args,
            &format!("(窗口 {}ms 内没有重复请求)", format_number(window_ms)),
        );
        return Ok(0);
    }
    let table_rows: Vec<Vec<String>> = groups
        .iter()
        .map(|(key, count, first_at, span_ms)| {
            let first_ms = js_number(first_at);
            vec![
                format_number(*count),
                format!("{}ms", format_number(*span_ms)),
                util::format_time(first_ms),
                truncate_text(key, 60),
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(&["count", "span", "first", "method+path"], &table_rows),
    );
    Ok(0)
}

fn cmd_coverage(args: &Args) -> Result<i32, ArgError> {
    let sub = "coverage";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.coverage", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let summary = diagnostic::summarize_debug_coverage(&result);
    if args.json {
        let mut enriched = result.clone();
        enriched.insert("summary", summary);
        emit_body(args, sub, &with_result(&body, enriched));
        return Ok(0);
    }
    print_text(
        args,
        &format!(
            "覆盖：requests={} console={} pinned={} complete={}",
            js_text(result.get("requests").and_then(|value| value.get("total"))),
            js_text(result.get("console").and_then(|value| value.get("total"))),
            js_text(result.get("pinned")),
            js_text(result.get("complete")),
        ),
    );
    for gap in array_of(result.get("gaps")) {
        let mut line = format!("  gap: {}", js_text(gap.get("kind")));
        if let Some(reason) = gap.get("reason").filter(|value| value.truthy()) {
            line.push_str(&format!(" ({})", js_string(reason)));
        }
        if let Some(count) = gap.get("count").filter(|value| !value.is_nullish()) {
            line.push_str(&format!(" count={}", js_string(count)));
        }
        print_text(args, &line);
    }
    for line in diagnostic::format_debug_coverage_lines(&result) {
        print_text(args, &line);
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// Capabilities / pins / rules
// ---------------------------------------------------------------------------

fn cmd_capabilities(args: &Args) -> Result<i32, ArgError> {
    let sub = "capabilities";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(
        args,
        sub,
        "debug.capabilities",
        &session_params(args),
        timeout,
    ) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let result = result_of(&body);
    let join = |key: &str| -> String {
        array_of(result.get(key))
            .iter()
            .map(|item| js_string(item))
            .collect::<Vec<_>>()
            .join(", ")
    };
    print_text(args, &format!("debug 能力：{}", join("actions")));
    print_text(args, &format!("parts：{}", join("parts")));
    Ok(0)
}

fn cmd_pin(args: &Args, sub: &str) -> Result<i32, ArgError> {
    let timeout = timeout_ms!(args, sub);
    let id = match require_pos(args, sub, 1, &format!("debug {sub} 需要 id")) {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let params = with_session(
        args,
        object(vec![
            ("id", s(id.clone())),
            ("pinned", JsValue::Bool(sub == "pin")),
        ]),
    );
    let body = match call_checked(args, sub, "debug.pin", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    print_text(
        args,
        &format!(
            "{} {id}",
            if sub == "pin" {
                "已钉住"
            } else {
                "已取消钉住"
            }
        ),
    );
    Ok(0)
}

fn cmd_pinned(args: &Args) -> Result<i32, ArgError> {
    let sub = "pinned";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.pinned", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let pinned = array_of(result_of(&body).get("pinned"));
    if pinned.is_empty() {
        print_text(args, "(没有钉住项)");
    } else {
        print_text(
            args,
            &pinned
                .iter()
                .map(|item| js_string(item))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    Ok(0)
}

fn cmd_rule_add(args: &Args) -> Result<i32, ArgError> {
    let sub = "rule_add";
    let timeout = timeout_ms!(args, sub);
    let rule = if let Some(file) = args.flags.text("rule-file") {
        let path = resolve_path(file);
        match read_json_file(&path) {
            Ok(value) => value,
            Err(error) => {
                return Ok(fail_bridge(
                    args,
                    sub,
                    "E_BAD_JSON",
                    &format!("读取规则文件失败：{error}"),
                ))
            }
        }
    } else if let Some(raw) = args.flags.text("rule") {
        match util::parse_json(raw) {
            Ok(value) => value,
            Err(error) => {
                return Ok(fail_bridge(
                    args,
                    sub,
                    "E_BAD_JSON",
                    &format!("规则不是合法 JSON：{error}"),
                ))
            }
        }
    } else {
        return Ok(fail_arg(
            args,
            sub,
            ArgError::new("debug rule_add 需要 --rule <json> 或 --rule-file <path>"),
        ));
    };
    let params = with_session(args, object(vec![("rule", rule)]));
    let body = match call_checked(args, sub, "debug.rule_add", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let rules = array_of(result_of(&body).get("rules"));
    print_text(args, &format!("已添加规则，当前 {} 条：", rules.len()));
    for item in &rules {
        print_text(
            args,
            &format!(
                "  {} {}（命中 {}）",
                js_text(item.get("action")),
                js_text(item.get("urlPattern")),
                js_text(item.get("hits"))
            ),
        );
    }
    Ok(0)
}

fn cmd_rule_list(args: &Args) -> Result<i32, ArgError> {
    let sub = "rule_list";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.rule_list", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let rules = array_of(result_of(&body).get("rules"));
    if rules.is_empty() {
        print_text(args, "(没有规则)");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = rules
        .iter()
        .map(|item| {
            vec![
                js_text(item.get("action")),
                js_text(item.get("status")),
                js_text(item.get("hits")),
                truncate_text(&text_or(item.get("urlPattern"), ""), 60),
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(&["action", "status", "hits", "urlPattern"], &rows),
    );
    Ok(0)
}

fn cmd_rule_toggle(args: &Args, sub: &str) -> Result<i32, ArgError> {
    let timeout = timeout_ms!(args, sub);
    let id = match require_pos(args, sub, 1, &format!("debug {sub} 需要规则 id")) {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let id_number = js_number(&JsValue::String(id.clone()));
    if !id_number.is_finite() || id_number.fract() != 0.0 {
        return Ok(fail_arg(
            args,
            sub,
            ArgError::new(format!("debug {sub} 需要规则 id")),
        ));
    }
    let method = match sub {
        "rule_enable" => "debug.rule_enable",
        "rule_disable" => "debug.rule_disable",
        _ => "debug.rule_remove",
    };
    let params = with_session(args, object(vec![("id", JsValue::Number(id_number))]));
    let body = match call_checked(args, sub, method, &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let action = match sub {
        "rule_remove" => format!("已删除规则 {id}"),
        "rule_enable" => format!("已启用规则 {id}"),
        _ => format!("已停用规则 {id}"),
    };
    print_text(args, &action);
    Ok(0)
}

fn cmd_rule_clear(args: &Args) -> Result<i32, ArgError> {
    let sub = "rule_clear";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(
        args,
        sub,
        "debug.rule_clear",
        &session_params(args),
        timeout,
    ) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    print_text(
        args,
        &format!("已清理 {} 条规则", js_text(result_of(&body).get("cleared"))),
    );
    Ok(0)
}

fn cmd_rule_export(args: &Args) -> Result<i32, ArgError> {
    let sub = "rule_export";
    let timeout = timeout_ms!(args, sub);
    let target = match assert_usable_out(args.flags.text("output").unwrap_or(""), "--output") {
        Ok(target) => target,
        Err(error) => return Ok(fail_arg(args, sub, error)),
    };
    let body = match call_checked(
        args,
        sub,
        "debug.rule_export",
        &session_params(args),
        timeout,
    ) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let mut content = to_pretty(&result);
    content.push('\n');
    if let Err(error) = write_file_atomic(&target, &content) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let rules = array_of(result.get("rules")).len();
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("path", s(target.display().to_string())),
                ("rules", JsValue::Number(rules as f64)),
            ]),
        );
        return Ok(0);
    }
    print_text(args, &format!("已导出规则：{}", target.display()));
    Ok(0)
}

fn cmd_rule_import(args: &Args) -> Result<i32, ArgError> {
    let sub = "rule_import";
    let timeout = timeout_ms!(args, sub);
    let file = match args
        .flags
        .text("file")
        .map(str::to_string)
        .or_else(|| args.command_args().get(1).cloned())
    {
        Some(file) if !file.is_empty() => file,
        _ => {
            return Ok(fail_arg(
                args,
                sub,
                ArgError::new("debug rule_import 需要 --file <rules.json>"),
            ))
        }
    };
    let path = resolve_path(&file);
    let snapshot = match read_json_file(&path) {
        Ok(value) => value,
        Err(error) => {
            return Ok(fail_bridge(
                args,
                sub,
                "E_BAD_JSON",
                &format!("读取规则文件失败：{error}"),
            ))
        }
    };
    let rules = if snapshot.is_array() {
        snapshot.clone()
    } else {
        match snapshot.get("rules").filter(|value| value.is_array()) {
            Some(value) => value.clone(),
            None => {
                return Ok(fail_arg(
                    args,
                    sub,
                    ArgError::new("规则文件需要 rules 数组"),
                ))
            }
        }
    };
    let rules_len = array_of(Some(&rules)).len();
    let params = with_session(args, object(vec![("rules", rules)]));
    let body = match call_checked(args, sub, "debug.rule_import", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let imported = match result_of(&body).get("imported") {
        Some(value) if value.truthy() => js_number(value) as usize,
        _ => rules_len,
    };
    print_text(args, &format!("已导入 {imported} 条规则"));
    Ok(0)
}

// ---------------------------------------------------------------------------
// Activity / operations
// ---------------------------------------------------------------------------

fn cmd_activity(args: &Args) -> Result<i32, ArgError> {
    let sub = "activity";
    let timeout = timeout_ms!(args, sub);
    let limit = match args.flags.text("limit") {
        Some(raw) => js_number(&JsValue::String(raw.to_string())),
        None => 20.0,
    };
    let params = with_session(args, object(vec![("limit", JsValue::Number(limit))]));
    let body = match call_checked(args, sub, "operations.list", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let ops = array_of(result_of(&body).get("operations"));
    if ops.is_empty() {
        print_text(args, "(没有调试/操作记录)");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = ops
        .iter()
        .map(|op| {
            vec![
                text_or(op.get("id"), ""),
                text_or(op.get("method"), ""),
                text_or(op.get("status"), ""),
                match op.get("durationMs") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                    Some(value) => js_string(value),
                },
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(&["id", "method", "status", "ms"], &rows),
    );
    Ok(0)
}

fn cmd_operations(args: &Args) -> Result<i32, ArgError> {
    let sub = "operations";
    let timeout = timeout_ms!(args, sub);
    let mut params = JsValue::object(Vec::<(String, JsValue)>::new());
    if args.flags.is_set("limit") {
        let limit = int_flag!(args, sub, "limit", 1).unwrap_or(20);
        params.insert("limit", JsValue::Number(limit as f64));
    }
    if let Some(raw) = args.flags.text("since") {
        match parse_since(raw) {
            Ok(since) => {
                params.insert("since", JsValue::Number(since));
            }
            Err(error) => return Ok(fail_arg(args, sub, error)),
        }
    }
    let body = match call_checked(args, sub, "operations.list", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let requests = match call_rpc("debug.current", &session_params(args), timeout) {
        Ok(capture) if capture.get("ok").and_then(JsValue::as_bool) == Some(true) => array_of(
            capture
                .get("result")
                .and_then(|value| value.get("requests")),
        ),
        _ => Vec::new(),
    };
    let mut result = result_of(&body);
    let entries = array_of(result.get("entries"));
    let mut updated_entries: Vec<JsValue> = Vec::new();
    for row in &entries {
        let mut row = row.clone();
        let ts = js_number(row.get("ts").unwrap_or(&JsValue::Undefined));
        let duration = js_number(row.get("durationMs").unwrap_or(&JsValue::Undefined));
        let duration = if duration.is_finite() { duration } else { 0.0 };
        let from = ts - duration - 50.0;
        let row_command = row.get("commandId").filter(|value| value.truthy()).cloned();
        let matched = requests
            .iter()
            .filter(|item| {
                let item_command = item.get("commandId").filter(|value| value.truthy());
                if let (Some(left), Some(right)) = (&row_command, item_command) {
                    return js_string(left) == js_string(right);
                }
                let started = js_number(item.get("startedAt").unwrap_or(&JsValue::Undefined));
                started >= from && started <= ts + 50.0
            })
            .count();
        row.insert("requests", JsValue::Number(matched as f64));
        updated_entries.push(row);
    }
    result.insert("entries", JsValue::Array(updated_entries));
    if args.json {
        emit_body(args, sub, &with_result(&body, result));
        return Ok(0);
    }
    let entries = array_of(result.get("entries"));
    if entries.is_empty() {
        print_text(args, "(没有操作记录)");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = entries
        .iter()
        .map(|row| {
            let ts = js_number(row.get("ts").unwrap_or(&JsValue::Undefined));
            let session_id = text_or(row.get("sessionId"), "");
            let short: String = session_id.chars().take(12).collect();
            vec![
                js_text(row.get("id")),
                util::format_time(ts),
                js_text(row.get("method")),
                if truthy(row.get("ok")) {
                    "ok".to_string()
                } else {
                    match row.get("code").filter(|value| value.truthy()) {
                        Some(code) => js_string(code),
                        None => "fail".to_string(),
                    }
                },
                match row.get("durationMs") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                    Some(value) => js_string(value),
                },
                row.get("requests")
                    .filter(|value| value.truthy())
                    .map(js_string)
                    .unwrap_or_else(|| "0".to_string()),
                short,
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(
            &["id", "time", "method", "ok", "ms", "req", "session"],
            &rows,
        ),
    );
    if requests.is_empty() {
        print_text(args, "");
        print_text(
            args,
            "(当前没有调试采集，req 列恒为 0；先 bridge debug start)",
        );
    }
    Ok(0)
}

fn cmd_operation(args: &Args) -> Result<i32, ArgError> {
    let sub = "operation";
    let timeout = timeout_ms!(args, sub);
    let id = match require_pos(args, sub, 1, "缺少参数 <id>") {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let body = match call_checked(
        args,
        sub,
        "operations.get",
        &object(vec![("id", s(id))]),
        timeout,
    ) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let entry = result
        .get("entry")
        .cloned()
        .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new()));
    let with_requests = args.flags.enabled("with-requests");
    let mut matched: Vec<JsValue> = Vec::new();
    if with_requests {
        let requests = match call_rpc("debug.current", &session_params(args), timeout) {
            Ok(capture) if capture.get("ok").and_then(JsValue::as_bool) == Some(true) => array_of(
                capture
                    .get("result")
                    .and_then(|value| value.get("requests")),
            ),
            _ => Vec::new(),
        };
        let ts = js_number(entry.get("ts").unwrap_or(&JsValue::Undefined));
        let duration = js_number(entry.get("durationMs").unwrap_or(&JsValue::Undefined));
        let duration = if duration.is_finite() { duration } else { 0.0 };
        let from = ts - duration - 50.0;
        matched = requests
            .iter()
            .filter(|item| {
                let started = js_number(item.get("startedAt").unwrap_or(&JsValue::Undefined));
                started >= from && started <= ts + 50.0
            })
            .cloned()
            .collect();
    }
    let mut enriched = result.clone();
    if with_requests {
        enriched.insert("requests", JsValue::Array(matched.clone()));
    }
    if args.json {
        emit_body(args, sub, &with_result(&body, enriched));
        return Ok(0);
    }
    print_text(args, &to_pretty(&entry));
    if with_requests {
        print_text(args, "");
        if matched.is_empty() {
            print_text(args, "(时间窗内没有请求)");
        } else {
            let rows: Vec<Vec<String>> = matched
                .iter()
                .map(|item| {
                    vec![
                        js_text(item.get("id")),
                        text_or(item.get("method"), ""),
                        match item.get("status") {
                            Some(value) if value.truthy() => js_string(value),
                            _ => String::new(),
                        },
                        match item.get("durationMs") {
                            None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                            Some(value) => js_string(value),
                        },
                        truncate_text(&text_or(item.get("url"), ""), 60),
                    ]
                })
                .collect();
            print_text(
                args,
                &crate::format::render_table(&["id", "method", "status", "ms", "url"], &rows),
            );
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// Journal / history
// ---------------------------------------------------------------------------

fn cmd_journal(args: &Args) -> Result<i32, ArgError> {
    let sub = "journal";
    let timeout = timeout_ms!(args, sub);
    let limit = int_flag!(args, sub, "limit", 1).unwrap_or(100);
    let merged = args.flags.enabled("merged");
    let snapshot_body =
        match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
            Ok(body) => body,
            Err(code) => return Ok(code),
        };
    let snapshot = result_of(&snapshot_body);
    let ops_params = with_session(args, object(vec![("limit", JsValue::Number(limit as f64))]));
    let ops_body = match call_checked(args, sub, "operations.list", &ops_params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let operations = array_of(result_of(&ops_body).get("entries"));
    let journal = local::build_debug_journal(&snapshot, &operations, limit as f64);
    let summary = diagnostic::summarize_debug_journal_result(&journal);
    let events = array_of(journal.get("events"));
    if args.json {
        if !merged {
            let mut out = journal.clone();
            out.insert("entries", JsValue::Array(events.clone()));
            out.insert("summary", summary);
            emit_success(args, sub, &out);
            return Ok(0);
        }
        let start_at = events
            .first()
            .map(|event| js_number(event.get("at").unwrap_or(&JsValue::Undefined)))
            .unwrap_or(0.0);
        let timeline: Vec<JsValue> = events
            .iter()
            .map(|event| {
                let mut item = event.clone();
                let at = js_number(event.get("at").unwrap_or(&JsValue::Undefined));
                let elapsed = if start_at != 0.0 {
                    (at - start_at).max(0.0)
                } else {
                    0.0
                };
                item.insert("elapsedMs", JsValue::Number(elapsed));
                item
            })
            .collect();
        let mut out = journal.clone();
        out.insert("merged", JsValue::Bool(true));
        out.insert("timeline", JsValue::Array(timeline.clone()));
        out.insert("entries", JsValue::Array(timeline));
        out.insert("summary", summary);
        emit_success(args, sub, &out);
        return Ok(0);
    }
    if events.is_empty() {
        print_text(args, "(没有 journal 记录)");
        for line in diagnostic::format_debug_journal_lines(&journal) {
            print_text(args, &line);
        }
        return Ok(0);
    }
    if merged {
        let start_at = js_number(events[0].get("at").unwrap_or(&JsValue::Undefined));
        let rows: Vec<Vec<String>> = events
            .iter()
            .map(|event| {
                let at = js_number(event.get("at").unwrap_or(&JsValue::Undefined));
                let elapsed = if start_at != 0.0 {
                    (at - start_at).max(0.0)
                } else {
                    /* startAt 0 → all zero */
                    0.0
                };
                vec![
                    format!("+{}ms", format_number(elapsed)),
                    js_text(event.get("type")),
                    strip_first_token(&local::format_journal_event(event)),
                ]
            })
            .collect();
        print_text(
            args,
            &crate::format::render_table(&["elapsed", "type", "event"], &rows),
        );
        let counts = journal.get("counts").cloned().unwrap_or(JsValue::Null);
        print_text(
            args,
            &format!(
                "合计 {} 条（debug={} operation={} request={} console={}）",
                js_text(journal.get("counts").and_then(|value| value.get("total"))),
                js_text(counts.get("debug")),
                js_text(counts.get("operation")),
                js_text(counts.get("request")),
                js_text(counts.get("console"))
            ),
        );
        for line in diagnostic::format_debug_journal_lines(&journal) {
            print_text(args, &line);
        }
        return Ok(0);
    }
    for event in &events {
        print_text(args, &local::format_journal_event(event));
    }
    if matches!(journal.get("truncated"), Some(JsValue::Bool(true))) {
        print_text(
            args,
            &format!(
                "（已截断，共 {} 条）",
                js_text(journal.get("counts").and_then(|value| value.get("total")))
            ),
        );
    }
    for line in diagnostic::format_debug_journal_lines(&journal) {
        print_text(args, &line);
    }
    Ok(0)
}

fn cmd_history(args: &Args) -> Result<i32, ArgError> {
    let sub = "history";
    let timeout = timeout_ms!(args, sub);
    let body = match call_checked(args, sub, "debug.history", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let list = array_of(result_of(&body).get("history"));
    if list.is_empty() {
        print_text(args, "(没有调试历史)");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|item| {
            let id = text_or(item.get("id"), "");
            let short: String = id.chars().take(8).collect();
            let started = js_number(item.get("startedAt").unwrap_or(&JsValue::Undefined));
            vec![
                short,
                text_or(item.get("name"), ""),
                item.get("requests")
                    .filter(|value| value.truthy())
                    .map(js_string)
                    .unwrap_or_else(|| "0".to_string()),
                item.get("console")
                    .filter(|value| value.truthy())
                    .map(js_string)
                    .unwrap_or_else(|| "0".to_string()),
                util::format_time(started),
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(&["id", "name", "requests", "console", "started"], &rows),
    );
    Ok(0)
}

// ---------------------------------------------------------------------------
// HAR / export / archives / query
// ---------------------------------------------------------------------------

fn cmd_har(args: &Args) -> Result<i32, ArgError> {
    let sub = "har";
    let timeout = timeout_ms!(args, sub);
    let target = match assert_usable_out(args.flags.text("output").unwrap_or(""), "--output") {
        Ok(target) => target,
        Err(error) => return Ok(fail_arg(args, sub, error)),
    };
    let snapshot_body =
        match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
            Ok(body) => body,
            Err(code) => return Ok(code),
        };
    let snapshot = result_of(&snapshot_body);
    let limit = match args.flags.text("limit") {
        Some(raw) => {
            let number = js_number(&JsValue::String(raw.to_string()));
            let number = if number.is_finite() { number } else { 100.0 };
            number.clamp(1.0, 500.0) as usize
        }
        None => 100,
    };
    let requests: Vec<JsValue> = array_of(snapshot.get("requests"))
        .into_iter()
        .take(limit)
        .collect();
    let mut details: Vec<JsValue> = Vec::new();
    for request in &requests {
        let id = js_number(request.get("id").unwrap_or(&JsValue::Undefined));
        let params = with_session(args, object(vec![("id", JsValue::Number(id))]));
        if let Ok(detail) = call_rpc("debug.request", &params, timeout) {
            if detail.get("ok").and_then(JsValue::as_bool) == Some(true) {
                if let Some(result) = detail.get("result").filter(|value| is_object(Some(value))) {
                    details.push(result.clone());
                }
            }
        }
    }
    let context = snapshot.get("context");
    let options = har::HarOptions {
        page_url: context
            .and_then(|value| value.get("url"))
            .map(|value| text_or(Some(value), ""))
            .unwrap_or_default(),
        page_title: context
            .and_then(|value| value.get("title"))
            .map(|value| text_or(Some(value), ""))
            .unwrap_or_default(),
        ..har::HarOptions::default()
    };
    let har_value = har::build_har(&details, &options);
    let mut content = to_pretty(&har_value);
    content.push('\n');
    if let Err(error) = write_file_atomic(&target, &content) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let entries = array_of(har_value.get("log").and_then(|value| value.get("entries"))).len();
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("path", s(target.display().to_string())),
                ("entries", JsValue::Number(entries as f64)),
                (
                    "bytes",
                    JsValue::Number(to_compact(&har_value).len() as f64),
                ),
            ]),
        );
        return Ok(0);
    }
    print_text(
        args,
        &format!("已导出 HAR：{}（{entries} 条）", target.display()),
    );
    Ok(0)
}

fn cmd_har_import(args: &Args) -> Result<i32, ArgError> {
    let sub = "har-import";
    let file = match args
        .command_args()
        .get(1)
        .cloned()
        .or_else(|| args.flags.text("file").map(str::to_string))
    {
        Some(file) if !file.is_empty() => file,
        _ => {
            return Ok(fail_arg(
                args,
                sub,
                ArgError::new("debug har-import 需要 <har.json>"),
            ))
        }
    };
    let output = args.flags.text("output").unwrap_or("");
    let target = match assert_usable_out(output, "--output") {
        Ok(target) => target,
        Err(error) => return Ok(fail_arg(args, sub, error)),
    };
    let path = resolve_path(&file);
    let text = match util::read_text(&path) {
        Ok(text) => text,
        Err(error) => {
            return Ok(fail_arg(
                args,
                sub,
                ArgError::new(format!("HAR 不是合法 JSON：{error}")),
            ))
        }
    };
    let har_value = match util::parse_json(&text) {
        Ok(value) => value,
        Err(error) => {
            return Ok(fail_arg(
                args,
                sub,
                ArgError::new(format!("HAR 不是合法 JSON：{error}")),
            ))
        }
    };
    let name = args.flags.text("name").unwrap_or("");
    let session = args.flags.text("session").unwrap_or("");
    let archive = har::import_har(&har_value, name, session, now_ms());
    let mut content = to_pretty(&archive);
    content.push('\n');
    if let Err(error) = write_file_atomic(&target, &content) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let requests = count(
        archive
            .get("summary")
            .and_then(|value| value.get("requests")),
    );
    let id = text_or(archive.get("id"), "");
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("path", s(target.display().to_string())),
                ("id", s(id)),
                ("requests", JsValue::Number(requests)),
            ]),
        );
        return Ok(0);
    }
    print_text(
        args,
        &format!(
            "已导入 HAR：{}（{} 请求）",
            target.display(),
            format_number(requests)
        ),
    );
    Ok(0)
}

fn cmd_ws(args: &Args) -> Result<i32, ArgError> {
    let sub = "ws";
    let timeout = timeout_ms!(args, sub);
    let output = args.flags.text("output").filter(|value| !value.is_empty());
    let target = match output {
        Some(raw) => match assert_usable_out(raw, "--output") {
            Ok(target) => Some(target),
            Err(error) => return Ok(fail_arg(args, sub, error)),
        },
        None => None,
    };
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let sockets = array_of(
        result
            .get("websockets")
            .and_then(|value| value.get("sockets")),
    );
    let total_raw = result
        .get("websockets")
        .and_then(|value| value.get("total"))
        .map(|value| js_number(value))
        .unwrap_or(f64::NAN);
    let total = if total_raw.is_finite() && total_raw != 0.0 {
        total_raw
    } else {
        sockets.len() as f64
    };
    if let Some(target) = &target {
        let payload = object(vec![
            ("total", JsValue::Number(total)),
            ("sockets", JsValue::Array(sockets.clone())),
        ]);
        let mut content = to_pretty(&payload);
        content.push('\n');
        if let Err(error) = write_file_atomic(target, &content) {
            eprintln!("意外错误：{error}");
            return Ok(1);
        }
    }
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("total", JsValue::Number(total)),
                ("sockets", JsValue::Array(sockets)),
            ]),
        );
        return Ok(0);
    }
    if total == 0.0 {
        print_text(args, "(没有 WebSocket 帧)");
        return Ok(0);
    }
    print_text(args, &format!("WebSocket {} 个：", format_number(total)));
    let frame_limit = match args.flags.text("limit") {
        Some(raw) => {
            let value = js_number(&JsValue::String(raw.to_string()));
            if value.is_finite() && value != 0.0 {
                value as usize
            } else {
                20
            }
        }
        None => 20,
    };
    for socket in &sockets {
        let mut line = format!(
            "  #{} {}",
            js_text(socket.get("id")),
            js_text(socket.get("url"))
        );
        if matches!(socket.get("closed"), Some(JsValue::Bool(true))) {
            line.push_str(" [closed]");
        }
        if let Some(error) = socket.get("error").filter(|value| value.truthy()) {
            line.push_str(&format!(" error={}", js_string(error)));
        }
        print_text(args, &line);
        let frames = array_of(socket.get("frames"));
        for frame in frames.iter().take(frame_limit) {
            let payload = text_or(frame.get("payload"), "");
            print_text(
                args,
                &format!(
                    "    {} {} {}",
                    js_text(frame.get("direction")),
                    match frame.get("opcode").filter(|value| !value.is_nullish()) {
                        Some(value) => js_string(value),
                        None => "?".to_string(),
                    },
                    slice_utf16(&payload, 0, 200)
                ),
            );
        }
    }
    Ok(0)
}

fn cmd_export(args: &Args) -> Result<i32, ArgError> {
    let sub = "export";
    let timeout = timeout_ms!(args, sub);
    let target = match assert_usable_out(args.flags.text("output").unwrap_or(""), "--output") {
        Ok(target) => target,
        Err(error) => return Ok(fail_arg(args, sub, error)),
    };
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let result = result_of(&body);
    let content = to_pretty(&result);
    if let Err(error) = write_file_atomic(&target, &content) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let bytes = content.len() as f64;
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("path", s(target.display().to_string())),
                ("bytes", JsValue::Number(bytes)),
            ]),
        );
        return Ok(0);
    }
    print_text(args, &format!("已导出调试数据：{}", target.display()));
    Ok(0)
}

fn cmd_archive(args: &Args) -> Result<i32, ArgError> {
    let sub = "archive";
    let timeout = timeout_ms!(args, sub);
    let target = match assert_usable_out(args.flags.text("output").unwrap_or(""), "--output") {
        Ok(target) => target,
        Err(error) => return Ok(fail_arg(args, sub, error)),
    };
    let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    let snapshot = result_of(&body);
    let options = local::ArchiveOptions {
        id: args.flags.text("name").unwrap_or("").to_string(),
        session: args.flags.text("session").unwrap_or("").to_string(),
        now: None,
        ttl_ms: None,
        max_requests: int_flag!(args, sub, "max-requests", 1).map(|value| value as f64),
        max_console: int_flag!(args, sub, "max-console", 1).map(|value| value as f64),
        max_bytes: int_flag!(args, sub, "max-bytes", 1).map(|value| value as f64),
    };
    let archive = local::build_debug_archive(&snapshot, &options);
    let summary = diagnostic::summarize_debug_archive(&archive);
    let mut content = to_pretty(&archive);
    content.push('\n');
    if let Err(error) = write_file_atomic(&target, &content) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let dir = target
        .parent()
        .map(|path| path.to_path_buf())
        .unwrap_or_default();
    if let Err(error) = local::update_archive_index(&dir, &archive, now_ms()) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let archive_summary = archive.get("summary").cloned().unwrap_or(JsValue::Null);
    let coverage = archive.get("coverage").cloned().unwrap_or(JsValue::Null);
    let gaps = archive
        .get("gaps")
        .cloned()
        .unwrap_or(JsValue::Array(Vec::new()));
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("path", s(target.display().to_string())),
                ("id", archive.get("id").cloned().unwrap_or(JsValue::Null)),
                (
                    "requests",
                    archive_summary
                        .get("requests")
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                (
                    "console",
                    archive_summary
                        .get("console")
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                (
                    "bytes",
                    archive_summary
                        .get("bytes")
                        .cloned()
                        .unwrap_or(JsValue::Null),
                ),
                ("coverage", coverage),
                ("gaps", gaps),
                ("summary", summary),
            ]),
        );
        return Ok(0);
    }
    let requests = count(archive_summary.get("requests"));
    let bytes = count(archive_summary.get("bytes"));
    print_text(
        args,
        &format!(
            "已归档调试数据：{}（{} 请求 / {}）",
            target.display(),
            format_number(requests),
            format_bytes(bytes)
        ),
    );
    let complete = coverage
        .get("complete")
        .is_some_and(|value| matches!(value, JsValue::Bool(true)));
    if !complete {
        let gaps_text = array_of(Some(&gaps))
            .iter()
            .map(|gap| {
                let mut text = format!(
                    "{}:{}",
                    js_text(gap.get("kind")),
                    js_text(gap.get("reason"))
                );
                if let Some(count_value) = gap.get("count").filter(|value| !value.is_nullish()) {
                    text.push_str(&format!("×{}", js_string(count_value)));
                }
                text
            })
            .collect::<Vec<_>>()
            .join("，");
        print_text(args, &format!("覆盖不完整：{gaps_text}"));
    }
    for line in diagnostic::format_debug_archive_lines(&archive) {
        print_text(args, &line);
    }
    Ok(0)
}

fn cmd_archives(args: &Args) -> Result<i32, ArgError> {
    let sub = "archives";
    let timeout = timeout_ms!(args, sub);
    let _ = timeout;
    let dir_raw = args.flags.text("dir").unwrap_or("");
    let dir = resolve_path(dir_raw);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => {
            return Ok(fail_arg(
                args,
                sub,
                ArgError::new(format!("目录不可读：{}", dir.display())),
            ))
        }
    };
    let mut files: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.to_ascii_lowercase().ends_with(".json") {
            files.push(name);
        }
    }
    let mut index = local::ArchiveIndex::new(None);
    let mut file_by_id: Vec<(String, String)> = Vec::new();
    for name in &files {
        let path = dir.join(name);
        let Ok(archive) = read_json_file(&path) else {
            continue;
        };
        if let Some(id) = archive.get("id").filter(|value| value.truthy()) {
            let id = js_string(id);
            index.add(&archive);
            if let Some(slot) = file_by_id.iter_mut().find(|(key, _)| *key == id) {
                slot.1 = path.display().to_string();
            } else {
                file_by_id.push((id, path.display().to_string()));
            }
        }
    }
    let now = now_ms();
    if args.flags.enabled("prune") {
        for name in &files {
            let path = dir.join(name);
            let Ok(archive) = read_json_file(&path) else {
                continue;
            };
            let Some(expires) = archive.get("expiresAt").filter(|value| value.truthy()) else {
                continue;
            };
            if let Some(expires_at) = parse_time(Some(expires)) {
                if expires_at <= now {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        index.prune(now);
    }
    let max = int_flag!(args, sub, "max", 1);
    if let Some(max) = max {
        let ordered: Vec<JsValue> = index
            .list(now, false)
            .iter()
            .map(local::archive_summary)
            .collect();
        for entry in ordered.iter().skip(max.max(1) as usize) {
            let id = text_or(entry.get("id"), "");
            if let Some((_, file)) = file_by_id.iter().find(|(key, _)| *key == id) {
                let _ = std::fs::remove_file(file);
            }
        }
    }
    let entries: Vec<JsValue> = index
        .list(now, false)
        .iter()
        .map(local::archive_summary)
        .collect();
    let stats = index.stats(now);
    let summary = diagnostic::summarize_debug_archives(&entries, &stats);
    if args.json {
        emit_success(
            args,
            sub,
            &object(vec![
                ("dir", s(dir.display().to_string())),
                ("stats", stats),
                ("entries", JsValue::Array(entries)),
                ("summary", summary),
            ]),
        );
        return Ok(0);
    }
    if entries.is_empty() {
        print_text(args, "(没有有效归档)");
        for line in diagnostic::format_debug_archives_lines(&entries, &stats) {
            print_text(args, &line);
        }
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = entries
        .iter()
        .map(|entry| {
            let id = text_or(entry.get("id"), "");
            let short: String = id.chars().take(20).collect();
            let created = text_or(entry.get("createdAt"), "");
            let created_short: String = created.chars().take(19).collect();
            vec![
                short,
                js_text(entry.get("requests")),
                js_text(entry.get("console")),
                js_text(entry.get("bytes")),
                if matches!(entry.get("complete"), Some(JsValue::Bool(true))) {
                    "yes".to_string()
                } else {
                    "no".to_string()
                },
                created_short,
                truncate_text(&text_or(entry.get("url"), ""), 40),
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(
            &[
                "id",
                "requests",
                "console",
                "bytes",
                "complete",
                "createdAt",
                "url",
            ],
            &rows,
        ),
    );
    for line in diagnostic::format_debug_archives_lines(&entries, &stats) {
        print_text(args, &line);
    }
    Ok(0)
}

fn query_filters(args: &Args, dir_mode: bool) -> local::QueryFilters {
    let url = if dir_mode {
        // `String(flags.filter || flags.url || '')`
        match args.flags.text("filter").filter(|value| !value.is_empty()) {
            Some(value) => value.to_string(),
            None => args.flags.text("url").unwrap_or("").to_string(),
        }
    } else {
        args.flags
            .text("filter")
            .filter(|value| !value.is_empty())
            .or_else(|| args.flags.text("url").filter(|value| !value.is_empty()))
            .unwrap_or("")
            .to_string()
    };
    local::QueryFilters {
        url,
        method: args.flags.text("method").unwrap_or("").to_ascii_uppercase(),
        status: args
            .flags
            .text("status")
            .map(|raw| js_number(&JsValue::String(raw.to_string()))),
        min_duration: args
            .flags
            .text("min-duration")
            .map(|raw| js_number(&JsValue::String(raw.to_string()))),
        kind: args.flags.text("kind").unwrap_or("").to_string(),
        limit: match args.flags.text("limit") {
            Some(raw) => {
                let value = js_number(&JsValue::String(raw.to_string()));
                if value.is_finite() && value >= 1.0 {
                    value
                } else {
                    100.0
                }
            }
            None => 100.0,
        },
    }
}

fn cmd_query(args: &Args) -> Result<i32, ArgError> {
    let sub = "query";
    let timeout = timeout_ms!(args, sub);
    let _ = timeout;
    if let Some(dir_raw) = args.flags.text("dir").filter(|value| !value.is_empty()) {
        let dir = resolve_path(dir_raw);
        let read = match std::fs::read_dir(&dir) {
            Ok(read) => read,
            Err(_) => {
                return Ok(fail_arg(
                    args,
                    sub,
                    ArgError::new(format!("目录不可读：{}", dir.display())),
                ))
            }
        };
        let mut files: Vec<String> = Vec::new();
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".json") {
                files.push(name);
            }
        }
        let filters = query_filters(args, true);
        let mut all: Vec<JsValue> = Vec::new();
        for name in &files {
            let path = dir.join(name);
            let Ok(archive) = read_json_file(&path) else {
                continue;
            };
            if !archive
                .get("requests")
                .is_some_and(|value| value.is_array())
            {
                continue;
            }
            let archive_label = match archive.get("id").filter(|value| value.truthy()) {
                Some(id) => js_string(id),
                None => name.clone(),
            };
            for entry in local::query_archive(&archive, &filters) {
                let mut item = object(vec![("archive", s(archive_label.clone()))]);
                if is_object(Some(&entry)) {
                    for (key, value) in js_entries(&entry) {
                        item.insert(key, value);
                    }
                }
                all.push(item);
            }
        }
        if args.json {
            emit_success(
                args,
                sub,
                &object(vec![
                    ("matched", JsValue::Number(all.len() as f64)),
                    ("entries", JsValue::Array(all)),
                ]),
            );
            return Ok(0);
        }
        print_text(
            args,
            &format!("命中 {} 条（目录 {}）", all.len(), dir.display()),
        );
        for entry in all.iter().take(50) {
            let status = match entry.get("status") {
                None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                Some(value) => js_string(value),
            };
            print_text(
                args,
                &format!(
                    "{}  {} {}  {}",
                    js_text(entry.get("archive")),
                    js_text(entry.get("method")),
                    js_text(entry.get("url")),
                    status
                ),
            );
        }
        return Ok(0);
    }
    let file = match args
        .flags
        .text("file")
        .map(str::to_string)
        .or_else(|| args.command_args().get(1).cloned())
    {
        Some(file) if !file.is_empty() => file,
        _ => {
            return Ok(fail_arg(
                args,
                sub,
                ArgError::new("debug query 需要 --file <debug-export.json>"),
            ))
        }
    };
    let target = resolve_path(&file);
    let snapshot = match read_json_file(&target) {
        Ok(value) => value,
        Err(error) => {
            return Ok(fail_bridge(
                args,
                sub,
                "E_BAD_JSON",
                &format!("读取调试归档失败：{error}"),
            ))
        }
    };
    let all = array_of(snapshot.get("requests"));
    let filters = query_filters(args, false);
    let entries = local::filter_debug_requests(&all, &filters);
    let result = object(vec![
        ("file", s(target.display().to_string())),
        ("total", JsValue::Number(all.len() as f64)),
        ("matched", JsValue::Number(entries.len() as f64)),
        ("entries", JsValue::Array(entries.clone())),
    ]);
    if args.json {
        emit_success(args, sub, &result);
        return Ok(0);
    }
    if entries.is_empty() {
        print_text(args, "(归档里没有匹配的请求)");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = entries
        .iter()
        .map(|entry| {
            vec![
                text_or(entry.get("id"), ""),
                text_or(entry.get("method"), ""),
                match entry.get("status") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                    Some(value) => js_string(value),
                },
                match entry.get("durationMs") {
                    None | Some(JsValue::Null) | Some(JsValue::Undefined) => String::new(),
                    Some(value) => js_string(value),
                },
                truncate_text(&text_or(entry.get("url"), ""), 100),
            ]
        })
        .collect();
    print_text(
        args,
        &crate::format::render_table(&["id", "method", "status", "ms", "url"], &rows),
    );
    Ok(0)
}

// ---------------------------------------------------------------------------
// Evidence / analyze
// ---------------------------------------------------------------------------

fn cmd_evidence(args: &Args) -> Result<i32, ArgError> {
    let sub = "evidence";
    let timeout = timeout_ms!(args, sub);
    let output = args.flags.text("output").filter(|value| !value.is_empty());
    let target = match output {
        Some(raw) => match assert_usable_out(raw, "--output") {
            Ok(target) => Some(target),
            Err(error) => return Ok(fail_arg(args, sub, error)),
        },
        None => None,
    };
    let mut operations: Vec<JsValue> = Vec::new();
    let snapshot = if let Some(file) = args.flags.text("file").filter(|value| !value.is_empty()) {
        let path = resolve_path(file);
        match read_json_file(&path) {
            Ok(value) => value,
            Err(error) => {
                return Ok(fail_arg(
                    args,
                    sub,
                    ArgError::new(format!("无法读取证据文件：{error}")),
                ))
            }
        }
    } else {
        let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
            Ok(body) => body,
            Err(code) => return Ok(code),
        };
        let ops_params = with_session(args, object(vec![("limit", JsValue::Number(100.0))]));
        operations = match call_rpc("operations.list", &ops_params, timeout) {
            Ok(ops) if ops.get("ok").and_then(JsValue::as_bool) == Some(true) => {
                array_of(ops.get("result").and_then(|value| value.get("entries")))
            }
            _ => Vec::new(),
        };
        result_of(&body)
    };
    let session = args.flags.text("session").unwrap_or("");
    let mut evidence = local::build_debug_evidence(&snapshot, session, now_ms(), &operations);
    if let Some(target) = &target {
        let mut content = to_pretty(&evidence);
        content.push('\n');
        if let Err(error) = write_file_atomic(target, &content) {
            eprintln!("意外错误：{error}");
            return Ok(1);
        }
        evidence.insert("path", s(target.display().to_string()));
    }
    let summary = diagnostic::summarize_debug_evidence(&evidence);
    if args.json {
        let mut result = evidence.clone();
        result.insert("summary", summary);
        emit_success(args, sub, &result);
        return Ok(0);
    }
    let counts = evidence.get("counts").cloned().unwrap_or(JsValue::Null);
    let page = evidence.get("page").cloned().unwrap_or(JsValue::Null);
    print_text(
        args,
        &format!(
            "证据包：{} 请求 / {} 控制台 / {}",
            js_text(counts.get("requests")),
            js_text(counts.get("console")),
            js_text(page.get("url"))
        ),
    );
    let requests_sha = evidence
        .get("integrity")
        .and_then(|value| value.get("requestsSha256"))
        .map(js_string)
        .unwrap_or_default();
    let short: String = requests_sha.chars().take(16).collect();
    print_text(args, &format!("requestsSha256 {short}…"));
    for line in diagnostic::format_debug_evidence_lines(&evidence) {
        print_text(args, &line);
    }
    Ok(0)
}

fn cmd_analyze(args: &Args) -> Result<i32, ArgError> {
    let sub = "analyze";
    let timeout = timeout_ms!(args, sub);
    let snapshot = if let Some(file) = args.flags.text("file").filter(|value| !value.is_empty()) {
        let path = resolve_path(file);
        match read_json_file(&path) {
            Ok(value) => value,
            Err(error) => {
                return Ok(fail_arg(
                    args,
                    sub,
                    ArgError::new(format!("无法读取分析文件：{error}")),
                ))
            }
        }
    } else {
        let body = match call_checked(args, sub, "debug.current", &session_params(args), timeout) {
            Ok(body) => body,
            Err(code) => return Ok(code),
        };
        result_of(&body)
    };
    let slow_ms = match args.flags.text("min-duration") {
        Some(raw) => js_number(&JsValue::String(raw.to_string())),
        None => 500.0,
    };
    let analysis = local::analyze_debug_capture(&snapshot, slow_ms, 10.0);
    let summary = diagnostic::summarize_debug_analyze(&analysis);
    if args.json {
        let mut result = analysis.clone();
        result.insert("summary", summary);
        emit_success(args, sub, &result);
        return Ok(0);
    }
    let counts = analysis.get("counts").cloned().unwrap_or(JsValue::Null);
    print_text(
        args,
        &format!(
            "请求 {} / 控制台 {}",
            js_text(counts.get("requests")),
            js_text(counts.get("console"))
        ),
    );
    let status_text = js_entries(analysis.get("status").unwrap_or(&JsValue::Null))
        .into_iter()
        .map(|(key, value)| format!("{key}×{}", js_string(&value)))
        .collect::<Vec<_>>()
        .join(" ");
    print_text(args, &format!("状态：{status_text}"));
    let kinds = analysis.get("kinds").cloned().unwrap_or(JsValue::Null);
    print_text(
        args,
        &format!(
            "分类：business={} resource={} extension={}",
            js_text(kinds.get("business")),
            js_text(kinds.get("resource")),
            js_text(kinds.get("extension"))
        ),
    );
    if !array_of(analysis.get("slow")).is_empty() {
        print_text(
            args,
            &format!("慢请求：{}", array_of(analysis.get("slow")).len()),
        );
    }
    if !array_of(analysis.get("errors")).is_empty() {
        print_text(
            args,
            &format!("错误：{}", array_of(analysis.get("errors")).len()),
        );
    }
    if !array_of(analysis.get("duplicates")).is_empty() {
        print_text(
            args,
            &format!("重复 URL：{}", array_of(analysis.get("duplicates")).len()),
        );
    }
    for line in diagnostic::format_debug_analyze_lines(&analysis) {
        print_text(args, &line);
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// fetch_probe / replay
// ---------------------------------------------------------------------------

fn cmd_fetch_probe(args: &Args) -> Result<i32, ArgError> {
    let sub = "fetch_probe";
    let timeout = timeout_ms!(args, sub);
    let mut params = session_params(args);
    let ms = int_flag!(args, sub, "ms", 200);
    if let Some(ms) = ms {
        params.insert("ms", JsValue::Number(ms as f64));
    }
    let window_ms = ms.unwrap_or(1500);
    let timeout = timeout.max((window_ms as u64).saturating_add(8000));
    let body = match call_checked(args, sub, "debug.fetch_probe", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let result = result_of(&body);
    print_text(
        args,
        &format!(
            "Fetch 拦截事件：{} 个（窗口 {}ms）",
            js_text(result.get("paused").filter(|value| value.truthy())),
            js_text(result.get("windowMs").filter(|value| value.truthy())),
        ),
    );
    for url in array_of(result.get("urls")) {
        print_text(args, &format!("  {}", js_string(&url)));
    }
    if let Some(error) = result.get("error").filter(|value| value.truthy()) {
        print_text(args, &format!("错误：{}", js_string(error)));
    }
    Ok(0)
}

fn cmd_replay(args: &Args) -> Result<i32, ArgError> {
    let sub = "replay";
    let timeout = timeout_ms!(args, sub).max(120_000);
    if let Some(file) = args.flags.text("replay-file") {
        let path = resolve_path(file);
        let text = match util::read_text(&path) {
            Ok(text) => text,
            Err(error) => {
                return Ok(fail_arg(
                    args,
                    sub,
                    ArgError::new(format!("HAR 不是合法 JSON：{error}")),
                ))
            }
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let har_value = match util::parse_json(text) {
            Ok(value) => value,
            Err(error) => {
                return Ok(fail_arg(
                    args,
                    sub,
                    ArgError::new(format!("HAR 不是合法 JSON：{error}")),
                ))
            }
        };
        let entries = har::parse_har_replay_entries(&har_value);
        if entries.is_empty() {
            return Ok(fail_arg(args, sub, ArgError::new("HAR 没有可重放请求")));
        }
        // The JavaScript call passes `{url: flags.url}` while the finder reads
        // `urlContains`, so `--url` is ignored here and the first entry wins.
        let entry = match har::find_har_replay_entry(&entries, None, "") {
            Some(entry) => entry,
            None => return Ok(fail_arg(args, sub, ArgError::new("没有匹配的 HAR 请求"))),
        };
        let mut request = object(vec![
            ("url", entry.get("url").cloned().unwrap_or_else(|| s(""))),
            (
                "method",
                entry.get("method").cloned().unwrap_or_else(|| s("GET")),
            ),
            (
                "headers",
                entry
                    .get("headers")
                    .cloned()
                    .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new())),
            ),
        ]);
        if let Some(body) = entry.get("body").filter(|value| !value.is_nullish()) {
            request.insert("body", body.clone());
        }
        let params = with_session(
            args,
            object(vec![
                ("request", request),
                (
                    "id",
                    entry.get("index").cloned().unwrap_or(JsValue::Number(0.0)),
                ),
            ]),
        );
        let body = match call_checked(args, sub, "network.replay", &params, timeout) {
            Ok(body) => body,
            Err(code) => return Ok(code),
        };
        if args.json {
            emit_body(args, sub, &body);
            return Ok(0);
        }
        let result = result_of(&body);
        print_text(
            args,
            &format!(
                "HTTP {}（{}ms）",
                result
                    .get("status")
                    .filter(|value| value.truthy())
                    .map(js_string)
                    .unwrap_or_else(|| "?".to_string()),
                result
                    .get("durationMs")
                    .filter(|value| value.truthy())
                    .map(js_string)
                    .unwrap_or_else(|| "0".to_string())
            ),
        );
        return Ok(0);
    }
    let id = match require_pos(args, sub, 1, "缺少参数 <id>") {
        Ok(value) => value,
        Err(code) => return Ok(code),
    };
    let params = with_session(
        args,
        object(vec![(
            "id",
            JsValue::Number(js_number(&JsValue::String(id.clone()))),
        )]),
    );
    let body = match call_checked(args, sub, "network.replay", &params, timeout) {
        Ok(body) => body,
        Err(code) => return Ok(code),
    };
    if args.json {
        emit_body(args, sub, &body);
        return Ok(0);
    }
    let result = result_of(&body);
    print_text(
        args,
        &format!(
            "HTTP {}（{}ms）",
            js_text(result.get("status")),
            result
                .get("durationMs")
                .filter(|value| value.truthy())
                .map(js_string)
                .unwrap_or_else(|| "0".to_string())
        ),
    );
    print_text(args, &truncate_text(&text_or(result.get("body"), ""), 2000));
    Ok(0)
}

// ---------------------------------------------------------------------------
// Shared HAR replay for `network replay-har` (inspect group delegates here)
// ---------------------------------------------------------------------------

/// The JavaScript `network` command carries `command: "network"` but no
/// `subcommand` in its `--json` envelopes. Reuse the shared builders and drop
/// any subcommand they would add.
fn network_envelope(text: String) -> String {
    text.replace(",\"subcommand\":\"replay-har\"", "")
}

fn network_args(args: &Args) -> JsValue {
    let mut params = with_session(args, JsValue::object(Vec::<(String, JsValue)>::new()));
    if let Some(raw) = args.flags.text("tab-id") {
        if let Ok(tab_id) = raw.trim().parse::<i64>() {
            params.insert("tabId", JsValue::Number(tab_id as f64));
        }
    }
    params
}

fn replay_request(entry: &JsValue) -> JsValue {
    let mut request = object(vec![
        ("url", entry.get("url").cloned().unwrap_or_else(|| s(""))),
        (
            "method",
            entry.get("method").cloned().unwrap_or_else(|| s("GET")),
        ),
        (
            "headers",
            entry
                .get("headers")
                .cloned()
                .unwrap_or_else(|| JsValue::object(Vec::<(String, JsValue)>::new())),
        ),
    ]);
    if let Some(body) = entry.get("body").filter(|value| !value.is_nullish()) {
        request.insert("body", body.clone());
    }
    request
}

/// `bridge network replay-har <har.json>`: replay one HAR entry, or all of them
/// with `--all`. Shares HAR parsing/finding with `debug replay --replay-file`.
pub fn network_replay_har(args: &Args) -> Result<i32, ArgError> {
    let file = common::require_positional(args, 1, "缺少参数 <har.json>")?;
    let path = resolve_path(&file);
    let text = match util::read_text(&path) {
        Ok(text) => text,
        Err(error) => {
            return Ok(network_arg_failure(
                args,
                ArgError::new(format!("HAR 不是合法 JSON：{error}")),
            ))
        }
    };
    let har_value = match util::parse_json(&text) {
        Ok(value) => value,
        Err(error) => {
            return Ok(network_arg_failure(
                args,
                ArgError::new(format!("HAR 不是合法 JSON：{error}")),
            ))
        }
    };
    let entries = har::parse_har_replay_entries(&har_value);
    if entries.is_empty() {
        return Ok(network_arg_failure(
            args,
            ArgError::new("HAR 没有可重放请求"),
        ));
    }
    let index = args
        .flags
        .text("entry")
        .map(|raw| js_number(&JsValue::String(raw.to_string())));
    let url_contains = args.flags.text("filter").unwrap_or("");
    let entry = match har::find_har_replay_entry(&entries, index, url_contains) {
        Some(entry) => entry,
        None => {
            return Ok(network_arg_failure(
                args,
                ArgError::new("没有匹配的 HAR 请求"),
            ))
        }
    };
    let timeout = match args.timeout_ms() {
        Ok(value) => value.max(120_000),
        Err(error) => return Ok(network_arg_failure(args, error)),
    };
    let all = args.flags.enabled("all");
    if all {
        let limit = match args.flags.text("limit") {
            Some(raw) => {
                let value = js_number(&JsValue::String(raw.to_string()));
                let value = if value.is_finite() && value != 0.0 {
                    value
                } else {
                    10.0
                };
                value.clamp(1.0, 50.0) as usize
            }
            None => 10,
        };
        let mut results: Vec<JsValue> = Vec::new();
        for item in entries.iter().take(limit) {
            let mut params = network_args(args);
            params.insert("request", replay_request(item));
            params.insert(
                "id",
                item.get("index").cloned().unwrap_or(JsValue::Number(0.0)),
            );
            match call_rpc("network.replay", &params, timeout) {
                Ok(response) => {
                    let ok = response.get("ok").and_then(JsValue::as_bool) == Some(true);
                    let status = if ok {
                        response
                            .get("result")
                            .and_then(|value| value.get("status"))
                            .cloned()
                            .unwrap_or(JsValue::Null)
                    } else {
                        JsValue::Null
                    };
                    let error = if ok {
                        JsValue::Null
                    } else {
                        response
                            .get("error")
                            .and_then(|value| value.get("code"))
                            .cloned()
                            .unwrap_or(JsValue::Undefined)
                    };
                    results.push(object(vec![
                        (
                            "index",
                            item.get("index").cloned().unwrap_or(JsValue::Number(0.0)),
                        ),
                        ("ok", JsValue::Bool(ok)),
                        ("status", status),
                        ("error", error),
                    ]));
                }
                Err(error) => {
                    if args.json {
                        println!(
                            "{}",
                            network_envelope(envelope::bridge_failure_envelope_opt(
                                "network",
                                None,
                                error.code(),
                                &error.to_string(),
                                ""
                            ))
                        );
                    } else {
                        eprint!(
                            "{}",
                            envelope::bridge_failure_text(error.code(), &error.to_string())
                        );
                    }
                    return Ok(1);
                }
            }
        }
        let result = object(vec![("results", JsValue::Array(results.clone()))]);
        if args.json {
            println!(
                "{}",
                network_envelope(envelope::success_envelope("network", None, &result))
            );
            return Ok(0);
        }
        for item in &results {
            let ok = matches!(item.get("ok"), Some(JsValue::Bool(true)));
            if ok {
                print_text(
                    args,
                    &format!(
                        "#{} HTTP {}",
                        js_text(item.get("index")),
                        js_text(item.get("status"))
                    ),
                );
            } else {
                print_text(
                    args,
                    &format!(
                        "#{} FAIL {}",
                        js_text(item.get("index")),
                        js_text(item.get("error"))
                    ),
                );
            }
        }
        return Ok(0);
    }
    let mut params = network_args(args);
    params.insert("request", replay_request(&entry));
    params.insert(
        "id",
        entry.get("index").cloned().unwrap_or(JsValue::Number(0.0)),
    );
    let body = match call_rpc("network.replay", &params, timeout) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                println!(
                    "{}",
                    network_envelope(envelope::bridge_failure_envelope_opt(
                        "network",
                        None,
                        error.code(),
                        &error.to_string(),
                        ""
                    ))
                );
            } else {
                eprint!(
                    "{}",
                    envelope::bridge_failure_text(error.code(), &error.to_string())
                );
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(JsValue::as_bool) != Some(true) {
        if args.json {
            println!(
                "{}",
                network_envelope(envelope::daemon_failure_envelope(
                    "network", None, &body, ""
                ))
            );
        } else {
            eprint!("{}", envelope::daemon_failure_text(&body));
        }
        return Ok(1);
    }
    if args.json {
        println!(
            "{}",
            network_envelope(envelope::passthrough_envelope("network", None, &body))
        );
        return Ok(0);
    }
    let result = result_of(&body);
    print_text(
        args,
        &format!(
            "HTTP {}（{}ms）",
            js_text(result.get("status")),
            result
                .get("durationMs")
                .filter(|value| value.truthy())
                .map(js_string)
                .unwrap_or_else(|| "0".to_string())
        ),
    );
    print_text(args, &truncate_text(&text_or(result.get("body"), ""), 4000));
    Ok(0)
}

/// Argument failure for `network replay-har` (the JavaScript command has no
/// `command`/`subcommand` in its envelope because it is outside COMMAND_SPECS).
fn network_arg_failure(args: &Args, error: ArgError) -> i32 {
    let info = envelope::FailureInfo {
        code: error.code,
        message: &error.message,
        hint: error.hint.as_deref(),
        usage: error.usage.as_deref(),
    };
    if args.json {
        println!(
            "{}",
            envelope::arg_failure_envelope(Some("network"), None, &info, None)
        );
    }
    eprint!("{}", envelope::arg_failure_text(&info, None));
    2
}

#[cfg(test)]
mod tests;
