//! 输出层：`--json` 契约信封与人类可读/错误输出的单一入口。
//!
//! ## 与 Node CLI 的对齐点
//! - `status --json` **成功**：Node `cli/bridge.mjs` 的快路径只输出 RPC 信封
//!    `{"ok":true,"result":{...}}`，**不带** `schema`/`command`；这里保持一致。
//! - `read` / `click` 等页面命令：Node 走 `cli/main.mjs` 的 `emitJson`，
//!    由 `decorateJson` 追加 `schema:"bb.cli/1"` + `command`（+ 分页标记 `page`）；
//!    这里按 Node 的**字段顺序**手工拼单行 JSON，避免 serde_json 默认 BTreeMap
//!    把键排序后与 Node 的字节形状不同。
//! - 失败（daemon 业务失败 / 客户端连接失败 / 参数错误）统一输出 `bb.cli/1` 信封，
//!    并按 Node `decorateFailure` 补 `error.hint` / `error.retry`。
//! - 人类可读模式：错误写 stderr，成功写 stdout；`--quiet` 静默 stdout。

use bb_client::Recovery;
use serde_json::{json, Map, Value};

use crate::args::ArgError;

/// CLI JSON 契约版本（Node `cli/lib/json-contract.mjs`）。
pub const JSON_SCHEMA_ID: &str = "bb.cli/1";
/// status 命令名。
pub const STATUS_COMMAND: &str = "status";

/// `status --json` 成功：只输出 RPC 信封的 `ok`/`result`（Node 快路径形状）。
pub fn emit_status_success(result: &Value) {
    println!("{}", json!({ "ok": true, "result": result }));
}

/// 页面命令 `--json` 成功：`{ok,result,schema,command[,page]}`（Node `decorateSuccess`）。
pub fn emit_page_success(command: &str, body: &Value) {
    println!("{}", success_envelope(command, body));
}

/// 带子命令的成功信封（无列表分页）：`{ok,result,...,schema,command,subcommand}`。
pub fn emit_subcommand_success(command: &str, subcommand: &str, body: &Value) {
    let page = derive_page(body.get("result"));
    println!(
        "{}",
        success_envelope_meta(command, Some(subcommand), body, page)
    );
}

/// 带子命令与列表分页的成功信封：`{ok,result,...,schema,command,subcommand,page}`。
pub fn emit_list_success(command: &str, subcommand: &str, body: &Value, limit: Option<u64>) {
    let result = body.get("result");
    let page = derive_list_page(command, subcommand, result, limit);
    println!(
        "{}",
        success_envelope_meta(command, Some(subcommand), body, page)
    );
}

/// daemon 业务失败（`/rpc` 返回 `ok:false`）：保留 `error`，补 hint/retry/schema/command。
pub fn emit_daemon_failure(command: &str, body: &Value) {
    println!("{}", daemon_failure_envelope(command, body));
}

/// 客户端侧失败（发现/传输）：Node `outputBridgeError` 的 `{code, bbCode, message}` 形状。
pub fn emit_client_failure(command: &str, error: &bb_client::ClientError) {
    println!("{}", client_failure_envelope(command, error));
}

/// 参数错误（退出码 2）：单行 `bb.cli/1` 失败信封。
///
/// `command=None` 表示解析阶段失败（Node 此时还没设置 jsonContext.command）。
pub fn emit_arg_failure(command: Option<&str>, error: &ArgError) {
    println!("{}", arg_failure_envelope(command, error));
}

/// 业务失败的退出码（与当前 CLI 一致的表格化规则；对话框待处理固定 6）。
pub fn exit_code_for_error(code: &str) -> i32 {
    if code == "E_DIALOG_PENDING" {
        6
    } else {
        1
    }
}

/// 人类可读错误：`错误 CODE: message` + 恢复提示（与 Node `outputFailure` 文本一致）。
pub fn print_text_error(code: &str, message: &str) {
    eprintln!("错误 {code}: {message}");
    let advice = recovery(code);
    if !advice.hint.is_empty() {
        eprintln!("  下一步（{}）：{}", advice.retry, advice.hint);
    }
}

/// 从 daemon 失败回包里取 `error.code/message` 并以人类可读形式打印。
pub fn print_daemon_failure(body: &Value) {
    let error = body.get("error");
    let code = error
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("E_INTERNAL");
    let message = error
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    print_text_error(code, message);
}

