//! `video info|merge|split|trim|save` 的本地实现 + 全部 `video` 子命令的 `--dry-run` 预检。
//!
//! 本地媒体处理（解析/重封装/裁剪/分段/合并）在 `bb-media` 完成；本模块负责：
//! - 与 Node CLI 一致的参数校验、路径解析、`--out` 预检、原子/不覆盖落盘；
//! - 结果字段、人类可读文本、错误文本与退出码（本地业务错误是 `意外错误：…` + 退出码 1；
//!   参数错误仍是四段式 + 退出码 2）；
//! - `video save`：`video.fetch` RPC → fMP4 重封装（128 MiB 上限，失败/超限回退原始字节）
//!   → 按 `complete_bytes` 截断 → 落盘；`--overwrite` 仅影响 save；
//! - `--dry-run`：不发 RPC、不写文件，计划形状与 Node `command-plans.mjs` 的视频部分一致。

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::args::{parse_duration_ms, ArgError, Args};
use crate::output;

/// 保存路径的重封装上限（与 Node `remuxFaststartBase64` 一致）。
const MAX_REMUX_BYTES: usize = 128 * 1024 * 1024;
/// `video.fetch` 的最小 RPC 超时（与 Node `Math.max(timeoutOf(flags), 120000)` 一致）。
const FETCH_TIMEOUT_MS: u64 = 120_000;
const RETRY_ATTEMPTS: usize = 6;
const RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// 会走本模块的 `video` 子命令。
pub fn handles(sub: &str, args: &Args) -> bool {
    matches!(sub, "info" | "merge" | "split" | "trim" | "save")
        || (args.flags.enabled("dry-run") && is_known_sub(sub))
}

fn is_known_sub(sub: &str) -> bool {
    matches!(
        sub,
        "start"
            | "stop"
            | "status"
            | "save"
            | "verify"
            | "durability"
            | "list"
            | "prune"
            | "discard"
            | "recover"
            | "info"
            | "merge"
            | "split"
            | "trim"
    )
}

/// 入口：`--dry-run` 先走预检；其余按子命令执行。参数错误在这里统一带 `subcommand` 输出。
pub fn run(args: &Args, sub: &str) -> Result<i32, ArgError> {
    let result = if args.flags.enabled("dry-run") {
        dry_run(args, sub)
    } else {
        match sub {
            "info" => cmd_info(args),
            "merge" => cmd_merge(args),
            "split" => cmd_split(args),
            "trim" => cmd_trim(args),
            "save" => cmd_save(args),
            other => Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge video 没有子命令 \"{other}\""),
            )),
        }
    };
    match result {
        Ok(code) => Ok(code),
        Err(error) => {
            emit_arg_failure("video", args, sub, &error);
            Ok(2)
        }
    }
}

// ---------------------------------------------------------------------------
// 基础工具：路径 / 数值 / 格式化 / 文件
// ---------------------------------------------------------------------------

fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// `path.resolve` 的本地子集：绝对化 + 归一化 `.`/`..` + 平台分隔符。
pub(super) fn resolve_path(base: &Path, raw: &str) -> PathBuf {
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base.join(candidate)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn display_path(path: &Path) -> String {
    path.display().to_string()
}

fn json_str(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// JS `Number` 的宽松数值转换（数字/数字字符串）。
fn number_value(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
            }
        }
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Null => Some(0.0),
        _ => None,
    }
}

/// JS 真值判断。
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|value| value != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// f64 → JSON 数字，整数值按 JS `JSON.stringify` 习惯输出为整数（`16` 而不是 `16.0`）。
fn num_json(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    if value == 0.0 {
        return json!(0);
    }
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        return json!(value as i64);
    }
    json!(value)
}

fn opt_num_json(value: Option<f64>) -> Value {
    value.map(num_json).unwrap_or(Value::Null)
}

fn opt_u32_json(value: Option<u32>) -> Value {
    value.map(|value| json!(value)).unwrap_or(Value::Null)
}

fn opt_string_json(value: &Option<String>) -> Value {
    value
        .as_ref()
        .map(|text| json!(text))
        .unwrap_or(Value::Null)
}

/// JS 数字字符串（整数不带 `.0`）。
pub(super) fn js_num(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e21 {
        return format!("{}", value as i64);
    }
    format!("{value}")
}

/// `formatBytes`（与 Node `cli/lib/format.mjs` 一致：B / KB / MB，一位小数）。
pub(super) fn format_bytes(bytes: u64) -> String {
    let n = bytes as f64;
    if n < 1024.0 {
        return format!("{} B", bytes);
    }
    if n < 1024.0 * 1024.0 {
        let value = (n / 1024.0 * 10.0).round() / 10.0;
        return format!("{value:.1} KB");
    }
    let value = (n / (1024.0 * 1024.0) * 10.0).round() / 10.0;
    format!("{value:.1} MB")
}

pub(super) fn node_io_error(action: &str, target: &Path, error: &std::io::Error) -> String {
    let path = display_path(target);
    match error.kind() {
        ErrorKind::NotFound => {
            format!("Error: ENOENT: no such file or directory, {action} '{path}'")
        }
        ErrorKind::PermissionDenied => {
            format!("Error: EACCES: permission denied, {action} '{path}'")
        }
        ErrorKind::AlreadyExists => {
            format!("Error: EEXIST: file already exists, {action} '{path}'")
        }
        _ => format!("Error: {error}"),
    }
}

fn read_input(raw: &str) -> Result<Vec<u8>, String> {
    let target = resolve_path(&cwd(), raw);
    if std::fs::metadata(&target)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return Err("Error: EISDIR: illegal operation on a directory, read".to_string());
    }
    std::fs::read(&target).map_err(|error| node_io_error("open", &target, &error))
}

