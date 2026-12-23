//! `doctor` 环境自检：运行时/daemon/token/浏览器/扩展/配对/安装/日志/磁盘/TLS。
//!
//! 输出形状与检查集按 `bridge doctor`：`{ok, result:{checks:[{status,name,detail}], home, daemonJson, log[, daemon]}}`；
//! `status` 三档 ok/warn/fail，`fail` 只用于硬失败（HOME 不可写 / daemon 不可达或 token 不通）。
//! 单文件版本没有 Node 运行时：`node` 检查如实报告系统 Node（若存在）或“未安装（内置运行时）”，不参与硬失败。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

fn add(checks: &mut Vec<Value>, status: &str, name: &str, detail: impl Into<String>) {
    checks.push(json!({"status": status, "name": name, "detail": detail.into()}));
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", bytes as f64 / 1024.0);
    }
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// Node 运行时版本：系统有 `node` 时如实报告；单文件产品不依赖它，未安装也不扣分。
fn node_version() -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(if cfg!(windows) { "node.exe" } else { "node" }));
        }
    }
    candidates.push(PathBuf::from(if cfg!(windows) {
        "node.exe"
    } else {
        "node"
    }));
    for candidate in candidates {
        if let Ok(output) = std::process::Command::new(&candidate)
            .arg("--version")
            .output()
        {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if output.status.success() && !text.is_empty() {
                return text;
            }
        }
    }
    "未安装（内置运行时，不需要 Node）".to_string()
}

/// 仓库根（用于读取 package.json 与扩展 manifest）；安装形态缺失时按 cwd/可执行文件祖先探测。
fn repo_root() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut current = exe.parent().map(Path::to_path_buf);
        for _ in 0..6 {
            let Some(dir) = current else { break };
            candidates.push(dir.clone());
            current = dir.parent().map(Path::to_path_buf);
        }
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(".."),
    );
    candidates
        .into_iter()
        .find(|dir| dir.join("package.json").is_file() && dir.join("extension").is_dir())
}

fn read_tail_lines(path: &Path, max_bytes: u64) -> Vec<String> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if meta.len() <= max_bytes {
        return text.lines().map(str::to_string).collect();
    }
    // 只取尾部 max_bytes（避免大日志）：按字节截断后丢掉半行。
    let bytes = text.as_bytes();
    let start = bytes.len().saturating_sub(max_bytes as usize);
    let slice = &bytes[start..];
    let text = String::from_utf8_lossy(slice);
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if start > 0 && lines.len() > 1 {
        lines.remove(0);
    }
    lines
}

fn looks_like_error(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let word = lower.contains("error") || lower.contains("failed") || lower.contains("exception");
    word || line.contains("失败") || line.contains("异常")
}