/// 人类可读参数错误（Node 的「参数错误 / 代码 / 提示 / 用法」四段式）。
pub fn print_arg_error(error: &ArgError) {
    eprintln!("参数错误：{}", error.message);
    eprintln!("  代码：{}", error.code);
    if let Some(hint) = &error.hint {
        eprintln!("  提示：{hint}");
    }
    if let Some(usage) = &error.usage {
        eprintln!("  用法：{usage}");
    }
    eprintln!("运行 bridge -h 查看用法");
}

// ---------------------------------------------------------------------------
// 恢复建议（hint / retry）
// ---------------------------------------------------------------------------

/// 与 Node `lib/error-codes.mjs` 的 `ERROR_RECOVERY` 对齐：先查本模块登记的
/// read/click 常见 daemon 错误码，未登记的回落到 `bb-client` 的本地表。
///
/// Node 的 `decorateFailure` 会对这些码补 `error.hint`；不补齐就会让 `--json`
/// 信封与 Node 不一致（daemon 业务错误码是原样透传的，不能只知道 4 个客户端码）。
fn recovery(code: &str) -> Recovery {
    if let Some(entry) = read_click_recovery(code) {
        return entry;
    }
    bb_client::recovery(code)
}

/// read/click 链路最常见的 daemon 错误码（逐条抄自 Node `ERROR_RECOVERY`）。
fn read_click_recovery(code: &str) -> Option<Recovery> {
    let (retry, hint) = match code {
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
        "E_NO_SESSION" => (
            "after-action",
            "先 bridge session start（或 bridge open <url>）",
        ),
        "E_NO_TAB" => ("after-action", "tab 已被关闭：重新开一个会话/标签页"),
        "E_SESSION_PAUSED" => ("after-action", "人工接管中：session resume 后重试"),
        "E_SESSION_BUSY" => ("transient", "同一会话有进行中的操作，稍等再用"),
        "E_INPUT_BUSY" => ("transient", "输入通道忙，稍后重试"),
        "E_TIMEOUT" => ("after-action", "加 --timeout，或先确认页面是否卡住"),
        "E_EXPECT_FAILED" => ("no", "断言不符：核对页面实际内容再决定"),
        "E_FORBIDDEN" => ("no", "被策略禁止，换做法或征求用户同意"),
        "E_READ_ONLY" => (
            "no",
            "只读会话不能点击/输入；需要变更时新建 control scope 会话",
        ),
        "E_UNSUPPORTED_FEATURE" => (
            "no",
            "升级扩展到支持的协议版本/feature，或去掉该 feature 参数降级执行",
        ),
        "E_OCCLUDED" => ("after-action", "先关浮层/弹窗，或用 --force"),
        "E_TARGET_MISMATCH" => ("after-action", "坐标落在别的元素上：重新 observe/截图"),
        "E_TOO_LARGE" => ("no", "结果过大，缩小范围（--max-rows / --max-tokens）"),
        _ => return None,
    };
    Some(Recovery { retry, hint })
}

// ---------------------------------------------------------------------------
// 信封构造（独立成函数便于单测逐字节断言）
// ---------------------------------------------------------------------------

/// 成功信封：`ok` → `result` → 其它顶层字段 → `schema` → `command`（→ `page`）。
fn success_envelope(command: &str, body: &Value) -> String {
    let page = derive_page(body.get("result"));
    success_envelope_meta(command, None, body, page)
}

fn success_envelope_meta(
    command: &str,
    subcommand: Option<&str>,
    body: &Value,
    page: Option<Value>,
) -> String {
    let mut object = body.as_object().cloned().unwrap_or_default();
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(ok) = object.remove("ok") {
        pairs.push(("ok".to_string(), json_value(&ok)));
    }
    let result = object.remove("result");
    if let Some(result) = &result {
        pairs.push(("result".to_string(), json_value(result)));
    }
    for (key, value) in &object {
        pairs.push((key.clone(), json_value(value)));
    }
    pairs.push(("schema".to_string(), json_string(JSON_SCHEMA_ID)));
    pairs.push(("command".to_string(), json_string(command)));
    if let Some(subcommand) = subcommand {
        pairs.push(("subcommand".to_string(), json_string(subcommand)));
    }
    if let Some(page) = page {
        pairs.push(("page".to_string(), json_value(&page)));
    }
    object_text(&pairs)
}

