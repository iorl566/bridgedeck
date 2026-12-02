//! 组间共享的小工具：把"解析 → 拼 params → 调 RPC → 输出 → 退出码"这条固定流水线收敛到
//! [`Call`]，让 130 个命令的移植保持一行一参的密度，同时保证行为（错误信封/退出码）一致。
//!
//! 只放**无副作用**的纯函数与一个薄调用器；RPC 仍走 `crate::rpc::call`。

use serde_json::{Map, Value};

use crate::args::{ArgError, Args};
use crate::output;
use crate::rpc;
use crate::target::{resolve_target, Target};

/// 把 `--session/--session-id/--tab-id/--context/--observation` 合入 RPC params。
///
/// 与 `crate::control::apply` 的区别：这里**不拒绝**未实现开关，
/// 供只需要最小公共参数的组使用；需要严格校验的组仍应走 `control::apply`。
pub fn push_control(args: &Args, params: &mut Map<String, Value>) {
    if let Some(value) = args.flags.text("session") {
        params.insert("session".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("session-id") {
        params.insert("sessionId".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("session-scope") {
        params.insert("sessionScope".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("context") {
        params.insert("context".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("observation") {
        params.insert("observation".to_string(), Value::String(value.to_string()));
    }
    if let Some(value) = args.flags.text("tab-id") {
        match value.trim().parse::<i64>() {
            Ok(number) => {
                params.insert("tabId".to_string(), Value::from(number));
            }
            Err(_) => {
                params.insert("tabId".to_string(), Value::String(value.to_string()));
            }
        }
    }
}

/// 取命令自身的第 `index` 个位置参数，缺失时用 Node 的文案报 `E_ARG_USAGE`。
pub fn require_positional(args: &Args, index: usize, message: &str) -> Result<String, ArgError> {
    args.command_args()
        .get(index)
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ArgError::new(message))
}

/// 一条 RPC 调用的装配器：链式塞参数，最后 `send()` 统一收尾。
///
/// 收尾语义与已实现的 `status`/`read`/`click` 完全一致：
/// - 客户端失败（发现/传输）→ 退出码 1，`--json` 发 `client_failure` 信封；
/// - daemon 业务失败（`ok:false`）→ 退出码 1，`--json` 发 `daemon_failure` 信封；
/// - 成功 → `--json` 发 `page_success` 单行信封，否则打印文本。
pub struct Call<'a> {
    command: &'a str,
    method: &'a str,
    params: Map<String, Value>,
    timeout_ms: u64,
}

impl<'a> Call<'a> {
    pub fn new(args: &Args, command: &'a str, method: &'a str) -> Result<Self, ArgError> {
        Ok(Self {
            command,
            method,
            params: Map::new(),
            timeout_ms: args.timeout_ms()?,
        })
    }

    /// 新建并附带会话控制参数（`withControl` 的最小子集）。
    pub fn with_control(args: &Args, command: &'a str, method: &'a str) -> Result<Self, ArgError> {
        let mut call = Self::new(args, command, method)?;
        push_control(args, &mut call.params);
        Ok(call)
    }

    pub fn set_timeout(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// 字符串标志 → params（值不存在则跳过）。
    pub fn text_flag(mut self, args: &Args, flag: &str, key: &str) -> Self {
        if let Some(value) = args.flags.text(flag) {
            self.params
                .insert(key.to_string(), Value::String(value.to_string()));
        }
        self
    }

    /// 布尔开关 → params（仅 `true` 时写入，与 Node `if (flags.x === true)` 一致）。
    pub fn bool_flag(mut self, args: &Args, flag: &str, key: &str) -> Self {
        if args.flags.enabled(flag) {
            self.params.insert(key.to_string(), Value::Bool(true));
        }
        self
    }

    /// 整数标志 → params；非整数时报与 Node 同形的参数错误。
    pub fn int_flag(mut self, args: &Args, flag: &str, key: &str) -> Result<Self, ArgError> {
        if let Some(raw) = args.flags.text(flag) {
            let parsed = raw
                .trim()
                .parse::<i64>()
                .map_err(|_| ArgError::new(format!("--{flag} 需要整数，收到 \"{raw}\"")))?;
            self.params.insert(key.to_string(), Value::from(parsed));
        }
        Ok(self)
    }

    /// 时长标志 → 毫秒（缺省用 `fallback`）。
    pub fn duration_flag(
        mut self,
        args: &Args,
        flag: &str,
        key: &str,
        fallback: u64,
    ) -> Result<Self, ArgError> {
        let value = match args.flags.text(flag) {
            None => fallback,
            Some(text) => crate::args::parse_duration_ms(text)?.unwrap_or(fallback),
        };
        self.params.insert(key.to_string(), Value::from(value));
        Ok(self)
    }

    /// 位置参数 `index` 作为必填目标（`<ref|selector>` 等），缺失用给定文案。
    pub fn target_required(
        mut self,
        args: &Args,
        index: usize,
        message: &str,
    ) -> Result<Self, ArgError> {
        let target = resolve_target(&args.flags, args.command_args(), index, true)?
            .ok_or_else(|| ArgError::new(message))?;
        target.insert_into(&mut self.params);
        Ok(self)
    }

    /// 位置参数 `index` 作为可选目标。
    pub fn target_optional(mut self, args: &Args, index: usize) -> Result<Self, ArgError> {
        if let Some(target) = resolve_target(&args.flags, args.command_args(), index, false)? {
            target.insert_into(&mut self.params);
        }
        Ok(self)
    }

    /// 直接插入一个已算好的目标（例如 `--stable-ref` 分支）。
    pub fn target(mut self, target: Target) -> Self {
        target.insert_into(&mut self.params);
        self
    }

    /// 原始插入。
    pub fn insert(mut self, key: &str, value: Value) -> Self {
        self.params.insert(key.to_string(), value);
        self
    }

    /// 取出 (method, params, timeout)，用于需要自定义回包后处理的命令（如 download 落盘）。
    pub fn into_request(self) -> (&'a str, Map<String, Value>, u64) {
        (self.method, self.params, self.timeout_ms)
    }

    /// 覆盖本次请求的等待时间（毫秒），用于已知偏慢的长动作。
    pub fn with_timeout(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// 发请求并返回原始 body（不打印）；用于需要自行拼装的命令。
    pub fn send_collect(self, _args: &Args) -> Result<Value, bb_client::ClientError> {
        rpc::call(self.method, &Value::Object(self.params), self.timeout_ms)
    }

    /// 发请求并忽略结果（best-effort）。
    pub fn send_quiet(self, _args: &Args) {
        let _ = rpc::call(self.method, &Value::Object(self.params), self.timeout_ms);
    }

    /// 诊断用：当前参数表。
    pub fn params_json(&self) -> Value {
        Value::Object(self.params.clone())
    }

    /// 批量合并参数（已算好的参数表）。
    pub fn merge(mut self, params: serde_json::Map<String, Value>) -> Self {
        for (key, value) in params {
            self.params.insert(key, value);
        }
        self
    }

    /// 发请求并以 `ok` 作为文本输出。
    pub fn send(self, args: &Args) -> Result<i32, ArgError> {
        self.send_with(args, |_| "ok".to_string())
    }

    /// 发请求；成功且非 `--json` 时用 `text` 渲染。
    pub fn send_with<F>(self, args: &Args, text: F) -> Result<i32, ArgError>
    where
        F: FnOnce(&Value) -> String,
    {
        let body = match rpc::call(self.method, &Value::Object(self.params), self.timeout_ms) {
            Ok(reply) => reply,
            Err(error) => {
                if args.json {
                    output::emit_client_failure(self.command, &error);
                } else {
                    eprintln!("错误 E_DAEMON: {error}");
                }
                return Ok(1);
            }
        };
        let ok = body.get("ok").and_then(Value::as_bool) == Some(true);
        if !ok {
            if args.json {
                output::emit_daemon_failure(self.command, &body);
            } else {
                output::print_daemon_failure(&body);
            }
            return Ok(1);
        }
        // 统一先执行渲染闭包：其中可能有必须发生的副作用（如 screenshot 写盘），
        // 不能因为 --json 就跳过（2026-12-02：screenshot --json 不落盘的缺陷）。
        let display = text(&body);
        if args.json {
            output::emit_page_success(self.command, &body);
        } else if !args.quiet {
            println!("{display}");
        }
        Ok(0)
    }
}

/// 原子 + 默认不覆盖地写一个 `--out` 文件：
/// - 目标已存在且 `overwrite=false` → `E_ARG_USAGE`；
/// - 先写同目录临时文件再 `rename`，失败不会留下半截目标文件。
pub fn write_out_noclobber(
    path: &std::path::Path,
    content: &str,
    overwrite: bool,
) -> Result<(), ArgError> {
    if path.exists() && !overwrite {
        return Err(ArgError::new(format!(
            "目标文件已存在：{}（加 --overwrite 覆盖）",
            path.display()
        )));
    }
    let parent = path.parent().filter(|value| !value.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)
            .map_err(|error| ArgError::new(format!("创建输出目录失败：{error}")))?;
    }
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("out");
    let temp = match parent {
        Some(parent) => parent.join(format!(".{file_name}.tmp-{}", std::process::id())),
        None => std::path::PathBuf::from(format!(".{file_name}.tmp-{}", std::process::id())),
    };
    std::fs::write(&temp, content).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        ArgError::new(format!("写临时文件失败：{error}"))
    })?;
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        ArgError::new(format!("发布输出文件失败：{error}"))
    })
}
