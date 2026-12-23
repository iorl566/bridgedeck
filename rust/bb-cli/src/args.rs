//! 参数解析：全局标志 + `status` / `read` / `click` 的命令标志。
//!
//! ## 与 Node CLI 的对齐点（`cli/main.mjs` 的 `parseArgs` + `cli/lib/args.mjs`）
//! - 参数错误 = **退出码 2**（业务/连接错误 = 退出码 1）；
//! - `--flag=value` 与 `--flag value` 等价；`--` 之后全部算位置参数；
//! - 布尔标志的 `--flag=false` / `--flag=0` 视为关闭（与 Node `BOOL_FLAGS` 一致）；
//! - **取值/范围/适用范围**放到命令模块校验（Node 也在 `cmd*` 里做），
//!    这样 `--json` 模式下参数错误信封能带上 `command` 字段（与 Node 逐字对齐）：
//!    解析阶段失败（未知选项/缺值）不带 command，命令执行阶段失败带 command。
//!
//! ## 已知但**未实现**的选项
//! 解析阶段接受（不报「未知选项」），执行前由命令模块用
//! [`E_UNSUPPORTED_CAPABILITY`] 明确拒绝，清单见 `lib.rs` 的「README 注释」。

/// 参数错误码（Node 侧 `ArgError` 默认落到 `E_ARG_USAGE`）。
pub const E_ARG_USAGE: &str = "E_ARG_USAGE";
/// 能力未实现码（与 Node 的能力拒绝码一致）。
pub const E_UNSUPPORTED_CAPABILITY: &str = "E_UNSUPPORTED_CAPABILITY";
/// 默认 RPC 超时（与 Node CLI `DEFAULT_TIMEOUT_MS` 一致）。
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

/// CLI 参数错误（退出码 2）。
#[derive(Debug)]
pub struct ArgError {
    /// 稳定错误码。
    pub code: &'static str,
    /// 人类可读消息（中文，与 Node CLI 文案一致）。
    pub message: String,
    /// 可选的 `提示` 行（Node `ArgError.hint`）。
    pub hint: Option<String>,
    /// 可选的 `用法` 行（Node `ArgError.usage`）。
    pub usage: Option<String>,
}

impl ArgError {
    /// 普通参数错误（`E_ARG_USAGE`）。
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: E_ARG_USAGE,
            message: message.into(),
            hint: None,
            usage: None,
        }
    }

    /// 带自定义错误码的参数错误（例如 Node 的 `E_BAD_SUBCOMMAND`）。
    pub fn with_code(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            usage: None,
        }
    }

    /// 能力未实现（`E_UNSUPPORTED_CAPABILITY`，仍是参数错误 → 退出码 2）。
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            code: E_UNSUPPORTED_CAPABILITY,
            message: message.into(),
            hint: None,
            usage: None,
        }
    }

    /// 附加 `提示` 行。
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// 附加 `用法` 行。
    pub fn with_usage(mut self, usage: impl Into<String>) -> Self {
        self.usage = Some(usage.into());
        self
    }
}

/// 一个标志的取值：布尔开关或字符串。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagValue {
    /// 布尔开关（`--all` / `--all=false`）。
    Switch(bool),
    /// 带值的选项（`--ref @e1` / `--ref=@e1`）。
    Text(String),
}

/// 按出现顺序保存的标志集合；同名标志后者覆盖前者（与 Node `flags[name] = value` 一致）。
#[derive(Debug, Default)]
pub struct FlagMap {
    entries: Vec<(&'static str, FlagValue)>,
}

impl FlagMap {
    fn set(&mut self, name: &'static str, value: FlagValue) {
        if let Some(slot) = self.entries.iter_mut().find(|(key, _)| *key == name) {
            slot.1 = value;
        } else {
            self.entries.push((name, value));
        }
    }

    /// 标志是否出现在 argv 里（不论取值）。
    pub fn is_set(&self, name: &str) -> bool {
        self.entries.iter().any(|(key, _)| *key == name)
    }

    /// 标志是否处于「生效」状态：开关要看真假，带值选项看是否出现。
    pub fn enabled(&self, name: &str) -> bool {
        match self.get(name) {
            Some(FlagValue::Switch(on)) => *on,
            Some(FlagValue::Text(_)) => true,
            None => false,
        }
    }

    /// 取字符串值（只有带值选项才有）。
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(FlagValue::Text(text)) => Some(text.as_str()),
            _ => None,
        }
    }

    /// 取原始值。
    pub fn get(&self, name: &str) -> Option<&FlagValue> {
        self.entries
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    /// 已出现的标志名（按出现顺序）。
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.entries.iter().map(|(name, _)| *name)
    }
}

