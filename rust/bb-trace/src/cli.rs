//! `--json` envelope and error-text composition for the trace/record CLI
//! commands. Pure string builders: the CLI decides when to print.

use crate::js::{js_string, to_compact, JsValue};

/// CLI JSON contract version.
pub const SCHEMA_ID: &str = "bb.cli/1";

/// Recovery advice `(retry, hint)` for daemon/local error codes, mirroring the
/// CLI's shared recovery table. Unregistered codes get `retry="no"` and no
/// hint.
pub fn recovery_for(code: &str) -> (&'static str, &'static str) {
    match code {
        "E_PROTOCOL_AUDIT" => (
            "no",
            "协议审计自检失败：按 proof obligations / 兼容矩阵 / 迁移计划报告修复不变量后再试",
        ),
        "E_BAD_ARG" => ("no", "检查参数组合"),
        "E_NOT_FOUND" => ("after-action", "重新 observe 确认目标是否还在"),
        "E_NOT_ACTIONABLE" => ("after-action", "目标不可操作：先等它可见/启用，或换目标"),
        "E_STALE_REF" => ("after-action", "ref 已失效：重新 observe"),
        "E_OBSERVATION_STALE" => ("after-action", "观测过期：重新 observe"),
        "E_OBSERVATION_CHANGED" => ("after-action", "页面已变化：重新 observe 后重试"),
        "E_CONTEXT_STALE" => (
            "after-action",
            "上下文已失效：重新 cooperate sync 取新 context",
        ),
        "E_TARGET_DETACHED" => (
            "after-action",
            "目标节点已被移除：重新 observe/cooperate sync 后用新 ref",
        ),
        "E_COOPERATION_STALE" => (
            "after-action",
            "协作 authority 无法对齐：刷新页面或重开会话后重新 cooperate sync",
        ),
        "E_CONTROL_CONTEXT_INVALID" => (
            "after-action",
            "重新 cooperate sync 取新的 context_id（上下文换代后旧 id 失效）",
        ),
        "E_UNSUPPORTED_FEATURE" => (
            "no",
            "升级扩展到支持的协议版本/feature，或去掉该 feature 参数降级执行",
        ),
        "E_TOKEN_EXPIRED" => (
            "after-action",
            "passthrough 租约已过期：重新申请一次 passthrough 再试",
        ),
        "E_TOKEN_USED" => ("after-action", "租约只能消费一次：重新申请 passthrough"),
        "E_TOKEN_UNKNOWN" => ("after-action", "租约不存在或已被清理：重新申请 passthrough"),
        "E_TOKEN_GRANTEE" => ("no", "租约绑定到其它 tab：用签发它的 tab 消费"),
        "E_CAPTURE_LIMIT" => (
            "after-action",
            "抑制引用过多：检查是否有未释放的 withOverlaysHidden",
        ),
        "E_CAPTURE_STALE" => ("after-action", "capture 已失效：重新截图"),
        "E_OCCLUDED" => ("after-action", "先关浮层/弹窗，或用 --force"),
        "E_OBSCURED" => ("after-action", "落点被遮挡：重新截图取坐标"),
        "E_TARGET_MISMATCH" => ("after-action", "坐标落在别的元素上：重新 observe/截图"),
        "E_NO_SESSION" => (
            "after-action",
            "先 bridge session start（或 bridge open <url>）",
        ),
        "E_NO_TAB" => ("after-action", "tab 已被关闭：重新开一个会话/标签页"),
        "E_SESSION_PAUSED" => ("after-action", "人工接管中：session resume 后重试"),
        "E_LEDGER_PENDING" => (
            "after-action",
            "先 ledger resolve <id> --outcome done|abandoned",
        ),
        "E_SESSION_BUSY" => ("transient", "同一会话有进行中的操作，稍等再用"),
        "E_INPUT_BUSY" => ("transient", "输入通道忙，稍后重试"),
        "E_TIMEOUT" => ("after-action", "加 --timeout，或先确认页面是否卡住"),
        "E_RECIPE_LOCKED" => (
            "transient",
            "另一个 recipe 回放正在进行：等它结束（或删掉 <name>.lock）后重试",
        ),
        "E_EXPECT_FAILED" => ("no", "断言不符：核对页面实际内容再决定"),
        "E_NAV_FAIL" => ("transient", "导航失败，确认 URL 可达后重试"),
        "E_DISCONNECTED" => ("transient", "连接断开，稍后重试"),
        "E_EXTENSION_GONE" => ("after-action", "扩展断开：确认浏览器里的扩展已加载"),
        "E_NO_DAEMON" => ("after-action", "daemon 未运行：先启动 daemon"),
        "E_DAEMON" => ("after-action", "daemon 不可用：先启动 daemon"),
        "E_PAIR_REQUIRED" => ("after-action", "先完成本机配对（bridge pair）"),
        "E_PAIR_REJECTED" => ("no", "token 绑定的是另一个浏览器：在目标浏览器重新配对"),
        "E_FORBIDDEN" => ("no", "被策略禁止，换做法或征求用户同意"),
        "E_READ_ONLY" => (
            "no",
            "只读会话不能点击/输入；需要变更时新建 control scope 会话",
        ),
        "E_UNSUPPORTED_CAPABILITY" => ("no", "当前版本不支持，换能力"),
        "E_UNSUPPORTED_REMOTE" => ("no", "远程连接不支持，改用本机"),
        "E_RATE_LIMITED" => ("transient", "被限流，退避后重试"),
        "E_QUEUE_FULL" => ("transient", "队列满，稍后重试"),
        "E_BORROW_DENIED" => ("no", "用户拒绝借用，别绕过"),
        "E_BORROW_CONFLICT" => (
            "after-action",
            "该标签页已被锁定：等当前借用结束或会话停止后再试",
        ),
        "E_CONTROL_NOT_HELD" => (
            "after-action",
            "共享 tab 的写控制权不在本会话：等租约到期，或让持有者 session handoff 给你",
        ),
        "E_CONTROL_BUSY" => (
            "after-action",
            "控制权被他人持有：等租约到期（session control 看剩余时间）或请持有者 handoff",
        ),
        "E_CONTROL_STALE" => (
            "after-action",
            "控制权已换代：重新 session control 读 epoch 后再操作",
        ),
        "E_HELP_DISABLED" => ("no", "人工协助不可用，自行处理或询问用户"),
        "E_TOO_LARGE" => ("no", "结果过大，缩小范围（--max-rows / --max-tokens）"),
        "E_RESULT_TOO_LARGE" => ("no", "结果过大，缩小范围"),
        _ => ("no", ""),
    }
}

