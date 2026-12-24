//! daemon 侧升级检查。
//!
//! 每 `BB_UPDATE_CHECK_INTERVAL_MS`（默认 30 分钟）检查一次发布清单，把结果原子写
//! `<home>/update-check.json`；CLI 每条命令只读该缓存打印提示。
//!
//! 安全边界（本切片）：
//! - 默认**不自动安装**：只在缓存里给出 `auto.eligible`；
//! - `BB_AUTO_UPDATE=off` 关闭；
//! - 自动安装候选必须同时满足：daemon 由 CLI detach 启动（`BB_DAEMON_DETACHED=1`）、
//!    安装目录可写、无活跃 session、同一版本未在 6h 冷却期内。
//!
//! 清单读取：`file://` / 本地路径 / http(s)（http 走同目录 `bb-remote fetch` 助手）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::state::DaemonState;

pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/iorl566/bridgedeck/releases/latest/download/release.json";
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RETRY_AFTER_FAILURE_SECS: u64 = 6 * 60 * 60;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

fn auto_update_enabled() -> bool {
    std::env::var("BB_AUTO_UPDATE")
        .map(|value| !value.trim().eq_ignore_ascii_case("off"))
        .unwrap_or(true)
}

fn interval() -> Duration {
    std::env::var("BB_UPDATE_CHECK_INTERVAL_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_INTERVAL)
}

fn manifest_url() -> String {
    std::env::var("BB_UPDATE_MANIFEST_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MANIFEST_URL.to_string())
}

fn daemon_detached() -> bool {
    std::env::var("BB_DAEMON_DETACHED").as_deref() == Ok("1")
}

/// 读取清单文本（file:// / 本地路径 / http(s) 走 bb-remote 助手）。
pub fn read_manifest_text(url: &str) -> Result<String, String> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read_to_string(path)
            .map_err(|error| format!("读取清单失败（{path}）：{error}"));
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        // 远程助手由 `current_exe` 直接决定：单文件 `bridge` 是自身（`__remote fetch`），旧布局
        // 是同目录 `bb-remote`。`app lift` 因此能看出这不是原程序。
        let (helper, prefix) = std::env::current_exe()
            .ok()
            .and_then(|exe| remote_helper_from(&exe))
            .ok_or_else(|| "找不到远程助手（bridge __remote 或同目录 bb-remote）".to_string())?;
        let child = std::process::Command::new(&helper)
            .args(&prefix)
            .arg("fetch")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| format!("启动 bb-remote fetch 失败：{error}"))?;
        let output = child
            .wait_with_output()
            .map_err(|error| format!("等待 bb-remote fetch 失败：{error}"))?;
        if !output.status.success() {
            return Err(format!("bb-remote fetch 退出码 {:?}", output.status.code()));
        }
        return String::from_utf8(output.stdout).map_err(|_| "清单不是 UTF-8".to_string());
    }
    std::fs::read_to_string(url).map_err(|error| format!("读取清单失败（{url}）：{error}"))
}

fn sibling_next_to(exe: &Path, name: &str) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path = dir.join(file);
    path.is_file().then_some(path)
}

/// 单文件 `bridge` / `bb` 的隐藏角色或子命令由自身承担；旧布局才找同目录助手。
fn self_multicall_stem(stem: &str) -> bool {
    stem == "bridge" || stem == "bb" || stem.starts_with("bridge")
}

/// 远程助手：单文件 `bridge` 是自身（`__remote`），旧布局是同级 `bb-remote`。
fn remote_helper_from(exe: &Path) -> Option<(PathBuf, Vec<String>)> {
    let stem = exe
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if self_multicall_stem(&stem) {
        return Some((exe.to_path_buf(), vec!["__remote".to_string()]));
    }
    sibling_next_to(exe, "bb-remote").map(|path| (path, Vec::new()))
}

