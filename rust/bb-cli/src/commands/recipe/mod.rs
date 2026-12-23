//! `recipe`：本地配方存储、人工审批、参数替换与回放编排。
//!
//! - 目录：`<home>/recipes`；
//! - `list` / `show` / `save`（--file）/ `rm` / `approve`（--confirm-human）/
//!    `draft`（--name/--session，从 `session.run_log` 生成草稿并落库）/
//!    `run`（审批闸门 → 参数替换 → 逐步 RPC → 报告落盘）；
//! - 审批语义：`approved:false` 草稿不能执行；approve 绑定 `stepsHash`、`contentHash`
//!    与 `expiresAt`，run 前重新计算并校验；只读配方免审批；
//! - 草稿规则：只映射**可回放且不依赖输入值**的步骤
//!    （navigate/reload/back/forward、click/hover/focus 的 selector/text/name），
//!    需要输入值的动作（fill/press/select/drag/wheel…）跳过并给出原因。
//!
//! 存储/审批类失败按业务失败处理（退出码 1），参数错误与人类闸门声明失败仍为退出码 2。

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::output;

const RECIPE_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_STEPS: usize = 100;
const RECIPE_USAGE: &str = "bridge recipe 需要子命令：list|show|save|draft|approve|run|rm";

/// 存储/审批类失败是业务失败（退出码 1），不是参数错误。
fn is_business_failure(code: &str) -> bool {
    matches!(
        code,
        "E_NOT_FOUND"
            | "E_BAD_JSON"
            | "E_BAD_ARG"
            | "E_RECIPE_NOT_APPROVED"
            | "E_RECIPE_EXPIRED"
            | "E_RECIPE_CHANGED"
            | "E_RECIPE_LOCKED"
            | "E_RECIPE_DRAFT_EMPTY"
    )
}

fn emit_business_failure(args: &Args, error: &ArgError) {
    if args.json {
        output::emit_arg_failure(Some("recipe"), error);
    } else {
        output::print_text_error(error.code, &error.message);
    }
}

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let sub = args
        .command_args()
        .first()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let dir = recipe_dir();
    let result = match sub.as_str() {
        "list" => list(args, &dir),
        "show" => show(args, &dir),
        "save" => save(args, &dir),
        "rm" => rm(args, &dir),
        "approve" => approve(args, &dir),
        "draft" => draft(args, &dir),
        "run" => run_recipe(args, &dir),
        "diff" => diff(args),
        "validate" => validate_command(args, &dir),
        other => {
            return Err(ArgError::with_code(
                "E_BAD_SUBCOMMAND",
                if other.is_empty() {
                    RECIPE_USAGE.to_string()
                } else {
                    format!("bridge recipe 没有子命令 \"{other}\"（{RECIPE_USAGE}）")
                },
            ))
        }
    };
    match result {
        Err(error) if is_business_failure(error.code) => {
            emit_business_failure(args, &error);
            Ok(1)
        }
        other => other,
    }
}

pub(crate) fn recipe_dir() -> PathBuf {
    bb_client::discovery::resolve_home().join("recipes")
}

pub(crate) fn sanitize_name(name: &str) -> Result<String, ArgError> {
    let safe: String = name
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    if safe.trim_matches('_').is_empty() {
        return Err(ArgError::new("recipe 名称不合法"));
    }
    Ok(safe)
}

pub(crate) fn recipe_path(dir: &Path, name: &str) -> Result<PathBuf, ArgError> {
    Ok(dir.join(format!("{}.json", sanitize_name(name)?)))
}

fn require_name(args: &Args) -> Result<String, ArgError> {
    args.flags
        .text("name")
        .map(str::to_string)
        .or_else(|| {
            args.command_args()
                .get(1)
                .map(|value| value.to_string())
                .filter(|value| !value.trim().is_empty())
        })
        .ok_or_else(|| ArgError::new("recipe 需要 <name>（或用 --name）"))
}

fn steps_hash(steps: &Value) -> String {
    crate::sha256::sha256_hex(serde_json::to_string(steps).unwrap_or_default().as_bytes())
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<(), ArgError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| ArgError::new(format!("创建 recipe 目录失败：{error}")))?;
    }
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
    let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&temp, text)
        .and_then(|_| std::fs::rename(&temp, path))
        .map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            ArgError::new(format!("写 recipe 失败：{error}"))
        })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

fn list(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension().and_then(|value| value.to_str()) == Some("json")
                        && !path
                            .file_name()
                            .and_then(|value| value.to_str())
                            .map(|name| {
                                name.ends_with(".run.json") || name.ends_with(".report.json")
                            })
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let recipes: Vec<Value> = files
        .iter()
        .map(|path| {
            let name = path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_string();
            match std::fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            {
                Some(json) => json!({
                    "name": name,
                    "title": json.get("name").and_then(Value::as_str).unwrap_or(""),
                    "steps": json.get("steps").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
                    "version": json.get("version").and_then(Value::as_u64).unwrap_or(1),
                    "approved": json.get("approved").and_then(Value::as_bool).unwrap_or(false),
                    "file": path.display().to_string(),
                    "broken": false,
                }),
                None => json!({
                    "name": name, "title": "(损坏)", "steps": 0, "version": 1,
                    "approved": false, "file": path.display().to_string(), "broken": true,
                }),
            }
        })
        .collect();
    if args.json {
        output::emit_list_success(
            "recipe",
            "list",
            &json!({"ok": true, "result": {"dir": dir.display().to_string(), "recipes": recipes}}),
            None,
        );
    } else if !args.quiet {
        if recipes.is_empty() {
            println!("没有 recipe（目录 {}）", dir.display());
        } else {
            let rows: Vec<Vec<String>> = recipes
                .iter()
                .map(|row| {
                    vec![
                        row["name"].as_str().unwrap_or("?").to_string(),
                        row["title"].as_str().unwrap_or("").to_string(),
                        row["steps"].to_string(),
                        row["file"].as_str().unwrap_or("").to_string(),
                    ]
                })
                .collect();
            println!(
                "{}",
                crate::format::render_table(&["name", "title", "steps", "file"], &rows)
            );
        }
    }
    Ok(0)
}

fn show(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let name = require_name(args)?;
    let path = recipe_path(dir, &name)?;
    let recipe = read_recipe(&path)?;
    if args.json {
        output::emit_page_success(
            "recipe",
            &json!({"ok": true, "result": {"name": name, "recipe": recipe}}),
        );
    } else if !args.quiet {
        println!(
            "{}",
            serde_json::to_string_pretty(&recipe).unwrap_or_default()
        );
    }
    Ok(0)
}

pub(crate) fn read_recipe(path: &Path) -> Result<Value, ArgError> {
    let text = std::fs::read_to_string(path).map_err(|_| {
        ArgError::with_code("E_NOT_FOUND", format!("recipe 不存在：{}", path.display()))
    })?;
    serde_json::from_str(&text).map_err(|error| {
        ArgError::with_code("E_BAD_JSON", format!("recipe 不是合法 JSON：{error}"))
    })
}

/// 保存时推断模型版本：显式 `version` 优先；声明了 params/policy/safety 的配方记为 v2。
fn inferred_version(input: &Value) -> u64 {
    if let Some(version) = input.get("version").and_then(Value::as_u64) {
        return version;
    }
    let declares_v2 = ["params", "policy", "safety"]
        .iter()
        .any(|key| match input.get(*key) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(false)) => false,
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Number(number)) => number.as_f64() != Some(0.0),
            Some(_) => true,
        });
    if declares_v2 {
        2
    } else {
        1
    }
}

