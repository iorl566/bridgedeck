//! 在线升级的"安装/回滚/暂存应用/拉取清单"（P6 收尾）。
//!
//! 行为（原生二进制布局）：
//! - 归档解包用系统 `tar`（Windows 10+ 自带 bsdtar，同时支持 zip/tar.gz）；
//! - 受管文件：`bb-cli(.exe)` / `bb-daemon(.exe)` / `bb-mcp(.exe)` / `bb-remote(.exe)`；
//! - 备份目录默认 `<dest>/.rollback/<stamp>`，写 `install.json`（entries 记录每个文件是否原本存在）；
//! - 替换用"先移走旧的、再放新的"（Windows 上运行中的 exe 允许 rename，不允许覆盖写）；
//! - 回滚按 install.json 恢复；保留最近 3 份备份；
//! - 可选 `--manifest` 做 sha256 校验；可选重启（`--no-restart` 关闭），重启失败自动回滚。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::update_state;

const MANAGED: [&str; 4] = ["bb-cli", "bb-daemon", "bb-mcp", "bb-remote"];
const KEEP_BACKUPS: usize = 3;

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

/// `update install --from <archive> [--dest <dir>] [--manifest <json>] [--no-restart]`
pub fn install(args: &Args) -> Result<i32, ArgError> {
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
            &dest.join(managed_name("bb-cli")),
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
    let mut version: Option<String> = None;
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
            "更新包里没有 bb-* 可执行文件（不是 BridgeDeck 原生包）",
        ));
    };
    if version.is_none() {
        version = read_version(&new_root);
    }
    let target = version.clone().unwrap_or_else(|| "unknown".to_string());
    let cli_exe = dest.join(managed_name("bb-cli"));
    let mut record = update_state::start("command", &target, &cli_exe);
    record = update_state::enter(record, "install");
    let backup_dir = dest.join(".rollback").join(stamp());
    let entries = match backup_and_swap(&new_root, &dest, &backup_dir, version.clone()) {
        Ok(entries) => entries,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp);
            return Ok(fail(args, "E_UPDATE", &format!("替换文件失败：{error}")));
        }
    };
    let _ = std::fs::remove_dir_all(&temp);
    prune_backups(&dest, KEEP_BACKUPS);
    let restart = if args.flags.enabled("no-restart") {
        json!({"skipped": true})
    } else {
        restart_daemon(&dest)
    };
    let restart_ok = restart.get("ok").and_then(Value::as_bool) != Some(false);
    if !restart_ok {
        let _ = restore_from(&backup_dir);
        // 回滚后尝试用旧版本重新拉起 daemon。
        let old_restart = restart_daemon(&dest);
        let serving = old_restart.get("ok").and_then(Value::as_bool) == Some(true);
        let message = format!(
            "新版本 daemon 启动失败，已自动回滚：{}",
            restart
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
        let _ = update_state::fail(
            record.clone(),
            &message,
            json!({"state": "restored", "daemonServing": serving}),
        );
        return Ok(fail(args, "E_UPDATE", &message));
    }
    if args.flags.enabled("no-restart") {
        let _ = update_state::succeed(record);
    } else {
        record = update_state::enter(record, "handover");
        let _ = update_state::succeed(record);
    }
    let result = json!({
        "ok": true,
        "result": {
            "version": version,
            "dest": dest.display().to_string(),
            "backupDir": backup_dir.display().to_string(),
            "installed": entries.len(),
            "backup": backup_dir.display().to_string(),
            "restart": restart,
        }
    });
    if args.json {
        output::emit_page_success("update", &result);
    } else if !args.quiet {
        println!(
            "已安装更新：{}（备份：{}）",
            version.unwrap_or_else(|| "unknown".to_string()),
            backup_dir.display()
        );
        for entry in &entries {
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
        if restart.get("ok").and_then(Value::as_bool) == Some(true) {
            println!("daemon 已重启（pid {}）", restart["pid"]);
        } else if restart.get("skipped").is_none() {
            println!("提示：daemon 未自动重启，请手动 bridge daemon restart");
        }
    }
    Ok(0)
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
    if args.json {
        argv.push("--json".to_string());
    }
    let parsed = crate::args::parse(&argv)?;
    install(&parsed)
}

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
    let result = json!({
        "ok": true,
        "result": {
            "source": source,
            "out": out.display().to_string(),
            "cached": cache.display().to_string(),
            "version": manifest.get("version").cloned().unwrap_or(Value::Null),
        }
    });
    if args.json {
        output::emit_page_success("update", &result);
    } else if !args.quiet {
        println!(
            "已获取发布清单：{}（版本 {}）",
            out.display(),
            manifest
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("?")
        );
    }
    Ok(0)
}

