//! 升级交接：
//!
//! 流程（无锁/无 IPC 版的等价实现）：
//! 1. 旧 daemon 收到 `daemon.handover`：用**当前可执行文件**拉起替代进程
//!    （`--port <当前端口> --foreground` + `BB_HANDOVER_WAIT_MS`），然后优雅退出；
//! 2. 替代进程 bind 失败（`AddrInUse`）时按 `BB_HANDOVER_WAIT_MS` 轮询重试，
//!    旧进程退出、端口释放后接管同一端口，重写 `daemon.json`；
//! 3. 浏览器扩展自动重连（WS 断开 → 重连）；会话表为进程内状态，交接后需重建
//!    完成后需重新建立会话。
//!
//! 失败路径：替代进程启动失败时旧 daemon 继续服务（不退出），返回错误。

use serde_json::{json, Value};

use crate::state::DaemonState;

/// 交接等待上限（替代进程 bind 重试的总时长）。
pub const HANDOVER_WAIT_MS: u64 = 30_000;

/// 拉起替代进程；成功返回替代进程信息（调用方随后设置 shutdown 让旧进程退出）。
pub fn start(state: &DaemonState) -> Result<Value, String> {
    let exe =
        std::env::current_exe().map_err(|error| format!("定位自身可执行文件失败：{error}"))?;
    // multicall `bb`：替代进程入口是 `bb daemon ...`；独立构建：`bb-daemon ...`。
    let mut args: Vec<String> = Vec::new();
    if exe.file_stem().and_then(|value| value.to_str()) == Some("bb") {
        args.push("daemon".to_string());
    }
    let port = state.port();
    args.extend([
        "--port".to_string(),
        port.to_string(),
        "--foreground".to_string(),
    ]);
    let mut command = std::process::Command::new(&exe);
    command
        .args(&args)
        .env("BB_HOME_RS", state.home())
        .env("BB_HANDOVER_WAIT_MS", HANDOVER_WAIT_MS.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit());
    let child = command
        .spawn()
        .map_err(|error| format!("拉起替代 daemon 失败：{error}"))?;
    Ok(json!({
        "ok": true,
        "handover": {
            "replacementPid": child.id(),
            "port": port,
            "version": crate::DAEMON_VERSION,
            "waitMs": HANDOVER_WAIT_MS,
        }
    }))
}