fn save(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let name = require_name(args)?;
    let Some(file) = args.flags.text("file") else {
        return Err(ArgError::new("recipe save 需要 --file <json>"));
    };
    let path = std::env::current_dir().unwrap_or_default().join(file);
    let text = std::fs::read_to_string(&path).map_err(|error| {
        ArgError::new(format!("读取 recipe 失败（{}）：{error}", path.display()))
    })?;
    let input: Value = serde_json::from_str(&text)
        .map_err(|error| ArgError::new(format!("recipe 不是合法 JSON：{error}")))?;
    let steps = input.get("steps").and_then(Value::as_array).cloned();
    let Some(steps) = steps.filter(|steps| !steps.is_empty()) else {
        return Err(ArgError::new("recipe 需要非空 steps 数组"));
    };
    let (errors, _warnings) = validate_steps(&steps);
    if let Some(first) = errors.first() {
        return Err(ArgError::with_code(
            "E_INVALID_PARAMS",
            format!("recipe 步骤不合法：{first}"),
        ));
    }
    let mut recipe = Map::new();
    recipe.insert(
        "name".to_string(),
        json!(input.get("name").and_then(Value::as_str).unwrap_or(&name)),
    );
    let version = inferred_version(&input);
    if version > 1 {
        recipe.insert("version".to_string(), json!(version));
    }
    recipe.insert("steps".to_string(), Value::Array(steps.clone()));
    if let Some(params) = input.get("params") {
        recipe.insert("params".to_string(), params.clone());
    }
    for key in ["policy", "safety", "source"] {
        if let Some(value) = input.get(key) {
            recipe.insert(key.to_string(), value.clone());
        }
    }
    if let Some(description) = input.get("description").and_then(Value::as_str) {
        recipe.insert("description".to_string(), json!(description));
    }
    if let Some(tags) = input.get("tags").cloned() {
        recipe.insert("tags".to_string(), tags);
    }
    recipe.insert("approved".to_string(), json!(false));
    recipe.insert("createdAt".to_string(), json!(now_ms()));
    recipe.insert("approvedAt".to_string(), Value::Null);
    recipe.insert("approver".to_string(), json!(""));
    recipe.insert("stepsHash".to_string(), Value::Null);
    let target = recipe_path(dir, &name)?;
    write_json_atomic(&target, &Value::Object(recipe))?;
    if args.json {
        output::emit_page_success(
            "recipe",
            &json!({"ok": true, "result": {"name": name, "file": target.display().to_string(), "count": steps.len()}}),
        );
    } else if !args.quiet {
        println!(
            "已保存 recipe：{}（{} 步，未审批）",
            target.display(),
            steps.len()
        );
    }
    Ok(0)
}

fn rm(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let name = require_name(args)?;
    let path = recipe_path(dir, &name)?;
    if !path.exists() {
        return Err(ArgError::with_code(
            "E_NOT_FOUND",
            format!("recipe 不存在：{}", path.display()),
        ));
    }
    std::fs::remove_file(&path)
        .map_err(|error| ArgError::new(format!("删除 recipe 失败：{error}")))?;
    if args.json {
        output::emit_page_success("recipe", &json!({"ok": true, "result": {"removed": name}}));
    } else if !args.quiet {
        println!("已删除 recipe：{name}");
    }
    Ok(0)
}

fn approve(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let name = require_name(args)?;
    if !args.flags.enabled("confirm-human") {
        return Err(ArgError::with_code(
            "E_HUMAN_GATE",
            "recipe approve 只能由人类执行：请加 --confirm-human",
        )
        .with_hint("先 bridge recipe show <name> 人工看步骤，再 bridge recipe approve <name> --confirm-human"));
    }
    let path = recipe_path(dir, &name)?;
    let mut recipe = read_recipe(&path)?;
    let approver = args
        .flags
        .text("by")
        .map(str::to_string)
        .or_else(|| std::env::var("USERNAME").ok())
        .unwrap_or_else(|| "human".to_string());
    let steps = recipe.get("steps").cloned().unwrap_or(json!([]));
    recipe["approved"] = json!(true);
    recipe["approvedAt"] = json!(now_ms());
    recipe["approver"] = json!(approver);
    recipe["approverHost"] = json!(std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default());
    recipe["stepsHash"] = json!(steps_hash(&steps));
    recipe["contentHash"] = json!(recipe_content_hash(&recipe));
    recipe["expiresAt"] = json!(now_ms() + RECIPE_TTL_MS);
    write_json_atomic(&path, &recipe)?;
    if args.json {
        output::emit_page_success(
            "recipe",
            &json!({"ok": true, "result": {"name": name, "approved": true, "approver": approver}}),
        );
    } else if !args.quiet {
        println!("已审批 recipe：{name}（by {approver}）");
    }
    Ok(0)
}

/// `recipe draft`：读 `session.run_log` → 草稿步骤（只保留可回放、不依赖输入值的动作）。
fn draft(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let name = args
        .flags
        .text("name")
        .map(str::to_string)
        .or_else(|| {
            args.command_args()
                .get(1)
                .map(|value| value.to_string())
                .filter(|value| !value.starts_with('-'))
        })
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            ArgError::new("用法：bridge recipe draft --name <name> --session <id> [--limit N]")
        })?;
    let session = args
        .flags
        .text("session")
        .map(str::to_string)
        .or_else(|| std::env::var("BB_SESSION").ok())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ArgError::new("recipe draft 需要 --session <id>"))?;
    let mut params = Map::new();
    params.insert("session".to_string(), json!(session));
    if let Some(limit) = args.flags.text("limit") {
        if let Ok(limit) = limit.trim().parse::<i64>() {
            params.insert("limit".to_string(), json!(limit));
        }
    }
    let body = match crate::rpc::call(
        "session.run_log",
        &Value::Object(params),
        args.timeout_ms()?,
    ) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("recipe", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("recipe", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    let max_steps = args
        .flags
        .text("max-steps")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(MAX_STEPS)
        .clamp(1, 200);
    let run_log = body
        .pointer("/result/entries")
        .or_else(|| body.pointer("/result/steps"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let drafted = draft_steps(&run_log, max_steps);
    if drafted.steps.is_empty() {
        return Err(ArgError::with_code(
            "E_RECIPE_DRAFT_EMPTY",
            format!(
                "run log 里没有可回放的步骤（需要 navigate/click/hover/focus 且目标可定位）；跳过：{}",
                serde_json::to_string(&drafted.skipped.iter().take(5).collect::<Vec<_>>())
                    .unwrap_or_default()
            ),
        ));
    }
    let source = json!({"sessionId": session, "runLogEntries": run_log.len()});
    let path = recipe_path(dir, &name)?;
    let recipe = json!({
        "name": name,
        "steps": drafted.steps,
        "params": [],
        "source": source,
        "approved": false,
        "createdAt": now_ms(),
        "approvedAt": null,
        "approver": "",
        "stepsHash": null,
    });
    write_json_atomic(&path, &recipe)?;
    if let Some(out) = args.flags.text("out") {
        let out_path = std::env::current_dir().unwrap_or_default().join(out);
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&json!({
                "name": name,
                "version": 1,
                "steps": recipe["steps"],
                "skipped": drafted.skipped,
                "humanGates": [],
            }))
            .unwrap_or_default()
        );
        // 输出文件：原子写 + 默认不覆盖（--overwrite 才覆盖）。
        crate::commands::common::write_out_noclobber(
            &out_path,
            &text,
            args.flags.enabled("overwrite"),
        )?;
    }
    if args.json {
        output::emit_page_success(
            "recipe",
            &json!({
                "ok": true,
                "result": {
                    "name": name,
                    "file": path.display().to_string(),
                    "version": 1,
                    "count": drafted.steps.len(),
                    "steps": drafted.steps,
                    "skipped": drafted.skipped,
                    "humanGates": [],
                    "warnings": drafted.warnings,
                    "source": source,
                }
            }),
        );
    } else if !args.quiet {
        println!(
            "已生成 recipe 草稿：{}（{} 步，模型 v1）",
            path.display(),
            drafted.steps.len()
        );
        for warning in &drafted.warnings {
            println!("  注意：{warning}");
        }
        if !drafted.skipped.is_empty() {
            println!(
                "  跳过 {} 步（取值/参数不在 run log 里）",
                drafted.skipped.len()
            );
        }
        println!("  审批：bridge recipe approve {name} --confirm-human");
    }
    Ok(0)
}

/// 只读（幂等）方法集合：整条配方都是这些方法时免审批。
fn is_read_only_method(method: &str) -> bool {
    matches!(
        method,
        "observe"
            | "read"
            | "view"
            | "get-html"
            | "snapshot"
            | "extract"
            | "extract.discover"
            | "extract.table"
            | "extract.list"
            | "actionable"
            | "console"
            | "network.list"
            | "network.detail"
            | "tab.list"
            | "window.list"
            | "session.list"
            | "session.run_log"
            | "session.control_status"
            | "status"
            | "browsers"
            | "refs.negotiate"
            | "wait-ms"
            | "wait-for-element"
            | "wait-for-navigation"
    )
}

fn recipe_is_safe(steps: &[Value]) -> bool {
    steps.iter().all(|step| {
        step.get("method")
            .and_then(Value::as_str)
            .map(is_read_only_method)
            .unwrap_or(false)
    })
}

/// 审批闸门：只读配方直接放行；风险配方按「未审批 → 过期 → 内容变更」顺序校验。
/// 返回 `(错误码, 消息)`，由调用方决定以业务失败收尾还是转成参数错误。
pub(crate) fn approval_gate(recipe: &Value) -> Result<(), (&'static str, String)> {
    let steps = recipe
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if recipe_is_safe(&steps) {
        return Ok(());
    }
    let approved = recipe.get("approved").and_then(Value::as_bool) == Some(true);
    let approved_at = recipe.get("approvedAt").and_then(Value::as_i64);
    let expires_at = recipe.get("expiresAt").and_then(Value::as_i64);
    let steps_hash = recipe.get("stepsHash").and_then(Value::as_str);
    if !approved || approved_at.is_none() || expires_at.is_none() || steps_hash.is_none() {
        return Err((
            "E_RECIPE_NOT_APPROVED",
            "recipe 未审批或审批字段不完整：请人类执行 bridge recipe approve <name> --confirm-human"
                .to_string(),
        ));
    }
    if now_ms() > expires_at.unwrap_or(0) {
        return Err((
            "E_RECIPE_EXPIRED",
            "recipe 审批已过期（24 小时），请重新审批：bridge recipe approve <name> --confirm-human"
                .to_string(),
        ));
    }
    if steps_hash != Some(recipe_steps_hash(&Value::Array(steps)).as_str()) {
        return Err((
            "E_RECIPE_CHANGED",
            "recipe 审批后内容已变更，请重新审批：bridge recipe approve <name> --confirm-human"
                .to_string(),
        ));
    }
    if let Some(content_hash) = recipe.get("contentHash").and_then(Value::as_str) {
        if !content_hash.is_empty() && content_hash != recipe_content_hash(recipe) {
            return Err((
                "E_RECIPE_CHANGED",
                "recipe 审批后参数/失败策略已变更，请重新审批".to_string(),
            ));
        }
    }
    Ok(())
}

/// 递归替换 `{{key}}`；缺失参数属于业务失败（`E_BAD_ARG`）。
fn substitute_params(
    value: &Value,
    params: &std::collections::HashMap<String, String>,
) -> Result<Value, ArgError> {
    match value {
        Value::String(text) => {
            let mut output = String::new();
            let mut rest = text.as_str();
            while let Some(start) = rest.find("{{") {
                output.push_str(&rest[..start]);
                let Some(end) = rest[start..].find("}}") else {
                    output.push_str(&rest[start..]);
                    rest = "";
                    break;
                };
                let key = rest[start + 2..start + end].trim();
                let Some(value) = params.get(key) else {
                    return Err(ArgError::with_code(
                        "E_BAD_ARG",
                        format!("recipe 缺少参数 {{{{{key}}}}}（用 --param {key}=值 传入）"),
                    ));
                };
                output.push_str(value);
                rest = &rest[start + end + 2..];
            }
            output.push_str(rest);
            Ok(Value::String(output))
        }
        Value::Array(items) => items
            .iter()
            .map(|item| substitute_params(item, params))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| substitute_params(item, params).map(|value| (key.clone(), value)))
            .collect::<Result<serde_json::Map<_, _>, _>>()
            .map(Value::Object),
        other => Ok(other.clone()),
    }
}

