//! `media` 命令组：截图 / PDF / 长截图 / 录制 / 视频。
//!
//! 对应 Node `cli/commands/page.mjs`（screenshot/pdf）、`misc.mjs`（longshot.recover）、
//! `video.mjs`（video.*）、`record.mjs`（record.*）。
//!
//! 参数校验对齐 Node：`screenshot`/`pdf` 缺 `--out`、`longshot`/`video`/`record` 缺子命令时，
//! 都在触达 daemon 之前报同样的错误码与文案。
//!
//! `record export` 读取录制并在本机写出 Trace v3 目录（`trace.json` + `states/*.txt`），
//! `--dry-run` 只打印预检计划（不触达 daemon、不写文件）。`record export` 的 Trace 构建、
//! 序列化与目录写入由 `bb-trace` 完成。
//!
//! `video save/merge/split/trim/info` 的本地媒体处理由 `bb-media` 完成（packet 级
//! remux/裁剪/分段/合并/探测，不重编码），本模块的 `video_local` 负责参数、落盘、
//! 输出与错误口径；`video` 的其余 RPC 子命令继续走原有代理路径。

use serde_json::{json, Map, Value};

mod longshot_recovery;
mod video_local;
mod video_recovery;

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

const VIDEO_USAGE: &str = "bridge video 需要子命令：start|stop|status|save|verify|durability|list|prune|discard|recover|info|merge|split|trim";
const RECORD_USAGE: &str = "bridge record 需要子命令：start|stop|status|await|list|export";
const RECORD_USAGE_HINT: &str = "用法：bridge record <子命令>；用 bridge help record 查看每个子命令的参数。";
const RECORD_SUBCOMMANDS_HINT: &str = "可用子命令：start|stop|status|await|list|export。用 bridge help record 查看用法。";
const RECORD_EXPORT_USAGE: &str =
    "bridge record export [<id>] [--out <dir>] [--screenshot] [--session <id>] [--dry-run]";

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "screenshot" => screenshot(args),
        "pdf" => pdf(args),
        "longshot" => longshot(args),
        "video" => video(args),
        "record" => record(args),
        _ => return None,
    })
}

fn screenshot_manual(args: &Args) -> Result<i32, ArgError> {
    let stitch = args.flags.enabled("stitch");
    let out = args.flags.text("out").map(str::to_string);
    if stitch && out.is_none() {
        return Err(ArgError::new("screenshot --stitch 需要 --out <path>"));
    }
    let method = if stitch {
        "screenshot.manual.save"
    } else {
        "screenshot.manual.frame"
    };
    let mut params = serde_json::Map::new();
    crate::commands::common::push_control(args, &mut params);
    let body = match crate::rpc::call(method, &Value::Object(params), args.timeout_ms()?) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("screenshot", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("screenshot", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    let result = body.get("result").cloned().unwrap_or(Value::Null);
    let frames = result.get("frames").and_then(Value::as_u64).unwrap_or(0);
    if !stitch {
        if args.json {
            output::emit_page_success(
                "screenshot",
                &json!({
                    "ok": true,
                    "result": {
                        "frames": frames,
                        "width": result.get("width").cloned().unwrap_or(json!(0)),
                        "height": result.get("height").cloned().unwrap_or(json!(0)),
                    }
                }),
            );
        } else if !args.quiet {
            println!(
                "已拍第 {frames} 帧（{}x{}）：滚动页面后重复执行，最后用 --stitch --out <path> 保存",
                result.get("width").and_then(Value::as_u64).unwrap_or(0),
                result.get("height").and_then(Value::as_u64).unwrap_or(0)
            );
        }
        return Ok(0);
    }
    let out = out.expect("stitch 已检查 --out");
    let target = {
        let raw = std::path::PathBuf::from(&out);
        if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir().unwrap_or_default().join(raw)
        }
    };
    let Some(data_url) = result.get("dataUrl").and_then(Value::as_str) else {
        return Err(ArgError::new("截图拼接结果缺少 dataUrl"));
    };
    let bytes = crate::dataurl::write_data_url(&target.display().to_string(), data_url)
        .map_err(|error| ArgError::new(format!("写截图失败：{error}")))?;
    let mut width = result.get("width").and_then(Value::as_u64).unwrap_or(0);
    let mut height = result.get("height").and_then(Value::as_u64).unwrap_or(0);
    if let Ok(raw) = std::fs::read(&target) {
        if raw.len() >= 24 && raw.starts_with(&[0x89, b'P', b'N', b'G']) {
            width = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]) as u64;
            height = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]) as u64;
        }
    }
    if args.json {
        output::emit_page_success(
            "screenshot",
            &json!({
                "ok": true,
                "result": {
                    "path": target.display().to_string(),
                    "width": width,
                    "height": height,
                    "frames": frames,
                    "bytes": bytes,
                }
            }),
        );
    } else if !args.quiet {
        println!(
            "已保存拼接长图：{}（{width}x{height}，{frames} 帧，{bytes} 字节）",
            target.display()
        );
    }
    Ok(0)
}

