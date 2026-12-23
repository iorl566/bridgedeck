//! `exec`：在页面执行脚本，或在本进程的 QuickJS 沙箱里执行。
//!
//! 三种执行方式：
//! - 不带 `--sandbox` / `--sandbox evaluate`：把 `--file/--code` 的内容作为
//!   `evaluate` 的 expression 发到当前会话页面，结果按 `{result, logs}` 输出
//!   （`logs` 固定为空）。这是本命令的既有行为。
//! - `--sandbox quickjs`：用内嵌的 `bb-quickjs` 在本进程运行；`page` / `locator`
//!   是同步宿主函数，逐次通过 `bb-cli` 的 `rpc::call` 访问 daemon；`console`
//!   输出写入 `logs`；超时由 QuickJS 中断处理器打断同步死循环。
//! - `--sandbox vm`：保持委派产品 Node CLI（V8 沙箱、async/await、timers）。
//!   找不到 Node CLI 时明确报 `E_UNSUPPORTED_CAPABILITY`。
//!
//! 其它 `--sandbox` 值按 Node CLI 的语义走 QuickJS 沙箱。
//!
//! 参数行为：
//! - `--file <path>` / `--code <code>` 二选一，都没有 → `E_ARG_USAGE`（退出码 2）；
//! - `--file` 读取失败 → `E_ARG_USAGE`；
//! - 脚本运行时错误（`E_EXEC_FAILED` / `E_BAD_ARG` / daemon 错误码）退出码 1。

use std::path::PathBuf;

use bb_quickjs::{run_exec, BridgeHost, ExecRequest, HostError, LogEntry};
use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::push_control;
use crate::output;

/// `exec --sandbox quickjs` 脚本超时的默认值（与 Node CLI 的 30 s 一致）。
const SCRIPT_TIMEOUT_MS: u64 = 30_000;

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let source = if let Some(file) = args.flags.text("file") {
        let path = resolve_path(file);
        std::fs::read_to_string(&path).map_err(|error| {
            ArgError::new(format!("读取 --file 失败（{}）：{error}", path.display()))
        })?
    } else {
        args.flags.text("code").unwrap_or("").to_string()
    };
    if source.trim().is_empty() {
        return Err(ArgError::new(
            "exec 需要 --file <script.js> 或 --code <code>",
        ));
    }
    match args.flags.text("sandbox") {
        Some("evaluate") => run_page_evaluate(args, &source),
        // 与当前 CLI 默认一致：不带 --sandbox 走 vm（async/await + page 句柄）；
        // 显式 --sandbox evaluate 保留页面表达式快路径。
        Some("vm") | None => delegate_to_node(args, "vm"),
        // `quickjs` and any unknown sandbox value: Node CLI runs everything
        // that is not `vm` in its QuickJS sandbox, so mirror that here.
        Some(_) => run_quickjs(args, &source),
    }
}

/// 既有路径：把脚本作为 expression 发到当前页面执行。
fn run_page_evaluate(args: &Args, source: &str) -> Result<i32, ArgError> {
    let mut params = serde_json::Map::new();
    push_control(args, &mut params);
    params.insert("expression".to_string(), Value::String(source.to_string()));

    let timeout_ms = args.timeout_ms()?;
    let body = match crate::rpc::call("evaluate", &Value::Object(params), timeout_ms) {
        Ok(body) => body,
        Err(error) => {
            if args.json {
                output::emit_client_failure("exec", &error);
            } else {
                eprintln!("错误 E_DAEMON: {error}");
            }
            return Ok(1);
        }
    };
    if body.get("ok").and_then(Value::as_bool) != Some(true) {
        if args.json {
            output::emit_daemon_failure("exec", &body);
        } else {
            output::print_daemon_failure(&body);
        }
        return Ok(1);
    }
    let result = body.get("result").cloned().unwrap_or(Value::Null);
    let envelope = json!({"ok": true, "result": {"result": result, "logs": []}});
    if args.json {
        output::emit_page_success("exec", &envelope);
    } else if !args.quiet {
        println!(
            "{}",
            serde_json::to_string_pretty(&envelope["result"]["result"]).unwrap_or_default()
        );
    }
    Ok(0)
}

