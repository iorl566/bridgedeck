//! CLI 入口（`bb-cli` bin 与 multicall `bb` 共用）：`--version` / `--help` 快路径 + 子命令分派。
//!
//! 快路径约束（启动下限）：`--version` / `--help` 只读编译期常量，不碰文件系统、不连网、
//! 不分配多余内存；其余子命令走参数解析与 `commands::dispatch`。
//! 未实现的子命令明确报「未实现」并以退出码 2 结束（对齐参数错误码）。

use std::ffi::OsString;
use std::process::ExitCode;

use crate::args::ArgError;
use crate::commands;
use crate::help;
use crate::{arg_contract, args, click, output, read, status};

/// 版本号来自 Cargo.toml。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[allow(dead_code)]
const USAGE: &str = "\
bridge-rs —— BridgeDeck 的 Rust CLI

用法：
  bridge-rs --version              打印版本
  bridge-rs --help                 打印本帮助
  bridge-rs status [--json]        查看 daemon / 浏览器 / 会话状态
                                   --json 输出单行 RPC 信封 {ok,result}
  bridge-rs status --timeout 5s    指定 RPC 超时（500ms / 20s / 2m / 1h / 30d）
  bridge-rs status --quiet         人类可读输出静默（不影响 --json）

  bridge-rs read [<ref|selector>] [--json]
      读取页面字段；--json 输出单行 bb.cli/1 信封（schema/command + RPC ok/result）
      --ref / --selector / --text / --stable-ref   四者只能给一个（@ 开头的位置参数算 ref）
      --all                   读取页面全部可读字段（忽略目标）
      --max-nodes <N>         ≥1 整数（daemon 侧按上限截断）
      --max-bytes <N>         ≥1 整数
      --expect-revision <N>   ≥0 整数（取自 observe/read 的 revision）
      --fields-json '<JSON 数组>'   自定义读取字段（需要目标）
  bridge-rs click <ref|selector> [--json]
      点击页面元素；--json 原样透传单行 RPC 信封；文本模式成功只打印 ok
      --button left|middle|right   鼠标键（默认 left）
      --click-count <N>            1..10，连续点击 N 次
      --modifiers <ctrl+shift 等>  原样透传修饰键
      --force                      穿透可操作性检查
      --expect-revision <N>        ≥0 整数（取自 observe 的 revision）
  read/click 共同选项：
      --session <id> / --session-id <id> / --tab-id <整数>
      --context <id> / --observation <id>

其余子命令接入见 `commands/`（每组一个目录、一个 owner）；未知命令明确拒绝并以退出码 2 结束。
";

/// bin 入口：读取进程 argv（跳过 argv[0]）。
pub fn run() -> ExitCode {
    run_with(std::env::args_os().skip(1).collect())
}

