//! `input` 命令组：fill / press / select / hover / focus / scroll-to / wheel / drag / blur / scroll-to。
//!
//! 对应 Node：
//! - `cli/commands/page.mjs` 的 `case 'fill' | 'press' | 'select' | 'hover' | 'focus' | 'scroll-to'`
//! - `cli/commands/read-drag.mjs` 的 `cmdDrag` / `cmdWheel` / `cmdBlur`
//!
//! 刻意未做（在报告里标注）：`fill --secret`（密钥解析）、`healAction` 自愈重试、
//! `defaultInputMode` 的 human/synthetic/trusted 组合、`drag --modifiers` 的修饰键数组化。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::{self, Call};

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "fill" => fill(args),
        "press" => press(args),
        "select" => select(args),
        "hover" => simple_target(args, "hover"),
        "focus" => simple_target(args, "focus"),
        "scroll-to" => simple_target(args, "scroll-to"),
        "blur" => blur(args),
        "wheel" => wheel(args),
        "drag" => drag(args),
        _ => return None,
    })
}

const TARGET_MESSAGE: &str = "缺少参数 <ref|selector>";

/// `fill <目标> --value <text>` —— Node 还支持 `--secret <NAME>`（本切片未做）。
fn fill(args: &Args) -> Result<i32, ArgError> {
    let value = args
        .flags
        .text("value")
        .ok_or_else(|| ArgError::new("fill 需要 --value <text> 或 --secret <NAME>"))?;
    let call = Call::with_control(args, "fill", "fill")?
        .target_required(args, 0, TARGET_MESSAGE)?
        .insert("value", Value::String(value.to_string()))
        .bool_flag(args, "no-clear", "noClear")
        .bool_flag(args, "trusted", "trusted")
        .bool_flag(args, "force", "force");
    call.send_with(args, |_| "ok".to_string())
}

/// `press <key> [目标] [--hold-ms d]`
fn press(args: &Args) -> Result<i32, ArgError> {
    let key = common::require_positional(args, 0, "缺少参数 <key>")?;
    let mut call = Call::with_control(args, "press", "press")?
        .insert("key", Value::String(key))
        .bool_flag(args, "force", "force")
        .bool_flag(args, "trusted", "trusted")
        .target_optional(args, 1)?;
    if let Some(text) = args.flags.text("hold-ms") {
        let hold = crate::args::parse_duration_ms(text)?.unwrap_or(0);
        // Node：holdMs = min(hold, max(0, timeout - 500))
        let budget = args.timeout_ms()?.saturating_sub(500);
        call = call.insert("holdMs", Value::from(hold.min(budget)));
    }
    call.send_with(args, |_| "ok".to_string())
}

/// `select <目标> --value <value>`
fn select(args: &Args) -> Result<i32, ArgError> {
    let value = args
        .flags
        .text("value")
        .ok_or_else(|| ArgError::new("select 需要 --value <value>"))?;
    Call::with_control(args, "select", "select")?
        .target_required(args, 0, TARGET_MESSAGE)?
        .insert("value", Value::String(value.to_string()))
        .send_with(args, |_| "ok".to_string())
}

/// hover / focus / scroll-to：方法名即命令名，目标是必填。
fn simple_target(args: &Args, command: &'static str) -> Result<i32, ArgError> {
    Call::with_control(args, command, command)?
        .target_required(args, 0, TARGET_MESSAGE)?
        .bool_flag(args, "trusted", "trusted")
        .send_with(args, |_| "ok".to_string())
}

/// `blur [目标]`
fn blur(args: &Args) -> Result<i32, ArgError> {
    Call::with_control(args, "blur", "blur")?
        .target_optional(args, 0)?
        .send_with(args, |_| "ok".to_string())
}

/// `wheel --delta-y N [--delta-x M] [目标]`
fn wheel(args: &Args) -> Result<i32, ArgError> {
    if args.flags.text("delta-y").is_none() && args.flags.text("delta-x").is_none() {
        return Err(ArgError::new("wheel 需要 --delta-y 或 --delta-x"));
    }
    let call = Call::with_control(args, "wheel", "wheel")?
        .int_flag(args, "delta-y", "deltaY")?
        .int_flag(args, "delta-x", "deltaX")?
        .bool_flag(args, "trusted", "trusted")
        .target_optional(args, 0)?;
    call.send_with(args, |body| {
        let scroll_y = body
            .get("result")
            .and_then(|result| result.get("scrollY"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        format!("scrollY={scroll_y}")
    })
}

/// `drag [源目标] [--to <目标>] [--delta-x/--delta-y ...]`（Node 还支持图像偏移与修饰键）
fn drag(args: &Args) -> Result<i32, ArgError> {
    // Node：没给 <from> 且不是视觉坐标拖拽时，报参数错误（不是让 daemon 报错）
    if args.command_args().is_empty() && args.flags.text("capture").is_none() {
        return Err(ArgError::new(
            "drag 需要 <from>，或改用 --capture 配 --image-x/--image-y（视觉坐标拖拽）",
        ));
    }
    let mut call = Call::with_control(args, "drag", "drag")?;
    if let Some(from) = args.command_args().first() {
        call = call.insert(
            "from",
            if from.starts_with('@') {
                json!({"ref": from})
            } else {
                json!({"selector": from})
            },
        );
    }
    if let Some(origin) = args.flags.text("to") {
        call = call.insert(
            "to",
            if origin.starts_with('@') {
                json!({"ref": origin})
            } else {
                json!({"selector": origin})
            },
        );
    }
    if let Some(button) = args.flags.text("button") {
        let lowered = button.to_ascii_lowercase();
        if !["left", "middle", "right"].contains(&lowered.as_str()) {
            return Err(ArgError::new(format!(
                "--button 只支持 left|middle|right，收到 \"{button}\""
            )));
        }
        call = call.insert("button", Value::String(lowered));
    }
    if let Some(modifiers) = args.flags.text("modifiers") {
        let mut bits = 0_u64;
        for raw in modifiers
            .split(['+', ',', ' '])
            .filter(|item| !item.is_empty())
        {
            let bit = match raw.to_ascii_lowercase().as_str() {
                "alt" => 1,
                "ctrl" | "control" => 2,
                "meta" | "cmd" | "command" => 4,
                "shift" => 8,
                other => {
                    return Err(ArgError::new(format!(
                        "未知修饰键：{other}（可用 alt/ctrl/meta/shift）"
                    )));
                }
            };
            bits |= bit;
        }
        call = call.insert("modifiers", Value::from(bits));
    }
    if args.flags.enabled("html5") {
        call = call.insert("trusted", Value::Bool(true));
    }
    call = call
        .bool_flag(args, "html5", "html5")
        .bool_flag(args, "trusted", "trusted")
        .bool_flag(args, "force", "force")
        .duration_flag(args, "hold", "holdMs", 0)?
        .duration_flag(args, "duration", "durationMs", 0)?
        .int_flag(args, "steps", "steps")?
        .int_flag(args, "dx", "dx")?
        .int_flag(args, "dy", "dy")?
        .int_flag(args, "delta-x", "deltaX")?
        .int_flag(args, "delta-y", "deltaY")?;
    for (flag, key) in [
        ("from-offset-x", "fromOffsetX"),
        ("from-offset-y", "fromOffsetY"),
        ("to-offset-x", "toOffsetX"),
        ("to-offset-y", "toOffsetY"),
    ] {
        call = call.int_flag(args, flag, key)?;
    }
    call.send_with(args, |_| "ok".to_string())
}

#[cfg(test)]
mod tests;
