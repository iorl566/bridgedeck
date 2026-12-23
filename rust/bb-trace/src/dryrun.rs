//! `--dry-run` plans for the trace and record export commands.
//!
//! A plan lists exactly what the real run would do: RPC methods with their
//! parameters and local file reads/writes with absolute paths. Building a plan
//! touches neither the daemon nor the file system; the text and JSON output
//! come from the same structure, so the preview cannot drift from execution.

use crate::js::{format_number, to_compact, JsValue};

/// Risk levels in ascending order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    /// Read-only.
    ReadOnly,
    /// Local file write.
    LocalWrite,
    /// Daemon state change.
    DaemonState,
    /// Human gate.
    HumanGate,
    /// Browser state mutation.
    BrowserMutation,
}

impl Risk {
    /// Wire name.
    pub fn name(self) -> &'static str {
        match self {
            Risk::ReadOnly => "read_only",
            Risk::LocalWrite => "local_write",
            Risk::DaemonState => "daemon_state",
            Risk::HumanGate => "human_gate",
            Risk::BrowserMutation => "browser_mutation",
        }
    }

    fn info(self) -> (&'static str, bool, bool, bool, &'static str) {
        match self {
            Risk::ReadOnly => (
                "只读",
                false,
                false,
                true,
                "只读取状态，可安全重复执行。",
            ),
            Risk::LocalWrite => (
                "本地写入",
                false,
                false,
                false,
                "会在本机 ~/.browser-bridge 下写文件；dry-run 会列出目标路径。",
            ),
            Risk::DaemonState => (
                "daemon 状态变更",
                false,
                true,
                true,
                "改变 daemon 的会话/控制权状态，不直接改页面；可用 session control 复核。",
            ),
            Risk::HumanGate => (
                "人工闸门",
                true,
                true,
                false,
                "需要人工确认后才继续。",
            ),
            Risk::BrowserMutation => (
                "浏览器状态变更",
                true,
                true,
                false,
                "会真正改变浏览器（导航/点击/关闭/输入）；不可自动回滚，建议先 --dry-run 看请求。",
            ),
        }
    }
}

/// One step of a dry-run plan.
#[derive(Clone, Debug)]
pub enum DryStep {
    /// An RPC call.
    Rpc {
        /// Method name.
        method: String,
        /// Request parameters (ordered object).
        params: JsValue,
        /// Human description.
        description: String,
        /// Optional target descriptor.
        target: Option<JsValue>,
        /// Step risk.
        risk: Risk,
    },
    /// A local file read or write.
    Local {
        /// `read` | `write`.
        action: &'static str,
        /// Human description.
        description: String,
        /// Absolute paths.
        paths: Vec<String>,
        /// Optional target descriptor.
        target: Option<JsValue>,
        /// Step risk.
        risk: Risk,
    },
}

/// A complete dry-run plan.
#[derive(Clone, Debug, Default)]
pub struct DryPlan {
    /// Command name.
    pub command: String,
    /// Subcommand name.
    pub subcommand: Option<String>,
    /// Steps in execution order.
    pub steps: Vec<DryStep>,
    /// Warnings.
    pub warnings: Vec<String>,
    /// Confirmations required.
    pub confirmations: Vec<String>,
    /// Notes.
    pub notes: Vec<String>,
}

impl DryPlan {
    /// Highest step risk.
    pub fn risk(&self) -> Risk {
        self.steps
            .iter()
            .map(|step| match step {
                DryStep::Rpc { risk, .. } | DryStep::Local { risk, .. } => *risk,
            })
            .max()
            .unwrap_or(Risk::ReadOnly)
    }
}

/// `stepRequest` for an RPC step: `{protocol, transport, method, body}`.
fn step_request(method: &str, params: &JsValue) -> JsValue {
    JsValue::object([
        ("protocol", JsValue::String("bridge-rpc/1".to_string())),
        ("transport", JsValue::String("POST /rpc".to_string())),
        ("method", JsValue::String(method.to_string())),
        (
            "body",
            JsValue::object([
                ("method", JsValue::String(method.to_string())),
                ("params", params.clone()),
            ]),
        ),
    ])
}