fn parse_param_flags(raw: &str) -> Result<std::collections::HashMap<String, String>, ArgError> {
    let mut params = std::collections::HashMap::new();
    for pair in raw.split(',') {
        let pair = pair.trim();
        if pair.is_empty() {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            return Err(ArgError::new(format!(
                "--param 需要 key=value 形式，收到 \"{pair}\""
            )));
        };
        params.insert(key.trim().to_string(), value.to_string());
    }
    Ok(params)
}

fn params_fingerprint(value: &Value) -> String {
    crate::sha256::sha256_hex(serde_json::to_string(value).unwrap_or_default().as_bytes())
}

fn recipe_steps_hash(steps: &Value) -> String {
    crate::sha256::sha256_hex(serde_json::to_string(steps).unwrap_or_default().as_bytes())
}

fn recipe_content_hash(recipe: &Value) -> String {
    recipe_steps_hash(&json!({
        "version": recipe.get("version").cloned().unwrap_or(json!(1)),
        "steps": recipe.get("steps").cloned().unwrap_or(json!([])),
        "params": recipe.get("params").cloned().unwrap_or(Value::Null),
        "policy": recipe.get("policy").cloned().unwrap_or(Value::Null),
        "safety": recipe.get("safety").cloned().unwrap_or(Value::Null),
    }))
}

