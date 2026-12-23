//! 在线升级的"安装/回滚/暂存应用/拉取清单/布局迁移"。
//!
//! 布局（按目标目录探测，不绑定具体版本号）：
//! - `single`：只有 `bridge(.exe)`（单文件布局）；首次升级后可附带 `extension/`、`sdk/`、`skill/`
//!   数据与 `bin/bridge.cmd` 启动器；
//! - `legacy-rust`：`bb-cli` / `bb-daemon` / `bb-mcp` / `bb-remote` 四个可执行文件；
//! - `legacy-node`：`bin/node(.exe)` + `bin/bridge(.cmd)` + `cli/bridge.mjs` + `daemon/` + `mcp/`
//!   + `package.json`（0.4.6 便携布局）。
//!
//! 行为：
//! - 归档解包用系统 `tar`（Windows 10+ 自带 bsdtar，同时支持 zip/tar.gz）；
//! - 备份目录默认 `<dest>/.rollback/<stamp>`，写 `install.json`（entries 记录每个文件/目录原本是否存在）；
//! - 单文件更新：`bridge(.exe)` 原子替换；旧布局的二进制/兼容 shim 先移入备份再清理；
//!   `extension/`、`sdk/`、`skill/` 保留，归档里带了新内容则一并替换；写 `.bridge-install.json`
//!   记录布局/版本；
//! - 回滚按 install.json 恢复（文件与目录），保留最近 3 份备份；
//! - 可选 `--manifest` 做 sha256 校验；可选重启（`--no-restart` 关闭），重启失败自动回滚；
//! - `update migrate` 只报告迁移计划；`--apply`（或 `update apply`/`update install` 自动探测）
//!   才真正执行。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::update_state;

/// 旧 Rust 多文件布局的受管文件名（不含扩展名）。
const LEGACY_RUST: [&str; 4] = ["bb-cli", "bb-daemon", "bb-mcp", "bb-remote"];
/// 单文件布局的可执行文件 stem。
const SINGLE_STEM: &str = "bridge";
const KEEP_BACKUPS: usize = 3;
/// 单文件安装记录（布局/版本/迁移来源）。
const INSTALL_MANIFEST: &str = ".bridge-install.json";
/// 迁移时保留/随包更新的数据目录。
const PAYLOAD_DIRS: [&str; 3] = ["extension", "sdk", "skill"];

fn managed_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

fn resolve(value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

fn home() -> PathBuf {
    bb_client::discovery::resolve_home()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

fn stamp() -> String {
    format!("{}-{}", now_ms(), std::process::id())
}

/// 运行时错误以 Node 风格错误码输出并返回退出码 1。
fn fail(args: &Args, code: &str, message: &str) -> i32 {
    if args.json {
        output::emit_page_success(
            "update",
            &json!({"ok": false, "error": {"code": code, "message": message}}),
        );
    } else {
        output::print_text_error(code, message);
    }
    1
}

// ---------------------------------------------------------------------------
// 布局探测
// ---------------------------------------------------------------------------

/// 安装目录布局。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Single,
    LegacyRust,
    LegacyNode,
    Empty,
}

impl Layout {
    pub fn as_str(self) -> &'static str {
        match self {
            Layout::Single => "single",
            Layout::LegacyRust => "legacy-rust",
            Layout::LegacyNode => "legacy-node",
            Layout::Empty => "empty",
        }
    }

    pub fn is_legacy(self) -> bool {
        matches!(self, Layout::LegacyRust | Layout::LegacyNode)
    }

    fn label(self) -> &'static str {
        match self {
            Layout::Single => "单文件安装",
            Layout::LegacyRust => "旧多文件安装（bb-cli/bb-daemon/bb-mcp/bb-remote）",
            Layout::LegacyNode => "旧便携布局（cli/daemon/mcp）",
            Layout::Empty => "未识别的安装目录",
        }
    }
}

/// 探测安装目录布局：`bridge` 优先，其次旧多文件二进制，其次旧便携布局。
pub fn detect_layout(dest: &Path) -> Layout {
    if dest.join(managed_name(SINGLE_STEM)).is_file() {
        return Layout::Single;
    }
    if LEGACY_RUST
        .iter()
        .any(|stem| dest.join(managed_name(stem)).is_file())
    {
        return Layout::LegacyRust;
    }
    let node_markers = [
        "cli/bridge.mjs",
        "daemon/server.mjs",
        "mcp/server.mjs",
        "bin/bridge.cmd",
        "bin/bridge",
    ];
    if node_markers.iter().any(|rel| {
        let mut path = dest.to_path_buf();
        for part in rel.split('/') {
            path.push(part);
        }
        path.is_file()
    }) {
        return Layout::LegacyNode;
    }
    Layout::Empty
}

/// 旧便携布局里的兼容/运行时文件；只有确认存在 Node 布局标记时才清理这些名字，
/// 避免误删单文件安装目录里同名的无关数据。
fn node_payload_present(dest: &Path) -> bool {
    [
        "cli/bridge.mjs",
        "daemon/server.mjs",
        "mcp/server.mjs",
        "bin/node.exe",
        "bin/node",
    ]
    .iter()
    .any(|rel| {
        let mut path = dest.to_path_buf();
        for part in rel.split('/') {
            path.push(part);
        }
        path.exists()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CleanupAction {
    /// 备份后移除。
    Remove,
    /// 备份旧启动器后写成指向 `bridge(.exe)` 的新启动器。
    ReplaceLauncher,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CleanupItem {
    rel: String,
    action: CleanupAction,
}

impl CleanupItem {
    fn action_name(&self) -> &'static str {
        match self.action {
            CleanupAction::Remove => "backup-remove",
            CleanupAction::ReplaceLauncher => "backup-replace",
        }
    }
}

/// 需要在迁移时清理/替换的旧文件（只返回实际存在的项）。
fn cleanup_items(dest: &Path) -> Vec<CleanupItem> {
    let mut items = Vec::new();
    // 旧多文件二进制：任何布局下都清理残留。
    for stem in LEGACY_RUST {
        let rel = managed_name(stem);
        if dest.join(&rel).is_file() {
            items.push(CleanupItem {
                rel,
                action: CleanupAction::Remove,
            });
        }
    }
    if node_payload_present(dest) {
        for rel in [
            "bin/node.exe",
            "bin/node",
            "cli",
            "daemon",
            "lib",
            "mcp",
            "package.json",
            "tools/install-update.mjs",
            "tools/make-cert.ps1",
        ] {
            if dest.join(rel).exists() {
                items.push(CleanupItem {
                    rel: rel.to_string(),
                    action: CleanupAction::Remove,
                });
            }
        }
        for rel in ["bin/bridge.cmd", "bin/bridge"] {
            if dest.join(rel).is_file() {
                items.push(CleanupItem {
                    rel: rel.to_string(),
                    action: CleanupAction::ReplaceLauncher,
                });
            }
        }
    }
    items
}

fn launcher_content(rel: &str) -> String {
    if rel.ends_with(".cmd") || rel.ends_with(".bat") {
        "@echo off\r\nsetlocal\r\n\"%~dp0..\\bridge.exe\" %*\r\nexit /b %ERRORLEVEL%\r\n"
            .to_string()
    } else {
        "#!/bin/sh\nexec \"$(dirname \"$0\")/../bridge\" \"$@\"\n".to_string()
    }
}

/// 读取安装记录（`.bridge-install.json`）里的版本；缺省回退到 `package.json`。
fn installed_version(dest: &Path) -> Option<String> {
    if let Ok(text) = std::fs::read_to_string(dest.join(INSTALL_MANIFEST)) {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if let Some(version) = value.get("version").and_then(Value::as_str) {
                if !version.is_empty() && version != "unknown" {
                    return Some(version.to_string());
                }
            }
        }
    }
    read_version(dest)
}

// ---------------------------------------------------------------------------
// update install / apply / rollback / migrate
// ---------------------------------------------------------------------------

/// `update install --from <archive> [--dest <dir>] [--manifest <json>] [--no-restart]`
pub fn install(args: &Args) -> Result<i32, ArgError> {
    install_inner(args, None)
}

fn install_inner(args: &Args, stage_version: Option<String>) -> Result<i32, ArgError> {
    if let Some(rollback_dir) = args.flags.text("rollback") {
        return restore(args, &resolve(rollback_dir));
    }
    let Some(from) = args.flags.text("from") else {
        return Err(ArgError::new(
            "update install 需要 --from <zip|tar.gz>（或 --rollback <备份目录>）",
        ));
    };
    let archive = resolve(from);
    if !archive.is_file() {
        return Ok(fail(
            args,
            "E_NOT_FOUND",
            &format!("更新包不存在：{}", archive.display()),
        ));
    }
    let dest = args
        .flags
        .text("dest")
        .map(resolve)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .ok_or_else(|| ArgError::new("无法确定安装目录（用 --dest 指定）"))?;
    if !dest.is_dir() {
        return Ok(fail(
            args,
            "E_NOT_FOUND",
            &format!("目标目录不存在：{}", dest.display()),
        ));
    }
    // 不可写目录直接 skip（记录 skipReason=not_writable），不进入安装。
    let probe = dest.join(format!(".bb-write-probe-{}", std::process::id()));
    if std::fs::write(&probe, b"probe").is_err() {
        let _ = update_state::skipped(
            "command",
            "unknown",
            &dest.join(managed_name(SINGLE_STEM)),
            "not_writable",
        );
        return Ok(fail(
            args,
            "E_UPDATE",
            &format!(
                "安装目录不可写：{}（请用安装它的包管理器/管理员权限升级）",
                dest.display()
            ),
        ));
    }
    let _ = std::fs::remove_file(&probe);
    let mut version: Option<String> = stage_version;
    if let Some(manifest_path) = args.flags.text("manifest") {
        let manifest_path = resolve(manifest_path);
        let text = match std::fs::read_to_string(&manifest_path) {
            Ok(text) => text,
            Err(error) => {
                return Ok(fail(
                    args,
                    "E_RELEASE_INVALID",
                    &format!("读取发布清单失败：{error}"),
                ))
            }
        };
        let manifest: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                return Ok(fail(
                    args,
                    "E_RELEASE_INVALID",
                    &format!("发布清单不是合法 JSON：{error}"),
                ))
            }
        };
        let archive_name = archive
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_string();
        let artifact = manifest
            .get("artifacts")
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter().find(|item| {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    let file = item.get("file").and_then(Value::as_str).unwrap_or("");
                    name == archive_name
                        || Path::new(file).file_name().and_then(|value| value.to_str())
                            == Some(archive_name.as_str())
                })
            })
            .cloned();
        let Some(artifact) = artifact else {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("发布清单里没有该更新包：{archive_name}"),
            ));
        };
        let expected = artifact
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if expected.is_empty() {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                "发布清单缺少 artifact sha256",
            ));
        }
        let content = std::fs::read(&archive).unwrap_or_default();
        let actual = crate::sha256::sha256_hex(&content);
        if actual != expected {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                "更新包 sha256 与发布清单不一致",
            ));
        }
        version = manifest
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string);
    }

    let temp = home().join("update-unpack").join(stamp());
    if let Err(message) = extract(&archive, &temp) {
        return Ok(fail(args, "E_UPDATE", &message));
    }
    let Some(new_root) = find_root(&temp) else {
        let _ = std::fs::remove_dir_all(&temp);
        return Ok(fail(
            args,
            "E_UPDATE",
            "更新包里没有 bridge(.exe) 或 bb-* 可执行文件（不是 BridgeDeck 更新包）",
        ));
    };
    if version.is_none() {
        version = read_version(&new_root);
    }
    let package = package_layout(&new_root);
    // `--dry-run`: validate + report the plan, never touch the installation directory.
    if args.flags.enabled("dry-run") {
        if package == Layout::Empty {
            let _ = std::fs::remove_dir_all(&temp);
            return Ok(fail(args, "E_UPDATE", "更新包里没有可安装的可执行文件"));
        }
        if package == Layout::LegacyNode {
            let _ = std::fs::remove_dir_all(&temp);
            return Ok(fail(
                args,
                "E_UPDATE",
                "更新包是旧便携布局（cli/bridge.mjs）；单文件 CLI 只安装包含 bridge.exe 的更新包",
            ));
        }
        let dest_layout = detect_layout(&dest);
        if package == Layout::LegacyRust
            && (dest_layout == Layout::Single || dest_layout == Layout::LegacyNode)
        {
            let _ = std::fs::remove_dir_all(&temp);
            let message = if dest_layout == Layout::Single {
                "目标目录是单文件安装；旧多文件更新包不能覆盖单文件布局（请使用包含 bridge.exe 的更新包）"
            } else {
                "目标目录是旧便携布局；该更新包不包含 bridge.exe，无法迁移到单文件（请使用包含 bridge.exe 的更新包）"
            };
            return Ok(fail(args, "E_UPDATE", message));
        }
        let mut plan = if package == Layout::Single {
            migration_plan(&dest, Some(&new_root), version.clone(), false)
        } else {
            legacy_install_plan(&new_root, &dest, version.clone())
        };
        plan["command"] = json!("install");
        plan["dryRun"] = json!(true);
        plan["from"] = json!(archive.display().to_string());
        let _ = std::fs::remove_dir_all(&temp);
        return Ok(emit_install_plan(args, plan));
    }
    let outcome = match package {
        Layout::Single => run_single_install(
            args,
            &new_root.join(managed_name(SINGLE_STEM)),
            Some(&new_root),
            &dest,
            version.clone(),
        ),
        Layout::LegacyRust => {
            let dest_layout = detect_layout(&dest);
            if dest_layout == Layout::Single {
                Err("目标目录是单文件安装；旧多文件更新包不能覆盖单文件布局（请使用包含 bridge.exe 的更新包）".to_string())
            } else if dest_layout == Layout::LegacyNode {
                Err("目标目录是旧便携布局；该更新包不包含 bridge.exe，无法迁移到单文件（请使用包含 bridge.exe 的更新包）".to_string())
            } else {
                install_legacy(args, &new_root, &dest, version.clone())
            }
        }
        Layout::LegacyNode => Err(
            "更新包是旧便携布局（cli/bridge.mjs）；单文件 CLI 只安装包含 bridge.exe 的更新包"
                .to_string(),
        ),
        Layout::Empty => Err("更新包里没有可安装的可执行文件".to_string()),
    };
    let _ = std::fs::remove_dir_all(&temp);
    match outcome {
        Ok(outcome) => {
            emit_install_result(args, &outcome);
            Ok(0)
        }
        Err(message) => Ok(fail(args, "E_UPDATE", &message)),
    }
}

