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
    let call = Call::with_control(args, "emulate", "emulate")?
        .text_flag(args, "device", "device")
        .int_flag(args, "width", "width")?
        .int_flag(args, "height", "height")?
        .int_flag(args, "dpr", "dpr")?
        .text_flag(args, "ua", "ua")
        .text_flag(args, "touch", "touch")
        .text_flag(args, "timezone", "timezone")
        .text_flag(args, "locale", "locale")
        .bool_flag(args, "reset", "reset")
        .target_optional(args, 0)?;
    call.send_with(args, |body| body.to_string())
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