/// 返回退出码：0 = 无硬失败；1 = 有硬失败。
pub(crate) fn run(args: &Args, home: &Path) -> Result<i32, ArgError> {
    let mut checks: Vec<Value> = Vec::new();
    let mut hard_ok = true;

    add(&mut checks, "ok", "node", node_version());

    // 1) HOME 可写。
    match std::fs::create_dir_all(home) {
        Ok(()) => {
            let probe = home.join(".doctor-probe");
            match std::fs::write(&probe, b"ok") {
                Ok(()) => {
                    let _ = std::fs::remove_file(&probe);
                    add(&mut checks, "ok", "BB_HOME", home.display().to_string());
                }
                Err(error) => {
                    hard_ok = false;
                    add(
                        &mut checks,
                        "fail",
                        "BB_HOME",
                        format!("{} 不可写：{error}", home.display()),
                    );
                }
            }
        }
        Err(error) => {
            hard_ok = false;
            add(
                &mut checks,
                "fail",
                "BB_HOME",
                format!("{} 不可写：{error}", home.display()),
            );
        }
    }

    let daemon_json = home.join("daemon.json");
    let log_path = home.join("daemon.log");

    let info = match bb_client::discovery::read_daemon_info(home) {
        Ok(found) => {
            add(
                &mut checks,
                "ok",
                "daemon.json",
                format!("pid {}, port {}", found.pid, found.port),
            );
            Some(found)
        }
        Err(_) => {
            add(
                &mut checks,
                "fail",
                "daemon.json",
                format!("{} 不存在", daemon_json.display()),
            );
            None
        }
    };

    // 2) 日志与磁盘。
    match std::fs::metadata(&log_path) {
        Ok(meta) => add(
            &mut checks,
            "ok",
            "log",
            format!("{}（{}）", log_path.display(), format_bytes(meta.len())),
        ),
        Err(_) => add(
            &mut checks,
            "warn",
            "log",
            format!("{} 尚不存在（首次写入日志后出现）", log_path.display()),
        ),
    }
    if let Ok(available) = fs2::available_space(home) {
        add(
            &mut checks,
            if available > 50 * 1024 * 1024 {
                "ok"
            } else {
                "warn"
            },
            "disk",
            format!("BB_HOME 可用 {}", format_bytes(available)),
        );
    }

    // 3) 安装/版本一致性（仓库形态可用时）。
    if let Some(root) = repo_root() {
        let package_version = std::fs::read_to_string(root.join("package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let manifest_version =
            std::fs::read_to_string(root.join("extension").join("manifest.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| {
                    value
                        .get("version")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
        match (package_version, manifest_version) {
            (Some(package), Some(extension)) => {
                let same = package == extension;
                add(
                    &mut checks,
                    if same { "ok" } else { "warn" },
                    "install",
                    format!(
                        "repo v{package}，extension v{extension}{}",
                        if same {
                            ""
                        } else {
                            "（版本不一致：重新加载/构建扩展）"
                        }
                    ),
                );
            }
            _ => add(
                &mut checks,
                "warn",
                "install",
                "读取 package/manifest 失败：文件缺失或不可解析",
            ),
        }
    } else {
        add(
            &mut checks,
            "warn",
            "install",
            "读取 package/manifest 失败：未找到仓库/扩展目录",
        );
    }

    // 3b) 安装布局：单文件 / 旧多文件 / 旧便携布局，以及迁移提示。
    {
        let (status, detail) = super::update_install::layout_check();
        add(&mut checks, &status, "install-layout", detail);
    }

    // 4) TLS 证书状态（只提示）。
    if home.join("tls").join("cert.pfx").exists() {
        add(
            &mut checks,
            "ok",
            "tls",
            "cert.pfx 存在（BB_TLS=1 可用 WSS）",
        );
    } else {
        add(
            &mut checks,
            "ok",
            "tls",
            "未启用（无 cert.pfx；需要加密时用 BB_TLS=1 启动）",
        );
    }

    // 5) 日志尾部错误摘要（最后 64KB / 200 行）。
    let tail = read_tail_lines(&log_path, 64 * 1024);
    if tail.is_empty() {
        add(&mut checks, "ok", "log-errors", "无日志（尚未写入）");
    } else {
        let recent: Vec<&String> = tail
            .iter()
            .rev()
            .take(200)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let bad: Vec<&&String> = recent
            .iter()
            .filter(|line| looks_like_error(line))
            .collect();
        if bad.is_empty() {
            add(&mut checks, "ok", "log-errors", "最近 200 行无错误");
        } else {
            let last = bad
                .last()
                .map(|line| line.chars().take(120).collect::<String>())
                .unwrap_or_default();
            add(
                &mut checks,
                "warn",
                "log-errors",
                format!("{} 条可疑错误（最近 200 行），最后：{last}", bad.len()),
            );
        }
    }

    // 6) daemon / token / 浏览器 / 会话 / 端口。
    let health = info
        .as_ref()
        .and_then(|found| bb_client::http::get_health(found.port, 3_000).ok());
    let mut daemon_status_body: Option<Value> = None;
    let mut browsers_count = 0_u64;
    if let (Some(found), Some(health)) = (info.as_ref(), health.as_ref()) {
        let pid = health.get("pid").and_then(Value::as_u64).unwrap_or(0);
        let port = health.get("port").and_then(Value::as_u64).unwrap_or(0);
        let uptime = health.get("uptimeMs").and_then(Value::as_i64).unwrap_or(0);
        add(
            &mut checks,
            "ok",
            "daemon",
            format!(
                "运行中 pid {pid}, port {port}, uptime {}",
                crate::format::format_uptime(uptime)
            ),
        );
        match crate::rpc::call("status", &json!({"doctor": true}), 5_000) {
            Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                add(&mut checks, "ok", "token", "有效（/rpc status 通）");
                daemon_status_body = Some(body);
            }
            Ok(body) => {
                hard_ok = false;
                let code = body
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                add(&mut checks, "fail", "token", format!("/rpc 返回 {code}"));
            }
            Err(error) => {
                hard_ok = false;
                add(&mut checks, "fail", "token", error.to_string());
            }
        }
        browsers_count = health.get("browsers").and_then(Value::as_u64).unwrap_or(0);
        if browsers_count > 0 {
            add(
                &mut checks,
                "ok",
                "browsers",
                format!("{browsers_count} 个已连接"),
            );
        } else {
            add(
                &mut checks,
                "warn",
                "browsers",
                "0 个已连接（在浏览器里启用扩展）",
            );
        }
        let sessions = health.get("sessions").and_then(Value::as_u64).unwrap_or(0);
        add(&mut checks, "ok", "sessions", format!("{sessions} 个活动"));
        let wanted_port = u64::from(found.port);
        let actual_port = health.get("port").and_then(Value::as_u64).unwrap_or(0);
        if actual_port != 0 && wanted_port != actual_port {
            add(
                &mut checks,
                "warn",
                "port",
                format!("daemon.json 记录 {wanted_port}，实际监听 {actual_port}（可能有旧 daemon 残留）"),
            );
        } else {
            add(&mut checks, "ok", "port", format!("{actual_port}"));
        }
    } else {
        hard_ok = false;
        add(
            &mut checks,
            "fail",
            "daemon",
            "未运行（运行 bridge daemon start）",
        );
    }

    // 7) 扩展安装与 UI 自检。
    let extension_manifest = repo_root().map(|root| root.join("extension").join("manifest.json"));
    match extension_manifest.as_ref() {
        Some(path) if path.is_file() => {
            add(&mut checks, "ok", "extension", path.display().to_string())
        }
        Some(path) => add(
            &mut checks,
            "warn",
            "extension",
            format!("{} 不存在（扩展未加载/未构建）", path.display()),
        ),
        None => add(&mut checks, "warn", "extension", "未找到扩展目录"),
    }
    if info.is_some() && browsers_count > 0 {
        match crate::rpc::call("diagnostics.ui", &json!({}), 5_000) {
            Ok(body)
                if body.get("ok").and_then(Value::as_bool) == Some(true)
                    && body.pointer("/result/ok").and_then(Value::as_bool) == Some(true) =>
            {
                let package = body
                    .pointer("/result/packageVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                add(
                    &mut checks,
                    "ok",
                    "extension-ui",
                    format!("popup/options/图标可加载（ext v{package}）"),
                );
            }
            Ok(body) => {
                hard_ok = false;
                let text = serde_json::to_string(
                    body.get("result")
                        .or_else(|| body.get("error"))
                        .unwrap_or(&Value::Null),
                )
                .unwrap_or_default();
                add(
                    &mut checks,
                    "fail",
                    "extension-ui",
                    text.chars().take(240).collect::<String>(),
                );
            }
            Err(error) => {
                hard_ok = false;
                add(&mut checks, "fail", "extension-ui", error.to_string());
            }
        }
    } else {
        add(&mut checks, "warn", "extension-ui", "浏览器未连接，跳过");
    }

    // 8) CLI/daemon 与扩展版本漂移。
    if info.is_some() {
        match crate::rpc::call("browsers", &json!({}), 3_000) {
            Ok(body) => {
                let mut versions: Vec<String> = body
                    .pointer("/result/browsers")
                    .and_then(Value::as_array)
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|item| item.get("extVersion").and_then(Value::as_str))
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                versions.sort();
                versions.dedup();
                let cli_version = env!("CARGO_PKG_VERSION");
                let mismatched: Vec<&String> = versions
                    .iter()
                    .filter(|version| version.as_str() != cli_version)
                    .collect();
                if versions.is_empty() {
                    add(
                        &mut checks,
                        "ok",
                        "version-skew",
                        "无已连接扩展，跳过版本比对",
                    );
                } else if !mismatched.is_empty() {
                    let joined = mismatched
                        .iter()
                        .map(|value| value.as_str())
                        .collect::<Vec<_>>()
                        .join("/");
                    add(
                        &mut checks,
                        "warn",
                        "version-skew",
                        format!("CLI/daemon v{cli_version} 与扩展 v{joined} 不一致：更新 CLI 或扩展后重启 daemon（bridge update install --from <包>）"),
                    );
                } else {
                    add(
                        &mut checks,
                        "ok",
                        "version-skew",
                        format!("CLI/daemon 与扩展均为 v{cli_version}"),
                    );
                }
            }
            Err(_) => add(
                &mut checks,
                "warn",
                "version-skew",
                "读取扩展版本失败（daemon 未响应？）",
            ),
        }
    }

    // 9) 配对状态。
    if info.is_some() {
        let pair_body = crate::rpc::call("pair.list", &json!({}), 3_000);
        let browsers_body = crate::rpc::call("browsers", &json!({}), 3_000);
        if let Ok(pair_body) = pair_body {
            if pair_body.get("ok").and_then(Value::as_bool) == Some(true) {
                let pairing = pair_body.get("result").cloned().unwrap_or(Value::Null);
                let devices = pairing
                    .get("knownDevices")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                let pending = pairing
                    .get("pairings")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                let unpaired = browsers_body
                    .ok()
                    .and_then(|body| {
                        body.pointer("/result/browsers")
                            .and_then(Value::as_array)
                            .map(|rows| {
                                rows.iter()
                                    .filter(|item| {
                                        item.get("localAuth").and_then(Value::as_str)
                                            == Some("unpaired")
                                    })
                                    .count()
                            })
                    })
                    .unwrap_or(0);
                let strict = pairing.get("strict").and_then(Value::as_bool) == Some(true);
                let mode = if strict {
                    "必需模式（未配对连接被拒绝）"
                } else {
                    "可选模式（未配对连接可用，但会显示身份警告）"
                };
                let warn = !strict && unpaired > 0;
                add(
                    &mut checks,
                    if warn { "warn" } else { "ok" },
                    "pairing",
                    format!(
                        "{mode}；已知设备 {devices}，待配对码 {pending}{}",
                        if unpaired > 0 {
                            format!("，未配对连接 {unpaired}")
                        } else {
                            String::new()
                        }
                    ),
                );
                if warn {
                    add(
                        &mut checks,
                        "warn",
                        "pairing-hint",
                        "未配对连接无法证明身份：运行 bridge daemon pair（或 bridge pair create 生成远程码）",
                    );
                }
            }
        }
    }

    // 10) daemon 侧自检（ledger/transfer/queue/daemon-doctor）。
    let doctor_report = daemon_status_body
        .as_ref()
        .and_then(|body| body.pointer("/result/doctor"))
        .cloned();
    if let Some(report) = &doctor_report {
        let rows = report
            .get("checks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (area, name) in [
            ("ledger", "daemon-ledger"),
            ("transfer", "daemon-transfer"),
            ("queue", "daemon-queue"),
        ] {
            let area_rows: Vec<&Value> = rows
                .iter()
                .filter(|item| item.get("area").and_then(Value::as_str) == Some(area))
                .collect();
            if area_rows.is_empty() {
                continue;
            }
            let has_fail = area_rows
                .iter()
                .any(|item| item.get("status").and_then(Value::as_str) == Some("fail"));
            let has_warn = area_rows
                .iter()
                .any(|item| item.get("status").and_then(Value::as_str) == Some("warn"));
            let status = if has_fail {
                "warn"
            } else if has_warn {
                "warn"
            } else {
                "ok"
            };
            let detail = area_rows
                .iter()
                .map(|item| {
                    item.get("detail")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join("；");
            add(&mut checks, status, name, detail);
        }
        let summary = report.get("summary").cloned().unwrap_or(Value::Null);
        let total = summary
            .get("total")
            .and_then(Value::as_u64)
            .unwrap_or(rows.len() as u64);
        let ok = summary.get("ok").and_then(Value::as_u64).unwrap_or(0);
        let warn = summary.get("warn").and_then(Value::as_u64).unwrap_or(0);
        let fail = summary.get("fail").and_then(Value::as_u64).unwrap_or(0);
        add(
            &mut checks,
            if report.get("status").and_then(Value::as_str) == Some("fail") {
                "warn"
            } else {
                "ok"
            },
            "daemon-doctor",
            format!("daemon 自检 {total} 项：ok {ok}，warn {warn}，fail {fail}"),
        );
    } else if info.is_some() {
        add(
            &mut checks,
            "ok",
            "daemon-doctor",
            "旧 daemon 未提供自检数据（升级后可见 ledger/transfer/queue 状态）",
        );
    }

    if args.json {
        let mut payload = json!({
            "ok": hard_ok,
            "result": {
                "checks": checks,
                "home": home.display().to_string(),
                "daemonJson": daemon_json.display().to_string(),
                "log": log_path.display().to_string(),
            }
        });
        if let Some(report) = doctor_report {
            payload["result"]["daemon"] = report;
        }
        if !hard_ok {
            payload["error"] = json!({"code": "E_ENV", "message": "环境自检未通过"});
        }
        output::emit_page_success("doctor", &payload);
    } else {
        let label = |status: &str| match status {
            "ok" => "[ok]  ",
            "warn" => "[warn]",
            "fail" => "[fail]",
            _ => "[?]   ",
        };
        for check in &checks {
            println!(
                "{} {:<14} {}",
                label(check["status"].as_str().unwrap_or("?")),
                check["name"].as_str().unwrap_or("?"),
                check["detail"].as_str().unwrap_or("")
            );
        }
        if !hard_ok {
            eprintln!("错误 E_ENV: 环境自检未通过");
        }
    }
    Ok(if hard_ok { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("bb-doctor-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn doctor_reports_missing_daemon_as_hard_failure() {
        let home = temp_home("missing");
        let args = crate::args::parse(&["doctor".to_string()]).expect("doctor 参数");
        let code = run(&args, &home).expect("doctor 应返回退出码而不是 ArgError");
        assert_eq!(code, 1, "没有 daemon.json 时应判硬失败");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn doctor_creates_home_and_reports_writable() {
        let home = temp_home("writable");
        let args = crate::args::parse(&["doctor".to_string()]).expect("doctor 参数");
        let _ = run(&args, &home);
        assert!(home.is_dir(), "doctor 应创建 BB_HOME");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn node_check_never_fails() {
        let detail = node_version();
        assert!(!detail.is_empty());
    }
}
