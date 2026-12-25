//! `click` 子命令：对齐 Node `cli/commands/page.mjs` 的 `case 'click'` 核心子集。
//!
//! RPC 方法名 `click`；参数与 Node 逐字段一致：
//! session/tabId/context/observation、目标（ref/selector/text/stableRef）、
//! `trusted:true`（Node `defaultInputMode` 的默认值）、modifiers、force、button、
//! clickCount、expectRevision。`--click-count N` 与 Node 一样**连续发 N 次** RPC，
//! 成功后把 `clickCount`/`clicks`（以及显式 button）回填到 result。
//! 人类可读输出与 Node 一致：成功只打印 `ok`。
//!
//! 明确不实现（解析阶段接受、执行前用 `E_UNSUPPORTED_CAPABILITY` 拒绝）：
//! `--capture` / `--image-x` / `--image-y`（click-point 视觉坐标）、`--follow`、
//! `--wait-navigation`、`--human`、`--synthetic`、`--trusted`、`--closed-shadow-text`。

use serde_json::{json, Map, Value};

use crate::args::{self, int_flag, reject_unsupported, ArgError, Args};
use crate::control;
use crate::output;
use crate::rpc;
use crate::target::{resolve_target, Target};

/// 子命令名（JSON 信封的 `command` 字段）。
pub const COMMAND: &str = "click";

/// `--closed-shadow-text` / `--capture` 系：Node 在目标解析前就分流（阶段 1 拒绝）。
const UNSUPPORTED_EARLY_FLAGS: &[&str] = &["capture", "image-x", "image-y"];
/// 输入模式/导航跟随类开关：Node 在参数拼装阶段消费（阶段 1 拒绝）。
const UNSUPPORTED_SWITCH_FLAGS: &[&str] = &["wait-navigation"];
/// `--expect-revision` 的错误文案（Node click 分支，与 read 文案不同）。
const REVISION_MESSAGE: &str = "--expect-revision 需要 ≥0 的整数（取自 observe 的 revision）";
/// 连续点击上限（Node `--click-count 最多 10`）。
const MAX_CLICK_COUNT: i64 = 10;

/// 解析后的 `click` 调用参数。
#[derive(Debug, Default)]
pub struct Options {
    /// 直接发给 daemon 的 RPC params。
    pub params: Map<String, Value>,
    /// 连续点击次数（Node 默认 1；>1 时 CLI 连续发 N 次 RPC）。
    pub click_count: u64,
    /// 显式 `--button`（回填到 result.button）。
    pub button: Option<String>,
    /// 实际 RPC 方法：普通点击 `click`；`--closed-shadow-text` → `shadow.click`。
    pub method: &'static str,
    /// `--follow`：点击后跟随新打开的标签页并重绑会话。
    pub follow: bool,
    /// `--follow` 的会话 id 与点击前标签页集合。
    pub follow_session: Option<String>,
    pub follow_before: Vec<u64>,
}

impl Options {
    /// 真实环境变量来源。
    pub fn parse(args: &Args) -> Result<Self, ArgError> {
        Self::parse_with(args, &|name| std::env::var(name).ok())
    }