/// `recipe run`：审批校验 → 步骤执行 → run marker/report（P7 本地引擎最小面）。
fn run_recipe(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let name = require_name(args)?;
    let path = recipe_path(dir, &name)?;
    let recipe = read_recipe(&path)?;
    let steps = recipe
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (errors, _warnings) = validate_steps(&steps);
    if let Some(first) = errors.first() {
        return Err(ArgError::with_code(
            "E_INVALID_PARAMS",
            format!("recipe 步骤不合法：{first}"),
        ));
    }
    let safe = recipe_is_safe(&steps);
    if let Err((code, message)) = approval_gate(&recipe) {
        return Err(ArgError::with_code(code, message));
    }
    let params = args
        .flags
        .text("param")
        .map(parse_param_flags)
        .transpose()?
        .unwrap_or_default();
    let steps = steps
        .iter()
        .map(|step| {
            let params_value = step.get("params").cloned().unwrap_or(json!({}));
            let mut next = step.clone();
            next["params"] = substitute_params(&params_value, &params)?;
            Ok(next)
        })
        .collect::<Result<Vec<Value>, ArgError>>()?;
    let fingerprint = params_fingerprint(&Value::Array(steps.clone()));
    let max_steps = recipe
        .pointer("/policy/maxSteps")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .or_else(|| {
            args.flags
                .text("max-steps")
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(steps.len())
        .clamp(1, 500);
    let steps: Vec<Value> = steps.into_iter().take(max_steps).collect();
    if args.flags.enabled("dry-run") {
        let result = json!({
            "name": name,
            "steps": steps,
            "count": steps.len(),
            "safe": safe,
            "approved": recipe.get("approved").and_then(Value::as_bool).unwrap_or(false),
        });
        if args.json {
            output::emit_page_success(
                "recipe",
                &json!({"ok": true, "dryRun": true, "result": result}),
            );
        } else if !args.quiet {
            println!(
                "recipe {name}：{} 步（{}）",
                steps.len(),
                if safe {
                    "只读，免审批"
                } else {
                    "需审批"
                }
            );
            for (index, step) in steps.iter().enumerate() {
                println!(
                    "  {}. {}{}",
                    index + 1,
                    step["method"].as_str().unwrap_or("?"),
                    if step["params"]
                        .as_object()
                        .map(|map| map.is_empty())
                        .unwrap_or(true)
                    {
                        String::new()
                    } else {
                        format!(
                            " {}",
                            serde_json::to_string(&step["params"]).unwrap_or_default()
                        )
                    }
                );
            }
        }
        return Ok(0);
    }
    // 运行锁：同一 recipe 不允许并发执行。
    std::fs::create_dir_all(dir).ok();
    let lock_path = dir.join(format!("{}.lock", sanitize_name(&name)?));
    if lock_path.exists() {
        return Err(ArgError::with_code(
            "E_RECIPE_LOCKED",
            format!("recipe {name} 正在运行（锁 {}）", lock_path.display()),
        ));
    }
    let _ = std::fs::write(&lock_path, std::process::id().to_string());
    struct LockGuard<'a>(&'a Path);
    impl Drop for LockGuard<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    let _guard = LockGuard(&lock_path);

    let marker_path = dir.join(format!("{}.run.json", sanitize_name(&name)?));
    let _ = write_json_atomic(
        &marker_path,
        &json!({
            "status": "running",
            "name": name,
            "steps": steps.len(),
            "paramsFingerprint": fingerprint,
            "at": now_ms(),
        }),
    );

    let session = args.flags.text("session").map(str::to_string);
    let timeout_ms = args.timeout_ms()?;
    let sync_enabled = args.flags.enabled("sync")
        || recipe
            .pointer("/policy/sync")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    // 同步模式：按段执行，每段先 observe + plan 预检，再发送段内步骤。
    let plan_enabled = sync_enabled;
    let segment_size = recipe
        .pointer("/policy/segmentSize")
        .and_then(Value::as_u64)
        .or_else(|| {
            args.flags
                .text("segment-size")
                .and_then(|value| value.trim().parse::<u64>().ok())
        })
        .unwrap_or(steps.len().max(1) as u64)
        .clamp(1, 500) as usize;
    let params_map = params.clone();
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    let mut failed_code: Option<String> = None;
    let mut retries_total = 0u64;
    let mut planned_segments = 0u64;
    let total = steps.len();
    'segments: for (segment_index, segment) in steps.chunks(segment_size).enumerate() {
        let base_index = segment_index * segment_size;
        if sync_enabled {
            // 段前同步：让 ref 集合与当前页面一致。
            sync_observe(&session, timeout_ms);
            if plan_enabled {
                if let Err((code, message)) = plan_segment(segment, &session, timeout_ms) {
                    // 漂移：重新同步后重试 plan（最多 2 次）。
                    let mut recovered = false;
                    if is_drift_code(&code) {
                        for _ in 0..2 {
                            retries_total += 1;
                            sync_observe(&session, timeout_ms);
                            if plan_segment(segment, &session, timeout_ms).is_ok() {
                                planned_segments += 1;
                                recovered = true;
                                break;
                            }
                        }
                    }
                    if !recovered {
                        results.push(json!({"index": base_index, "method": "plan", "ok": false,
                            "code": code, "message": message}));
                        failed_code = Some(code);
                        break 'segments;
                    }
                } else {
                    planned_segments += 1;
                }
            }
        }
        for (offset, step) in segment.iter().enumerate() {
            let index = base_index + offset;
            let method = step["method"].as_str().unwrap_or("");
            if let Some(when) = step.get("when") {
                match eval_when(when, &params_map) {
                    Ok(true) => {}
                    Ok(false) => {
                        skipped.push(json!({"index": index, "method": method, "reason": "when"}));
                        results.push(
                            json!({"index": index, "method": method, "ok": true, "skipped": true}),
                        );
                        continue;
                    }
                    Err(message) => {
                        results.push(json!({"index": index, "method": method, "ok": false,
                            "code": "E_INVALID_PARAMS", "message": message}));
                        failed_code = Some("E_INVALID_PARAMS".to_string());
                        break 'segments;
                    }
                }
            }
            let on_error = step
                .get("onError")
                .and_then(Value::as_str)
                .unwrap_or("stop");
            let retry_limit = if on_error == "retry" {
                step.get("retries")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .min(3)
            } else {
                0
            };
            let mut attempts = 0u64;
            loop {
                attempts += 1;
                let mut params_value = step["params"].clone();
                if let (Some(session), Some(map)) =
                    (session.as_deref(), params_value.as_object_mut())
                {
                    map.entry("session".to_string())
                        .or_insert_with(|| json!(session));
                }
                let started = std::time::Instant::now();
                let outcome = crate::rpc::call(method, &params_value, timeout_ms);
                let duration_ms = started.elapsed().as_millis() as u64;
                let failure: Option<(String, String)> = match outcome {
                    Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                        if let Some(expect) = step.get("expect") {
                            if let Err(message) = check_expect(expect, &body, duration_ms) {
                                results.push(json!({"index": index, "method": method, "ok": false,
                                    "code": "E_EXPECT_FAILED", "message": message,
                                    "durationMs": duration_ms, "attempts": attempts}));
                                failed_code = Some("E_EXPECT_FAILED".to_string());
                                break 'segments;
                            }
                        }
                        results.push(json!({"index": index, "method": method, "ok": true,
                            "durationMs": duration_ms, "attempts": attempts}));
                        None
                    }
                    Ok(body) => Some((
                        body.pointer("/error/code")
                            .and_then(Value::as_str)
                            .unwrap_or("E_INTERNAL")
                            .to_string(),
                        body.pointer("/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )),
                    Err(error) => Some(("E_DAEMON".to_string(), error.to_string())),
                };
                let Some((code, message)) = failure else {
                    break;
                };
                // 漂移恢复：页面在"未发送的步骤"前变动 → 重新 sync 后重试（最多 2 次）。
                let drift = sync_enabled && is_drift_code(&code) && attempts <= 2;
                let retry = drift || attempts <= retry_limit;
                if retry {
                    retries_total += 1;
                    if drift {
                        sync_observe(&session, timeout_ms);
                    }
                    continue;
                }
                results.push(json!({"index": index, "method": method, "ok": false,
                    "code": code, "message": message, "durationMs": duration_ms,
                    "attempts": attempts, "continued": on_error == "continue"}));
                if on_error == "continue" {
                    break;
                }
                failed_code = Some(code);
                break 'segments;
            }
        }
    }
    let completed = results
        .iter()
        .filter(|row| row["ok"].as_bool() == Some(true))
        .count();
    let ok = failed_code.is_none();
    let report_path = dir.join(format!("{}.report.json", sanitize_name(&name)?));
    let report = json!({
        "name": name,
        "at": now_ms(),
        "ok": ok,
        "completed": completed,
        "total": total,
        "steps": results,
        "skipped": skipped,
        "retries": retries_total,
        "sync": sync_enabled,
        "segments": planned_segments,
        "segmentSize": segment_size,
        "paramsFingerprint": fingerprint,
        "safe": safe,
    });
    let _ = write_json_atomic(&report_path, &report);
    let _ = write_json_atomic(
        &marker_path,
        &json!({
            "status": if ok { "done" } else { "failed" },
            "name": name,
            "completed": completed,
            "total": total,
            "at": now_ms(),
        }),
    );
    if args.json {
        output::emit_page_success("recipe", &json!({"ok": ok, "result": report}));
    } else if !args.quiet {
        println!("recipe {name}：完成 {completed}/{total}");
        for row in report["steps"].as_array().cloned().unwrap_or_default() {
            println!(
                "  {}. {} {}",
                row["index"].as_u64().unwrap_or(0) + 1,
                row["method"].as_str().unwrap_or("?"),
                if row["ok"].as_bool() == Some(true) {
                    "ok"
                } else {
                    row["code"].as_str().unwrap_or("FAILED")
                }
            );
        }
        if let Some(code) = &failed_code {
            println!("失败码：{code}（报告：{}）", report_path.display());
        }
    }
    Ok(if ok { 0 } else { 1 })
}

/// "页面在未发送步骤前变动"的可重试错误码集合。
fn is_drift_code(code: &str) -> bool {
    matches!(
        code,
        "ref_not_found"
            | "document_changed"
            | "cooperation_sync_required"
            | "control_context_invalid"
            | "target_unavailable"
            | "target_detached"
            | "target_moved"
            | "target_covered"
            | "target_hidden"
            | "input_not_ready"
            | "E_STALE_REF"
            | "E_OBSERVATION_STALE"
            | "E_CONTEXT_STALE"
            | "E_COOPERATION_STALE"
    )
}

/// 只读同步（`observe`）：失败不阻塞，仅用于刷新 ref/上下文。
fn sync_observe(session: &Option<String>, timeout_ms: u64) {
    if let Some(session) = session {
        let _ = crate::rpc::call(
            "observe",
            &json!({"session": session, "maxTokens": 2_000}),
            timeout_ms.min(5_000),
        );
    }
}

/// `when` 条件：支持 `always`、`param` + `equals`/`notEquals`/`exists`/`truthy`。
fn eval_when(
    when: &Value,
    params: &std::collections::HashMap<String, String>,
) -> Result<bool, String> {
    let Some(object) = when.as_object() else {
        return Err("when 必须是对象".to_string());
    };
    if let Some(always) = object.get("always").and_then(Value::as_bool) {
        return Ok(always);
    }
    let Some(param) = object.get("param").and_then(Value::as_str) else {
        return Err("when 需要 param 或 always".to_string());
    };
    let actual = params.get(param);
    if let Some(expected) = object.get("equals") {
        let expected = expected
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| expected.to_string());
        return Ok(actual.is_some_and(|value| value == &expected));
    }
    if let Some(expected) = object.get("notEquals") {
        let expected = expected
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| expected.to_string());
        return Ok(actual != Some(&expected));
    }
    if let Some(exists) = object.get("exists").and_then(Value::as_bool) {
        return Ok(actual.is_some() == exists);
    }
    if let Some(truthy) = object.get("truthy").and_then(Value::as_bool) {
        let value = actual.map(|value| value != "false" && value != "0" && !value.is_empty());
        return Ok(value.unwrap_or(false) == truthy);
    }
    Err("when 需要 equals/notEquals/exists/truthy 之一".to_string())
}