/// Fields of an argument failure (mirrors the CLI's `ArgError`).
#[derive(Clone, Debug, Default)]
pub struct FailureInfo<'a> {
    /// Error code.
    pub code: &'a str,
    /// Message.
    pub message: &'a str,
    /// Explicit hint, if the thrower set one.
    pub hint: Option<&'a str>,
    /// Explicit usage, if the thrower set one.
    pub usage: Option<&'a str>,
}

impl<'a> FailureInfo<'a> {
    /// A code + message pair.
    pub fn new(code: &'a str, message: &'a str) -> Self {
        Self {
            code,
            message,
            hint: None,
            usage: None,
        }
    }

    /// Add a hint.
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    /// Add a usage line.
    pub fn usage(mut self, usage: &'a str) -> Self {
        self.usage = Some(usage);
        self
    }
}

/// Owned variant of [`FailureInfo`] for callers that build the message/hint
/// dynamically (contract and range checks).
#[derive(Clone, Debug)]
pub struct OwnedFailure {
    /// Error code.
    pub code: &'static str,
    /// Message.
    pub message: String,
    /// Hint.
    pub hint: Option<String>,
    /// Usage.
    pub usage: Option<String>,
}

impl OwnedFailure {
    /// A code + message pair.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            usage: None,
        }
    }

    /// Add a hint.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Add a usage line.
    pub fn usage(mut self, usage: impl Into<String>) -> Self {
        self.usage = Some(usage.into());
        self
    }

    /// Borrow as a [`FailureInfo`].
    pub fn info(&self) -> FailureInfo<'_> {
        FailureInfo {
            code: self.code,
            message: &self.message,
            hint: self.hint.as_deref(),
            usage: self.usage.as_deref(),
        }
    }
}