    /// 可注入环境变量来源（单测不依赖真实环境）。
    pub fn parse_with(args: &Args, env: &dyn Fn(&str) -> Option<String>) -> Result<Self, ArgError> {
        let flags = &args.flags;
        // 0) `--closed-shadow-text`：Node 在目标解析前分流到 `shadow.click`
        //    （按文本在 closed shadow 内找元素点击，不需要 ref/selector）。
        if let Some(text) = flags.text("closed-shadow-text") {
            let mut params = Map::new();
            control::apply_with(flags, &mut params, env)?;
            params.insert("text".to_string(), json!(text));
            return Ok(Self {
                params,
                click_count: 1,
                button: None,
                method: "shadow.click",
                follow: false,
                follow_session: None,
                follow_before: Vec::new(),
            });
        }
        // 1) click-point 视觉坐标分支：阶段 1 明确拒绝。
        reject_unsupported(flags, UNSUPPORTED_EARLY_FLAGS)?;
        // 2) 目标解析（stable-ref 存在时不走 resolveTarget，与 Node 一致）。
        let target = match flags.text("stable-ref") {
            Some(value) => Target::StableRef(value.to_string()),
            None => resolve_target(flags, args.command_args(), 0, true)?
                .unwrap_or(Target::Selector(String::new())),
        };
        // 3) withControl（Node 第 760 行）。
        let mut params = Map::new();
        control::apply_with(flags, &mut params, env)?;
        reject_unsupported(flags, control::UNSUPPORTED_CONTROL_FLAGS)?;
        // 4) 目标 + 默认输入模式（Node defaultInputMode：默认 trusted=true）。
        target.insert_into(&mut params);
        reject_unsupported(flags, UNSUPPORTED_SWITCH_FLAGS)?;
        params.insert("trusted".to_string(), json!(true));
        // 显式 --trusted 才要求可信输入；默认 trusted 在 Firefox 标准模式下降级为合成事件。
        if flags.enabled("trusted") {
            params.insert("trustedExplicit".to_string(), json!(true));
        }
        if flags.enabled("human") {
            params.insert("human".to_string(), json!(true));
        }
        if flags.enabled("follow") {
            params.insert("follow".to_string(), json!(true));
        }
        // `--synthetic`：强制合成事件（关闭 trusted 输入），Node 同口径。
        if flags.enabled("synthetic") {
            params.insert("synthetic".to_string(), json!(true));
            params.insert("trusted".to_string(), json!(false));
        }
        if let Some(modifiers) = flags.text("modifiers") {
            params.insert("modifiers".to_string(), json!(modifiers));
        }
        if flags.enabled("force") {
            params.insert("force".to_string(), json!(true));
        }
        // 5) --button：小写后只接受 left|middle|right（错误文案带原始值）。
        let button = match flags.text("button") {
            None => None,
            Some(raw) => {
                let value = raw.to_ascii_lowercase();
                if !matches!(value.as_str(), "left" | "middle" | "right") {
                    return Err(ArgError::new(format!(
                        "--button 只支持 left|middle|right，收到 \"{raw}\""
                    )));
                }
                params.insert("button".to_string(), json!(value));
                Some(value)
            }
        };
        // 6) --click-count（1..=10）。
        let mut click_count = 1_u64;
        if let Some(count) = int_flag(flags, "click-count", 1)? {
            if count > MAX_CLICK_COUNT {
                return Err(ArgError::new("--click-count 最多 10（连续点击上限）"));
            }
            click_count = u64::try_from(count).unwrap_or(1);
            params.insert("clickCount".to_string(), json!(count));
        }
        // 7) --expect-revision。
        if let Some(revision) = args::expect_revision(flags, REVISION_MESSAGE)? {
            params.insert("expectRevision".to_string(), json!(revision));
        }
        Ok(Self {
            params,
            click_count,
            button,
            method: COMMAND,
            follow: false,
            follow_session: None,
            follow_before: Vec::new(),
        })
    }
}