/// `dryRunResult(plan)`: the JSON payload for `--dry-run --json`.
pub fn dry_run_result(plan: &DryPlan) -> JsValue {
    let risk = plan.risk();
    let (label, mutates_browser, mutates_daemon, reversible, _advice) = risk.info();
    let requests: Vec<JsValue> = plan
        .steps
        .iter()
        .filter_map(|step| match step {
            DryStep::Rpc { method, params, .. } => Some(step_request(method, params)),
            DryStep::Local { .. } => None,
        })
        .collect();
    let steps: Vec<JsValue> = plan
        .steps
        .iter()
        .map(|step| match step {
            DryStep::Rpc {
                method,
                params,
                description,
                target,
                risk,
            } => JsValue::object([
                ("kind", JsValue::String("rpc".to_string())),
                ("method", JsValue::String(method.clone())),
                ("params", params.clone()),
                ("description", JsValue::String(description.clone())),
                (
                    "target",
                    target.clone().unwrap_or(JsValue::Null),
                ),
                ("risk", JsValue::String(risk.name().to_string())),
                ("request", step_request(method, params)),
            ]),
            DryStep::Local {
                action,
                description,
                paths,
                target,
                risk,
            } => JsValue::object([
                ("kind", JsValue::String("local".to_string())),
                ("action", JsValue::String(action.to_string())),
                (
                    "paths",
                    JsValue::array(paths.iter().cloned().map(JsValue::String)),
                ),
                ("description", JsValue::String(description.clone())),
                (
                    "target",
                    target.clone().unwrap_or(JsValue::Null),
                ),
                ("risk", JsValue::String(risk.name().to_string())),
            ]),
        })
        .collect();
    JsValue::object([
        ("command", JsValue::String(plan.command.clone())),
        (
            "subcommand",
            plan.subcommand
                .clone()
                .map(JsValue::String)
                .unwrap_or(JsValue::Null),
        ),
        ("risk", JsValue::String(risk.name().to_string())),
        ("riskLabel", JsValue::String(label.to_string())),
        ("mutatesBrowser", JsValue::Bool(mutates_browser)),
        ("mutatesDaemon", JsValue::Bool(mutates_daemon)),
        ("reversible", JsValue::Bool(reversible)),
        ("executed", JsValue::Bool(false)),
        ("steps", JsValue::Array(steps)),
        ("requests", JsValue::Array(requests)),
        (
            "warnings",
            JsValue::array(plan.warnings.iter().cloned().map(JsValue::String)),
        ),
        (
            "confirmations",
            JsValue::array(plan.confirmations.iter().cloned().map(JsValue::String)),
        ),
        (
            "notes",
            JsValue::array(plan.notes.iter().cloned().map(JsValue::String)),
        ),
    ])
}

fn target_text(target: Option<&JsValue>) -> Option<String> {
    let target = target?;
    if let JsValue::String(text) = target {
        return Some(text.clone());
    }
    let mut bits: Vec<String> = Vec::new();
    for key in ["kind", "sessionId", "tabId", "windowId", "url", "name", "file"] {
        if let Some(value) = target.get(key) {
            if !value.is_nullish() {
                let rendered = crate::js::js_string(value);
                if !rendered.is_empty() {
                    bits.push(format!("{key}={rendered}"));
                }
            }
        }
    }
    if bits.is_empty() {
        None
    } else {
        Some(bits.join(" "))
    }
}

/// `renderDryRun`: human-readable plan lines.
pub fn render_dry_run(plan: &DryPlan) -> Vec<String> {
    let risk = plan.risk();
    let (label, mutates_browser, _mutates_daemon, _reversible, advice) = risk.info();
    let mut lines: Vec<String> = Vec::new();
    lines.push("dry-run：只做参数/目标/风险预检，不调用 daemon、不改浏览器".to_string());
    let mut command = format!("命令：bridge {}", plan.command);
    if let Some(subcommand) = &plan.subcommand {
        if subcommand != "default" {
            command.push(' ');
            command.push_str(subcommand);
        }
    }
    lines.push(command);
    lines.push(format!("风险：{risk}（{label}：{advice}）", risk = risk.name()));
    if mutates_browser {
        lines.push("注意：这是 browser_mutation 类命令，真正执行会改变浏览器状态。".to_string());
    }
    lines.push(String::new());
    lines.push(format!("将要执行 {} 步：", plan.steps.len()));
    for (index, step) in plan.steps.iter().enumerate() {
        let number = index + 1;
        match step {
            DryStep::Rpc {
                method,
                params,
                description,
                target,
                ..
            } => {
                lines.push(format!(
                    "  {number}. [rpc] {}",
                    if description.is_empty() {
                        method.as_str()
                    } else {
                        description.as_str()
                    }
                ));
                if let Some(target) = target_text(target.as_ref()) {
                    lines.push(format!("       目标：{target}"));
                }
                lines.push(format!(
                    "       请求：POST /rpc {}",
                    to_compact(&JsValue::object([
                        ("method", JsValue::String(method.clone())),
                        ("params", params.clone()),
                    ]))
                ));
            }
            DryStep::Local {
                action,
                description,
                paths,
                ..
            } => {
                lines.push(format!(
                    "  {number}. [local:{action}] {}",
                    if description.is_empty() {
                        "本机文件操作"
                    } else {
                        description.as_str()
                    }
                ));
                for path in paths {
                    lines.push(format!("       路径：{path}"));
                }
            }
        }
    }
    if !plan.warnings.is_empty() {
        lines.push(String::new());
        lines.push("警告：".to_string());
        for warning in &plan.warnings {
            lines.push(format!("  - {warning}"));
        }
    }
    if !plan.confirmations.is_empty() {
        lines.push(String::new());
        lines.push("需要确认：".to_string());
        for item in &plan.confirmations {
            lines.push(format!("  - {item}"));
        }
    }
    if !plan.notes.is_empty() {
        lines.push(String::new());
        lines.push("说明：".to_string());
        for note in &plan.notes {
            lines.push(format!("  - {note}"));
        }
    }
    lines.push(String::new());
    lines.push("确认无误后去掉 --dry-run 执行。".to_string());
    lines
}

