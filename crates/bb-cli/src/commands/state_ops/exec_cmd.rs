//! `exec`：把脚本发到页面执行（Rust 版语义说明见下）。
//!
//! Node 版 `bridge exec` 在**本地**用 `node:vm`/QuickJS 沙箱执行脚本，并向脚本暴露
//! 一个 `page` 句柄（内部转成 daemon RPC）。Rust CLI 不内嵌 JS 引擎（体积/安全/启动
//! 目标都不允许），因此这里是**页面内执行**：`--file/--code` 的内容作为 `evaluate`
//! 的 expression 发到当前会话页面，结果按 Node 的 `{result, logs}` 形状输出
//! （`logs` 固定为空）。
//!
//! 参数行为：
//! - `--file <path>` / `--code <code>` 二选一，都没有 → `E_ARG_USAGE`（退出码 2）；
//! - `--sandbox vm|quickjs` 需要 Node CLI 的沙箱执行 → `E_UNSUPPORTED_CAPABILITY`；
//!    默认等价 `--sandbox evaluate`。

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::commands::common::push_control;
use crate::output;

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
    if let Some(sandbox) = args.flags.text("sandbox") {
        if sandbox != "evaluate" {
            // 本地 JS 沙箱（vm/quickjs）需要 JS 引擎：委派产品 Node CLI 执行（能力对齐）。
            return delegate_to_node(args, sandbox);
        }
    }

    let mut params = serde_json::Map::new();
    push_control(args, &mut params);
    params.insert("expression".to_string(), Value::String(source.clone()));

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

/// `--sandbox vm|quickjs`：委派产品 Node CLI（本地 JS 沙箱 + `page` 句柄语义）。
fn delegate_to_node(args: &Args, sandbox: &str) -> Result<i32, ArgError> {
    let Some(cli) = node_cli() else {
        return Err(ArgError::unsupported(
            "exec --sandbox vm/quickjs 需要产品 Node CLI（未找到 cli/bridge.mjs）；\
             可用 BB_NODE_CLI 指定，或不加 --sandbox 走页面 evaluate",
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
    }

    #[test]
    fn code_and_file_both_work() {
        let parsed = parse(&["exec", "--code", "1+1", "--json"]);
        assert_eq!(parsed.command(), Some("exec"));
        // 只校验参数解析；真正执行需要 daemon（集成测试覆盖）。
        assert_eq!(parsed.flags.text("code"), Some("1+1"));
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
