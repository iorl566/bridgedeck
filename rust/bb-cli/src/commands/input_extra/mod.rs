//! `input_extra` 命令组：download / upload / emulate / click-backend /
//! visual-click / visual-drag / visual-gesture / request-help。
//!
//! 对应 Node `cli/commands/page.mjs` 等。方法名即命令名；参数校验对齐 Node 的错误码与文案
//! （缺目标/缺 --visual/缺 --reason 等都在**触达 daemon 之前**报 `E_ARG_USAGE`）。
//!
//! 未做（报告里标注）：`download` 的本地落盘、`upload` 的多文件展开、
//! `visual-*` 的坐标/手势数组校验、`request-help` 的 criteria 结构解析。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "download" => download(args),
        "upload" => upload(args),
        "emulate" => emulate(args),
        "click-backend" => click_backend(args),
        "visual-click" => visual(args, "visual-click"),
        "visual-drag" => visual(args, "visual-drag"),
        "visual-gesture" => visual(args, "visual-gesture"),
        "request-help" => request_help(args),
        _ => return None,
    })
}

fn transfer_read(transfer_id: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut offset = 0_u64;
    for _ in 0..512 {
        let body = crate::rpc::call(
            "transfer.read",
            &json!({"transferId": transfer_id, "offset": offset, "maxBytes": 1024 * 1024}),
            60_000,
        )
        .map_err(|error| error.to_string())?;
        if body.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(body
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("transfer.read 失败")
                .to_string());
        }
        let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
        if let Some(encoded) = result.get("dataBase64").and_then(Value::as_str) {
            if let Some(bytes) = crate::dataurl::decode_base64(encoded) {
                out.extend_from_slice(&bytes);
            }
        }
        if result.get("eof").and_then(Value::as_bool) == Some(true) {
            return Ok(out);
        }
        let next = result
            .get("nextOffset")
            .and_then(Value::as_u64)
            .unwrap_or(offset);
        if next <= offset {
            return Err("transfer.read 没有推进 offset".to_string());
        }
        offset = next;
    }
    Err("transfer.read 分块过多".to_string())
}