/// `update install --rollback <dir>` / `update rollback <dir>`
pub fn rollback(args: &Args) -> Result<i32, ArgError> {
    let Some(dir) = args
        .flags
        .text("rollback")
        .or_else(|| args.command_args().get(1).map(String::as_str))
    else {
        return Err(ArgError::new(
            "update rollback 需要 <备份目录>（或 --rollback）",
        ));
    };
    restore(args, &resolve(dir))
}

fn restore(args: &Args, backup_dir: &Path) -> Result<i32, ArgError> {
    if !backup_dir.join("install.json").is_file() {
        return Ok(fail(
            args,
            "E_NOT_FOUND",
            &format!("回滚目录缺少 install.json：{}", backup_dir.display()),
        ));
    }
    match restore_from(backup_dir) {
        Ok(record) => {
            let result = json!({
                "ok": true,
                "result": {
                    "restored": record.get("version").cloned().unwrap_or(Value::Null),
                    "dest": record.get("dest").cloned().unwrap_or(Value::Null),
                    "backupDir": backup_dir.display().to_string(),
                }
            });
            if args.json {
                output::emit_page_success("update", &result);
            } else if !args.quiet {
                println!("已回滚到 {}", backup_dir.display());
            }
            Ok(0)
        }
        Err(error) => Ok(fail(args, "E_UPDATE", &error)),
    }
}

// ---------------------------------------------------------------------------
// 按 staging 目录应用 / 回滚（`update apply --staging` / `update rollback --backup`）
// ---------------------------------------------------------------------------

/// 只接受纯文件名（拒绝路径分隔符、`..`、盘符），防止清单/记录里的路径穿越。
fn safe_basename(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    Path::new(name).file_name().and_then(|value| value.to_str()) == Some(name)
}

/// 词法越界检查：`candidate` 必须位于 `base` 内（与 Node `assertInside` 一致）。
fn assert_inside(base: &Path, candidate: &Path, label: &str) -> Result<PathBuf, String> {
    if candidate != base && !candidate.starts_with(base) {
        return Err(format!("{label} 越界：{}", candidate.display()));
    }
    Ok(candidate.to_path_buf())
}

/// `path.relative(base, path)`（两者均为绝对路径）。
fn relative_to(base: &Path, path: &Path) -> String {
    let base_components: Vec<_> = base.components().collect();
    let path_components: Vec<_> = path.components().collect();
    let common = base_components
        .iter()
        .zip(path_components.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut out = PathBuf::new();
    for _ in common..base_components.len() {
        out.push("..");
    }
    for component in &path_components[common..] {
        out.push(component.as_os_str());
    }
    out.display().to_string()
}

/// 备份目录时间戳：`YYYYMMDDHHMMSS-<4 hex>`（与 Node 的 `.backup-<stamp>` 同形）。
fn backup_stamp() -> String {
    let compact: String = update_state::iso_now()
        .chars()
        .filter(|character| !matches!(character, '-' | ':' | 'T' | 'Z' | '.'))
        .collect();
    let prefix: String = compact.chars().take(14).collect();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let mixed = nanos ^ ((std::process::id() as u128) << 7) ^ (nanos >> 17);
    format!(
        "{prefix}-{:02x}{:02x}",
        (mixed & 0xff) as u8,
        ((mixed >> 8) & 0xff) as u8
    )
}

fn sha256_file(path: &Path) -> Result<String, String> {
    std::fs::read(path)
        .map(|content| crate::sha256::sha256_hex(&content))
        .map_err(|error| format!("读取 {} 失败：{error}", path.display()))
}

/// `update apply --staging <dir> --target <dir>`：把 staging 里的 artifact 写入目标目录，
/// 旧文件先备份到 `<target>/.backup-<stamp>` 并写 `backup.json`。
pub fn apply_staging(args: &Args) -> Result<i32, ArgError> {
    let Some(staging) = args.flags.text("staging") else {
        return Err(ArgError::new("update apply 需要 --staging <dir>"));
    };
    let Some(target_flag) = args.flags.text("target") else {
        return Err(ArgError::new("update apply 需要 --target <dir>"));
    };
    let staged_dir = resolve(staging);
    let record_path = staged_dir.join("staged.json");
    if !record_path.is_file() {
        return Ok(fail(
            args,
            "E_NOT_FOUND",
            &format!("staging 目录缺少 staged.json：{}", record_path.display()),
        ));
    }
    let record: Value = match std::fs::read_to_string(&record_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        Some(record) => record,
        None => {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("staged.json 不是合法 JSON：{}", record_path.display()),
            ))
        }
    };
    let target = resolve(target_flag);
    if let Err(error) = std::fs::create_dir_all(&target) {
        return Ok(fail(
            args,
            "E_UPDATE",
            &format!("创建目标目录失败（{}）：{error}", target.display()),
        ));
    }
    let backup_dir = target.join(format!(".backup-{}", backup_stamp()));
    if let Err(error) = std::fs::create_dir_all(&backup_dir) {
        return Ok(fail(
            args,
            "E_UPDATE",
            &format!("创建备份目录失败（{}）：{error}", backup_dir.display()),
        ));
    }

    let mut files: Vec<Value> = Vec::new();
    for item in record
        .get("artifacts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                "staged.json artifact 缺少 name",
            ));
        };
        if !safe_basename(name) {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("artifact name 含路径：{name}"),
            ));
        }
        let src = match assert_inside(&staged_dir, &staged_dir.join(name), "artifact src") {
            Ok(path) => path,
            Err(message) => return Ok(fail(args, "E_RELEASE_INVALID", &message)),
        };
        if !src.is_file() {
            return Ok(fail(
                args,
                "E_NOT_FOUND",
                &format!("staging 缺少文件：{}", src.display()),
            ));
        }
        let expected_sha256 = item
            .get("sha256")
            .and_then(Value::as_str)
            .map(str::to_lowercase);
        let actual_sha256 = match sha256_file(&src) {
            Ok(value) => value,
            Err(message) => return Ok(fail(args, "E_NOT_FOUND", &message)),
        };
        if expected_sha256.as_deref() != Some(actual_sha256.as_str()) {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("staging 文件哈希不匹配：{name}"),
            ));
        }
        let dest = match assert_inside(&target, &target.join(name), "artifact dest") {
            Ok(path) => path,
            Err(message) => return Ok(fail(args, "E_RELEASE_INVALID", &message)),
        };
        let existed = dest.is_file();
        let mut backup = Value::Null;
        let mut before_sha256 = Value::Null;
        if existed {
            let backup_file = backup_dir.join(name);
            if let Err(error) = std::fs::copy(&dest, &backup_file) {
                return Ok(fail(
                    args,
                    "E_UPDATE",
                    &format!("备份旧文件失败（{name}）：{error}"),
                ));
            }
            backup = json!(relative_to(&target, &backup_file));
            before_sha256 = json!(match sha256_file(&dest) {
                Ok(value) => value,
                Err(message) => return Ok(fail(args, "E_NOT_FOUND", &message)),
            });
        }
        if let Err(error) = std::fs::copy(&src, &dest) {
            return Ok(fail(
                args,
                "E_UPDATE",
                &format!("写入目标文件失败（{name}）：{error}"),
            ));
        }
        let written_sha256 = match sha256_file(&dest) {
            Ok(value) => value,
            Err(message) => return Ok(fail(args, "E_UPDATE", &message)),
        };
        if written_sha256 != actual_sha256 {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("写入后校验失败：{name}"),
            ));
        }
        files.push(json!({
            "name": name,
            "existed": existed,
            "backup": backup,
            "beforeSha256": before_sha256,
            "bytes": item.get("bytes").cloned().unwrap_or(Value::Null),
            "sha256": actual_sha256,
        }));
    }

    let version = record.get("version").cloned().unwrap_or(Value::Null);
    let backup_record = json!({
        "version": version,
        "target": target.display().to_string(),
        "backupDir": backup_dir.display().to_string(),
        "files": files,
        "createdAt": update_state::iso_now(),
    });
    let backup_text = format!(
        "{}\n",
        serde_json::to_string_pretty(&backup_record).unwrap_or_default()
    );
    if let Err(error) = std::fs::write(backup_dir.join("backup.json"), backup_text) {
        return Ok(fail(
            args,
            "E_UPDATE",
            &format!("写 backup.json 失败：{error}"),
        ));
    }
    let _ = update_state::write_patch(&json!({
        "lastApply": {
            "version": version,
            "target": target.display().to_string(),
            "backupDir": backup_dir.display().to_string(),
            "files": files.len(),
            "at": update_state::iso_now(),
        }
    }));
    let result = json!({
        "version": version,
        "target": target.display().to_string(),
        "backupDir": backup_dir.display().to_string(),
        "files": files,
    });
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": result}));
    } else if !args.quiet {
        println!(
            "已应用 v{} → {}",
            version.as_str().unwrap_or("?"),
            target.display()
        );
        for item in result["files"].as_array().cloned().unwrap_or_default() {
            println!(
                "  {}{}",
                item["name"].as_str().unwrap_or("?"),
                if item["existed"].as_bool() == Some(true) {
                    "（已备份）"
                } else {
                    "（新增）"
                }
            );
        }
        println!("回滚目录：{}", backup_dir.display());
    }
    Ok(0)
}

