//! `input_extra` 命令组：download / upload / emulate / click-backend /
//! visual-click / visual-drag / visual-gesture / request-help。
//!
//! 对应 Node `cli/commands/page.mjs` 等。方法名即命令名；参数校验对齐 Node 的错误码与文案
//! （缺目标/缺 --visual/缺 --reason 等都在**触达 daemon 之前**报 `E_ARG_USAGE`）。
//!
//! 未做（报告里标注）：`download` 的本地落盘、`upload` 的多文件展开、
//! `visual-*` 的坐标/手势数组校验、`request-help` 的 criteria 结构解析。

use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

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

fn download(args: &Args) -> Result<i32, ArgError> {
    if args.command_args().is_empty() && args.flags.text("url").is_none() {
        return Err(ArgError::new("download 需要 <ref|selector> 或 --url <url>"));
    }
    let out = args.flags.text("out").map(str::to_string);
    let call = Call::with_control(args, "download", "download")?
        .text_flag(args, "url", "url")
        .text_flag(args, "out", "out")
        // download.browser_relative_dir / max_byte_size（Node CLI 同名 flag）
        .text_flag(args, "relative-dir", "browserRelativeDir")
        .int_flag(args, "max-bytes", "maxByteSize")?
        .duration_flag(args, "timeout", "timeoutMs", 60_000)?
        .target_optional(args, 0)?;
    let (method, params, timeout_ms) = call.into_request();
    let mut body = match crate::rpc::call(method, &Value::Object(params), timeout_ms) {
        Ok(reply) => reply,
        Err(error) => {
            if args.json {
                output::emit_client_failure("download", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("download", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    // 与 Node CLI 一致：--out 时把下载字节落到本地路径（daemon staging → transfer.read 分块）。
    let mut written: Option<usize> = None;
    if let Some(out_path) = &out {
        match save_download(&body, out_path) {
            Ok(bytes) => written = Some(bytes),
            Err(message) => {
                let error = crate::args::ArgError::new(format!("下载落盘失败：{message}"));
                if args.json {
                    output::emit_arg_failure(Some("download"), &error);
                } else {
                    eprintln!("下载落盘失败：{message}");
                }
                return Ok(1);
            }
        }
        if let Some(result) = body.get_mut("result").and_then(Value::as_object_mut) {
            result.insert("path".to_string(), Value::String(out_path.clone()));
            result.insert("bytes".to_string(), Value::from(written.unwrap_or(0)));
        }
    }
    if args.json {
        output::emit_page_success("download", &body);
        return Ok(0);
    }
    if !args.quiet {
        match (&out, written) {
            (Some(path), Some(bytes)) => println!("已下载：{path}（{bytes} 字节）"),
            _ => println!("ok"),
        }
    }
    Ok(0)
}

/// 把 download 结果的字节写到 out：优先 transferId 分块读；没有 transfer 时按 filename 复制。
fn save_download(body: &Value, out_path: &str) -> Result<usize, String> {
    let result = body
        .get("result")
        .ok_or_else(|| "回包缺少 result".to_string())?;
    let target = std::path::Path::new(out_path);
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| format!("创建目录失败：{error}"))?;
        }
    }
    if let Some(transfer_id) = result.get("transferId").and_then(Value::as_str) {
        let mut bytes = Vec::new();
        let mut offset: i64 = 0;
        loop {
            let params =
                json!({"transferId": transfer_id, "offset": offset, "maxBytes": 1_048_576});
            let chunk = crate::rpc::call("transfer.read", &params, 60_000)
                .map_err(|error| format!("transfer.read 失败：{error}"))?;
            if chunk.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(format!("transfer.read 回包失败：{chunk}"));
            }
            let payload = chunk.get("result").unwrap_or(&Value::Null);
            if let Some(data) = payload.get("dataBase64").and_then(Value::as_str) {
                let decoded = crate::dataurl::decode_base64(data)
                    .ok_or_else(|| "transfer.read dataBase64 解码失败".to_string())?;
                bytes.extend_from_slice(&decoded);
            }
            if payload.get("eof").and_then(Value::as_bool) == Some(true) {
                break;
            }
            let next = payload
                .get("nextOffset")
                .and_then(Value::as_i64)
                .unwrap_or(-1);
            if next <= offset {
                return Err(format!(
                    "transfer.read 没有推进 offset（{offset} → {next}）"
                ));
            }
            offset = next;
        }
        std::fs::write(target, &bytes).map_err(|error| format!("写文件失败：{error}"))?;
        return Ok(bytes.len());
    }
    if let Some(filename) = result.get("filename").and_then(Value::as_str) {
        let source = std::path::Path::new(filename);
        if source.is_file() {
            let bytes = std::fs::read(source)
                .map_err(|error| format!("读取浏览器下载文件失败：{error}"))?;
            std::fs::write(target, &bytes).map_err(|error| format!("写文件失败：{error}"))?;
            return Ok(bytes.len());
        }
    }
    Err("回包既没有 transferId 也没有可用的 filename".to_string())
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
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(ArgError::with_code(
                "E_UNSUPPORTED_CAPABILITY",
                "Rust CLI 暂不支持 >4MB 的上传（需 daemon staging）；请用 Node CLI 或拆分文件",
            ));
        }
        let name = file_path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| entry.clone());
        let mime = guess_mime(&name);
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
    // 对齐 Node CLI：--device <preset> 在本地展开成 viewport/userAgent/touch，
    // 扩展只认展开后的参数（之前直接发 device 名字会被忽略，applied 为空）。
    const PRESETS: &[(&str, i64, i64, f64, bool, &str)] = &[
        ("iphone-14", 390, 844, 3.0, true, "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1"),
        ("iphone-14-pro-max", 430, 932, 3.0, true, "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1"),
        ("iphone-se", 375, 667, 2.0, true, "Mozilla/5.0 (iPhone; CPU iPhone OS 15_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.0 Mobile/15E148 Safari/604.1"),
        ("pixel-7", 412, 915, 2.625, true, "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36"),
        ("galaxy-s23", 360, 780, 3.0, true, "Mozilla/5.0 (Linux; Android 13; SM-S911B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36"),
        ("ipad-mini", 768, 1024, 2.0, true, "Mozilla/5.0 (iPad; CPU OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1"),
        ("galaxy-tab-s8", 800, 1280, 2.0, true, "Mozilla/5.0 (Linux; Android 13; SM-X700) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36"),
    ];
    let mut preset = None;
    if let Some(device) = args.flags.text("device") {
        preset = PRESETS.iter().find(|(name, ..)| *name == device).copied();
        if preset.is_none() {
            return Err(ArgError::new(format!("未知 --device：{device}")));
        }
    }
    let mut params = Map::new();
    let width = match args.flags.text("width") {
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .map_err(|_| ArgError::new(format!("--width 需要整数，收到 \"{raw}\"")))?,
        None => preset.map(|(_, width, ..)| width).unwrap_or(0),
    };
    let height = match args.flags.text("height") {
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .map_err(|_| ArgError::new(format!("--height 需要整数，收到 \"{raw}\"")))?,
        None => preset.map(|(_, _, height, ..)| height).unwrap_or(0),
    };
    if width > 0 || height > 0 {
        if width <= 0 || height <= 0 {
            return Err(ArgError::new("--width 与 --height 需要同时给"));
        }
        let mut viewport = Map::new();
        viewport.insert("width".to_string(), Value::from(width));
        viewport.insert("height".to_string(), Value::from(height));
        let dpr = match args.flags.text("dpr") {
            Some(raw) => raw
                .trim()
                .parse::<f64>()
                .map_err(|_| ArgError::new(format!("--dpr 需要数字，收到 \"{raw}\"")))?,
            None => preset.map(|(_, _, _, dpr, ..)| dpr).unwrap_or(f64::NAN),
        };
        if dpr.is_finite() && dpr > 0.0 {
            viewport.insert("deviceScaleFactor".to_string(), json!(dpr));
        }
        if args.flags.enabled("mobile") || preset.map(|(.., mobile, _)| mobile).unwrap_or(false) {
            viewport.insert("mobile".to_string(), Value::Bool(true));
        }
        params.insert("viewport".to_string(), Value::Object(viewport));
    }
    let ua = match args.flags.text("ua") {
        Some(value) => value.to_string(),
        None => preset.map(|(.., ua)| ua.to_string()).unwrap_or_default(),
    };
    if !ua.is_empty() {
        params.insert("userAgent".to_string(), Value::String(ua));
    }
    if let Some(value) = args.flags.text("accept-language") {
        params.insert(
            "acceptLanguage".to_string(),
            Value::String(value.to_string()),
        );
    }
    if args.flags.enabled("touch") {
        params.insert("touch".to_string(), Value::Bool(true));
    }
    if args.flags.enabled("no-touch") {
        params.insert("touch".to_string(), Value::Bool(false));
    }
    if let Some(value) = args.flags.text("timezone") {
        params.insert("timezone".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("locale") {
        params.insert("locale".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("geolocation") {
        let parts: Vec<&str> = value.split(',').map(str::trim).collect();
        let latitude = parts.first().and_then(|item| item.parse::<f64>().ok());
        let longitude = parts.get(1).and_then(|item| item.parse::<f64>().ok());
        let (Some(latitude), Some(longitude)) = (latitude, longitude) else {
            return Err(ArgError::new("--geolocation 需要 \"<lat>,<lon>\""));
        };
        params.insert(
            "geolocation".to_string(),
            json!({"latitude": latitude, "longitude": longitude}),
        );
    }
    if args.flags.enabled("reset") || args.flags.enabled("off") {
        params.insert("reset".to_string(), Value::Bool(true));
    }
    if params.is_empty() {
        return Err(ArgError::new(
            "emulate 至少给一个参数（--width/--timezone/--geolocation/--reset 等）",
        ));
    }
    Call::with_control(args, "emulate", "emulate")?
        .merge(params)
        .send_with(args, |_| "ok".to_string())
}

fn click_backend(args: &Args) -> Result<i32, ArgError> {
    let backend_id = args
        .flags
        .text("backend-id")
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
    let reason = args
        .flags
        .text("reason")
        .or_else(|| args.command_args().first().map(String::as_str))
        .ok_or_else(|| ArgError::new("request-help 需要 --reason <说明>"))?;
    let mut call = Call::with_control(args, "request-help", "request-help")?
        .insert("reason", Value::String(reason.to_string()))
        .duration_flag(args, "timeout", "timeoutMs", 60_000)?;
    if let Some(criteria) = args.flags.text("criteria") {
        call = call.insert("criteria", Value::String(criteria.to_string()));
    }
    call.send_with(args, |body| body.to_string())
}

#[cfg(test)]
mod tests;
