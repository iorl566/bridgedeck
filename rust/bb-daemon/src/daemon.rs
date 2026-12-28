//! daemon 进程生命周期：监听、接客、优雅退出、`daemon.json` 清理（P3.2）。
//!
//! 顺序与 Node `startForeground()` 的可判定部分一致：
//! 1. 建状态目录 -> 2. 监听 127.0.0.1 -> 3. 清理上次崩溃残留的 `daemon.json` ->
//! 4. 原子写本进程 `daemon.json` -> 5. 接客 -> 6. 退出时只清理属于自己的状态文件。
//!
//! 本切片未做（差距清单）：单实例探测（Node `findRunningDaemon()` 会复用已有 daemon）、
//! TLS、扩展 WebSocket、SIGINT 处理器（Windows 控制台中断可能留下 `daemon.json`，
//! 由下次启动的残留清理覆盖）。

use std::io::Write as _;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

use serde_json::json;

use crate::cli::is_forbidden_home;
use crate::http;
use crate::rpc;
use crate::state::DaemonState;

/// 启动参数（home 已由 CLI 解析）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOptions {
    pub port: u16,
    pub foreground: bool,
    pub home: PathBuf,
}

/// daemon 启动/运行错误。
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("拒绝使用真实用户状态目录 {0}（红线：绝不写 %USERPROFILE%\\.browser-bridge）")]
    ForbiddenHome(String),
    #[error(
        "端口 {0} 落在 Node daemon 默认端口段 52900..=52909（红线：Rust 影子 daemon 绝不监听该段）"
    )]
    ForbiddenPort(u16),
    #[error("无法创建状态目录 {path}：{detail}")]
    Home { path: String, detail: String },
    #[error("无法监听 127.0.0.1:{port}：{detail}")]
    Bind { port: u16, detail: String },
    #[error("无法写入 daemon.json（{path}）：{detail}")]
    DaemonJson { path: String, detail: String },
}

/// Production single-exe auto-start allows the extension discovery range (52900..=52909).
/// Direct/dev daemon runs keep the red line and refuse that range unless explicitly enabled.
fn default_ports_allowed() -> bool {
    matches!(
        std::env::var("BB_ALLOW_DEFAULT_PORTS")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1" | "true")
    )
}

fn guard_home(home: &std::path::Path) -> Result<(), DaemonError> {
    let profile = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    if is_forbidden_home(home, profile.as_deref()) {
        return Err(DaemonError::ForbiddenHome(home.display().to_string()));
    }
    Ok(())
}

fn error_payload(code: &str, message: &str) -> serde_json::Value {
    json!({"ok": false, "error": {"code": code, "message": message}})
}

/// 绑定监听端口；若设置了 `BB_HANDOVER_WAIT_MS` 且端口被占用（升级交接中），
/// 在等待预算内轮询重试（旧 daemon 退出后接管同一端口）。
fn bind_with_handover_wait(port: u16) -> Result<TcpListener, DaemonError> {
    let wait_ms = std::env::var("BB_HANDOVER_WAIT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    loop {
        match TcpListener::bind((crate::BIND_ADDRESS, port)) {
            Ok(listener) => return Ok(listener),
            Err(err) => {
                let retryable = err.kind() == std::io::ErrorKind::AddrInUse;
                if wait_ms > 0 && retryable && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                return Err(DaemonError::Bind {
                    port,
                    detail: err.to_string(),
                });
            }
        }
    }
}

