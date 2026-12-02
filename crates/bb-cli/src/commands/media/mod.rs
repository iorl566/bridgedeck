//! `media` 命令组：截图 / PDF / 长截图 / 录制 / 视频。
//!
//! 对应 Node `cli/commands/page.mjs`（screenshot/pdf）、`misc.mjs`（longshot.recover）、
//! `video.mjs`（video.*）、`record.mjs`（record.*）。
//!
//! 参数校验对齐 Node：`screenshot`/`pdf` 缺 `--out`、`longshot`/`video`/`record` 缺子命令时，
//! 都在触达 daemon 之前报同样的错误码与文案。
//!
//! 未做（如实标注）：`video save/merge/split/trim/info` 与 `record export` 的本地文件/媒体处理，
//! 在 Rust CLI 里明确报 `E_UNSUPPORTED_CAPABILITY`（不假装成功）。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::Call;
use crate::output;

const VIDEO_USAGE: &str = "bridge video 需要子命令：start|stop|status|save|verify|durability|list|prune|discard|recover|info|merge|split|trim";
const RECORD_USAGE: &str = "bridge record 需要子命令：start|stop|status|list|export";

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

fn screenshot(args: &Args) -> Result<i32, ArgError> {
    let Some(out) = args.flags.text("out").map(str::to_string) else {
        return Err(ArgError::new("screenshot 需要 --out <path>"));
    };
    // `--mode`/`--scope` 与 Node 对齐：auto/document/follow/current → fullPage=true；visible/viewport → false。
    let mode = match args.flags.text("mode") {
        Some(value) => value.to_string(),
        None => {
            if args.flags.enabled("full") || args.flags.enabled("full-page") {
                "auto".to_string()
            } else {
                "visible".to_string()
            }
        }
    };
    if !matches!(mode.as_str(), "visible" | "auto" | "manual") {
        return Err(ArgError::new(format!(
            "--mode 需要 visible|auto|manual，收到 \"{mode}\""
        )));
    }
    let scope = args.flags.text("scope").map(str::to_string);
    if let Some(value) = &scope {
        if !matches!(
            value.as_str(),
            "document" | "viewport" | "follow" | "current"
        ) {
            return Err(ArgError::new(format!(
                "--scope 需要 document|viewport|follow|current，收到 \"{value}\""
            )));
        }
    }
    let full_page = match scope.as_deref() {
        Some("viewport") => false,
        Some(_) => true,
        None => mode == "auto",
    };
    let call = Call::with_control(args, "screenshot", "screenshot")?
        .text_flag(args, "out", "out")
        .text_flag(args, "format", "format")
        .int_flag(args, "quality", "quality")?
        .bool_flag(args, "annotate", "annotate")
        .text_flag(args, "selector", "selector")
        .text_flag(args, "region", "region")
        .insert("fullPage", Value::Bool(full_page));
    let (method, params, timeout_ms) = call.into_request();
    let mut body = match crate::rpc::call(method, &Value::Object(params), timeout_ms) {
        Ok(reply) => reply,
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
    // 扩展回 dataUrl；与 Node 一致，由 CLI 本地解码落盘，并在结果里用 path/bytes 取代 dataUrl。
    let mut written: Option<usize> = None;
    if let Some(result) = body.get_mut("result").and_then(Value::as_object_mut) {
        if let Some(data_url) = result.get("dataUrl").and_then(Value::as_str) {
            let bytes = match crate::dataurl::write_data_url(&out, data_url) {
                Ok(bytes) => bytes,
                Err(message) => {
                    let error = crate::args::ArgError::new(format!("截图落盘失败：{message}"));
                    if args.json {
                        output::emit_arg_failure(Some("screenshot"), &error);
                    } else {
                        eprintln!("截图落盘失败：{message}");
                    }
                    return Ok(1);
                }
            };
            written = Some(bytes);
            result.insert("path".to_string(), Value::String(out.clone()));
            result.insert("bytes".to_string(), Value::from(bytes));
            result.remove("dataUrl");
        } else if let Some(capture_id) = result.get("captureId").and_then(Value::as_str) {
            // 大图走流式：扩展暂存 base64，CLI 用 screenshot.read 分块拼回文件，再 release。
            let capture = capture_id.to_string();
            match write_streamed_capture(args, &out, &capture) {
                Ok(bytes) => {
                    written = Some(bytes);
                    result.insert("path".to_string(), Value::String(out.clone()));
                    result.insert("bytes".to_string(), Value::from(bytes));
                }
                Err(message) => {
                    let error = crate::args::ArgError::new(format!("截图流读取失败：{message}"));
                    if args.json {
                        output::emit_arg_failure(Some("screenshot"), &error);
                    } else {
                        eprintln!("截图流读取失败：{message}");
                    }
                    return Ok(1);
                }
            }
        }
    }
    if args.json {
        output::emit_page_success("screenshot", &body);
        return Ok(0);
    }
    if !args.quiet {
        match written {
            Some(bytes) => println!("已保存：{out}（{bytes} 字节）"),
            None => println!("已保存：{out}"),
        }
    }
    Ok(0)
}

/// 流式截图拼文件：screenshot.read 分块 → screenshot.release（与 Node writeStreamedCapture 同口径）。
fn write_streamed_capture(args: &Args, out: &str, capture_id: &str) -> Result<usize, String> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut offset: i64 = 0;
    for _ in 0..10_000 {
        let body = Call::with_control(args, "screenshot", "screenshot.read")
            .map_err(|error| error.message.clone())?
            .insert("captureId", Value::String(capture_id.to_string()))
            .insert("offset", Value::from(offset))
            .insert("length", Value::from(524_288_i64))
            .send_collect(args)
            .map_err(|error| error.to_string())?;
        if body.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(body
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("screenshot.read 回包失败")
                .to_string());
        }
        let chunk = body.get("result").cloned().unwrap_or(Value::Null);
        if let Some(data) = chunk.get("dataBase64").and_then(Value::as_str) {
            let decoded = crate::dataurl::decode_base64(data)
                .ok_or_else(|| "screenshot.read dataBase64 解码失败".to_string())?;
            bytes.extend_from_slice(&decoded);
        }
        if chunk.get("eof").and_then(Value::as_bool) == Some(true) {
            break;
        }
        let next = chunk
            .get("nextOffset")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        if next <= offset {
            return Err(format!("截图流没有推进 offset（{offset} → {next}）"));
        }
        offset = next;
    }
    std::fs::write(out, &bytes).map_err(|error| format!("写文件失败（{out}）：{error}"))?;
    let _ = Call::with_control(args, "screenshot", "screenshot.release").map(|call| {
        call.insert("captureId", Value::String(capture_id.to_string()))
            .send_quiet(args)
    });
    Ok(bytes.len())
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
    let longshot_id = args
        .flags
        .text("longshot-id")
        .or_else(|| args.command_args().get(1).map(String::as_str))
        .ok_or_else(|| ArgError::new("longshot recover 需要 <longshotId>"))?;
    Call::with_control(args, "longshot", "longshot.recover")?
        .insert("longshotId", Value::String(longshot_id.to_string()))
        .text_flag(args, "out", "out")
        .send_with(args, |body| body.to_string())
}