/// Node `Buffer.from(str, 'base64')` 的宽松解码：忽略空白与非法字符，兼容 URL-safe 字母表。
pub(super) fn decode_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut accumulator: u32 = 0;
    let mut bits: u32 = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        accumulator = (accumulator << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
        }
    }
    out
}

pub(super) fn unexpected(message: &str) -> Result<i32, ArgError> {
    eprintln!("意外错误：{message}");
    Ok(1)
}

/// `--out` 预校验（与 `cli/lib/output-target.mjs` 一致）。
pub(super) fn assert_usable_out(raw: &str, flag: &str) -> Result<PathBuf, ArgError> {
    let text = raw;
    let error = |message: String| {
        ArgError::with_code("E_BAD_ARG", message)
            .with_hint("换成已存在目录下的可写文件路径，或先创建父目录。")
            .with_usage("--out <path>")
    };
    if text.trim().is_empty() {
        return Err(error(format!("{flag} 需要非空路径")));
    }
    if text.ends_with('\\') || text.ends_with('/') {
        return Err(error(format!("{flag} 不能以目录分隔符结尾：{text}")));
    }
    let target = resolve_path(&cwd(), text);
    if std::fs::metadata(&target)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return Err(error(format!("{flag} 指向目录，需要文件路径：{text}")));
    }
    let parent = target.parent().map(Path::to_path_buf);
    let parent_ok = parent
        .as_ref()
        .map(|directory| {
            std::fs::metadata(directory)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !parent_ok {
        let shown = parent
            .as_ref()
            .map(|directory| display_path(directory))
            .unwrap_or_default();
        return Err(error(format!("{flag} 的父目录不存在或不是目录：{shown}")));
    }
    Ok(target)
}

pub(super) fn require_pos(args: &Args, index: usize, label: &str) -> Result<String, ArgError> {
    args.command_args()
        .get(index)
        .filter(|value| !value.is_empty())
        .cloned()
        .ok_or_else(|| ArgError::new(format!("缺少参数 {label}")))
}

pub(super) fn required_flag(args: &Args, name: &str, message: &str) -> Result<String, ArgError> {
    args.flags
        .text(name)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ArgError::new(message))
}

/// `video merge` 的输入列表（子命令之后的非空位置参数）。
fn merge_inputs(args: &Args) -> Vec<String> {
    args.command_args()
        .iter()
        .skip(1)
        .filter(|value| !value.is_empty())
        .cloned()
        .collect()
}

/// 合并输入数量校验（至少两个）。
pub(super) fn validate_merge_inputs(args: &Args) -> Result<Vec<String>, ArgError> {
    let inputs = merge_inputs(args);
    if inputs.len() < 2 {
        return Err(ArgError::new("video merge 需要至少两个输入文件"));
    }
    Ok(inputs)
}

// ---------------------------------------------------------------------------
// 成功输出
// ---------------------------------------------------------------------------

fn emit_success(args: &Args, sub: &str, result: Value) {
    let body = json!({ "ok": true, "result": result });
    if args.json {
        output::emit_subcommand_success("video", sub, &body);
    }
}

pub(super) fn emit_arg_failure(command: &str, args: &Args, sub: &str, error: &ArgError) {
    if args.json {
        let mut fields: Vec<String> = vec![
            format!("\"code\":{}", json_str(error.code)),
            format!("\"message\":{}", json_str(&error.message)),
        ];
        if let Some(hint) = &error.hint {
            fields.push(format!("\"hint\":{}", json_str(hint)));
        }
        if let Some(usage) = &error.usage {
            fields.push(format!("\"usage\":{}", json_str(usage)));
        }
        fields.push("\"retry\":\"no\"".to_string());
        println!(
            "{{\"ok\":false,\"error\":{{{}}},\"schema\":\"bb.cli/1\",\"command\":{},\"subcommand\":{}}}",
            fields.join(","),
            json_str(command),
            json_str(sub)
        );
    }
    // Node 在 `--json` 下也会把四段式参数错误写到 stderr（与契约层失败一致）。
    output::print_arg_error(error);
}

// ---------------------------------------------------------------------------
// video info
// ---------------------------------------------------------------------------

fn cmd_info(args: &Args) -> Result<i32, ArgError> {
    let input = require_pos(args, 1, "video info 需要输入文件")?;
    let bytes = match read_input(&input) {
        Ok(bytes) => bytes,
        Err(message) => return unexpected(&message),
    };
    let info = match bb_media::probe(&bytes) {
        Ok(info) => info,
        Err(error) => return unexpected(&error.display()),
    };
    if args.json {
        let mut result = Map::new();
        result.insert("path".to_string(), json!(input));
        result.insert("bytes".to_string(), json!(info.bytes));
        result.insert("codec".to_string(), opt_string_json(&info.codec));
        result.insert("width".to_string(), opt_u32_json(info.width));
        result.insert("height".to_string(), opt_u32_json(info.height));
        result.insert("duration".to_string(), num_json(info.duration));
        result.insert("packets".to_string(), json!(info.packets));
        result.insert("keyframes".to_string(), json!(info.keyframes));
        result.insert(
            "firstTimestamp".to_string(),
            opt_num_json(info.first_timestamp),
        );
        result.insert(
            "lastTimestamp".to_string(),
            opt_num_json(info.last_timestamp),
        );
        emit_success(args, "info", Value::Object(result));
    } else if !args.quiet {
        let codec = info.codec.as_deref().unwrap_or("null");
        let width = info
            .width
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string());
        let height = info
            .height
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string());
        println!(
            "{}：{} {}x{}，{}s，{} 帧（key {}），{}",
            input,
            codec,
            width,
            height,
            js_num(info.duration),
            info.packets,
            info.keyframes,
            format_bytes(info.bytes)
        );
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// video merge
// ---------------------------------------------------------------------------