/// 执行 `click`，返回进程退出码（参数错误通过 `Err` 交给 main 统一输出）。
pub fn run(args: &Args) -> Result<i32, ArgError> {
    // `click --capture <id> --image-x N --image-y N`：按标注截图的像素坐标点击（click-point）。
    if let Some(capture) = args.flags.text("capture") {
        let image_x = args
            .flags
            .text("image-x")
            .ok_or_else(|| ArgError::new("click --capture 需要同时给 --image-x 与 --image-y"))?;
        let image_y = args
            .flags
            .text("image-y")
            .ok_or_else(|| ArgError::new("click --capture 需要同时给 --image-x 与 --image-y"))?;
        let x: f64 = image_x
            .trim()
            .parse()
            .map_err(|_| ArgError::new("--image-x 需要数字"))?;
        let y: f64 = image_y
            .trim()
            .parse()
            .map_err(|_| ArgError::new("--image-y 需要数字"))?;
        let mut params = serde_json::Map::new();
        crate::commands::common::push_control(args, &mut params);
        params.insert("capture".to_string(), json!(capture));
        params.insert("imageX".to_string(), json!(x));
        params.insert("imageY".to_string(), json!(y));
        let timeout_ms = args.timeout_ms()?;
        let body = match rpc::call("click-point", &Value::Object(params), timeout_ms) {
            Ok(body) => body,
            Err(error) => return Ok(client_failure(args, &error)),
        };
        if !is_ok(&body) {
            if args.json {
                output::emit_daemon_failure(COMMAND, &body);
            } else {
                output::print_daemon_failure(&body);
            }
            let code = body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("E_INTERNAL");
            return Ok(output::exit_code_for_error(code));
        }
        if args.json {
            output::emit_page_success(COMMAND, &body);
        } else if !args.quiet {
            println!("ok");
        }
        return Ok(0);
    }
    let mut options = Options::parse(args)?;
    let timeout_ms = args.timeout_ms()?;
    if args.flags.enabled("follow") {
        let session = args
            .flags
            .text("session")
            .or_else(|| args.flags.text("session-id"))
            .ok_or_else(|| ArgError::new("--follow 需要 --session <id>"))?
            .to_string();
        let listed = rpc::call("tab.list", &json!({"session": session}), timeout_ms)
            .map_err(|error| ArgError::new(format!("读取标签页失败：{error}")))?;
        let before = listed
            .pointer("/result/tabs")
            .and_then(Value::as_array)
            .map(|tabs| {
                tabs.iter()
                    .filter_map(|tab| tab.get("tabId").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default();
        options.follow = true;
        options.follow_session = Some(session);
        options.follow_before = before;
    }
    Ok(execute(&options, timeout_ms, args))
}

/// `click --follow`：轮询会话标签页，找到点击后新开的标签页并 `session.rebind`。
fn follow_opened_tab(
    session: &str,
    before: &[u64],
    timeout_ms: u64,
) -> Result<Option<Value>, (String, String)> {
    for _ in 0..24 {
        let listed = rpc::call("tab.list", &json!({"session": session}), timeout_ms)
            .map_err(|error| ("E_FOLLOW_FAILED".to_string(), error.to_string()))?;
        let tabs = listed
            .pointer("/result/tabs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let fresh: Vec<&Value> = tabs
            .iter()
            .filter(|tab| {
                tab.get("tabId")
                    .and_then(Value::as_u64)
                    .map(|id| !before.contains(&id))
                    .unwrap_or(false)
            })
            .collect();
        if let Some(tab) = fresh.last() {
            let tab_id = tab.get("tabId").and_then(Value::as_u64).unwrap_or(0);
            let rebind = rpc::call(
                "session.rebind",
                &json!({"session": session, "tab": tab_id, "releaseOld": false, "follow": true}),
                timeout_ms.max(20_000),
            )
            .map_err(|error| ("E_FOLLOW_FAILED".to_string(), error.to_string()))?;
            if rebind.get("ok").and_then(Value::as_bool) != Some(true) {
                let detail = serde_json::to_string(rebind.get("error").unwrap_or(&Value::Null))
                    .unwrap_or_default();
                return Err((
                    "E_FOLLOW_FAILED".to_string(),
                    format!("新标签页已打开，但 session rebind 失败：{detail}"),
                ));
            }
            let url = tab
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if url.to_lowercase().contains("/login/errorpage.html") {
                return Err((
                    "E_APP_SSO_FAILED".to_string(),
                    "应用启动被 IAM 拒绝（SSO20004 App子帐号不可用）；请使用 --trusted 点击或检查应用授权"
                        .to_string(),
                ));
            }
            return Ok(Some(json!({
                "tabId": tab_id,
                "url": url,
                "title": tab.get("title").and_then(Value::as_str).unwrap_or(""),
            })));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(None)
}

fn execute(options: &Options, timeout_ms: u64, args: &Args) -> i32 {
    let params = Value::Object(options.params.clone());
    let mut body = Value::Null;
    if options.click_count > 1 {
        // 连续真实点击：与 Node 一样逐次 RPC，任何一次失败立刻停。
        for _ in 0..options.click_count {
            match rpc::call(options.method, &params, timeout_ms) {
                Ok(reply) => {
                    body = reply;
                    if !is_ok(&body) {
                        break;
                    }
                }
                Err(error) => return client_failure(args, &error),
            }
        }
        if is_ok(&body) {
            let mut fields = vec![
                ("clickCount", json!(options.click_count)),
                ("clicks", json!(options.click_count)),
            ];
            if let Some(button) = &options.button {
                fields.push(("button", json!(button)));
            }
            set_result_fields(&mut body, &fields);
        }
    } else {
        match rpc::call(options.method, &params, timeout_ms) {
            Ok(reply) => body = reply,
            Err(error) => return client_failure(args, &error),
        }
        let has_result = body
            .get("result")
            .map(|result| !result.is_null())
            .unwrap_or(false);
        if is_ok(&body) && has_result {
            if let Some(button) = &options.button {
                set_result_fields(&mut body, &[("button", json!(button))]);
            }
        }
    }

    if !is_ok(&body) {
        if args.json {
            output::emit_daemon_failure(COMMAND, &body);
        } else {
            output::print_daemon_failure(&body);
        }
        let code = body
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("E_INTERNAL");
        return output::exit_code_for_error(code);
    }
    if options.follow {
        if let Some(session) = options.follow_session.as_deref() {
            match follow_opened_tab(session, &options.follow_before, timeout_ms) {
                Ok(Some(followed)) => {
                    if let Some(result) = body.get_mut("result") {
                        if !result.is_object() {
                            *result = json!({});
                        }
                        if let Some(object) = result.as_object_mut() {
                            object.insert("followed".to_string(), followed.clone());
                        }
                    }
                    if !args.json && !args.quiet {
                        println!(
                            "已跟随新标签页：{}",
                            followed.get("url").and_then(Value::as_str).unwrap_or("")
                        );
                    }
                }
                Ok(None) => {}
                Err((code, message)) => {
                    if args.json {
                        output::emit_daemon_failure(
                            COMMAND,
                            &json!({"ok": false, "error": {"code": code, "message": message}}),
                        );
                    } else {
                        eprintln!("跟随失败：{message}");
                    }
                    return 1;
                }
            }
        }
    }
    if args.json {
        output::emit_page_success(COMMAND, &body);
        return 0;
    }
    if !args.quiet {
        println!("ok");
    }
    0
}

fn is_ok(body: &Value) -> bool {
    body.get("ok").and_then(Value::as_bool) == Some(true)
}

fn client_failure(args: &Args, error: &bb_client::ClientError) -> i32 {
    if args.json {
        output::emit_client_failure(COMMAND, error);
    } else {
        output::print_text_error(error.code(), &error.to_string());
    }
    1
}

/// 把字段回填到 `result`（result 缺失或不是对象时先建成对象，与 Node 的 `body.result ||= {}` 等价）。
fn set_result_fields(body: &mut Value, fields: &[(&str, Value)]) {
    let Value::Object(map) = body else {
        return;
    };
    let result = map.entry("result").or_insert_with(|| json!({}));
    if !result.is_object() {
        *result = json!({});
    }
    if let Some(object) = result.as_object_mut() {
        for (key, value) in fields {
            object.insert((*key).to_string(), value.clone());
        }
    }
}

#[cfg(test)]
#[path = "click_tests.rs"]
mod tests;