fn download(args: &Args) -> Result<i32, ArgError> {
    if args.command_args().is_empty() && args.flags.text("url").is_none() {
        return Err(ArgError::new("download 需要 <ref|selector> 或 --url <url>"));
    }
    let timeout_ms = args
        .flags
        .text("timeout")
        .and_then(|raw| crate::args::parse_duration_ms(raw).ok().flatten())
        .unwrap_or(60_000);
    let call = Call::with_control(args, "download", "download")?
        .text_flag(args, "url", "url")
        .text_flag(args, "out", "out")
        // download.browser_relative_dir / max_byte_size（Node CLI 同名 flag）
        .text_flag(args, "relative-dir", "browserRelativeDir")
        .int_flag(args, "max-bytes", "maxByteSize")?
        .insert("timeoutMs", Value::from(timeout_ms))
        .set_timeout(args.timeout_ms()?.max(timeout_ms.saturating_add(3_000)))
        .target_optional(args, 0)?;
    let body = match crate::rpc::call(call.method, &Value::Object(call.params), call.timeout_ms) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                crate::output::emit_client_failure("download", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            crate::output::emit_daemon_failure("download", &body);
        } else {
            crate::output::print_daemon_failure(&body);
        }
        let code = body
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("E_INTERNAL");
        return Ok(crate::output::exit_code_for_error(code));
    }
    let mut body = body;
    let mut result = body.get("result").cloned().unwrap_or_else(|| json!({}));
    let filename = result
        .get("filename")
        .and_then(Value::as_str)
        .map(str::to_string);
    let transfer_id = result
        .get("transferId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut release_transfer = transfer_id.is_some();
    if let Some(out) = args.flags.text("out") {
        let target = {
            let raw = std::path::PathBuf::from(out);
            if raw.is_absolute() {
                raw
            } else {
                std::env::current_dir().unwrap_or_default().join(raw)
            }
        };
        if let Some(filename) = &filename {
            let overwrite = args.flags.enabled("overwrite");
            if target.exists() && !overwrite {
                if let Some(id) = &transfer_id {
                    let _ =
                        crate::rpc::call("transfer.release", &json!({"transferId": id}), 10_000);
                }
                let message = format!(
                    "目标文件已存在：{}（加 --overwrite 覆盖）",
                    target.display()
                );
                if args.json {
                    crate::output::emit_daemon_failure(
                        "download",
                        &json!({"ok": false, "error": {"code": "E_EXISTS", "message": message}}),
                    );
                } else {
                    eprintln!("错误 E_EXISTS: {message}");
                }
                return Ok(1);
            }
            let bytes = if let Some(id) = &transfer_id {
                transfer_read(id)
                    .map_err(|message| ArgError::with_code("E_DOWNLOAD_FAILED", message))?
            } else {
                std::fs::read(filename).map_err(|error| {
                    ArgError::with_code(
                        "E_DOWNLOAD_FAILED",
                        format!("读取下载文件失败（{filename}）：{error}"),
                    )
                })?
            };
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let write = || -> std::io::Result<()> {
                if overwrite {
                    std::fs::write(&target, &bytes)
                } else {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&target)?;
                    file.write_all(&bytes)
                }
            };
            if let Err(error) = write() {
                let code = if error.kind() == std::io::ErrorKind::AlreadyExists {
                    "E_EXISTS"
                } else {
                    "E_DOWNLOAD_FAILED"
                };
                let message = format!("写入下载文件失败：{error}");
                if args.json {
                    crate::output::emit_daemon_failure(
                        "download",
                        &json!({"ok": false, "error": {"code": code, "message": message}}),
                    );
                } else {
                    eprintln!("错误 {code}: {message}");
                }
                return Ok(1);
            }
            if args.flags.enabled("move") && transfer_id.is_none() {
                if let Ok(original) = std::path::absolute(filename) {
                    if original != target {
                        let _ = std::fs::remove_file(original);
                        if let Some(object) = result.as_object_mut() {
                            object.insert("browserCopyRemoved".to_string(), Value::Bool(true));
                        }
                    }
                }
            }
            if let Some(object) = result.as_object_mut() {
                object.insert(
                    "path".to_string(),
                    Value::String(target.display().to_string()),
                );
            }
        }
    }
    if let Some(id) = &transfer_id {
        if release_transfer {
            let _ = crate::rpc::call("transfer.release", &json!({"transferId": id}), 10_000);
            if let Some(object) = result.as_object_mut() {
                object.insert("transferReleased".to_string(), Value::Bool(true));
            }
        }
        release_transfer = false;
        let _ = release_transfer;
    }
    if let Some(filename) = &filename {
        if let Some(object) = result.as_object_mut() {
            object.insert("browserPath".to_string(), Value::String(filename.clone()));
        }
    }
    if let Some(object) = body.as_object_mut() {
        object.insert("result".to_string(), result.clone());
    }
    if args.json {
        crate::output::emit_page_success("download", &body);
        return Ok(0);
    }
    if !args.quiet {
        let out = result.get("path").and_then(Value::as_str).unwrap_or("");
        let bytes = result.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        if out.is_empty() {
            println!(
                "已下载：{}（{bytes} 字节）",
                filename.as_deref().unwrap_or("")
            );
        } else {
            println!("已下载：{out}（{bytes} 字节）");
        }
    }
    Ok(0)
}