fn screenshot(args: &Args) -> Result<i32, ArgError> {
    let mode = args
        .flags
        .text("mode")
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "visible".to_string());
    if mode == "manual" {
        return screenshot_manual(args);
    }
    let Some(out) = args.flags.text("out").map(str::to_string) else {
        return Err(ArgError::new("screenshot 需要 --out <path>"));
    };
    let target = {
        let raw = std::path::PathBuf::from(&out);
        if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir().unwrap_or_default().join(raw)
        }
    };
    let mut params = serde_json::Map::new();
    crate::commands::common::push_control(args, &mut params);
    for (flag, key) in [
        ("format", "format"),
        ("selector", "selector"),
        ("region", "region"),
    ] {
        if let Some(value) = args.flags.text(flag) {
            params.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    if let Some(quality) = args.flags.text("quality") {
        if let Ok(number) = quality.trim().parse::<i64>() {
            params.insert("quality".to_string(), Value::from(number));
        }
    }
    for (flag, key) in [("full-page", "fullPage"), ("annotate", "annotate")] {
        if args.flags.enabled(flag) {
            params.insert(key.to_string(), Value::Bool(true));
        }
    }
    let body = match crate::rpc::call(
        "screenshot",
        &Value::Object(params),
        args.timeout_ms()?,
    ) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("screenshot", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("screenshot", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    let result = body.get("result").cloned().unwrap_or(Value::Null);
    let mut width = result.get("width").and_then(Value::as_u64).unwrap_or(0);
    let mut height = result.get("height").and_then(Value::as_u64).unwrap_or(0);
    let mut bytes = 0_u64;
    if let Some(data_url) = result.get("dataUrl").and_then(Value::as_str) {
        match crate::dataurl::write_data_url(&target.display().to_string(), data_url) {
            Ok(written) => bytes = written as u64,
            Err(error) => {
                let message = format!("截图已生成但写盘失败：{error}");
                if args.json {
                    output::emit_daemon_failure(
                        "screenshot",
                        &serde_json::json!({"ok": false, "error": {"code": "E_ENV", "message": message}}),
                    );
                } else {
                    eprintln!("错误 E_ENV: {message}");
                }
                return Ok(1);
            }
        }
        if let Ok(raw) = std::fs::read(&target) {
            if raw.len() >= 24 && raw.starts_with(&[0x89, b'P', b'N', b'G']) {
                width = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]) as u64;
                height = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]) as u64;
            }
        }
    } else if let Some(path) = result.get("path").and_then(Value::as_str) {
        if let Ok(meta) = std::fs::metadata(path) {
            bytes = meta.len();
        }
    }
    let saved = json!({
        "path": target.display().to_string(),
        "width": width,
        "height": height,
        "bytes": bytes,
    });
    if args.json {
        output::emit_page_success(
            "screenshot",
            &json!({"ok": true, "result": saved}),
        );
    } else if !args.quiet {
        println!(
            "已保存：{}（{}x{}，{} 字节）",
            target.display(),
            width,
            height,
            bytes
        );
    }
    Ok(0)
}