/// `update rollback --backup <dir>`：按 `backup.json` 还原旧文件、移除新增文件。
pub fn rollback_staging(args: &Args) -> Result<i32, ArgError> {
    let Some(backup_flag) = args.flags.text("backup") else {
        return Err(ArgError::new("update rollback 需要 --backup <dir>"));
    };
    let backup_dir = resolve(backup_flag);
    let record_path = backup_dir.join("backup.json");
    if !record_path.is_file() {
        return Ok(fail(
            args,
            "E_NOT_FOUND",
            &format!("备份目录缺少 backup.json：{}", record_path.display()),
        ));
    }
    let record: Value = match std::fs::read_to_string(&record_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        Some(record) => record,
        None => {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("backup.json 不是合法 JSON：{}", record_path.display()),
            ))
        }
    };
    let target = match record.get("target").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => resolve(value),
        _ => return Ok(fail(args, "E_RELEASE_INVALID", "backup.json 缺少 target")),
    };
    let mut restored: Vec<Value> = Vec::new();
    for item in record
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                "backup.json files 条目缺少 name",
            ));
        };
        if !safe_basename(name) {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("artifact name 含路径：{name}"),
            ));
        }
        let dest = match assert_inside(&target, &target.join(name), "artifact dest") {
            Ok(path) => path,
            Err(message) => return Ok(fail(args, "E_RELEASE_INVALID", &message)),
        };
        let existed = item
            .get("existed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if existed {
            let backup_file = match item
                .get("backup")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                Some(relative) => target.join(relative),
                None => backup_dir.join(name),
            };
            let backup_file = match assert_inside(&target, &backup_file, "rollback backup") {
                Ok(path) => path,
                Err(message) => return Ok(fail(args, "E_RELEASE_INVALID", &message)),
            };
            if !backup_file.is_file() {
                return Ok(fail(
                    args,
                    "E_NOT_FOUND",
                    &format!("备份文件缺失：{}", backup_file.display()),
                ));
            }
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(error) = std::fs::copy(&backup_file, &dest) {
                return Ok(fail(
                    args,
                    "E_UPDATE",
                    &format!("回滚写入失败（{name}）：{error}"),
                ));
            }
            if let Some(before) = item.get("beforeSha256").and_then(Value::as_str) {
                let actual = match sha256_file(&dest) {
                    Ok(value) => value,
                    Err(message) => return Ok(fail(args, "E_NOT_FOUND", &message)),
                };
                if actual != before.to_lowercase() {
                    return Ok(fail(
                        args,
                        "E_RELEASE_INVALID",
                        &format!("回滚后哈希不符：{name}"),
                    ));
                }
            }
        } else {
            let _ = std::fs::remove_file(&dest);
        }
        restored.push(json!({"name": name, "existed": existed}));
    }
    let version = record.get("version").cloned().unwrap_or(Value::Null);
    let result = json!({
        "version": version,
        "target": target.display().to_string(),
        "restored": restored,
    });
    let _ = update_state::write_patch(&json!({
        "lastRollback": {
            "version": version,
            "target": target.display().to_string(),
            "at": update_state::iso_now(),
        }
    }));
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": result}));
    } else if !args.quiet {
        println!(
            "已回滚 v{} ← {}",
            version.as_str().unwrap_or("?"),
            target.display()
        );
        for item in restored {
            println!(
                "  {}{}",
                item["name"].as_str().unwrap_or("?"),
                if item["existed"].as_bool() == Some(true) {
                    "（恢复旧文件）"
                } else {
                    "（移除新增文件）"
                }
            );
        }
    }
    Ok(0)
}

/// `update apply`：把 `update-stage.json` 里已暂存的第一个归档安装到当前安装目录。
pub fn apply(args: &Args) -> Result<i32, ArgError> {
    let state_path = home().join("update-stage.json");
    let text = match std::fs::read_to_string(&state_path) {
        Ok(text) => text,
        Err(_) => {
            return Ok(fail(
                args,
                "E_NOT_FOUND",
                "没有暂存记录（先运行 bridge update stage）",
            ))
        }
    };
    let state: Value = serde_json::from_str(&text)
        .map_err(|error| ArgError::new(format!("update-stage.json 不是合法 JSON：{error}")))?;
    let Some(path) = state
        .get("artifacts")
        .and_then(Value::as_array)
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("path"))
        .and_then(Value::as_str)
    else {
        return Ok(fail(
            args,
            "E_UPDATE",
            "update-stage.json 里没有可安装的 artifact",
        ));
    };
    let stage_version = state
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string);
    // 复用 install：把 --from 指向暂存 artifact；其余参数透传。
    let mut argv: Vec<String> = vec!["update".to_string(), "install".to_string()];
    argv.push("--from".to_string());
    argv.push(path.to_string());
    for (flag, key) in [("dest", "dest"), ("manifest", "manifest")] {
        if let Some(value) = args.flags.text(flag) {
            argv.push(format!("--{key}"));
            argv.push(value.to_string());
        }
    }
    if args.flags.enabled("no-restart") {
        argv.push("--no-restart".to_string());
    }
    if args.flags.enabled("dry-run") {
        argv.push("--dry-run".to_string());
    }
    if args.json {
        argv.push("--json".to_string());
    }
    let parsed = crate::args::parse(&argv)?;
    // `update apply` 自动探测旧布局并迁移到单文件（由 install_inner 完成）。
    install_inner(&parsed, stage_version)
}

/// `update migrate [--from <archive>] [--dest <dir>] [--apply] [--check|--dry-run] [--no-restart]`
///
/// 不带 `--apply` 时只输出迁移计划（人类可读或 `--json`）；`--apply` 才真正改写安装目录。
/// `--from` 指向含 `bridge.exe` 的更新包；缺省使用当前正在运行的 `bridge.exe`。
pub fn migrate(args: &Args) -> Result<i32, ArgError> {
    let dest = args
        .flags
        .text("dest")
        .map(resolve)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .ok_or_else(|| ArgError::new("无法确定安装目录（用 --dest 指定）"))?;
    if !dest.is_dir() {
        return Ok(fail(
            args,
            "E_NOT_FOUND",
            &format!("目标目录不存在：{}", dest.display()),
        ));
    }
    let apply = args.flags.enabled("apply") && !args.flags.enabled("dry-run");
    if let Some(from) = args.flags.text("from") {
        let archive = resolve(from);
        if !archive.is_file() {
            return Ok(fail(
                args,
                "E_NOT_FOUND",
                &format!("更新包不存在：{}", archive.display()),
            ));
        }
        if apply {
            // 完整安装路径会探测旧布局、备份并清理旧文件，输出里带迁移字段。
            return install_inner(args, None);
        }
        let temp = home().join("update-unpack").join(stamp());
        if let Err(message) = extract(&archive, &temp) {
            return Ok(fail(args, "E_UPDATE", &message));
        }
        let Some(new_root) = find_root(&temp) else {
            let _ = std::fs::remove_dir_all(&temp);
            return Ok(fail(
                args,
                "E_UPDATE",
                "更新包里没有 bridge(.exe) 或 bb-* 可执行文件（不是 BridgeDeck 更新包）",
            ));
        };
        let package = package_layout(&new_root);
        if package != Layout::Single {
            let _ = std::fs::remove_dir_all(&temp);
            return Ok(fail(
                args,
                "E_UPDATE",
                "迁移需要包含 bridge.exe 的单文件更新包",
            ));
        }
        let version = read_version(&new_root);
        let report = migration_plan(&dest, Some(&new_root), version, false);
        let _ = std::fs::remove_dir_all(&temp);
        return Ok(emit_migration(args, report));
    }
    // 原地迁移：当前进程必须是 bridge（或改名后的单文件构建）。
    let current = std::env::current_exe()
        .map_err(|error| ArgError::new(format!("无法定位当前可执行文件：{error}")))?;
    let stem = current
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !(stem == "bridge" || stem == "bb" || stem.starts_with("bridge")) {
        return Ok(fail(
            args,
            "E_UPDATE",
            "update migrate 需要在 bridge.exe 中运行；旧布局请用 --from <含 bridge.exe 的更新包>",
        ));
    }
    let version = Some(env!("CARGO_PKG_VERSION").to_string());
    let target_exe = dest.join(managed_name(SINGLE_STEM));
    let self_in_dest = same_path(&current, &target_exe);
    if !apply {
        let report = migration_plan(&dest, None, version, self_in_dest);
        return Ok(emit_migration(args, report));
    }
    match run_single_install(args, &current, None, &dest, version) {
        Ok(outcome) => {
            let report = outcome.migration_result("self", &current, false);
            Ok(emit_migration(args, report))
        }
        Err(message) => Ok(fail(args, "E_UPDATE", &message)),
    }
}