fn upload(args: &Args) -> Result<i32, ArgError> {
    if args.command_args().is_empty() && args.flags.text("text").is_none() {
        return Err(ArgError::new("缺少参数 <ref|selector> 或 --text"));
    }
    let call = Call::with_control(args, "upload", "upload")?.target_optional(args, 0)?;
    // 文件路径：--files 逗号分隔 / --file 单个（Node 主要用法）/ 位置参数第 2 个起。
    let list: Vec<String> = match args.flags.text("files") {
        Some(text) => text
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect(),
        None => match args.flags.text("file") {
            Some(path) => vec![path.to_string()],
            None => args.command_args().iter().skip(1).cloned().collect(),
        },
    };
    if list.is_empty() {
        return Err(ArgError::new("upload 需要至少一个 --file <path>"));
    }
    // 与 Node 一致：内联 base64 随请求发送（≤4MB），同时带本机绝对路径供 CDP 直接赋值。
    // 超过 4MB 的文件需要 daemon staging（transfer.*），Rust CLI 暂未实现 → 明确拒绝。
    let mut files: Vec<Value> = Vec::new();
    let mut paths: Vec<Value> = Vec::new();
    let mut total = 0_usize;
    for entry in &list {
        let file_path = std::path::Path::new(entry);
        let bytes = std::fs::read(file_path).map_err(|error| {
            ArgError::new(format!("读取文件失败：{}（{error}）", file_path.display()))
        })?;
        total += bytes.len();
        let name = file_path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| entry.clone());
        let mime = guess_mime(&name);
        if bytes.len() > 4 * 1024 * 1024 {
            // 大文件走 daemon transfer 分块上传，避免把整文件塞进一次 JSON RPC。
            let transfer_id = stage_upload(args, &name, &bytes)?;
            let mut entry = json!({"name": name, "mime": mime, "transferId": transfer_id});
            if bytes.len() <= 8 * 1024 * 1024 {
                entry["base64"] = json!(crate::dataurl::encode_base64(&bytes));
            }
            files.push(entry);
            paths.push(Value::Null);
            continue;
        }
        let absolute = std::path::absolute(file_path)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| entry.clone());
        files.push(
            json!({"name": name, "mime": mime, "base64": crate::dataurl::encode_base64(&bytes)}),
        );
        paths.push(json!(absolute));
    }
    if total > 20 * 1024 * 1024 {
        return Err(ArgError::new("上传总大小超过 20MB"));
    }
    let mut call = call
        .insert("files", Value::Array(files))
        .insert("paths", Value::Array(paths));
    if args
        .flags
        .text("mode")
        .map(|mode| mode == "drop")
        .unwrap_or(false)
    {
        call = call.insert("mode", Value::String("drop".to_string()));
    }
    call.send_with(args, |_| "ok".to_string())
}

fn rpc_ok(method: &str, params: Value, timeout_ms: u64) -> Result<Value, ArgError> {
    match crate::rpc::call(method, &params, timeout_ms) {
        Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
            Ok(body.get("result").cloned().unwrap_or(Value::Null))
        }
        Ok(body) => {
            let code = body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("E_TRANSFER_STATE");
            let message = body
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("传输失败");
            let stable = if code == "E_TRANSFER_OFFSET" {
                "E_TRANSFER_OFFSET"
            } else {
                "E_TRANSFER_STATE"
            };
            Err(ArgError::with_code(stable, format!("{code}：{message}")))
        }
        Err(error) => Err(ArgError::with_code(
            "E_TRANSFER_STATE",
            format!("{method} 失败：{error}"),
        )),
    }
}