/// `expect`：对成功响应做校验（`ok`/`field`+`equals`/`resultContains`/`maxDurationMs`）。
fn check_expect(expect: &Value, body: &Value, duration_ms: u64) -> Result<(), String> {
    let Some(object) = expect.as_object() else {
        return Err("expect 必须是对象".to_string());
    };
    if let Some(expected_ok) = object.get("ok").and_then(Value::as_bool) {
        let actual_ok = body.get("ok").and_then(Value::as_bool) == Some(true);
        if actual_ok != expected_ok {
            return Err(format!("expect.ok 期望 {expected_ok}，实际 {actual_ok}"));
        }
    }
    if let Some(pointer) = object.get("field").and_then(Value::as_str) {
        let actual = body.pointer(pointer);
        if let Some(expected) = object.get("equals") {
            if actual != Some(expected) {
                return Err(format!(
                    "expect.field {pointer} 期望 {expected}，实际 {}",
                    actual.cloned().unwrap_or(Value::Null)
                ));
            }
        } else if actual.is_none() {
            return Err(format!("expect.field {pointer} 不存在"));
        }
    }
    if let Some(needle) = object.get("resultContains").and_then(Value::as_str) {
        let text = body
            .get("result")
            .map(|value| value.to_string())
            .unwrap_or_default();
        if !text.contains(needle) {
            return Err(format!("expect.resultContains 未命中：{needle}"));
        }
    }
    if let Some(max_ms) = object.get("maxDurationMs").and_then(Value::as_u64) {
        if duration_ms > max_ms {
            return Err(format!(
                "expect.maxDurationMs 超限：{duration_ms}ms > {max_ms}ms"
            ));
        }
    }
    Ok(())
}

/// 段预检：把整段步骤交给 daemon/扩展的 `plan` 方法。
fn plan_segment(
    steps: &[Value],
    session: &Option<String>,
    timeout_ms: u64,
) -> Result<(), (String, String)> {
    let mut params = json!({
        "steps": steps
            .iter()
            .map(|step| json!({
                "method": step.get("method").cloned().unwrap_or(Value::Null),
                "params": step.get("params").cloned().unwrap_or(json!({})),
            }))
            .collect::<Vec<_>>(),
    });
    if let Some(session) = session {
        params["session"] = json!(session);
    }
    let body = crate::rpc::call("plan", &params, timeout_ms.max(180_000));
    match body {
        Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => Ok(()),
        Ok(body) => Err((
            body.pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("E_PLAN_FAILED")
                .to_string(),
            body.pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )),
        Err(error) => Err(("E_DAEMON".to_string(), error.to_string())),
    }
}

pub struct Drafted {
    pub steps: Vec<Value>,
    pub skipped: Vec<Value>,
    pub warnings: Vec<String>,
}

/// 纯函数版草稿规则（便于单测）。
pub fn draft_steps(run_log: &[Value], max_steps: usize) -> Drafted {
    let mut steps = Vec::new();
    let mut skipped = Vec::new();
    let mut warnings = Vec::new();
    let max_steps = max_steps.clamp(1, 200);
    for (index, entry) in run_log.iter().enumerate() {
        if entry.get("ok").and_then(Value::as_bool) == Some(false) {
            skipped.push(json!({"index": index, "method": method_of(entry), "reason": "failed"}));
            continue;
        }
        if steps.len() >= max_steps {
            warnings.push(format!("步骤超过 {max_steps}，已截断"));
            break;
        }
        let method = method_of(entry);
        let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "navigate" {
            match method.as_str() {
                "navigate" => {
                    let origin = entry.get("origin").and_then(Value::as_str).unwrap_or("");
                    let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
                    if origin.is_empty() || path.is_empty() {
                        skipped.push(json!({"index": index, "method": method, "reason": "no_url"}));
                        continue;
                    }
                    steps.push(
                        json!({"method": "navigate", "params": {"url": format!("{origin}{path}")}}),
                    );
                }
                "reload" | "navigate-back" | "navigate-forward" => {
                    steps.push(json!({"method": method, "params": {}}));
                }
                _ => skipped.push(
                    json!({"index": index, "method": method, "reason": "unsupported_navigation"}),
                ),
            }
            continue;
        }
        if kind != "action" {
            skipped.push(json!({"index": index, "method": method, "reason": "not_action"}));
            continue;
        }
        match method.as_str() {
            "click" | "hover" | "focus" => {
                let target = entry.get("target");
                let mut params = Map::new();
                if let Some(selector) = target
                    .and_then(|value| value.get("selector"))
                    .and_then(Value::as_str)
                {
                    params.insert("selector".to_string(), json!(selector));
                } else if let Some(text) = target
                    .and_then(|value| value.get("text"))
                    .and_then(Value::as_str)
                {
                    params.insert("text".to_string(), json!(text));
                } else if let Some(name) = entry.get("name").and_then(Value::as_str) {
                    params.insert("text".to_string(), json!(name));
                }
                let revision = entry.get("revision").and_then(Value::as_i64);
                if let Some(revision) = revision {
                    params.insert("expectRevision".to_string(), json!(revision));
                }
                if params.is_empty() {
                    skipped.push(json!({"index": index, "method": method, "reason": "no_target"}));
                    continue;
                }
                steps.push(json!({"method": method, "params": Value::Object(params)}));
            }
            _ => skipped.push(
                json!({"index": index, "method": method, "reason": "input_values_not_recorded"}),
            ),
        }
    }
    Drafted {
        steps,
        skipped,
        warnings,
    }
}

