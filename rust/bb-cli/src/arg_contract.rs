//! 参数契约层：在命令分派**之前**按 Node CLI 的参数声明做统一校验。
//!
//! 数据来源：`cli/lib/command-specs.mjs` → `rust/tools/gen-arg-contract-data.mjs` →
//! `src/arg-contract-data.json`（只读冻结）。判定顺序与 Node `validateInvocation` 一致：
//! 解析子命令 → 未知 flag → 位置参数数量 → 位置参数类型 → flag 取值类型 →
//! requires → exclusive → 自定义 checks。
//!
//! 错误一律是 [`ArgError`]（退出码 2），`code` 与 `message`/`hint`/`usage` 逐字取自 Node 的录制结果；
//! 人类输出与 JSON 信封由 `output.rs` 统一渲染（`--json` 时 `command` 用归一后的命令名）。
//!
//! 只校验 `COMMAND_SPECS` 覆盖的 16 个目标命令；其余命令（status/read/click/...）直接放行，
//! 未知命令仍由 `entry.rs` 的既有路径处理。`--help` / `--version` 已在 entry 的快路径返回。
//!
//! 两个与 Node 行为相关的细节：
//! - 子命令别名（`tab ls/rm/switch`、`wait`）先归一再校验；错误信封里的 `command` 也是归一后的名字。
//! - 会话 id 允许来自 `--session`、位置参数、`--session-scope`、`BB_SESSION`、
//!   `BB_SESSION_SCOPE`（Node 在启动时还会用 `DSH_SESSION_ID` 兜底 scope）。`session stop`
//!   在只有隐式会话来源时仍由命令层拒绝；这里复刻了该命令层的 `E_ARG_MISSING` 文案。
//!
//! 已知缺口：repeatable flag（`--file`/`--param`/`--find`）在解析层只保留最后一个值，
//! 与 Node 的数组语义不同；因此同一 flag 多次出现时只看最后一次（其余校验不受影响）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde_json::Value;

use crate::args::{parse_duration_ms, ArgError, Args, FlagMap, FlagValue};

/// 错误码（与 Node `ArgError` / `ContractError` 同名）。
pub const E_ARG_MISSING: &str = "E_ARG_MISSING";
/// 参数类型/取值非法。
pub const E_ARG_TYPE: &str = "E_ARG_TYPE";
/// 枚举外取值。
pub const E_ARG_ENUM: &str = "E_ARG_ENUM";
/// 互斥组合。
pub const E_ARG_CONFLICT: &str = "E_ARG_CONFLICT";
/// 依赖缺失。
pub const E_ARG_REQUIRES: &str = "E_ARG_REQUIRES";
/// 数值越界。
pub const E_ARG_RANGE: &str = "E_ARG_RANGE";
/// 多余位置参数。
pub const E_ARG_UNEXPECTED: &str = "E_ARG_UNEXPECTED";
/// 该子命令不支持的 flag。
pub const E_UNKNOWN_FLAG: &str = "E_UNKNOWN_FLAG";
/// 人工闸门。
pub const E_HUMAN_GATE: &str = "E_HUMAN_GATE";
/// 未知/缺少子命令。
pub const E_BAD_SUBCOMMAND: &str = "E_BAD_SUBCOMMAND";

const DATA_JSON: &str = include_str!("arg-contract-data.json");

// ---------------------------------------------------------------------------
// 冻结数据
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Data {
    global_flags: Vec<String>,
    command_aliases: BTreeMap<String, String>,
    tab_sub_aliases: BTreeMap<String, String>,
    commands: BTreeMap<String, Command>,
}

#[derive(Debug)]
struct Command {
    order: Vec<String>,
    /// 子命令名/别名 → 规范子命令名。
    aliases: BTreeMap<String, String>,
    subs: BTreeMap<String, Sub>,
}

#[derive(Debug)]
struct Sub {
    usage: String,
    offset: usize,
    positionals: Positionals,
    positional_kinds: Vec<PositionalKind>,
    flags: Vec<FlagDef>,
    requires: Vec<RequireRule>,
    exclusive: Vec<ExclusiveRule>,
    checks: Vec<String>,
}

#[derive(Debug)]
struct Positionals {
    min: usize,
    max: usize,
    labels: Vec<String>,
    hint: Option<String>,
    extra_hint: Option<String>,
}

#[derive(Debug)]
struct PositionalKind {
    index: usize,
    kind: String,
    label: String,
}

#[derive(Debug)]
struct FlagDef {
    name: String,
    kind: String,
    min: Option<f64>,
    max: Option<f64>,
    values: Vec<String>,
    max_length: Option<usize>,
    min_ms: Option<f64>,
    schemes: Vec<String>,
}

#[derive(Debug)]
struct RequireRule {
    flag: String,
    requires: Vec<String>,
    hint: Option<String>,
}

#[derive(Debug)]
struct ExclusiveRule {
    flags: Vec<String>,
    hint: Option<String>,
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn strings_field(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn usize_field(value: &Value, key: &str) -> Option<usize> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .map(|number| number as usize)
}

fn f64_field(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

impl Data {
    fn parse(text: &str) -> Self {
        let root: Value = serde_json::from_str(text).expect("arg-contract-data.json 不是合法 JSON");
        let mut commands = BTreeMap::new();
        for (name, command_value) in root
            .get("commands")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
        {
            let mut subs = BTreeMap::new();
            let mut aliases = BTreeMap::new();
            for (sub_name, sub_value) in command_value
                .get("subs")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
            {
                aliases.insert(sub_name.clone(), sub_name.clone());
                for alias in strings_field(&sub_value, "aliases") {
                    aliases.insert(alias, sub_name.clone());
                }
                subs.insert(sub_name, parse_sub(&sub_value));
            }
            commands.insert(
                name,
                Command {
                    order: strings_field(&command_value, "order"),
                    aliases,
                    subs,
                },
            );
        }
        Self {
            global_flags: strings_field(&root, "globalFlags"),
            command_aliases: string_map(root.get("commandAliases")),
            tab_sub_aliases: string_map(root.get("tabSubAliases")),
            commands,
        }
    }
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|text| (key.clone(), text.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_sub(value: &Value) -> Sub {
    let positionals_value = value.get("positionals").cloned().unwrap_or(Value::Null);
    let positionals = Positionals {
        min: usize_field(&positionals_value, "min").unwrap_or(0),
        max: usize_field(&positionals_value, "max").unwrap_or(0),
        labels: strings_field(&positionals_value, "labels"),
        hint: string_field(&positionals_value, "hint"),
        extra_hint: string_field(&positionals_value, "extraHint"),
    };
    let positional_kinds = value
        .get("positionalKinds")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| PositionalKind {
                    index: usize_field(item, "index").unwrap_or(0),
                    kind: string_field(item, "kind").unwrap_or_default(),
                    label: string_field(item, "label").unwrap_or_else(|| "<arg>".to_string()),
                })
                .collect()
        })
        .unwrap_or_default();
    let flags = value
        .get("flags")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| FlagDef {
                    name: string_field(item, "name").unwrap_or_default(),
                    kind: string_field(item, "kind").unwrap_or_else(|| "string".to_string()),
                    min: f64_field(item, "min"),
                    max: f64_field(item, "max"),
                    values: strings_field(item, "values"),
                    max_length: usize_field(item, "maxLength"),
                    min_ms: f64_field(item, "minMs"),
                    schemes: strings_field(item, "schemes"),
                })
                .collect()
        })
        .unwrap_or_default();
    let requires = value
        .get("requires")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| RequireRule {
                    flag: string_field(item, "flag").unwrap_or_default(),
                    requires: strings_field(item, "requires"),
                    hint: string_field(item, "hint"),
                })
                .collect()
        })
        .unwrap_or_default();
    let exclusive = value
        .get("exclusive")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| ExclusiveRule {
                    flags: strings_field(item, "flags"),
                    hint: string_field(item, "hint"),
                })
                .collect()
        })
        .unwrap_or_default();
    Sub {
        usage: string_field(value, "usage").unwrap_or_default(),
        offset: usize_field(value, "offset").unwrap_or(0),
        positionals,
        positional_kinds,
        flags,
        requires,
        exclusive,
        checks: strings_field(value, "checks"),
    }
}