/// 解析后的命令行。
#[derive(Debug, Default)]
pub struct Args {
    /// 输出单行 JSON（`--json`）。
    pub json: bool,
    /// 人类可读输出静默（`--quiet`）；不影响 `--json`。
    pub quiet: bool,
    /// `--help` / `-h`。
    pub help: bool,
    /// 位置参数（第 0 个是子命令）。
    pub positionals: Vec<String>,
    /// 所有已识别的标志。
    pub flags: FlagMap,
}

impl Args {
    /// 子命令名（位置参数第 0 个）。
    pub fn command(&self) -> Option<&str> {
        self.positionals.first().map(String::as_str)
    }

    /// 子命令之后的位置参数。
    pub fn command_args(&self) -> &[String] {
        self.positionals.get(1..).unwrap_or(&[])
    }

    /// `--timeout` 解析为毫秒；缺省/空串用 [`DEFAULT_TIMEOUT_MS`]。
    ///
    /// 与 Node `timeoutOf()` 一样是「用到时才解析」：非法格式在执行阶段报参数错误。
    pub fn timeout_ms(&self) -> Result<u64, ArgError> {
        match self.flags.text("timeout") {
            None => Ok(DEFAULT_TIMEOUT_MS),
            Some(text) => Ok(parse_duration_ms(text)?.unwrap_or(DEFAULT_TIMEOUT_MS)),
        }
    }
}

/// 全局标志集合：**冻结自 Node `cli/main.mjs`**（`protocol/cli-flags.json`）。
///
/// 为什么不再手写两份数组：`BOOL_FLAGS`/`VALUE_FLAGS` 在 Node 侧是**全局**判定，
/// 覆盖 133 个命令用到的 334 个标志名。手抄必然漏（漏了就把合法参数当「未知选项」），
/// 所以与 protocol 其它契约一样：从源里冻结、`--check` 防漂移、Rust 侧只读。
struct FlagSets {
    bools: std::collections::HashSet<&'static str>,
    values: std::collections::HashSet<&'static str>,
}

/// 解析阶段判「未知选项」时排除的集合（与 Node 同名集合一致；bool 优先）。
fn flag_sets() -> &'static FlagSets {
    static SETS: std::sync::LazyLock<FlagSets> = std::sync::LazyLock::new(|| {
        let raw: serde_json::Value =
            serde_json::from_str(include_str!("../../../protocol/cli-flags.json"))
                .expect("冻结的 protocol/cli-flags.json 损坏");
        let names = |key: &str| -> std::collections::HashSet<&'static str> {
            raw.get(key)
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(|name| &*Box::leak(name.to_string().into_boxed_str()))
                        .collect()
                })
                .unwrap_or_default()
        };
        // 已发布 Rust CLI 文档里承诺过的别名（Node 侧没有）：保持向后兼容，属超集而非偏差。
        const RUST_ONLY_VALUE_ALIASES: &[&str] = &["session-id"];
        let mut values = names("values");
        values.extend(RUST_ONLY_VALUE_ALIASES.iter().copied());
        FlagSets {
            bools: names("bools"),
            values,
        }
    });
    &SETS
}

/// 解析参数；未知选项/缺值 → 参数错误（退出码 2）。
pub fn parse(argv: &[String]) -> Result<Args, ArgError> {
    let mut args = Args::default();
    let mut index = 0;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if argument == "--" {
            args.positionals.extend(argv[index + 1..].iter().cloned());
            break;
        }
        if argument == "-h" || argument == "--help" {
            args.flags.set("help", FlagValue::Switch(true));
            index += 1;
            continue;
        }
        if !argument.starts_with('-') {
            args.positionals.push(argument.to_string());
            index += 1;
            continue;
        }
        if !argument.starts_with("--") {
            return Err(ArgError::new(format!("未知选项：{argument}")));
        }
        let body = &argument[2..];
        let (name, inline) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        };
        let sets = flag_sets();
        if let Some(&flag) = sets.bools.get(name) {
            let on = match inline {
                None => true,
                Some(value) => !(value == "false" || value == "0"),
            };
            args.flags.set(flag, FlagValue::Switch(on));
            index += 1;
            continue;
        }
        if let Some(&flag) = sets.values.get(name) {
            let value = match inline {
                Some(value) => value.to_string(),
                None => {
                    index += 1;
                    argv.get(index)
                        .ok_or_else(|| ArgError::new(format!("选项 --{name} 需要一个值")))?
                        .clone()
                }
            };
            args.flags.set(flag, FlagValue::Text(value));
            index += 1;
            continue;
        }
        return Err(ArgError::new(format!("未知选项：--{name}")));
    }
    args.json = args.flags.enabled("json");
    args.quiet = args.flags.enabled("quiet");
    args.help = args.help || args.flags.enabled("help");
    Ok(args)
}

