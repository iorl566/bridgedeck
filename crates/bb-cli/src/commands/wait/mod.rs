//! `wait` 命令组：wait-ms / wait-for-navigation / wait-for-element。
//!
//! 对应 Node `cli/commands/page.mjs`：
//! - `wait-ms <ms>`：RPC `wait-ms`，客户端超时 `max(timeout, ms+5000)`。
//! - `wait-for-navigation`：RPC `wait-for-navigation`，`--wait-until` 归一化为 `waitUntil`。
//! - `wait-for-element`：RPC `wait-for-element`，目标 + `--state visible|hidden|attached|detached`。
//!
//! 冻结清单里带 ` default` 的写法（`wait-for-element default`）等价于不带子命令：
//! 第一个位置参数是 `default` 时忽略它。`--dry-run` 计划输出（Node `buildWait*Plan`）本切片未做。

use serde_json::Value;

use crate::args::{ArgError, Args};
use crate::commands::common::Call;

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    Some(match args.command()? {
        "wait-ms" => wait_ms(args),
        "wait-for-navigation" => wait_for_navigation(args),
        "wait-for-element" => wait_for_element(args),
        _ => return None,
    })
}

/// 命令的参数起点：跳过 `default` 这个占位子命令。
fn positionals(args: &Args) -> &[String] {
    let rest = args.command_args();
    match rest.first().map(String::as_str) {
        Some("default") => &rest[1..],
        _ => rest,
    }
}

fn wait_ms(args: &Args) -> Result<i32, ArgError> {
    let raw = positionals(args)
        .first()
        .ok_or_else(|| ArgError::new("缺少参数 <ms>"))?;
    if !raw.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(ArgError::new(format!("<ms> 需要整数，收到 \"{raw}\"")));
    }
    let ms: u64 = raw
        .parse()
        .map_err(|_| ArgError::new(format!("<ms> 需要整数，收到 \"{raw}\"")))?;
    let timeout = args.timeout_ms()?.max(ms.saturating_add(5_000));
    Call::with_control(args, "wait-ms", "wait-ms")?
        .insert("ms", Value::from(ms))
        .set_timeout(timeout)
        .send_with(args, |_| "ok".to_string())
}

fn wait_for_navigation(args: &Args) -> Result<i32, ArgError> {
    let call = Call::with_control(args, "wait-for-navigation", "wait-for-navigation")?
        .text_flag(args, "wait-until", "waitUntil")
        .duration_flag(args, "wait-timeout", "timeoutMs", 30_000)?;
    call.send_with(args, |body| {
        let result = body.get("result");
        let url = result
            .and_then(|value| value.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let phase = result
            .and_then(|value| value.get("phase"))
            .and_then(Value::as_str)
            .unwrap_or("load");
        format!("已等待导航：{url}（{phase}）")
    })
}

fn wait_for_element(args: &Args) -> Result<i32, ArgError> {
    let state = args.flags.text("state").unwrap_or("visible");
    let call = Call::with_control(args, "wait-for-element", "wait-for-element")?
        .target_optional(args, 0)?
        .insert("state", Value::String(state.to_string()))
        .duration_flag(args, "wait-timeout", "timeoutMs", 30_000)?
        .bool_flag(args, "until-visible", "untilVisible");
    call.send_with(args, |body| {
        let result = body.get("result");
        let satisfied = result
            .and_then(|value| value.get("satisfied"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let elapsed = result
            .and_then(|value| value.get("elapsedMs"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        format!(
            "{}：{}（{}ms）",
            if satisfied { "已满足" } else { "未满足" },
            state,
            elapsed
        )
    })
}

#[cfg(test)]
mod tests;