fn object_text(pairs: &[(String, String)]) -> String {
    let body = pairs
        .iter()
        .map(|(key, value)| format!("{}:{value}", crate::js::quote_string(key)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{body}}}")
}

/// Argument error envelope (`--json`): `{ok,error,schema[,command][,subcommand]}`.
pub fn arg_failure_envelope(
    command: Option<&str>,
    subcommand: Option<&str>,
    info: &FailureInfo<'_>,
    context_usage: Option<&str>,
) -> String {
    let (retry, advice_hint) = recovery_for(info.code);
    let hint = info
        .hint
        .filter(|text| !text.is_empty())
        .or_else(|| (!advice_hint.is_empty()).then_some(advice_hint));
    let usage = info
        .usage
        .filter(|text| !text.is_empty())
        .or_else(|| context_usage.filter(|text| !text.is_empty()));
    let mut fields: Vec<(String, String)> = vec![
        ("code".to_string(), crate::js::quote_string(info.code)),
        ("message".to_string(), crate::js::quote_string(info.message)),
    ];
    if let Some(hint) = hint {
        fields.push(("hint".to_string(), crate::js::quote_string(hint)));
    }
    if let Some(usage) = usage {
        fields.push(("usage".to_string(), crate::js::quote_string(usage)));
    }
    fields.push(("retry".to_string(), crate::js::quote_string(retry)));
    let mut pairs: Vec<(String, String)> = vec![
        ("ok".to_string(), "false".to_string()),
        ("error".to_string(), object_text(&fields)),
        ("schema".to_string(), crate::js::quote_string(SCHEMA_ID)),
    ];
    if let Some(command) = command {
        pairs.push(("command".to_string(), crate::js::quote_string(command)));
    }
    if let Some(subcommand) = subcommand {
        pairs.push((
            "subcommand".to_string(),
            crate::js::quote_string(subcommand),
        ));
    }
    object_text(&pairs)
}

/// Argument error text (stderr), matching the four-part error layout.
pub fn arg_failure_text(info: &FailureInfo<'_>, context_usage: Option<&str>) -> String {
    let usage = info
        .usage
        .filter(|text| !text.is_empty())
        .or_else(|| context_usage.filter(|text| !text.is_empty()));
    let mut text = format!("参数错误：{}\n", info.message);
    if !info.code.is_empty() {
        text.push_str(&format!("  代码：{}\n", info.code));
    }
    if let Some(hint) = info.hint {
        text.push_str(&format!("  提示：{hint}\n"));
    }
    if let Some(usage) = usage {
        if !info.hint.unwrap_or("").contains(usage) {
            text.push_str(&format!("  用法：{usage}\n"));
        }
    }
    text.push_str("运行 bridge -h 查看用法\n");
    text
}

/// Bridge-level failure envelope (exit code 1): `code` + `bbCode` + hint /
/// retry / usage from recovery advice and the command context.
pub fn bridge_failure_envelope(
    command: &str,
    subcommand: &str,
    code: &str,
    message: &str,
    context_usage: &str,
) -> String {
    bridge_failure_envelope_opt(command, Some(subcommand), code, message, context_usage)
}

/// Bridge-level failure envelope with an optional subcommand.
pub fn bridge_failure_envelope_opt(
    command: &str,
    subcommand: Option<&str>,
    code: &str,
    message: &str,
    context_usage: &str,
) -> String {
    let (retry, hint) = recovery_for(code);
    let mut fields: Vec<(String, String)> = vec![
        ("code".to_string(), crate::js::quote_string(code)),
        ("bbCode".to_string(), crate::js::quote_string(code)),
        ("message".to_string(), crate::js::quote_string(message)),
    ];
    if !hint.is_empty() {
        fields.push(("hint".to_string(), crate::js::quote_string(hint)));
    }
    fields.push(("retry".to_string(), crate::js::quote_string(retry)));
    if !context_usage.is_empty() {
        fields.push(("usage".to_string(), crate::js::quote_string(context_usage)));
    }
    let mut pairs: Vec<(String, String)> = vec![
        ("ok".to_string(), "false".to_string()),
        ("error".to_string(), object_text(&fields)),
        ("schema".to_string(), crate::js::quote_string(SCHEMA_ID)),
        ("command".to_string(), crate::js::quote_string(command)),
    ];
    if let Some(subcommand) = subcommand {
        pairs.push((
            "subcommand".to_string(),
            crate::js::quote_string(subcommand),
        ));
    }
    object_text(&pairs)
}