/// 解析时长（毫秒）；空串视为「未提供」（与 Node `parseDurationMs` 的 fallback 分支一致）。
pub fn parse_duration_ms(text: &str) -> Result<Option<u64>, ArgError> {
    if text.is_empty() {
        return Ok(None);
    }
    let value = text.trim();
    let Some((amount, unit)) = split_amount_unit(value) else {
        return Err(ArgError::new(format!(
            "时间格式应为 500ms / 20s / 2m / 1h / 30d，收到 \"{value}\""
        )));
    };
    let factor = match unit {
        "" | "ms" => 1.0,
        "s" => 1_000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        _ => 86_400_000.0,
    };
    Ok(Some((amount * factor).round() as u64))
}

/// 拆出「数字 + 单位」；只接受 `\d+(\.\d+)?` 与 ms/s/m/h/d。
fn split_amount_unit(text: &str) -> Option<(f64, &str)> {
    for unit in ["ms", "s", "m", "h", "d"] {
        if let Some(number) = text.strip_suffix(unit) {
            if is_unsigned_number(number) {
                return Some((number.parse().ok()?, unit));
            }
        }
    }
    if is_unsigned_number(text) {
        return Some((text.parse().ok()?, ""));
    }
    None
}

fn is_unsigned_number(text: &str) -> bool {
    let mut parts = text.split('.');
    let integer = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some() {
        return false;
    }
    if integer.is_empty() || !integer.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    match fraction {
        None => true,
        Some(part) => !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()),
    }
}

/// 与 Node `intFlag(flags, name, { min })` 等价：
/// 非 `^-?\d+$` → 「需要整数」；`< min` → 「必须 >= min」。
pub fn int_flag(flags: &FlagMap, name: &str, min: i64) -> Result<Option<i64>, ArgError> {
    let Some(text) = flags.text(name) else {
        return Ok(None);
    };
    let digits = text
        .strip_prefix('-')
        .map_or(text, |rest| rest)
        .bytes()
        .all(|byte| byte.is_ascii_digit());
    if !digits || text.is_empty() || text == "-" {
        return Err(ArgError::new(format!("--{name} 需要整数，收到 \"{text}\"")));
    }
    let value: i64 = text
        .parse()
        .map_err(|_| ArgError::new(format!("--{name} 需要整数，收到 \"{text}\"")))?;
    if value < min {
        return Err(ArgError::new(format!("--{name} 必须 >= {min}")));
    }
    Ok(Some(value))
}

/// 与 Node `Number(text)` 等价的宽松数值解析（`--expect-revision` 用）。
///
/// Node 侧是 `const revision = Number(flags['expect-revision'])` 再
/// `Number.isInteger(revision) && revision >= 0`，因此 `"2.0"` / `"1e3"` / `""`
/// 都能通过；这里保持同一套语义。
pub fn js_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// `--expect-revision` 校验；`message` 由命令提供（read/click 文案不同，与 Node 一致）。
pub fn expect_revision(flags: &FlagMap, message: &str) -> Result<Option<i64>, ArgError> {
    let Some(text) = flags.text("expect-revision") else {
        return Ok(None);
    };
    let Some(value) = js_number(text) else {
        return Err(ArgError::new(message));
    };
    if value.fract() != 0.0 || value < 0.0 || value > i64::MAX as f64 {
        return Err(ArgError::new(message));
    }
    Ok(Some(value as i64))
}

/// 明确拒绝「已解析但 阶段 1 未实现」的选项（`E_UNSUPPORTED_CAPABILITY`，退出码 2）。
pub fn reject_unsupported(flags: &FlagMap, names: &[&str]) -> Result<(), ArgError> {
    let used: Vec<String> = names
        .iter()
        .filter(|name| flags.enabled(name))
        .map(|name| format!("--{name}"))
        .collect();
    if used.is_empty() {
        return Ok(());
    }
    Err(ArgError::unsupported(format!(
        "选项 {} 尚未在 Rust CLI 实现（阶段 1 进行中）",
        used.join("、")
    )))
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