fn pdf(args: &Args) -> Result<i32, ArgError> {
    if args.flags.text("out").is_none() {
        return Err(ArgError::new("pdf 需要 --out <file>"));
    }
    Call::with_control(args, "pdf", "pdf")?
        .text_flag(args, "out", "out")
        .bool_flag(args, "landscape", "landscape")
        .bool_flag(args, "print-background", "printBackground")
        .send_with(args, |body| {
            body.get("result")
                .and_then(|result| result.get("path"))
                .and_then(Value::as_str)
                .map(|path| format!("已保存：{path}"))
                .unwrap_or_else(|| "ok".to_string())
        })
}

fn longshot(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            "bridge longshot 需要子命令：recover",
        ));
    };
    if sub != "recover" {
        return Err(ArgError::with_code(
            "E_BAD_SUBCOMMAND",
            format!("bridge longshot 没有子命令 \"{sub}\""),
        ));
    }
    // 本地恢复：RPC 取回 dataUrl → 本地写 PNG → 分类/警告/下一步摘要；
    // `--dry-run` 只列 longshot.recover + 写 PNG 两步，不触达 daemon。
    if args.flags.enabled("dry-run") {
        return longshot_recovery::run_dry(args);
    }
    longshot_recovery::run(args)
}

fn video(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(
            ArgError::with_code("E_BAD_SUBCOMMAND", VIDEO_USAGE)
                .with_hint("用法：bridge video <子命令>；用 bridge help video 查看每个子命令的参数。"),
        );
    };
    // 本地媒体处理 + 所有子命令的 --dry-run 预检在 video_local；其余 RPC 子命令保持原代理路径。
    if video_local::handles(sub, args) {
        return video_local::run(args, sub);
    }
    // `video recover` 需要把扩展的恢复证据归一成文本/JSON 摘要（只做加法）。
    if sub == "recover" {
        return video_recovery::run(args);
    }
    let method: &'static str = match sub {
        "start" => "video.start",
        "stop" => "video.stop",
        "status" | "durability" => "video.status",
        "list" => "video.list",
        "prune" => "video.prune",
        "recover" => "video.recover",
        "discard" => "video.discard",
        "verify" => "video.verify",
        "fetch" => "video.fetch",
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge video 没有子命令 \"{other}\""),
            ))
        }
    };
    Call::with_control(args, "video", method)?
        .text_flag(args, "recording", "recording")
        .text_flag(args, "quality", "quality")
        .text_flag(args, "encoder", "encoder")
        .duration_flag(args, "duration", "durationMs", 0)?
        .int_flag(args, "max-duration-ms", "maxDurationMs")?
        .int_flag(args, "ttl", "ttlMs")?
        .bool_flag(args, "force-frames", "forceFrames")
        .send_with(args, |body| body.to_string())
}

fn record(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", RECORD_USAGE)
            .with_hint(RECORD_USAGE_HINT)
            .with_usage("bridge record <子命令>"));
    };
    if sub == "await" {
        return record_await(args);
    }
    if sub == "export" {
        return record_export(args);
    }
    let method: &'static str = match sub {
        "start" => "record.start",
        "stop" => "record.stop",
        "status" => "record.status",
        "list" => "record.list",
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge record 没有子命令 \"{other}\""),
            )
            .with_hint(RECORD_SUBCOMMANDS_HINT)
            .with_usage("bridge record <子命令>"));
        }
    };
    Call::with_control(args, "record", method)?
        .text_flag(args, "recording", "recording")
        .text_flag(args, "out", "out")
        .send_with(args, |body| body.to_string())
}

