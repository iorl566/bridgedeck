//! `--dry-run` 预检：本地生成将要发送的 RPC 请求、风险与警告，不触达 daemon、不改浏览器。
//!
//! 覆盖常用命令（tab close/move/new、session stop/rebind、open、plan、extract、
//! wait-for-element、wait-for-navigation、navigate）。未覆盖的命令由调用方继续走正常路径。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};

fn risk_info(risk: &str) -> (&'static str, bool, bool, bool, &'static str) {
    match risk {
        "read_only" => ("只读", false, false, true, "只读取状态，可安全重复执行。"),
        "local_write" => (
            "本地写入",
            false,
            false,
            false,
            "会在本机 ~/.browser-bridge 下写文件；dry-run 会列出目标路径。",
        ),
        "daemon_state" => (
            "daemon 状态变更",
            false,
            true,
            true,
            "改变 daemon 的会话/控制权状态，不直接改页面；可用 session control 复核。",
        ),
        "human_gate" => (
            "人工闸门",
            true,
            true,
            false,
            "必须由人类确认（--confirm-human）才能执行。",
        ),
        _ => (
            "浏览器状态变更",
            true,
            true,
            false,
            "会真正改变浏览器（导航/点击/关闭/输入）；不可自动回滚，建议先 --dry-run 看请求。",
        ),
    }
}

fn rpc_step(method: &str, params: Value, description: &str, target: Value, risk: &str) -> Value {
    let request = json!({
        "protocol": "bridge-rpc/1",
        "transport": "POST /rpc",
        "method": method,
        "body": {"method": method, "params": params},
    });
    json!({
        "kind": "rpc",
        "method": method,
        "params": params,
        "description": description,
        "target": target,
        "risk": risk,
        "request": request,
    })
}

fn plan_value(
    command: &str,
    subcommand: Value,
    risk: &str,
    steps: Vec<Value>,
    warnings: Vec<String>,
    confirmations: Vec<String>,
    notes: Vec<String>,
) -> Value {
    let (label, mutates_browser, mutates_daemon, reversible, _) = risk_info(risk);
    let requests: Vec<Value> = steps
        .iter()
        .filter_map(|step| step.get("request").cloned())
        .collect();
    json!({
        "command": command,
        "subcommand": subcommand,
        "risk": risk,
        "riskLabel": label,
        "mutatesBrowser": mutates_browser,
        "mutatesDaemon": mutates_daemon,
        "reversible": reversible,
        "executed": false,
        "steps": steps,
        "requests": requests,
        "warnings": warnings,
        "confirmations": confirmations,
        "notes": notes,
    })
}

fn session_note() -> String {
    "会话来自环境变量（BB_SESSION / BB_SESSION_SCOPE），dry-run 不校验它是否存在。".to_string()
}

fn position_u64(args: &Args, index: usize, what: &str) -> Result<u64, ArgError> {
    let raw = args
        .command_args()
        .get(index)
        .map(String::as_str)
        .unwrap_or("");
    raw.parse::<u64>()
        .map_err(|_| ArgError::new(format!("{what} 需要 >= 0 的整数，收到 \"{raw}\"")))
}

