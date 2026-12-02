//! TLS 远程入口（P1）：远程 CLI 经 TLS 访问本机 daemon（配对令牌鉴权 + 限流）。
//!
//! 要点：
//! - **TLS**（证书/密钥在 `crates/bb-daemon/src/tls.rs`）；
//! - **授权**：远程 `/rpc` 必须携带配对令牌（`x-bridge-token`），本机 daemon.json 的
//!    管理 token **不能**用于远程（避免把本机管理凭据暴露到网络）；
//! - **限流**：并发连接上限 + 失败认证速率限制（429 + Retry-After）。
//!
//! 开关（默认关闭，显式环境变量）：
//! - `BB_REMOTE_PORT`：启用端口；
//! - `BB_REMOTE_BIND`：默认 `127.0.0.1`（仅本机；局域网需显式 `0.0.0.0`）；
//! - `BB_REMOTE_MAX_CONNECTIONS`：默认 8；
//! - `BB_REMOTE_MAX_FAILURES`：默认 10（每分钟每个来源 IP）。
//!
//! 远程入口只暴露 `GET /health`（最小信息，不需令牌）与 `POST /rpc`（需配对令牌）。

use std::collections::HashMap;
use std::io::Write;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::crypto;
use crate::http;
use crate::rpc;
use crate::state::DaemonState;
use crate::tls;

/// 远程入口配置（来自环境变量）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteOptions {
    pub bind: String,
    pub port: u16,
    pub max_connections: usize,
    pub max_failures: usize,
}

/// 解析环境变量；未设置 `BB_REMOTE_PORT` 时返回 `None`（默认不开启）。
pub fn options_from_env() -> Result<Option<RemoteOptions>, String> {
    let Some(raw_port) = std::env::var_os("BB_REMOTE_PORT") else {
        return Ok(None);
    };
    let port: u16 = raw_port
        .to_string_lossy()
        .trim()
        .parse()
        .map_err(|_| "BB_REMOTE_PORT 需要 1..65535 的整数".to_string())?;
    if port == 0 {
        return Err("BB_REMOTE_PORT 不能为 0".to_string());
    }
    let bind = std::env::var("BB_REMOTE_BIND")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let max_connections = env_usize("BB_REMOTE_MAX_CONNECTIONS", 8);
    let max_failures = env_usize("BB_REMOTE_MAX_FAILURES", 10);
    Ok(Some(RemoteOptions {
        bind,
        port,
        max_connections,
        max_failures,
    }))
}

fn env_usize(name: &str, fallback: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(fallback)
}

/// 远程入口启动结果（供日志/remote.json 使用）。
#[derive(Clone, Debug)]
pub struct RemoteInfo {
    pub bind: String,
    pub port: u16,
    pub fingerprint: String,
}

/// 限流器：并发连接上限 + 每来源 IP 的失败认证窗口。
pub struct RemoteLimiter {
    max_connections: usize,
    active: AtomicUsize,
    max_failures: usize,
    window: Duration,
    failures: Mutex<HashMap<IpAddr, (usize, Instant)>>,
}

impl RemoteLimiter {
    pub fn new(max_connections: usize, max_failures: usize) -> Self {
        Self {
            max_connections,
            active: AtomicUsize::new(0),
            max_failures,
            window: Duration::from_secs(60),
            failures: Mutex::new(HashMap::new()),
        }
    }

