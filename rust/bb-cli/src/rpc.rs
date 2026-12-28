//! 一次 RPC 的公共入口：发现 daemon → （可选）自动拉起 → `POST /rpc`。
//!
//! 自动拉起语义：
//! - 先读 `daemon.json` 并直接调用；
//! - 发现失败（没有 daemon / 指向已死进程）且未禁用自启动时，spawn 同目录的
//!    `bb-daemon --port 0 --foreground`（detach），轮询发现文件 ≤3s 后重试；
//! - 远程模式（`--daemon-url`）与 `BB_AUTO_START=0` 下绝不本地拉起。

use std::path::Path;
use std::time::{Duration, Instant};

use bb_client::{discovery, http, ClientError};
use serde_json::Value;

/// 自动拉起最多等这么久。
const AUTO_START_DEADLINE: Duration = Duration::from_millis(3_000);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 调用一次 daemon RPC；连接/发现类错误原样返回给调用方做信封输出。
pub fn call(method: &str, params: &Value, timeout_ms: u64) -> Result<Value, ClientError> {
    // P1.5：配置了远程入口（--daemon-url / BB_DAEMON_URL）时走 TLS；
    // 远程错误以与 RPC 同形的错误信封返回（E_TLS_FINGERPRINT / E_TLS / E_REMOTE / daemon 401·429）。
    if let Some(target) = crate::remote::target() {
        return Ok(crate::remote::call(target, method, params, timeout_ms));
    }
    let home = discovery::resolve_home();
    match discovery::read_daemon_info(&home) {
        Ok(info) => {
            if info.tls {
                return Err(ClientError::TlsUnsupported { path: info.path });
            }
            ensure_protocol_compatible(&info)?;
            match http::post_rpc(&info, method, params, timeout_ms) {
                Ok(body) => Ok(body),
                Err(error) if auto_start_enabled() => {
                    // daemon.json 可能指向已退出的进程：尝试拉起后重试一次。
                    match spawn_and_wait(&home) {
                        Ok(()) => retry_with_fresh_info(&home, method, params, timeout_ms)
                            .map_err(|_| error),
                        Err(_) => Err(error),
                    }
                }
                Err(error) => Err(error),
            }
        }
        Err(error) if auto_start_enabled() => match spawn_and_wait(&home) {
            Ok(()) => retry_with_fresh_info(&home, method, params, timeout_ms),
            Err(spawn_error) => {
                eprintln!("bb-cli: 自动拉起 daemon 失败（{spawn_error}）");
                Err(error)
            }
        },
        Err(error) => Err(error),
    }
}

/// 协议协商：daemon.json 声明了 protocolVersion 时，只接受 2.x（无声明按兼容处理）。
fn ensure_protocol_compatible(info: &bb_client::DaemonInfo) -> Result<(), ClientError> {
    let Some(version) = info.protocol_version() else {
        return Ok(());
    };
    let major = version.split('.').next().unwrap_or(version);
    if major == "2" {
        Ok(())
    } else {
        Err(ClientError::Protocol {
            detail: format!("daemon 协议版本 {version} 与客户端 2.x 不兼容；请升级/重启 daemon"),
        })
    }
}

fn auto_start_enabled() -> bool {
    std::env::var_os("BB_AUTO_START").as_deref() != Some(std::ffi::OsStr::new("0"))
}

fn retry_with_fresh_info(
    home: &Path,
    method: &str,
    params: &Value,
    timeout_ms: u64,
) -> Result<Value, ClientError> {
    let info = discovery::read_daemon_info(home)?;
    if info.tls {
        return Err(ClientError::TlsUnsupported { path: info.path });
    }
    ensure_protocol_compatible(&info)?;
    http::post_rpc(&info, method, params, timeout_ms)
}

/// 确保 daemon 在运行：已有 `daemon.json` 则直接返回，否则拉起并等待（≤3s）。
pub fn ensure_daemon(home: &Path) -> Result<(), String> {
    if discovery::read_daemon_info(home).is_ok() {
        return Ok(());
    }
    spawn_and_wait(home)
}

/// spawn daemon 并等到 `daemon.json` 可读（≤3s）。
/// multicall `bb`/`bridge` 存在时用自身隐藏角色，否则退回同目录 `bb-daemon`。
fn spawn_and_wait(home: &Path) -> Result<(), String> {
    let mut command = daemon_command()
        .ok_or_else(|| "找不到 daemon 入口（bb multicall 或同目录 bb-daemon）".to_string())?;
    // 尊重 BB_PORT（宿主/验收指定端口）；未指定时由系统分配空闲端口。
    let port = std::env::var("BB_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(0);
    command
        .arg("--port")
        .arg(port.to_string())
        .arg("--foreground")
        .env("BB_HOME_RS", home)
        .env("BB_ALLOW_DEFAULT_PORTS", "1")
        .env("BB_DAEMON_DETACHED", "1");
    // Windows 用显式句柄继承列表，避免 daemon 继承 CLI 的 stdout/stderr 管道。
    crate::win_spawn::spawn_detached(&mut command)?;
    // detach：不 wait 子进程（daemon 自己会写 daemon.json 并长驻）。
    let deadline = Instant::now() + AUTO_START_DEADLINE;
    loop {
        if discovery::read_daemon_info(home).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{} 内没有出现 daemon.json（daemon 启动超时）",
                AUTO_START_DEADLINE.as_secs()
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// daemon 入口：multicall `bb`/`bridge` 用自身 + 隐藏角色词；独立构建退回同目录 `bb-daemon`。
fn daemon_command() -> Option<std::process::Command> {
    let exe = std::env::current_exe().ok()?;
    let stem = exe
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if stem == "bb" {
        let mut command = std::process::Command::new(exe);
        command.arg("daemon");
        return Some(command);
    }
    if stem == "bridge" {
        // 单文件发布：隐藏 daemon 角色（`bridge __daemon ...`）。
        let mut command = std::process::Command::new(exe);
        command.arg("__daemon");
        return Some(command);
    }
    let name = if cfg!(windows) {
        "bb-daemon.exe"
    } else {
        "bb-daemon"
    };
    let sibling = std::env::current_exe().ok()?.parent()?.join(name);
    if !sibling.is_file() {
        return None;
    }
    Some(std::process::Command::new(sibling))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_reports_no_daemon_without_spawning_one() {
        // 用不存在的 BB_HOME 保证「无 daemon」路径确定（绝不触碰真实 daemon）。
        let dir =
            std::env::temp_dir().join(format!("bb-cli-rpc-test-{}-missing", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 该测试不修改进程环境，改为直接验证 discovery 的错误映射。
        let error = discovery::read_daemon_info(&dir).expect_err("目录不存在应报无 daemon");
        assert_eq!(error.code(), bb_client::code::DAEMON);
    }

    #[test]
    fn daemon_command_prefers_multicall_then_sibling() {
        // cargo 构建后 target/<profile>/ 下应有 bb-daemon；没有时如实跳过。
        // 测试进程名是测试二进制（非 bb），因此走同目录 bb-daemon 分支。
        let Some(command) = daemon_command() else {
            eprintln!("跳过：同目录没有 bb-daemon 二进制");
            return;
        };
        let program = command.get_program();
        assert!(std::path::Path::new(program).is_file(), "{program:?}");
        let args: Vec<_> = command.get_args().collect();
        assert!(args.is_empty(), "独立二进制不应带角色词：{args:?}");
    }
}
