//! 会话 / tab 控制参数：Node `withControl` / `withSession` 的 阶段 1 子集。
//!
//! ## 对齐点（`cli/main.mjs`）
//! - `--session` 优先；其后是 `--session-id`（本 CLI 的兼容别名，Node 侧没有这个选项）；
//!    再往后才是环境变量 `BB_SESSION`，最后是 `BB_SESSION_SCOPE`（Node 在 main() 里
//!    会用 `DSH_SESSION_ID` 兜底 `BB_SESSION_SCOPE`，这里保持一致）；
//! - `--tab-id` 必须是纯数字（Node `/^\d+$/`），否则报
//!    「--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）」；
//!    注意 Node 在 main() 里会先尝试 `tab.alias` RPC，阶段 1 不做别名解析；
//! - `--context` / `--observation` 原样透传。
//!
//! 阶段 1 不实现的其它控制选项（`--session-scope` / `--expect` / `--depends-on` /
//! `--settle` / `--node-scope` / `--focus` / `--wait-timeout` / `--heal` /
//! `--accept-dialog`）由命令模块用 [`crate::args::reject_unsupported`] 明确拒绝。

use serde_json::{json, Map, Value};

use crate::args::{ArgError, FlagMap};

/// 已解析但 阶段 1 未实现的控制类选项（命令模块统一拒绝）。
pub const UNSUPPORTED_CONTROL_FLAGS: &[&str] = &[
    "session-scope",
    "focus",
    "wait-timeout",
    "heal",
    "accept-dialog",
];

/// 把会话/tab/上下文参数写进 RPC params（真实环境变量来源）。
pub fn apply(flags: &FlagMap, params: &mut Map<String, Value>) -> Result<(), ArgError> {
    apply_with(flags, params, &|name| std::env::var(name).ok())
}

/// [`apply`] 的可注入版本：`env` 返回 `None` 表示变量不存在（便于单测摆脱环境依赖）。
pub fn apply_with(
    flags: &FlagMap,
    params: &mut Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(), ArgError> {
    if flags.is_set("session") {
        params.insert(
            "session".to_string(),
            json!(flags.text("session").unwrap_or_default()),
        );
    } else if flags.is_set("session-id") {
        params.insert(
            "session".to_string(),
            json!(flags.text("session-id").unwrap_or_default()),
        );
    } else if let Some(session) = trimmed(env("BB_SESSION")) {
        params.insert("session".to_string(), json!(session));
    } else if let Some(scope) =
        trimmed(env("BB_SESSION_SCOPE")).or_else(|| trimmed(env("DSH_SESSION_ID")))
    {
        params.insert("sessionScope".to_string(), json!(scope));
    }

    if let Some(raw) = flags.text("tab-id") {
        let digits = !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit());
        if !digits {
            // 与当前 CLI 一致：`--tab-id` 支持 tab 别名，先经 daemon 解析成数字。
            if let Ok(body) = crate::rpc::call(
                "tab.alias",
                &json!({"action": "resolve", "alias": raw}),
                10_000,
            ) {
                let resolved = body
                    .pointer("/result/tabId")
                    .and_then(Value::as_u64)
                    .or_else(|| body.get("tabId").and_then(Value::as_u64));
                if body.get("ok").and_then(Value::as_bool) == Some(true) {
                    if let Some(tab_id) = resolved {
                        params.insert("tabId".to_string(), json!(tab_id));
                        return Ok(());
                    }
                }
            }
            return Err(ArgError::new(
                "--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）",
            ));
        }
        let tab_id: u64 = raw.parse().map_err(|_| {
            ArgError::new("--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）")
        })?;
        params.insert("tabId".to_string(), json!(tab_id));
    }

    if flags.is_set("context") {
        params.insert(
            "context".to_string(),
            json!(flags.text("context").unwrap_or_default()),
        );
    }
    if flags.is_set("observation") {
        params.insert(
            "observation".to_string(),
            json!(flags.text("observation").unwrap_or_default()),
        );
    }
    if let Some(raw) = flags.text("expect") {
        let expect: Value = serde_json::from_str(raw)
            .map_err(|error| ArgError::new(format!("--expect 不是合法 JSON：{error}")))?;
        if !expect.is_array() {
            return Err(ArgError::new("--expect 需要数组"));
        }
        params.insert("expect".to_string(), expect);
    }
    if let Some(raw) = flags.text("depends-on") {
        let depends: Value = serde_json::from_str(raw)
            .map_err(|error| ArgError::new(format!("--depends-on 不是合法 JSON：{error}")))?;
        if !depends.is_array() {
            return Err(ArgError::new("--depends-on 需要数组"));
        }
        params.insert("dependsOn".to_string(), depends);
    }
    if let Some(raw) = flags.text("settle") {
        let settle_ms = crate::args::parse_duration_ms(raw)?.unwrap_or(0);
        params.insert("settleMs".to_string(), json!(settle_ms));
    }
    if flags.enabled("node-scope") {
        params.insert("nodeScope".to_string(), json!(true));
    }
    Ok(())
}