    /// 占用一个并发槽；超限返回 `None`。
    pub fn try_acquire(self: &Arc<Self>) -> Option<ActiveGuard> {
        let current = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        if current > self.max_connections {
            self.active.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(ActiveGuard {
            limiter: Arc::clone(self),
        })
    }

    /// 记录一次失败认证；返回需要等待的时长（`Some` 表示已触发限流）。
    pub fn record_failure(&self, ip: IpAddr) -> Option<Duration> {
        let mut guard = self
            .failures
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let now = Instant::now();
        let entry = guard.entry(ip).or_insert((0, now));
        if now.duration_since(entry.1) > self.window {
            *entry = (1, now);
            return None;
        }
        entry.0 += 1;
        if entry.0 >= self.max_failures {
            Some(self.window)
        } else {
            None
        }
    }

    /// 当前该 IP 是否处于限流窗口内（窗口内一律 429，不让新请求继续烧认证）。
    pub fn blocked(&self, ip: IpAddr) -> Option<Duration> {
        let guard = self
            .failures
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match guard.get(&ip) {
            Some((count, since)) if *count >= self.max_failures => {
                let elapsed = since.elapsed();
                if elapsed < self.window {
                    Some(self.window - elapsed)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 认证成功后清空该 IP 的失败计数。
    pub fn clear(&self, ip: IpAddr) {
        let mut guard = self
            .failures
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.remove(&ip);
    }
}

/// 并发槽守卫（Drop 时归还）。
pub struct ActiveGuard {
    limiter: Arc<RemoteLimiter>,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.limiter.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 远程 `/rpc` 授权：只接受配对令牌（不认本机 daemon.json 管理 token）。
pub fn remote_authorized(state: &DaemonState, token: Option<&str>) -> bool {
    let Some(token) = token.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let key_id = &crypto::sha256_hex(token.as_bytes())[..32];
    match state.pairing().find_secret_by_key_id(key_id) {
        Some((stored, _scope, _local)) => {
            // 定长比较，避免时序侧信道。
            if stored.len() != token.len() {
                return false;
            }
            let mut diff = 0_u8;
            for (left, right) in stored.bytes().zip(token.bytes()) {
                diff |= left ^ right;
            }
            diff == 0
        }
        None => false,
    }
}

fn error_payload(code: &str, message: &str) -> serde_json::Value {
    json!({"ok": false, "error": {"code": code, "message": message}})
}

/// 远程入口信息落盘（`<home>/remote/remote.json`），供 CLI/诊断读取；
/// 不写进 daemon.json/status，避免冻结契约漂移。
fn write_remote_info(home: &std::path::Path, info: &RemoteInfo) -> std::io::Result<()> {
    let dir = tls::remote_dir(home);
    std::fs::create_dir_all(&dir)?;
    let payload = json!({
        "enabled": true,
        "bind": info.bind,
        "port": info.port,
        "fingerprint": info.fingerprint,
        "tls": "native-tls/schannel",
        "auth": "pairing-token",
    });
    std::fs::write(dir.join("remote.json"), format!("{}\n", payload))
}

/// 启动远程 TLS 入口。调用方负责在 daemon 退出时把 `stop` 置真。
pub fn start(
    state: Arc<DaemonState>,
    stop: Arc<AtomicBool>,
    options: RemoteOptions,
) -> Result<RemoteInfo, String> {
    let identity = tls::ensure_identity(state.home()).map_err(|error| error.to_string())?;
    let acceptor = tls::TlsAcceptor::new(&identity).map_err(|error| error.to_string())?;
    let bind = options.bind.clone();
    let listener = TcpListener::bind((bind.as_str(), options.port))
        .map_err(|error| format!("远程入口无法监听 {bind}:{}：{error}", options.port))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("远程入口地址读取失败：{error}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("远程入口设为非阻塞失败：{error}"))?;
    let info = RemoteInfo {
        bind,
        port,
        fingerprint: identity.fingerprint.clone(),
    };
    write_remote_info(state.home(), &info)
        .map_err(|error| format!("写 remote.json 失败：{error}"))?;
    let limiter = Arc::new(RemoteLimiter::new(
        options.max_connections,
        options.max_failures,
    ));
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    let state = Arc::clone(&state);
                    let acceptor = acceptor.clone();
                    let limiter = Arc::clone(&limiter);
                    std::thread::spawn(move || {
                        handle_remote_connection(&state, &acceptor, &limiter, stream, peer);
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => {
                    let _ = std::io::stderr()
                        .write_all(format!("remote accept error: {error}\n").as_bytes());
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });
    Ok(info)
}

fn handle_remote_connection(
    state: &DaemonState,
    acceptor: &tls::TlsAcceptor,
    limiter: &Arc<RemoteLimiter>,
    stream: TcpStream,
    peer: SocketAddr,
) {
    let Some(_guard) = limiter.try_acquire() else {
        // 并发超限：直接关闭（TLS 客户端会看到连接被重置）。
        let _ = stream.shutdown(std::net::Shutdown::Both);
        return;
    };
    // Windows: 非阻塞 listener 的 accept 结果会继承非阻塞；这里显式改回阻塞。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(http::IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(http::IO_TIMEOUT));
    let mut tls_stream = match acceptor.accept(stream) {
        Ok(stream) => stream,
        Err(error) => {
            let _ = std::io::stderr()
                .write_all(format!("remote TLS handshake failed ({peer}): {error}\n").as_bytes());
            return;
        }
    };
    let request = match http::read_request_from(&mut tls_stream) {
        Ok(request) => request,
        Err(error) => {
            let _ = std::io::stderr()
                .write_all(format!("remote bad request ({peer}): {error}\n").as_bytes());
            let payload = error_payload("E_BAD_REQUEST", &error.to_string());
            let _ = http::write_json_response_to(&mut tls_stream, 400, &payload);
            finish(&mut tls_stream);
            return;
        }
    };
    let ip = peer.ip();
    let (status, payload) = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/health") => (
            200,
            json!({
                "ok": true,
                "service": "browser-bridge",
                "protocol": crate::PROTOCOL_VERSION,
                "remote": true,
            }),
        ),
        ("POST", "/rpc") => {
            if let Some(_retry) = limiter.blocked(ip) {
                (
                    429,
                    error_payload(
                        "E_RATE_LIMITED",
                        "远程认证失败次数过多，请稍后重试（先在本机完成配对）",
                    ),
                )
            } else if !remote_authorized(state, request.header("x-bridge-token")) {
                match limiter.record_failure(ip) {
                    Some(_retry) => (
                        429,
                        error_payload(
                            "E_RATE_LIMITED",
                            "远程认证失败次数过多，请稍后重试（先在本机完成配对）",
                        ),
                    ),
                    None => (401, error_payload("E_AUTH", "无效的远程配对令牌")),
                }
            } else {
                limiter.clear(ip);
                let response = rpc::handle_rpc_body(state, &request.body);
                (response.status, response.payload)
            }
        }
        _ => (
            404,
            error_payload("E_NOT_FOUND", "远程入口只支持 GET /health 与 POST /rpc"),
        ),
    };
    let _ = http::write_json_response_to(&mut tls_stream, status, &payload);
    finish(&mut tls_stream);
}

/// 尽力发 TLS close_notify，避免对端 read_to_end 报 unexpected EOF。
fn finish(stream: &mut crate::tls::ServerStream) {
    let _ = stream.flush();
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_caps_connections_and_failures() {
        let limiter = Arc::new(RemoteLimiter::new(2, 3));
        let first = limiter.try_acquire().expect("第 1 个槽");
        let _second = limiter.try_acquire().expect("第 2 个槽");
        assert!(limiter.try_acquire().is_none(), "超过并发上限应拒绝");
        drop(first);
        assert!(limiter.try_acquire().is_some(), "释放后应可再次获取");

        let ip: IpAddr = "127.0.0.1".parse().expect("ip");
        assert!(limiter.record_failure(ip).is_none());
        assert!(limiter.record_failure(ip).is_none());
        assert!(limiter.record_failure(ip).is_some(), "达到阈值应限流");
        limiter.clear(ip);
        assert!(limiter.record_failure(ip).is_none(), "清空后重新计数");
    }
}
