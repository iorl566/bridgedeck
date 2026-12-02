//! P6 集成测试：`update install`（tar 归档）+ `update rollback` 真实文件替换与恢复。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("bb-update-{tag}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&path).expect("dir");
    path
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn run_cli(args: &[&str], home: &Path) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_bb-cli"))
        .args(args)
        .env("BB_HOME", home)
        .env("BB_PORT", "59991")
        .env("BB_AUTO_START", "0")
        .env("BB_NO_PROBE", "1")
        .output()
        .expect("运行 bb-cli");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.code().unwrap_or(-1), text)
}

#[test]
fn install_swaps_managed_binaries_and_rollback_restores() {
    let home = temp_dir("home");
    let dest = temp_dir("dest");
    let staging = temp_dir("staging");
    std::fs::write(dest.join(exe("bb-cli")), b"old-cli").expect("old cli");
    std::fs::write(dest.join(exe("bb-daemon")), b"old-daemon").expect("old daemon");
    std::fs::write(staging.join(exe("bb-cli")), b"new-cli").expect("new cli");
    std::fs::write(staging.join(exe("bb-daemon")), b"new-daemon").expect("new daemon");
    let archive = dest.join("update.tar");
    let status = Command::new("tar")
        .args(["-cf"])
        .arg(&archive)
        .arg("-C")
        .arg(&staging)
        .arg(exe("bb-cli"))
        .arg(exe("bb-daemon"))
        .status()
        .expect("tar 创建归档");
    assert!(status.success(), "tar 创建归档失败");

    let (code, text) = run_cli(
        &[
            "update",
            "install",
            "--from",
            archive.to_str().expect("path"),
            "--dest",
            dest.to_str().expect("path"),
            "--no-restart",
            "--json",
        ],
        &home,
    );
    assert_eq!(code, 0, "install 应成功：{text}");
    assert_eq!(
        std::fs::read(dest.join(exe("bb-cli"))).expect("cli"),
        b"new-cli"
    );
    assert_eq!(
        std::fs::read(dest.join(exe("bb-daemon"))).expect("daemon"),
        b"new-daemon"
    );
    // P0.2：安装后应留下可诊断的 update-state.json（result=succeeded）。
    let state = std::fs::read_to_string(home.join("update-state.json")).expect("update-state.json");
    let state: serde_json::Value = serde_json::from_str(&state).expect("state json");
    assert_eq!(state["result"], "succeeded", "{state}");
    assert!(
        state["stage"] == "install" || state["stage"] == "handover",
        "{state}"
    );

    // 备份目录与 install.json
    let rollback_root = dest.join(".rollback");
    let backups: Vec<PathBuf> = std::fs::read_dir(&rollback_root)
        .expect("rollback dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backups.len(), 1, "应有且仅有一个备份目录");
    let backup_dir = &backups[0];
    let record = std::fs::read_to_string(backup_dir.join("install.json")).expect("install.json");
    assert!(record.contains("entries"), "{record}");
    assert_eq!(
        std::fs::read(backup_dir.join(exe("bb-cli"))).expect("backup cli"),
        b"old-cli"
    );

    // 回滚
    let (code, text) = run_cli(
        &[
            "update",
            "rollback",
            backup_dir.to_str().expect("path"),
            "--json",
        ],
        &home,
    );
    assert_eq!(code, 0, "rollback 应成功：{text}");
    assert_eq!(
        std::fs::read(dest.join(exe("bb-cli"))).expect("restored cli"),
        b"old-cli"
    );
    assert_eq!(
        std::fs::read(dest.join(exe("bb-daemon"))).expect("restored daemon"),
        b"old-daemon"
    );

    for dir in [home, dest, staging] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