fn cmd_merge(args: &Args) -> Result<i32, ArgError> {
    let out_raw = required_flag(args, "out", "video merge 需要 --out <file>")?;
    let target = assert_usable_out(&out_raw, "--out")?;
    let inputs = validate_merge_inputs(args)?;
    let mut buffers: Vec<Vec<u8>> = Vec::with_capacity(inputs.len());
    for input in &inputs {
        match read_input(input) {
            Ok(bytes) => buffers.push(bytes),
            Err(message) => return unexpected(&message),
        }
    }
    let views: Vec<(&str, &[u8])> = inputs
        .iter()
        .map(String::as_str)
        .zip(buffers.iter().map(Vec::as_slice))
        .collect();
    let merged = match bb_media::merge(&views) {
        Ok(merged) => merged,
        Err(error) => return unexpected(&error.display()),
    };
    if let Err(error) = std::fs::write(&target, &merged.bytes) {
        return unexpected(&node_io_error("open", &target, &error));
    }
    if args.json {
        let mut result = Map::new();
        result.insert("bytes".to_string(), json!(merged.bytes.len()));
        result.insert("packets".to_string(), json!(merged.packets));
        result.insert("codec".to_string(), opt_string_json(&merged.codec));
        result.insert("width".to_string(), opt_u32_json(merged.width));
        result.insert("height".to_string(), opt_u32_json(merged.height));
        result.insert("duration".to_string(), num_json(merged.duration));
        result.insert("inputs".to_string(), json!(merged.inputs));
        emit_success(args, "merge", Value::Object(result));
    } else if !args.quiet {
        println!(
            "已合并 {} 个文件 → {}（{} 帧，{}）",
            merged.inputs,
            out_raw,
            merged.packets,
            format_bytes(merged.bytes.len() as u64)
        );
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// video split
// ---------------------------------------------------------------------------

/// Node `path.extname`（只看最后一段路径）。
fn node_extname(name: &str) -> String {
    match name.rfind('.') {
        Some(index) if index > 0 && index < name.len() => name[index..].to_string(),
        _ => String::new(),
    }
}

/// Node `path.basename(input, path.extname(input))`。
fn node_stem(input: &str) -> String {
    let base = input
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(input)
        .to_string();
    let extension = node_extname(&base);
    base[..base.len().saturating_sub(extension.len())].to_string()
}

fn cmd_split(args: &Args) -> Result<i32, ArgError> {
    let input = require_pos(args, 1, "video split 需要输入文件")?;
    let out_dir_raw = required_flag(args, "out-dir", "video split 需要 --out-dir <dir>")?;
    let out_dir = resolve_path(&cwd(), &out_dir_raw);
    let parts = args
        .flags
        .text("parts")
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .unwrap_or(2);
    let bytes = match read_input(&input) {
        Ok(bytes) => bytes,
        Err(message) => return unexpected(&message),
    };
    let split = match bb_media::split(&bytes, parts) {
        Ok(split) => split,
        Err(error) => return unexpected(&error.display()),
    };
    if let Err(error) = std::fs::create_dir_all(&out_dir) {
        return unexpected(&node_io_error("mkdir", &out_dir, &error));
    }
    let base = node_stem(&input);
    let mut outputs = Vec::new();
    for (index, part) in split.parts.iter().enumerate() {
        let target = out_dir.join(format!("{base}-part{}.mp4", index + 1));
        if let Err(error) = std::fs::write(&target, &part.bytes) {
            return unexpected(&node_io_error("open", &target, &error));
        }
        let mut item = Map::new();
        item.insert("path".to_string(), json!(display_path(&target)));
        item.insert("bytes".to_string(), json!(part.bytes.len()));
        item.insert("packets".to_string(), json!(part.packets));
        item.insert("start".to_string(), num_json(part.start));
        item.insert("end".to_string(), num_json(part.end));
        item.insert("codec".to_string(), opt_string_json(&part.codec));
        outputs.push(Value::Object(item));
    }
    if args.json {
        let mut result = Map::new();
        result.insert("count".to_string(), json!(outputs.len()));
        result.insert("outputs".to_string(), Value::Array(outputs));
        emit_success(args, "split", Value::Object(result));
    } else if !args.quiet {
        println!(
            "已分段 {} 个：{}",
            split.parts.len(),
            display_path(&out_dir)
        );
        for (index, part) in split.parts.iter().enumerate() {
            let target = out_dir.join(format!("{base}-part{}.mp4", index + 1));
            println!(
                "  {}（{} 帧，{}）",
                display_path(&target),
                part.packets,
                format_bytes(part.bytes.len() as u64)
            );
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// video trim
// ---------------------------------------------------------------------------

fn duration_ms(args: &Args, name: &str) -> Result<Option<u64>, ArgError> {
    match args.flags.text(name) {
        None => Ok(None),
        Some(text) => parse_duration_ms(text),
    }
}

fn cmd_trim(args: &Args) -> Result<i32, ArgError> {
    let input = require_pos(args, 1, "video trim 需要输入文件")?;
    let out_raw = required_flag(args, "out", "video trim 需要 --out <file>")?;
    let target = assert_usable_out(&out_raw, "--out")?;
    let start_ms = duration_ms(args, "start")?.unwrap_or(0);
    let end_ms = if args.flags.is_set("end") {
        duration_ms(args, "end")?
    } else {
        None
    };
    let start_sec = start_ms as f64 / 1000.0;
    let end_sec = end_ms.and_then(|milliseconds| {
        if milliseconds == 0 {
            None
        } else {
            Some(milliseconds as f64 / 1000.0)
        }
    });
    let bytes = match read_input(&input) {
        Ok(bytes) => bytes,
        Err(message) => return unexpected(&message),
    };
    let trimmed = match bb_media::trim(&bytes, start_sec, end_sec) {
        Ok(trimmed) => trimmed,
        Err(error) => return unexpected(&error.display()),
    };
    if let Err(error) = std::fs::write(&target, &trimmed.bytes) {
        return unexpected(&node_io_error("open", &target, &error));
    }
    if args.json {
        let mut result = Map::new();
        result.insert("path".to_string(), json!(display_path(&target)));
        result.insert("bytes".to_string(), json!(trimmed.bytes.len()));
        result.insert("packets".to_string(), json!(trimmed.packets));
        result.insert("codec".to_string(), json!(trimmed.codec));
        emit_success(args, "trim", Value::Object(result));
    } else if !args.quiet {
        println!(
            "已裁剪：{}（{}，{} 帧，{}）",
            display_path(&target),
            format_bytes(trimmed.bytes.len() as u64),
            trimmed.packets,
            trimmed.codec
        );
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// video save
// ---------------------------------------------------------------------------

/// 本地业务失败（`BridgeError`）：`E_EXISTS` 等，退出码 1，JSON 信封带 `bbCode`。
pub(super) fn emit_bridge_failure(
    command: &str,
    args: &Args,
    sub: &str,
    code: &str,
    message: &str,
    usage: &str,
) -> i32 {
    if args.json {
        // Node `outputBridgeError` 的字段顺序：code, bbCode, message, retry[, usage]。
        let mut error = format!(
            "\"code\":{},\"bbCode\":{},\"message\":{},\"retry\":\"no\"",
            json_str(code),
            json_str(code),
            json_str(message)
        );
        if !usage.is_empty() {
            error.push_str(&format!(",\"usage\":{}", json_str(usage)));
        }
        println!(
            "{{\"ok\":false,\"error\":{{{error}}},\"schema\":\"bb.cli/1\",\"command\":{},\"subcommand\":{}}}",
            json_str(command),
            json_str(sub)
        );
    } else {
        eprintln!("错误 {code}: {message}");
    }
    1
}

fn rpc_client_failure(args: &Args, error: bb_client::ClientError) -> Result<i32, ArgError> {
    if args.json {
        output::emit_client_failure("video", &error);
    } else {
        eprintln!("错误 E_DAEMON: {error}");
    }
    Ok(1)
}

fn rpc_daemon_failure(args: &Args, body: &Value) -> Result<i32, ArgError> {
    if args.json {
        output::emit_daemon_failure("video", body);
    } else {
        output::print_daemon_failure(body);
    }
    Ok(1)
}

/// 会话参数（Node `withSession`）：`--session` > `--session-scope` > `BB_SESSION` >
/// `BB_SESSION_SCOPE`（含 `DSH_SESSION_ID` 兜底）。
pub(super) fn session_params(args: &Args) -> Map<String, Value> {
    let mut params = Map::new();
    let trimmed = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    if args.flags.is_set("session") {
        params.insert(
            "session".to_string(),
            json!(args.flags.text("session").unwrap_or("")),
        );
    } else if args.flags.is_set("session-scope") {
        params.insert(
            "sessionScope".to_string(),
            json!(args.flags.text("session-scope").unwrap_or("")),
        );
    } else if let Some(session) = trimmed("BB_SESSION") {
        params.insert("session".to_string(), json!(session));
    } else if let Some(scope) = trimmed("BB_SESSION_SCOPE").or_else(|| trimmed("DSH_SESSION_ID")) {
        params.insert("sessionScope".to_string(), json!(scope));
    }
    params
}

fn fetch_retryable(body: &Value) -> bool {
    let code = body
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message = body
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let needle = format!("{code} {message}");
    needle.contains("找不到录制") || needle.to_ascii_lowercase().contains("e_not_found")
}

struct WrittenVideo {
    target: PathBuf,
    bytes: Vec<u8>,
    trimmed_bytes: u64,
}

enum WriteFailure {
    Exists(String),
    Other(String),
}

/// `writeVideoFile`：独占创建（`--overwrite` 才覆盖）、按 `complete_bytes` 截断。
fn write_video_file(
    out_raw: &str,
    overwrite: bool,
    mut buffer: Vec<u8>,
    complete_bytes: Option<f64>,
) -> Result<WrittenVideo, WriteFailure> {
    let target = resolve_path(&cwd(), out_raw);
    if target.exists() && !overwrite {
        return Err(WriteFailure::Exists(format!(
            "目标文件已存在：{}（加 --overwrite 覆盖）",
            display_path(&target)
        )));
    }
    if let Some(parent) = target.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            return Err(WriteFailure::Other(node_io_error("mkdir", parent, &error)));
        }
    }
    let mut trimmed_bytes = 0u64;
    if let Some(complete) = complete_bytes {
        if complete.is_finite() && complete > 0.0 && complete < buffer.len() as f64 {
            let cut = complete.floor() as usize;
            trimmed_bytes = (buffer.len() - cut) as u64;
            buffer.truncate(cut);
        }
    }
    let mut options = OpenOptions::new();
    options.write(true);
    if overwrite {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    match options.open(&target) {
        Ok(mut file) => {
            if let Err(error) = file.write_all(&buffer) {
                drop(file);
                if !overwrite {
                    let _ = std::fs::remove_file(&target);
                }
                return Err(WriteFailure::Other(node_io_error("open", &target, &error)));
            }
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            return Err(WriteFailure::Exists(format!(
                "目标文件已存在：{}（加 --overwrite 覆盖）",
                display_path(&target)
            )));
        }
        Err(error) => return Err(WriteFailure::Other(node_io_error("open", &target, &error))),
    }
    let length = buffer.len();
    Ok(WrittenVideo {
        target,
        bytes: buffer,
        trimmed_bytes: trimmed_bytes.max(0).min(length as u64),
    })
}

fn cmd_save(args: &Args) -> Result<i32, ArgError> {
    let id = require_pos(args, 1, "<recordingId>")?;
    let out_raw = required_flag(args, "out", "video save 需要 --out <path>")?;
    assert_usable_out(&out_raw, "--out")?;
    let overwrite = args.flags.enabled("overwrite");
    let timeout = args.timeout_ms()?.max(FETCH_TIMEOUT_MS);

    let mut params = session_params(args);
    params.insert("recording".to_string(), json!(id));
    let params_value = Value::Object(params);
    let mut body = match crate::rpc::call("video.fetch", &params_value, timeout) {
        Ok(body) => body,
        Err(error) => return rpc_client_failure(args, error),
    };
    for _ in 0..RETRY_ATTEMPTS {
        if body.get("ok").and_then(Value::as_bool) == Some(true) {
            break;
        }
        if !fetch_retryable(&body) {
            break;
        }
        std::thread::sleep(RETRY_INTERVAL);
        body = match crate::rpc::call("video.fetch", &params_value, timeout) {
            Ok(body) => body,
            Err(error) => return rpc_client_failure(args, error),
        };
    }
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        return rpc_daemon_failure(args, &body);
    }
    let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
    let result = result.as_object().cloned().unwrap_or_default();
    let journal = result.get("journal").cloned().unwrap_or(Value::Null);
    let indexed = result.get("indexed").map(truthy).unwrap_or(false);
    let complete_bytes = if !indexed {
        let trailing = journal
            .get("trailing_bytes")
            .and_then(number_value)
            .unwrap_or(0.0);
        if trailing > 0.0 {
            journal.get("complete_bytes").and_then(number_value)
        } else {
            None
        }
    } else {
        None
    };
    let already_faststart = result.get("faststart").and_then(Value::as_bool) == Some(true);
    let fragmented = journal.get("fragmented").map(truthy).unwrap_or(false);
    let base64 = result.get("base64").and_then(Value::as_str).unwrap_or("");

    let mut remux: Option<bb_media::Remuxed> = None;
    let mut remux_error: Option<String> = None;
    if !already_faststart && fragmented && result.get("base64").map(truthy).unwrap_or(false) {
        let input = decode_base64(base64);
        if !input.is_empty() && input.len() <= MAX_REMUX_BYTES {
            match bb_media::remux(&input) {
                Ok(Some(remuxed)) => remux = Some(remuxed),
                Ok(None) => {}
                Err(error) => remux_error = Some(error.message().to_string()),
            }
        }
    }

    let (buffer, effective_complete) = match &remux {
        Some(remuxed) => (remuxed.bytes.clone(), None),
        None => (decode_base64(base64), complete_bytes),
    };
    let written = match write_video_file(&out_raw, overwrite, buffer, effective_complete) {
        Ok(written) => written,
        Err(WriteFailure::Exists(message)) => {
            return Ok(emit_bridge_failure(
                "video",
                args,
                "save",
                "E_EXISTS",
                &message,
                "bridge video save <recordingId> --out <file> [--overwrite] [--session <id>] [--dry-run]",
            ));
        }
        Err(WriteFailure::Other(message)) => return unexpected(&message),
    };

    if args.json {
        let mut out = Map::new();
        out.insert("path".to_string(), json!(display_path(&written.target)));
        out.insert("bytes".to_string(), json!(written.bytes.len()));
        if let Some(mime) = result.get("mime") {
            out.insert("mime".to_string(), mime.clone());
        }
        if written.trimmed_bytes > 0 {
            out.insert("trimmedBytes".to_string(), json!(written.trimmed_bytes));
            out.insert(
                "completeBytes".to_string(),
                json!(written.bytes.len() as u64),
            );
            out.insert("journal".to_string(), journal.clone());
        }
        if indexed {
            out.insert("indexed".to_string(), json!(true));
            if let Some(sidx) = result.get("sidx_bytes") {
                out.insert("sidx_bytes".to_string(), sidx.clone());
            }
        }
        if let Some(remuxed) = &remux {
            out.insert("faststart".to_string(), json!(true));
            out.insert("remuxBytes".to_string(), json!(remuxed.bytes.len()));
            out.insert("remuxPackets".to_string(), json!(remuxed.packets));
            out.insert("codec".to_string(), json!(remuxed.codec));
        } else if already_faststart {
            out.insert("faststart".to_string(), json!(true));
            out.insert("remuxed".to_string(), json!(true));
        }
        if let Some(message) = &remux_error {
            out.insert("remuxError".to_string(), json!(message));
        }
        emit_success(args, "save", Value::Object(out));
    } else if !args.quiet {
        let mut line = format!(
            "已保存：{}（{}）",
            display_path(&written.target),
            format_bytes(written.bytes.len() as u64)
        );
        if written.trimmed_bytes > 0 {
            line.push_str(&format!(
                "，已截到完整分片（丢弃 {}）",
                format_bytes(written.trimmed_bytes)
            ));
        }
        if remux.is_some() {
            line.push_str("，已重封装 faststart");
        }
        println!("{line}");
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// --dry-run 预检（不发 RPC、不写文件）
// ---------------------------------------------------------------------------

fn risk_info(risk: &str) -> (&'static str, bool, bool, bool, &'static str) {
    match risk {
        "read_only" => ("只读", false, false, true, "只读取状态，可安全重复执行。"),
        "local_write" => (
            "本地写入",
            false,
            false,
            false,
            "会在本机 ~/.browser-bridge 下写文件；dry-run 会列出目标路径。",
        ),
        "daemon_state" => (
            "daemon 状态变更",
            false,
            true,
            true,
            "改变 daemon 的会话/控制权状态，不直接改页面；可用 session control 复核。",
        ),
        _ => (
            "浏览器状态变更",
            true,
            true,
            false,
            "会真正改变浏览器（导航/点击/关闭/输入）；不可自动回滚，建议先 --dry-run 看请求。",
        ),
    }
}

fn risk_rank(risk: &str) -> u8 {
    match risk {
        "read_only" => 0,
        "local_write" => 1,
        "daemon_state" => 2,
        "human_gate" => 3,
        _ => 4,
    }
}

fn max_risk(steps: &[Value]) -> &'static str {
    let mut best = "read_only";
    for step in steps {
        let risk = step
            .get("risk")
            .and_then(Value::as_str)
            .unwrap_or("read_only");
        if risk_rank(risk) > risk_rank(best) {
            best = match risk {
                "local_write" => "local_write",
                "daemon_state" => "daemon_state",
                "human_gate" => "human_gate",
                "browser_mutation" => "browser_mutation",
                _ => "read_only",
            };
        }
    }
    best
}

pub(super) fn rpc_step(
    method: &str,
    params: Value,
    description: &str,
    target: Value,
    risk: &str,
) -> Value {
    json!({
        "kind": "rpc",
        "method": method,
        "params": params,
        "description": description,
        "target": target,
        "risk": risk,
        "request": {
            "protocol": "bridge-rpc/1",
            "transport": "POST /rpc",
            "method": method,
            "body": { "method": method, "params": params },
        },
    })
}

pub(super) fn local_step(
    action: &str,
    description: &str,
    paths: Vec<String>,
    target: Value,
    risk: &str,
) -> Option<Value> {
    let paths: Vec<String> = paths.into_iter().filter(|path| !path.is_empty()).collect();
    if paths.is_empty() {
        return None;
    }
    Some(json!({
        "kind": "local",
        "action": action,
        "paths": paths,
        "description": description,
        "target": target,
        "risk": risk,
    }))
}

pub(super) fn build_plan(
    command: &str,
    sub: &str,
    steps: Vec<Value>,
    explicit_risk: Option<&str>,
    warnings: Vec<String>,
    confirmations: Vec<String>,
    notes: Vec<String>,
) -> Value {
    let risk = explicit_risk.unwrap_or_else(|| max_risk(&steps));
    let (label, mutates_browser, mutates_daemon, reversible, _) = risk_info(risk);
    let requests: Vec<Value> = steps
        .iter()
        .filter_map(|step| step.get("request").cloned())
        .collect();
    json!({
        "command": command,
        "subcommand": sub,
        "risk": risk,
        "riskLabel": label,
        "mutatesBrowser": mutates_browser,
        "mutatesDaemon": mutates_daemon,
        "reversible": reversible,
        "executed": false,
        "steps": steps,
        "requests": requests,
        "warnings": warnings,
        "confirmations": confirmations,
        "notes": notes,
    })
}

pub(super) fn dry_run_notes(args: &Args) -> Vec<String> {
    let has_flag = args.flags.is_set("session") || args.flags.is_set("session-scope");
    let env_set = std::env::var("BB_SESSION")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
        || std::env::var("BB_SESSION_SCOPE")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
        || std::env::var("DSH_SESSION_ID")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
    if !has_flag && env_set {
        vec![
            "会话来自环境变量（BB_SESSION / BB_SESSION_SCOPE），dry-run 不校验它是否存在。"
                .to_string(),
        ]
    } else {
        Vec::new()
    }
}

fn absolute_path(raw: &str) -> String {
    if raw.is_empty() {
        String::new()
    } else {
        display_path(&resolve_path(&cwd(), raw))
    }
}

fn flag_text(args: &Args, name: &str) -> Option<String> {
    args.flags
        .text(name)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn dry_duration(args: &Args, name: &str) -> u64 {
    args.flags
        .text(name)
        .and_then(|raw| parse_duration_ms(raw).ok().flatten())
        .unwrap_or(0)
}

fn dry_run(args: &Args, sub: &str) -> Result<i32, ArgError> {
    let session = session_params(args);
    let session_value = Value::Object(session.clone());
    let id = args.command_args().get(1).cloned().unwrap_or_default();
    let mut notes = dry_run_notes(args);
    let mut warnings: Vec<String> = Vec::new();
    let steps: Vec<Value>;

    match sub {
        "start" => {
            let mut params = session.clone();
            let duration_ms = dry_duration(args, "duration");
            if duration_ms > 0 {
                params.insert("durationMs".to_string(), json!(duration_ms));
            }
            if let Some(quality) = flag_text(args, "quality") {
                params.insert("quality".to_string(), json!(quality));
            }
            if let Some(encoder) = flag_text(args, "encoder") {
                params.insert("encoder".to_string(), json!(encoder));
            }
            if args.flags.enabled("force-frames") {
                params.insert("forceFrames".to_string(), json!(true));
            }
            let target = json!({
                "kind": "tab",
                "sessionId": session.get("session").cloned().unwrap_or(Value::Null),
            });
            steps = vec![rpc_step(
                "video.start",
                Value::Object(params),
                "开始录屏（标签页画面，无声音）",
                target,
                "browser_mutation",
            )];
        }
        "stop" => {
            let mut params = session.clone();
            if !id.is_empty() {
                params.insert("recording".to_string(), json!(id));
            }
            steps = vec![rpc_step(
                "video.stop",
                Value::Object(params),
                "停止录制并封存分片",
                json!({"kind": "recording", "id": if id.is_empty() { "(active)".to_string() } else { id.clone() }}),
                "browser_mutation",
            )];
        }
        "status" => {
            let params = Value::Object(session.clone());
            steps = vec![
                rpc_step(
                    "video.status",
                    params.clone(),
                    "查询当前录制状态",
                    Value::Null,
                    "read_only",
                ),
                rpc_step(
                    "video.list",
                    params,
                    "查找已完成的录制（status 未命中时）",
                    Value::Null,
                    "read_only",
                ),
            ];
            notes.push(
                "若录制仍进行中且 id 匹配，真实执行只会发出 video.status，不会发 video.list。"
                    .to_string(),
            );
        }
        "save" => {
            let out = absolute_path(&args.flags.text("out").unwrap_or(""));
            let mut params = session.clone();
            params.insert("recording".to_string(), json!(id));
            let mut list = vec![rpc_step(
                "video.fetch",
                Value::Object(params),
                "取回录制字节（可能很大，超时自动放宽）",
                json!({"kind": "recording", "id": id}),
                "browser_mutation",
            )];
            let overwrite = args.flags.enabled("overwrite");
            if let Some(step) = local_step(
                "write",
                &format!(
                    "把录制写成文件{}",
                    if overwrite {
                        "（允许覆盖）"
                    } else {
                        "（已存在则拒绝）"
                    }
                ),
                vec![out.clone()],
                json!({"kind": "file", "file": out}),
                "local_write",
            ) {
                list.push(step);
            }
            if overwrite {
                warnings.push("--overwrite 会覆盖目标文件，旧内容无法恢复。".to_string());
            }
            steps = list;
        }
        "verify" => {
            let mut params = session.clone();
            params.insert("recording".to_string(), json!(id));
            steps = vec![rpc_step(
                "video.verify",
                Value::Object(params),
                "校验分片完整性（不落盘）",
                json!({"kind": "recording", "id": id}),
                "read_only",
            )];
        }
        "durability" => {
            steps = vec![rpc_step(
                "video.list",
                session_value,
                "读取录制的持久化/配额信息",
                Value::Null,
                "read_only",
            )];
            notes.push("只读取录制列表里的 durability 字段，不写入任何存储。".to_string());
        }
        "list" => {
            steps = vec![rpc_step(
                "video.list",
                session_value,
                "列出可保存的录制",
                Value::Null,
                "read_only",
            )];
        }
        "prune" => {
            let mut params = session.clone();
            let ttl_ms = dry_duration(args, "ttl");
            if ttl_ms > 0 {
                params.insert("ttlMs".to_string(), json!(ttl_ms));
            }
            let ttl_label = if ttl_ms > 0 {
                ttl_ms.to_string()
            } else {
                "默认".to_string()
            };
            steps = vec![rpc_step(
                "video.prune",
                Value::Object(params),
                &format!("清理过期录制（TTL={ttl_label}）"),
                Value::Null,
                "daemon_state",
            )];
            warnings.push("prune 会删除过期录制，删除后无法从浏览器恢复。".to_string());
        }
        "discard" => {
            let mut params = session.clone();
            params.insert("recording".to_string(), json!(id));
            steps = vec![rpc_step(
                "video.discard",
                Value::Object(params),
                &format!("丢弃录制 {id}"),
                json!({"kind": "recording", "id": id}),
                "browser_mutation",
            )];
            warnings.push("丢弃后该录制无法找回；需要成品请先 video save。".to_string());
        }
        "recover" => {
            steps = vec![rpc_step(
                "video.recover",
                session_value,
                "扫描并恢复未封存的录屏分片",
                Value::Null,
                "browser_mutation",
            )];
            notes.push(
                "recover 成功后会用 video save <id> --out <file> 才能拿到文件；先看 summary.nextSteps。"
                    .to_string(),
            );
        }
        "info" => {
            let input = absolute_path(&id);
            steps = local_step(
                "read",
                "只读取视频容器元数据（codec/尺寸/时长/包数），不解码",
                vec![input.clone()],
                json!({"kind": "file", "file": input}),
                "read_only",
            )
            .into_iter()
            .collect();
        }
        "merge" => {
            let inputs: Vec<String> = args
                .command_args()
                .iter()
                .skip(1)
                .filter(|value| !value.is_empty())
                .map(|value| absolute_path(value))
                .collect();
            let out = absolute_path(&args.flags.text("out").unwrap_or(""));
            let mut list = Vec::new();
            if let Some(step) = local_step(
                "read",
                "读取待合并的视频（按给出顺序拼接）",
                inputs,
                Value::Null,
                "read_only",
            ) {
                list.push(step);
            }
            if let Some(step) = local_step(
                "write",
                "写出合并后的视频",
                vec![out.clone()],
                json!({"kind": "file", "file": out}),
                "local_write",
            ) {
                list.push(step);
            }
            steps = list;
            notes.push("合并按 packet 级拼接，要求输入编码参数一致。".to_string());
        }
        "split" => {
            let input = absolute_path(&id);
            let out_dir = absolute_path(&args.flags.text("out-dir").unwrap_or(""));
            let parts = args
                .flags
                .text("parts")
                .and_then(|raw| raw.trim().parse::<i64>().ok());
            let mut list = Vec::new();
            if let Some(step) = local_step(
                "read",
                "读取待分段的视频",
                vec![input],
                Value::Null,
                "read_only",
            ) {
                list.push(step);
            }
            if let Some(step) = local_step(
                "write",
                &format!("按 {} 段写出到目录", parts.unwrap_or(2)),
                vec![out_dir.clone()],
                json!({"kind": "dir", "file": out_dir}),
                "local_write",
            ) {
                list.push(step);
            }
            steps = list;
        }
        "trim" => {
            let input = absolute_path(&id);
            let out = absolute_path(&args.flags.text("out").unwrap_or(""));
            let start_ms = dry_duration(args, "start");
            let end_ms = if args.flags.is_set("end") {
                args.flags
                    .text("end")
                    .filter(|value| !value.is_empty())
                    .map(|_| dry_duration(args, "end"))
            } else {
                None
            };
            let end_label = match end_ms {
                None => "末尾".to_string(),
                Some(milliseconds) => format!("{}s", js_num(milliseconds as f64 / 1000.0)),
            };
            let mut list = Vec::new();
            if let Some(step) = local_step(
                "read",
                "读取待裁剪的视频",
                vec![input],
                Value::Null,
                "read_only",
            ) {
                list.push(step);
            }
            if let Some(step) = local_step(
                "write",
                &format!(
                    "写出裁剪结果（{}s → {}）",
                    js_num(start_ms as f64 / 1000.0),
                    end_label
                ),
                vec![out.clone()],
                json!({"kind": "file", "file": out}),
                "local_write",
            ) {
                list.push(step);
            }
            steps = list;
        }
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge video 没有子命令 \"{other}\""),
            ));
        }
    }

    let plan = build_plan("video", sub, steps, None, warnings, Vec::new(), notes);
    if args.json {
        let mut envelope = Map::new();
        envelope.insert("ok".to_string(), json!(true));
        envelope.insert("dryRun".to_string(), json!(true));
        envelope.insert("result".to_string(), plan);
        envelope.insert("schema".to_string(), json!("bb.cli/1"));
        envelope.insert("command".to_string(), json!("video"));
        envelope.insert("subcommand".to_string(), json!(sub));
        println!("{}", Value::Object(envelope));
    } else if !args.quiet {
        print!("{}", render_plan("video", &plan));
    }
    Ok(0)
}

fn target_text(target: &Value) -> Option<String> {
    let object = target.as_object()?;
    let mut parts = Vec::new();
    for key in [
        "kind",
        "sessionId",
        "tabId",
        "windowId",
        "url",
        "name",
        "file",
    ] {
        match object.get(key) {
            Some(Value::Null) | None => {}
            Some(Value::String(text)) if text.is_empty() => {}
            Some(Value::String(text)) => parts.push(format!("{key}={text}")),
            Some(other) => parts.push(format!("{key}={other}")),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

pub(super) fn render_plan(command: &str, plan: &Value) -> String {
    let risk = plan["risk"].as_str().unwrap_or("read_only");
    let (label, mutates_browser, _, _, advice) = risk_info(risk);
    let sub = plan["subcommand"].as_str().unwrap_or("");
    let steps = plan["steps"].as_array().cloned().unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    lines.push("dry-run：只做参数/目标/风险预检，不调用 daemon、不改浏览器".to_string());
    lines.push(format!(
        "命令：bridge {command}{}",
        if sub.is_empty() || sub == "default" {
            String::new()
        } else {
            format!(" {sub}")
        }
    ));
    lines.push(format!("风险：{risk}（{label}：{advice}）"));
    if mutates_browser {
        lines.push("注意：这是 browser_mutation 类命令，真正执行会改变浏览器状态。".to_string());
    }
    lines.push(String::new());
    lines.push(format!("将要执行 {} 步：", steps.len()));
    for (index, step) in steps.iter().enumerate() {
        let number = index + 1;
        match step["kind"].as_str().unwrap_or("") {
            "rpc" => {
                let method = step["method"].as_str().unwrap_or("");
                let description = step["description"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .unwrap_or(method);
                lines.push(format!("  {number}. [rpc] {description}"));
                if let Some(target) = target_text(&step["target"]) {
                    lines.push(format!("       目标：{target}"));
                }
                let params = step["params"].clone();
                lines.push(format!(
                    "       请求：POST /rpc {{\"method\":{},\"params\":{}}}",
                    json_str(method),
                    params
                ));
            }
            _ => {
                let action = step["action"].as_str().unwrap_or("write");
                let description = step["description"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .unwrap_or("本机文件操作");
                lines.push(format!("  {number}. [local:{action}] {description}"));
                for path in step["paths"].as_array().cloned().unwrap_or_default() {
                    lines.push(format!("       路径：{}", path.as_str().unwrap_or("")));
                }
            }
        }
    }
    for (title, key) in [
        ("警告：", "warnings"),
        ("需要确认：", "confirmations"),
        ("说明：", "notes"),
    ] {
        let items = plan[key].as_array().cloned().unwrap_or_default();
        if !items.is_empty() {
            lines.push(String::new());
            lines.push(title.to_string());
            for item in items {
                lines.push(format!("  - {}", item.as_str().unwrap_or("")));
            }
        }
    }
    lines.push(String::new());
    lines.push("确认无误后去掉 --dry-run 执行。".to_string());
    lines.join("\n")
}