fn method_of(entry: &Value) -> String {
    entry
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// `recipe diff <old> <new>`：
/// - 两个参数都能解析成 recipe（含 steps）→ 步骤级 diff（added/removed/changed/same）；
/// - 否则按 VOM 文本处理 → 行级 diff。
fn diff(args: &Args) -> Result<i32, ArgError> {
    let old_arg = args
        .command_args()
        .get(1)
        .map(|value| value.to_string())
        .filter(|value| !value.starts_with('-'));
    let new_arg = args
        .command_args()
        .get(2)
        .map(|value| value.to_string())
        .filter(|value| !value.starts_with('-'));
    let (Some(old_arg), Some(new_arg)) = (old_arg, new_arg) else {
        return Err(ArgError::new(
            "用法：bridge recipe diff <old.json|old.txt> <new.json|new.txt> [--json]",
        ));
    };
    let read = |value: &str| -> Result<String, ArgError> {
        let path = std::env::current_dir().unwrap_or_default().join(value);
        std::fs::read_to_string(&path)
            .map_err(|error| ArgError::new(format!("读取 {} 失败：{error}", path.display())))
    };
    let old_text = read(&old_arg)?;
    let new_text = read(&new_arg)?;
    let old_json = serde_json::from_str::<Value>(&old_text).ok();
    let new_json = serde_json::from_str::<Value>(&new_text).ok();
    let result = match (old_json, new_json) {
        (Some(old), Some(new))
            if old.get("steps").and_then(Value::as_array).is_some()
                || new.get("steps").and_then(Value::as_array).is_some() =>
        {
            recipe_steps_diff(&old, &new)
        }
        _ => {
            // 两边都像 VOM 文本 → 结构化树 diff；否则退回行级 diff。
            let old_vom = parse_vom(&old_text);
            let new_vom = parse_vom(&new_text);
            if old_vom.len() + new_vom.len() >= 2 {
                vom_structured_diff(&old_vom, &new_vom)
            } else {
                vom_text_diff(&old_text, &new_text)
            }
        }
    };
    if args.json {
        output::emit_page_success("recipe", &json!({"ok": true, "result": result}));
    } else if !args.quiet {
        println!(
            "diff {} ↔ {}：{}",
            old_arg,
            new_arg,
            result["kind"].as_str().unwrap_or("?")
        );
        let summary = &result["summary"];
        println!(
            "  新增 {} / 删除 {} / 变更 {} / 相同 {}",
            summary["added"], summary["removed"], summary["changed"], summary["same"]
        );
        for entry in result["details"].as_array().cloned().unwrap_or_default() {
            let kind = entry["change"].as_str().unwrap_or("");
            println!(
                "  [{kind}] {}",
                serde_json::to_string(&entry).unwrap_or_default()
            );
        }
    }
    Ok(0)
}

fn recipe_steps_diff(old: &Value, new: &Value) -> Value {
    let empty = Vec::new();
    let old_steps = old.get("steps").and_then(Value::as_array).unwrap_or(&empty);
    let new_steps = new.get("steps").and_then(Value::as_array).unwrap_or(&empty);
    let mut details = Vec::new();
    let mut added = 0;
    let mut removed = 0;
    let mut changed = 0;
    let mut same = 0;
    for index in 0..old_steps.len().max(new_steps.len()) {
        match (old_steps.get(index), new_steps.get(index)) {
            (None, Some(entry)) => {
                added += 1;
                details.push(json!({"index": index, "change": "added", "new": entry}));
            }
            (Some(entry), None) => {
                removed += 1;
                details.push(json!({"index": index, "change": "removed", "old": entry}));
            }
            (Some(left), Some(right)) => {
                let method_left = left.get("method").and_then(Value::as_str).unwrap_or("");
                let method_right = right.get("method").and_then(Value::as_str).unwrap_or("");
                if left == right {
                    same += 1;
                } else {
                    changed += 1;
                    details.push(json!({
                        "index": index,
                        "change": "changed",
                        "oldMethod": method_left,
                        "newMethod": method_right,
                        "old": left,
                        "new": right,
                    }));
                }
            }
            (None, None) => {}
        }
    }
    json!({
        "kind": "recipe",
        "summary": {"added": added, "removed": removed, "changed": changed, "same": same},
        "details": details.into_iter().take(50).collect::<Vec<_>>(),
    })
}

/// 解析后的 VOM 节点（页面观察文本：`- role "name" [@eN] [flags] value=...`）。
#[derive(Debug, Clone, PartialEq)]
struct VomNode {
    ref_id: Option<String>,
    role: String,
    name: String,
    value: Option<String>,
    flags: Vec<String>,
    depth: usize,
}

fn parse_vom(text: &str) -> Vec<VomNode> {
    let mut nodes = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("- ") else {
            continue;
        };
        let depth = line.len().saturating_sub(trimmed.len()) / 2;
        let mut rest = rest.trim();
        let role = rest.split_whitespace().next().unwrap_or("").to_string();
        if role.is_empty() {
            continue;
        }
        rest = rest[role.len()..].trim_start();
        // 名字：第一个双引号字符串
        let mut name = String::new();
        if let Some(start) = rest.find('"') {
            if let Some(end) = rest[start + 1..].find('"') {
                name = rest[start + 1..start + 1 + end].to_string();
            }
        }
        // ref：`[@eN]` 或 `[ref=@eN]`
        let mut ref_id = None;
        let mut flags = Vec::new();
        let mut cursor = 0;
        while let Some(open) = rest[cursor..].find('[') {
            let open = cursor + open;
            let Some(close) = rest[open..].find(']') else {
                break;
            };
            let close = open + close;
            let inner = rest[open + 1..close].trim();
            if let Some(value) = inner.strip_prefix("ref=") {
                ref_id = Some(value.trim().to_string());
            } else if inner.starts_with('@') {
                ref_id = Some(inner.to_string());
            } else if !inner.is_empty() {
                for flag in inner.split(',') {
                    let flag = flag.trim();
                    if !flag.is_empty() {
                        flags.push(flag.to_string());
                    }
                }
            }
            cursor = close + 1;
        }
        let value = rest.find("value=").map(|index| {
            let after = &rest[index + "value=".len()..];
            let after = after.trim_start();
            if let Some(stripped) = after.strip_prefix('"') {
                stripped.split('"').next().unwrap_or("").to_string()
            } else {
                after.split_whitespace().next().unwrap_or("").to_string()
            }
        });
        nodes.push(VomNode {
            ref_id,
            role,
            name,
            value,
            flags,
            depth,
        });
    }
    nodes
}

fn vom_structured_diff(old: &[VomNode], new: &[VomNode]) -> Value {
    use std::collections::HashMap;
    let mut details = Vec::new();
    let mut added = 0;
    let mut removed = 0;
    let mut changed = 0;
    let mut moved = 0;
    let mut same = 0;
    let mut new_by_ref: HashMap<&str, &VomNode> = HashMap::new();
    for node in new {
        if let Some(reference) = node.ref_id.as_deref() {
            new_by_ref.insert(reference, node);
        }
    }
    let mut old_refs = std::collections::HashSet::new();
    for node in old {
        let Some(reference) = node.ref_id.as_deref() else {
            continue;
        };
        old_refs.insert(reference);
        match new_by_ref.get(reference) {
            None => {
                removed += 1;
                details.push(json!({
                    "change": "removed", "ref": reference,
                    "role": node.role, "name": node.name,
                }));
            }
            Some(next) => {
                let mut fields = Vec::new();
                if next.role != node.role {
                    fields.push("role");
                }
                if next.name != node.name {
                    fields.push("name");
                }
                if next.value != node.value {
                    fields.push("value");
                }
                if next.flags != node.flags {
                    fields.push("flags");
                }
                if next.depth != node.depth {
                    moved += 1;
                    details.push(json!({
                        "change": "moved", "ref": reference,
                        "oldDepth": node.depth, "newDepth": next.depth,
                    }));
                } else if !fields.is_empty() {
                    changed += 1;
                    details.push(json!({
                        "change": "changed", "ref": reference,
                        "fields": fields, "old": node.name, "new": next.name,
                    }));
                } else {
                    same += 1;
                }
            }
        }
    }
    for node in new {
        if let Some(reference) = node.ref_id.as_deref() {
            if !old_refs.contains(reference) {
                added += 1;
                details.push(json!({
                    "change": "added", "ref": reference,
                    "role": node.role, "name": node.name,
                }));
            }
        }
    }
    // 无 ref 节点：按 role+name 顺序配对（不做移动判定）。
    let unref = |nodes: &[VomNode]| -> Vec<VomNode> {
        nodes
            .iter()
            .filter(|node| node.ref_id.is_none())
            .cloned()
            .collect()
    };
    let old_unref = unref(old);
    let new_unref = unref(new);
    for index in 0..old_unref.len().max(new_unref.len()) {
        match (old_unref.get(index), new_unref.get(index)) {
            (None, Some(node)) => {
                added += 1;
                details.push(json!({"change": "added", "role": node.role, "name": node.name}));
            }
            (Some(node), None) => {
                removed += 1;
                details.push(json!({"change": "removed", "role": node.role, "name": node.name}));
            }
            (Some(left), Some(right)) => {
                if left == right {
                    same += 1;
                } else if left.role == right.role && left.name == right.name {
                    changed += 1;
                    details.push(json!({
                        "change": "changed", "role": right.role, "name": right.name,
                        "oldFlags": left.flags, "newFlags": right.flags,
                    }));
                } else {
                    removed += 1;
                    added += 1;
                    details.push(json!({
                        "change": "changed", "role": right.role,
                        "oldRole": left.role, "oldName": left.name,
                        "newRole": right.role, "newName": right.name,
                    }));
                }
            }
            (None, None) => {}
        }
    }
    json!({
        "kind": "vom-structured",
        "summary": {
            "added": added, "removed": removed, "changed": changed,
            "moved": moved, "same": same,
        },
        "details": details.into_iter().take(50).collect::<Vec<_>>(),
    })
}