fn fetch_http(url: &str) -> Result<String, ArgError> {
    let helper = std::env::current_exe().ok().and_then(|exe| {
        exe.parent().map(|dir| {
            dir.join(if cfg!(windows) {
                "bb-remote.exe"
            } else {
                "bb-remote"
            })
        })
    });
    let Some(helper) = helper.filter(|path| path.is_file()) else {
        return Err(ArgError::new(
            "找不到 bb-remote 助手（应与 bb-cli 同目录），无法下载发布清单",
        ));
    };
    let output = std::process::Command::new(helper)
        .arg("fetch")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| ArgError::new(format!("启动 bb-remote 失败：{error}")))?;
    if !output.status.success() {
        return Err(ArgError::new(format!(
            "下载清单失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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

fn has_managed(root: &Path) -> bool {
    MANAGED
        .iter()
        .any(|stem| root.join(managed_name(stem)).is_file())
}

fn find_root(dir: &Path) -> Option<PathBuf> {
    if has_managed(dir) {
        return Some(dir.to_path_buf());
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let candidate = entry.path();
        if has_managed(&candidate) {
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

/// 备份 + 替换受管文件，返回 entries 并写 install.json。
fn backup_and_swap(
    new_root: &Path,
    dest: &Path,
    backup_dir: &Path,
    version: Option<String>,
) -> std::io::Result<Vec<Value>> {
    std::fs::create_dir_all(backup_dir)?;
    let mut entries = Vec::new();
    for stem in MANAGED {
        let name = managed_name(stem);
        let target = dest.join(&name);
        let source = new_root.join(&name);
        let existed = target.is_file();
        if existed {
            std::fs::copy(&target, backup_dir.join(&name))?;
        }
        if source.is_file() {
            if existed {
                // Windows：运行中的 exe 允许 rename，不允许覆盖写。
                let parked = backup_dir.join(format!("{name}.old"));
                std::fs::rename(&target, &parked)?;
            }
            std::fs::copy(&source, &target)?;
        } else if existed {
            std::fs::remove_file(&target)?;
        }
        entries.push(json!({"rel": name, "existed": existed}));
    }
    let record = json!({
        "version": version,
        "dest": dest.display().to_string(),
        "entries": entries,
        "createdAt": now_ms(),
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
        if rel.is_empty() {
            continue;
        }
        let target = dest.join(rel);
        let backup = backup_dir.join(rel);
        if entry.get("existed").and_then(Value::as_bool) == Some(true) && backup.is_file() {
            if target.exists() {
                let _ = std::fs::remove_file(&target);
            }
            std::fs::copy(&backup, &target).map_err(|error| format!("恢复 {rel} 失败：{error}"))?;
        } else if target.exists() {
            let _ = std::fs::remove_file(&target);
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

fn restart_daemon(dest: &Path) -> Value {
    let Some(info_path) = daemon_json() else {
        return json!({"skipped": true, "reason": "没有运行中的 daemon"});
    };
    let Ok(text) = std::fs::read_to_string(&info_path) else {
        return json!({"ok": false, "error": "读取 daemon.json 失败"});
    };
    let Ok(info) = serde_json::from_str::<Value>(&text) else {
        return json!({"ok": false, "error": "daemon.json 不是合法 JSON"});
    };
    let old_pid = info.get("pid").and_then(Value::as_u64).unwrap_or(0);
    let port = info.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
    // 停掉旧 daemon（优先走 RPC，失败则忽略）
    if let Ok(daemon_info) = bb_client::parse_daemon_json(&info_path, &text) {
        let _ = bb_client::post_rpc(&daemon_info, "daemon.stop", &json!({}), 5_000);
    }
    // 等旧 daemon 真正退出（最多 5s），避免新旧锁/端口冲突。
    let stop_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < stop_deadline {
        if bb_client::http::get_health(port, 200).is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let exe = dest.join(managed_name("bb-daemon"));
    if !exe.is_file() {
        return json!({"ok": false, "error": format!("找不到 {}", exe.display())});
    }
    let extra_env = [
        ("BB_HOME_RS", home().as_os_str().to_os_string()),
        ("BB_DAEMON_DETACHED", std::ffi::OsString::from("1")),
    ];
    let args = vec![
        "--port".to_string(),
        port.to_string(),
        "--foreground".to_string(),
    ];
    let spawned_pid = match crate::win_spawn::spawn_detached(&exe, &args, &extra_env) {
        Ok(pid) => pid,
        Err(error) => return json!({"ok": false, "error": error}),
    };
    // 20s 内确认新 daemon 就绪（pid 变化 + health 200）。
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(20);
    loop {
        if let Ok(text) = std::fs::read_to_string(&info_path) {
            if let Ok(current) = serde_json::from_str::<Value>(&text) {
                let new_pid = current.get("pid").and_then(Value::as_u64).unwrap_or(0);
                let new_port = current.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
                if new_pid != 0
                    && new_pid != old_pid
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
        assert_eq!(entries.len(), MANAGED.len());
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
}