/// `dryRunNotes(flags)`: notes for unresolved `--tab-id` aliases and
/// environment-provided sessions.
pub fn dry_run_notes(
    tab_id: Option<&str>,
    has_session_flag: bool,
    env_session: Option<&str>,
    env_scope: Option<&str>,
) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    if let Some(tab) = tab_id {
        let numeric = !tab.is_empty() && tab.bytes().all(|byte| byte.is_ascii_digit());
        if !numeric {
            notes.push(format!(
                "--tab-id \"{tab}\" 是别名：dry-run 不触达 daemon，未解析；真实执行前会先解析成数字 tabId。"
            ));
        }
    }
    let env_session = env_session.map(str::trim).filter(|value| !value.is_empty());
    let env_scope = env_scope.map(str::trim).filter(|value| !value.is_empty());
    if !has_session_flag && (env_session.is_some() || env_scope.is_some()) {
        notes.push(
            "会话来自环境变量（BB_SESSION / BB_SESSION_SCOPE），dry-run 不校验它是否存在。"
                .to_string(),
        );
    }
    notes
}

/// Format a number the way JavaScript does (helper for callers building
/// descriptions).
pub fn number_text(value: f64) -> String {
    format_number(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_result_has_requests_and_risk() {
        let plan = DryPlan {
            command: "trace".to_string(),
            subcommand: Some("view".to_string()),
            steps: vec![
                DryStep::Local {
                    action: "read",
                    description: "读取 Trace v3".to_string(),
                    paths: vec!["D:\\work\\trace.json".to_string()],
                    target: None,
                    risk: Risk::ReadOnly,
                },
                DryStep::Local {
                    action: "write",
                    description: "渲染离线 HTML 查看器".to_string(),
                    paths: vec!["D:\\work\\viewer.html".to_string()],
                    target: Some(JsValue::object([
                        ("kind", JsValue::String("file".to_string())),
                        ("file", JsValue::String("D:\\work\\viewer.html".to_string())),
                    ])),
                    risk: Risk::LocalWrite,
                },
            ],
            ..DryPlan::default()
        };
        let result = dry_run_result(&plan);
        assert_eq!(result.get("risk").and_then(JsValue::as_str), Some("local_write"));
        assert_eq!(
            result.get("requests").and_then(JsValue::as_array).map(|items| items.len()),
            Some(0)
        );
        let steps = result.get("steps").and_then(JsValue::as_array).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].get("kind").and_then(JsValue::as_str), Some("local"));
        let lines = render_dry_run(&plan);
        assert_eq!(lines[0], "dry-run：只做参数/目标/风险预检，不调用 daemon、不改浏览器");
        assert!(lines.iter().any(|line| line.contains("路径：D:\\work\\viewer.html")));
        assert_eq!(lines.last().unwrap(), "确认无误后去掉 --dry-run 执行。");
    }

    #[test]
    fn notes_cover_alias_and_env_session() {
        let notes = dry_run_notes(Some("abc"), false, Some(" s1 "), None);
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("--tab-id \"abc\" 是别名"));
        let none = dry_run_notes(Some("7"), true, Some("s1"), None);
        assert!(none.is_empty());
    }
}