/// 大文件分块上传：transfer.begin → transfer.chunk* → transfer.finish（失败时释放）。
fn stage_upload(args: &Args, name: &str, bytes: &[u8]) -> Result<String, ArgError> {
    let mut begin = serde_json::Map::new();
    if let Some(session) = args.flags.text("session") {
        begin.insert("session".to_string(), json!(session));
    }
    begin.insert("name".to_string(), json!(name));
    begin.insert("byteSize".to_string(), json!(bytes.len()));
    let started = rpc_ok("transfer.begin", Value::Object(begin), 30_000)?;
    let transfer_id = started
        .get("transferId")
        .and_then(Value::as_str)
        .ok_or_else(|| ArgError::with_code("E_TRANSFER_STATE", "transfer.begin 未返回 transferId"))?
        .to_string();
    let chunk_size = started
        .get("chunkSize")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .unwrap_or(1024 * 1024) as usize;
    let mut offset = 0usize;
    let result = (|| -> Result<(), ArgError> {
        while offset < bytes.len() {
            let end = (offset + chunk_size).min(bytes.len());
            let chunk = &bytes[offset..end];
            let written = rpc_ok(
                "transfer.chunk",
                json!({
                    "transferId": transfer_id,
                    "offset": offset,
                    "dataBase64": crate::dataurl::encode_base64(chunk),
                }),
                60_000,
            )?;
            let next = written
                .get("nextOffset")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    ArgError::with_code("E_TRANSFER_OFFSET", "transfer.chunk 未返回 nextOffset")
                })? as usize;
            if next != offset + chunk.len() {
                return Err(ArgError::with_code(
                    "E_TRANSFER_OFFSET",
                    format!("transfer.chunk nextOffset 不连续：{next}"),
                ));
            }
            offset = next;
        }
        rpc_ok(
            "transfer.finish",
            json!({"transferId": transfer_id}),
            30_000,
        )?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = crate::rpc::call(
            "transfer.release",
            &json!({"transferId": transfer_id}),
            10_000,
        );
        return Err(error);
    }
    Ok(transfer_id)
}