fn emit_migration(args: &Args, report: Value) -> i32 {
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": report}));
        return 0;
    }
    if args.quiet {
        return 0;
    }
    let dest = report["dest"].as_str().unwrap_or("");
    let dry_run = report["dryRun"].as_bool().unwrap_or(false);
    if report["needsMigration"].as_bool() != Some(true) {
        println!("已是单文件布局，无需迁移：{dest}");
        return 0;
    }
    if dry_run {
        let layout = report["layout"].as_str().unwrap_or("empty");
        let label = match layout {
            "legacy-rust" => "旧多文件安装（bb-cli/bb-daemon/bb-mcp/bb-remote）",
            "legacy-node" => "旧便携布局（cli/daemon/mcp）",
            "empty" => "未识别的安装目录",
            other => other,
        };
        println!("检测到{label}：{dest}");
        println!("迁移计划（未执行；加 --apply 执行）：");
        for action in report["actions"].as_array().cloned().unwrap_or_default() {
            let name = action["action"].as_str().unwrap_or("?");
            let rel = action["rel"].as_str().unwrap_or("?");
            let text = match name {
                "backup-remove" => "备份并移除",
                "backup-replace" => "备份并替换",
                "install" => "安装",
                _ => name,
            };
            println!("  {text} {rel}");
        }
        if let Some(preserved) = report["preserved"].as_array() {
            if !preserved.is_empty() {
                let names: Vec<&str> = preserved.iter().filter_map(Value::as_str).collect();
                println!("保留：{}", names.join("、"));
            }
        }
        println!(
            "备份目录：{}（执行时创建）",
            report["backupRoot"].as_str().unwrap_or("")
        );
        if let Some(warnings) = report["warnings"].as_array() {
            for warning in warnings {
                if let Some(text) = warning.as_str() {
                    println!("提示：{text}");
                }
            }
        }
        return 0;
    }
    println!("迁移完成：{dest}");
    if let Some(source) = report["source"]["path"].as_str() {
        println!("  bridge.exe 来源：{source}");
    }
    if let Some(version) = report["version"].as_str() {
        println!("  版本：v{version}");
    }
    if let Some(backup) = report["backupDir"].as_str() {
        println!("  备份：{backup}");
    }
    if let Some(preserved) = report["preserved"].as_array() {
        if !preserved.is_empty() {
            let names: Vec<&str> = preserved.iter().filter_map(Value::as_str).collect();
            println!("  保留：{}", names.join("、"));
        }
    }
    for warning in report["warnings"].as_array().cloned().unwrap_or_default() {
        if let Some(text) = warning.as_str() {
            println!("  提示：{text}");
        }
    }
    if report["restart"]["ok"].as_bool() == Some(true) {
        println!("  daemon 已重启（pid {}）", report["restart"]["pid"]);
    } else if report["restart"]["skipped"].is_null() {
        println!("  提示：daemon 未自动重启，请手动 bridge daemon restart");
    }
    0
}

/// 旧多文件更新包的 `--dry-run` 计划（只读）。
fn legacy_install_plan(new_root: &Path, dest: &Path, version: Option<String>) -> Value {
    let mut actions = Vec::new();
    for stem in LEGACY_RUST {
        let name = managed_name(stem);
        let source = new_root.join(&name).is_file();
        let target = dest.join(&name).is_file();
        if source {
            actions.push(json!({
                "action": if target { "backup-replace" } else { "install" },
                "rel": name,
            }));
        } else if target {
            actions.push(json!({"action": "backup-remove", "rel": name}));
        }
    }
    json!({
        "command": "install",
        "dryRun": true,
        "dest": dest.display().to_string(),
        "layout": detect_layout(dest).as_str(),
        "targetLayout": Layout::LegacyRust.as_str(),
        "needsMigration": false,
        "version": version,
        "actions": actions,
        "preserved": [],
        "warnings": [],
        "backupRoot": dest.join(".rollback").display().to_string(),
    })
}

fn emit_install_plan(args: &Args, plan: Value) -> i32 {
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": plan}));
        return 0;
    }
    if args.quiet {
        return 0;
    }
    println!(
        "更新预检（--dry-run，未写入）：{}",
        plan["from"].as_str().unwrap_or("")
    );
    println!("目标目录：{}", plan["dest"].as_str().unwrap_or(""));
    if let Some(version) = plan["version"].as_str() {
        println!("版本：v{version}");
    }
    println!("将执行：");
    for action in plan["actions"].as_array().cloned().unwrap_or_default() {
        let name = action["action"].as_str().unwrap_or("?");
        let rel = action["rel"].as_str().unwrap_or("?");
        let text = match name {
            "backup-remove" => "备份并移除",
            "backup-replace" => "备份并替换",
            "install" => "安装",
            "keep" => "保留",
            "record" => "写入记录",
            _ => name,
        };
        println!("  {text} {rel}");
    }
    if let Some(preserved) = plan["preserved"].as_array() {
        if !preserved.is_empty() {
            let names: Vec<&str> = preserved.iter().filter_map(Value::as_str).collect();
            println!("保留：{}", names.join("、"));
        }
    }
    println!(
        "备份目录：{}（执行时创建）",
        plan["backupRoot"].as_str().unwrap_or("")
    );
    for warning in plan["warnings"].as_array().cloned().unwrap_or_default() {
        if let Some(text) = warning.as_str() {
            println!("提示：{text}");
        }
    }
    0
}

// ---------------------------------------------------------------------------
// 单文件安装/迁移
// ---------------------------------------------------------------------------

/// 单文件安装结果（`install` 与 `migrate` 共用）。
struct SingleOutcome {
    version: Option<String>,
    dest: PathBuf,
    backup_dir: PathBuf,
    target_layout: Layout,
    entries: Vec<Value>,
    actions: Vec<Value>,
    preserved: Vec<String>,
    warnings: Vec<String>,
    migrated: bool,
    previous_layout: Layout,
    previous_version: Option<String>,
    restart: Value,
}

impl SingleOutcome {
    fn version_json(&self) -> Value {
        self.version
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null)
    }

    fn install_result(&self) -> Value {
        let mut result = json!({
            "version": self.version_json(),
            "dest": self.dest.display().to_string(),
            "backupDir": self.backup_dir.display().to_string(),
            "installed": self.entries.len(),
            "backup": self.backup_dir.display().to_string(),
            "restart": self.restart.clone(),
            "layout": self.target_layout.as_str(),
        });
        if self.target_layout == Layout::Single {
            result["migrated"] = json!(self.migrated);
            result["migratedFrom"] = json!(self.previous_layout.as_str());
            result["previousVersion"] = json!(self.previous_version);
            result["preserved"] = json!(self.preserved);
            result["warnings"] = json!(self.warnings);
            result["actions"] = json!(self.actions);
        }
        result
    }

    fn migration_result(&self, source_kind: &str, source_path: &Path, dry_run: bool) -> Value {
        json!({
            "command": "migrate",
            "dryRun": dry_run,
            "dest": self.dest.display().to_string(),
            "layout": self.previous_layout.as_str(),
            "targetLayout": Layout::Single.as_str(),
            "needsMigration": self.migrated,
            "migrated": self.migrated,
            "previousVersion": self.previous_version.clone(),
            "version": self.version_json(),
            "source": {
                "kind": source_kind,
                "path": source_path.display().to_string(),
                "version": self.version_json(),
            },
            "backupDir": self.backup_dir.display().to_string(),
            "backupRoot": self.dest.join(".rollback").display().to_string(),
            "actions": self.actions.clone(),
            "preserved": self.preserved.clone(),
            "warnings": self.warnings.clone(),
            "restart": self.restart.clone(),
            "installed": self.entries.len(),
        })
    }
}

fn emit_install_result(args: &Args, outcome: &SingleOutcome) {
    let result = json!({"ok": true, "result": outcome.install_result()});
    if args.json {
        output::emit_page_success("update", &result);
        return;
    }
    if args.quiet {
        return;
    }
    println!(
        "已安装更新：{}（备份：{}）",
        outcome
            .version
            .clone()
            .unwrap_or_else(|| "unknown".to_string()),
        outcome.backup_dir.display()
    );
    if outcome.migrated {
        println!(
            "已从{}迁移到单文件 bridge.exe",
            outcome.previous_layout.label()
        );
        if !outcome.preserved.is_empty() {
            println!("  保留：{}", outcome.preserved.join("、"));
        }
    }
    for entry in &outcome.entries {
        println!(
            "  {}（原本{}）",
            entry["rel"],
            if entry["existed"].as_bool() == Some(true) {
                "存在，已备份"
            } else {
                "不存在"
            }
        );
    }
    for warning in &outcome.warnings {
        println!("  提示：{warning}");
    }
    let restart = &outcome.restart;
    if restart.get("ok").and_then(Value::as_bool) == Some(true) {
        println!("daemon 已重启（pid {}）", restart["pid"]);
    } else if restart.get("skipped").is_none() {
        println!("提示：daemon 未自动重启，请手动 bridge daemon restart");
    }
}