/// `bridge record await`：等待录制结束/落盘；`--timeout` 是本次等待预算（缺省 30s），
/// RPC 超时多留 5s 给 daemon 往返（与 Node `record.mjs` 同口径）。
fn record_await(args: &Args) -> Result<i32, ArgError> {
    let wait_ms = if args.flags.text("timeout").is_some() {
        args.timeout_ms()?
    } else {
        30_000
    };
    Call::with_control(args, "record", "record.await")?
        .insert("timeoutMs", Value::from(wait_ms))
        .text_flag(args, "recording", "recording")
        .set_timeout(wait_ms.saturating_add(5_000))
        .send_with(args, record_await_text)
}

/// 人类可读渲染；与 Node 的四种分支一致（仍在录制 / 找不到 / 已结束 / 没有进行中）。
fn record_await_text(body: &Value) -> String {
    let result = body.get("result").cloned().unwrap_or(Value::Null);
    let number = |value: Option<&Value>| -> String {
        let n = value.and_then(Value::as_f64).unwrap_or(0.0);
        if n.fract() == 0.0 {
            format!("{}", n as i64)
        } else {
            format!("{n}")
        }
    };
    let waited = number(result.get("waitedMs"));
    if result.get("timedOut").and_then(Value::as_bool) == Some(true) {
        return format!("仍在录制：已等待 {waited}ms，录制尚未结束（可延长 --timeout 再等）");
    }
    let id = result
        .get("recording")
        .and_then(|recording| recording.get("id"))
        .and_then(Value::as_str);
    if result.get("found").and_then(Value::as_bool) == Some(false) {
        if let Some(id) = id {
            return format!("没有找到该录制：{id}");
        }
    }
    if result.get("active").and_then(Value::as_bool) == Some(false) {
        if let Some(id) = id {
            let events = number(
                result
                    .get("recording")
                    .and_then(|recording| recording.get("events")),
            );
            return format!("录制已结束：{id}（{events} 条事件，等待 {waited}ms）");
        }
    }
    "(没有进行中的记录)".to_string()
}

// ---------------------------------------------------------------------------
// record export: read a recording over RPC and write a Trace v3 directory
// ---------------------------------------------------------------------------

const RECORD_EXPORT_GLOBALS: [&str; 7] = [
    "json", "quiet", "verbose", "port", "timeout", "help", "dry-run",
];
const RECORD_EXPORT_ALLOWED: [&str; 4] = ["out", "screenshot", "session", "session-scope"];
const RECORD_EXPORT_ALLOWED_LIST: &str = "--dry-run --help --json --out --port --quiet --screenshot --session --session-scope --timeout --verbose";

fn record_export_allowed(name: &str) -> bool {
    RECORD_EXPORT_GLOBALS.contains(&name) || RECORD_EXPORT_ALLOWED.contains(&name)
}

/// Emit an argument failure (JSON envelope + four-part stderr) and return 2.
fn record_arg_failure(
    args: &Args,
    subcommand: Option<&str>,
    failure: &bb_trace::cli::OwnedFailure,
    context_usage: Option<&str>,
) -> i32 {
    let info = failure.info();
    if args.json {
        println!(
            "{}",
            bb_trace::cli::arg_failure_envelope(Some("record"), subcommand, &info, context_usage)
        );
    }
    eprint!("{}", bb_trace::cli::arg_failure_text(&info, context_usage));
    2
}

fn record_bridge_failure(
    args: &Args,
    subcommand: &str,
    code: &str,
    message: &str,
    usage: &str,
) -> i32 {
    if args.json {
        println!(
            "{}",
            bb_trace::cli::bridge_failure_envelope("record", subcommand, code, message, usage)
        );
    }
    if !args.json {
        eprint!("{}", bb_trace::cli::bridge_failure_text(code, message));
    }
    1
}

fn record_session_params(args: &Args) -> Map<String, Value> {
    let mut params = Map::new();
    if let Some(session) = args.flags.text("session") {
        params.insert("session".to_string(), Value::String(session.to_string()));
    } else if let Some(scope) = args.flags.text("session-scope") {
        params.insert(
            "sessionScope".to_string(),
            Value::String(scope.to_string()),
        );
    } else if let Ok(session) = std::env::var("BB_SESSION") {
        if !session.trim().is_empty() {
            params.insert(
                "session".to_string(),
                Value::String(session.trim().to_string()),
            );
        }
    } else if let Ok(scope) = std::env::var("BB_SESSION_SCOPE") {
        if !scope.trim().is_empty() {
            params.insert(
                "sessionScope".to_string(),
                Value::String(scope.trim().to_string()),
            );
        }
    }
    params
}