fn flag_or(args: &Args, name: &str, fallback: &str) -> String {
    args.flags
        .text(name)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

fn duration_flag(args: &Args, name: &str, fallback: u64) -> u64 {
    args.flags
        .text(name)
        .and_then(|raw| crate::args::parse_duration_ms(raw).ok().flatten())
        .unwrap_or(fallback)
}

fn tab_subcommand(args: &Args) -> Option<Value> {
    let sub = args.command_args().first().map(String::as_str)?;
    match sub {
        "close" => {
            let id = position_u64(args, 1, "tabId").ok()?;
            Some(plan_value(
                "tab",
                json!("close"),
                "browser_mutation",
                vec![rpc_step(
                    "tab.close",
                    json!({"tabId": id}),
                    &format!("关闭 tab {id}"),
                    json!({"kind": "tab", "tabId": id}),
                    "browser_mutation",
                )],
                vec![format!(
                    "关闭 tab {id} 之后无法从浏览器恢复（历史记录里也找不到已关闭的 Agent tab）。"
                )],
                vec![],
                vec![session_note()],
            ))
        }
        "move" => {
            let id = position_u64(args, 1, "tabId").ok()?;
            let window = args
                .flags
                .text("to-window")
                .and_then(|value| value.parse::<u64>().ok())?;
            Some(plan_value(
                "tab",
                json!("move"),
                "browser_mutation",
                vec![rpc_step(
                    "tab.move",
                    json!({"tabId": id, "windowId": window}),
                    &format!("把 tab {id} 移动到 window {window}"),
                    json!({"kind": "tab", "tabId": id, "windowId": window}),
                    "browser_mutation",
                )],
                vec![],
                vec![],
                vec![session_note()],
            ))
        }
        "new" => {
            let url = args.command_args().get(1).cloned().unwrap_or_default();
            let mut params = serde_json::Map::new();
            params.insert("focus".to_string(), json!(args.flags.enabled("focus")));
            if !url.is_empty() {
                params.insert("url".to_string(), json!(url));
            }
            Some(plan_value(
                "tab",
                json!("new"),
                "browser_mutation",
                vec![rpc_step(
                    "tab.new",
                    Value::Object(params),
                    &format!("新建标签页：{url}"),
                    json!({"kind": "tab", "url": url}),
                    "browser_mutation",
                )],
                vec![],
                vec![],
                vec![session_note()],
            ))
        }
        _ => None,
    }
}

fn session_subcommand(args: &Args) -> Option<Value> {
    let sub = args.command_args().first().map(String::as_str)?;
    match sub {
        "stop" => {
            if args.flags.enabled("all") {
                let keep = args.flags.enabled("keep");
                return Some(plan_value(
                    "session",
                    json!("stop"),
                    "browser_mutation",
                    vec![rpc_step(
                        "session.stop_all",
                        json!({"keep": keep}),
                        "停止所有会话",
                        json!({"kind": "sessions"}),
                        "browser_mutation",
                    )],
                    vec![],
                    vec![],
                    vec![session_note()],
                ));
            }
            let id = args
                .command_args()
                .get(1)
                .cloned()
                .or_else(|| args.flags.text("session").map(str::to_string))
                .unwrap_or_default();
            Some(plan_value(
                "session",
                json!("stop"),
                "browser_mutation",
                vec![rpc_step(
                    "session.stop",
                    json!({"session": id, "keep": args.flags.enabled("keep")}),
                    &format!("停止会话 {id}"),
                    json!({"kind": "session", "sessionId": id}),
                    "browser_mutation",
                )],
                vec![],
                vec![],
                vec![session_note()],
            ))
        }
        "rebind" => {
            let id = args
                .command_args()
                .get(1)
                .cloned()
                .or_else(|| args.flags.text("session").map(str::to_string))
                .unwrap_or_default();
            let tab = args
                .flags
                .text("tab")
                .and_then(|value| value.parse::<u64>().ok())?;
            Some(plan_value(
                "session",
                json!("rebind"),
                "daemon_state",
                vec![rpc_step(
                    "session.rebind",
                    json!({"session": id, "tab": tab, "releaseOld": args.flags.enabled("release-old")}),
                    &format!("把会话重绑到 tab {tab}"),
                    json!({"kind": "session", "sessionId": id, "tabId": tab}),
                    "daemon_state",
                )],
                vec![],
                vec![],
                vec![],
            ))
        }
        _ => None,
    }
}

fn open_plan(args: &Args) -> Value {
    let url = args.command_args().first().cloned().unwrap_or_default();
    let mut steps = vec![rpc_step(
        "session.start",
        json!({"focus": false}),
        "新建 Agent 会话",
        json!({"kind": "session-start", "browser": "(默认浏览器)"}),
        "browser_mutation",
    )];
    let mut notes = vec![session_note()];
    if !url.is_empty() {
        steps.push(rpc_step(
            "navigate",
            json!({"session": "<sessionId>", "url": url, "waitUntil": "load", "timeoutMs": 15000}),
            &format!("导航到 {url}"),
            json!({"kind": "tab", "url": url}),
            "browser_mutation",
        ));
    }
    if args.flags.enabled("observe") {
        steps.push(rpc_step(
            "observe",
            json!({"session": "<sessionId>"}),
            "返回一次观察（refs/token 预算）",
            json!({"kind": "observe", "url": url}),
            "read_only",
        ));
        notes.push(
            "后两步的 session 用 <sessionId> 占位：真实执行时用 session.start 返回的 id 自动填入。"
                .to_string(),
        );
    }
    plan_value(
        "open",
        Value::Null,
        "browser_mutation",
        steps,
        vec![],
        vec![],
        notes,
    )
}

fn mutating_method(method: &str) -> bool {
    !matches!(
        method,
        "observe"
            | "observe-frames"
            | "snapshot"
            | "get-html"
            | "read"
            | "extract"
            | "screenshot"
            | "console"
            | "status"
            | "browsers"
            | "session.list"
            | "tab.list"
            | "window.list"
            | "wait-for-element"
            | "wait-for-navigation"
            | "evaluate"
    )
}

fn plan_plan(args: &Args) -> Option<Value> {
    let raw = args.flags.text("steps")?.to_string();
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let steps = parsed.as_array().cloned()?;
    let methods: Vec<String> = steps
        .iter()
        .filter_map(|step| step.get("method").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let mut mutating: Vec<String> = methods
        .iter()
        .filter(|method| mutating_method(method))
        .cloned()
        .collect();
    mutating.sort();
    mutating.dedup();
    let (risk, warnings) = if mutating.is_empty() {
        ("read_only", vec![])
    } else {
        (
            "browser_mutation",
            vec![format!(
                "步骤里有会改变浏览器状态的方法：{}",
                mutating.join(", ")
            )],
        )
    };
    let count = steps.len();
    Some(plan_value(
        "plan",
        Value::Null,
        risk,
        vec![rpc_step(
            "plan",
            json!({"steps": steps}),
            &format!("执行 {count} 步动作"),
            json!({"kind": "plan", "name": count.to_string()}),
            risk,
        )],
        warnings,
        vec![],
        vec![session_note()],
    ))
}

fn extract_plan(args: &Args) -> Option<Value> {
    let selector = args.flags.text("selector")?.to_string();
    let mut params = serde_json::Map::new();
    params.insert("selector".to_string(), json!(selector));
    for (flag, key) in [
        ("max-rows", "maxRows"),
        ("max-columns", "maxColumns"),
        ("max-cells", "maxCells"),
        ("max-bytes", "maxBytes"),
    ] {
        if let Some(raw) = args.flags.text(flag) {
            if let Ok(value) = raw.trim().parse::<u64>() {
                params.insert(key.to_string(), json!(value));
            }
        }
    }
    for (flag, key) in [
        ("cursor", "cursor"),
        ("item-selector", "itemSelector"),
        ("format", "format"),
    ] {
        if let Some(value) = args.flags.text(flag) {
            params.insert(key.to_string(), json!(value));
        }
    }
    if args.flags.enabled("csv-safe") {
        params.insert("csvSafe".to_string(), json!(true));
    }
    Some(plan_value(
        "extract",
        json!("default"),
        "read_only",
        vec![rpc_step(
            "extract",
            Value::Object(params),
            "导出表格/列表（extract）",
            json!({"kind": "extract", "name": selector}),
            "read_only",
        )],
        vec![],
        vec![],
        vec![session_note()],
    ))
}

fn wait_element_plan(args: &Args) -> Option<Value> {
    let target = args.command_args().first().cloned()?;
    let state = flag_or(args, "state", "visible");
    let timeout = duration_flag(args, "timeout", 10_000);
    Some(plan_value(
        "wait-for-element",
        Value::Null,
        "read_only",
        vec![rpc_step(
            "wait-for-element",
            json!({"selector": target, "state": state, "timeoutMs": timeout}),
            &format!("等待 {target} 满足 state={state}（上限 {timeout}ms）"),
            json!({"kind": "element", "name": target}),
            "read_only",
        )],
        vec![],
        vec![],
        vec![session_note()],
    ))
}

fn wait_navigation_plan(args: &Args) -> Option<Value> {
    let wait_until = flag_or(args, "wait-until", "load");
    let timeout = duration_flag(args, "timeout", 30_000);
    Some(plan_value(
        "wait-for-navigation",
        Value::Null,
        "read_only",
        vec![rpc_step(
            "wait-for-navigation",
            json!({"waitUntil": wait_until, "timeoutMs": timeout}),
            &format!("等待导航阶段 {wait_until}（上限 {timeout}ms）"),
            json!({"kind": "navigation", "name": wait_until}),
            "read_only",
        )],
        vec![],
        vec![],
        vec![session_note()],
    ))
}

fn navigate_plan(args: &Args) -> Option<Value> {
    let url = args.command_args().first().cloned().unwrap_or_default();
    let wait_until = flag_or(args, "wait-until", "load");
    let timeout = duration_flag(args, "timeout", 15_000);
    let url_for_step = url.clone();
    Some(plan_value(
        "navigate",
        Value::Null,
        "browser_mutation",
        vec![rpc_step(
            "navigate",
            json!({"url": url_for_step, "waitUntil": wait_until, "timeoutMs": timeout}),
            &format!("导航到 {url}"),
            json!({"kind": "tab", "url": url}),
            "browser_mutation",
        )],
        vec![],
        vec![],
        vec![session_note()],
    ))
}

fn render_human(args: &Args, plan: &Value) -> String {
    let command = plan["command"].as_str().unwrap_or("");
    let subcommand = plan["subcommand"].as_str().unwrap_or("");
    let risk = plan["risk"].as_str().unwrap_or("read_only");
    let (label, mutates_browser, _, _, advice) = risk_info(risk);
    let steps = plan["steps"].as_array().cloned().unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    lines.push("dry-run：只做参数/目标/风险预检，不调用 daemon、不改浏览器".to_string());
    lines.push(format!(
        "命令：bridge {command}{}",
        if subcommand.is_empty() {
            String::new()
        } else {
            format!(" {subcommand}")
        }
    ));
    lines.push(format!("风险：{risk}（{label}：{advice}）"));
    if mutates_browser {
        lines.push(format!(
            "注意：这是 {risk} 类命令，真正执行会改变浏览器状态。"
        ));
    }
    lines.push(String::new());
    lines.push(format!("将要执行 {} 步：", steps.len()));
    for (index, step) in steps.iter().enumerate() {
        let method = step["method"].as_str().unwrap_or("");
        let description = step["description"].as_str().unwrap_or("");
        let target = &step["target"];
        let target_text = target
            .as_object()
            .map(|object| {
                let mut parts: Vec<String> = Vec::new();
                for key in ["kind", "tabId", "windowId", "sessionId", "url", "name"] {
                    if let Some(value) = object.get(key) {
                        if key == "kind" {
                            parts.push(format!("kind={}", value.as_str().unwrap_or("")));
                        } else {
                            parts.push(format!(
                                "{key}={}",
                                value
                                    .as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| value.to_string())
                            ));
                        }
                    }
                }
                parts.join(" ")
            })
            .unwrap_or_default();
        lines.push(format!("  {}. [rpc] {description}", index + 1));
        if !target_text.is_empty() {
            lines.push(format!("       目标：{target_text}"));
        }
        let params = step["params"].clone();
        lines.push(format!(
            "       请求：POST /rpc {}",
            json!({"method": method, "params": params})
        ));
    }
    let warnings = plan["warnings"].as_array().cloned().unwrap_or_default();
    if !warnings.is_empty() {
        lines.push(String::new());
        lines.push("警告：".to_string());
        for warning in warnings {
            lines.push(format!("  - {}", warning.as_str().unwrap_or("")));
        }
    }
    let notes = plan["notes"].as_array().cloned().unwrap_or_default();
    if !notes.is_empty() {
        lines.push(String::new());
        lines.push("说明：".to_string());
        for note in notes {
            lines.push(format!("  - {}", note.as_str().unwrap_or("")));
        }
    }
    lines.push(String::new());
    lines.push("确认无误后去掉 --dry-run 执行。".to_string());
    let _ = args;
    lines.join("\n")
}

fn recipe_name(args: &Args) -> String {
    args.flags
        .text("name")
        .map(str::to_string)
        .or_else(|| args.command_args().get(1).cloned())
        .unwrap_or_default()
}

/// dry-run 的 recipe 审批闸门失败：与运行路径同码、同消息，业务失败退出 1，不触达 daemon。
fn recipe_gate_failure(args: &Args, code: &str, message: &str) -> i32 {
    if args.json {
        println!(
            "{}",
            json!({
                "ok": false,
                "error": {"code": code, "message": message},
                "schema": "bb.cli/1",
                "command": "recipe",
                "subcommand": "run",
            })
        );
    } else {
        eprintln!("错误 {code}: {message}");
    }
    1
}

fn recipe_plan(args: &Args) -> Option<Result<i32, ArgError>> {
    let sub = args.command_args().first().map(String::as_str)?;
    let name = recipe_name(args);
    let dir = crate::commands::recipe::recipe_dir();
    let path = crate::commands::recipe::recipe_path(&dir, &name).ok();
    match sub {
        "list" => {
            let plan = plan_value(
                "recipe",
                json!("list"),
                "read_only",
                vec![json!({
                    "kind": "local",
                    "action": "read",
                    "paths": [dir.display().to_string()],
                    "description": "读取 recipe 目录",
                    "risk": "read_only",
                })],
                vec![],
                vec![],
                vec![format!("目录：{}", dir.display())],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        "show" => {
            let path = path?;
            // 与真实 show 一致：文件不存在时不伪造成功计划，交给正常路径报 E_NOT_FOUND。
            if !path.exists() {
                return None;
            }
            let plan = plan_value(
                "recipe",
                json!("show"),
                "read_only",
                vec![json!({
                    "kind": "local",
                    "action": "read",
                    "paths": [path.display().to_string()],
                    "description": format!("读取 recipe：{name}"),
                    "risk": "read_only",
                })],
                vec![],
                vec![],
                vec![format!("目标：{}", path.display())],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        "draft" => {
            let path = path?;
            let session = args
                .flags
                .text("session")
                .map(str::to_string)
                .or_else(|| std::env::var("BB_SESSION").ok())
                .filter(|value| !value.trim().is_empty())?;
            let mut rpc_params = json!({"session": session});
            if let Some(limit) = args
                .flags
                .text("limit")
                .and_then(|value| value.trim().parse::<i64>().ok())
            {
                rpc_params["limit"] = json!(limit);
            }
            let plan = plan_value(
                "recipe",
                json!("draft"),
                "local_write",
                vec![
                    rpc_step(
                        "session.run_log",
                        rpc_params,
                        "读取会话 run log",
                        json!({"kind": "session", "sessionId": session}),
                        "read_only",
                    ),
                    json!({
                        "kind": "local",
                        "action": "write",
                        "paths": [path.display().to_string()],
                        "description": format!("写入 recipe 草稿：{name}"),
                        "risk": "local_write",
                    }),
                ],
                vec![],
                vec![],
                vec![
                    format!("目标：{}", path.display()),
                    "dry-run 不读取会话 run log，也不写入草稿文件。".to_string(),
                ],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        "save" => {
            let path = path?;
            let plan = plan_value(
                "recipe",
                json!("save"),
                "local_write",
                vec![json!({
                    "kind": "local",
                    "action": "write",
                    "paths": [path.display().to_string()],
                    "description": format!("写入 recipe 草稿：{name}"),
                    "risk": "local_write",
                })],
                vec![],
                vec![],
                vec![format!("目标：{}", path.display())],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        "rm" => {
            let path = path?;
            let plan = plan_value(
                "recipe",
                json!("rm"),
                "local_write",
                vec![json!({
                    "kind": "local",
                    "action": "delete",
                    "paths": [path.display().to_string()],
                    "description": format!("删除 recipe：{name}"),
                    "risk": "local_write",
                })],
                vec![],
                vec![],
                vec![format!("目标：{}", path.display())],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        "approve" => {
            let path = path?;
            let plan = plan_value(
                "recipe",
                json!("approve"),
                "human_gate",
                vec![json!({
                    "kind": "local",
                    "action": "write",
                    "paths": [path.display().to_string()],
                    "description": "写入人工审批（绑定内容指纹与过期时间）",
                    "risk": "human_gate",
                })],
                vec![],
                vec![
                    "approve 由人类执行（--confirm-human），agent 不应自己审批自己生成的 recipe。"
                        .to_string(),
                ],
                vec![format!("目标：{}", path.display())],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        "run" => {
            let path = path?;
            let Ok(text) = std::fs::read_to_string(&path) else {
                return None;
            };
            let Ok(recipe) = serde_json::from_str::<Value>(&text) else {
                return None;
            };
            if let Err((code, message)) = crate::commands::recipe::approval_gate(&recipe) {
                return Some(Ok(recipe_gate_failure(args, code, &message)));
            }
            let steps_raw = recipe
                .get("steps")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut rpc_steps: Vec<Value> = Vec::new();
            let mut human_steps: Vec<Value> = Vec::new();
            for step in &steps_raw {
                let is_human = step.get("type").and_then(Value::as_str) == Some("human")
                    || step.get("method").and_then(Value::as_str) == Some("human");
                if is_human {
                    human_steps.push(json!({
                        "kind": "rpc",
                        "method": "request-help",
                        "params": {"reason": step.get("reason").and_then(Value::as_str).unwrap_or("人工确认")},
                        "description": "请求人工确认",
                        "target": {"kind": "human"},
                        "risk": "browser_mutation",
                        "request": {"protocol": "bridge-rpc/1", "transport": "POST /rpc",
                            "method": "request-help",
                            "body": {"method": "request-help", "params": {"reason": step.get("reason").and_then(Value::as_str).unwrap_or("人工确认")}}},
                    }));
                } else {
                    rpc_steps.push(step.clone());
                }
            }
            let approver = recipe
                .get("approver")
                .and_then(Value::as_str)
                .unwrap_or("human");
            let mut steps: Vec<Value> = Vec::new();
            if !rpc_steps.is_empty() {
                steps.push(rpc_step(
                    "plan",
                    json!({"steps": rpc_steps}),
                    &format!("执行 {} 步 recipe 动作", steps_raw.len()),
                    json!({"kind": "plan", "name": name}),
                    "browser_mutation",
                ));
            }
            steps.extend(human_steps);
            let plan = plan_value(
                "recipe",
                json!("run"),
                "browser_mutation",
                steps,
                vec![],
                vec![format!("recipe 已审批（by {approver}）")],
                vec![],
            );
            emit_plan(args, "recipe", &plan);
            Some(Ok(0))
        }
        _ => None,
    }
}

fn emit_plan(args: &Args, command: &str, plan: &Value) {
    let subcommand = plan["subcommand"]
        .as_str()
        .filter(|value| !value.is_empty());
    if args.json {
        let mut envelope = serde_json::Map::new();
        envelope.insert("ok".to_string(), json!(true));
        envelope.insert("dryRun".to_string(), json!(true));
        envelope.insert("result".to_string(), plan.clone());
        envelope.insert("schema".to_string(), json!("bb.cli/1"));
        envelope.insert("command".to_string(), json!(command));
        if let Some(subcommand) = subcommand {
            envelope.insert("subcommand".to_string(), json!(subcommand));
        }
        println!("{}", Value::Object(envelope));
    } else if !args.quiet {
        println!("{}", render_human(args, plan));
    }
}

/// 若命令带 `--dry-run` 且已被本模块覆盖，返回 Some(退出码结果)；否则 None（继续正常执行）。
pub fn maybe(args: &Args) -> Option<Result<i32, ArgError>> {
    if !args.flags.enabled("dry-run") {
        return None;
    }
    let command = args.command()?;
    if command == "recipe" {
        return recipe_plan(args);
    }
    let plan = match command {
        "tab" => tab_subcommand(args),
        "session" => session_subcommand(args),
        "open" => Some(open_plan(args)),
        "plan" => plan_plan(args),
        "extract" => extract_plan(args),
        "wait-for-element" => wait_element_plan(args),
        "wait-for-navigation" => wait_navigation_plan(args),
        "navigate" => navigate_plan(args),
        _ => None,
    }?;
    let subcommand = plan["subcommand"]
        .as_str()
        .filter(|value| !value.is_empty());
    if args.json {
        let mut envelope = serde_json::Map::new();
        envelope.insert("ok".to_string(), json!(true));
        envelope.insert("dryRun".to_string(), json!(true));
        envelope.insert("result".to_string(), plan.clone());
        envelope.insert("schema".to_string(), json!("bb.cli/1"));
        envelope.insert("command".to_string(), json!(command));
        if let Some(subcommand) = subcommand {
            envelope.insert("subcommand".to_string(), json!(subcommand));
        }
        println!("{}", Value::Object(envelope));
    } else if !args.quiet {
        println!("{}", render_human(args, &plan));
    }
    Some(Ok(0))
}
