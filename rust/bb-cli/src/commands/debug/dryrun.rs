//! `--dry-run` plans for every `debug` subcommand (port of `debugPlan` in
//! `cli/lib/command-plans.mjs`). Plans never touch the daemon or the file
//! system; the same structure drives the JSON payload and the human text.

use bb_trace::dryrun::{dry_run_notes, DryPlan, DryStep, Risk};
use bb_trace::js::{js_number, JsValue};

use crate::args::Args;

use super::util::{basename, env_sessions, object, resolve_path, s, session_params};

fn text_of(args: &Args, name: &str) -> Option<String> {
    args.flags
        .text(name)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn int_of(args: &Args, name: &str) -> Option<f64> {
    let raw = args.flags.text(name)?;
    if raw.is_empty() {
        return None;
    }
    let number = js_number(&JsValue::String(raw.to_string()));
    number.is_finite().then_some(number)
}

/// `pos[index]` in the JavaScript command (`pos[0]` is `debug`, `pos[1]` the
/// subcommand, so `pos[2]` is `command_args()[1]`).
fn positional(args: &Args, index: usize) -> String {
    if index == 0 {
        return "debug".to_string();
    }
    if index == 1 {
        return args.command_args().first().cloned().unwrap_or_default();
    }
    args.command_args()
        .get(index - 1)
        .cloned()
        .unwrap_or_default()
}

fn absolute(raw: &str) -> String {
    if raw.is_empty() {
        String::new()
    } else {
        resolve_path(raw).display().to_string()
    }
}

fn rpc(
    method: &str,
    params: JsValue,
    description: &str,
    target: Option<JsValue>,
    risk: Risk,
) -> DryStep {
    DryStep::Rpc {
        method: method.to_string(),
        params,
        description: description.to_string(),
        target,
        risk,
    }
}

fn target(kind: &str, key: &str, value: JsValue) -> JsValue {
    object(vec![("kind", s(kind)), (key, value)])
}

fn local(
    action: &'static str,
    description: &str,
    paths: Vec<String>,
    target: Option<JsValue>,
    risk: Risk,
) -> Option<DryStep> {
    let paths: Vec<String> = paths.into_iter().filter(|path| !path.is_empty()).collect();
    if paths.is_empty() {
        return None;
    }
    Some(DryStep::Local {
        action,
        description: description.to_string(),
        paths,
        target,
        risk,
    })
}

struct PlanBuilder {
    sub: String,
    steps: Vec<DryStep>,
    warnings: Vec<String>,
    notes: Vec<String>,
}

impl PlanBuilder {
    fn new(sub: &str) -> Self {
        Self {
            sub: sub.to_string(),
            steps: Vec::new(),
            warnings: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn step(mut self, step: DryStep) -> Self {
        self.steps.push(step);
        self
    }

    fn optional(mut self, step: Option<DryStep>) -> Self {
        if let Some(step) = step {
            self.steps.push(step);
        }
        self
    }

    fn warning(mut self, warning: impl Into<String>) -> Self {
        self.warnings.push(warning.into());
        self
    }

    fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    fn build(mut self, args: &Args) -> DryPlan {
        let has_session_flag = args.flags.is_set("session") || args.flags.is_set("session-scope");
        let (env_session, env_scope) = env_sessions();
        self.notes.extend(dry_run_notes(
            None,
            has_session_flag,
            env_session.as_deref(),
            env_scope.as_deref(),
        ));
        DryPlan {
            command: "debug".to_string(),
            subcommand: Some(self.sub),
            steps: self.steps,
            warnings: self.warnings,
            confirmations: Vec::new(),
            notes: self.notes,
        }
    }
}

/// Build the dry-run plan for `debug <sub>`, or `None` when the subcommand has
/// no plan (contract rejects unknown subcommands first).
pub fn plan(args: &Args, sub: &str) -> Option<DryPlan> {
    let session = session_params(args);
    let id = positional(args, 2);
    let output = absolute(&text_of(args, "output").unwrap_or_default());
    let file = absolute(&text_of(args, "file").unwrap_or_else(|| positional(args, 2)));
    let dir = absolute(&text_of(args, "dir").unwrap_or_default());
    let output_target = || {
        if output.is_empty() {
            None
        } else {
            Some(target("file", "file", s(output.clone())))
        }
    };
    let dir_target = || {
        if dir.is_empty() {
            None
        } else {
            Some(target("dir", "file", s(dir.clone())))
        }
    };
    let with_session = |extra: Vec<(&str, JsValue)>| -> JsValue {
        let mut value = session.clone();
        for (key, item) in extra {
            value.insert(key, item);
        }
        value
    };
    let plan = match sub {
        "start" => {
            let name = text_of(args, "name");
            let mut params = session.clone();
            if let Some(name) = &name {
                params.insert("name", s(name.clone()));
            }
            if args.flags.enabled("bodies") {
                params.insert("bodies", JsValue::Bool(true));
            }
            PlanBuilder::new(sub).step(rpc(
                "debug.start",
                params,
                &format!(
                    "开始网络/控制台采集{}",
                    if args.flags.enabled("bodies") {
                        "（含正文）"
                    } else {
                        "（只采元数据）"
                    }
                ),
                None,
                Risk::BrowserMutation,
            ))
        }
        "stop" => PlanBuilder::new(sub).step(rpc(
            "debug.stop",
            session.clone(),
            "停止采集并落库",
            None,
            Risk::BrowserMutation,
        )),
        "status" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.current",
                session.clone(),
                "读取当前采集快照",
                None,
                Risk::ReadOnly,
            ))
            .note("若当前没有采集，真实执行会回落到 debug.history 列出最近记录（只读）。"),
        "requests" => {
            let filter = text_of(args, "filter").or_else(|| text_of(args, "url"));
            let out_path = absolute(&text_of(args, "out").unwrap_or_default());
            let since = int_of(args, "since").filter(|value| value.fract() == 0.0 && *value >= 0.0);
            let mut params = session.clone();
            if let Some(since) = since {
                params.insert("since", JsValue::Number(since));
            }
            let _ = filter;
            PlanBuilder::new(sub)
                .step(rpc(
                    "debug.current",
                    params,
                    "读取采集快照并按参数在本地过滤请求",
                    None,
                    Risk::ReadOnly,
                ))
                .optional(local(
                    "write",
                    "把完整请求列表写入文件",
                    vec![out_path.clone()],
                    Some(target("file", "file", s(out_path))),
                    Risk::LocalWrite,
                ))
                .note("过滤/分页/裁剪（--filter/--method/--limit/--fields 等）都在本地做，不额外发 RPC。")
                .note("默认 25 条、人类 16KiB；--full/--out 取消默认条数上限；--offset 续读（--since 仅在底层带 next_since 时可用）。")
        }
        "har-import" => PlanBuilder::new(sub)
            .optional(local(
                "read",
                "读取 HAR 1.2 文件",
                vec![file.clone()],
                None,
                Risk::ReadOnly,
            ))
            .optional(local(
                "write",
                "转换成 debug 归档 JSON",
                vec![output.clone()],
                output_target(),
                Risk::LocalWrite,
            ))
            .note("har-import 是纯离线转换：不触达 daemon。"),
        "ws" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.current",
                session.clone(),
                "读取采集快照里的 WebSocket 帧索引",
                None,
                Risk::ReadOnly,
            ))
            .optional(local(
                "write",
                "把 WS 帧索引落盘",
                vec![output.clone()],
                output_target(),
                Risk::LocalWrite,
            )),
        "har" => {
            let limit = int_of(args, "limit")
                .filter(|value| *value != 0.0)
                .unwrap_or(100.0);
            PlanBuilder::new(sub)
                .step(rpc(
                    "debug.current",
                    session.clone(),
                    "读取采集快照",
                    None,
                    Risk::ReadOnly,
                ))
                .step(rpc(
                    "debug.request",
                    with_session(vec![("id", JsValue::Null)]),
                    &format!(
                        "对前 {} 条请求逐个调用 debug.request 取详情（数量取决于采集结果）",
                        bb_trace::js::format_number(limit)
                    ),
                    None,
                    Risk::ReadOnly,
                ))
                .optional(local(
                    "write",
                    "写出 HAR 1.2",
                    vec![output.clone()],
                    output_target(),
                    Risk::LocalWrite,
                ))
                .note("真实执行的 debug.request 次数 = 快照里的请求数（最多 --limit 条），dry-run 无法预知实际条数。")
        }
        "request" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.request",
                with_session(vec![(
                    "id",
                    JsValue::Number(js_number(&JsValue::String(id.clone()))),
                )]),
                "按 id 取单条请求详情",
                Some(target("request", "id", s(id.clone()))),
                Risk::ReadOnly,
            ))
            .note("--part / --pointer / --max-chars / --offset 只影响本地截取与打印。"),
        "console" => PlanBuilder::new(sub).step(rpc(
            "debug.current",
            session.clone(),
            "读取采集快照里的控制台输出",
            None,
            Risk::ReadOnly,
        )),
        "pages" => PlanBuilder::new(sub).step(rpc(
            "debug.current",
            session.clone(),
            "读取采集快照里的页面上下文",
            None,
            Risk::ReadOnly,
        )),
        "performance" => PlanBuilder::new(sub).step(rpc(
            "debug.performance",
            session.clone(),
            &format!(
                "读取性能指标{}",
                if args.flags.enabled("insight") {
                    "，并在本地生成阈值结论"
                } else {
                    ""
                }
            ),
            None,
            Risk::ReadOnly,
        )),
        "aggregate" => PlanBuilder::new(sub).step(rpc(
            "debug.current",
            session.clone(),
            "读取采集快照并在本地按接口聚合（--slow-ms 为阈值）",
            None,
            Risk::ReadOnly,
        )),
        "operations" => {
            let mut params = JsValue::object(Vec::<(String, JsValue)>::new());
            if let Some(limit) = int_of(args, "limit") {
                params.insert("limit", JsValue::Number(limit));
            }
            if let Some(since) = text_of(args, "since") {
                params.insert("since", s(since));
            }
            PlanBuilder::new(sub)
                .step(rpc(
                    "operations.list",
                    params,
                    "列出最近 RPC 操作审计",
                    None,
                    Risk::ReadOnly,
                ))
                .note("执行路径还会额外尝试 debug.current 来统计时间窗内请求数（只读，失败不影响结果）。")
        }
        "operation" => {
            let mut builder = PlanBuilder::new(sub).step(rpc(
                "operations.get",
                object(vec![("id", s(id.clone()))]),
                "读取单条操作审计记录",
                Some(target("operation", "id", s(id.clone()))),
                Risk::ReadOnly,
            ));
            if args.flags.enabled("with-requests") {
                builder = builder.step(rpc(
                    "debug.current",
                    session.clone(),
                    "按时间窗把采集到的请求标到该操作上",
                    None,
                    Risk::ReadOnly,
                ));
            }
            builder
        }
        "coverage" => PlanBuilder::new(sub).step(rpc(
            "debug.coverage",
            session.clone(),
            "评估采集覆盖度与缺口根因",
            None,
            Risk::ReadOnly,
        )),
        "duplicates" => PlanBuilder::new(sub).step(rpc(
            "debug.current",
            session.clone(),
            "读取采集快照并在本地聚簇重复请求",
            None,
            Risk::ReadOnly,
        )),
        "fetch_probe" => {
            let ms = int_of(args, "ms");
            let mut params = session.clone();
            if let Some(ms) = ms {
                params.insert("ms", JsValue::Number(ms));
            }
            let window = ms.unwrap_or(1500.0);
            PlanBuilder::new(sub)
                .step(rpc(
                    "debug.fetch_probe",
                    params,
                    &format!(
                        "短暂挂起页面 fetch 看谁在发请求（会暂停页面请求 {}ms）",
                        bb_trace::js::format_number(window)
                    ),
                    None,
                    Risk::BrowserMutation,
                ))
                .warning("fetch_probe 会真实暂停页面 fetch 一段时间，期间页面请求会变慢。")
        }
        "capabilities" => PlanBuilder::new(sub).step(rpc(
            "debug.capabilities",
            session.clone(),
            "查询扩展支持哪些 debug 动作/parts",
            None,
            Risk::ReadOnly,
        )),
        "pin" | "unpin" => PlanBuilder::new(sub).step(rpc(
            "debug.pin",
            with_session(vec![
                ("id", s(id.clone())),
                ("pinned", JsValue::Bool(sub == "pin")),
            ]),
            &format!(
                "{} {id}",
                if sub == "pin" {
                    "钉住"
                } else {
                    "取消钉住"
                }
            ),
            Some(target("request", "id", s(id.clone()))),
            Risk::BrowserMutation,
        )),
        "pinned" => PlanBuilder::new(sub).step(rpc(
            "debug.pinned",
            session.clone(),
            "列出钉住的请求",
            None,
            Risk::ReadOnly,
        )),
        "activity" => {
            let mut params = session.clone();
            if let Some(limit) = int_of(args, "limit") {
                params.insert("limit", JsValue::Number(limit));
            }
            PlanBuilder::new(sub).step(rpc(
                "operations.list",
                params,
                "列出调试/操作记录",
                None,
                Risk::ReadOnly,
            ))
        }
        "rule_add" => {
            let rule_file = absolute(&text_of(args, "rule-file").unwrap_or_default());
            let inline = text_of(args, "rule");
            let rule_value = if !rule_file.is_empty() {
                format!("(来自 {})", basename(&rule_file))
            } else {
                inline.unwrap_or_default()
            };
            let mut builder = PlanBuilder::new(sub).optional(local(
                "read",
                "读取规则定义 JSON",
                vec![rule_file.clone()],
                None,
                Risk::ReadOnly,
            ));
            builder = builder.step(rpc(
                "debug.rule_add",
                with_session(vec![("rule", s(rule_value))]),
                "添加一条请求拦截规则",
                None,
                Risk::BrowserMutation,
            ));
            if !rule_file.is_empty() {
                builder.warning(format!(
                    "规则内容取自 {rule_file}，dry-run 不读取文件；真实执行会先校验 JSON。"
                ))
            } else {
                builder.warning(
                    "规则会立即对当前标签页生效（fulfill/block/modify），先确认 urlPattern 范围。",
                )
            }
        }
        "rule_enable" | "rule_disable" | "rule_remove" => PlanBuilder::new(sub).step(rpc(
            &format!("debug.{sub}"),
            with_session(vec![(
                "id",
                JsValue::Number(js_number(&JsValue::String(id.clone()))),
            )]),
            &format!("{sub} 规则 {id}"),
            Some(target("rule", "id", s(id.clone()))),
            Risk::BrowserMutation,
        )),
        "rule_list" => PlanBuilder::new(sub).step(rpc(
            "debug.rule_list",
            session.clone(),
            "列出当前拦截规则",
            None,
            Risk::ReadOnly,
        )),
        "rule_clear" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.rule_clear",
                session.clone(),
                "清空全部拦截规则",
                None,
                Risk::BrowserMutation,
            ))
            .warning("rule_clear 会删除全部规则，无法撤销。"),
        "rule_export" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.rule_export",
                session.clone(),
                "读取当前规则快照",
                None,
                Risk::ReadOnly,
            ))
            .optional(local(
                "write",
                "把规则快照写成 JSON",
                vec![output.clone()],
                output_target(),
                Risk::LocalWrite,
            )),
        "rule_import" => PlanBuilder::new(sub)
            .optional(local(
                "read",
                "读取规则快照 JSON",
                vec![file.clone()],
                None,
                Risk::ReadOnly,
            ))
            .step(rpc(
                "debug.rule_import",
                with_session(vec![("rules", s(format!("(来自 {})", basename(&file))))]),
                "导入规则（替换当前规则集）",
                None,
                Risk::BrowserMutation,
            ))
            .warning("rule_import 会替换当前规则集，先 rule_export 备份。"),
        "export" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.current",
                session.clone(),
                "读取当前采集快照",
                None,
                Risk::ReadOnly,
            ))
            .optional(local(
                "write",
                "把快照导出成 JSON",
                vec![output.clone()],
                output_target(),
                Risk::LocalWrite,
            )),
        "archives" => {
            let max = int_of(args, "max");
            let prune = args.flags.enabled("prune");
            let mut builder = PlanBuilder::new(sub).optional(local(
                "read",
                "扫描目录里的归档 JSON 并建立索引",
                vec![dir.clone()],
                dir_target(),
                Risk::ReadOnly,
            ));
            if prune || max.is_some() {
                let description = if prune {
                    "删除已过期的归档文件（--prune）".to_string()
                } else {
                    format!(
                        "只保留最新的 {} 条归档（--max）",
                        bb_trace::js::format_number(max.unwrap_or(0.0))
                    )
                };
                builder = builder.optional(local(
                    "delete",
                    &description,
                    vec![dir.clone()],
                    dir_target(),
                    Risk::LocalWrite,
                ));
            }
            if prune || max.is_some() {
                builder = builder.warning("--prune / --max 会删除归档文件，删除后无法恢复。");
            }
            builder
        }
        "archive" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.current",
                session.clone(),
                "读取当前采集快照",
                None,
                Risk::ReadOnly,
            ))
            .optional(local(
                "write",
                "写出带 coverage/gaps 的归档 JSON 并更新索引",
                vec![output.clone()],
                output_target(),
                Risk::LocalWrite,
            )),
        "query" => {
            let paths = if !dir.is_empty() {
                vec![dir.clone()]
            } else {
                vec![file.clone()]
            };
            PlanBuilder::new(sub)
                .optional(local(
                    "read",
                    if !dir.is_empty() {
                        "在目录里的归档中按条件查询请求"
                    } else {
                        "在单个归档里按条件查询请求"
                    },
                    paths,
                    None,
                    Risk::ReadOnly,
                ))
                .note("query 是纯离线查询：不发 RPC。")
        }
        "evidence" => {
            let mut builder = PlanBuilder::new(sub);
            if !file.is_empty() {
                builder = builder.optional(local(
                    "read",
                    "读取离线快照文件",
                    vec![file.clone()],
                    None,
                    Risk::ReadOnly,
                ));
            } else {
                builder = builder
                    .step(rpc(
                        "debug.current",
                        session.clone(),
                        "读取当前采集快照",
                        None,
                        Risk::ReadOnly,
                    ))
                    .step(rpc(
                        "operations.list",
                        with_session(vec![("limit", JsValue::Number(100.0))]),
                        "读取最近操作审计（用于关联证据）",
                        None,
                        Risk::ReadOnly,
                    ));
            }
            builder.optional(local(
                "write",
                "写出证据包 JSON",
                vec![output.clone()],
                output_target(),
                Risk::LocalWrite,
            ))
        }
        "analyze" => {
            let mut builder = PlanBuilder::new(sub);
            if !file.is_empty() {
                builder = builder.optional(local(
                    "read",
                    "离线分析归档/快照文件",
                    vec![file.clone()],
                    None,
                    Risk::ReadOnly,
                ));
            } else {
                builder = builder.step(rpc(
                    "debug.current",
                    session.clone(),
                    "读取当前采集快照后本地分析",
                    None,
                    Risk::ReadOnly,
                ));
            }
            builder
        }
        "journal" => PlanBuilder::new(sub)
            .step(rpc(
                "debug.current",
                session.clone(),
                "读取采集快照",
                None,
                Risk::ReadOnly,
            ))
            .step(rpc(
                "operations.list",
                with_session(vec![(
                    "limit",
                    JsValue::Number(int_of(args, "limit").unwrap_or(100.0)),
                )]),
                "读取操作审计（journal 的 operation 事件）",
                None,
                Risk::ReadOnly,
            ))
            .note("--merged 只在本地把两条时间线合并成带 elapsedMs 的时间轴。"),
        "replay" => PlanBuilder::new(sub)
            .step(rpc(
                "network.replay",
                with_session(vec![(
                    "id",
                    JsValue::Number(js_number(&JsValue::String(id.clone()))),
                )]),
                &format!("重放请求 {id}（会真实修改服务端数据）"),
                Some(target("request", "id", s(id.clone()))),
                Risk::BrowserMutation,
            ))
            .warning("replay 发的是新请求，可能改变服务端状态；先看清请求再决定。"),
        "history" => PlanBuilder::new(sub).step(rpc(
            "debug.history",
            session.clone(),
            "列出最近的采集历史",
            None,
            Risk::ReadOnly,
        )),
        _ => return None,
    };
    Some(plan.build(args))
}

/// Render the dry-run envelope payload (`dryRunResult`).
pub fn result_value(plan: &DryPlan) -> JsValue {
    bb_trace::dryrun::dry_run_result(plan)
}

/// Human readable plan lines.
pub fn render(plan: &DryPlan) -> Vec<String> {
    bb_trace::dryrun::render_dry_run(plan)
}