/// 迁移计划（只读）：基于目标目录与（可选的）新包根目录。
fn migration_plan(
    dest: &Path,
    new_root: Option<&Path>,
    version: Option<String>,
    self_in_dest: bool,
) -> Value {
    let layout = detect_layout(dest);
    let items = cleanup_items(dest);
    let mut payload: Vec<String> = Vec::new();
    if let Some(root) = new_root {
        for dir in PAYLOAD_DIRS {
            if root.join(dir).is_dir() {
                payload.push(dir.to_string());
            }
        }
    }
    let needs_bridge = new_root.is_some() || !self_in_dest;
    let mut actions: Vec<Value> = items
        .iter()
        .map(|item| json!({"action": item.action_name(), "rel": item.rel}))
        .collect();
    if needs_bridge {
        actions.push(json!({"action": "install", "rel": managed_name(SINGLE_STEM)}));
    } else {
        actions.push(json!({"action": "keep", "rel": managed_name(SINGLE_STEM)}));
    }
    for dir in &payload {
        actions.push(json!({"action": "backup-replace", "rel": dir}));
    }
    let mut preserved: Vec<String> = Vec::new();
    for dir in PAYLOAD_DIRS {
        let in_dest = dest.join(dir).exists();
        let in_package = new_root.is_some_and(|root| root.join(dir).is_dir());
        if in_dest || in_package {
            preserved.push(dir.to_string());
        }
    }
    let mut warnings: Vec<String> = Vec::new();
    if layout == Layout::Empty {
        warnings.push("未识别现有布局；将按新安装写入 bridge.exe".to_string());
    }
    let previous_version = installed_version(dest);
    let needs_migration = layout.is_legacy() || !items.is_empty() || needs_bridge;
    json!({
        "command": "migrate",
        "dryRun": true,
        "dest": dest.display().to_string(),
        "layout": layout.as_str(),
        "targetLayout": Layout::Single.as_str(),
        "needsMigration": needs_migration,
        "migrated": false,
        "previousVersion": previous_version,
        "version": version,
        "source": {
            "kind": if new_root.is_some() { "archive" } else { "self" },
            "path": new_root
                .map(|root| root.join(managed_name(SINGLE_STEM)).display().to_string())
                .unwrap_or_else(|| "当前 bridge.exe".to_string()),
            "version": version,
        },
        "backupDir": Value::Null,
        "backupRoot": dest.join(".rollback").display().to_string(),
        "actions": actions,
        "preserved": preserved,
        "warnings": warnings,
    })
}

/// 真正执行单文件安装/迁移。`bridge_source` 是新 `bridge(.exe)` 的来源；`payload_root`
/// 存在时从该根目录更新 `extension/`、`sdk/`、`skill/`（原地迁移时为 `None`，保留现有数据）。
fn run_single_install(
    args: &Args,
    bridge_source: &Path,
    payload_root: Option<&Path>,
    dest: &Path,
    version: Option<String>,
) -> Result<SingleOutcome, String> {
    let target_exe = dest.join(managed_name(SINGLE_STEM));
    let previous_layout = detect_layout(dest);
    let previous_version = if previous_layout == Layout::Single {
        installed_version(dest)
    } else {
        read_version(dest)
    };
    let items = cleanup_items(dest);
    let mut payload: Vec<String> = Vec::new();
    if let Some(root) = payload_root {
        for dir in PAYLOAD_DIRS {
            if root.join(dir).is_dir() {
                payload.push(dir.to_string());
            }
        }
    }
    let target_label = version.clone().unwrap_or_else(|| "unknown".to_string());
    let mut record = update_state::start("command", &target_label, &target_exe);
    record = update_state::enter(record, "install");

    let restart_requested = !args.flags.enabled("no-restart");
    let snapshot = daemon_snapshot();
    let stop = if restart_requested {
        stop_daemon(snapshot.as_ref())
    } else {
        json!({"skipped": true})
    };
    let mut warnings: Vec<String> = Vec::new();
    if stop.get("ok").and_then(Value::as_bool) == Some(false) {
        // Do not touch files while an old daemon still holds the port/files: an aborted stop would
        // otherwise turn into a failed restart and a half-migrated directory.
        let message = format!(
            "旧 daemon 未在 5s 内停止（pid {}，port {}）；已中止安装且未修改文件，请先停止 daemon 再重试",
            stop.get("pid").and_then(Value::as_u64).unwrap_or(0),
            stop.get("port").and_then(Value::as_u64).unwrap_or(0)
        );
        let _ = update_state::fail(record, &message, json!({"state": "unchanged"}));
        return Err(message);
    }

    let backup_dir = dest.join(".rollback").join(stamp());
    let mut actions: Vec<Value> = Vec::new();
    let mut entries: Vec<Value> = Vec::new();

    // 备份记录先落盘：每完成一项就写 install.json，进程中途失败也能按已完成的条目回滚。
    let mut log = BackupLog::new(
        dest,
        &backup_dir,
        version.as_deref(),
        json!({
            "migrated": previous_layout.is_legacy() || !items.is_empty(),
            "previousLayout": previous_layout.as_str(),
            "previousVersion": previous_version,
            "targetLayout": Layout::Single.as_str(),
        }),
    )
    .map_err(|error| format!("创建备份目录失败：{error}"))?;

    let result = (|| -> Result<(), String> {
        // 1) 清理/替换旧布局文件（先移入备份）。
        for item in &items {
            let target = dest.join(&item.rel);
            let backup = backup_dir.join(&item.rel);
            match item.action {
                CleanupAction::Remove => {
                    if !target.exists() {
                        continue;
                    }
                    match move_into_backup(&target, &backup) {
                        Ok(()) => {
                            log.record(&item.rel, true);
                            entries.push(json!({"rel": item.rel, "existed": true}));
                            actions.push(json!({"action": item.action_name(), "rel": item.rel}));
                        }
                        Err(MoveFailure::Remove(detail)) => {
                            // 备份已成功但旧文件被占用：保留现场并如实提示，不算迁移成功项。
                            warnings.push(format!(
                                "旧文件正在使用，未能移除：{}（{detail}；备份在 {}）",
                                item.rel,
                                backup.display()
                            ));
                        }
                        Err(MoveFailure::Backup(detail)) => {
                            return Err(format!("备份旧文件失败（{}）：{detail}", item.rel));
                        }
                    }
                }
                CleanupAction::ReplaceLauncher => {
                    let existed = target.is_file();
                    if existed {
                        move_into_backup(&target, &backup)
                            .map_err(|failure| format!("备份旧启动器失败：{failure}"))?;
                    }
                    write_file_atomic(&target, launcher_content(&item.rel).as_bytes())
                        .map_err(|error| format!("写启动器失败（{}）：{error}", item.rel))?;
                    if let Err(error) = set_executable(&target) {
                        return Err(format!("设置启动器权限失败（{}）：{error}", item.rel));
                    }
                    log.record(&item.rel, existed);
                    entries.push(json!({"rel": item.rel, "existed": existed}));
                    actions.push(json!({"action": item.action_name(), "rel": item.rel}));
                }
            }
        }

        // 2) 替换 bridge(.exe)：先备份旧文件，再原子落位。
        if same_path(bridge_source, &target_exe) {
            actions.push(json!({"action": "keep", "rel": managed_name(SINGLE_STEM)}));
        } else {
            let existed = target_exe.exists();
            if existed {
                let backup = backup_dir.join(managed_name(SINGLE_STEM));
                move_into_backup(&target_exe, &backup)
                    .map_err(|failure| format!("备份旧 bridge 失败：{failure}"))?;
            }
            copy_file_atomic(bridge_source, &target_exe)
                .map_err(|error| format!("写入 {} 失败：{error}", target_exe.display()))?;
            if let Err(error) = set_executable(&target_exe) {
                return Err(format!("设置可执行权限失败：{error}"));
            }
            log.record(&managed_name(SINGLE_STEM), existed);
            entries.push(json!({"rel": managed_name(SINGLE_STEM), "existed": existed}));
            actions.push(json!({
                "action": if existed { "backup-replace" } else { "install" },
                "rel": managed_name(SINGLE_STEM),
            }));
        }

        // 3) 随包更新保留目录（extension/sdk/skill）。
        if let Some(root) = payload_root {
            for dir in &payload {
                let source = root.join(dir);
                let target = dest.join(dir);
                let existed = target.exists();
                if existed {
                    let backup = backup_dir.join(dir);
                    move_into_backup(&target, &backup)
                        .map_err(|failure| format!("备份旧 {dir} 失败：{failure}"))?;
                }
                copy_path(&source, &target).map_err(|error| format!("更新 {dir} 失败：{error}"))?;
                log.record(dir, existed);
                entries.push(json!({"rel": dir, "existed": existed}));
                actions.push(json!({
                    "action": if existed { "backup-replace" } else { "install" },
                    "rel": dir,
                }));
            }
        }

        // 4) 安装记录（供 doctor/后续迁移判断布局与版本）。
        let manifest = json!({
            "schema": "bridge.install/1",
            "layout": Layout::Single.as_str(),
            "version": version,
            "previousVersion": previous_version,
            "previousLayout": previous_layout.as_str(),
            "migrated": previous_layout.is_legacy() || !items.is_empty(),
            "installedAt": now_ms(),
            "backupDir": backup_dir.display().to_string(),
        });
        let manifest_path = dest.join(INSTALL_MANIFEST);
        let manifest_existed = manifest_path.is_file();
        if manifest_existed {
            move_into_backup(&manifest_path, &backup_dir.join(INSTALL_MANIFEST))
                .map_err(|failure| format!("备份旧安装记录失败：{failure}"))?;
        }
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&manifest).unwrap_or_default()
        );
        write_file_atomic(&manifest_path, text.as_bytes())
            .map_err(|error| format!("写安装记录失败：{error}"))?;
        log.record(INSTALL_MANIFEST, manifest_existed);
        entries.push(json!({"rel": INSTALL_MANIFEST, "existed": manifest_existed}));
        actions.push(json!({"action": "record", "rel": INSTALL_MANIFEST}));
        Ok(())
    })();

    if let Err(message) = result {
        let _ = restore_from(&backup_dir);
        // 回滚后尽量把旧 daemon 拉起来（迁移场景旧布局仍在磁盘上）。
        if restart_requested && snapshot.is_some() {
            let old = start_daemon(dest, snapshot.as_ref());
            let _ = update_state::fail(
                record,
                &message,
                json!({"state": "restored", "daemonServing": old.get("ok") == Some(&Value::Bool(true))}),
            );
        } else {
            let _ = update_state::fail(record, &message, json!({"state": "restored"}));
        }
        return Err(message);
    }

    // 5) 重启 daemon（新入口：bridge __daemon；旧布局回退 bb-daemon）。
    let restart = if restart_requested {
        start_daemon(dest, snapshot.as_ref())
    } else {
        json!({"skipped": true})
    };
    let restart_ok = restart.get("ok").and_then(Value::as_bool) != Some(false);
    if !restart_ok {
        let _ = restore_from(&backup_dir);
        let old_restart = start_daemon(dest, snapshot.as_ref());
        let serving = old_restart.get("ok").and_then(Value::as_bool) == Some(true);
        let message = format!(
            "新版本 daemon 启动失败，已自动回滚：{}",
            restart
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
        let _ = update_state::fail(
            record,
            &message,
            json!({"state": "restored", "daemonServing": serving}),
        );
        return Err(message);
    }
    if restart_requested {
        record = update_state::enter(record, "handover");
    }
    let _ = update_state::succeed(record);

    prune_backups(dest, KEEP_BACKUPS);
    let mut preserved: Vec<String> = Vec::new();
    for dir in PAYLOAD_DIRS {
        if dest.join(dir).exists() {
            preserved.push(dir.to_string());
        }
    }
    let migrated = previous_layout.is_legacy()
        || actions.iter().any(|action| {
            matches!(
                action["action"].as_str(),
                Some("backup-remove") | Some("backup-replace")
            )
        });
    Ok(SingleOutcome {
        version,
        dest: dest.to_path_buf(),
        backup_dir,
        target_layout: Layout::Single,
        entries,
        actions,
        preserved,
        warnings,
        migrated,
        previous_layout,
        previous_version,
        restart,
    })
}