fn record_session_js(args: &Args) -> bb_trace::JsValue {
    let mut object = bb_trace::JsValue::object(Vec::<(String, bb_trace::JsValue)>::new());
    if let Some(session) = args.flags.text("session") {
        object.insert("session", bb_trace::JsValue::String(session.to_string()));
    } else if let Some(scope) = args.flags.text("session-scope") {
        object.insert(
            "sessionScope",
            bb_trace::JsValue::String(scope.to_string()),
        );
    } else if let Ok(session) = std::env::var("BB_SESSION") {
        if !session.trim().is_empty() {
            object.insert(
                "session",
                bb_trace::JsValue::String(session.trim().to_string()),
            );
        }
    } else if let Ok(scope) = std::env::var("BB_SESSION_SCOPE") {
        if !scope.trim().is_empty() {
            object.insert(
                "sessionScope",
                bb_trace::JsValue::String(scope.trim().to_string()),
            );
        }
    }
    object
}

fn emit_dry_run(args: &Args, command: &str, subcommand: Option<&str>, plan: &bb_trace::dryrun::DryPlan) {
    if args.json {
        println!(
            "{}",
            bb_trace::cli::dry_run_envelope(
                command,
                subcommand,
                &bb_trace::dryrun::dry_run_result(plan)
            )
        );
    } else if !args.quiet {
        for line in bb_trace::dryrun::render_dry_run(plan) {
            println!("{line}");
        }
    }
}

fn record_export_dry_run(args: &Args, cwd: &std::path::Path) -> i32 {
    use bb_trace::dryrun::{dry_run_notes, DryPlan, DryStep, Risk};
    let out_text = args
        .flags
        .text("out")
        .filter(|text| !text.is_empty())
        .unwrap_or("trace");
    let out_dir = bb_trace::record::resolve_path(cwd, out_text);
    let out_dir_text = out_dir.display().to_string();
    let id = args
        .command_args()
        .get(1)
        .map(String::as_str)
        .unwrap_or("");
    let session = record_session_js(args);
    let mut steps: Vec<DryStep> = vec![DryStep::Rpc {
        method: "record.list".to_string(),
        params: session.clone(),
        description: "取出录制列表（export 需要整份事件）".to_string(),
        target: None,
        risk: Risk::ReadOnly,
    }];
    if args.flags.enabled("screenshot") {
        let mut params = session.clone();
        params.insert("fullPage", bb_trace::JsValue::Bool(false));
        steps.push(DryStep::Rpc {
            method: "screenshot".to_string(),
            params,
            description: "导出一张当前页面截图放进 trace".to_string(),
            target: None,
            risk: Risk::ReadOnly,
        });
    }
    steps.push(DryStep::Local {
        action: "write",
        description: format!(
            "写出 Trace v3：trace.json + states/*.txt{}",
            if id.is_empty() {
                "（取最近一条录制）".to_string()
            } else {
                format!("（目标录制 {id}）")
            }
        ),
        paths: vec![out_dir.join("trace.json").display().to_string()],
        target: Some(bb_trace::JsValue::object([
            ("kind", bb_trace::JsValue::String("dir".to_string())),
            ("file", bb_trace::JsValue::String(out_dir_text)),
        ])),
        risk: Risk::LocalWrite,
    });
    let env_session = std::env::var("BB_SESSION").ok();
    let env_scope = std::env::var("BB_SESSION_SCOPE").ok();
    let mut notes = vec!["export 不会删除录制；同一份录制可以重复导出。".to_string()];
    notes.extend(dry_run_notes(
        None,
        args.flags.is_set("session") || args.flags.is_set("session-scope"),
        env_session.as_deref(),
        env_scope.as_deref(),
    ));
    let plan = DryPlan {
        command: "record".to_string(),
        subcommand: Some("export".to_string()),
        steps,
        warnings: Vec::new(),
        confirmations: Vec::new(),
        notes,
    };
    emit_dry_run(args, "record", Some("export"), &plan);
    0
}

