//! P1.5 远程入口（CLI 侧）：`--daemon-url https://host:port` 的目标解析与转发。
//!
//! TLS 实际由独立助手 `bb-remote` 完成（SChannel），保证 `bb-cli` 的冷启动目标
//! 不受 TLS 依赖影响；本模块只做参数解析、指纹规范化与 spawn 转发。

use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};

/// 远程目标（解析后的 `--daemon-url` + 令牌 + 可选指纹）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteTarget {
    pub host: String,
    pub port: u16,
    pub token: String,
    pub fingerprint: Option<String>,
}

static TARGET: std::sync::OnceLock<Option<RemoteTarget>> = std::sync::OnceLock::new();

/// 由 `Args` 初始化远程目标（在 main 的分发前调用一次）。
pub fn configure(args: &Args) -> Result<(), ArgError> {
    let raw_url = args
        .flags
        .text("daemon-url")
        .map(str::to_string)
        .or_else(|| std::env::var("BB_DAEMON_URL").ok())
        .filter(|value| !value.trim().is_empty());
    let Some(url) = raw_url else {
        let _ = TARGET.set(None);
        return Ok(());
    };
    let (host, port) = parse_url(&url)?;
    let token = args
        .flags
        .text("daemon-token")
        .map(str::to_string)
        .or_else(|| std::env::var("BB_DAEMON_TOKEN").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ArgError::new("远程 daemon 需要配对令牌：--daemon-token 或 BB_DAEMON_TOKEN")
        })?;
    let fingerprint = std::env::var("BB_DAEMON_FINGERPRINT")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| normalize_fingerprint(&value))
        .transpose()?;
    let target = RemoteTarget {
        host,
        port,
        token,
        fingerprint,
    };
    let _ = TARGET.set(Some(target));
    Ok(())
}

/// 当前进程是否配置了远程目标。
pub fn target() -> Option<&'static RemoteTarget> {
    TARGET.get().and_then(|value| value.as_ref())
}

/// 解析 `https://host:port`（只接受 https；端口缺省 443）。
pub fn parse_url(url: &str) -> Result<(String, u16), ArgError> {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(ArgError::new(
            "远程 daemon 只支持 https://（明文 http 请用本机 daemon.json 入口）",
        ));
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(ArgError::new("--daemon-url 缺少主机名"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() => {
            let port: u16 = port
                .parse()
                .map_err(|_| ArgError::new("--daemon-url 的端口需要 1..65535 的整数"))?;
            (host.to_string(), port)
        }
        Some(_) => return Err(ArgError::new("--daemon-url 主机/端口格式不合法")),
        None => (authority.to_string(), 443),
    };
    Ok((host, port))
}

/// 规范化指纹输入（`sha256:` 前缀 / 冒号分组 / 大小写）→ 64 位小写 hex。
pub fn normalize_fingerprint(raw: &str) -> Result<String, ArgError> {
    let mut value = raw.trim().to_lowercase();
    if let Some(rest) = value.strip_prefix("sha256:") {
        value = rest.to_string();
    }
    value.retain(|character| character != ':' && character != ' ');
    if value.len() != 64 || !value.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err(ArgError::new(
            "BB_DAEMON_FINGERPRINT 需要 64 位 SHA-256 hex",
        ));
    }
    Ok(value)
}

/// 远程助手可执行文件（与 `bb-cli` 同目录：`bb-remote(.exe)`）。
fn helper_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) {
        "bb-remote.exe"
    } else {
        "bb-remote"
    };
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

/// 发起一次远程 RPC（由 `bb-remote` 执行 TLS）；失败返回与 RPC 同形的错误信封。
pub fn call(target: &RemoteTarget, method: &str, params: &Value, timeout_ms: u64) -> Value {
    let Some(helper) = helper_path() else {
        return json!({
            "ok": false,
            "error": {
                "code": "E_REMOTE",
                "message": "找不到 bb-remote 助手（应与 bb-cli 同目录）；请重新构建/安装 Rust CLI",
            }
        });
    };
    let mut command = Command::new(&helper);
    command
        .arg(method)
        .arg(params.to_string())
        .arg(timeout_ms.to_string())
        .env(
            "BB_DAEMON_URL",
            format!("https://{}:{}", target.host, target.port),
        )
        .env("BB_DAEMON_TOKEN", &target.token)
        .env_remove("BB_DAEMON_FINGERPRINT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(fingerprint) = target.fingerprint.as_deref() {
        command.env("BB_DAEMON_FINGERPRINT", fingerprint);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => {
            return json!({
                "ok": false,
                "error": {"code": "E_REMOTE", "message": format!("无法启动 bb-remote：{error}")}
            });
        }
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let last = text
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or("")
        .trim();
    if last.is_empty() {
        return json!({
            "ok": false,
            "error": {
                "code": "E_REMOTE",
                "message": format!("bb-remote 没有返回 JSON（exit={:?}）", output.status.code()),
            }
        });
    }
    match serde_json::from_str::<Value>(last) {
        Ok(body) => body,
        Err(error) => json!({
            "ok": false,
            "error": {"code": "E_REMOTE", "message": format!("bb-remote 输出不是 JSON：{error}")}
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_urls() {
        assert_eq!(
            parse_url("https://127.0.0.1:61234").expect("url"),
            ("127.0.0.1".to_string(), 61234)
        );
        assert_eq!(
            parse_url("https://example.test").expect("url"),
            ("example.test".to_string(), 443)
        );
        assert!(
            parse_url("http://127.0.0.1:1").is_err(),
            "明文 http 必须拒绝"
        );
        assert!(parse_url("https://host:notaport").is_err());
        assert!(parse_url("https://").is_err());
    }

    #[test]
    fn normalizes_fingerprints() {
        let hex = "a".repeat(64);
        assert_eq!(normalize_fingerprint(&hex).expect("hex"), hex);
        assert_eq!(
            normalize_fingerprint(&format!("sha256:{}", hex.to_uppercase())).expect("prefixed"),
            hex
        );
        let grouped = hex
            .as_bytes()
            .chunks(2)
            .map(|chunk| std::str::from_utf8(chunk).expect("utf8"))
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(normalize_fingerprint(&grouped).expect("grouped"), hex);
        assert!(normalize_fingerprint("abc").is_err());
    }
}
