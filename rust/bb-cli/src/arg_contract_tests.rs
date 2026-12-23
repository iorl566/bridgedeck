//! 参数契约层单元测试。
//!
//! 契约矩阵来自 `tests/arg-contract-cases.json`：它由 Node CLI 在隔离环境
//! （临时 `BB_HOME`、`BB_AUTO_START=0`、无 `DSH_SESSION_ID`）下逐条录制，
//! 覆盖 `tests/cli/selftest.mjs` 的「参数层拒绝」全部用例与扩展边界；
//! 这里逐字比对 `code` / `message` / `hint` / `usage`、失败信封的 `command`
//! 以及人类输出是否出现 `用法：` 行。

use crate::arg_contract::{self, validate_with_env, SessionEnv};
use crate::args::{self, ArgError, Args};

const CASES_JSON: &str = include_str!("../tests/arg-contract-cases.json");

fn parse(argv: &[&str]) -> Args {
    let owned: Vec<String> = argv.iter().map(|value| value.to_string()).collect();
    args::parse(&owned).expect("测试用例的参数应能通过解析层")
}

fn fixture() -> serde_json::Value {
    serde_json::from_str(CASES_JSON).expect("arg-contract-cases.json 不是合法 JSON")
}

fn string_list(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn optional_string(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn describe(error: &ArgError) -> String {
    format!(
        "code={:?} message={:?} hint={:?} usage={:?}",
        error.code, error.message, error.hint, error.usage
    )
}

fn expect_error(argv: &[&str], env: &SessionEnv) -> ArgError {
    match validate_with_env(&parse(argv), env) {
        Ok(()) => panic!("期望参数错误，但校验通过：{argv:?}"),
        Err(error) => error,
    }
}

#[test]
fn recorded_matrix_matches_node() {
    let fixture = fixture();
    let cases = fixture
        .get("cases")
        .and_then(serde_json::Value::as_array)
        .expect("cases 缺失");
    let mut mismatches = Vec::new();
    for case in cases {
        let name = optional_string(case, "name").unwrap_or_default();
        let argv = string_list(case, "args");
        let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let parsed = match args::parse(&argv) {
            Ok(parsed) => parsed,
            Err(error) => {
                mismatches.push(format!(
                    "{name}: 解析层失败（预期契约层）：{}",
                    describe(&error)
                ));
                continue;
            }
        };
        let expected_code = optional_string(case, "code").unwrap_or_default();
        let expected_message = optional_string(case, "message").unwrap_or_default();
        let expected_hint = optional_string(case, "hint");
        let expected_usage = optional_string(case, "usage");
        let expected_command = optional_string(case, "command");
        let expected_human_usage = case
            .get("humanUsageLine")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        // 信封里的 command 也要与 Node 一致（别名先归一）。
        let actual_command = arg_contract::envelope_command(&parsed);
        if actual_command != expected_command {
            mismatches.push(format!(
                "{name}: command 期望 {expected_command:?}，实际 {actual_command:?}"
            ));
        }

        match validate_with_env(&parsed, &SessionEnv::default()) {
            Ok(()) => mismatches.push(format!(
                "{name}: 期望 {expected_code}，但校验通过（argv={argv_refs:?}）"
            )),
            Err(error) => {
                if error.code != expected_code
                    || error.message != expected_message
                    || error.hint != expected_hint
                    || error.usage != expected_usage
                {
                    mismatches.push(format!(
                        "{name}: 期望 code={expected_code:?} message={expected_message:?} hint={expected_hint:?} usage={expected_usage:?}；实际 {}",
                        describe(&error)
                    ));
                }
                let human = arg_contract::human_error(&error);
                if human.usage.is_some() != expected_human_usage {
                    mismatches.push(format!(
                        "{name}: 人类输出用法行期望 {expected_human_usage}，实际 {}",
                        human.usage.is_some()
                    ));
                }
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "与录制的 Node 期望不一致（{} 条）：\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

/// 复刻 `output::print_arg_error` 的四段式（该函数直接写 stderr，单测里重建同一文本）。
fn render_human(error: &ArgError) -> String {
    let human = arg_contract::human_error(error);
    let mut text = format!("参数错误：{}\n  代码：{}\n", human.message, human.code);
    if let Some(hint) = &human.hint {
        text.push_str(&format!("  提示：{hint}\n"));
    }
    if let Some(usage) = &human.usage {
        text.push_str(&format!("  用法：{usage}\n"));
    }
    text.push_str("运行 bridge -h 查看用法\n");
    text
}

#[test]
fn human_stderr_matches_node() {
    let fixture = fixture();
    let human_cases = fixture
        .get("humanCases")
        .and_then(serde_json::Value::as_array)
        .expect("humanCases 缺失");
    let mut mismatches = Vec::new();
    for case in human_cases {
        let name = optional_string(case, "name").unwrap_or_default();
        let argv = string_list(case, "args");
        let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let expected = optional_string(case, "stderr").unwrap_or_default();
        let error = expect_error(&argv_refs, &SessionEnv::default());
        let actual = render_human(&error);
        if actual != expected {
            mismatches.push(format!(
                "{name}:\n--- Node ---\n{expected}--- Rust ---\n{actual}"
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "人类输出不一致：\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn valid_invocations_are_not_rejected() {
    let valid: &[&[&str]] = &[
        &["session", "start"],
        &[
            "session",
            "start",
            "--tab",
            "12",
            "--share",
            "--control",
            "exclusive",
        ],
        &["session", "start", "--focus"],
        &[
            "session",
            "start",
            "--agent-name",
            "Ada",
            "--project",
            "p1",
            "--controller-color",
            "#3b82f6",
        ],
        &["session", "stop", "abcd"],
        &["session", "stop", "--all", "--keep"],
        &["session", "list"],
        &["session", "rebind", "abcd", "--tab", "12", "--release-old"],
        &["session", "control", "abcd", "--mode", "open"],
        &[
            "session",
            "claim-control",
            "abcd",
            "--lease",
            "60s",
            "--expect-epoch",
            "0",
        ],
        &["session", "release-control", "abcd"],
        &["session", "handoff", "abcd", "--to", "c3d4"],
        &["session", "handoff", "abcd", "c3d4"],
        &["session", "run-log", "abcd", "--limit", "50"],
        &["session", "pause", "abcd", "--reason", "等待登录"],
        &["session", "resume", "abcd", "--auto"],
        &["session", "prepare", "--request-id", "1:abc"],
        &["session", "claim", "--request-id", "1:abc"],
        &["tab", "list"],
        &["tab", "list", "--scope", "all"],
        &["tab", "new", "https://example.com/"],
        &["tab", "new", "about:blank", "--window"],
        &["tab", "close", "123"],
        &["tab", "select", "123"],
        &["tab", "move", "12", "--to-window", "456"],
        &["tab", "borrow", "123", "--confirmation-timeout", "30s"],
        &["tab", "cleanup", "--idle-ms", "30m", "--dry-run"],
        &["tab", "alias", "12", "checkout"],
        &["tab", "aliases"],
        &["tab", "policy", "12", "--clear"],
        &["tab", "ls"],
        &["tab", "rm", "123"],
        &["tab", "switch", "123"],
        &["plan", "--steps", "[{\"method\":\"click\"}]"],
        &["plan", "--steps", "[{\"action\":\"click\"}]"],
        &[
            "plan",
            "--steps-file",
            "plan.json",
            "--wait-timeout-ms",
            "3000",
        ],
        &["plan", "--stdin"],
        &["plan", "--", "fill", "@e1", "Ada"],
        &["plan", "step", "click"],
        &["plan", "view"],
        &["step", "click", "--ref", "@e1"],
        &["step", "--action", "click", "--params", "{}"],
        &["step", "navigate", "--url", "https://example.com/"],
        &["view"],
        &["view", "notes.txt", "--find", "x"],
        &["recipe", "list"],
        &["recipe", "show", "x"],
        &["recipe", "save", "x", "--file", "r.json"],
        &["recipe", "draft", "--name", "x", "--session", "abcd"],
        &["recipe", "approve", "x", "--confirm-human", "--by", "alice"],
        &["recipe", "run", "x", "--param", "city=上海"],
        &["open"],
        &["open", "https://example.com/"],
        &[
            "open",
            "https://example.com/",
            "--observe",
            "--max-tokens",
            "100",
        ],
        &[
            "open",
            "https://example.com/",
            "--wait-for",
            "就绪",
            "--timeout-ms",
            "1000",
        ],
        &["open", "file:///C:/x/y.html"],
        &["extract"],
        &["extract", "--selector", "table"],
        &["extract", "--format", "csv", "--out", "people.csv"],
        &["extract", "discover", "--max-targets", "16"],
        &[
            "extract", "table", "--target", "1", "--format", "csv", "--out", "x.csv",
        ],
        &["extract", "table", "--selector", "#people"],
        &[
            "extract",
            "list",
            "--selector",
            "#items",
            "--item-selector",
            "li",
            "--fields-json",
            "[{\"name\":\"text\"}]",
        ],
        &["wait-for-element", "#submit"],
        &[
            "wait-for-element",
            "--ref",
            "@e2",
            "--state",
            "visible",
            "--timeout",
            "20s",
        ],
        &[
            "wait-for-navigation",
            "--wait-until",
            "networkidle",
            "--timeout",
            "45s",
        ],
        &["video", "start", "--duration", "10s"],
        &["video", "save", "rec", "--out", "demo.webm"],
        &["video", "merge", "a.webm", "b.webm", "--out", "m.webm"],
        &[
            "video",
            "split",
            "f.webm",
            "--out-dir",
            "parts",
            "--parts",
            "2",
        ],
        &[
            "video",
            "trim",
            "f.webm",
            "--out",
            "clip.webm",
            "--start",
            "0s",
            "--end",
            "5s",
        ],
        &["video", "prune", "--ttl", "0"],
        &["video", "info", "demo.webm"],
        &["longshot", "recover", "ls-1", "--out", "shot.png"],
        &["record", "start", "--include-agent", "--blocking"],
        &[
            "record",
            "start",
            "--url",
            "https://example.com/",
            "--trace-version",
            "3",
        ],
        &["record", "export", "--out", "trace"],
        &["trace", "start"],
        &["trace", "summary", "trace.json"],
        &["trace", "summary", "--file", "trace.json", "--limit", "20"],
        &["trace", "view", "trace.json", "--out", "viewer.html"],
        &["trace", "diff", "a.json", "b.json"],
        &[
            "debug", "requests", "--status", "200", "--kind", "business", "--limit", "20",
        ],
        &[
            "debug", "request", "5", "--part", "headers", "--offset", "0",
        ],
        &[
            "debug",
            "rule_add",
            "--rule",
            "{\"urlPattern\":\"*/api/*\",\"action\":\"block\"}",
        ],
        &["debug", "rule_add", "--rule-file", "rule.json"],
        &["debug", "query", "--file", "a.json"],
        &["debug", "query", "--dir", "out"],
        &["debug", "archive", "--output", "archive.json"],
        &["debug", "har", "--output", "net.har"],
        &["debug", "har-import", "net.har", "--output", "archive.json"],
        &["debug", "rule_export", "--output", "rules.json"],
        &["debug", "rule_import", "--file", "rules.json"],
        &["debug", "export", "--output", "debug.json"],
        &["debug", "archives", "--dir", "out"],
        &["debug", "replay", "5"],
        &["debug", "replay", "--replay-file", "run.har"],
    ];
    let mut problems = Vec::new();
    for argv in valid {
        match validate_with_env(&parse(argv), &SessionEnv::default()) {
            Ok(()) => {}
            Err(error) => problems.push(format!("{argv:?} -> {}", describe(&error))),
        }
    }
    assert!(
        problems.is_empty(),
        "合法调用被误拒：\n{}",
        problems.join("\n")
    );
}

#[test]
fn untargeted_commands_are_left_to_existing_paths() {
    // status/read/click 等不在目标命令表里；未知命令仍由 entry 的既有路径报错。
    for argv in [
        &["status"][..],
        &["read", "@e1"],
        &["click", "#x"],
        &["browsers"],
        &["frobnicate"],
        &["daemon", "status"],
    ] {
        assert!(
            validate_with_env(&parse(argv), &SessionEnv::default()).is_ok(),
            "{argv:?} 不应被参数契约层拦截"
        );
    }
}

#[test]
fn aliases_are_checked_against_the_normalized_command() {
    // wait → wait-for-element：错误信封的 command 也归一。
    let parsed = parse(&["wait"]);
    assert_eq!(
        arg_contract::envelope_command(&parsed).as_deref(),
        Some("wait-for-element")
    );
    let error = expect_error(&["wait"], &SessionEnv::default());
    assert_eq!(error.code, "E_ARG_MISSING");
    assert!(error
        .usage
        .as_deref()
        .unwrap_or_default()
        .starts_with("bridge wait-for-element"));

    // tab ls/rm/switch 归一后按 list/close/select 校验。
    let error = expect_error(&["tab", "rm", "abc"], &SessionEnv::default());
    assert_eq!(error.code, "E_ARG_TYPE");
    assert!(error.message.contains("<tabId>"));
    let error = expect_error(&["tab", "ls", "--limit", "5"], &SessionEnv::default());
    assert_eq!(error.code, "E_UNKNOWN_FLAG");
    assert!(error.message.contains("bridge tab list"));
}

#[test]
fn session_env_fallback_matches_node_layers() {
    // 隐式 scope（如 DSH_SESSION_ID）让参数层放行，命令层再报 E_ARG_USAGE：
    // 与 Node 在宿主注入会话 scope 时的分层一致，避免把矩阵里的合法调用误拒。
    let scope = SessionEnv {
        bb_session: None,
        bb_session_scope: Some("scope-1".to_string()),
        dsh_session_id: None,
    };
    assert!(validate_with_env(&parse(&["session", "claim-control"]), &scope).is_ok());
    assert!(validate_with_env(&parse(&["session", "control"]), &scope).is_ok());

    let dsh = SessionEnv {
        dsh_session_id: Some("dsh-1".to_string()),
        ..SessionEnv::default()
    };
    assert!(validate_with_env(&parse(&["session", "claim-control"]), &dsh).is_ok());

    // session stop 的隐式来源由命令层拒绝；这里复刻该层文案（含 --keep 的用法差异）。
    for env in [&scope, &dsh] {
        let error = expect_error(&["session", "stop"], env);
        assert_eq!(error.code, "E_ARG_MISSING");
        assert_eq!(error.message, "缺少 sessionId（或使用 --all 停止全部）");
        assert_eq!(
            error.hint.as_deref(),
            Some("给出 sessionId，或用 --all 停止全部会话。")
        );
        assert_eq!(
            error.usage.as_deref(),
            Some("bridge session stop <sessionId> [--keep] | bridge session stop --all")
        );
    }
    // 干净环境走参数层文案。
    let error = expect_error(&["session", "stop"], &SessionEnv::default());
    assert_eq!(error.message, "缺少要停止的会话");

    // BB_SESSION 提供会话值：参数层放行；session stop 的命令层仍只认位置参数/--session。
    let bb = SessionEnv {
        bb_session: Some("abcd".to_string()),
        ..SessionEnv::default()
    };
    assert!(validate_with_env(&parse(&["session", "run-log"]), &bb).is_ok());
    assert!(validate_with_env(&parse(&["recipe", "draft", "--name", "x"]), &bb).is_ok());
    let error = expect_error(&["session", "stop"], &bb);
    assert_eq!(error.message, "缺少 sessionId（或使用 --all 停止全部）");

    // 显式 --session / 位置参数优先于环境来源。
    let error = expect_error(&["session", "stop", "abcd", "--session", "wxyz"], &bb);
    assert_eq!(error.code, "E_ARG_CONFLICT");
    assert!(validate_with_env(&parse(&["session", "stop", "abcd"]), &scope).is_ok());
}

#[test]
fn human_error_omits_usage_line_when_hint_carries_it() {
    // session prepare 缺 --request-id：hint 是「用法：<usage>」，人类输出不再单列用法行。
    let error = expect_error(&["session", "prepare"], &SessionEnv::default());
    assert_eq!(error.code, "E_ARG_MISSING");
    assert!(error.usage.is_some());
    assert!(error
        .hint
        .as_deref()
        .unwrap_or_default()
        .starts_with("用法："));
    let human = arg_contract::human_error(&error);
    assert!(human.usage.is_none());
    assert!(!render_human(&error).contains("\n  用法："));

    // 普通 hint 不包含 usage：保留用法行。
    let error = expect_error(&["session", "start", "--share"], &SessionEnv::default());
    let human = arg_contract::human_error(&error);
    assert_eq!(human.usage, error.usage);
    assert!(render_human(&error).contains("\n  用法："));

    // key-value 分支没有 hint/usage（Node 侧 extra 传参形态如此）。
    let error = expect_error(
        &["recipe", "run", "x", "--param", "city"],
        &SessionEnv::default(),
    );
    assert_eq!(error.code, "E_ARG_TYPE");
    assert!(error.hint.is_none());
    assert!(error.usage.is_none());
    assert_eq!(
        render_human(&error),
        "参数错误：`--param` 需要 key=value，收到 \"city\"\n  代码：E_ARG_TYPE\n运行 bridge -h 查看用法\n"
    );
}

#[test]
fn every_declared_custom_check_has_an_implementation() {
    // 生成器只输出规则标识；这里防止数据里出现 Rust 未实现的标识导致校验被静默跳过。
    const KNOWN: &[&str] = &[
        "controller",
        "request-id",
        "session-required",
        "session-stop",
        "session-rebind-tab",
        "session-release-control-absent",
        "session-handoff",
        "require-to-window",
        "policy-at-least-one",
        "plan-sources",
        "plan-steps",
        "step-method",
        "view-mode",
        "require-file",
        "recipe-draft",
        "human-gate",
        "open-checks",
        "extract-default",
        "extract-discover",
        "extract-table",
        "extract-list",
        "target-source",
        "control-json",
        "require-out",
        "require-out-dir",
        "trace-file",
        "har-import",
        "require-output",
        "rule-add",
        "rule-import",
        "archives-dir",
        "debug-query",
    ];
    let raw: serde_json::Value = serde_json::from_str(include_str!("arg-contract-data.json"))
        .expect("arg-contract-data.json 损坏");
    let mut unknown = Vec::new();
    let mut seen = 0usize;
    for (command, spec) in raw["commands"].as_object().expect("commands 缺失") {
        for (sub, sub_spec) in spec["subs"].as_object().expect("subs 缺失") {
            for check in sub_spec["checks"].as_array().expect("checks 缺失") {
                seen += 1;
                let check = check.as_str().unwrap_or_default();
                if !KNOWN.contains(&check) {
                    unknown.push(format!("{command}/{sub}: {check}"));
                }
            }
        }
    }
    assert!(seen > 0, "数据里没有任何自定义检查");
    assert!(
        unknown.is_empty(),
        "未实现的自定义检查：{}",
        unknown.join(", ")
    );
}

#[test]
fn plan_steps_shape_is_checked_before_dispatch() {
    for (argv, expected) in [
        (&["plan", "--steps", "[]"][..], "--steps 需要非空数组"),
        (&["plan", "--steps", "{}"][..], "--steps 需要非空数组"),
        (&["plan", "--steps", "[{}]"][..], "第 1 步缺少 method"),
        (&["plan", "--steps", "[[]]"][..], "第 1 步不是对象"),
        (
            &[
                "plan",
                "--steps",
                "[{\"method\":\"click\"},{\"method\":\"\"}]",
            ][..],
            "第 2 步缺少 method",
        ),
    ] {
        let error = expect_error(argv, &SessionEnv::default());
        assert_eq!(error.code, "E_ARG_TYPE", "{argv:?}");
        assert_eq!(error.message, expected, "{argv:?}");
        assert_eq!(
            error.usage.as_deref(),
            Some("bridge plan --steps <json>"),
            "{argv:?}"
        );
    }
    // 非数组/空数组的 hint 是示例；元素级错误是每一步的形状说明。
    let error = expect_error(&["plan", "--steps", "[]"], &SessionEnv::default());
    assert!(error
        .hint
        .as_deref()
        .unwrap_or_default()
        .starts_with("示例：--steps "));
    let error = expect_error(&["plan", "--steps", "[{}]"], &SessionEnv::default());
    assert_eq!(
        error.hint.as_deref(),
        Some("每一步形如 {\"method\":\"click\",\"params\":{...}}。")
    );
}
