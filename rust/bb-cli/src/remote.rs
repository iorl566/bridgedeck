//! P1.5 远程入口（CLI 侧）：`--daemon-url https://host:port` 的目标解析与转发。
//!
//! 网络部分（TLS / TOFU 指纹 / 下载 / Ed25519 验签）由远程助手完成。单文件发布时助手是
//! 当前 `bridge.exe` 的隐藏角色 `__remote`；旧多文件布局仍可使用与 `bb-cli` 同目录的
//! `bb-remote(.exe)`。本模块只做参数解析、目标规范化与启动助手。
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

/// 用 `Args` 初始化远程目标（在 main 的分派前调用一次）。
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

/// 远程助手的启动方式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Helper {
    /// 可执行文件。
    pub program: PathBuf,
    /// 角色词（单文件 `bridge` 为 `__remote`；同目录 `bb-remote` 为空）。
    pub prefix: Vec<String>,
}

/// 根据当前可执行文件路径决定由谁充当远程助手（纯函数，便于测试）。
///
/// - `bridge(.exe)` / `bb(.exe)`（以及改名后的单文件 `bridge-*`）：自身 + `__remote`；
/// - 其他（旧布局的 `bb-cli(.exe)`）：同目录 `bb-remote(.exe)`；
/// - 都没有：`None`（调用方给出明确错误，不静默降级）。
pub fn helper_from_exe(exe: &Path) -> Option<Helper> {
    let stem = exe
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem == "bridge" || stem == "bb" {
        return Some(Helper {
            program: exe.to_path_buf(),
            prefix: vec!["__remote".to_string()],
        });
    }
    if let Some(dir) = exe.parent() {
        let name = if cfg!(windows) {
            "bb-remote.exe"
        } else {
            "bb-remote"
        };
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(Helper {
                program: sibling,
                prefix: Vec::new(),
            });
        }
    }
    // 改名后的单文件构建仍带有隐藏角色。
    if stem.starts_with("bridge") {
        return Some(Helper {
            program: exe.to_path_buf(),
            prefix: vec!["__remote".to_string()],
        });
    }
    None
}

fn helper() -> Option<Helper> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| helper_from_exe(&exe))
}

fn missing_helper_message() -> String {
    "找不到远程助手：单文件 bridge.exe 应内置 __remote；旧多文件布局需要与 bb-cli 同目录的 bb-remote.exe。请重新构建/安装 Rust CLI".to_string()
}

fn run_helper(
    helper: &Helper,
    args: &[String],
    env: &[(&str, &str)],
    remove_env: &[&str],
    inherit_stderr: bool,
) -> Result<Output, String> {
    let mut command = Command::new(&helper.program);
    command.args(&helper.prefix).args(args);
    for key in remove_env {
        command.env_remove(key);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if inherit_stderr {
            Stdio::inherit()
        } else {
            Stdio::piped()
        });
    command.output().map_err(|error| {
        format!(
            "无法启动远程助手 {}：{error}",
            helper.program.display()
        )
    })
}

/// 发起一次远程 RPC（由远程助手执行 TLS）；失败返回与 RPC 同形的错误信封。
pub fn call(target: &RemoteTarget, method: &str, params: &Value, timeout_ms: u64) -> Value {
    let Some(helper) = helper() else {
        return json!({
            "ok": false,
            "error": {"code": "E_REMOTE", "message": missing_helper_message()}
        });
    };
    let args = vec![
        method.to_string(),
        params.to_string(),
        timeout_ms.to_string(),
    ];
    let url = format!("https://{}:{}", target.host, target.port);
    let mut env: Vec<(&str, &str)> = vec![
        ("BB_DAEMON_URL", url.as_str()),
        ("BB_DAEMON_TOKEN", target.token.as_str()),
    ];
    if let Some(fingerprint) = target.fingerprint.as_deref() {
        env.push(("BB_DAEMON_FINGERPRINT", fingerprint));
    }
    let output = match run_helper(&helper, &args, &env, &["BB_DAEMON_FINGERPRINT"], true) {
        Ok(output) => output,
        Err(error) => {
            return json!({
                "ok": false,
                "error": {"code": "E_REMOTE", "message": error}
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
                "message": format!("远程助手没有返回 JSON（exit={:?}）", output.status.code()),
            }
        });
    }
    match serde_json::from_str::<Value>(last) {
        Ok(body) => body,
        Err(error) => json!({
            "ok": false,
            "error": {"code": "E_REMOTE", "message": format!("远程助手输出不是 JSON：{error}")}
        }),
    }
}