/// recipe 步骤模型校验：结构错误 → `E_INVALID_PARAMS`；可疑但不致命 → warnings。
fn validate_steps(steps: &[Value]) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if steps.is_empty() {
        errors.push("recipe 需要非空 steps 数组".to_string());
        return (errors, warnings);
    }
    for (index, step) in steps.iter().enumerate() {
        let Some(object) = step.as_object() else {
            errors.push(format!("#{} 不是对象", index + 1));
            continue;
        };
        let is_human = object.get("type").and_then(Value::as_str) == Some("human");
        if !is_human {
            match object.get("method").and_then(Value::as_str) {
                Some(method) if !method.trim().is_empty() => {
                    if !method.chars().all(|character| {
                        character.is_alphanumeric() || matches!(character, '.' | '_' | '-')
                    }) {
                        warnings.push(format!("#{} method 含非常规字符：{method}", index + 1));
                    }
                }
                _ => errors.push(format!("#{} 缺少 method（非空字符串）", index + 1)),
            }
        }
        if let Some(params) = object.get("params") {
            if !params.is_object() {
                errors.push(format!("#{} params 必须是对象", index + 1));
            }
        }
        if let Some(on_error) = object.get("onError") {
            match on_error.as_str() {
                Some("stop" | "continue" | "retry") => {}
                _ => errors.push(format!("#{} onError 只支持 stop|continue|retry", index + 1)),
            }
        }
        if let Some(expect) = object.get("expect") {
            if !expect.is_object() {
                errors.push(format!("#{} expect 必须是对象", index + 1));
            }
        }
        if let Some(when) = object.get("when") {
            if !when.is_object() {
                errors.push(format!("#{} when 必须是对象", index + 1));
            }
        }
        if let Some(retries) = object.get("retries") {
            if retries.as_u64().is_none_or(|value| value > 3) {
                errors.push(format!("#{} retries 必须是 0..=3 的整数", index + 1));
            }
        }
        for key in object.keys() {
            if !matches!(
                key.as_str(),
                "method"
                    | "params"
                    | "expect"
                    | "note"
                    | "when"
                    | "onError"
                    | "retries"
                    | "sync"
                    | "type"
                    | "reason"
            ) {
                warnings.push(format!("#{} 有未知字段：{key}", index + 1));
            }
        }
    }
    (errors, warnings)
}

fn validate_command(args: &Args, dir: &Path) -> Result<i32, ArgError> {
    let (recipe, source) = if let Some(file) = args.flags.text("file") {
        let path = std::env::current_dir().unwrap_or_default().join(file);
        let text = std::fs::read_to_string(&path)
            .map_err(|error| ArgError::new(format!("读取 {} 失败：{error}", path.display())))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| ArgError::new(format!("recipe 不是合法 JSON：{error}")))?;
        (value, path.display().to_string())
    } else {
        let name = require_name(args)?;
        let path = recipe_path(dir, &name)?;
        (read_recipe(&path)?, path.display().to_string())
    };
    let steps = recipe
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (errors, warnings) = validate_steps(&steps);
    let mut policy_warnings = Vec::new();
    if let Some(policy) = recipe.get("policy") {
        if !policy.is_object() {
            policy_warnings.push("policy 必须是对象（会被忽略）".to_string());
        } else if let Some(max_steps) = policy.get("maxSteps") {
            if max_steps.as_u64().unwrap_or(0) == 0 || max_steps.as_u64().is_none() {
                policy_warnings.push("policy.maxSteps 需要正整数".to_string());
            }
        }
    }
    let warnings: Vec<String> = warnings.into_iter().chain(policy_warnings).collect();
    let ok = errors.is_empty();
    let result = json!({
        "source": source,
        "ok": ok,
        "steps": steps.len(),
        "errors": errors,
        "warnings": warnings,
        "safe": recipe_is_safe(&steps),
    });
    if args.json {
        output::emit_page_success("recipe", &json!({"ok": ok, "result": result}));
    } else if !args.quiet {
        if ok {
            println!("recipe 校验通过（{} 步）", steps.len());
        } else {
            println!("recipe 校验失败：");
            for error in result["errors"].as_array().cloned().unwrap_or_default() {
                println!("  ✗ {}", error.as_str().unwrap_or(""));
            }
        }
        for warning in result["warnings"].as_array().cloned().unwrap_or_default() {
            println!("  ! {}", warning.as_str().unwrap_or(""));
        }
    }
    if !ok {
        return Err(ArgError::with_code(
            "E_INVALID_PARAMS",
            format!(
                "recipe 步骤不合法：{}",
                result["errors"]
                    .as_array()
                    .and_then(|rows| rows.first())
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            ),
        ));
    }
    Ok(0)
}