/// Bridge-level failure text (stderr): `错误 CODE: message` plus the recovery
/// next step.
pub fn bridge_failure_text(code: &str, message: &str) -> String {
    let (retry, hint) = recovery_for(code);
    let mut text = format!("错误 {code}: {message}\n");
    if !hint.is_empty() {
        text.push_str(&format!("  下一步（{retry}）：{hint}\n"));
    }
    text
}

/// Success envelope with a constructed result: `{ok,result,schema,command,subcommand}`.
pub fn success_envelope(command: &str, subcommand: Option<&str>, result: &JsValue) -> String {
    let mut pairs: Vec<(String, String)> = vec![
        ("ok".to_string(), "true".to_string()),
        ("result".to_string(), to_compact(result)),
        ("schema".to_string(), crate::js::quote_string(SCHEMA_ID)),
        ("command".to_string(), crate::js::quote_string(command)),
    ];
    if let Some(subcommand) = subcommand {
        pairs.push((
            "subcommand".to_string(),
            crate::js::quote_string(subcommand),
        ));
    }
    object_text(&pairs)
}

/// Success envelope for an RPC body (`ok`/`result` and any extra top-level
/// fields preserved, then schema/command/subcommand).
pub fn passthrough_envelope(command: &str, subcommand: Option<&str>, body: &JsValue) -> String {
    let has_ok = body.get("ok").is_some();
    if !has_ok {
        return to_compact(body);
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut others: Vec<(String, String)> = Vec::new();
    for (key, value) in body.as_object().unwrap_or(&[]) {
        if key == "ok" {
            pairs.push((key.clone(), to_compact(value)));
        } else if key == "result" {
            pairs.push((key.clone(), to_compact(value)));
        } else {
            others.push((key.clone(), to_compact(value)));
        }
    }
    pairs.extend(others);
    pairs.push(("schema".to_string(), crate::js::quote_string(SCHEMA_ID)));
    pairs.push(("command".to_string(), crate::js::quote_string(command)));
    if let Some(subcommand) = subcommand {
        pairs.push((
            "subcommand".to_string(),
            crate::js::quote_string(subcommand),
        ));
    }
    object_text(&pairs)
}

/// Daemon failure envelope: `{ok,error,<other body fields>,schema,command,subcommand}`
/// with `hint`/`retry` filled from the recovery table when the daemon did not
/// provide them.
pub fn daemon_failure_envelope(
    command: &str,
    subcommand: Option<&str>,
    body: &JsValue,
    context_usage: &str,
) -> String {
    let error = body
        .get("error")
        .cloned()
        .unwrap_or_else(|| JsValue::Object(Vec::new()));
    let code = error
        .get("code")
        .and_then(JsValue::as_str)
        .unwrap_or("E_INTERNAL")
        .to_string();
    let (retry, hint) = recovery_for(&code);
    let mut error_object = if error.is_object() {
        error.clone()
    } else {
        JsValue::object([
            ("code", JsValue::String("E_INTERNAL".to_string())),
            ("message", JsValue::String("unknown error".to_string())),
        ])
    };
    let has_hint = error_object
        .get("hint")
        .and_then(JsValue::as_str)
        .is_some_and(|text| !text.is_empty());
    if !has_hint && !hint.is_empty() {
        error_object.insert("hint", JsValue::String(hint.to_string()));
    }
    if error_object.get("retry").is_none() {
        error_object.insert("retry", JsValue::String(retry.to_string()));
    }
    let has_usage = error_object
        .get("usage")
        .and_then(JsValue::as_str)
        .is_some_and(|text| !text.is_empty());
    if !has_usage && !context_usage.is_empty() {
        error_object.insert("usage", JsValue::String(context_usage.to_string()));
    }
    let mut pairs: Vec<(String, String)> = vec![
        ("ok".to_string(), "false".to_string()),
        ("error".to_string(), to_compact(&error_object)),
    ];
    for (key, value) in body.as_object().unwrap_or(&[]) {
        if key == "ok" || key == "error" {
            continue;
        }
        pairs.push((key.clone(), to_compact(value)));
    }
    pairs.push(("schema".to_string(), crate::js::quote_string(SCHEMA_ID)));
    pairs.push(("command".to_string(), crate::js::quote_string(command)));
    if let Some(subcommand) = subcommand {
        pairs.push((
            "subcommand".to_string(),
            crate::js::quote_string(subcommand),
        ));
    }
    object_text(&pairs)
}

/// Daemon failure text (stderr).
pub fn daemon_failure_text(body: &JsValue) -> String {
    let code = body
        .get("error")
        .and_then(|error| error.get("code"))
        .map(js_string)
        .unwrap_or_else(|| "E_INTERNAL".to_string());
    let message = body
        .get("error")
        .and_then(|error| error.get("message"))
        .map(js_string)
        .unwrap_or_else(|| "unknown error".to_string());
    bridge_failure_text(&code, &message)
}

/// `--dry-run` envelope (trace/record preflight):
/// `{ok,dryRun,result,schema,command[,subcommand]}`.
pub fn dry_run_envelope(command: &str, subcommand: Option<&str>, result: &JsValue) -> String {
    let mut pairs: Vec<(String, String)> = vec![
        ("ok".to_string(), "true".to_string()),
        ("dryRun".to_string(), "true".to_string()),
        ("result".to_string(), to_compact(result)),
        ("schema".to_string(), crate::js::quote_string(SCHEMA_ID)),
        ("command".to_string(), crate::js::quote_string(command)),
    ];
    if let Some(subcommand) = subcommand {
        pairs.push((
            "subcommand".to_string(),
            crate::js::quote_string(subcommand),
        ));
    }
    object_text(&pairs)
}

/// `replay --dry-run` envelope: `{ok,result,schema,command,dryRun}` (no
/// subcommand; the JavaScript command emits an already-decorated object).
pub fn replay_dry_run_envelope(result: &JsValue) -> String {
    object_text(&[
        ("ok".to_string(), "true".to_string()),
        ("result".to_string(), to_compact(result)),
        ("schema".to_string(), crate::js::quote_string(SCHEMA_ID)),
        ("command".to_string(), crate::js::quote_string("replay")),
        ("dryRun".to_string(), "true".to_string()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_envelope_matches_contract_shape() {
        let info = FailureInfo::new("E_ARG_MISSING", "trace view 需要 <trace.json>")
            .hint("例如 bridge trace view trace.json。")
            .usage("bridge trace view <trace.json>");
        let text = arg_failure_envelope(Some("trace"), None, &info, None);
        assert_eq!(
            text,
            r#"{"ok":false,"error":{"code":"E_ARG_MISSING","message":"trace view 需要 <trace.json>","hint":"例如 bridge trace view trace.json。","usage":"bridge trace view <trace.json>","retry":"no"},"schema":"bb.cli/1","command":"trace"}"#
        );
    }

    #[test]
    fn bridge_envelope_matches_record_not_found() {
        let text = bridge_failure_envelope(
            "record",
            "export",
            "E_NOT_FOUND",
            "找不到录制 nope",
            "bridge record export [<id>] [--out <dir>]",
        );
        assert_eq!(
            text,
            r#"{"ok":false,"error":{"code":"E_NOT_FOUND","bbCode":"E_NOT_FOUND","message":"找不到录制 nope","hint":"重新 observe 确认目标是否还在","retry":"after-action","usage":"bridge record export [<id>] [--out <dir>]"},"schema":"bb.cli/1","command":"record","subcommand":"export"}"#
        );
    }

    #[test]
    fn passthrough_keeps_result_and_adds_contract_fields() {
        let body = JsValue::from_json(&serde_json::json!({"ok": true, "result": {"tabId": 8}}));
        assert_eq!(
            passthrough_envelope("trace", Some("start"), &body),
            r#"{"ok":true,"result":{"tabId":8},"schema":"bb.cli/1","command":"trace","subcommand":"start"}"#
        );
    }
}