/// Node `derivePage` 的列表规则子集（session/recipe/audit list）。
fn derive_list_page(
    command: &str,
    subcommand: &str,
    result: Option<&Value>,
    limit: Option<u64>,
) -> Option<Value> {
    let object = result?.as_object()?;
    let (items_key, total_key, offset_key) = match (command, subcommand) {
        ("session", "list") => ("sessions", None, None),
        ("recipe", "list") => ("recipes", None, None),
        ("tab", "list") => ("tabs", None, None),
        ("audit", "list") => ("entries", Some("total"), Some("offset")),
        _ => return None,
    };
    let returned = object
        .get(items_key)
        .map(|bag| {
            bag.as_array()
                .map(|rows| rows.len() as u64)
                .or_else(|| bag.as_u64())
        })
        .unwrap_or(Some(0))?;
    let declared = total_key
        .and_then(|key| object.get(key))
        .and_then(Value::as_u64);
    let mut page = Map::new();
    page.insert("returned".to_string(), json!(returned));
    page.insert("total".to_string(), json!(declared.unwrap_or(returned)));
    page.insert("totalExact".to_string(), json!(declared.is_some()));
    page.insert(
        "hasMore".to_string(),
        json!(limit.is_some_and(|limit| limit > 0 && returned >= limit)),
    );
    if let Some(key) = offset_key {
        let offset = object.get(key).and_then(Value::as_u64).unwrap_or(0);
        page.insert("offset".to_string(), json!(offset));
    }
    Some(Value::Object(page))
}

/// daemon 业务失败信封：`ok` → `error` → 其它字段 → `schema` → `command`。
fn daemon_failure_envelope(command: &str, body: &Value) -> String {
    let mut object = body.as_object().cloned().unwrap_or_default();
    let mut pairs: Vec<(String, String)> = vec![("ok".to_string(), "false".to_string())];
    object.remove("ok");
    if let Some(error) = object.remove("error") {
        pairs.push(("error".to_string(), ordered_error_json(&error, true)));
    }
    for (key, value) in &object {
        pairs.push((key.clone(), json_value(value)));
    }
    pairs.push(("schema".to_string(), json_string(JSON_SCHEMA_ID)));
    pairs.push(("command".to_string(), json_string(command)));
    object_text(&pairs)
}

/// 客户端侧失败信封：`ok` → `error{code,bbCode,message,hint,retry}` → `schema` → `command`。
fn client_failure_envelope(command: &str, error: &bb_client::ClientError) -> String {
    let code = error.code();
    let advice = recovery(code);
    let mut fields: Vec<(String, String)> = vec![
        ("code".to_string(), json_string(code)),
        ("bbCode".to_string(), json_string(code)),
        ("message".to_string(), json_string(&error.to_string())),
    ];
    if !advice.hint.is_empty() {
        fields.push(("hint".to_string(), json_string(advice.hint)));
    }
    fields.push(("retry".to_string(), json_string(advice.retry)));
    object_text(&[
        ("ok".to_string(), "false".to_string()),
        ("error".to_string(), object_text(&fields)),
        ("schema".to_string(), json_string(JSON_SCHEMA_ID)),
        ("command".to_string(), json_string(command)),
    ])
}

/// 参数错误信封：`ok` → `error{code,message,hint?,retry}` → `schema`（→ `command`）。
fn arg_failure_envelope(command: Option<&str>, error: &ArgError) -> String {
    let advice = recovery(error.code);
    let mut fields: Vec<(String, String)> = vec![
        ("code".to_string(), json_string(error.code)),
        ("message".to_string(), json_string(&error.message)),
    ];
    if let Some(hint) = error.hint.as_deref().or(if advice.hint.is_empty() {
        None
    } else {
        Some(advice.hint)
    }) {
        fields.push(("hint".to_string(), json_string(hint)));
    }
    if let Some(usage) = &error.usage {
        fields.push(("usage".to_string(), json_string(usage)));
    }
    fields.push(("retry".to_string(), json_string(advice.retry)));
    let mut pairs: Vec<(String, String)> = vec![
        ("ok".to_string(), "false".to_string()),
        ("error".to_string(), object_text(&fields)),
        ("schema".to_string(), json_string(JSON_SCHEMA_ID)),
    ];
    if let Some(command) = command {
        pairs.push(("command".to_string(), json_string(command)));
    }
    object_text(&pairs)
}