/// 旧多文件二进制包的安装（保持 0.4.6 既有行为：替换 4 个受管文件）。
fn install_legacy(
    args: &Args,
    new_root: &Path,
    dest: &Path,
    version: Option<String>,
) -> Result<SingleOutcome, String> {
    let target = version.clone().unwrap_or_else(|| "unknown".to_string());
    let cli_exe = dest.join(managed_name("bb-cli"));
    let mut record = update_state::start("command", &target, &cli_exe);
    record = update_state::enter(record, "install");
    let backup_dir = dest.join(".rollback").join(stamp());
    let entries = match backup_and_swap(new_root, dest, &backup_dir, version.clone()) {
        Ok(entries) => entries,
        Err(error) => {
            let _ = update_state::fail(
                record,
                &format!("替换文件失败：{error}"),
                json!({"state": "unchanged"}),
            );
            return Err(format!("替换文件失败：{error}"));
        }
    };
    prune_backups(dest, KEEP_BACKUPS);
    let restart = if args.flags.enabled("no-restart") {
        json!({"skipped": true})
    } else {
        restart_daemon(dest)
    };
    let restart_ok = restart.get("ok").and_then(Value::as_bool) != Some(false);
    if !restart_ok {
        let _ = restore_from(&backup_dir);
        let old_restart = restart_daemon(dest);
        let serving = old_restart.get("ok").and_then(Value::as_bool) == Some(true);
        let message = format!(
            "新版本 daemon 启动失败，已自动回滚：{}",
            restart
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
        let _ = update_state::fail(
            record,
            &message,
            json!({"state": "restored", "daemonServing": serving}),
        );
        return Err(message);
    }
    if args.flags.enabled("no-restart") {
        let _ = update_state::succeed(record);
    } else {
        record = update_state::enter(record, "handover");
        let _ = update_state::succeed(record);
    }
    Ok(SingleOutcome {
        version,
        dest: dest.to_path_buf(),
        backup_dir,
        target_layout: Layout::LegacyRust,
        entries,
        actions: Vec::new(),
        preserved: Vec::new(),
        warnings: Vec::new(),
        migrated: false,
        previous_layout: Layout::LegacyRust,
        previous_version: None,
        restart,
    })
}

// ---------------------------------------------------------------------------
// 拉取清单
// ---------------------------------------------------------------------------

/// `update fetch [--source <url|path>] [--out <file>]`：下载/复制发布清单到缓存。
pub fn fetch(args: &Args) -> Result<i32, ArgError> {
    let source = args
        .flags
        .text("source")
        .unwrap_or("https://github.com/iorl566/bridgedeck/releases/latest/download/release.json")
        .to_string();
    let text = if let Some(rest) = source.strip_prefix("file://") {
        std::fs::read_to_string(rest)
            .map_err(|error| ArgError::new(format!("读取清单失败（{rest}）：{error}")))?
    } else if source.starts_with("http://") || source.starts_with("https://") {
        fetch_http(&source)?
    } else {
        std::fs::read_to_string(&source)
            .map_err(|error| ArgError::new(format!("读取清单失败（{source}）：{error}")))?
    };
    let manifest: Value = serde_json::from_str(&text)
        .map_err(|error| ArgError::new(format!("更新清单不是合法 JSON：{error}")))?;
    if manifest.get("version").and_then(Value::as_str).is_none()
        || manifest
            .get("artifacts")
            .and_then(Value::as_array)
            .is_none()
    {
        return Ok(fail(
            args,
            "E_RELEASE_INVALID",
            "发布清单缺少 version/artifacts",
        ));
    }
    // 显式 `--key` 时才校验签名；无效签名拒绝落盘。没有密钥时如实记录 valid=null。
    let signature = super::update_cmd::signature_info(&manifest, args, false);
    if signature["valid"].as_bool() == Some(false) {
        return Ok(fail(args, "E_RELEASE_INVALID", "远程发布清单签名无效"));
    }
    let out = args
        .flags
        .text("out")
        .map(resolve)
        .unwrap_or_else(|| home().join("update-cache").join("release.json"));
    if let Some(parent) = out.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let cache = home().join("update-cache").join("release.json");
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&cache, format!("{text}\n"))
        .map_err(|error| ArgError::new(format!("写清单缓存失败：{error}")))?;
    if out != cache {
        std::fs::write(&out, format!("{text}\n"))
            .map_err(|error| ArgError::new(format!("写 --out 失败：{error}")))?;
    }
    let version = manifest.get("version").cloned().unwrap_or(Value::Null);
    let artifact_count = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let _ = update_state::write_patch(&json!({
        "lastFetch": {
            "source": source,
            "out": out.display().to_string(),
            "version": version,
            "artifacts": artifact_count,
            "signature": signature,
            "at": update_state::iso_now(),
        }
    }));
    let result = json!({
        "source": source,
        "out": out.display().to_string(),
        "cached": cache.display().to_string(),
        "version": version,
        "artifacts": artifact_count,
        "signature": signature,
    });
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": result}));
    } else if !args.quiet {
        println!(
            "已获取发布清单：{}（版本 {}）",
            out.display(),
            version.as_str().unwrap_or("?")
        );
        if signature["present"].as_bool() == Some(true) {
            println!(
                "签名：{}",
                match signature["valid"].as_bool() {
                    Some(true) => "有效",
                    Some(false) => "无效",
                    None => "未提供 key，未校验",
                }
            );
        }
    }
    Ok(0)
}

fn fetch_http(url: &str) -> Result<String, ArgError> {
    // Single executable: `bridge __remote fetch <url>`; old layout: sibling `bb-remote`.
    crate::remote::helper_fetch(url).map_err(|message| ArgError::new(message))
}

// ---------------------------------------------------------------------------
// 安装布局报告（doctor）
// ---------------------------------------------------------------------------

/// `doctor` 的 install-layout 检查：报告当前可执行文件所在目录的布局、残留旧文件与版本记录。
/// 只读，不修改任何文件；返回 `(status, detail)`，`status` 只会是 `ok`/`warn`。
pub(crate) fn layout_check() -> (String, String) {
    let Some(dest) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return ("warn".to_string(), "无法定位当前可执行文件目录".to_string());
    };
    let layout = detect_layout(&dest);
    let leftovers = cleanup_items(&dest);
    let current = env!("CARGO_PKG_VERSION");
    match layout {
        Layout::Single => {
            if !leftovers.is_empty() {
                let rels: Vec<&str> = leftovers.iter().map(|item| item.rel.as_str()).collect();
                return (
                    "warn".to_string(),
                    format!(
                        "单文件安装 {} 仍残留旧文件：{}；运行 bridge update migrate --apply 清理",
                        dest.display(),
                        rels.join("、")
                    ),
                );
            }
            let recorded = read_install_manifest_version(&dest);
            let mut detail = format!("单文件安装：{}（bridge.exe）", dest.display());
            match recorded {
                Some(version) if version == current => {
                    detail.push_str(&format!("，记录版本 v{version}"));
                }
                Some(version) => {
                    detail.push_str(&format!(
                        "，记录版本 v{version}，当前 CLI v{current}（可用 bridge update 更新）"
                    ));
                }
                None => detail.push_str(&format!("，当前 CLI v{current}")),
            }
            ("ok".to_string(), detail)
        }
        Layout::LegacyRust => (
            "warn".to_string(),
            format!(
                "检测到旧多文件安装（bb-cli/bb-daemon/bb-mcp/bb-remote）：{}；运行 bridge update migrate --apply 迁移到单文件",
                dest.display()
            ),
        ),
        Layout::LegacyNode => (
            "warn".to_string(),
            format!(
                "检测到旧便携布局（cli/daemon/mcp）：{}；用新版 bridge update install --from <含 bridge.exe 的更新包> 迁移",
                dest.display()
            ),
        ),
        Layout::Empty => (
            "warn".to_string(),
            format!(
                "未识别安装布局：{}（当前可执行文件旁没有 bridge.exe 或旧布局标记）",
                dest.display()
            ),
        ),
    }
}

fn read_install_manifest_version(dest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dest.join(INSTALL_MANIFEST)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("version")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty() && *version != "unknown")
        .map(str::to_string)
}

// ---------------------------------------------------------------------------
// 解包 / 备份替换 / 回滚 / 清理 / 重启
// ---------------------------------------------------------------------------