/// 供 multicall `bb` 复用：argv 已跳过 argv[0]，且角色词（如 `cli`）由上层剥离。
pub fn run_with(raw: Vec<OsString>) -> ExitCode {
    let argv: Vec<String> = raw
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();

    // 隐藏子命令：单文件 Enhanced helper（无 Node 依赖）；由 `browser enhance` 以自身 exe 启动。
    if argv.first().map(String::as_str) == Some("__firefox-enhance") {
        return ExitCode::from(crate::firefox_helper::run(&argv[1..]) as u8);
    }

    // 版本快路径：`--version` / `-v` / `-V` / `version` 可带 `--json` / `--quiet`。
    let version_words = ["--version", "-v", "-V", "version"];
    if argv
        .first()
        .is_some_and(|argument| version_words.contains(&argument.as_str()))
        && argv.iter().all(|argument| {
            version_words.contains(&argument.as_str())
                || argument == "--json"
                || argument == "--quiet"
        })
    {
        if argv.iter().any(|argument| argument == "--json") {
            println!(
                "{}",
                serde_json::json!({"ok": true, "result": {"version": VERSION}})
            );
        } else {
            println!("{VERSION}");
        }
        return ExitCode::SUCCESS;
    }
    // 帮助：`--help`/`-h`、`help [topic]`、`<cmd...> --help` 均走已捕获的主题帮助。
    if argv
        .first()
        .is_some_and(|argument| argument == "--help" || argument == "-h")
    {
        print!("{}", help::main());
        return ExitCode::SUCCESS;
    }
    if argv.first().map(String::as_str) == Some("help") {
        let tokens: Vec<String> = argv[1..]
            .iter()
            .filter(|argument| !argument.starts_with('-'))
            .cloned()
            .collect();
        if tokens.is_empty() || help::knows_tokens(&tokens) {
            print!("{}", help::for_help_tokens(&tokens));
            return ExitCode::SUCCESS;
        }
        // Node `help <unknown>`：stdout 一行提示，退出码 2（不是参数错误信封）。
        println!(
            "没有命令或方法帮助：{}；用 bridge -h 看命令总览，bridge schema 看全部方法",
            tokens.join(" ")
        );
        return ExitCode::from(2);
    }
    if argv
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        let tokens: Vec<String> = argv
            .iter()
            .take_while(|argument| !argument.starts_with('-'))
            .cloned()
            .collect();
        print!("{}", help::for_command_tokens(&tokens));
        return ExitCode::SUCCESS;
    }
    if argv.is_empty() {
        print!("{}", help::main());
        return ExitCode::from(2);
    }

    let parsed = match args::parse(&argv) {
        Ok(parsed) => parsed,
        Err(error) => {
            // Node 在解析阶段失败时，若 argv 里出现 --json 仍输出单行契约错误信封
            // （此时 Node 还没设置 jsonContext.command，所以信封里没有 command）。
            if argv.iter().any(|argument| argument == "--json") {
                output::emit_arg_failure(None, &error);
            }
            output::print_arg_error(&error);
            return ExitCode::from(2);
        }
    };
    if parsed.help {
        print!("{}", help::main());
        return ExitCode::SUCCESS;
    }

    // 参数契约层：目标命令在分派前统一校验（未知 flag、取值类型、位置参数、requires/exclusive、
    // 自定义组合检查）；未知命令仍走下面的既有路径。失败 = 退出码 2。
    if let Err(error) = arg_contract::validate(&parsed) {
        let command = arg_contract::envelope_command(&parsed);
        // Node 在参数错误时：jsonMode 或 argv 里出现 `--json` 都输出单行失败信封。
        if parsed.json || argv.iter().any(|argument| argument == "--json") {
            output::emit_arg_failure(command.as_deref(), &error);
        }
        output::print_arg_error(&arg_contract::human_error(&error));
        return ExitCode::from(2);
    }

    // P1.5：--daemon-url / BB_DAEMON_URL 初始化远程 TLS 目标（失败按参数错误处理）。
    // `settings set --daemon-url` 是人工开关拒绝路径，不应当被当作远程入口（由 settings 本地回 E_FORBIDDEN）。
    let settings_set = parsed.command() == Some("settings")
        && parsed.command_args().first().map(String::as_str) == Some("set");
    if !settings_set {
        if let Err(error) = crate::remote::configure(&parsed) {
            if parsed.json {
                output::emit_arg_failure(parsed.command(), &error);
            }
            output::print_arg_error(&error);
            return ExitCode::from(2);
        }
    }

    // `--dry-run`：本地预检（参数/目标/风险/将发送的请求），不触达 daemon。
    if let Some(result) = crate::dry_run::maybe(&parsed) {
        return match result {
            Ok(code) => exit_code(code),
            Err(error) => {
                if parsed.json {
                    output::emit_arg_failure(parsed.command(), &error);
                }
                output::print_arg_error(&error);
                ExitCode::from(2)
            }
        };
    }

    // P0.2：daemon 写的升级检查缓存 → CLI 提示（不打扰 --json/--quiet）。
    if !parsed.json && !parsed.quiet {
        if let Some(text) = commands::state_ops::update_state::update_hint_text(VERSION) {
            eprintln!("{text}");
        }
    }

    match parsed.command() {
        Some("status") => exit_code(finish(&parsed, "status", Ok(status::run(&parsed)))),
        Some("read") => exit_code(finish(&parsed, "read", read::run(&parsed))),
        Some("click") => exit_code(finish(&parsed, "click", click::run(&parsed))),
        Some(other) => {
            // 命令组分派（见 commands/mod.rs：每组一个目录、一个 owner）
            if let Some(result) = commands::dispatch(&parsed) {
                return exit_code(finish(&parsed, other, result));
            }
            let error = ArgError::new(format!("未知命令：{other}（运行 bridge -h 查看用法）"));
            if parsed.json {
                output::emit_arg_failure(None, &error);
            }
            output::print_arg_error(&error);
            ExitCode::from(2)
        }
        None => {
            print!("{}", help::main());
            ExitCode::from(2)
        }
    }
}

/// 命令执行结果 → 退出码；参数错误统一走「`--json` 信封 + stderr 四段式」。
fn finish(args: &args::Args, command: &str, result: Result<i32, ArgError>) -> i32 {
    match result {
        Ok(code) => code,
        Err(error) => {
            if args.json {
                output::emit_arg_failure(Some(command), &error);
            }
            output::print_arg_error(&error);
            2
        }
    }
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
