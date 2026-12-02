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
    let call = Call::with_control(args, "download", "download")?
        .text_flag(args, "url", "url")
        .text_flag(args, "out", "out")
        // download.browser_relative_dir / max_byte_size（Node CLI 同名 flag）
        .text_flag(args, "relative-dir", "browserRelativeDir")
        .int_flag(args, "max-bytes", "maxByteSize")?
        .duration_flag(args, "timeout", "timeoutMs", 60_000)?
        .target_optional(args, 0)?;
    call.send_with(args, |body| {
        body.get("result")
            .and_then(|result| result.get("path"))
            .and_then(Value::as_str)
            .map(|path| format!("已下载：{path}"))
            .unwrap_or_else(|| "ok".to_string())
    })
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