fn vom_text_diff(old: &str, new: &str) -> Value {
    use std::collections::HashMap;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for line in old.lines() {
        *counts.entry(line).or_insert(0) += 1;
    }
    let mut added_lines = Vec::new();
    let mut same = 0;
    for line in new.lines() {
        let slot = counts.entry(line).or_insert(0);
        if *slot > 0 {
            *slot -= 1;
            same += 1;
        } else {
            added_lines.push(line.to_string());
        }
    }
    let mut removed_lines: Vec<String> = counts
        .into_iter()
        .flat_map(|(line, count)| std::iter::repeat_n(line.to_string(), count))
        .collect();
    removed_lines.sort();
    json!({
        "kind": "vom",
        "summary": {
            "added": added_lines.len(),
            "removed": removed_lines.len(),
            "changed": 0,
            "same": same,
        },
        "details": added_lines
            .iter()
            .take(10)
            .map(|line| json!({"change": "added", "line": line}))
            .chain(
                removed_lines
                    .iter()
                    .take(10)
                    .map(|line| json!({"change": "removed", "line": line}))
            )
            .collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize_name("my recipe!").expect("name"), "my_recipe_");
        assert!(sanitize_name("!!!").is_err());
        let long = "a".repeat(100);
        assert_eq!(sanitize_name(&long).expect("long").len(), 60);
    }

    #[test]
    fn drafts_navigation_and_click_steps() {
        let run_log = vec![
            json!({"kind": "navigate", "method": "navigate", "origin": "https://example.test", "path": "/docs", "ok": true}),
            json!({"kind": "action", "method": "click", "target": {"selector": "#submit"}, "revision": 3, "ok": true}),
            json!({"kind": "action", "method": "fill", "target": {"selector": "#kw"}, "ok": true}),
            json!({"kind": "read", "method": "observe", "ok": true}),
            json!({"kind": "action", "method": "click", "ok": false}),
        ];
        let drafted = draft_steps(&run_log, 100);
        assert_eq!(drafted.steps.len(), 2, "{:?}", drafted.steps);
        assert_eq!(
            drafted.steps[0],
            json!({"method": "navigate", "params": {"url": "https://example.test/docs"}})
        );
        assert_eq!(drafted.steps[1]["method"], "click");
        assert_eq!(drafted.steps[1]["params"]["selector"], "#submit");
        assert_eq!(drafted.steps[1]["params"]["expectRevision"], 3);
        assert_eq!(drafted.skipped.len(), 3, "{:?}", drafted.skipped);
    }

    #[test]
    fn classifies_safe_and_risky_steps() {
        let safe = vec![
            json!({"method": "observe", "params": {}}),
            json!({"method": "read", "params": {}}),
        ];
        assert!(recipe_is_safe(&safe));
        let risky = vec![
            json!({"method": "observe", "params": {}}),
            json!({"method": "click", "params": {"selector": "#a"}}),
        ];
        assert!(!recipe_is_safe(&risky));
    }

    #[test]
    fn substitutes_params_and_reports_missing() {
        let mut params = std::collections::HashMap::new();
        params.insert("user".to_string(), "alice".to_string());
        let value = json!({"url": "https://example.test/{{user}}", "nested": ["{{user}}"]});
        let substituted = substitute_params(&value, &params).expect("substitute");
        assert_eq!(substituted["url"], "https://example.test/alice");
        assert_eq!(substituted["nested"][0], "alice");
        let missing = substitute_params(&json!({"x": "{{nope}}"}), &params).expect_err("missing");
        assert!(missing.message.contains("{{nope}}"), "{}", missing.message);
    }

    #[test]
    fn recipe_diff_reports_added_removed_changed() {
        let old = json!({"steps": [
            {"method": "navigate", "params": {"url": "https://a.test/"}},
            {"method": "click", "params": {"selector": "#a"}},
        ]});
        let new = json!({"steps": [
            {"method": "navigate", "params": {"url": "https://a.test/"}},
            {"method": "fill", "params": {"selector": "#b", "value": "x"}},
            {"method": "click", "params": {"selector": "#c"}},
        ]});
        let diff = recipe_steps_diff(&old, &new);
        assert_eq!(diff["kind"], "recipe");
        assert_eq!(diff["summary"]["same"], 1);
        assert_eq!(diff["summary"]["changed"], 1);
        assert_eq!(diff["summary"]["added"], 1);
        assert_eq!(diff["summary"]["removed"], 0);
    }

    #[test]
    fn vom_text_diff_counts_lines() {
        let old = "- button \"Save\"\n- textbox \"Name\"\n";
        let new = "- button \"Save\"\n- textbox \"Email\"\n";
        let diff = vom_text_diff(old, new);
        assert_eq!(diff["kind"], "vom");
        assert_eq!(diff["summary"]["same"], 1);
        assert_eq!(diff["summary"]["added"], 1);
        assert_eq!(diff["summary"]["removed"], 1);
    }

    #[test]
    fn vom_structured_diff_detects_ref_changes() {
        let old = "- button \"Save\" [@e1]\n  - textbox \"Name\" [@e2]\n- link \"Help\" [@e3]";
        let new = "- button \"Save\" [@e1]\n  - textbox \"Email\" [@e2]\n- link \"Docs\" [@e3]\n- button \"Cancel\" [@e4]";
        let diff = vom_structured_diff(&parse_vom(old), &parse_vom(new));
        assert_eq!(diff["kind"], "vom-structured");
        assert_eq!(diff["summary"]["same"], 1);
        assert_eq!(diff["summary"]["changed"], 2, "{diff}");
        assert_eq!(diff["summary"]["added"], 1);
        assert_eq!(diff["summary"]["removed"], 0);
    }

    #[test]
    fn vom_structured_diff_detects_move_and_remove() {
        // e2 从 depth=2（4 空格）移动到 depth=1（2 空格）
        let old = "- button \"A\" [@e1]\n    - textbox \"B\" [@e2]\n- link \"C\" [@e3]";
        let new = "- button \"A\" [@e1]\n- link \"C\" [@e3]\n  - textbox \"B\" [@e2]";
        let diff = vom_structured_diff(&parse_vom(old), &parse_vom(new));
        assert_eq!(diff["summary"]["moved"], 1, "{diff}");
        assert_eq!(diff["summary"]["same"], 2, "{diff}");
        let removed = vom_structured_diff(&parse_vom(old), &parse_vom("- button \"A\" [@e1]"));
        assert_eq!(removed["summary"]["removed"], 2, "{removed}");
    }

    #[test]
    fn validate_steps_reports_structure_errors_and_warnings() {
        let good = vec![json!({"method": "click", "params": {"selector": "#a"}})];
        assert!(validate_steps(&good).0.is_empty());
        let bad = vec![
            json!({"params": {}}),
            json!({"method": "click", "params": []}),
        ];
        let (errors, _warnings) = validate_steps(&bad);
        assert_eq!(errors.len(), 2, "{errors:?}");
        let warned = vec![json!({"method": "click", "params": {}, "foo": 1})];
        let (errors, warnings) = validate_steps(&warned);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(warnings.iter().any(|warning| warning.contains("foo")));
    }

    #[test]
    fn truncates_at_max_steps() {
        let run_log: Vec<Value> = (0..5)
            .map(|_| json!({"kind": "action", "method": "click", "target": {"selector": "#a"}, "ok": true}))
            .collect();
        let drafted = draft_steps(&run_log, 2);
        assert_eq!(drafted.steps.len(), 2);
        assert!(drafted
            .warnings
            .iter()
            .any(|warning| warning.contains("截断")));
    }

    fn approved_recipe() -> Value {
        let steps = json!([{"method": "click", "params": {"selector": "#go"}}]);
        let mut recipe = json!({
            "name": "risky",
            "steps": steps,
            "params": [],
            "approved": true,
            "approvedAt": now_ms(),
            "approver": "unit",
            "stepsHash": null,
            "expiresAt": now_ms() + RECIPE_TTL_MS,
        });
        recipe["stepsHash"] = json!(recipe_steps_hash(&recipe["steps"]));
        recipe["contentHash"] = json!(recipe_content_hash(&recipe));
        recipe
    }

    #[test]
    fn approval_gate_checks_approval_expiry_and_content() {
        let safe = json!({"steps": [{"method": "observe", "params": {}}]});
        assert!(approval_gate(&safe).is_ok(), "只读配方免审批");

        let unapproved = json!({"steps": [{"method": "click", "params": {}}]});
        assert_eq!(
            approval_gate(&unapproved).expect_err("未审批").0,
            "E_RECIPE_NOT_APPROVED"
        );

        let approved = approved_recipe();
        assert!(approval_gate(&approved).is_ok(), "审批字段完整且未过期");

        let mut expired = approved.clone();
        expired["expiresAt"] = json!(now_ms() - 1);
        assert_eq!(
            approval_gate(&expired).expect_err("过期").0,
            "E_RECIPE_EXPIRED"
        );

        let mut tampered = approved.clone();
        tampered["steps"]
            .as_array_mut()
            .expect("steps")
            .push(json!({"method": "click", "params": {"selector": "#other"}}));
        assert_eq!(
            approval_gate(&tampered).expect_err("步骤被篡改").0,
            "E_RECIPE_CHANGED"
        );

        let mut policy_changed = approved;
        policy_changed["policy"] = json!({"onError": "continue"});
        assert_eq!(
            approval_gate(&policy_changed).expect_err("策略被篡改").0,
            "E_RECIPE_CHANGED"
        );
    }
}

#[test]
fn expect_and_when_helpers() {
    use std::collections::HashMap;
    let mut params = HashMap::new();
    params.insert("mode".to_string(), "fast".to_string());
    assert_eq!(
        eval_when(&json!({"param": "mode", "equals": "fast"}), &params),
        Ok(true)
    );
    assert_eq!(
        eval_when(&json!({"param": "mode", "equals": "slow"}), &params),
        Ok(false)
    );
    assert_eq!(
        eval_when(&json!({"param": "missing", "exists": false}), &params),
        Ok(true)
    );
    assert!(eval_when(&json!({"param": "mode"}), &params).is_err());

    let body = json!({"ok": true, "result": {"text": "hello world"}});
    assert!(check_expect(&json!({"ok": true}), &body, 10).is_ok());
    assert!(check_expect(&json!({"resultContains": "hello"}), &body, 10).is_ok());
    assert!(check_expect(&json!({"resultContains": "nope"}), &body, 10).is_err());
    assert!(check_expect(
        &json!({"field": "/result/text", "equals": "hello world"}),
        &body,
        10
    )
    .is_ok());
    assert!(check_expect(&json!({"maxDurationMs": 5}), &body, 10).is_err());
    assert!(is_drift_code("document_changed"));
    assert!(is_drift_code("E_STALE_REF"));
    assert!(!is_drift_code("E_TIMEOUT"));
}