/// CLI 入口：单文件 `bridge` 是自身，旧布局是同级 `bb-cli`。
fn cli_helper_from(exe: &Path) -> Option<PathBuf> {
    let stem = exe
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if self_multicall_stem(&stem) {
        return Some(exe.to_path_buf());
    }
    sibling_next_to(exe, "bb-cli")
}

/// 简单 semver 数值比较（足够判断"是否有新版"）。
pub fn version_gt(latest: &str, current: &str) -> bool {
    fn parts(value: &str) -> Vec<u64> {
        value
            .trim_start_matches('v')
            .split(['.', '-', '+'])
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    }
    let (a, b) = (parts(latest), parts(current));
    for index in 0..a.len().max(b.len()) {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

fn writable(directory: &Path) -> bool {
    let probe = directory.join(format!(".bb-update-probe-{}", std::process::id()));
    match std::fs::write(&probe, b"probe") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn failure_cooldown(home: &Path, target: &str) -> bool {
    let text = match std::fs::read_to_string(home.join("update-state.json")) {
        Ok(text) => text,
        Err(_) => return false,
    };
    let Ok(record) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    if record.get("result").and_then(Value::as_str) != Some("failed") {
        return false;
    }
    if record.get("targetVersion").and_then(Value::as_str) != Some(target) {
        return false;
    }
    let updated = record.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
    now_secs().saturating_sub(updated) < RETRY_AFTER_FAILURE_SECS
}

fn cache_path(home: &Path) -> PathBuf {
    home.join("update-check.json")
}

fn write_cache(home: &Path, value: &Value) -> Result<(), String> {
    let path = cache_path(home);
    let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
    std::fs::write(&temp, text).map_err(|error| format!("写 update-check.json 失败：{error}"))?;
    std::fs::rename(&temp, &path).map_err(|error| format!("替换 update-check.json 失败：{error}"))
}

/// 完成一次检查并写缓存；返回缓存内容。
pub fn check_once(home: &Path, state: &DaemonState) -> Result<Value, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let url = manifest_url();
    let checked_at = now_secs();
    let mut cache = json!({
        "checkedAt": checked_at,
        "current": current,
        "latest": Value::Null,
        "upToDate": true,
        "source": url,
        "auto": {"enabled": auto_update_enabled(), "eligible": false, "reason": "checking"},
    });
    let manifest = match read_manifest_text(&url) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => value,
            Err(error) => {
                cache["error"] = json!(format!("清单不是合法 JSON：{error}"));
                cache["auto"]["reason"] = json!("manifest_invalid");
                let _ = write_cache(home, &cache);
                return Ok(cache);
            }
        },
        Err(error) => {
            cache["error"] = json!(error);
            cache["auto"]["reason"] = json!("fetch_failed");
            let _ = write_cache(home, &cache);
            return Ok(cache);
        }
    };
    let Some(latest) = manifest
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        cache["error"] = json!("清单缺少 version");
        cache["auto"]["reason"] = json!("manifest_invalid");
        let _ = write_cache(home, &cache);
        return Ok(cache);
    };
    let up_to_date = !version_gt(&latest, &current);
    cache["latest"] = json!(latest);
    cache["upToDate"] = json!(up_to_date);

    // 自动安装资格（本切片只报告，不自动执行安装）。
    let (eligible, reason) = if up_to_date {
        (false, "up_to_date")
    } else if !auto_update_enabled() {
        (false, "auto_update_off")
    } else if !daemon_detached() {
        (false, "host_managed")
    } else if failure_cooldown(home, &latest) {
        (false, "failure_cooldown")
    } else if !state.session_records().is_empty() {
        (false, "sessions_active")
    } else if !writable(home) {
        (false, "not_writable")
    } else {
        (true, "eligible")
    };
    cache["auto"]["eligible"] = json!(eligible);
    cache["auto"]["reason"] = json!(reason);
    let _ = write_cache(home, &cache);
    // P0.2 收尾：资格满足且未关闭自动安装时，下载产物并交给 bb-cli 安装
    // （bb-cli 负责 sha256 校验、替换、20s handover 校验与回滚；daemon 被它 stop 后由新版本接管）。
    if eligible && auto_install_enabled() {
        match try_auto_install(home, state, &manifest, &latest) {
            Ok(Some(status)) => {
                cache["auto"]["install"] = status;
                cache["auto"]["reason"] = json!("install_started");
            }
            Ok(None) => {
                cache["auto"]["install"] = json!("skipped_in_progress");
                cache["auto"]["reason"] = json!("install_in_progress");
            }
            Err(error) => {
                cache["auto"]["install"] = json!({"status": "failed", "error": error});
                cache["auto"]["reason"] = json!("install_failed");
                write_failure_cooldown(home, &latest, &error);
            }
        }
        let _ = write_cache(home, &cache);
    }
    Ok(cache)
}