/// `--sandbox quickjs`：本进程内嵌 QuickJS + 同步 page/locator 宿主桥。
fn run_quickjs(args: &Args, source: &str) -> Result<i32, ArgError> {
    // 脚本超时默认 30 s（Node CLI 的 parseDurationMs(flags.timeout, 30000)）；
    // 宿主 RPC 仍用 --timeout 的 60 s 默认值，与 Node 的 timeoutOf 一致。
    let script_timeout_ms = match args.flags.text("timeout") {
        None => SCRIPT_TIMEOUT_MS,
        Some(text) => crate::args::parse_duration_ms(text)?.unwrap_or(SCRIPT_TIMEOUT_MS),
    };
    let rpc_timeout_ms = args.timeout_ms()?;
    let control = host_control(args)?;
    let host = CliBridgeHost {
        control,
        rpc_timeout_ms,
    };
    let request = ExecRequest::new(source).with_timeout(script_timeout_ms);

    match run_exec(&request, Box::new(host)) {
        Ok(outcome) => {
            // Node 的 cmdExec 在成功/失败两条路径之前先把 logs 写到 stderr；
            // 失败时 runQuickJS 抛错、日志丢失，所以这里只在成功时输出。
            for entry in &outcome.logs {
                eprintln!("[{}] {}", entry.level, entry.text);
            }
            let mut result = Map::new();
            if let Some(value) = &outcome.result {
                result.insert("result".to_string(), value.clone());
            }
            result.insert(
                "logs".to_string(),
                Value::Array(outcome.logs.iter().map(LogEntry::to_json).collect()),
            );
            let envelope = json!({"ok": true, "result": Value::Object(result)});
            if args.json {
                output::emit_page_success("exec", &envelope);
            } else if !args.quiet {
                match &outcome.result {
                    Some(value) => println!(
                        "{}",
                        serde_json::to_string_pretty(value).unwrap_or_default()
                    ),
                    // JSON.stringify(undefined, null, 2) is undefined; the Node
                    // CLI prints the literal text in that case.
                    None => println!("undefined"),
                }
            }
            Ok(0)
        }
        Err(error) => {
            if args.json {
                let body = json!({
                    "ok": false,
                    "error": {
                        "code": error.code,
                        "bbCode": error.code,
                        "message": error.message,
                    }
                });
                output::emit_daemon_failure("exec", &body);
            } else {
                output::print_text_error(&error.code, &error.message);
            }
            Ok(1)
        }
    }
}

/// 实现 `bb-quickjs` 的同步宿主桥：一次调用 = 一次阻塞 RPC。
struct CliBridgeHost {
    /// `--session` / `--session-id` / `--session-scope` / `--tab-id` /
    /// `--context` / `--observation`（含环境变量兜底）。
    control: Map<String, Value>,
    rpc_timeout_ms: u64,
}

impl BridgeHost for CliBridgeHost {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, HostError> {
        let params = merge_control(params, &self.control);
        let body = match crate::rpc::call(method, &params, self.rpc_timeout_ms) {
            Ok(body) => body,
            Err(error) => return Err(HostError::new(error.code(), error.to_string())),
        };
        if body.get("ok").and_then(Value::as_bool) != Some(true) {
            let error = body.get("error");
            let code = error
                .and_then(|value| value.get("code"))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("E_INTERNAL")
                .to_string();
            let message = error
                .and_then(|value| value.get("message"))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("exec page 调用失败：{method}"));
            let data = error.and_then(|value| value.get("data")).cloned();
            return Err(HostError {
                code,
                message,
                data,
            });
        }
        Ok(body.get("result").cloned().unwrap_or(Value::Null))
    }
}

/// 把 CLI 控制参数合入一次 page RPC 的 params。
///
/// 与 Node `withControl(flags, params)` 一致：脚本 options 里的同名字段在 CLI
/// 未给对应选项时保留，CLI 选项/环境变量优先。`params` 不是对象时（例如
/// `page.observe(null)`）只有没有控制参数才原样透传；否则以控制参数组成对象。
fn merge_control(params: Value, control: &Map<String, Value>) -> Value {
    match params {
        Value::Object(mut map) => {
            for (key, value) in control {
                map.insert(key.clone(), value.clone());
            }
            Value::Object(map)
        }
        other if control.is_empty() => other,
        _ => Value::Object(control.clone()),
    }
}