fn record_export(args: &Args) -> Result<i32, ArgError> {
    let cwd = std::env::current_dir().unwrap_or_default();
    // Contract: allowed flags, at most one positional, non-empty string flags.
    for name in args.flags.names() {
        if record_export_allowed(name) {
            continue;
        }
        let hint = format!(
            "去掉 `--{name}`，或换用 bridge help record 查看该命令支持的参数。\n  可用参数：{RECORD_EXPORT_ALLOWED_LIST}"
        );
        let failure = bb_trace::cli::OwnedFailure::new(
            "E_UNKNOWN_FLAG",
            format!("`--{name}` 不是 bridge bridge record export 支持的参数"),
        )
        .hint(hint)
        .usage(RECORD_EXPORT_USAGE);
        return Ok(record_arg_failure(args, None, &failure, None));
    }
    let received: Vec<&String> = args.command_args().iter().skip(1).collect();
    if received.len() > 1 {
        let hint = format!(
            "该子命令最多接受 1 个位置参数。\n  用法：{RECORD_EXPORT_USAGE}"
        );
        let failure = bb_trace::cli::OwnedFailure::new(
            "E_ARG_UNEXPECTED",
            format!(
                "多余的参数：{}",
                received[1..]
                    .iter()
                    .map(|item| item.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        )
        .hint(hint)
        .usage(RECORD_EXPORT_USAGE);
        return Ok(record_arg_failure(args, None, &failure, None));
    }
    for name in ["session", "session-scope"] {
        if args.flags.text(name) == Some("") {
            let hint = format!("按用法给一个具体值。\n  用法：{RECORD_EXPORT_USAGE}");
            let failure = bb_trace::cli::OwnedFailure::new(
                "E_ARG_TYPE",
                format!("`--{name}` 需要非空值"),
            )
            .hint(hint)
            .usage(RECORD_EXPORT_USAGE);
            return Ok(record_arg_failure(args, None, &failure, None));
        }
    }
    // --dry-run: plan only; never touches the daemon or the file system.
    if args.flags.enabled("dry-run") {
        return Ok(record_export_dry_run(args, &cwd));
    }
    let timeout_ms = match args.timeout_ms() {
        Ok(value) => value,
        Err(error) => {
            let failure = bb_trace::cli::OwnedFailure::new("E_ARG_USAGE", error.message);
            return Ok(record_arg_failure(
                args,
                Some("export"),
                &failure,
                Some(RECORD_EXPORT_USAGE),
            ));
        }
    };
    // Reject an unusable --out before touching the daemon. An explicit empty
    // --out is an error; a missing --out defaults to ./trace.
    let out_text = if args.flags.is_set("out") {
        args.flags.text("out").unwrap_or("")
    } else {
        "trace"
    };
    let out_dir = match bb_trace::record::check_trace_out(&cwd, Some(out_text)) {
        Ok(path) => path,
        Err(error) => {
            let failure = bb_trace::cli::OwnedFailure::new("E_BAD_ARG", error.message)
                .hint(error.hint)
                .usage(error.usage);
            return Ok(record_arg_failure(
                args,
                Some("export"),
                &failure,
                Some(RECORD_EXPORT_USAGE),
            ));
        }
    };
    let session_map = record_session_params(args);
    let body = match crate::rpc::call(
        "record.list",
        &Value::Object(session_map.clone()),
        timeout_ms,
    ) {
        Ok(body) => body,
        Err(error) => {
            return Ok(record_bridge_failure(
                args,
                "export",
                error.code(),
                &error.to_string(),
                RECORD_EXPORT_USAGE,
            ))
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        let body_js = bb_trace::JsValue::from_json(&body);
        if args.json {
            println!(
                "{}",
                bb_trace::cli::daemon_failure_envelope("record", Some("export"), &body_js, RECORD_EXPORT_USAGE)
            );
        } else {
            eprint!("{}", bb_trace::cli::daemon_failure_text(&body_js));
        }
        return Ok(1);
    }
    let recordings = body
        .get("result")
        .and_then(|result| result.get("recordings"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let wanted = args
        .command_args()
        .get(1)
        .map(String::as_str)
        .unwrap_or("");
    let recording = if wanted.is_empty() {
        recordings.first()
    } else {
        recordings.iter().find(|item| {
            item.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == wanted || id.starts_with(wanted))
        })
    };
    let Some(recording) = recording else {
        let message = if wanted.is_empty() {
            "没有历史录制".to_string()
        } else {
            format!("找不到录制 {wanted}")
        };
        return Ok(record_bridge_failure(
            args,
            "export",
            "E_NOT_FOUND",
            &message,
            RECORD_EXPORT_USAGE,
        ));
    };
    let recording_id = recording.get("id").and_then(Value::as_str);
    let recording_js = bb_trace::JsValue::from_json(recording);
    let mut trace = bb_trace::v3::build_trace_v3(&recording_js, &bb_trace::v3::BuildOptions::default());
    let mut screenshots = 0usize;
    if args.flags.enabled("screenshot") {
        // Optional enhancement: a failed screenshot does not block the export.
        let mut params = session_map.clone();
        params.insert("fullPage".to_string(), Value::Bool(false));
        let shot_timeout = timeout_ms.max(30_000);
        if let Ok(shot) = crate::rpc::call("screenshot", &Value::Object(params), shot_timeout) {
            if shot.get("ok").and_then(Value::as_bool) == Some(true) {
                let result = shot.get("result").cloned().unwrap_or(Value::Null);
                if let Some(data_url) = result.get("dataUrl").and_then(Value::as_str) {
                    let result_js = bb_trace::JsValue::from_json(&result);
                    let dimension = |key: &str| -> bb_trace::JsValue {
                        let number = bb_trace::js_number(
                            result_js.get(key).unwrap_or(&bb_trace::JsValue::Undefined),
                        );
                        if number.is_finite() && number != 0.0 {
                            bb_trace::JsValue::Number(number)
                        } else {
                            bb_trace::JsValue::Null
                        }
                    };
                    let screenshot = bb_trace::JsValue::object([
                        ("id", bb_trace::JsValue::String("shot-1".to_string())),
                        (
                            "at",
                            bb_trace::JsValue::String(bb_trace::v3::iso_from_ms(
                                bb_trace::v3::now_ms(),
                            )),
                        ),
                        (
                            "label",
                            bb_trace::JsValue::String("导出时页面".to_string()),
                        ),
                        ("width", dimension("width")),
                        ("height", dimension("height")),
                        ("dataUrl", bb_trace::JsValue::String(data_url.to_string())),
                    ]);
                    bb_trace::v3::add_export_screenshot(&mut trace, screenshot);
                    screenshots = 1;
                }
            }
        }
    }
    if recording_js
        .get("redactValues")
        .and_then(bb_trace::JsValue::as_bool)
        == Some(true)
    {
        bb_trace::v3::redact_trace_values(&mut trace);
    }
    if let Err(error) = bb_trace::record::write_trace_dir(&trace, &out_dir) {
        eprintln!("意外错误：{error}");
        return Ok(1);
    }
    let out_dir_text = out_dir.display().to_string();
    let trace_path_text = out_dir.join("trace.json").display().to_string();
    let result = bb_trace::v3::export_result(
        &trace,
        &trace_path_text,
        &out_dir_text,
        screenshots,
        recording_id,
    );
    if args.json {
        println!(
            "{}",
            bb_trace::cli::success_envelope("record", Some("export"), &result)
        );
    } else if !args.quiet {
        println!("{}", bb_trace::record::export_text(&result));
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