/// 处理一条连接；返回 true 表示收到 `daemon.stop`，应优雅退出。
fn handle_connection(state: &DaemonState, stream: &mut TcpStream) -> bool {
    let request = match http::read_request(stream) {
        Ok(request) => request,
        Err(err) => {
            let payload = error_payload("E_BAD_REQUEST", &err.to_string());
            let _ = http::write_json_response(stream, 400, &payload);
            return false;
        }
    };
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/health") => {
            let _ = http::write_json_response(stream, 200, &state.health_payload());
            false
        }
        ("GET", "/ws") => {
            // 扩展 WebSocket 端点：先做 RFC 6455 握手，再进入帧循环。
            let key = request.header("sec-websocket-key").unwrap_or("").trim();
            let upgrade = request.header("upgrade").unwrap_or("");
            if key.is_empty() || !upgrade.eq_ignore_ascii_case("websocket") {
                let payload = error_payload("E_BAD_REQUEST", "缺少 WebSocket 升级头");
                let _ = http::write_json_response(stream, 400, &payload);
                return false;
            }
            let accept = crate::ws_crypto::accept_key(key);
            if http::write_ws_upgrade(stream, &accept).is_err() {
                return false;
            }
            crate::extension::run(state, stream);
            false
        }
        ("POST", "/rpc") => {
            // P5：本机读限流（默认 1200/min/IP；BB_RPC_RATE_LIMIT_PER_MIN=0 关闭）。
            let peer = stream
                .peer_addr()
                .map(|address| address.ip().to_string())
                .unwrap_or_else(|_| "unknown".to_string());
            if let Err(retry_after) = state.rate_limiter().check(&peer) {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": {
                        "code": "E_RATE_LIMITED",
                        "message": "本机 RPC 请求超过限流阈值，请稍后重试",
                        "data": {"retryAfterSeconds": retry_after},
                    }
                });
                let _ = http::write_json_response(stream, 429, &payload);
                return false;
            }
            let response = rpc::handle_rpc(state, request.header("x-bridge-token"), &request.body);
            // 有预序列化体就直出（status 的大静态块），否则按结构化载荷序列化。
            match &response.raw_body {
                Some(raw) => {
                    let _ = http::write_raw_json_response(stream, response.status, raw);
                }
                None => {
                    let _ = http::write_json_response(stream, response.status, &response.payload);
                }
            }
            response.shutdown
        }
        (method, path) => {
            let payload = error_payload("E_NOT_FOUND", &format!("no route: {method} {path}"));
            let _ = http::write_json_response(stream, 404, &payload);
            false
        }
    }
}