/// 构造 `withControl` / `withSession` 的 CLI 侧参数。
fn host_control(args: &Args) -> Result<Map<String, Value>, ArgError> {
    let mut params = Map::new();
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    // 优先级与 Node `withSession` 一致：--session > --session-scope >
    // BB_SESSION > BB_SESSION_SCOPE（DSH_SESSION_ID 作为 scope 兜底）。
    // --session-id 是本 CLI 的兼容别名。
    if let Some(session) = args.flags.text("session") {
        params.insert("session".to_string(), json!(session));
    } else if let Some(session) = args.flags.text("session-id") {
        params.insert("session".to_string(), json!(session));
    } else if let Some(scope) = args.flags.text("session-scope") {
        params.insert("sessionScope".to_string(), json!(scope));
    } else if let Some(session) = env("BB_SESSION") {
        params.insert("session".to_string(), json!(session));
    } else if let Some(scope) = env("BB_SESSION_SCOPE").or_else(|| env("DSH_SESSION_ID")) {
        params.insert("sessionScope".to_string(), json!(scope));
    }
    if let Some(raw) = args.flags.text("tab-id") {
        let digits = !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit());
        let tab_id = if digits {
            raw.parse::<u64>().ok()
        } else {
            None
        };
        let Some(tab_id) = tab_id else {
            return Err(ArgError::new(
                "--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）",
            ));
        };
        params.insert("tabId".to_string(), json!(tab_id));
    }
    if let Some(context) = args.flags.text("context") {
        params.insert("context".to_string(), json!(context));
    }
    if let Some(observation) = args.flags.text("observation") {
        params.insert("observation".to_string(), json!(observation));
    }
    Ok(params)
}