fn extract(archive: &Path, destination: &Path) -> Result<(), String> {
    std::fs::create_dir_all(destination).map_err(|error| format!("创建解包目录失败：{error}"))?;
    let status = std::process::Command::new("tar")
        .args(["-xf"])
        .arg(archive)
        .arg("-C")
        .arg(destination)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output();
    match status {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(format!(
            "解压更新包失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) => Err(format!("找不到 tar 命令，无法解包：{error}")),
    }
}

fn has_marker(dir: &Path) -> bool {
    package_layout(dir) != Layout::Empty
}

/// 归档内布局：`bridge` → 单文件；旧四个二进制 → legacy-rust；`cli/bridge.mjs` → legacy-node。
fn package_layout(root: &Path) -> Layout {
    if root.join(managed_name(SINGLE_STEM)).is_file() {
        return Layout::Single;
    }
    if LEGACY_RUST
        .iter()
        .any(|stem| root.join(managed_name(stem)).is_file())
    {
        return Layout::LegacyRust;
    }
    if root.join("cli").join("bridge.mjs").is_file()
        || root.join("daemon").join("server.mjs").is_file()
    {
        return Layout::LegacyNode;
    }
    Layout::Empty
}

fn find_root(dir: &Path) -> Option<PathBuf> {
    if has_marker(dir) {
        return Some(dir.to_path_buf());
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let candidate = entry.path();
        if has_marker(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn read_version(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("package.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// 备份 + 替换旧多文件受管文件，返回 entries 并写 install.json。
fn backup_and_swap(
    new_root: &Path,
    dest: &Path,
    backup_dir: &Path,
    version: Option<String>,
) -> std::io::Result<Vec<Value>> {
    std::fs::create_dir_all(backup_dir)?;
    let mut entries = Vec::new();
    for stem in LEGACY_RUST {
        let name = managed_name(stem);
        let target = dest.join(&name);
        let source = new_root.join(&name);
        let existed = target.is_file();
        if existed {
            move_into_backup(&target, &backup_dir.join(&name))
                .map_err(|failure| std::io::Error::other(format!("备份 {name} 失败：{failure}")))?;
        }
        if source.is_file() {
            std::fs::copy(&source, &target)?;
        }
        entries.push(json!({"rel": name, "existed": existed}));
    }
    let record = json!({
        "version": version,
        "dest": dest.display().to_string(),
        "entries": entries,
        "createdAt": now_ms(),
        "layout": Layout::LegacyRust.as_str(),
    });
    std::fs::write(
        backup_dir.join("install.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&record).unwrap_or_default()
        ),
    )?;
    Ok(entries)
}

/// 备份目录的增量写入器：每完成一项就更新 install.json，保证中途失败可回滚。
struct BackupLog {
    dest: PathBuf,
    backup_dir: PathBuf,
    version: Option<String>,
    meta: Value,
    entries: Vec<Value>,
}

impl BackupLog {
    fn new(
        dest: &Path,
        backup_dir: &Path,
        version: Option<&str>,
        meta: Value,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(backup_dir)?;
        let log = BackupLog {
            dest: dest.to_path_buf(),
            backup_dir: backup_dir.to_path_buf(),
            version: version.map(str::to_string),
            meta,
            entries: Vec::new(),
        };
        log.write()?;
        Ok(log)
    }

    fn record(&mut self, rel: &str, existed: bool) {
        self.entries.push(json!({"rel": rel, "existed": existed}));
        let _ = self.write();
    }

    fn write(&self) -> std::io::Result<()> {
        let mut record = json!({
            "version": self.version,
            "dest": self.dest.display().to_string(),
            "entries": self.entries,
            "createdAt": now_ms(),
            "layout": Layout::Single.as_str(),
        });
        if let Some(meta) = self.meta.as_object() {
            for (key, value) in meta {
                record[key] = value.clone();
            }
        }
        std::fs::write(
            self.backup_dir.join("install.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&record).unwrap_or_default()
            ),
        )
    }
}

enum MoveFailure {
    Backup(String),
    Remove(String),
}

impl std::fmt::Display for MoveFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MoveFailure::Backup(detail) => write!(formatter, "{detail}"),
            MoveFailure::Remove(detail) => write!(formatter, "已备份但未能移除旧文件：{detail}"),
        }
    }
}

fn copy_path(source: &Path, target: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.is_dir() {
        std::fs::create_dir_all(target)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_path(&entry.path(), &target.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source, target).map(|_| ())
    }
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// 把 `target` 移到备份位置；先尝试 rename（同卷、运行中的 exe 也允许），失败再复制后删除。
fn move_into_backup(target: &Path, backup: &Path) -> Result<(), MoveFailure> {
    if let Some(parent) = backup.parent() {
        std::fs::create_dir_all(parent).map_err(|error| MoveFailure::Backup(error.to_string()))?;
    }
    if std::fs::rename(target, backup).is_ok() {
        return Ok(());
    }
    copy_path(target, backup).map_err(|error| MoveFailure::Backup(error.to_string()))?;
    remove_path(target).map_err(|error| MoveFailure::Remove(error.to_string()))
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_file_name(format!(
        ".{}.new-{}",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "bridge".to_string()),
        stamp()
    ));
    std::fs::write(&temp, bytes)?;
    match std::fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            Err(error)
        }
    }
}

fn copy_file_atomic(source: &Path, target: &Path) -> std::io::Result<()> {
    let bytes = std::fs::read(source)?;
    // 目标已由调用方移入备份；这里原子落位，避免半写文件被当成可执行文件。
    write_file_atomic(target, &bytes)
}

fn set_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

fn restore_from(backup_dir: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(backup_dir.join("install.json"))
        .map_err(|error| format!("读取 install.json 失败：{error}"))?;
    let record: Value = serde_json::from_str(&text)
        .map_err(|error| format!("install.json 不是合法 JSON：{error}"))?;
    let dest = record
        .get("dest")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| "install.json 缺少 dest".to_string())?;
    let entries = record
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for entry in entries {
        let rel = entry.get("rel").and_then(Value::as_str).unwrap_or("");
        if rel.is_empty() || rel.contains("..") || Path::new(rel).is_absolute() {
            continue;
        }
        let target = dest.join(rel);
        let backup = backup_dir.join(rel);
        if target.exists() {
            remove_path(&target).map_err(|error| format!("移除当前 {rel} 失败：{error}"))?;
        }
        if entry.get("existed").and_then(Value::as_bool) == Some(true) && backup.exists() {
            copy_path(&backup, &target).map_err(|error| format!("恢复 {rel} 失败：{error}"))?;
        }
    }
    Ok(record)
}

fn prune_backups(dest: &Path, keep: usize) {
    let root = dest.join(".rollback");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    while dirs.len() > keep {
        let oldest = dirs.remove(0);
        let _ = std::fs::remove_dir_all(oldest);
    }
}

fn daemon_json() -> Option<PathBuf> {
    let path = home().join("daemon.json");
    path.is_file().then_some(path)
}

struct DaemonSnapshot {
    pid: u64,
    port: u16,
}

/// 读取当前 daemon.json 的 pid 与端口（停止前快照；daemon 退出会删除 daemon.json）。
fn daemon_snapshot() -> Option<DaemonSnapshot> {
    let info_path = daemon_json()?;
    let text = std::fs::read_to_string(&info_path).ok()?;
    let info: Value = serde_json::from_str(&text).ok()?;
    let pid = info.get("pid").and_then(Value::as_u64).unwrap_or(0);
    let port = info.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
    (port > 0).then_some(DaemonSnapshot { pid, port })
}

/// 停止旧 daemon（RPC 优先，失败忽略），等 health 下线（最多 5s）。
fn stop_daemon(snapshot: Option<&DaemonSnapshot>) -> Value {
    let Some(snapshot) = snapshot else {
        return json!({"skipped": true, "reason": "没有运行中的 daemon"});
    };
    let info_path = home().join("daemon.json");
    if let Ok(text) = std::fs::read_to_string(&info_path) {
        if let Ok(daemon_info) = bb_client::parse_daemon_json(&info_path, &text) {
            let _ = bb_client::post_rpc(&daemon_info, "daemon.stop", &json!({}), 5_000);
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut stopped = false;
    while std::time::Instant::now() < deadline {
        if bb_client::http::get_health(snapshot.port, 200).is_err() {
            stopped = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    json!({"ok": stopped, "pid": snapshot.pid, "port": snapshot.port})
}

/// 安装后 daemon 的启动入口：单文件用 `bridge __daemon`，旧布局回退 `bb-daemon`。
fn daemon_launch(dest: &Path, port: u16) -> Option<(PathBuf, Vec<String>)> {
    let bridge = dest.join(managed_name(SINGLE_STEM));
    if bridge.is_file() {
        return Some((
            bridge,
            vec![
                "__daemon".to_string(),
                "--port".to_string(),
                port.to_string(),
                "--foreground".to_string(),
            ],
        ));
    }
    let daemon = dest.join(managed_name("bb-daemon"));
    if daemon.is_file() {
        return Some((
            daemon,
            vec![
                "--port".to_string(),
                port.to_string(),
                "--foreground".to_string(),
            ],
        ));
    }
    None
}

/// 重启 daemon（旧布局安装路径使用）：先停旧进程，再按当前布局启动。
fn restart_daemon(dest: &Path) -> Value {
    let snapshot = daemon_snapshot();
    if snapshot.is_none() {
        return json!({"skipped": true, "reason": "没有运行中的 daemon"});
    }
    let stop = stop_daemon(snapshot.as_ref());
    if stop.get("ok").and_then(Value::as_bool) == Some(false) {
        return json!({"ok": false, "error": "旧 daemon 未在 5s 内停止"});
    }
    start_daemon(dest, snapshot.as_ref())
}

/// 启动新 daemon 并确认 daemon.json 更新 + health 通过（最多 20s）。
fn start_daemon(dest: &Path, snapshot: Option<&DaemonSnapshot>) -> Value {
    let Some(snapshot) = snapshot else {
        return json!({"skipped": true, "reason": "没有运行中的 daemon"});
    };
    let Some((exe, args)) = daemon_launch(dest, snapshot.port) else {
        return json!({
            "ok": false,
            "error": format!(
                "找不到 daemon 入口（{} 或 {}）",
                dest.join(managed_name(SINGLE_STEM)).display(),
                dest.join(managed_name("bb-daemon")).display()
            ),
        });
    };
    let extra_env = [
        ("BB_HOME_RS", home().as_os_str().to_os_string()),
        ("BB_DAEMON_DETACHED", std::ffi::OsString::from("1")),
    ];
    let spawned_pid = match crate::win_spawn::spawn_detached(&exe, &args, &extra_env) {
        Ok(pid) => pid,
        Err(error) => return json!({"ok": false, "error": error}),
    };
    let info_path = home().join("daemon.json");
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(20);
    loop {
        if let Ok(text) = std::fs::read_to_string(&info_path) {
            if let Ok(current) = serde_json::from_str::<Value>(&text) {
                let new_pid = current.get("pid").and_then(Value::as_u64).unwrap_or(0);
                let new_port = current.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
                if new_pid != 0
                    && new_pid != snapshot.pid
                    && new_port > 0
                    && bb_client::http::get_health(new_port, 500).is_ok()
                {
                    return json!({
                        "ok": true,
                        "pid": new_pid,
                        "port": new_port,
                        "waitedMs": started.elapsed().as_millis() as u64,
                    });
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return json!({
                "ok": false,
                "error": "新 daemon 20s 内未就绪（health 未通过或 daemon.json 未更新）",
                "spawnedPid": spawned_pid,
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bb-update-install-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn backup_swap_and_restore_roundtrip() {
        let dest = temp_dir("dest");
        let new_root = temp_dir("new");
        std::fs::write(dest.join(managed_name("bb-cli")), b"old").expect("old");
        std::fs::write(new_root.join(managed_name("bb-cli")), b"new").expect("new");
        let backup = dest.join(".rollback").join("t1");
        let entries =
            backup_and_swap(&new_root, &dest, &backup, Some("9.9.9".to_string())).expect("swap");
        assert_eq!(entries.len(), LEGACY_RUST.len());
        assert_eq!(
            std::fs::read(dest.join(managed_name("bb-cli"))).expect("read"),
            b"new"
        );
        assert_eq!(
            std::fs::read(backup.join(managed_name("bb-cli"))).expect("backup"),
            b"old"
        );
        restore_from(&backup).expect("restore");
        assert_eq!(
            std::fs::read(dest.join(managed_name("bb-cli"))).expect("restored"),
            b"old"
        );
        let _ = std::fs::remove_dir_all(&dest);
        let _ = std::fs::remove_dir_all(&new_root);
    }

    #[test]
    fn find_root_handles_single_wrapper_dir() {
        let base = temp_dir("root");
        let inner = base.join("bridgedeck-9.9.9");
        std::fs::create_dir_all(&inner).expect("inner");
        std::fs::write(inner.join(managed_name("bb-daemon")), b"x").expect("bin");
        assert_eq!(find_root(&base), Some(inner));
        assert!(find_root(&temp_dir("empty")).is_none());
    }

    #[test]
    fn find_root_detects_single_exe_package() {
        let base = temp_dir("single-root");
        let inner = base.join("bridgedeck-single");
        std::fs::create_dir_all(&inner).expect("inner");
        std::fs::write(inner.join(managed_name(SINGLE_STEM)), b"exe").expect("exe");
        assert_eq!(find_root(&base), Some(inner));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_install_layouts() {
        let single = temp_dir("layout-single");
        std::fs::write(single.join(managed_name(SINGLE_STEM)), b"x").expect("bridge");
        assert_eq!(detect_layout(&single), Layout::Single);

        let legacy = temp_dir("layout-legacy");
        std::fs::write(legacy.join(managed_name("bb-cli")), b"x").expect("bb-cli");
        assert_eq!(detect_layout(&legacy), Layout::LegacyRust);

        let node = temp_dir("layout-node");
        std::fs::create_dir_all(node.join("cli")).expect("cli");
        std::fs::write(node.join("cli").join("bridge.mjs"), b"x").expect("bridge.mjs");
        std::fs::write(node.join("package.json"), b"{}").expect("package");
        assert_eq!(detect_layout(&node), Layout::LegacyNode);

        let empty = temp_dir("layout-empty");
        assert_eq!(detect_layout(&empty), Layout::Empty);
        for dir in [single, legacy, node, empty] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// 把 BB_HOME 指向隔离目录，避免测试写用户真实 `~/.browser-bridge`。
    fn with_temp_home<T>(tag: &str, run: impl FnOnce() -> T) -> T {
        let home = std::env::temp_dir().join(format!(
            "bb-update-install-home-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&home).expect("home");
        let previous = std::env::var_os("BB_HOME");
        std::env::set_var("BB_HOME", &home);
        let result = run();
        match previous {
            Some(value) => std::env::set_var("BB_HOME", value),
            None => std::env::remove_var("BB_HOME"),
        }
        let _ = std::fs::remove_dir_all(&home);
        result
    }

    fn fake_bridge(tag: &str) -> (PathBuf, PathBuf) {
        let dest = temp_dir(&format!("{tag}-dest"));
        let new_root = temp_dir(&format!("{tag}-new"));
        std::fs::write(new_root.join(managed_name(SINGLE_STEM)), b"new-bridge").expect("bridge");
        std::fs::write(new_root.join("package.json"), br#"{"version":"9.9.9"}"#).expect("pkg");
        (dest, new_root)
    }

    fn args_for(values: &[&str]) -> Args {
        crate::args::parse(
            &values
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>(),
        )
        .expect("args")
    }

    #[test]
    fn single_install_migrates_legacy_rust_and_rolls_back() {
        let (dest, new_root) = fake_bridge("migrate-rust");
        std::fs::write(dest.join(managed_name("bb-cli")), b"old-cli").expect("cli");
        std::fs::write(dest.join(managed_name("bb-daemon")), b"old-daemon").expect("daemon");
        std::fs::write(dest.join(managed_name("bb-mcp")), b"old-mcp").expect("mcp");
        std::fs::write(dest.join(managed_name("bb-remote")), b"old-remote").expect("remote");
        std::fs::create_dir_all(dest.join("extension")).expect("ext");
        std::fs::write(
            dest.join("extension").join("manifest.json"),
            b"{\"version\":\"9.9.9\"}",
        )
        .expect("manifest");
        let args = args_for(&["update", "install", "--no-restart"]);
        let outcome = with_temp_home("migrate-rust", || {
            run_single_install(
                &args,
                &new_root.join(managed_name(SINGLE_STEM)),
                Some(&new_root),
                &dest,
                Some("9.9.9".to_string()),
            )
        })
        .expect("migrate");
        assert!(outcome.migrated, "应识别为迁移");
        assert_eq!(outcome.previous_layout, Layout::LegacyRust);
        assert_eq!(
            std::fs::read(dest.join(managed_name(SINGLE_STEM))).expect("bridge"),
            b"new-bridge"
        );
        for stem in LEGACY_RUST {
            assert!(!dest.join(managed_name(stem)).exists(), "{stem} 应已清理");
        }
        assert!(dest.join("extension").join("manifest.json").exists());
        assert!(dest.join(INSTALL_MANIFEST).is_file());
        assert!(dest.join(".rollback").is_dir());

        // 回滚：旧二进制恢复，新 bridge 移除。
        restore_from(&outcome.backup_dir).expect("rollback");
        assert!(!dest.join(managed_name(SINGLE_STEM)).exists());
        assert_eq!(
            std::fs::read(dest.join(managed_name("bb-cli"))).expect("restored"),
            b"old-cli"
        );
        assert!(dest.join("extension").join("manifest.json").exists());

        let _ = std::fs::remove_dir_all(&dest);
        let _ = std::fs::remove_dir_all(&new_root);
    }

    #[test]
    fn single_install_migrates_legacy_node_and_keeps_data() {
        let (dest, new_root) = fake_bridge("migrate-node");
        std::fs::create_dir_all(dest.join("cli")).expect("cli");
        std::fs::write(dest.join("cli").join("bridge.mjs"), b"old").expect("bridge.mjs");
        std::fs::create_dir_all(dest.join("daemon")).expect("daemon");
        std::fs::write(dest.join("daemon").join("server.mjs"), b"old").expect("server");
        std::fs::create_dir_all(dest.join("bin")).expect("bin");
        std::fs::write(dest.join("bin").join("bridge.cmd"), b"old").expect("cmd");
        if cfg!(windows) {
            std::fs::write(dest.join("bin").join("node.exe"), b"node").expect("node");
        }
        std::fs::write(dest.join("package.json"), br#"{"version":"0.4.6"}"#).expect("pkg");
        std::fs::create_dir_all(dest.join("extension")).expect("ext");
        std::fs::write(dest.join("extension").join("manifest.json"), b"{}").expect("manifest");
        let args = args_for(&["update", "install", "--no-restart"]);
        let outcome = with_temp_home("migrate-node", || {
            run_single_install(
                &args,
                &new_root.join(managed_name(SINGLE_STEM)),
                Some(&new_root),
                &dest,
                Some("9.9.9".to_string()),
            )
        })
        .expect("migrate");
        assert_eq!(outcome.previous_layout, Layout::LegacyNode);
        assert_eq!(outcome.previous_version.as_deref(), Some("0.4.6"));
        assert!(!dest.join("cli").exists(), "cli 兼容目录应清理");
        assert!(!dest.join("daemon").exists(), "daemon 目录应清理");
        assert!(
            !dest.join("package.json").exists(),
            "旧 package.json 应备份清理"
        );
        assert!(
            !dest.join("bin").join("node.exe").exists(),
            "node 运行时应清理"
        );
        assert!(
            dest.join("bin").join("bridge.cmd").is_file(),
            "启动器应保留并重写"
        );
        let launcher =
            std::fs::read_to_string(dest.join("bin").join("bridge.cmd")).expect("launcher");
        assert!(launcher.contains("bridge.exe"), "{launcher}");
        assert!(
            dest.join("extension").join("manifest.json").exists(),
            "extension 数据保留"
        );
        assert!(dest.join(managed_name(SINGLE_STEM)).is_file());

        restore_from(&outcome.backup_dir).expect("rollback");
        assert!(
            dest.join("cli").join("bridge.mjs").is_file(),
            "回滚应恢复旧布局"
        );
        assert!(dest.join("daemon").join("server.mjs").is_file());
        assert_eq!(
            std::fs::read_to_string(dest.join("package.json")).expect("pkg"),
            r#"{"version":"0.4.6"}"#
        );
        assert!(!dest.join(managed_name(SINGLE_STEM)).exists());
        let _ = std::fs::remove_dir_all(&dest);
        let _ = std::fs::remove_dir_all(&new_root);
    }

    #[test]
    fn migration_plan_is_read_only_and_reports_actions() {
        let dest = temp_dir("plan");
        std::fs::write(dest.join(managed_name("bb-cli")), b"old").expect("cli");
        std::fs::write(dest.join(managed_name("bb-remote")), b"old").expect("remote");
        let plan = migration_plan(&dest, None, Some("9.9.9".to_string()), false);
        assert_eq!(plan["dryRun"], true);
        assert_eq!(plan["layout"], "legacy-rust");
        assert_eq!(plan["needsMigration"], true);
        assert_eq!(plan["actions"][0]["action"], "backup-remove");
        assert!(plan["actions"]
            .as_array()
            .expect("actions")
            .iter()
            .any(|action| action["rel"] == managed_name(SINGLE_STEM)));
        // 计划不落盘：旧文件仍在，没有创建 bridge.exe 或备份目录。
        assert!(dest.join(managed_name("bb-cli")).is_file());
        assert!(!dest.join(managed_name(SINGLE_STEM)).exists());
        assert!(!dest.join(".rollback").exists());
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn layout_check_reports_single_install() {
        // 测试进程不在 bridge 目录内，layout_check 只读当前可执行文件目录：至少不 panic、
        // 返回 ok/warn 二选一。
        let (status, detail) = layout_check();
        assert!(status == "ok" || status == "warn", "{status}");
        assert!(!detail.is_empty());
    }
}