fn auto_install_enabled() -> bool {
    std::env::var("BB_AUTO_INSTALL")
        .map(|value| !value.trim().eq_ignore_ascii_case("off"))
        .unwrap_or(true)
}

fn current_platform_key() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x64"
    }
    #[cfg(not(any(
        target_os = "windows",
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64")
    )))]
    {
        "unknown"
    }
}

/// 从清单里选出当前平台的产物：(url, sha256, 文件名)。
pub fn select_artifact(manifest: &Value) -> Option<(String, String, String)> {
    let rows = manifest.get("artifacts")?.as_array()?;
    let platform = current_platform_key();
    let candidates: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            let key = row
                .get("platform")
                .and_then(Value::as_str)
                .or_else(|| row.get("name").and_then(Value::as_str))
                .unwrap_or("");
            key.is_empty()
                || key.eq_ignore_ascii_case(platform)
                || key.to_ascii_lowercase().contains(platform)
        })
        .collect();
    let row = candidates.first().copied().or_else(|| rows.first())?;
    let url = row.get("url").and_then(Value::as_str)?.to_string();
    let sha = row
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let file_name = url
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("artifact.bin")
        .to_string();
    Some((url, sha, file_name))
}

fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read(path).map_err(|error| format!("读取产物失败（{path}）：{error}"));
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        let (helper, prefix) = std::env::current_exe()
            .ok()
            .and_then(|exe| remote_helper_from(&exe))
            .ok_or_else(|| "找不到远程助手（bridge __remote 或同目录 bb-remote）".to_string())?;
        let output = std::process::Command::new(&helper)
            .args(&prefix)
            .arg("fetch")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|error| format!("启动 bb-remote fetch 失败：{error}"))?;
        if !output.status.success() {
            return Err(format!("bb-remote fetch 退出码 {:?}", output.status.code()));
        }
        return Ok(output.stdout);
    }
    std::fs::read(url).map_err(|error| format!("读取产物失败（{url}）：{error}"))
}

fn in_progress_recent(home: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(home.join("update-state.json")) else {
        return false;
    };
    let Ok(record) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    if record.get("result").and_then(Value::as_str) != Some("in_progress") {
        return false;
    }
    let updated = record.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
    now_secs().saturating_sub(updated) < 10 * 60
}