/// `error` 对象的稳定字段顺序：`code` → `message` → 其它（按字典序）→ `hint` → `retry`。
fn ordered_error_json(error: &Value, decorate: bool) -> String {
    let mut map = error.as_object().cloned().unwrap_or_else(|| {
        let mut fallback = Map::new();
        fallback.insert("code".to_string(), json!("E_INTERNAL"));
        fallback.insert("message".to_string(), json!("unknown error"));
        fallback
    });
    if decorate {
        decorate_error(&mut map);
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(code) = map.get("code") {
        pairs.push(("code".to_string(), json_value(code)));
    }
    if let Some(message) = map.get("message") {
        pairs.push(("message".to_string(), json_value(message)));
    }
    for (key, value) in &map {
        if !matches!(key.as_str(), "code" | "message" | "hint" | "retry") {
            pairs.push((key.clone(), json_value(value)));
        }
    }
    if let Some(hint) = map.get("hint") {
        pairs.push(("hint".to_string(), json_value(hint)));
    }
    if let Some(retry) = map.get("retry") {
        pairs.push(("retry".to_string(), json_value(retry)));
    }
    object_text(&pairs)
}

/// 按 Node `decorateFailure` 补 `error.hint` / `error.retry`（不覆盖已有值）。
fn decorate_error(error: &mut Map<String, Value>) {
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("E_INTERNAL")
        .to_string();
    let advice = recovery(&code);
    let has_hint = error
        .get("hint")
        .and_then(Value::as_str)
        .is_some_and(|hint| !hint.is_empty());
    if !has_hint && !advice.hint.is_empty() {
        error.insert("hint".to_string(), json!(advice.hint));
    }
    if !error.contains_key("retry") {
        error.insert("retry".to_string(), json!(advice.retry));
    }
}

/// Node `derivePage` 的 阶段 1 子集：只有 `hasMore` / `truncated` 标记时补 `page`。
fn derive_page(result: Option<&Value>) -> Option<Value> {
    let object = result?.as_object()?;
    // plan：按执行结果 steps/completed 推导（与当前 CLI 分页口径一致）。
    if object.contains_key("completed") && object.get("steps").is_some_and(Value::is_array) {
        let returned = object
            .get("steps")
            .and_then(Value::as_array)
            .map(|steps| steps.len() as u64)
            .unwrap_or(0);
        let mut page = Map::new();
        page.insert("returned".to_string(), json!(returned));
        page.insert("total".to_string(), json!(returned));
        page.insert("totalExact".to_string(), json!(false));
        page.insert("hasMore".to_string(), json!(false));
        return Some(Value::Object(page));
    }
    // extract：按 rowCount/rows、truncated、coverage 声明总数推导（与当前 CLI 分页口径一致）。
    if object.contains_key("rowCount") && object.contains_key("columns") {
        let returned = object
            .get("rowCount")
            .and_then(Value::as_u64)
            .or_else(|| {
                object
                    .get("rows")
                    .and_then(Value::as_array)
                    .map(|rows| rows.len() as u64)
            })
            .unwrap_or(0);
        let truncated = object.get("truncated").and_then(Value::as_bool);
        let coverage = object.get("coverage");
        let declared = coverage
            .and_then(|value| value.get("declared"))
            .and_then(Value::as_u64)
            .or_else(|| {
                coverage
                    .and_then(|value| value.get("total"))
                    .and_then(Value::as_u64)
            });
        let cursor = object
            .get("cursor")
            .or_else(|| object.get("nextCursor"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let has_more = object.get("hasMore").and_then(Value::as_bool) == Some(true)
            || truncated == Some(true)
            || cursor.is_some();
        let mut page = Map::new();
        page.insert("returned".to_string(), json!(returned));
        page.insert("total".to_string(), json!(declared.unwrap_or(returned)));
        page.insert("totalExact".to_string(), json!(declared.is_some()));
        page.insert("hasMore".to_string(), json!(has_more));
        if let Some(truncated) = truncated {
            page.insert("truncated".to_string(), json!(truncated));
        }
        if let Some(cursor) = cursor {
            page.insert("cursor".to_string(), json!(cursor));
        }
        return Some(Value::Object(page));
    }
    let has_more = object.get("hasMore").and_then(Value::as_bool);
    let truncated = object.get("truncated").and_then(Value::as_bool);
    if has_more.is_none() && truncated.is_none() {
        return None;
    }
    let mut page = Map::new();
    page.insert(
        "hasMore".to_string(),
        json!(has_more.or(truncated).unwrap_or(false)),
    );
    if let Some(truncated) = truncated {
        page.insert("truncated".to_string(), json!(truncated));
    }
    Some(Value::Object(page))
}

fn object_text(pairs: &[(String, String)]) -> String {
    let body = pairs
        .iter()
        .map(|(key, value)| format!("{}:{value}", json_string(key)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{body}}}")
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

fn json_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_envelope_matches_node_field_order() {
        let body = json!({"ok": true, "result": {"fields": []}});
        assert_eq!(
            success_envelope("read", &body),
            r#"{"ok":true,"result":{"fields":[]},"schema":"bb.cli/1","command":"read"}"#
        );
    }

    #[test]
    fn success_envelope_adds_page_markers() {
        let body = json!({"ok": true, "result": {"truncated": true}});
        assert_eq!(
            success_envelope("read", &body),
            r#"{"ok":true,"result":{"truncated":true},"schema":"bb.cli/1","command":"read","page":{"hasMore":true,"truncated":true}}"#
        );
    }

    #[test]
    fn daemon_failure_envelope_matches_node_order() {
        let body = json!({"ok": false, "error": {"code": "E_INTERNAL", "message": "boom"}});
        assert_eq!(
            daemon_failure_envelope("click", &body),
            r#"{"ok":false,"error":{"code":"E_INTERNAL","message":"boom","retry":"no"},"schema":"bb.cli/1","command":"click"}"#
        );
    }

    #[test]
    fn daemon_failure_fills_hint_only_when_known() {
        // E_NO_BROWSER 在 Node `ERROR_RECOVERY` 里没有登记 → 只有 retry，没有 hint。
        let body = json!({"ok": false, "error": {"code": "E_NO_BROWSER", "message": "no browser"}});
        assert_eq!(
            daemon_failure_envelope("read", &body),
            r#"{"ok":false,"error":{"code":"E_NO_BROWSER","message":"no browser","retry":"no"},"schema":"bb.cli/1","command":"read"}"#
        );
        // 已登记的码补上 Node 的 hint（顺序：code, message, hint, retry）。
        let body = json!({"ok": false, "error": {"code": "E_STALE_REF", "message": "stale"}});
        assert_eq!(
            daemon_failure_envelope("click", &body),
            r#"{"ok":false,"error":{"code":"E_STALE_REF","message":"stale","hint":"ref 已失效：重新 observe","retry":"after-action"},"schema":"bb.cli/1","command":"click"}"#
        );
    }

    #[test]
    fn arg_failure_envelope_has_no_hint_for_usage_errors() {
        let error = ArgError::new("--fields-json 需要非空数组");
        assert_eq!(
            arg_failure_envelope(Some("read"), &error),
            r#"{"ok":false,"error":{"code":"E_ARG_USAGE","message":"--fields-json 需要非空数组","retry":"no"},"schema":"bb.cli/1","command":"read"}"#
        );
        assert_eq!(
            arg_failure_envelope(None, &error),
            r#"{"ok":false,"error":{"code":"E_ARG_USAGE","message":"--fields-json 需要非空数组","retry":"no"},"schema":"bb.cli/1"}"#
        );
    }

    #[test]
    fn unsupported_capability_arg_failure_carries_hint() {
        let error = ArgError::unsupported("选项 --capture 尚未在 Rust CLI 实现（阶段 1 进行中）");
        let text = arg_failure_envelope(Some("click"), &error);
        assert_eq!(
            text,
            r#"{"ok":false,"error":{"code":"E_UNSUPPORTED_CAPABILITY","message":"选项 --capture 尚未在 Rust CLI 实现（阶段 1 进行中）","hint":"当前版本不支持，换能力","retry":"no"},"schema":"bb.cli/1","command":"click"}"#
        );
    }

    #[test]
    fn client_failure_envelope_has_bbcode_and_order() {
        let error = bb_client::ClientError::Connect {
            port: 52911,
            detail: "refused".to_string(),
        };
        let text = client_failure_envelope("read", &error);
        assert!(
            text.starts_with(
                r#"{"ok":false,"error":{"code":"E_DAEMON","bbCode":"E_DAEMON","message":"#
            ),
            "{text}"
        );
        assert!(
            text.ends_with(r#","retry":"after-action"},"schema":"bb.cli/1","command":"read"}"#),
            "{text}"
        );
    }
}
