//! `doctor` 环境自检：daemon/token/浏览器/版本 skew/升级状态/遗留文件。
//!
//! 输出形状对齐 Node `bridge doctor` 的 `{ok, result:{checks:[{status,name,detail}], home, daemonJson}}`；
//! `status` 三档 ok/warn/fail，`fail` 只用于硬失败（HOME 不可写 / daemon.json 缺失 / token 不通 / daemon 未运行）。
//! CLI 矩阵只比较 ok 与退出码，因此这里**只增字段**、不改既有键。

use std::path::Path;

use serde_json::{json, Value};

use crate::args::{ArgError, Args};

fn add(checks: &mut Vec<Value>, status: &str, name: &str, detail: impl Into<String>) {
    checks.push(json!({"status": status, "name": name, "detail": detail.into()}));
}

/// 返回退出码：0 = 无硬失败；1 = 有硬失败（未发现 daemon 等）。
pub(crate) fn run(args: &Args, home: &Path) -> Result<i32, ArgError> {
    let mut checks: Vec<Value> = Vec::new();
    let mut hard_ok = true;

    // 1) HOME 可写（daemon.json / 审计 / 升级状态都落在这里）。
    match std::fs::create_dir_all(home) {
        Ok(()) => match std::fs::write(home.join(".doctor-probe"), b"ok") {
            Ok(()) => {
                let _ = std::fs::remove_file(home.join(".doctor-probe"));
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
        },
        Err(error) => {
            hard_ok = false;
            add(
                &mut checks,
                "fail",
                "BB_HOME",
                format!("{} 无法创建：{error}", home.display()),
            );
        }
    }

    // 2) 发现文件 + 3) 健康 + 4) token + 5) 浏览器/会话。
    let daemon_json = home.join("daemon.json");
    let mut info = None;
    match bb_client::discovery::read_daemon_info(home) {
        Ok(found) => {
            add(
                &mut checks,
                "ok",
                "daemon.json",
                format!("pid {}, port {}", found.pid, found.port),
            );
            match found.protocol_version.as_deref() {
                Some("2.0") => add(&mut checks, "ok", "protocol", "2.0"),
                Some(other) => add(
                    &mut checks,
                    "warn",
                    "protocol",
                    format!("{other}（与 CLI 2.0 不一致）"),
                ),
                None => add(
                    &mut checks,
                    "warn",
                    "protocol",
                    "daemon.json 未声明协议版本（旧 daemon）",
                ),
            }
            info = Some(found);
        }
        Err(error) => {
            hard_ok = false;
            add(
                &mut checks,
                "fail",
                "daemon.json",
                format!("{}；{error}", daemon_json.display()),
            );
        }
    }

    if let Some(found) = info.as_ref() {
        match bb_client::http::get_health(found.port, 3_000) {
            Ok(health) => {
                add(
                    &mut checks,
                    "ok",
                    "daemon",
                    format!(
                        "运行中 pid {} port {} v{}",
                        health.get("pid").and_then(Value::as_u64).unwrap_or(0),
                        health.get("port").and_then(Value::as_u64).unwrap_or(0),
                        health.get("version").and_then(Value::as_str).unwrap_or("?")
                    ),
                );
                // 7) 版本 skew：CLI 二进制版本 vs daemon 声明版本。
                let daemon_version = health.get("version").and_then(Value::as_str).unwrap_or("");
                if daemon_version.is_empty() || daemon_version == env!("CARGO_PKG_VERSION") {
                    add(
                        &mut checks,
                        "ok",
                        "version-skew",
                        format!("CLI/daemon 均为 v{}", env!("CARGO_PKG_VERSION")),
                    );
                } else {
                    add(
                        &mut checks,
                        "warn",
                        "version-skew",
                        format!(
                            "CLI v{} 与 daemon v{daemon_version} 不一致（升级后需重启 daemon）",
                            env!("CARGO_PKG_VERSION")
                        ),
                    );
                }
            }
            Err(error) => {
                hard_ok = false;
                add(&mut checks, "fail", "daemon", format!("不可达：{error}"));
            }
        }

        match crate::rpc::call("status", &json!({}), 5_000) {
            Ok(body) if body.get("ok").and_then(Value::as_bool) == Some(true) => {
                add(&mut checks, "ok", "token", "有效（/rpc status 通）");
                let browsers = body
                    .get("result")
                    .and_then(|result| result.get("browsers"))
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                if browsers > 0 {
                    add(
                        &mut checks,
                        "ok",
                        "browsers",
                        format!("{browsers} 个已连接"),
                    );
                } else {
                    add(
                        &mut checks,
                        "warn",
                        "browsers",
                        "0 个已连接（在浏览器里启用扩展）",
                    );
                }
            }
            Ok(body) => {
                hard_ok = false;
                let code = body
                    .get("error")
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("E_RPC");
                add(&mut checks, "fail", "token", format!("/rpc 返回 {code}"));
            }
            Err(error) => {
                hard_ok = false;
                add(&mut checks, "fail", "token", error.to_string());
            }
        }
    }

    // 8) 升级状态（update-state.json / update-check.json）。
    let state_path = home.join("update-state.json");
    match std::fs::read_to_string(&state_path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => add(
                &mut checks,
                "ok",
                "update-state",
                format!(
                    "stage={} result={}",
                    value.get("stage").and_then(Value::as_str).unwrap_or("?"),
                    value.get("result").and_then(Value::as_str).unwrap_or("?")
                ),
            ),
            Err(error) => add(
                &mut checks,
                "warn",
                "update-state",
                format!("{} 不可解析：{error}", state_path.display()),
            ),
        },
        Err(_) => add(&mut checks, "ok", "update-state", "无升级记录"),
    }
    match std::fs::read_to_string(home.join("update-check.json")) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => add(
                &mut checks,
                "ok",
                "update-check",
                format!(
                    "latest={}",
                    value.get("latest").and_then(Value::as_str).unwrap_or("?")
                ),
            ),
            Err(_) => add(&mut checks, "warn", "update-check", "缓存不可解析"),
        },
        Err(_) => add(&mut checks, "ok", "update-check", "无检查缓存"),
    }

    // 9) 升级遗留文件（old-*/new-* 与当前可执行文件同目录）。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let mut leftovers: Vec<String> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("old-") || name.starts_with("new-") {
                        leftovers.push(name);
                    }
                }
            }
            if leftovers.is_empty() {
                add(&mut checks, "ok", "leftovers", "无 old-*/new-* 残留");
            } else {
                add(
                    &mut checks,
                    "warn",
                    "leftovers",
                    format!("发现 {} 个残留：{}", leftovers.len(), leftovers.join(", ")),
                );
            }
            // 10) 交付形态：multicall `bb` 不依赖同目录 bb-mcp.exe；独立构建需要同目录 daemon。
            let stem = exe
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if stem == "bb" {
                add(
                    &mut checks,
                    "ok",
                    "layout",
                    "multicall（单 exe：daemon/mcp 由角色词分派）",
                );
            } else {
                let daemon = if cfg!(windows) {
                    "bb-daemon.exe"
                } else {
                    "bb-daemon"
                };
                let present = dir.join(daemon).is_file();
                add(
                    &mut checks,
                    if present { "ok" } else { "warn" },
                    "layout",
                    format!(
                        "独立构建（同目录 {daemon} {}）",
                        if present { "存在" } else { "缺失" }
                    ),
                );
            }
        }
    }

    // 输出：JSON 与 Node 同形；人类可读逐行。
    if args.json {
        let mut payload = json!({
            "ok": hard_ok,
            "result": {
                "checks": checks,
                "home": home.display().to_string(),
                "daemonJson": daemon_json.display().to_string(),
            }
        });
        if !hard_ok {
            payload["error"] = json!({"code": "E_ENV", "message": "环境自检未通过"});
        }
        println!("{payload}");
    } else {
        for check in &checks {
            let status = check["status"].as_str().unwrap_or("?");
            let label = match status {
                "ok" => "[ok]  ",
                "warn" => "[warn]",
                _ => "[fail]",
            };
            println!(
                "{label} {:<14} {}",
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

    fn temp_home(tag: &str) -> std::path::PathBuf {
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
}
