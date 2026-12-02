//! `nav` 命令组：navigate / navigate-back / navigate-forward / back / forward / reload。
//!
//! 参考 Node `cli/commands/page.mjs`：
//! - `navigate` 默认在 `domcontentloaded` 返回：`navigate` 带 `timeoutMs=2000`，
//!    成功后**追加一次** `wait-for-navigation`（`waitUntil=domcontentloaded`，`timeoutMs=30000`，
//!    客户端超时 45000）；`--wait-until commit` 时只带 `timeoutMs=800`。
//! - `back`/`forward` 是别名，RPC 方法仍是 `navigate-back`/`navigate-forward`。
//! - 全部走 `withControl`（session/tabId/context/observation）。

use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::commands::common;
use crate::control;
use crate::output;
use crate::rpc;

const WAIT_UNTIL_ERROR: &str = "--wait-until 只接受 load|domcontentloaded|commit";

pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    match args.command()? {
        "navigate" => Some(navigate(args)),
        "navigate-back" | "back" => Some(history(args, "navigate-back")),
        "navigate-forward" | "forward" => Some(history(args, "navigate-forward")),
        "reload" => Some(history(args, "reload")),
        _ => None,
    }
}

/// `navigate <url> [--wait-until load|domcontentloaded|commit]`
fn navigate(args: &Args) -> Result<i32, ArgError> {
    let url = common::require_positional(args, 0, "缺少参数 <url>")?;
    let wait_until =
        normalize_wait_until(args.flags.text("wait-until").unwrap_or("domcontentloaded"))?;

    let mut params = Map::new();
    params.insert("url".to_string(), Value::String(url.clone()));
    match wait_until.as_str() {
        "commit" => {
            params.insert("timeoutMs".to_string(), json!(800));
        }
        "domcontentloaded" => {
            params.insert("timeoutMs".to_string(), json!(2000));
        }
        _ => {}
    }
    control::apply(&args.flags, &mut params)?;

    let timeout_ms = args.timeout_ms()?.max(15_000);
    if std::env::var_os("BB_CLI_TRACE").is_some() {
        eprintln!(
            "[trace] navigate timeout={timeout_ms} params={}",
            Value::Object(params.clone())
        );
    }
    let body = match rpc::call("navigate", &Value::Object(params.clone()), timeout_ms) {
        Ok(reply) => reply,
        Err(error) => return client_failure_inner(args, "navigate", &error),
    };

    if is_ok(&body) && wait_until == "domcontentloaded" {
        let mut wait_params = Map::new();
        wait_params.insert(
            "waitUntil".to_string(),
            Value::String("domcontentloaded".to_string()),
        );
        wait_params.insert("timeoutMs".to_string(), json!(30_000));
        let filled = control::apply(&args.flags, &mut wait_params);
        if filled.is_ok() {
            // 与 Node 一致：这次等待失败不影响 navigate 的成功结论（.catch(() => null)）
            let _ = rpc::call("wait-for-navigation", &Value::Object(wait_params), 45_000);
        }
    }

    finish(args, "navigate", &body, |body| {
        let result = body.get("result");
        let final_url = result
            .and_then(|value| value.get("url"))
            .and_then(Value::as_str)
            .unwrap_or(&url);
        let title = result
            .and_then(|value| value.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if title.is_empty() {
            format!("已导航：{final_url}")
        } else {
            format!("已导航：{final_url}（{title}）")
        }
    })
}

/// back / forward / reload：一次 RPC，文本只打 `ok`
fn history(args: &Args, method: &'static str) -> Result<i32, ArgError> {
    let command = args.command().unwrap_or(method);
    let mut params = Map::new();
    control::apply(&args.flags, &mut params)?;
    let timeout_ms = args.timeout_ms()?;
    let body = match rpc::call(method, &Value::Object(params), timeout_ms) {
        Ok(reply) => reply,
        Err(error) => return client_failure_inner(args, "navigate", &error),
    };
    finish(args, command, &body, |_| "ok".to_string())
}

fn normalize_wait_until(value: &str) -> Result<String, ArgError> {
    match value {
        "load" | "domcontentloaded" | "commit" => Ok(value.to_string()),
        _ => Err(ArgError::new(WAIT_UNTIL_ERROR)),
    }
}

fn is_ok(body: &Value) -> bool {
    body.get("ok").and_then(Value::as_bool) == Some(true)
}

/// 统一收尾：失败 → daemon 错误信封 + 退出码 1；成功 → JSON 信封或文本。
fn finish(
    args: &Args,
    command: &str,
    body: &Value,
    text: impl FnOnce(&Value) -> String,
) -> Result<i32, ArgError> {
    if !is_ok(body) {
        if args.json {
            output::emit_daemon_failure(command, body);
        } else {
            output::print_daemon_failure(body);
        }
        return Ok(1);
    }
    if args.json {
        output::emit_page_success(command, body);
        return Ok(0);
    }
    if !args.quiet {
        println!("{}", text(body));
    }
    Ok(0)
}

fn client_failure_inner(
    args: &Args,
    command: &str,
    error: &bb_client::ClientError,
) -> Result<i32, ArgError> {
    if args.json {
        output::emit_client_failure(command, error);
    } else {
        eprintln!("错误 E_DAEMON: {error}");
    }
    Ok(1)
}

#[cfg(test)]
mod tests;