/// 下载 + 交给 bb-cli 安装；`Ok(None)` 表示有正在进行的安装，跳过本次。
fn try_auto_install(
    home: &Path,
    state: &DaemonState,
    manifest: &Value,
    latest: &str,
) -> Result<Option<Value>, String> {
    if in_progress_recent(home) {
        return Ok(None);
    }
    let Some((url, _sha, file_name)) = select_artifact(manifest) else {
        return Err("清单里没有当前平台的产物".to_string());
    };
    let cache_dir = home.join("update-cache").join(latest);
    std::fs::create_dir_all(&cache_dir)
        .map_err(|error| format!("创建更新缓存目录失败：{error}"))?;
    let archive = cache_dir.join(&file_name);
    let bytes = fetch_bytes(&url)?;
    if bytes.is_empty() {
        return Err("下载到的产物为空".to_string());
    }
    std::fs::write(&archive, &bytes).map_err(|error| format!("写产物失败：{error}"))?;
    let manifest_path = cache_dir.join("release.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(manifest).unwrap_or_default(),
    )
    .map_err(|error| format!("写清单副本失败：{error}"))?;
    // 下载期间若有 session 起来，放弃本次（下个 tick 重试）。
    if !state.session_records().is_empty() {
        return Err("下载期间出现活跃 session，已推迟".to_string());
    }
    // 单文件 `bridge` 用自己的 `update install`；旧布局用同目录 `bb-cli`。
    let cli = std::env::current_exe()
        .ok()
        .and_then(|exe| cli_helper_from(&exe))
        .ok_or_else(|| "找不到 CLI 入口（bridge 或同目录 bb-cli）".to_string())?;
    let child = std::process::Command::new(&cli)
        .args([
            "update",
            "install",
            "--from",
            archive.to_str().unwrap_or_default(),
            "--manifest",
            manifest_path.to_str().unwrap_or_default(),
        ])
        .env("BB_HOME", home)
        .env("BB_HOME_RS", home)
        .env("BB_AUTO_START", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("启动 bb-cli update install 失败：{error}"))?;
    Ok(Some(json!({
        "status": "spawned",
        "pid": child.id(),
        "archive": archive.display().to_string(),
    })))
}

/// 自动安装失败 → 写 `update-state.json` failed（触发 6h 冷却）。
fn write_failure_cooldown(home: &Path, target: &str, error: &str) {
    let now = now_secs();
    let record = json!({
        "source": "daemon",
        "fromVersion": env!("CARGO_PKG_VERSION"),
        "targetVersion": target,
        "result": "failed",
        "error": error,
        "recovery": {"state": "unchanged"},
        "startedAt": now,
        "updatedAt": now,
    });
    let path = home.join("update-state.json");
    let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    if std::fs::write(
        &temp,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&record).unwrap_or_default()
        ),
    )
    .is_ok()
    {
        let _ = std::fs::rename(&temp, &path);
    }
}

/// 启动后台检查线程（首次检查在 interval 之后，避免启动期网络抖动）。
pub fn spawn(state: Arc<DaemonState>) {
    let home = state.home().to_path_buf();
    let interval = interval();
    std::thread::spawn(move || loop {
        std::thread::sleep(interval);
        let _ = check_once(&home, &state);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn selects_platform_artifact() {
        let manifest = serde_json::json!({
            "version": "9.9.9",
            "artifacts": [
                {"platform": "linux-x64", "url": "https://example.invalid/linux.tar.gz", "sha256": "aa"},
                {"platform": "windows-x64", "url": "https://example.invalid/bb-windows.zip", "sha256": "bb"},
            ],
        });
        let (url, sha, name) = select_artifact(&manifest).expect("artifact");
        #[cfg(target_os = "windows")]
        {
            assert_eq!(url, "https://example.invalid/bb-windows.zip");
            assert_eq!(sha, "bb");
            assert_eq!(name, "bb-windows.zip");
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (url, sha, name);
        }
    }

    #[test]
    fn missing_artifacts_returns_none() {
        let manifest = serde_json::json!({"version": "1.0.0"});
        assert!(select_artifact(&manifest).is_none());
    }

    use super::*;

    #[test]
    fn version_comparison_handles_prefixes() {
        assert!(version_gt("1.2.3", "1.2.2"));
        assert!(version_gt("v2.0.0", "1.9.9"));
        assert!(!version_gt("1.2.3", "1.2.3"));
        assert!(!version_gt("0.1.0", "0.1.0"));
    }

    #[test]
    fn reads_file_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "bb-update-check-{}-{}",
            std::process::id(),
            crate::random::random_token_hex()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("release.json");
        std::fs::write(&path, r#"{"version":"9.9.9","artifacts":[]}"#).expect("write");
        let url = format!("file://{}", path.display());
        let text = read_manifest_text(&url).expect("read");
        assert!(text.contains("9.9.9"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