fn data() -> &'static Data {
    static DATA: LazyLock<Data> = LazyLock::new(|| Data::parse(DATA_JSON));
    &DATA
}

// ---------------------------------------------------------------------------
// 公开入口
// ---------------------------------------------------------------------------

/// 会话 id 的隐式来源（Node 在 `resolveSessionArg` 里读取；测试可显式构造，避免改进程环境）。
#[derive(Debug, Clone, Default)]
pub struct SessionEnv {
    /// `BB_SESSION`（非空且 trim 后非空时生效）。
    pub bb_session: Option<String>,
    /// `BB_SESSION_SCOPE`（Node 启动时若为空会用 `DSH_SESSION_ID` 兜底）。
    pub bb_session_scope: Option<String>,
    /// 宿主注入的 `DSH_SESSION_ID`。
    pub dsh_session_id: Option<String>,
}

impl SessionEnv {
    fn from_process() -> Self {
        Self {
            bb_session: std::env::var("BB_SESSION").ok(),
            bb_session_scope: std::env::var("BB_SESSION_SCOPE").ok(),
            dsh_session_id: std::env::var("DSH_SESSION_ID").ok(),
        }
    }

    fn session(&self) -> Option<String> {
        let raw = self.bb_session.as_deref()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    /// 与 Node main 的 `BB_SESSION_SCOPE ||= DSH_SESSION_ID` + `resolveSessionArg` 的判定一致：
    /// `BB_SESSION_SCOPE` 只要是非空字符串（即使全是空白）就不会被 DSH 兜底。
    fn scope(&self) -> Option<String> {
        if let Some(raw) = self.bb_session_scope.as_deref() {
            if !raw.is_empty() {
                let trimmed = raw.trim();
                return (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
        }
        let raw = self.dsh_session_id.as_deref()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}

/// 校验一次调用；仅对 `COMMAND_SPECS` 覆盖的命令生效，其余返回 `Ok(())`。
pub fn validate(args: &Args) -> Result<(), ArgError> {
    validate_with_env(args, &SessionEnv::from_process())
}

/// 带显式会话环境校验（单元测试用；生产代码走 [`validate`]）。
pub fn validate_with_env(args: &Args, env: &SessionEnv) -> Result<(), ArgError> {
    let data = data();
    let pos = normalized_positionals(args, data);
    let Some(command) = pos.first() else {
        return Ok(());
    };
    let Some(spec) = data.commands.get(command.as_str()) else {
        return Ok(());
    };
    let (sub_name, sub) = resolve_sub(spec, command, &pos)?;
    let usage = sub.usage.as_str();
    let label = if sub_name == "default" {
        format!("bridge {command}")
    } else {
        format!("bridge {command} {sub_name}")
    };
    let ctx = Ctx {
        command,
        sub: sub_name,
        usage,
        label: &label,
        env,
    };
    let allowed = allowed_flags(data, sub);

    // 顺序与 Node `validateInvocation` 保持一致。
    assert_allowed_flags(&args.flags, &allowed, &ctx)?;
    let args_slice = pos.get(sub.offset..).unwrap_or(&[]);
    assert_positionals(args_slice, &sub.positionals, &ctx)?;
    apply_positional_kinds(args_slice, &sub.positional_kinds, &ctx)?;
    validate_flag_values(&args.flags, &sub.flags, &ctx)?;
    assert_requires(&args.flags, &sub.requires, &ctx)?;
    assert_exclusive(&args.flags, &sub.exclusive, &ctx)?;
    for check in &sub.checks {
        run_check(check, &args.flags, &pos, &ctx)?;
    }
    Ok(())
}

/// `--json` 失败信封里的 `command`：Node 用归一后的 `pos[0]`（如 `wait` → `wait-for-element`）。
pub fn envelope_command(args: &Args) -> Option<String> {
    let data = data();
    let pos = normalized_positionals(args, data);
    pos.first().cloned()
}

/// 人类渲染前的错误副本：Node 在 `hint` 已包含 `usage` 时不再单独打印 `用法：` 行。
pub fn human_error(error: &ArgError) -> ArgError {
    let hint_contains_usage = match (error.hint.as_deref(), error.usage.as_deref()) {
        (Some(hint), Some(usage)) => hint.contains(usage),
        _ => false,
    };
    ArgError {
        code: error.code,
        message: error.message.clone(),
        hint: error.hint.clone(),
        usage: if hint_contains_usage {
            None
        } else {
            error.usage.clone()
        },
    }
}

fn normalized_positionals(args: &Args, data: &Data) -> Vec<String> {
    let mut pos = args.positionals.clone();
    if let Some(first) = pos.first_mut() {
        if let Some(mapped) = data.command_aliases.get(first.as_str()) {
            *first = mapped.clone();
        }
        if first == "tab" {
            if let Some(second) = pos.get_mut(1) {
                if let Some(mapped) = data.tab_sub_aliases.get(second.as_str()) {
                    *second = mapped.clone();
                }
            }
        }
    }
    pos
}

fn resolve_sub<'a>(
    spec: &'a Command,
    command: &str,
    pos: &[String],
) -> Result<(&'a str, &'a Sub), ArgError> {
    let requested = pos.get(1).filter(|value| !value.is_empty());
    if let Some(requested) = requested {
        if let Some(name) = spec.aliases.get(requested.as_str()) {
            if let Some(sub) = spec.subs.get(name) {
                return Ok((name.as_str(), sub));
            }
        }
    }
    if let Some(sub) = spec.subs.get("default") {
        return Ok(("default", sub));
    }
    let order = spec.order.join("|");
    let usage = format!("bridge {command} <子命令>");
    match requested {
        Some(requested) => Err(arg_error(
            E_BAD_SUBCOMMAND,
            format!("bridge {command} 没有子命令 \"{requested}\""),
            Some(format!(
                "可用子命令：{order}。用 bridge help {command} 查看用法。"
            )),
            Some(usage),
        )),
        None => Err(arg_error(
            E_BAD_SUBCOMMAND,
            format!("bridge {command} 需要子命令：{order}"),
            Some(format!(
                "用法：bridge {command} <子命令>；用 bridge help {command} 查看每个子命令的参数。"
            )),
            Some(usage),
        )),
    }
}

// ---------------------------------------------------------------------------
// 校验上下文与基础构造
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    command: &'a str,
    sub: &'a str,
    usage: &'a str,
    label: &'a str,
    env: &'a SessionEnv,
}

fn arg_error(
    code: &'static str,
    message: impl Into<String>,
    hint: Option<String>,
    usage: Option<String>,
) -> ArgError {
    let mut error = ArgError::with_code(code, message);
    error.hint = hint;
    error.usage = usage;
    error
}

fn usage_suffix(usage: &str) -> String {
    format!("\n  用法：{usage}")
}

fn allowed_flags(data: &Data, sub: &Sub) -> BTreeSet<String> {
    let mut allowed: BTreeSet<String> = data.global_flags.iter().cloned().collect();
    for flag in &sub.flags {
        allowed.insert(flag.name.clone());
    }
    allowed
}

fn is_set(flags: &FlagMap, name: &str) -> bool {
    flags.enabled(name)
}

/// Node `String(flags[name])` 的等价物：文本原样；布尔 true/false 转成 `"true"` / `"false"`。
fn value_text(flags: &FlagMap, name: &str) -> String {
    match flags.get(name) {
        Some(FlagValue::Text(text)) => text.clone(),
        Some(FlagValue::Switch(true)) => "true".to_string(),
        Some(FlagValue::Switch(false)) => "false".to_string(),
        None => String::new(),
    }
}

fn js_number_text(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e21 {
        if value >= i128::MIN as f64 && value <= i128::MAX as f64 {
            return format!("{}", value as i128);
        }
    }
    format!("{value}")
}

fn is_all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_integer_text(text: &str) -> bool {
    let body = text.strip_prefix('-').unwrap_or(text);
    is_all_digits(body)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn strip_angle(label: &str) -> &str {
    let head = label.strip_prefix('<').unwrap_or(label);
    head.strip_suffix('>').unwrap_or(head)
}

// ---------------------------------------------------------------------------
// 1. 未知 flag
// ---------------------------------------------------------------------------

fn assert_allowed_flags(
    flags: &FlagMap,
    allowed: &BTreeSet<String>,
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    let unknown: Vec<&str> = flags
        .names()
        .filter(|name| !allowed.contains(*name))
        .collect();
    let Some(name) = unknown.first().copied() else {
        return Ok(());
    };
    let allowed_list: String = allowed
        .iter()
        .map(|flag| format!("--{flag}"))
        .collect::<Vec<_>>()
        .join(" ");
    let message = format!("`--{name}` 不是 bridge {} 支持的参数", ctx.label);
    let hint = format!(
        "去掉 `--{name}`，或换用 bridge help {} 查看该命令支持的参数。\n  可用参数：{allowed_list}",
        ctx.command
    );
    Err(arg_error(
        E_UNKNOWN_FLAG,
        message,
        Some(hint),
        Some(ctx.usage.to_string()),
    ))
}

// ---------------------------------------------------------------------------
// 2. 位置参数数量
// ---------------------------------------------------------------------------

fn assert_positionals(
    args: &[String],
    definition: &Positionals,
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    if args.len() < definition.min {
        let missing = definition
            .labels
            .get(args.len()..definition.min)
            .map(|labels| labels.join(" "))
            .unwrap_or_default();
        let hint = format!(
            "{}{}",
            definition.hint.clone().unwrap_or_else(|| format!(
                "按用法补上位置参数；bridge help {} 有示例。",
                ctx.command
            )),
            usage_suffix(ctx.usage)
        );
        return Err(arg_error(
            E_ARG_MISSING,
            format!("缺少参数 {missing}"),
            Some(hint),
            Some(ctx.usage.to_string()),
        ));
    }
    if args.len() > definition.max {
        let extra = args
            .get(definition.max..)
            .map(|items| items.join(" "))
            .unwrap_or_default();
        let hint = format!(
            "{}{}",
            definition
                .extra_hint
                .clone()
                .unwrap_or_else(|| format!("该子命令最多接受 {} 个位置参数。", definition.max)),
            usage_suffix(ctx.usage)
        );
        return Err(arg_error(
            E_ARG_UNEXPECTED,
            format!("多余的参数：{extra}"),
            Some(hint),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. 位置参数类型
// ---------------------------------------------------------------------------

fn apply_positional_kinds(
    args: &[String],
    kinds: &[PositionalKind],
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    for rule in kinds {
        let Some(value) = args.get(rule.index) else {
            continue;
        };
        check_positional(value, &rule.kind, &rule.label, ctx)?;
    }
    Ok(())
}

fn check_positional(value: &str, kind: &str, label: &str, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let suffix = usage_suffix(ctx.usage);
    match kind {
        "tab-id" => {
            if !is_all_digits(value) {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("{label} 需要整数 tabId，收到 \"{value}\""),
                    Some(format!(
                        "tabId 取自 bridge tab list；别名请先 tab alias。{suffix}"
                    )),
                    Some(ctx.usage.to_string()),
                ));
            }
            let number: f64 = value.parse().unwrap_or(0.0);
            if number < 1.0 {
                return Err(arg_error(
                    E_ARG_RANGE,
                    format!("{label} 需要 >= 1，收到 {value}"),
                    Some(format!("tabId 从 1 开始。{suffix}")),
                    Some(ctx.usage.to_string()),
                ));
            }
            return Ok(());
        }
        "int" | "ms" => {
            if !is_integer_text(value) {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("{label} 需要整数，收到 \"{value}\""),
                    Some(format!("按用法给整数。{suffix}")),
                    Some(ctx.usage.to_string()),
                ));
            }
            if kind == "ms" && value.parse::<f64>().is_ok_and(|number| number < 0.0) {
                return Err(arg_error(
                    E_ARG_RANGE,
                    format!("{label} 需要非负毫秒数，收到 {value}"),
                    Some(format!("给 0 或正数。{suffix}")),
                    Some(ctx.usage.to_string()),
                ));
            }
            return Ok(());
        }
        "url" => {
            let name = strip_angle(label);
            return check_value(
                name,
                value,
                &FlagDef {
                    name: name.to_string(),
                    kind: "url".to_string(),
                    min: None,
                    max: None,
                    values: Vec::new(),
                    max_length: None,
                    min_ms: None,
                    schemes: vec![
                        "http:".to_string(),
                        "https:".to_string(),
                        "file:".to_string(),
                        "about:".to_string(),
                    ],
                },
                ctx,
            );
        }
        "session-id" => {
            let name = strip_angle(label);
            return check_value(
                name,
                value,
                &FlagDef {
                    name: name.to_string(),
                    kind: "session-id".to_string(),
                    min: None,
                    max: None,
                    values: Vec::new(),
                    max_length: None,
                    min_ms: None,
                    schemes: Vec::new(),
                },
                ctx,
            );
        }
        "file" | "path" => {
            if value.is_empty() {
                return Err(arg_error(
                    E_ARG_MISSING,
                    format!("缺少参数 {label}"),
                    Some(format!("给一个文件路径。{suffix}")),
                    Some(ctx.usage.to_string()),
                ));
            }
            return Ok(());
        }
        "alias" => {
            return check_value(
                "alias",
                value,
                &FlagDef {
                    name: "alias".to_string(),
                    kind: "alias".to_string(),
                    min: None,
                    max: None,
                    values: Vec::new(),
                    max_length: None,
                    min_ms: None,
                    schemes: Vec::new(),
                },
                ctx,
            );
        }
        _ => {}
    }
    if value.is_empty() && kind != "optional-string" {
        return Err(arg_error(
            E_ARG_MISSING,
            format!("缺少参数 {label}"),
            Some(format!("按用法补上。{suffix}")),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. flag 取值类型
// ---------------------------------------------------------------------------

fn validate_flag_values(
    flags: &FlagMap,
    definitions: &[FlagDef],
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    for definition in definitions {
        if !is_set(flags, &definition.name) {
            continue;
        }
        let text = value_text(flags, &definition.name);
        check_value(&definition.name, &text, definition, ctx)?;
    }
    Ok(())
}

fn check_value(
    name: &str,
    text: &str,
    definition: &FlagDef,
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    let suffix = usage_suffix(ctx.usage);
    let usage = Some(ctx.usage.to_string());
    let fail_type = |message: String, hint: String| -> ArgError {
        arg_error(
            E_ARG_TYPE,
            message,
            Some(format!("{hint}{suffix}")),
            usage.clone(),
        )
    };
    match definition.kind.as_str() {
        "bool" => Ok(()),
        "string" => {
            if text.is_empty() {
                return Err(fail_type(
                    format!("`--{name}` 需要非空值"),
                    "按用法给一个具体值。".to_string(),
                ));
            }
            Ok(())
        }
        "name" => {
            let limit = definition.max_length.unwrap_or(80);
            if text.trim().is_empty() {
                return Err(fail_type(
                    format!("`--{name}` 需要非空值"),
                    "名字不能为空。".to_string(),
                ));
            }
            let length = utf16_len(text);
            if length > limit {
                return Err(arg_error(
                    E_ARG_RANGE,
                    format!("`--{name}` 最长 {limit} 个字符，收到 {length} 个"),
                    Some(format!("缩短到 {limit} 字符以内。{suffix}")),
                    usage,
                ));
            }
            Ok(())
        }
        "color" => {
            let valid = text.len() == 7
                && text.starts_with('#')
                && text[1..].bytes().all(|byte| byte.is_ascii_hexdigit());
            if !valid {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("`--{name}` 需要 #rrggbb 颜色，收到 \"{text}\""),
                    Some(format!("例如 --{name} \"#3b82f6\"。{suffix}")),
                    usage,
                ));
            }
            Ok(())
        }
        "int" | "tab-id" | "positive-int" => {
            if !is_integer_text(text) {
                return Err(fail_type(
                    format!("`--{name}` 需要整数，收到 \"{text}\""),
                    format!("例如 --{name} 3。"),
                ));
            }
            let value: f64 = text.parse().unwrap_or(f64::NAN);
            if definition.kind == "tab-id" && value < 1.0 {
                return Err(arg_error(
                    E_ARG_RANGE,
                    format!(
                        "`--{name}` 需要 ≥1 的 tabId，收到 {}",
                        js_number_text(value)
                    ),
                    Some(format!(
                        "tabId 取自 bridge tab list 或 session start 的结果。{suffix}"
                    )),
                    usage,
                ));
            }
            let min = definition
                .min
                .or_else(|| (definition.kind == "positive-int").then_some(1.0));
            if let Some(min) = min {
                if value < min {
                    return Err(arg_error(
                        E_ARG_RANGE,
                        format!(
                            "`--{name}` 必须 >= {}，收到 {}",
                            js_number_text(min),
                            js_number_text(value)
                        ),
                        Some(format!("按范围给值。{suffix}")),
                        usage,
                    ));
                }
            }
            if let Some(max) = definition.max {
                if value > max {
                    return Err(arg_error(
                        E_ARG_RANGE,
                        format!(
                            "`--{name}` 必须 <= {}，收到 {}",
                            js_number_text(max),
                            js_number_text(value)
                        ),
                        Some(format!("按范围给值。{suffix}")),
                        usage,
                    ));
                }
            }
            Ok(())
        }
        "duration" => {
            let parsed = match parse_duration_ms(text) {
                Ok(value) => value,
                Err(error) => {
                    return Err(fail_type(
                        format!("`--{name}` 时间格式非法：{}", error.message),
                        "用 500ms / 20s / 2m / 1h / 30d 这类写法。".to_string(),
                    ));
                }
            };
            let Some(ms) = parsed else {
                return Ok(());
            };
            if let Some(min_ms) = definition.min_ms {
                if (ms as f64) < min_ms {
                    return Err(arg_error(
                        E_ARG_RANGE,
                        format!(
                            "`--{name}` 必须 >= {}ms，收到 {ms}ms",
                            js_number_text(min_ms)
                        ),
                        Some(format!("按范围给值。{suffix}")),
                        usage,
                    ));
                }
            }
            Ok(())
        }
        "enum" => {
            if !definition.values.iter().any(|allowed| allowed == text) {
                return Err(arg_error(
                    E_ARG_ENUM,
                    format!(
                        "`--{name}` 只支持 {}，收到 \"{text}\"",
                        definition.values.join("|")
                    ),
                    Some(format!(
                        "改成 {} 之一。{suffix}",
                        definition.values.join(" / ")
                    )),
                    usage,
                ));
            }
            Ok(())
        }
        "url" => {
            let schemes: Vec<String> = if definition.schemes.is_empty() {
                vec!["http:".to_string(), "https:".to_string()]
            } else {
                definition.schemes.clone()
            };
            let allowed = url_allowed(text, &schemes);
            if !allowed {
                let names: Vec<String> = schemes
                    .iter()
                    .map(|scheme| scheme.trim_end_matches(':').to_string())
                    .collect();
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("`--{name}` 需要 {} URL，收到 \"{text}\"", names.join("/")),
                    Some(format!("例如 --{name} https://example.com/。{suffix}")),
                    usage,
                ));
            }
            Ok(())
        }
        "json" => {
            if parse_js_json(text).is_err() {
                let message = v8_json_error(text);
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("`--{name}` 不是合法 JSON：{message}"),
                    Some(format!("用单引号包住 JSON：--{name} '[...]'。")),
                    usage,
                ));
            }
            Ok(())
        }
        "key-value" => {
            let valid = text
                .as_bytes()
                .iter()
                .position(|byte| *byte == b'=')
                .is_some_and(|index| index > 0);
            if !valid {
                // Node 侧此分支把 hint 传成了字符串（未进入 extra），因此 JSON 里没有 hint/usage。
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("`--{name}` 需要 key=value，收到 \"{text}\""),
                    None,
                    None,
                ));
            }
            Ok(())
        }
        "last-segment" => {
            if text.ends_with('/') || text.ends_with('\\') {
                return Err(fail_type(
                    format!("`--{name}` 需要文件路径，收到目录 \"{text}\""),
                    "补上文件名。".to_string(),
                ));
            }
            Ok(())
        }
        "session-id" => {
            let valid = (1..=64).contains(&text.len())
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
            if !valid {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("sessionId 只能包含字母/数字/下划线/短横线，收到 \"{text}\""),
                    Some(format!("sessionId 取自 bridge session list。{suffix}")),
                    usage,
                ));
            }
            Ok(())
        }
        "tab-id-text" => {
            if !is_all_digits(text) {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("`{name}` 需要整数 tabId，收到 \"{text}\""),
                    Some(format!(
                        "tabId 取自 bridge tab list；也可以用 tab alias 设置别名。{suffix}"
                    )),
                    usage,
                ));
            }
            Ok(())
        }
        "alias" => {
            let whitespace = text.chars().any(char::is_whitespace);
            let length = utf16_len(text);
            if text.is_empty() || whitespace || length > 64 {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("alias 不能包含空白且最长 64 字符，收到 \"{text}\""),
                    Some(format!("例如 bridge tab alias 12 checkout。{suffix}")),
                    usage,
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// 5. 声明式依赖 / 互斥
// ---------------------------------------------------------------------------

fn assert_requires(flags: &FlagMap, rules: &[RequireRule], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    for rule in rules {
        if !is_set(flags, &rule.flag) {
            continue;
        }
        let missing: Vec<&str> = rule
            .requires
            .iter()
            .filter(|name| !is_set(flags, name))
            .map(String::as_str)
            .collect();
        if missing.is_empty() {
            continue;
        }
        let names = missing
            .iter()
            .map(|name| format!("`--{name}`"))
            .collect::<Vec<_>>()
            .join(" 或 ");
        // Node 的 `rule.hint || (... + usageSuffix)`：显式 hint 不追加 `用法：` 行。
        let hint = match &rule.hint {
            Some(hint) => hint.clone(),
            None => format!(
                "补上 {}。{}",
                missing
                    .iter()
                    .map(|name| format!("--{name}"))
                    .collect::<Vec<_>>()
                    .join(" / "),
                usage_suffix(ctx.usage)
            ),
        };
        return Err(arg_error(
            E_ARG_REQUIRES,
            format!("`--{}` 需要同时提供 {names}", rule.flag),
            Some(hint),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn assert_exclusive(
    flags: &FlagMap,
    groups: &[ExclusiveRule],
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    for group in groups {
        let present: Vec<&str> = group
            .flags
            .iter()
            .filter(|name| is_set(flags, name))
            .map(String::as_str)
            .collect();
        if present.len() <= 1 {
            continue;
        }
        let names = present
            .iter()
            .map(|name| format!("`--{name}`"))
            .collect::<Vec<_>>()
            .join("、");
        let hint = format!(
            "{}{}",
            group
                .hint
                .clone()
                .unwrap_or_else(|| "只保留一个，另一个删掉。".to_string()),
            usage_suffix(ctx.usage)
        );
        return Err(arg_error(
            E_ARG_CONFLICT,
            format!("以下参数互斥，只能给一个：{names}"),
            Some(hint),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn assert_absent(
    flags: &FlagMap,
    names: &[&str],
    hint: &str,
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    let present: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| is_set(flags, name))
        .collect();
    if present.is_empty() {
        return Ok(());
    }
    let joined = present
        .iter()
        .map(|name| format!("`--{name}`"))
        .collect::<Vec<_>>()
        .join("、");
    // Node 的 `context.hint || (... + usageSuffix)`：显式 hint 不追加 `用法：` 行。
    Err(arg_error(
        E_ARG_CONFLICT,
        format!("这些参数不能一起使用：{joined}"),
        Some(hint.to_string()),
        Some(ctx.usage.to_string()),
    ))
}

// ---------------------------------------------------------------------------
// 6. 自定义 checks（规则标识见 gen-arg-contract-data.mjs 的 CUSTOM_CHECKS）
// ---------------------------------------------------------------------------

fn run_check(check: &str, flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    match check {
        "controller" => controller_checks(flags, ctx),
        "request-id" => require_request_id(flags, ctx),
        "session-required" => {
            resolve_session(flags, pos, 2, Some("缺少会话 id"), ctx)?;
            Ok(())
        }
        "session-stop" => session_stop_check(flags, pos, ctx),
        "session-rebind-tab" => {
            if !is_set(flags, "tab") {
                return Err(arg_error(
                    E_ARG_MISSING,
                    "session rebind 需要 --tab <tabId>",
                    Some(format!("用法：{}", ctx.usage)),
                    Some(ctx.usage.to_string()),
                ));
            }
            Ok(())
        }
        "session-release-control-absent" => assert_absent(
            flags,
            &["lease", "to"],
            "释放控制权不需要 --lease/--to；认领才需要 --lease，转交用 session handoff。",
            ctx,
        ),
        "session-handoff" => session_handoff_check(flags, pos, ctx),
        "require-to-window" => require_flag(
            flags,
            "to-window",
            "tab move 需要 --to-window <windowId>",
            "窗口 id 来自 bridge tab list / session start 的 windowId。",
            ctx,
        ),
        "policy-at-least-one" => {
            if !["read-only", "keep-open", "allow-origins", "clear"]
                .iter()
                .any(|name| is_set(flags, name))
            {
                return Err(arg_error(
                    E_ARG_MISSING,
                    "tab policy 至少需要 --read-only / --keep-open / --allow-origins / --clear 之一",
                    Some(
                        "只查策略请用 bridge tab list --json（control 字段）；设置策略至少给一个开关。"
                            .to_string(),
                    ),
                    Some(ctx.usage.to_string()),
                ));
            }
            Ok(())
        }
        "plan-sources" => plan_sources_check(flags, pos, ctx),
        "plan-steps" => plan_steps_check(flags, ctx),
        "step-method" => step_method_check(flags, pos, ctx),
        "view-mode" => view_mode_check(flags, pos, ctx),
        "require-file" => require_flag(
            flags,
            "file",
            "recipe save 需要 --file <json>",
            "例如 bridge recipe save checkout --file recipe.json。",
            ctx,
        ),
        "recipe-draft" => recipe_draft_check(flags, pos, ctx),
        "human-gate" => {
            if !is_set(flags, "confirm-human") {
                return Err(arg_error(
                    E_HUMAN_GATE,
                    "recipe approve 只能由人类执行：请加 --confirm-human",
                    Some(
                        "先 bridge recipe show <name> 人工看过步骤，再 bridge recipe approve <name> --confirm-human。"
                            .to_string(),
                    ),
                    Some(ctx.usage.to_string()),
                ));
            }
            Ok(())
        }
        "open-checks" => open_checks(flags, pos, ctx),
        "extract-default" => extract_default_check(flags, ctx),
        "extract-discover" => assert_absent(
            flags,
            &[
                "format",
                "out",
                "csv-safe",
                "target",
                "cursor",
                "fields-json",
                "fields",
                "item-selector",
                "expect-revision",
            ],
            "discover 只列候选；导出请用 bridge extract --target <id>。",
            ctx,
        ),
        "extract-table" => extract_table_check(flags, pos, ctx),
        "extract-list" => extract_list_check(flags, ctx),
        "target-source" => require_target_source(flags, pos, 1, "wait-for-element", ctx),
        "control-json" => control_json_check(flags, ctx),
        "require-out" => require_out_check(flags, ctx),
        "require-out-dir" => require_flag(
            flags,
            "out-dir",
            "video split 需要 --out-dir <dir>",
            "例如 bridge video split demo.webm --out-dir parts。",
            ctx,
        ),
        "trace-file" => trace_file_check(flags, pos, ctx),
        "har-import" => har_import_check(flags, pos, ctx),
        "require-output" => require_flag(
            flags,
            "output",
            &format!("bridge debug {} 需要 --output <file>", ctx.sub),
            &format!("用法：{}", ctx.usage),
            ctx,
        ),
        "rule-add" => rule_add_check(flags, ctx),
        "rule-import" => rule_import_check(flags, pos, ctx),
        "archives-dir" => require_flag(
            flags,
            "dir",
            "debug archives 需要 --dir <dir>",
            "例如 bridge debug archives --dir out。",
            ctx,
        ),
        "debug-query" => debug_query_check(flags, ctx),
        other => {
            // 生成器保证规则标识都存在；未知标识说明数据与实现漂移，显式放行而不是静默误判。
            let _ = other;
            Ok(())
        }
    }
}

fn require_flag(
    flags: &FlagMap,
    flag: &str,
    message: &str,
    hint: &str,
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    if is_set(flags, flag) {
        return Ok(());
    }
    Err(arg_error(
        E_ARG_MISSING,
        message.to_string(),
        Some(hint.to_string()),
        Some(ctx.usage.to_string()),
    ))
}

fn require_request_id(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if is_set(flags, "request-id") {
        return Ok(());
    }
    Err(arg_error(
        E_ARG_MISSING,
        format!("session {} 需要 --request-id <token>", ctx.sub),
        Some(format!("用法：{}", ctx.usage)),
        Some(ctx.usage.to_string()),
    ))
}

fn controller_checks(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if !is_set(flags, "agent-name") {
        if is_set(flags, "project") || is_set(flags, "controller-color") {
            return Err(arg_error(
                E_ARG_REQUIRES,
                "`--project` / `--controller-color` 需要同时提供 `--agent-name`",
                Some("补上 --agent-name <名字>，或删掉 --project/--controller-color。".to_string()),
                Some(ctx.usage.to_string()),
            ));
        }
        return Ok(());
    }
    let name = value_text(flags, "agent-name");
    let project = is_set(flags, "project").then(|| value_text(flags, "project"));
    let color = is_set(flags, "controller-color").then(|| value_text(flags, "controller-color"));
    let label_valid = |text: &str, max: usize| {
        let trimmed = text.trim();
        !trimmed.is_empty()
            && text.chars().count() <= max
            && !text
                .chars()
                .any(|ch| ('\u{0}'..='\u{1f}').contains(&ch) || ('\u{7f}'..='\u{9f}').contains(&ch))
    };
    let color_valid = |text: &str| {
        text.len() == 7
            && text.starts_with('#')
            && text[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let valid = label_valid(&name, 80)
        && project
            .as_deref()
            .is_none_or(|project| label_valid(project, 120))
        && color.as_deref().is_none_or(color_valid);
    if !valid {
        return Err(arg_error(
            E_ARG_TYPE,
            "--agent-name/--project/--controller-color 不合法",
            Some("名称 1-80 字符，项目 1-120 字符，颜色 #rrggbb；不要包含控制字符。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

struct ResolvedSession {
    value: Option<String>,
}

/// Node `resolveSessionArg`：位置参数 → --session → --session-scope → BB_SESSION → scope。
fn resolve_session(
    flags: &FlagMap,
    pos: &[String],
    index: usize,
    required: Option<&str>,
    ctx: &Ctx<'_>,
) -> Result<Option<ResolvedSession>, ArgError> {
    let positional = pos.get(index).filter(|value| !value.is_empty());
    let from_flag = is_set(flags, "session")
        .then(|| value_text(flags, "session"))
        .filter(|value| !value.is_empty());
    if let Some(positional) = positional {
        if let Some(from_flag) = &from_flag {
            if from_flag != positional {
                return Err(arg_error(
                    E_ARG_CONFLICT,
                    format!(
                        "会话 id 给了两个不同值：位置参数 \"{positional}\" 与 --session \"{from_flag}\""
                    ),
                    Some(format!("只保留一个。{}", usage_suffix(ctx.usage))),
                    Some(ctx.usage.to_string()),
                ));
            }
        }
        return Ok(Some(ResolvedSession {
            value: Some(positional.clone()),
        }));
    }
    if let Some(from_flag) = from_flag {
        return Ok(Some(ResolvedSession {
            value: Some(from_flag),
        }));
    }
    if is_set(flags, "session-scope") {
        return Ok(Some(ResolvedSession { value: None }));
    }
    if let Some(session) = ctx.env.session() {
        return Ok(Some(ResolvedSession {
            value: Some(session),
        }));
    }
    if ctx.env.scope().is_some() {
        return Ok(Some(ResolvedSession { value: None }));
    }
    if let Some(label) = required {
        return Err(arg_error(
            E_ARG_MISSING,
            label,
            Some(format!(
                "补上 <sessionId> 或 --session <id>（bridge session list 可查）；只有一个会话时可省略。{}",
                usage_suffix(ctx.usage)
            )),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(None)
}

fn session_stop_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if is_set(flags, "all") {
        assert_absent(
            flags,
            &["session", "session-scope"],
            "--all 与指定会话互斥：bridge session stop --all。",
            ctx,
        )?;
        if pos.get(2).is_some() {
            return Err(arg_error(
                E_ARG_CONFLICT,
                "--all 不能再指定 <sessionId>",
                Some("去掉位置参数，或去掉 --all 只停一个会话。".to_string()),
                Some(ctx.usage.to_string()),
            ));
        }
        return Ok(());
    }
    resolve_session(flags, pos, 2, Some("缺少要停止的会话"), ctx)?;
    // Node 的 session stop 在参数层放行隐式会话来源后，命令层只认位置参数/--session；
    // 这里复刻其命令层错误（文案来自 cli/commands/session.mjs 的 buildStopPlan）。
    let explicit = pos.get(2).is_some_and(|value| !value.is_empty())
        || flags.text("session").is_some_and(|value| !value.is_empty());
    if !explicit {
        return Err(arg_error(
            E_ARG_MISSING,
            "缺少 sessionId（或使用 --all 停止全部）",
            Some("给出 sessionId，或用 --all 停止全部会话。".to_string()),
            Some(
                "bridge session stop <sessionId> [--keep] | bridge session stop --all".to_string(),
            ),
        ));
    }
    Ok(())
}

fn session_handoff_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let resolved = resolve_session(flags, pos, 2, Some("缺少会话 id"), ctx)?;
    if !is_set(flags, "to") && pos.get(3).is_none() {
        return Err(arg_error(
            E_ARG_MISSING,
            "session handoff 需要 --to <targetSessionId>",
            Some("用法：bridge session handoff a1b2 --to c3d4。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    let target = if is_set(flags, "to") {
        value_text(flags, "to")
    } else {
        pos.get(3).cloned().unwrap_or_default()
    };
    if let Some(resolved) = resolved {
        if let Some(source) = resolved.value {
            if source == target {
                return Err(arg_error(
                    E_ARG_CONFLICT,
                    "handoff 的来源与目标会话相同",
                    Some(
                        "--to 必须是同一 tab 上的另一个会话（bridge session list 可查）。"
                            .to_string(),
                    ),
                    Some(ctx.usage.to_string()),
                ));
            }
        }
    }
    Ok(())
}

fn require_target_source(
    flags: &FlagMap,
    pos: &[String],
    offset: usize,
    label: &str,
    ctx: &Ctx<'_>,
) -> Result<(), ArgError> {
    let positional = pos.get(offset).filter(|value| !value.is_empty());
    let sources: Vec<&str> = ["ref", "selector", "text", "stable-ref"]
        .into_iter()
        .filter(|name| is_set(flags, name))
        .collect();
    if sources.len() > 1 {
        return Err(arg_error(
            E_ARG_CONFLICT,
            "--ref、--selector、--text、--stable-ref 只能给一个",
            Some("保留一个目标来源；位置参数 <ref|selector> 也可以。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if positional.is_some() && !sources.is_empty() {
        let joined = sources
            .iter()
            .map(|name| format!("--{name}"))
            .collect::<Vec<_>>()
            .join("/");
        return Err(arg_error(
            E_ARG_CONFLICT,
            format!("位置参数目标与 {joined} 不能同时给"),
            Some(
                "二选一：位置参数 <ref|selector> 或 --ref/--selector/--text/--stable-ref。"
                    .to_string(),
            ),
            Some(ctx.usage.to_string()),
        ));
    }
    if positional.is_none() && sources.is_empty() {
        return Err(arg_error(
            E_ARG_MISSING,
            "缺少目标：<ref|selector> 或 --ref/--selector/--text/--stable-ref",
            Some(format!(
                "先 bridge observe 拿 @eN，再 bridge {label} @eN；也可以直接给 CSS selector。"
            )),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn control_json_check(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    for name in ["expect", "depends-on"] {
        if !is_set(flags, name) {
            continue;
        }
        let text = value_text(flags, name);
        let parsed = match parse_js_json(&text) {
            Ok(value) => value,
            Err(_) => {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("`--{name}` 不是合法 JSON：{}", v8_json_error(&text)),
                    Some(format!(
                        "用单引号包住数组，例如 --{name} '[{{\"kind\":\"ref\",\"ref\":\"@e1\"}}]'。"
                    )),
                    Some(ctx.usage.to_string()),
                ));
            }
        };
        if !parsed.is_array() {
            return Err(arg_error(
                E_ARG_TYPE,
                format!("`--{name}` 需要 JSON 数组（协议要求数组）"),
                Some(format!(
                    "例如 --{name} '[{{\"kind\":\"ref\",\"ref\":\"@e1\"}}]'。"
                )),
                Some(ctx.usage.to_string()),
            ));
        }
    }
    Ok(())
}

fn plan_sources_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let positional = pos.len().saturating_sub(1);
    let sources = [
        is_set(flags, "steps"),
        is_set(flags, "steps-file"),
        flags.enabled("stdin"),
        positional > 0,
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if sources != 1 {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "plan 需要 --steps / --steps-file / --stdin / -- <动作...> 四选一",
            Some("内联 JSON：bridge plan --steps '[{\"method\":\"click\",\"params\":{\"selector\":\"#a\"}}]'；简洁动作：bridge plan -- fill @e1 \"Ada\" click @e2；脚本：bridge plan --stdin。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

/// Node 的 plan 步骤形状校验在命令层（`cli/commands/plan.mjs`），Rust 在参数层提前做同一组检查，
/// 保证 `plan --steps []` 在 `--json` 下也返回带 hint/usage 的 `E_ARG_TYPE`（selftest 覆盖）。
fn plan_steps_check(flags: &FlagMap, _ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if !is_set(flags, "steps") {
        return Ok(());
    }
    let text = value_text(flags, "steps");
    let Ok(value) = parse_js_json(&text) else {
        // 非法 JSON 已由 check_value 报错；这里不再重复。
        return Ok(());
    };
    let usage = "bridge plan --steps <json>";
    let Some(steps) = value.as_array() else {
        return Err(arg_error(
            E_ARG_TYPE,
            "--steps 需要非空数组",
            Some(
                "示例：--steps '[{\"method\":\"click\",\"params\":{\"selector\":\"#a\"}}]'。"
                    .to_string(),
            ),
            Some(usage.to_string()),
        ));
    };
    if steps.is_empty() {
        return Err(arg_error(
            E_ARG_TYPE,
            "--steps 需要非空数组",
            Some(
                "示例：--steps '[{\"method\":\"click\",\"params\":{\"selector\":\"#a\"}}]'。"
                    .to_string(),
            ),
            Some(usage.to_string()),
        ));
    }
    let hint = "每一步形如 {\"method\":\"click\",\"params\":{...}}。";
    for (index, step) in steps.iter().enumerate() {
        let Some(object) = step.as_object() else {
            return Err(arg_error(
                E_ARG_TYPE,
                format!("第 {} 步不是对象", index + 1),
                Some(hint.to_string()),
                Some(usage.to_string()),
            ));
        };
        let method = object.get("method").or_else(|| object.get("action"));
        let valid = method
            .and_then(Value::as_str)
            .is_some_and(|method| !method.trim().is_empty());
        if !valid {
            return Err(arg_error(
                E_ARG_TYPE,
                format!("第 {} 步缺少 method", index + 1),
                Some(hint.to_string()),
                Some(usage.to_string()),
            ));
        }
    }
    Ok(())
}

fn step_method_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let method = if is_set(flags, "action") {
        value_text(flags, "action")
    } else if is_set(flags, "method") {
        value_text(flags, "method")
    } else {
        pos.get(1).cloned().unwrap_or_default()
    };
    let method = method.trim().to_string();
    if method.is_empty() {
        return Err(arg_error(
            E_ARG_MISSING,
            "step 需要 <method> 或 --action",
            Some(format!("用法：{}", ctx.usage)),
            Some(ctx.usage.to_string()),
        ));
    }
    let mut chars = method.chars();
    let valid = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'));
    if !valid {
        let preview: String = method.chars().take(8).collect();
        return Err(arg_error(
            E_ARG_TYPE,
            format!("步骤方法名不合法：{method}"),
            Some(format!(
                "方法名来自协议 catalog：bridge schema | findstr {preview}"
            )),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn view_mode_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let file_mode = pos.get(1).is_some_and(|value| !value.is_empty());
    if file_mode {
        assert_absent(
            flags,
            &["grep", "offset", "limit"],
            "文件模式用 --find/--start-line/--line-count；--grep/--offset/--limit 用于观察缓存模式。",
            ctx,
        )
    } else {
        assert_absent(
            flags,
            &["find", "start-line", "line-count"],
            "--find/--start-line/--line-count 需要文件参数：bridge view <file> --find <文本>。",
            ctx,
        )
    }
}

fn recipe_draft_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let name = if is_set(flags, "name") {
        value_text(flags, "name")
    } else {
        pos.get(2)
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_default()
    };
    if name.is_empty() {
        return Err(arg_error(
            E_ARG_MISSING,
            "recipe draft 需要 --name <name>",
            Some(format!("用法：{}", ctx.usage)),
            Some(ctx.usage.to_string()),
        ));
    }
    // Node 的 sessionRequired 忽略传入 label，统一用「缺少会话 id」；位置索引 99 取不到值。
    resolve_session(flags, pos, 99, Some("缺少会话 id"), ctx)?;
    Ok(())
}

fn open_checks(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let url_present = pos.get(1).is_some_and(|value| !value.is_empty());
    let wait = is_set(flags, "wait-for") || is_set(flags, "wait-not");
    if is_set(flags, "session") {
        return Err(arg_error(
            E_ARG_CONFLICT,
            "open 不能带 --session（它会新建会话）",
            Some("已有会话请直接 bridge navigate <url> --session <id>。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if is_set(flags, "timeout-ms") && !wait {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--timeout-ms 需要配合 --wait-for/--wait-not 使用",
            Some("加上 --wait-for <文本> 或 --wait-not <文本>。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if wait && !url_present {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--wait-for/--wait-not 需要 URL（open 会先导航再轮询）",
            Some(
                "补上 URL，例如 bridge open https://example.com/ --wait-for \"就绪\"。".to_string(),
            ),
            Some(ctx.usage.to_string()),
        ));
    }
    if is_set(flags, "observe") && !url_present {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--observe 需要 URL：bridge open <url> --observe",
            Some("补上 URL（例如 bridge open https://example.com/ --observe）。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if is_set(flags, "max-tokens") && !is_set(flags, "observe") && !wait {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--max-tokens 需要 --observe 或 --wait-for/--wait-not（它只影响 open 的观察预算）",
            Some("加上 --observe（或等待参数），或删掉 --max-tokens。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    controller_checks(flags, ctx)
}

fn extract_default_check(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let format = if is_set(flags, "format") {
        value_text(flags, "format")
    } else {
        "json".to_string()
    };
    if is_set(flags, "format") && format == "csv" && !is_set(flags, "out") {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--format csv 需要 --out <path>",
            Some(
                "例如 bridge extract --selector table --format csv --out people.csv。".to_string(),
            ),
            Some(ctx.usage.to_string()),
        ));
    }
    if is_set(flags, "out") && format != "csv" {
        return Err(arg_error(
            E_ARG_CONFLICT,
            "--out 只在 --format csv 下使用（JSON 输出走 stdout）",
            Some(
                "JSON 导出直接重定向：bridge extract --json > out.json；或加 --format csv。"
                    .to_string(),
            ),
            Some(ctx.usage.to_string()),
        ));
    }
    if is_set(flags, "csv-safe") && format != "csv" {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--csv-safe 只在 --format csv 下生效",
            Some("加上 --format csv --out <path>，或删掉 --csv-safe。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn extract_table_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if !is_set(flags, "target") {
        require_target_source(flags, pos, 2, "extract table", ctx)?;
    }
    let format = if is_set(flags, "format") {
        value_text(flags, "format")
    } else {
        "json".to_string()
    };
    if is_set(flags, "format") && format == "csv" && !is_set(flags, "out") {
        return Err(arg_error(
            E_ARG_REQUIRES,
            "--format csv 需要 --out <path>",
            Some(
                "例如 bridge extract table --target 1 --format csv --out people.csv。".to_string(),
            ),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn extract_list_check(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if is_set(flags, "item-selector") {
        let selector = value_text(flags, "item-selector");
        if selector.chars().any(char::is_whitespace) {
            return Err(arg_error(
                E_ARG_TYPE,
                "--item-selector 需要 CSS selector",
                Some("例如 --item-selector li。".to_string()),
                Some(ctx.usage.to_string()),
            ));
        }
    }
    if is_set(flags, "fields-json") {
        let text = value_text(flags, "fields-json");
        let parsed = match parse_js_json(&text) {
            Ok(value) => value,
            Err(_) => {
                return Err(arg_error(
                    E_ARG_TYPE,
                    format!("--fields-json 不是合法 JSON：{}", v8_json_error(&text)),
                    Some("例如 --fields-json '[{\"name\":\"text\"}]'。".to_string()),
                    Some(ctx.usage.to_string()),
                ));
            }
        };
        let array =
            parsed.is_array() || parsed.get("fields").is_some_and(|fields| fields.is_array());
        if !array {
            return Err(arg_error(
                E_ARG_TYPE,
                "--fields-json 需要数组或 {fields:[...]}",
                Some("例如 --fields-json '[{\"name\":\"text\"}]'。".to_string()),
                Some(ctx.usage.to_string()),
            ));
        }
    }
    Ok(())
}

fn trace_file_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let has_positional = pos.get(2).is_some_and(|value| !value.is_empty());
    if has_positional || is_set(flags, "file") {
        return Ok(());
    }
    Err(arg_error(
        E_ARG_MISSING,
        format!("trace {} 需要 <trace.json>", ctx.sub),
        Some(format!("例如 bridge trace {} trace.json。", ctx.sub)),
        Some(ctx.usage.to_string()),
    ))
}

fn har_import_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let has_positional = pos.get(2).is_some_and(|value| !value.is_empty());
    if !has_positional && !is_set(flags, "file") {
        return Err(arg_error(
            E_ARG_MISSING,
            "debug har-import 需要 <har.json>",
            Some("例如 bridge debug har-import net.har --output archive.json。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if !is_set(flags, "output") {
        return Err(arg_error(
            E_ARG_MISSING,
            "debug har-import 需要 --output <archive.json>",
            Some("例如 bridge debug har-import net.har --output archive.json。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn rule_add_check(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    if is_set(flags, "rule") && is_set(flags, "rule-file") {
        return Err(arg_error(
            E_ARG_CONFLICT,
            "--rule 与 --rule-file 只能给一个",
            Some("内联用 --rule '<json>'，文件用 --rule-file <file>。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if !is_set(flags, "rule") && !is_set(flags, "rule-file") {
        return Err(arg_error(
            E_ARG_MISSING,
            "debug rule_add 需要 --rule 或 --rule-file",
            Some(
                "例如 bridge debug rule_add --rule '{\"urlPattern\":\"*/api/*\",\"action\":\"block\"}'。"
                    .to_string(),
            ),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn rule_import_check(flags: &FlagMap, pos: &[String], ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let has_positional = pos.get(2).is_some_and(|value| !value.is_empty());
    if has_positional || is_set(flags, "file") {
        return Ok(());
    }
    Err(arg_error(
        E_ARG_MISSING,
        "debug rule_import 需要 --file <rules.json>",
        Some("例如 bridge debug rule_import --file rules.json。".to_string()),
        Some(ctx.usage.to_string()),
    ))
}

fn debug_query_check(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    // 位置参数由 assert_positionals（max=0）先拒绝；Node 的自定义位置检查因此不可达。
    if is_set(flags, "file") && is_set(flags, "dir") {
        return Err(arg_error(
            E_ARG_CONFLICT,
            "--file 与 --dir 只能给一个",
            Some("单文件用 --file，目录用 --dir。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    if !is_set(flags, "file") && !is_set(flags, "dir") {
        return Err(arg_error(
            E_ARG_MISSING,
            "debug query 需要 --file <archive.json> 或 --dir <dir>",
            Some("例如 bridge debug query --file debug-export.json --filter /api/。".to_string()),
            Some(ctx.usage.to_string()),
        ));
    }
    Ok(())
}

fn require_out_check(flags: &FlagMap, ctx: &Ctx<'_>) -> Result<(), ArgError> {
    let (message, hint) = match (ctx.command, ctx.sub) {
        ("video", "save") => (
            "video save 需要 --out <file>",
            "例如 bridge video save rec-a1b2 --out demo.webm。",
        ),
        ("video", "merge") => (
            "video merge 需要 --out <file>",
            "例如 bridge video merge a.webm b.webm --out merged.webm。",
        ),
        ("video", "trim") => (
            "video trim 需要 --out <file>",
            "例如 bridge video trim demo.webm --out clip.webm --end 5s。",
        ),
        ("longshot", "recover") => (
            "longshot recover 需要 --out <file>",
            "例如 bridge longshot recover ls-a1b2 --out shot.png。",
        ),
        _ => ("该命令需要 --out <file>", "补上 --out <file>。"),
    };
    require_flag(flags, "out", message, hint, ctx)
}

// ---------------------------------------------------------------------------
// JSON / URL 小工具（无新依赖）
// ---------------------------------------------------------------------------

fn parse_js_json(text: &str) -> Result<Value, ()> {
    serde_json::from_str::<Value>(text).map_err(|_| ())
}

/// 近似 V8 `JSON.parse` 的错误文案：常见单 token 输入逐字一致；结构性错误回退到通用 token 文案。
fn v8_json_error(text: &str) -> String {
    let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r']);
    if trimmed.is_empty() {
        return "Unexpected end of JSON input".to_string();
    }
    let first = trimmed.chars().next().unwrap_or_default();
    if matches!(first, 'n' | 't' | 'f') {
        let target = match first {
            'n' => "null",
            't' => "true",
            _ => "false",
        };
        let mut chars = trimmed.chars();
        for expected in target.chars() {
            match chars.next() {
                None => return "Unexpected end of JSON input".to_string(),
                Some(actual) if actual != expected => {
                    return format!("Unexpected token '{actual}', \"{text}\" is not valid JSON");
                }
                Some(_) => {}
            }
        }
        if chars.next().is_none() {
            return "Unexpected end of JSON input".to_string();
        }
        return trailing_json_error(text, utf16_len(&text[..text.len() - chars.as_str().len()]));
    }
    if text == "undefined" {
        return "\"undefined\" is not valid JSON".to_string();
    }
    if first == '-' {
        let rest = trimmed.strip_prefix('-').unwrap_or("");
        if !rest.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
            return format!(
                "No number after minus sign in JSON at position {} (line 1 column 2)",
                utf16_len(trimmed)
            );
        }
    }
    if first == '"' {
        return format!(
            "Unterminated string in JSON at position {} (line 1 column {})",
            utf16_len(trimmed),
            utf16_len(trimmed) + 1
        );
    }
    if first == '{' {
        let after = trimmed[1..].trim_start_matches([' ', '\t', '\n', '\r']);
        if !after.starts_with('"') && !after.starts_with('}') {
            return format!(
                "Expected property name or '}}' in JSON at position 1 (line 1 column 2)"
            );
        }
    }
    if first == '[' && trimmed[1..].trim().is_empty() {
        return "Unexpected end of JSON input".to_string();
    }
    format!("Unexpected token '{first}', \"{text}\" is not valid JSON")
}

fn trailing_json_error(text: &str, position: usize) -> String {
    let before = &text[..text
        .char_indices()
        .nth(position)
        .map(|(index, _)| index)
        .unwrap_or(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = position - before.rfind('\n').map(|index| index + 1).unwrap_or(0) + 1;
    format!(
        "Unexpected non-whitespace character after JSON at position {position} (line {line} column {column})"
    )
}

/// 只接受 Node `new URL(text)` 会接受且协议在允许列表内的写法。
fn url_allowed(text: &str, schemes: &[String]) -> bool {
    let trimmed = text.trim_matches(|ch: char| ch <= ' ');
    let cleaned: String = trimmed
        .chars()
        .filter(|ch| !matches!(ch, '\t' | '\n' | '\r'))
        .collect();
    let Some(colon) = cleaned.find(':') else {
        return false;
    };
    let scheme = &cleaned[..colon];
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    if !bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')) {
        return false;
    }
    let scheme = format!("{}:", scheme.to_ascii_lowercase());
    if !schemes
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&scheme))
    {
        return false;
    }
    let rest = &cleaned[colon + 1..];
    match scheme.as_str() {
        "http:" | "https:" | "ftp:" | "ws:" | "wss:" => {
            if let Some(after) = rest.strip_prefix("//") {
                let authority = after.split(['/', '?', '#']).next().unwrap_or("");
                if authority.is_empty() {
                    return false;
                }
                if authority.chars().any(|ch| ch <= ' ' || ch == '\\') {
                    return false;
                }
            } else if rest.is_empty() {
                return false;
            }
        }
        "file:" => {
            // file:///x、file://x、file:x 均可；file:// 也按可解析处理。
        }
        _ => {}
    }
    true
}

#[cfg(test)]
#[path = "arg_contract_tests.rs"]
mod tests;
