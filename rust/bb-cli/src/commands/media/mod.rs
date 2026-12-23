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

use serde_json::Value;

use crate::args::{ArgError, Args};
use crate::commands::common::Call;

const VIDEO_USAGE: &str = "bridge video 需要子命令：start|stop|status|save|verify|durability|list|prune|discard|recover|info|merge|split|trim";
const RECORD_USAGE: &str = "bridge record 需要子命令：start|stop|status|await|list|export";
const RECORD_USAGE_HINT: &str = "用法：bridge record <子命令>；用 bridge help record 查看每个子命令的参数。";
const RECORD_SUBCOMMANDS_HINT: &str = "可用子命令：start|stop|status|await|list|export。用 bridge help record 查看用法。";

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
    Call::with_control(args, "screenshot", "screenshot")?
        .text_flag(args, "out", "out")
        .text_flag(args, "format", "format")
        .int_flag(args, "quality", "quality")?
        .bool_flag(args, "full-page", "fullPage")
        .bool_flag(args, "annotate", "annotate")
        .text_flag(args, "selector", "selector")
        .text_flag(args, "region", "region")
        .send_with(args, move |body| {
            let result = body.get("result");
            // 扩展返回 dataUrl；与 Node 一致，由 CLI 本地解码落盘。
            if let Some(data_url) = result
                .and_then(|result| result.get("dataUrl"))
                .and_then(Value::as_str)
            {
                return match crate::dataurl::write_data_url(&out, data_url) {
                    Ok(bytes) => format!("已保存：{out}（{bytes} 字节）"),
                    Err(error) => format!("截图已生成但写盘失败：{error}"),
                };
            }
            result
                .and_then(|result| result.get("path"))
                .and_then(Value::as_str)
                .map(|path| format!("已保存：{path}"))
                .unwrap_or_else(|| "ok".to_string())
        })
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
        return Err(
            ArgError::with_code("E_BAD_SUBCOMMAND", VIDEO_USAGE)
                .with_hint("用法：bridge video <子命令>；用 bridge help video 查看每个子命令的参数。"),
        );
    };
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
        // 本地媒体处理（需要 FFmpeg 一类的工具链）→ 明确拒绝而不是假装成功
        "save" | "merge" | "split" | "trim" | "info" => {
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
        return Err(
            ArgError::with_code("E_BAD_SUBCOMMAND", RECORD_USAGE).with_hint(RECORD_USAGE_HINT)
        );
    };
    if sub == "await" {
        return record_await(args);
    }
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

#[cfg(test)]
mod tests;