/// Node `process.env.X && process.env.X.trim()` 语义。
fn trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::parse;

    fn parse_argv(items: &[&str]) -> crate::args::Args {
        parse(
            &items
                .iter()
                .map(|item| (*item).to_string())
                .collect::<Vec<_>>(),
        )
        .expect("测试参数应能解析")
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn writes_session_tab_context_and_observation() {
        let args = parse_argv(&[
            "read",
            "--session",
            "sess-1",
            "--tab-id",
            "42",
            "--context",
            "ctx-1",
            "--observation",
            "obs-1",
        ]);
        let mut params = Map::new();
        apply_with(&args.flags, &mut params, &no_env).expect("合法控制参数");
        assert_eq!(params["session"], "sess-1");
        assert_eq!(params["tabId"], 42);
        assert_eq!(params["context"], "ctx-1");
        assert_eq!(params["observation"], "obs-1");
    }

    #[test]
    fn session_id_is_an_alias_for_session() {
        let args = parse_argv(&["click", "@e1", "--session-id", "sess-2"]);
        let mut params = Map::new();
        apply_with(&args.flags, &mut params, &|_| None).expect("合法控制参数");
        assert_eq!(params["session"], "sess-2");
        assert!(params.get("sessionScope").is_none());
    }

    #[test]
    fn non_integer_tab_id_is_usage_error() {
        let args = parse_argv(&["read", "--tab-id", "login-tab"]);
        let mut params = Map::new();
        let error = apply_with(&args.flags, &mut params, &no_env).expect_err("别名应报错");
        assert_eq!(error.code, crate::args::E_ARG_USAGE);
        assert_eq!(
            error.message,
            "--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）"
        );
    }

    #[test]
    fn env_fallbacks_match_node_precedence() {
        let args = parse_argv(&["read"]);
        let mut params = Map::new();
        apply_with(&args.flags, &mut params, &|name| match name {
            "BB_SESSION" => Some(" env-session ".to_string()),
            _ => Some("dsh-id".to_string()),
        })
        .expect("合法控制参数");
        assert_eq!(params["session"], "env-session");

        let mut params = Map::new();
        apply_with(&args.flags, &mut params, &|name| match name {
            "BB_SESSION" => Some("   ".to_string()),
            "DSH_SESSION_ID" => Some("dsh-id".to_string()),
            _ => None,
        })
        .expect("合法控制参数");
        assert_eq!(params["sessionScope"], "dsh-id");
        assert!(params.get("session").is_none());
    }

    #[test]
    fn explicit_session_beats_environment() {
        let args = parse_argv(&["read", "--session", "explicit"]);
        let mut params = Map::new();
        apply_with(&args.flags, &mut params, &|_| Some("env".to_string())).expect("合法控制参数");
        assert_eq!(params["session"], "explicit");
    }
}