fn guess_mime(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or("");
    match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "csv" => "text/csv",
        "txt" | "log" | "md" => "text/plain",
        "zip" => "application/zip",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn emulate(args: &Args) -> Result<i32, ArgError> {
    let has_any = args.flags.enabled("reset")
        || args.flags.text("width").is_some()
        || args.flags.text("height").is_some()
        || args.flags.text("device").is_some()
        || args.flags.text("timezone").is_some()
        || args.flags.text("locale").is_some()
        || args.flags.text("geolocation").is_some()
        || args.flags.text("ua").is_some()
        || args.flags.text("touch").is_some();
    if !has_any {
        return Err(ArgError::new(
            "emulate 至少给一个参数（--width/--timezone/--geolocation/--reset 等）",
        ));
    }
    let device = args.flags.text("device");
    let preset: Option<(u64, u64, f64, bool, &str)> = match device {
        None => None,
        Some("iphone-14") => Some((
            390,
            844,
            3.0,
            true,
            "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) AppleWebKit/605.1.15",
        )),
        Some("iphone-14-pro-max") => Some((
            430,
            932,
            3.0,
            true,
            "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) AppleWebKit/605.1.15",
        )),
        Some("iphone-se") => Some((
            375,
            667,
            2.0,
            true,
            "Mozilla/5.0 (iPhone; CPU iPhone OS 15_0 like Mac OS X) AppleWebKit/605.1.15",
        )),
        Some("pixel-7") => Some((
            412,
            915,
            2.625,
            true,
            "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36",
        )),
        Some("galaxy-s23") => Some((
            360,
            780,
            3.0,
            true,
            "Mozilla/5.0 (Linux; Android 13; SM-S911B) AppleWebKit/537.36",
        )),
        Some("ipad-mini") => Some((
            768,
            1024,
            2.0,
            true,
            "Mozilla/5.0 (iPad; CPU OS 16_0 like Mac OS X) AppleWebKit/605.1.15",
        )),
        Some("galaxy-tab-s8") => Some((
            800,
            1280,
            2.0,
            true,
            "Mozilla/5.0 (Linux; Android 13; SM-X700) AppleWebKit/537.36",
        )),
        Some(other) => return Err(ArgError::new(format!("未知 --device：{other}"))),
    };
    let width = match args.flags.text("width") {
        Some(raw) => Some(
            raw.trim()
                .parse::<u64>()
                .map_err(|_| ArgError::new("--width 需要 ≥1 的整数"))?,
        ),
        None => preset.map(|item| item.0),
    };
    let height = match args.flags.text("height") {
        Some(raw) => Some(
            raw.trim()
                .parse::<u64>()
                .map_err(|_| ArgError::new("--height 需要 ≥1 的整数"))?,
        ),
        None => preset.map(|item| item.1),
    };
    if width.is_some() != height.is_some() {
        return Err(ArgError::new("--width 与 --height 需要同时给"));
    }
    let mut call = Call::with_control(args, "emulate", "emulate")?;
    if let (Some(width), Some(height)) = (width, height) {
        let mut viewport = serde_json::Map::new();
        viewport.insert("width".to_string(), json!(width));
        viewport.insert("height".to_string(), json!(height));
        let dpr = if let Some(raw) = args.flags.text("dpr") {
            Some(
                raw.trim()
                    .parse::<f64>()
                    .map_err(|_| ArgError::new("--dpr 需要正数"))?,
            )
        } else {
            preset.map(|item| item.2)
        };
        if let Some(dpr) = dpr.filter(|value| value.is_finite() && *value > 0.0) {
            viewport.insert("deviceScaleFactor".to_string(), json!(dpr));
        }
        if args.flags.enabled("mobile") || preset.is_some_and(|item| item.3) {
            viewport.insert("mobile".to_string(), json!(true));
        }
        call = call.insert("viewport", Value::Object(viewport));
    }
    let ua = args
        .flags
        .text("ua")
        .map(str::to_string)
        .or_else(|| preset.map(|item| item.4.to_string()));
    if let Some(ua) = ua.filter(|value| !value.is_empty()) {
        call = call.insert("userAgent", Value::String(ua));
    }
    if let Some(language) = args.flags.text("accept-language") {
        call = call.insert("acceptLanguage", Value::String(language.to_string()));
    }
    if args.flags.enabled("touch") {
        call = call.insert("touch", Value::Bool(true));
    }
    if args.flags.enabled("no-touch") {
        call = call.insert("touch", Value::Bool(false));
    }
    if let Some(points) = args.flags.text("max-touch-points") {
        let points = points
            .trim()
            .parse::<u64>()
            .map_err(|_| ArgError::new("--max-touch-points 需要 1–10 的整数"))?;
        if !(1..=10).contains(&points) {
            return Err(ArgError::new("--max-touch-points 需要 1–10 的整数"));
        }
        call = call.insert("maxTouchPoints", Value::from(points));
    }
    if let Some(timezone) = args.flags.text("timezone") {
        call = call.insert("timezone", Value::String(timezone.to_string()));
    }
    if let Some(locale) = args.flags.text("locale") {
        call = call.insert("locale", Value::String(locale.to_string()));
    }
    if let Some(raw) = args.flags.text("geolocation") {
        let parts: Vec<f64> = raw
            .split(',')
            .map(|item| item.trim().parse::<f64>().unwrap_or(f64::NAN))
            .collect();
        if parts.len() < 2 || parts.iter().any(|value| !value.is_finite()) {
            return Err(ArgError::new("--geolocation 需要 \"<lat>,<lon>\""));
        }
        call = call.insert(
            "geolocation",
            json!({"latitude": parts[0], "longitude": parts[1]}),
        );
    }
    if args.flags.enabled("reset") || args.flags.enabled("off") {
        call = call.insert("reset", Value::Bool(true));
    }
    call.send_with(args, |body| body.to_string())
}

fn click_backend(args: &Args) -> Result<i32, ArgError> {
    let backend_id = args
        .flags
        .text("backend")
        .or_else(|| args.flags.text("backend-id"))
        .or_else(|| args.command_args().first().map(String::as_str))
        .ok_or_else(|| ArgError::new("缺少参数 <backendId>"))?;
    let parsed = backend_id
        .parse::<i64>()
        .map_err(|_| ArgError::new(format!("<backendId> 需要整数，收到 \"{backend_id}\"")))?;
    Call::with_control(args, "click-backend", "click-backend")?
        .insert("backendId", Value::from(parsed))
        .send_with(args, |body| body.to_string())
}

fn visual(args: &Args, command: &'static str) -> Result<i32, ArgError> {
    if command == "visual-gesture" {
        let has_plan = args.flags.text("plan").is_some();
        let has_points = args.flags.text("points").is_some() && args.flags.text("visual").is_some();
        if !has_plan && !has_points {
            return Err(ArgError::new(
                "visual-gesture 需要 --plan <file|json> 或 --points \"x,y;x,y\" --visual N",
            ));
        }
    } else if args.flags.text("visual").is_none() {
        return Err(ArgError::new(format!(
            "{command} 需要 --visual <index>（先用 bridge visuals 取序号）"
        )));
    }
    let call = Call::with_control(args, command, command)?
        .text_flag(args, "visual", "visual")
        .text_flag(args, "plan", "plan")
        .text_flag(args, "capture", "capture")
        .text_flag(args, "points", "points")
        .int_flag(args, "image-x", "imageX")?
        .int_flag(args, "image-y", "imageY")?
        .int_flag(args, "image-dx", "imageDx")?
        .int_flag(args, "image-dy", "imageDy")?;
    call.send_with(args, |body| body.to_string())
}

fn request_help(args: &Args) -> Result<i32, ArgError> {
    let prompt = args
        .flags
        .text("reason")
        .or_else(|| args.flags.text("prompt"))
        .or_else(|| args.command_args().first().map(String::as_str))
        .ok_or_else(|| ArgError::new("request-help 需要 --prompt 或 --reason <text>"))?;
    let timeout_ms = args
        .flags
        .text("timeout")
        .and_then(|raw| crate::args::parse_duration_ms(raw).ok().flatten())
        .unwrap_or(180_000)
        .max(5_000);
    let mut call = Call::with_control(args, "request-help", "request-help")?
        .insert("reason", Value::String(prompt.to_string()))
        .insert("timeoutMs", Value::from(timeout_ms))
        .set_timeout(timeout_ms.saturating_add(5_000));
    if let Some(raw) = args.flags.text("target") {
        let targets: Vec<Value> = raw
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .take(8)
            .map(|item| Value::String(item.to_string()))
            .collect();
        if let Some(first) = targets.first().cloned() {
            call = call.insert("target", first);
            call = call.insert("targets", Value::Array(targets));
        }
    }
    if let Some(title) = args.flags.text("title") {
        call = call.insert("title", Value::String(title.to_string()));
    }
    if let Some(raw) = args.flags.text("until") {
        let criteria: Value =
            serde_json::from_str(raw).map_err(|_| ArgError::new("--until 需要 JSON 数组"))?;
        let Some(items) = criteria.as_array() else {
            return Err(ArgError::new("--until 需要 JSON 数组"));
        };
        if items.is_empty() || items.len() > 10 {
            return Err(ArgError::new("--until 需要 1-10 条完成条件"));
        }
        let mut normalized = Vec::new();
        for item in items {
            let Some(object) = item.as_object() else {
                return Err(ArgError::new("--until 每条条件需要对象"));
            };
            let kind = object
                .get("kind")
                .or_else(|| object.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match kind {
                "selector_exists" | "selector_visible" => {
                    let selector = object.get("selector").and_then(Value::as_str).unwrap_or("");
                    if selector.is_empty() {
                        return Err(ArgError::new(format!("--until 的 {kind} 需要 selector")));
                    }
                    normalized.push(json!({"kind": kind, "selector": selector}));
                }
                "text_exists" | "url_contains" => {
                    let text = object.get("text").and_then(Value::as_str).unwrap_or("");
                    if text.is_empty() {
                        return Err(ArgError::new(format!("--until 的 {kind} 需要 text")));
                    }
                    normalized.push(json!({"kind": kind, "text": text}));
                }
                _ => {
                    return Err(ArgError::new(
                        "--until 支持 selector_exists/selector_visible/text_exists/url_contains",
                    ));
                }
            }
        }
        call = call.insert("criteria", Value::Array(normalized));
    }
    call.send_with(args, |body| {
        let action = body
            .pointer("/result/action")
            .and_then(Value::as_str)
            .unwrap_or("timeout");
        match action {
            "done" => "用户已处理完成".to_string(),
            "skip" => "用户选择跳过".to_string(),
            _ => "等待超时，用户未响应".to_string(),
        }
    })
}

#[cfg(test)]
mod tests;