/// 前台运行 daemon，直到收到 `daemon.stop` 或监听被关闭。
pub fn serve(options: RunOptions) -> Result<(), DaemonError> {
    guard_home(&options.home)?;
    let allow_default_ports = default_ports_allowed();
    // 红线：直接/开发运行绝不监听 Node 默认端口段；单文件自动拉起由 CLI 显式放行。
    if !allow_default_ports && crate::is_forbidden_node_port(options.port) {
        return Err(DaemonError::ForbiddenPort(options.port));
    }
    std::fs::create_dir_all(&options.home).map_err(|err| DaemonError::Home {
        path: options.home.display().to_string(),
        detail: err.to_string(),
    })?;
    // P0.1：单实例锁。自动拉起竞态下后到的 daemon
    // 安静退出，绝不覆盖赢家的 daemon.json；升级 handover 时在预算内等旧进程释放锁。
    let handover_wait_ms = std::env::var("BB_HANDOVER_WAIT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let _instance_lock = match crate::lockfile::acquire_wait(&options.home, handover_wait_ms) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            let _ = std::io::stderr()
                .write_all(b"bb-daemon: another daemon already holds the instance lock; exiting\n");
            return Ok(());
        }
        Err(err) => {
            let _ = std::io::stderr()
                .write_all(format!("bb-daemon: cannot acquire instance lock: {err}\n").as_bytes());
            return Err(DaemonError::Home {
                path: options.home.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    let listener = if options.port == 0 && allow_default_ports {
        // The browser extension discovers the daemon on 52900..=52909, so production
        // auto-start picks the first free port in that range instead of an ephemeral port.
        let mut found = None;
        let mut last_error = None;
        for candidate in 52_900..=52_909 {
            match bind_with_handover_wait(candidate) {
                Ok(listener) => {
                    found = Some(listener);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        match found {
            Some(listener) => listener,
            None => {
                return Err(last_error.unwrap_or(DaemonError::Bind {
                    port: 52_900,
                    detail: "52900..=52909 内没有可用端口".to_string(),
                }));
            }
        }
    } else {
        bind_with_handover_wait(options.port)?
    };
    let port = listener
        .local_addr()
        .map_err(|err| DaemonError::Bind {
            port: options.port,
            detail: err.to_string(),
        })?
        .port();
    // 双保险：直接/开发运行即使 bind 后端口发生任何变化，也绝不继续监听 Node 默认端口段。
    if !allow_default_ports && crate::is_forbidden_node_port(port) {
        return Err(DaemonError::ForbiddenPort(port));
    }

    // 审计（P3.2）：目录/文件问题绝不能让 daemon 起不来，但必须在 stderr 显式报错，
    // 而不是静默地"以为在审计、其实没写"。
    let state = match bb_audit::AuditLog::open(&options.home) {
        Ok(audit) => DaemonState::new(port, options.home.clone()).with_audit(audit),
        Err(err) => {
            let _ = std::io::stderr()
                .write_all(format!("bb-daemon audit disabled: {err}\n").as_bytes());
            DaemonState::new(port, options.home.clone())
        }
    };
    // P3：启动时对账未终结意图。
    {
        let snapshot = state.intent_wal().reconcile();
        let pending = snapshot
            .pointer("/counts/pending")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let _ = std::io::stderr().write_all(
            format!(
                "bb-daemon 账本对账快照已写入 {}（pending {pending}）\n",
                state.home().join("ledger-snapshot.json").display()
            )
            .as_bytes(),
        );
    }

    // 上次崩溃可能留下 daemon.json：先清残留（Node startForeground() 同语义）。
    let stale = state.daemon_json_path();
    if stale.exists() {
        let _ = std::fs::remove_file(&stale);
    }
    state
        .write_daemon_json()
        .map_err(|err| DaemonError::DaemonJson {
            path: state.daemon_json_path().display().to_string(),
            detail: err.to_string(),
        })?;

    let _ = std::io::stderr().write_all(
        format!(
            "bb-daemon listening on http://{}:{port}/ (pid {}, version {})\n",
            crate::BIND_ADDRESS,
            state.pid(),
            crate::DAEMON_VERSION
        )
        .as_bytes(),
    );
    let _ = std::io::stderr().write_all(
        format!(
            "bb-daemon state dir: {} (source: BB_HOME_RS; foreground={})\n",
            state.home().display(),
            options.foreground
        )
        .as_bytes(),
    );

    // 每条连接一个线程：`/ws` 是长连接，绝不能阻塞 HTTP 的 accept 循环
    // （否则扩展一连接，所有 `/rpc` 都会卡住——2026-12-01 的 e2e 实测踩到过）。
    let state = std::sync::Arc::new(state);
    // 启动对账后压缩 WAL（只保留 pending），避免长期运行无界增长。
    let _ = state.intent_wal().compact();
    // P0.2：后台升级检查（首次检查在 interval 之后；默认 30 分钟）。
    crate::update_check::spawn(std::sync::Arc::clone(&state));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    // P1：TLS 远程入口（默认关闭；BB_REMOTE_PORT 显式开启）。
    match crate::remote::options_from_env() {
        Ok(Some(options)) => {
            let bind = options.bind.clone();
            let port = options.port;
            match crate::remote::start(
                std::sync::Arc::clone(&state),
                std::sync::Arc::clone(&stop),
                options,
            ) {
                Ok(info) => {
                    let _ = std::io::stderr().write_all(
                        format!(
                            "bb-daemon remote TLS listening on wss://{}:{} (fingerprint sha256:{})\n",
                            info.bind, info.port, info.fingerprint
                        )
                        .as_bytes(),
                    );
                }
                Err(error) => {
                    let _ = std::io::stderr()
                        .write_all(format!("bb-daemon remote TLS disabled: {error}\n").as_bytes());
                }
            }
            let _ = (bind, port);
        }
        Ok(None) => {}
        Err(error) => {
            let _ = std::io::stderr()
                .write_all(format!("bb-daemon remote TLS disabled: {error}\n").as_bytes());
        }
    }

    let mut stopped = false;
    for connection in listener.incoming() {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            stopped = true;
            break;
        }
        match connection {
            Ok(mut stream) => {
                let state = std::sync::Arc::clone(&state);
                let stop = std::sync::Arc::clone(&stop);
                std::thread::spawn(move || {
                    let _ = stream.set_nodelay(true);
                    if handle_connection(&state, &mut stream) {
                        stop.store(true, std::sync::atomic::Ordering::SeqCst);
                        // 唤醒仍阻塞在 accept() 的主循环：连一下自己即可返回。
                        let _ = std::net::TcpStream::connect((crate::BIND_ADDRESS, port));
                    }
                });
            }
            Err(err) => {
                let _ = std::io::stderr()
                    .write_all(format!("bb-daemon accept error: {err}\n").as_bytes());
            }
        }
    }

    stop.store(true, std::sync::atomic::Ordering::SeqCst);

    state.remove_daemon_json_owned();
    let _ = std::io::stderr().write_all(
        format!(
            "bb-daemon stopped (pid {}, reason: {}) daemon.json removed\n",
            state.pid(),
            if stopped {
                "daemon.stop"
            } else {
                "listener-closed"
            }
        )
        .as_bytes(),
    );
    Ok(())
}
