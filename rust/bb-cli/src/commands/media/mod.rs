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
const RECORD_USAGE_HINT: &str =
    "用法：bridge record <子命令>；用 bridge help record 查看每个子命令的参数。";
const RECORD_SUBCOMMANDS_HINT: &str =
    "可用子命令：start|stop|status|await|list|export。用 bridge help record 查看用法。";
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
    let mode = if let Some(raw) = args.flags.text("mode") {
        let lowered = raw.to_ascii_lowercase();
        if !["visible", "auto", "manual"].contains(&lowered.as_str()) {
            return Err(ArgError::new("--mode 需要 visible|auto|manual"));
        }
        lowered
    } else if args.flags.enabled("full") || args.flags.enabled("full-page") {
        "auto".to_string()
    } else {
        "visible".to_string()
    };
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
    if mode == "auto" {
        params.insert("fullPage".to_string(), Value::Bool(true));
    }
    for (flag, key) in [("format", "format"), ("selector", "selector")] {
        if let Some(value) = args.flags.text(flag) {
            params.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    if let Some(scope) = args.flags.text("scope") {
        let scope = scope.trim();
        if !["viewport", "document", "follow", "current"].contains(&scope) {
            return Err(ArgError::new(
                "--scope 只能是 viewport|document|follow|current",
            ));
        }
        params.insert("scope".to_string(), Value::String(scope.to_string()));
        match scope {
            "viewport" => {
                params.insert("fullPage".to_string(), Value::Bool(false));
            }
            "document" | "current" => {
                params.insert("fullPage".to_string(), Value::Bool(true));
            }
            "follow" => {
                params.insert("fullPage".to_string(), Value::Bool(true));
                params.insert("growth".to_string(), Value::Bool(true));
            }
            _ => {}
        }
    }
    if let Some(raw) = args.flags.text("region") {
        let parts: Vec<f64> = raw
            .split(',')
            .map(|item| item.trim().parse::<f64>().unwrap_or(f64::NAN))
            .collect();
        if parts.len() != 4
            || parts.iter().any(|value| !value.is_finite() || *value < 0.0)
            || parts[2] <= 0.0
            || parts[3] <= 0.0
        {
            return Err(ArgError::new(
                "--region 需要 x,y,w,h 四个非负数，且宽高大于 0",
            ));
        }
        params.insert(
            "region".to_string(),
            json!({"x": parts[0], "y": parts[1], "width": parts[2], "height": parts[3]}),
        );
    }
    if let Some(raw) = args.flags.text("tile-size") {
        let value = raw
            .trim()
            .parse::<u64>()
            .map_err(|_| ArgError::new("--tile-size 需要整数"))?;
        if value < 256 {
            return Err(ArgError::new("--tile-size 需要 ≥256"));
        }
        params.insert("tileSize".to_string(), Value::from(value));
    }
    if let Some(raw) = args.flags.text("stale-attempts") {
        let value = raw
            .trim()
            .parse::<u64>()
            .map_err(|_| ArgError::new("--stale-attempts 需要整数"))?;
        if value < 1 {
            return Err(ArgError::new("--stale-attempts 需要 ≥1"));
        }
        params.insert("staleAttempts".to_string(), Value::from(value));
    }
    if let Some(raw) = args.flags.text("grid-step") {
        let value = raw
            .trim()
            .parse::<i64>()
            .map_err(|_| ArgError::new("--grid-step 需要 10–200 的整数"))?;
        if !(10..=200).contains(&value) {
            return Err(ArgError::new("--grid-step 需要 10–200 的整数"));
        }
        params.insert("gridStep".to_string(), Value::from(value));
        params.insert("grid".to_string(), Value::Bool(true));
    }
    if let Some(raw) = args.flags.text("profile") {
        let axis = raw.trim().to_ascii_lowercase();
        if axis != "x" && axis != "y" {
            return Err(ArgError::new("--profile 只能是 x 或 y"));
        }
        params.insert("profile".to_string(), Value::String(axis));
    }
    if let Some(raw) = args.flags.text("region-scale") {
        let zoom = raw
            .trim()
            .parse::<f64>()
            .map_err(|_| ArgError::new("--region-scale 需要 1–8"))?;
        if !(1.0..=8.0).contains(&zoom) {
            return Err(ArgError::new("--region-scale 需要 1–8"));
        }
        params.insert("scale".to_string(), json!(zoom));
    }
    if let Some(raw) = args.flags.text("visual") {
        let value = raw
            .trim()
            .parse::<i64>()
            .map_err(|_| ArgError::new("--visual 需要 ≥1 的整数（视觉候选序号）"))?;
        if value < 1 {
            return Err(ArgError::new("--visual 需要 ≥1 的整数（视觉候选序号）"));
        }
        params.insert("visualIndex".to_string(), Value::from(value));
    }
    if let Some(raw) = args.flags.text("overlap") {
        let overlap = raw
            .trim()
            .parse::<f64>()
            .map_err(|_| ArgError::new("--overlap 需要非负数"))?;
        if !overlap.is_finite() || overlap < 0.0 {
            return Err(ArgError::new("--overlap 需要非负数"));
        }
        params.insert("overlap".to_string(), json!(overlap));
    }
    if let Some(quality) = args.flags.text("quality") {
        let value = quality
            .trim()
            .parse::<i64>()
            .map_err(|_| ArgError::new("--quality 需要 1–100 的整数"))?;
        if !(1..=100).contains(&value) {
            return Err(ArgError::new("--quality 需要 1–100 的整数"));
        }
        params.insert("quality".to_string(), Value::from(value));
    }
    for (flag, key) in [
        ("full-page", "fullPage"),
        ("annotate", "annotate"),
        ("stream", "stream"),
        ("segmented", "segmented"),
        ("diff", "diff"),
        ("grid", "grid"),
    ] {
        if args.flags.enabled(flag) {
            params.insert(key.to_string(), Value::Bool(true));
        }
    }
    let body = match crate::rpc::call("screenshot", &Value::Object(params), args.timeout_ms()?) {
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
    let mut segment_meta: Vec<Value> = Vec::new();
    // 流式截图：扩展暂存 base64，CLI 分块 screenshot.read → 拼成文件 → release。
    // 仅流式截图走 `captureId`；`capture_id` 是标注截图的身份（供 click --capture），不能读取即释放。
    let capture_stream = result
        .get("captureId")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(capture_id) = capture_stream.as_deref() {
        let mut chunks: Vec<u8> = Vec::new();
        let mut offset = 0_u64;
        for _ in 0..10_000 {
            let mut params = serde_json::Map::new();
            crate::commands::common::push_control(args, &mut params);
            params.insert("captureId".to_string(), json!(capture_id));
            params.insert("offset".to_string(), Value::from(offset));
            params.insert("length".to_string(), Value::from(512 * 1024_u64));
            let body = match crate::rpc::call(
                "screenshot.read",
                &Value::Object(params),
                args.timeout_ms()?,
            ) {
                Ok(body) => body,
                Err(error) => {
                    let message = format!("读取截图块失败：{error}");
                    if args.json {
                        output::emit_daemon_failure(
                            "screenshot",
                            &json!({"ok": false, "error": {"code": "E_SCREENSHOT", "message": message}}),
                        );
                    } else {
                        eprintln!("错误 E_SCREENSHOT: {message}");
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
            let chunk = body.get("result").cloned().unwrap_or_else(|| json!({}));
            if let Some(encoded) = chunk.get("dataBase64").and_then(Value::as_str) {
                if let Some(decoded) = crate::dataurl::decode_base64(encoded) {
                    chunks.extend_from_slice(&decoded);
                }
            }
            let next = chunk.get("nextOffset").and_then(Value::as_u64);
            if chunk.get("eof").and_then(Value::as_bool) == Some(true) {
                break;
            }
            match next {
                Some(value) if value > offset => offset = value,
                _ => {
                    let message = "截图流提前结束或缺少 nextOffset".to_string();
                    if args.json {
                        output::emit_daemon_failure(
                            "screenshot",
                            &json!({"ok": false, "error": {"code": "E_INTERNAL", "message": message}}),
                        );
                    } else {
                        eprintln!("错误 E_INTERNAL: {message}");
                    }
                    return Ok(1);
                }
            }
        }
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&target, &chunks) {
            let message = format!("截图已捕获，但写入本地文件失败：{error}");
            if args.json {
                output::emit_daemon_failure(
                    "screenshot",
                    &json!({"ok": false, "error": {"code": "E_SCREENSHOT", "message": message}}),
                );
            } else {
                eprintln!("错误 E_SCREENSHOT: {message}");
            }
            return Ok(1);
        }
        bytes = chunks.len() as u64;
        let mut release_params = serde_json::Map::new();
        crate::commands::common::push_control(args, &mut release_params);
        release_params.insert("captureId".to_string(), json!(capture_id));
        let _ = crate::rpc::call(
            "screenshot.release",
            &Value::Object(release_params),
            args.timeout_ms()?,
        );
    } else if let Some(data_url) = result.get("dataUrl").and_then(Value::as_str) {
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
        // 分段截图：主文件是第一段，其余段写到 `<base>-<n><ext>` 并在结果里给出 path/height/offsetY。
        if let Some(segments) = result.get("segments").and_then(Value::as_array) {
            if segments.len() > 1 {
                let extension = target
                    .extension()
                    .and_then(|value| value.to_str())
                    .map(|value| format!(".{value}"))
                    .unwrap_or_default();
                let base = target.with_extension("");
                let base = base.display().to_string();
                for (index, segment) in segments.iter().enumerate() {
                    let segment_path = if index == 0 {
                        target.clone()
                    } else {
                        std::path::PathBuf::from(format!("{base}-{}{extension}", index + 1))
                    };
                    if index > 0 {
                        if let Some(data_url) = segment.get("dataUrl").and_then(Value::as_str) {
                            let _ = crate::dataurl::write_data_url(
                                &segment_path.display().to_string(),
                                data_url,
                            );
                        }
                    }
                    segment_meta.push(json!({
                        "path": segment_path.display().to_string(),
                        "height": segment.get("height").cloned().unwrap_or(Value::Null),
                        "offsetY": segment.get("offsetY").cloned().unwrap_or(Value::Null),
                    }));
                }
            }
        }
    } else if let Some(path) = result.get("path").and_then(Value::as_str) {
        if let Ok(meta) = std::fs::metadata(path) {
            bytes = meta.len();
        }
    }
    // 流式分段截图：主文件已是首段，其余段同样落盘并产出 path 元数据。
    if segment_meta.is_empty() {
        if let Some(segments) = result.get("segments").and_then(Value::as_array) {
            if segments.len() > 1 {
                let extension = target
                    .extension()
                    .and_then(|value| value.to_str())
                    .map(|value| format!(".{value}"))
                    .unwrap_or_default();
                let base = target.with_extension("").display().to_string();
                for (index, segment) in segments.iter().enumerate() {
                    let segment_path = if index == 0 {
                        target.clone()
                    } else {
                        std::path::PathBuf::from(format!("{base}-{}{extension}", index + 1))
                    };
                    if index > 0 {
                        if let Some(data_url) = segment.get("dataUrl").and_then(Value::as_str) {
                            let _ = crate::dataurl::write_data_url(
                                &segment_path.display().to_string(),
                                data_url,
                            );
                        }
                    }
                    segment_meta.push(json!({
                        "path": segment_path.display().to_string(),
                        "height": segment.get("height").cloned().unwrap_or(Value::Null),
                        "offsetY": segment.get("offsetY").cloned().unwrap_or(Value::Null),
                    }));
                }
            }
        }
    }
    let mut saved = json!({
        "path": target.display().to_string(),
        "width": width,
        "height": height,
        "bytes": bytes,
    });
    if let Some(object) = saved.as_object_mut() {
        for key in [
            "capture_id",
            "captureAlias",
            "capture_mode",
            "visual",
            "capture_skipped",
            "tiled",
            "tile_size",
            "fixedFooter",
            "fixedTop",
            "dpr",
            "fixedBands",
            "stale",
            "stale_retries",
            "stale_attempts",
            "stale_repairs",
            "extended",
            "rewritten_tiles",
            "longshot_id",
            "tiles_persisted",
            "segmented",
            "segment_count",
            "diff",
            "full_page",
            "visual_refs",
            "profile",
            "streamed",
        ] {
            if let Some(value) = result.get(key) {
                object.insert(key.to_string(), value.clone());
            }
        }
        // 兼容扩展的 camelCase 字段名。
        for (camel, snake) in [
            ("captureId", "capture_id"),
            ("visualRefs", "visual_refs"),
            ("tileSize", "tile_size"),
            ("longshotId", "longshot_id"),
            ("fullPage", "full_page"),
        ] {
            if !object.contains_key(snake) {
                if let Some(value) = result.get(camel) {
                    object.insert(snake.to_string(), value.clone());
                }
            }
        }
        if !segment_meta.is_empty() {
            object.insert("segments".to_string(), Value::Array(segment_meta.clone()));
            object.insert("segmented".to_string(), Value::Bool(true));
            object.insert(
                "segment_count".to_string(),
                Value::from(segment_meta.len() as u64),
            );
        }
    }
    if args.json {
        output::emit_page_success("screenshot", &json!({"ok": true, "result": saved}));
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
    let Some(out) = args.flags.text("out").map(str::to_string) else {
        return Err(ArgError::new("pdf 需要 --out <file>"));
    };
    let target = {
        let raw = std::path::PathBuf::from(&out);
        if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir().unwrap_or_default().join(raw)
        }
    };
    let mut call = Call::with_control(args, "pdf", "pdf")?
        .bool_flag(args, "landscape", "landscape")
        .bool_flag(args, "print-background", "printBackground");
    if let Some(pages) = args.flags.text("pages") {
        call = call.insert("pages", Value::String(pages.to_string()));
    }
    if let Some(scale) = args.flags.text("scale") {
        if let Ok(number) = scale.trim().parse::<f64>() {
            call = call.insert("scale", json!(number));
        }
    }
    if let Some(margins) = args.flags.text("margins") {
        let parts: Vec<f64> = margins
            .split(',')
            .map(|item| item.trim().parse::<f64>().unwrap_or(f64::NAN))
            .collect();
        if parts.len() != 4 || parts.iter().any(|value| !value.is_finite()) {
            return Err(ArgError::new("--margins 需要 t,r,b,l 四个数字"));
        }
        call = call.insert(
            "margins",
            json!({"top": parts[0], "right": parts[1], "bottom": parts[2], "left": parts[3]}),
        );
    }
    call = call.set_timeout(args.timeout_ms()?.max(30_000));
    call.send_with_mut(args, |body| {
        let result = body.get("result").cloned().unwrap_or(Value::Null);
        let bytes = if let Some(encoded) = result.get("base64").and_then(Value::as_str) {
            crate::dataurl::decode_base64(encoded).unwrap_or_default()
        } else if let Some(data_url) = result.get("dataUrl").and_then(Value::as_str) {
            crate::dataurl::decode_base64(
                data_url
                    .split_once(',')
                    .map(|(_, tail)| tail)
                    .unwrap_or(data_url),
            )
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&target, &bytes) {
            let message = format!("PDF 写入失败（{}）：{error}", target.display());
            if let Some(object) = body.as_object_mut() {
                *object = serde_json::Map::new();
                object.insert("ok".to_string(), Value::Bool(false));
                object.insert(
                    "error".to_string(),
                    json!({"code": "E_ENV", "message": message}),
                );
            }
            return message;
        }
        if let Some(object) = body.get_mut("result").and_then(Value::as_object_mut) {
            object.remove("base64");
            object.remove("dataUrl");
            object.insert(
                "path".to_string(),
                Value::String(target.display().to_string()),
            );
            object.insert("bytes".to_string(), Value::from(bytes.len() as u64));
        }
        format!("已导出 PDF：{}（{} 字节）", target.display(), bytes.len())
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
            ArgError::with_code("E_BAD_SUBCOMMAND", VIDEO_USAGE).with_hint(
                "用法：bridge video <子命令>；用 bridge help video 查看每个子命令的参数。",
            ),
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
    // `status` / `durability`：Node 侧先查活动录制再回读录制列表，结果带 id/持久化字段。
    if matches!(sub, "status" | "durability") {
        let id = args.command_args().get(1).map(String::as_str);
        let mut params = serde_json::Map::new();
        crate::commands::common::push_control(args, &mut params);
        let session = params.get("session").cloned();
        let timeout = args.timeout_ms()?;
        if sub == "status" {
            let mut active_params = params.clone();
            if let Some(session) = &session {
                active_params.insert("session".to_string(), session.clone());
            }
            let active =
                match crate::rpc::call("video.status", &Value::Object(active_params), timeout) {
                    Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                        body.get("result").cloned().unwrap_or_else(|| json!({}))
                    }
                    Ok(body) => {
                        if args.json {
                            output::emit_daemon_failure("video", &body);
                        } else {
                            output::print_daemon_failure(&body);
                        }
                        let code = body
                            .pointer("/error/code")
                            .and_then(Value::as_str)
                            .unwrap_or("E_INTERNAL");
                        return Ok(output::exit_code_for_error(code));
                    }
                    Err(error) => {
                        if args.json {
                            output::emit_client_failure("video", &error);
                        } else {
                            eprintln!("错误 E_DAEMON: {error}");
                        }
                        return Ok(1);
                    }
                };
            let recording_id = active
                .get("recordingId")
                .and_then(Value::as_str)
                .map(str::to_string);
            if active.get("active").and_then(Value::as_bool) == Some(true)
                && (id.is_none() || recording_id.as_deref() == id)
            {
                let mut result = active;
                if let Some(object) = result.as_object_mut() {
                    object.insert("state".to_string(), Value::String("recording".to_string()));
                }
                if args.json {
                    output::emit_page_success("video", &json!({"ok": true, "result": result}));
                } else {
                    println!("录制中：{}", recording_id.as_deref().unwrap_or(""));
                }
                return Ok(0);
            }
            let mut found = None;
            for attempt in 0..6 {
                let listed =
                    match crate::rpc::call("video.list", &Value::Object(params.clone()), timeout) {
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
                if listed.get("ok").and_then(Value::as_bool) != Some(true) {
                    if args.json {
                        output::emit_daemon_failure("video", &listed);
                    } else {
                        output::print_daemon_failure(&listed);
                    }
                    return Ok(1);
                }
                let recordings = listed
                    .pointer("/result/recordings")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                found = recordings
                    .into_iter()
                    .find(|item| id.is_none() || item.get("id").and_then(Value::as_str) == id);
                if found.is_some() || attempt == 5 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            let Some(record) = found else {
                let message = format!("找不到录制 {}", id.unwrap_or(""));
                if args.json {
                    output::emit_daemon_failure(
                        "video",
                        &json!({"ok": false, "error": {"code": "E_NOT_FOUND", "message": message}}),
                    );
                } else {
                    eprintln!("错误 E_NOT_FOUND: {message}");
                }
                return Ok(1);
            };
            let mut result = record;
            if let Some(object) = result.as_object_mut() {
                object.insert("state".to_string(), Value::String("ready".to_string()));
            }
            if args.json {
                output::emit_page_success("video", &json!({"ok": true, "result": result}));
            } else {
                println!(
                    "已就绪：{}",
                    result.get("id").and_then(Value::as_str).unwrap_or("")
                );
            }
            return Ok(0);
        }
        let listed = match crate::rpc::call("video.list", &Value::Object(params), timeout) {
            Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => body,
            Ok(body) => {
                if args.json {
                    output::emit_daemon_failure("video", &body);
                } else {
                    output::print_daemon_failure(&body);
                }
                return Ok(1);
            }
            Err(error) => {
                if args.json {
                    output::emit_client_failure("video", &error);
                } else {
                    eprintln!("错误 E_DAEMON: {error}");
                }
                return Ok(1);
            }
        };
        let recordings = listed
            .pointer("/result/recordings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(record) = recordings.into_iter().find(|item| match id {
            Some(id) => item.get("id").and_then(Value::as_str) == Some(id),
            None => true,
        }) else {
            let message = match id {
                Some(id) => format!("没有该录制：{id}"),
                None => "没有录制".to_string(),
            };
            if args.json {
                output::emit_daemon_failure(
                    "video",
                    &json!({"ok": false, "error": {"code": "E_NOT_FOUND", "message": message}}),
                );
            } else {
                eprintln!("错误 E_NOT_FOUND: {message}");
            }
            return Ok(1);
        };
        let result = json!({
            "id": record.get("id").cloned().unwrap_or(Value::Null),
            "durability": record.get("durability").cloned().unwrap_or_else(|| json!("unknown")),
            "durability_parts": record.get("durability_parts").cloned().unwrap_or(Value::Null),
            "durability_policy": record.get("durability_policy").cloned().unwrap_or_else(|| json!("browser-readback")),
            "fsync_supported": record.get("fsync_supported").and_then(Value::as_bool) == Some(true),
            "storage_persisted": record.get("storage_persisted").and_then(Value::as_bool) == Some(true),
            "storage_quota": record.get("storage_quota").cloned().unwrap_or(Value::Null),
            "completeness": record.get("completeness").cloned().unwrap_or(Value::Null),
        });
        if args.json {
            output::emit_page_success("video", &json!({"ok": true, "result": result}));
        } else {
            println!(
                "durability={} policy={} fsync={}",
                result
                    .get("durability")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown"),
                result
                    .get("durability_policy")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                result
                    .get("fsync_supported")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            );
        }
        return Ok(0);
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
    let mut call = Call::with_control(args, "video", method)?
        .text_flag(args, "recording", "recording")
        .text_flag(args, "quality", "quality")
        .text_flag(args, "encoder", "encoder")
        .duration_flag(args, "duration", "durationMs", 0)?
        .int_flag(args, "max-duration-ms", "maxDurationMs")?
        .duration_flag(args, "ttl", "ttlMs", 0)?
        .bool_flag(args, "force-frames", "forceFrames");
    if matches!(
        sub,
        "discard" | "verify" | "fetch" | "status" | "durability"
    ) {
        if let Some(id) = args.command_args().get(1) {
            call = call.insert("recording", Value::String(id.clone()));
        }
    }
    call.send_with(args, |body| body.to_string())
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
    let mut call = Call::with_control(args, "record", method)?
        .text_flag(args, "recording", "recording")
        .text_flag(args, "out", "out");
    if sub == "start" {
        call = call
            .bool_flag(args, "screenshots", "screenshots")
            .bool_flag(args, "include-agent", "includeAgent")
            .bool_flag(args, "capture-network", "captureNetwork")
            .bool_flag(args, "redact-values", "redactValues")
            .text_flag(args, "purpose", "purpose")
            .int_flag(args, "max-page-tokens", "maxPageTokens")?
            .int_flag(args, "trace-version", "traceVersion")?;
    }
    call.send_with(args, |body| body.to_string())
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
        params.insert("sessionScope".to_string(), Value::String(scope.to_string()));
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
        object.insert("sessionScope", bb_trace::JsValue::String(scope.to_string()));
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

fn emit_dry_run(
    args: &Args,
    command: &str,
    subcommand: Option<&str>,
    plan: &bb_trace::dryrun::DryPlan,
) {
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
    let id = args.command_args().get(1).map(String::as_str).unwrap_or("");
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
        let hint = format!("该子命令最多接受 1 个位置参数。\n  用法：{RECORD_EXPORT_USAGE}");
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
            let failure =
                bb_trace::cli::OwnedFailure::new("E_ARG_TYPE", format!("`--{name}` 需要非空值"))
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
                bb_trace::cli::daemon_failure_envelope(
                    "record",
                    Some("export"),
                    &body_js,
                    RECORD_EXPORT_USAGE
                )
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
    let wanted = args.command_args().get(1).map(String::as_str).unwrap_or("");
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
    let mut trace =
        bb_trace::v3::build_trace_v3(&recording_js, &bb_trace::v3::BuildOptions::default());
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
                        ("label", bb_trace::JsValue::String("导出时页面".to_string())),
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