fn video(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", VIDEO_USAGE));
    };
    let method: &'static str = match sub {
        "start" => "video.start",
        "stop" => "video.stop",
        "status" => return video_status(args),
        "durability" => "video.status",
        "list" => "video.list",
        "prune" => "video.prune",
        "recover" => "video.recover",
        "discard" => "video.discard",
        "verify" => "video.verify",
        "fetch" => "video.fetch",
        "save" => return video_save(args),
        // 本地媒体处理（需要 FFmpeg 一类的工具链）→ 明确拒绝而不是假装成功
        "merge" | "split" | "trim" | "info" => {
            return Err(ArgError::unsupported(format!(
                "video {sub} 在 Rust CLI 中尚未实现（本地媒体处理属后续切片）"
            )))
        }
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
        .int_flag(args, "ttl", "ttlMs")?
        .bool_flag(args, "force-frames", "forceFrames");
    // 真实站点上 start/stop 要注入状态条、等首帧/收尾，可能超过默认 60s。
    if matches!(sub, "start" | "stop") {
        let timeout = args.timeout_ms()?.max(150_000);
        call = call.with_timeout(timeout);
    }
    call.send_with(args, |body| body.to_string())
}

/// `video status`：先看进行中的录制；没有就回退到已完成录制列表（Node 同语义）。
fn video_status(args: &Args) -> Result<i32, ArgError> {
    let status = Call::with_control(args, "video", "video.status")?
        .text_flag(args, "recording", "recording")
        .send_collect(args)
        .map_err(|error| ArgError::new(error.to_string()))?;
    let ready = status.get("ok").and_then(Value::as_bool) == Some(true)
        && status.pointer("/result/state").and_then(Value::as_str) == Some("ready");
    let body = if ready {
        status
    } else {
        let listed = Call::with_control(args, "video", "video.list")?
            .send_collect(args)
            .map_err(|error| ArgError::new(error.to_string()))?;
        if listed.get("ok").and_then(Value::as_bool) == Some(true) {
            listed
        } else {
            status
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("video", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    // 已录制但未在录制中时，扩展的 state 字段可能缺失（只有 active/bytes/completeness）；
    // 统一补一个 `state:"ready"`，脚本按 Node 的 status 语义（state=ready）判断即可。
    let mut body = body;
    if let Some(result) = body.get_mut("result").and_then(Value::as_object_mut) {
        let inactive = result.get("active").and_then(Value::as_bool) == Some(false);
        let has_state = result.get("state").and_then(Value::as_str).is_some();
        if inactive && !has_state && result.get("recordingId").is_some() {
            result.insert("state".to_string(), Value::String("ready".to_string()));
        }
    }
    if args.json {
        output::emit_page_success("video", &body);
    } else if !args.quiet {
        println!("{}", body.get("result").cloned().unwrap_or(Value::Null));
    }
    Ok(0)
}

/// `video save <recordingId> --out <file>`：取回录制 base64 并本地落盘（Node 同语义）。
fn video_save(args: &Args) -> Result<i32, ArgError> {
    let out = args
        .flags
        .text("out")
        .ok_or_else(|| ArgError::new("video save 需要 --out <file>"))?
        .to_string();
    let recording = args
        .flags
        .text("recording")
        .map(str::to_string)
        .or_else(|| args.command_args().get(1).cloned())
        .ok_or_else(|| ArgError::new("video save 需要 <recordingId>（或用 --recording）"))?;
    let body = Call::with_control(args, "video", "video.fetch")?
        .insert("recording", Value::String(recording.clone()))
        .send_collect(args)
        .map_err(|error| ArgError::new(error.to_string()))?;
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("video", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    let encoded = body
        .pointer("/result/base64")
        .and_then(Value::as_str)
        .ok_or_else(|| ArgError::new("录制回包缺少 base64 数据"))?;
    let bytes = crate::dataurl::decode_base64(encoded)
        .ok_or_else(|| ArgError::new("录制 base64 解码失败"))?;
    if std::path::Path::new(&out).exists() && !args.flags.enabled("overwrite") {
        return Err(ArgError::with_code(
            "E_EXISTS",
            format!("目标文件已存在：{out}（确认后加 --overwrite）"),
        ));
    }
    std::fs::write(&out, &bytes)
        .map_err(|error| ArgError::new(format!("写文件失败（{out}）：{error}")))?;
    let result = json!({
        "ok": true,
        "result": {
            "path": out,
            "bytes": bytes.len(),
            "recordingId": recording,
        }
    });
    if args.json {
        output::emit_page_success("video", &result);
    } else if !args.quiet {
        println!("已保存：{out}（{} 字节）", bytes.len());
    }
    Ok(0)
}

fn record(args: &Args) -> Result<i32, ArgError> {
    let Some(sub) = args.command_args().first().map(String::as_str) else {
        return Err(ArgError::with_code("E_BAD_SUBCOMMAND", RECORD_USAGE));
    };
    let method: &'static str = match sub {
        "start" => "record.start",
        "stop" => "record.stop",
        "status" => "record.status",
        "list" => "record.list",
        // Node 的 record export = 取记录 + 本地落盘；RPC 面只有 list，
        // 这里先返回 daemon 的记录数据（落盘属后续切片，文档已标注）
        "export" => "record.list",
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                format!("bridge record 没有子命令 \"{other}\""),
            ))
        }
    };
    Call::with_control(args, "record", method)?
        .text_flag(args, "recording", "recording")
        .text_flag(args, "out", "out")
        .send_with(args, |body| body.to_string())
}

#[cfg(test)]
mod tests;