fn resolve_path(value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

/// 产品 Node CLI 入口：`BB_NODE_CLI` 优先，其次按仓库/安装布局探测。
fn node_cli() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("BB_NODE_CLI") {
        let path = PathBuf::from(value);
        return path.is_file().then_some(path);
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidates = [
        dir.join("..").join("..").join("cli").join("bridge.mjs"),
        dir.join("..").join("cli").join("bridge.mjs"),
        dir.join("cli").join("bridge.mjs"),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

/// `--sandbox vm`：委派产品 Node CLI（V8 沙箱 + `page` 句柄语义）。
fn delegate_to_node(args: &Args, sandbox: &str) -> Result<i32, ArgError> {
    let Some(cli) = node_cli() else {
        return Err(ArgError::unsupported(
            "exec 需要产品 Node CLI（未找到 cli/bridge.mjs）；可用 BB_NODE_CLI 指定，或显式 --sandbox quickjs",
        ));
    };
    let node = std::env::var("BB_NODE").unwrap_or_else(|_| "node".to_string());
    let mut command = std::process::Command::new(node);
    command.arg(cli).arg("exec");
    if let Some(file) = args.flags.text("file") {
        command.arg("--file").arg(resolve_path(file));
    } else if let Some(code) = args.flags.text("code") {
        command.arg("--code").arg(code);
    }
    command.arg("--sandbox").arg(sandbox);
    for flag in ["timeout", "session", "tab-id", "context", "observation"] {
        if let Some(value) = args.flags.text(flag) {
            command.arg(format!("--{flag}")).arg(value);
        }
    }
    if args.json {
        command.arg("--json");
    }
    if args.quiet {
        command.arg("--quiet");
    }
    command.stdin(std::process::Stdio::inherit());
    let status = command.status().map_err(|error| {
        ArgError::new(format!(
            "启动 Node CLI 失败（{error}）；可设置 BB_NODE 指向 node 可执行文件"
        ))
    })?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use crate::args;

    fn parse(argv: &[&str]) -> args::Args {
        args::parse(
            &argv
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>(),
        )
        .expect("解析")
    }

    #[test]
    fn missing_source_is_usage_error() {
        let parsed = parse(&["exec"]);
        let error = super::run(&parsed).expect_err("缺参数");
        assert_eq!(error.code, "E_ARG_USAGE");
        assert_eq!(
            error.message,
            "exec 需要 --file <script.js> 或 --code <code>"
        );
    }

    #[test]
    fn empty_code_is_usage_error() {
        let parsed = parse(&["exec", "--code", "   "]);
        let error = super::run(&parsed).expect_err("空脚本");
        assert_eq!(error.code, "E_ARG_USAGE");
        assert_eq!(
            error.message,
            "exec 需要 --file <script.js> 或 --code <code>"
        );
    }

    #[test]
    fn code_and_file_both_work() {
        let parsed = parse(&["exec", "--code", "1+1", "--json"]);
        assert_eq!(parsed.command(), Some("exec"));
        // 只校验参数解析；真正执行需要 daemon（集成测试覆盖）。
        assert_eq!(parsed.flags.text("code"), Some("1+1"));
    }

    #[test]
    fn quickjs_sandbox_runs_natively_without_node_or_daemon() {
        let parsed = parse(&[
            "exec",
            "--sandbox",
            "quickjs",
            "--code",
            "return 1 + 2;",
            "--quiet",
        ]);
        assert_eq!(super::run(&parsed).expect("native quickjs"), 0);
    }

    #[test]
    fn unknown_sandbox_values_use_the_quickjs_sandbox() {
        let parsed = parse(&[
            "exec",
            "--sandbox",
            "custom-name",
            "--code",
            "return 1 + 2;",
            "--quiet",
        ]);
        assert_eq!(super::run(&parsed).expect("quickjs fallback"), 0);
    }

    #[test]
    fn async_quickjs_script_is_a_runtime_failure() {
        let parsed = parse(&[
            "exec",
            "--sandbox",
            "quickjs",
            "--code",
            "const r = await page.read('#x'); return r;",
            "--json",
        ]);
        assert_eq!(super::run(&parsed).expect("async rejected"), 1);
    }

    #[test]
    fn host_control_mirrors_cli_control_flags() {
        let parsed = parse(&[
            "exec",
            "--session",
            "sess-1",
            "--tab-id",
            "42",
            "--context",
            "ctx-1",
            "--observation",
            "obs-1",
            "--code",
            "1",
        ]);
        let control = super::host_control(&parsed).expect("control");
        assert_eq!(control["session"], "sess-1");
        assert_eq!(control["tabId"], 42);
        assert_eq!(control["context"], "ctx-1");
        assert_eq!(control["observation"], "obs-1");
    }

    #[test]
    fn host_control_accepts_the_session_id_alias() {
        let parsed = parse(&["exec", "--session-id", "sess-2", "--code", "1"]);
        let control = super::host_control(&parsed).expect("control");
        assert_eq!(control["session"], "sess-2");
    }

    #[test]
    fn host_control_rejects_a_tab_alias() {
        let parsed = parse(&["exec", "--tab-id", "login-tab", "--code", "1"]);
        let error = super::host_control(&parsed).expect_err("别名需要解析");
        assert_eq!(error.code, "E_ARG_USAGE");
        assert_eq!(
            error.message,
            "--tab-id 需要整数或 tab 别名（先用 bridge tab alias 设置）"
        );
    }

    #[test]
    fn merge_control_keeps_script_options_and_overrides_with_cli_values() {
        let mut control = serde_json::Map::new();
        control.insert("session".to_string(), serde_json::json!("cli"));
        let merged = super::merge_control(
            serde_json::json!({"selector": "#a", "session": "script"}),
            &control,
        );
        assert_eq!(merged["selector"], "#a");
        assert_eq!(merged["session"], "cli");
    }

    #[test]
    fn vm_sandbox_delegates_to_node_cli() {
        // 需要真实 node 才能验证委派；没有就跳过（不假装通过）。
        if std::process::Command::new("node")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .status()
            .map(|status| !status.success())
            .unwrap_or(true)
        {
            eprintln!("跳过：本机没有 node");
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "bb-exec-delegate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let fake_cli = dir.join("bridge.mjs");
        // 记录参数，验证透传（--sandbox/--code 至少被传下去）。
        let record = dir.join("argv.txt");
        let script = format!(
            "import {{ writeFileSync }} from 'node:fs';\nwriteFileSync({}, process.argv.slice(2).join(' '));\nconsole.log(JSON.stringify({{ok:true,result:{{result:42,logs:[]}}}}));\nprocess.exit(0);\n",
            serde_json::to_string(&record.display().to_string()).expect("path")
        );
        std::fs::write(&fake_cli, script).expect("fake cli");
        std::env::set_var("BB_NODE_CLI", &fake_cli);
        let parsed = parse(&["exec", "--code", "1+1", "--sandbox", "vm", "--json"]);
        let code = super::run(&parsed).expect("delegation");
        std::env::remove_var("BB_NODE_CLI");
        assert_eq!(code, 0);
        let argv = std::fs::read_to_string(&record).expect("argv");
        assert!(argv.contains("--sandbox vm"), "{argv}");
        assert!(argv.contains("--code 1+1"), "{argv}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
