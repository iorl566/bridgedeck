//! `state_ops` 组单测：命令认领与"不假装成功"的边界（不联网）。

use super::*;
use crate::args;

fn parsed(items: &[&str]) -> Args {
    let owned: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
    args::parse(&owned).expect("测试参数语法应合法")
}

#[test]
fn claims_state_ops_commands() {
    for name in [
        "version",
        "schema",
        "logs",
        "audit",
        "doctor",
        "daemon",
        "settings",
        "ledger",
        "ui",
        "webmcp",
        "diagnose",
        "exec",
        "mcp-install",
        "update",
        "mcp",
    ] {
        assert_eq!(parsed(&[name]).command(), Some(name));
    }
    assert!(dispatch(&parsed(&["status"])).is_none());
}

#[test]
fn exec_without_source_reports_usage() {
    let error = dispatch(&parsed(&["exec"]))
        .expect("exec 应被认领")
        .expect_err("缺脚本内容应报参数错误");
    assert_eq!(error.code, "E_ARG_USAGE");
    assert!(error.message.contains("--file"));
}

#[test]
fn update_and_mcp_install_are_claimed_and_do_not_pretend() {
    // update 无子命令：只读状态并退出 0；mcp-install 在未知客户端上明确报参数错误。
    let update = super::update_cmd::run(&parsed(&["update"])).expect("update 默认应成功");
    assert_eq!(update, 0);
    let error = super::mcp_install::run(&parsed(&["mcp-install", "--client", "not-a-client"]))
        .expect_err("未知客户端应报参数错误");
    assert_eq!(error.code, "E_ARG_USAGE");
}

#[test]
fn daemon_without_sub_reports_usage() {
    let error = daemon(&parsed(&["daemon"])).expect_err("缺子命令应报用法");
    assert!(error.message.contains("daemon start [--daemon-idle"));
}

#[test]
fn diagnose_requires_session() {
    let error = diagnose(&parsed(&["diagnose"])).expect_err("缺 --session 应报错");
    assert!(error.message.contains("--session"));
}

#[test]
fn ledger_resolve_requires_id() {
    let error = ledger(&parsed(&["ledger", "resolve"])).expect_err("缺 id 应报错");
    assert!(error.message.contains("<id>"));
}

#[test]
fn install_skill_lists_targets_and_installs_embedded_bundle() {
    // --list：至少包含 dsh，且 JSON 走 output 层（这里只验证纯函数面）。
    let rows = install_skill::targets();
    assert!(rows.iter().any(|(name, _)| *name == "dsh"));
    assert!(rows.iter().any(|(name, _)| *name == "claude-code"));

    // 安装到临时目录：写入 SKILL.md + references + manifest，且二次安装跳过。
    let dir = std::env::temp_dir().join(format!("bb-skill-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut files = std::collections::BTreeMap::new();
    files.insert("SKILL.md".to_string(), "# test skill\n".to_string());
    files.insert("references/a.md".to_string(), "ref a\n".to_string());
    let manifest = install_skill::install_files(&dir, &files, false)
        .expect("安装应成功")
        .expect("首次安装不应跳过");
    assert_eq!(manifest["name"], "BridgeDeck skill");
    assert!(dir.join("SKILL.md").exists());
    assert!(dir.join("references").join("a.md").exists());
    assert!(dir.join(".bridge-skill.json").exists());

    let skipped = install_skill::install_files(&dir, &files, false).expect("二次安装应成功");
    assert!(skipped.is_none(), "已存在且未 --force 时应跳过");

    let replaced = install_skill::install_files(&dir, &files, true).expect("--force 应成功");
    assert!(replaced.is_some());

    // 内嵌包内容非空（SKILL.md 与 14 个 references）。
    assert!(install_skill::embedded_files().len() >= 15);
    let _ = std::fs::remove_dir_all(&dir);
}