/// 通过远程助手下载 URL（发布清单、更新包等）；失败返回助手 stderr 或兜底消息。
pub fn helper_fetch(url: &str) -> Result<String, String> {
    let Some(helper) = helper() else {
        return Err(missing_helper_message());
    };
    let args = vec!["fetch".to_string(), url.to_string()];
    let output = run_helper(&helper, &args, &[], &[], false)?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("下载失败：{url}")
        } else {
            detail
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 通过远程助手校验发布清单的 Ed25519 签名。
///
/// 公钥与规范化清单写入 `<BB_HOME>/update-cache` 的临时文件，验签后删除；助手输出 `ok` /
/// `mismatch`。找不到助手或助手启动失败时返回 `Err`，由调用方如实报告（不当作验签通过）。
pub fn helper_verify_ed25519(
    key: &str,
    message: &str,
    signature_base64: &str,
) -> Result<bool, String> {
    let Some(helper) = helper() else {
        return Err(missing_helper_message());
    };
    let dir = bb_client::discovery::resolve_home()
        .join("update-cache");
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建缓存目录失败：{error}"))?;
    let stamp = format!(
        "{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis())
            .unwrap_or(0),
        std::process::id()
    );
    let key_path = dir.join(format!("release-key-{stamp}.pem"));
    let msg_path = dir.join(format!("release-canonical-{stamp}.json"));
    std::fs::write(&key_path, key).map_err(|error| format!("写公钥临时文件失败：{error}"))?;
    std::fs::write(&msg_path, message).map_err(|error| format!("写消息临时文件失败：{error}"))?;
    let args = vec![
        "ed25519-verify".to_string(),
        key_path.display().to_string(),
        msg_path.display().to_string(),
        signature_base64.to_string(),
    ];
    let output = run_helper(&helper, &args, &[], &[], false);
    let _ = std::fs::remove_file(&key_path);
    let _ = std::fs::remove_file(&msg_path);
    let output = output?;
    if !output.status.success() {
        return Err(format!(
            "远程助手验签失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "ok")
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

    #[test]
    fn single_exe_spawns_itself_with_hidden_role() {
        let helper = helper_from_exe(Path::new("C:/somewhere/bridge.exe")).expect("bridge helper");
        assert_eq!(helper.program, PathBuf::from("C:/somewhere/bridge.exe"));
        assert_eq!(helper.prefix, vec!["__remote".to_string()]);
        let helper = helper_from_exe(Path::new("C:/somewhere/bridge")).expect("bridge helper");
        assert!(helper.program.ends_with("bridge"));
        assert_eq!(helper.prefix, vec!["__remote".to_string()]);
    }

    #[test]
    fn old_layout_uses_sibling_remote_binary() {
        let dir = std::env::temp_dir().join(format!(
            "bb-cli-remote-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let name = if cfg!(windows) {
            "bb-remote.exe"
        } else {
            "bb-remote"
        };
        std::fs::write(dir.join(name), b"stub").expect("sibling");
        let exe = dir.join(if cfg!(windows) { "bb-cli.exe" } else { "bb-cli" });
        let helper = helper_from_exe(&exe).expect("sibling helper");
        assert_eq!(helper.program, dir.join(name));
        assert!(helper.prefix.is_empty());
        // 没有同目录助手、也不是 bridge：如实返回 None。
        let elsewhere = dir.join("other");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        assert!(helper_from_exe(&elsewhere.join("bb-cli.exe")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
