//! daemon 发现：解析状态目录（`BB_HOME`）与状态文件 `daemon.json`。
//!
//! 语义对齐 Node 侧：`resolveHomeDir()`（BB_HOME 优先，否则 `%USERPROFILE%/.browser-bridge`）
//! 与 daemon 的 `writeDaemonJson()` 字段（pid/port/token/version/startedAt/tls）。
//!
//! 安全约束：token 只在内存里用于 HTTP 头；本模块的类型在 Debug 里对 token 打码，
//! 对外只暴露 `token_present()` / `token_length()`，任何错误文本都不含 token。

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::error::ClientError;

/// 状态文件名（与 Node daemon `writeDaemonJson` 一致）。
pub const DAEMON_JSON_NAME: &str = "daemon.json";

/// daemon 状态目录：`BB_HOME`（去空白后非空）优先，否则 `%USERPROFILE%/.browser-bridge`。
pub fn resolve_home() -> PathBuf {
    if let Some(raw) = std::env::var_os("BB_HOME") {
        let text = raw.to_string_lossy();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            return if path.is_absolute() {
                path
            } else {
                // 与 Node `path.resolve()` 一致：相对路径按当前工作目录展开。
                std::env::current_dir()
                    .map(|dir| dir.join(&path))
                    .unwrap_or(path)
            };
        }
    }
    // Single-exe default state dir: keep it separate from the legacy Node daemon's
    // `~/.browser-bridge` (the Rust daemon deliberately refuses that directory).
    default_home(
        std::env::var_os("LOCALAPPDATA").as_deref(),
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .as_deref(),
    )
}

/// Pure default-home resolution (testable without mutating process env).
fn default_home(local: Option<&std::ffi::OsStr>, profile: Option<&std::ffi::OsStr>) -> PathBuf {
    if let Some(local) = local {
        let path = PathBuf::from(local);
        if !path.as_os_str().is_empty() {
            return path.join("BridgeDeck").join("state");
        }
    }
    let base = profile.map(PathBuf::from).unwrap_or_default();
    base.join(".bridgedeck")
}

/// `daemon.json` 的完整路径。
pub fn daemon_json_path(home: &Path) -> PathBuf {
    home.join(DAEMON_JSON_NAME)
}

/// daemon.json 的内容（token 私有，Debug 打码）。
#[derive(Clone)]
pub struct DaemonInfo {
    /// 状态文件路径（错误消息/鉴权提示会用到）。
    pub path: PathBuf,
    /// 监听端口。
    pub port: u16,
    /// daemon 进程 pid。
    pub pid: u32,
    /// daemon 版本。
    pub version: String,
    /// 启动时间（epoch 毫秒）。
    pub started_at: i64,
    /// 是否启用 TLS（true 时客户端明确拒绝，不降级明文）。
    pub tls: bool,
    /// daemon 声明的协议版本（旧 daemon.json 无此字段 → None，按兼容处理）。
    pub protocol_version: Option<String>,
    /// daemon 声明的能力位（旧 daemon.json 无 → 空）。
    pub features: Vec<String>,
    token: String,
}

impl DaemonInfo {
    /// RPC 鉴权 token（只用于 HTTP 头）。
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 是否有非空 token。
    pub fn token_present(&self) -> bool {
        !self.token.is_empty()
    }

    /// 协议版本（无声明时 None）。
    pub fn protocol_version(&self) -> Option<&str> {
        self.protocol_version.as_deref()
    }

    /// 是否声明了某个能力位。
    pub fn supports_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|item| item == feature)
    }

    /// token 长度（只暴露长度，不暴露内容）。
    pub fn token_length(&self) -> usize {
        self.token.len()
    }
}

impl fmt::Debug for DaemonInfo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DaemonInfo")
            .field("path", &self.path)
            .field("port", &self.port)
            .field("pid", &self.pid)
            .field("version", &self.version)
            .field("started_at", &self.started_at)
            .field("tls", &self.tls)
            .field("protocol_version", &self.protocol_version)
            .field("features", &self.features)
            .field("token_present", &self.token_present())
            .field("token_length", &self.token_length())
            .finish()
    }
}

/// 读状态目录下的 daemon.json 并解析。
pub fn read_daemon_info(home: &Path) -> Result<DaemonInfo, ClientError> {
    let path = daemon_json_path(home);
    let bytes = std::fs::read(&path).map_err(|err| ClientError::NoDaemon {
        path: path.clone(),
        detail: match err.kind() {
            std::io::ErrorKind::NotFound => "文件不存在".to_string(),
            _ => err.to_string(),
        },
    })?;
    let text = String::from_utf8_lossy(&bytes);
    parse_daemon_json(&path, &text)
}

/// 解析 daemon.json 文本（独立出来便于单测，不触碰文件系统）。
///
/// 规则：坏 JSON → `E_CONFIG_INVALID`（带路径）；关键字段（port/token/pid/version/
/// startedAt/tls）缺失或类型不对 → `E_CONFIG_INVALID`（带路径 + 字段名）。
pub fn parse_daemon_json(path: &Path, text: &str) -> Result<DaemonInfo, ClientError> {
    let root: Value = serde_json::from_str(text).map_err(|err| ClientError::BadJson {
        path: path.to_path_buf(),
        detail: err.to_string(),
    })?;
    let object = root
        .as_object()
        .ok_or_else(|| config_invalid(path, "<root>", "需要 JSON 对象".to_string()))?;
    let token = require_string(object, path, "token")?;
    let port = require_port(object, path)?;
    let pid = require_pid(object, path)?;
    let version = require_string(object, path, "version")?;
    let started_at = require_i64(object, path, "startedAt")?;
    let tls = require_bool(object, path, "tls")?;
    let protocol_version = object
        .get("protocolVersion")
        .or_else(|| object.get("protocol"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let features = object
        .get("features")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(DaemonInfo {
        path: path.to_path_buf(),
        port,
        pid,
        version,
        started_at,
        tls,
        protocol_version,
        features,
        token,
    })
}

fn config_invalid(path: &Path, field: &str, detail: String) -> ClientError {
    ClientError::ConfigInvalid {
        path: path.to_path_buf(),
        field: field.to_string(),
        detail,
    }
}

fn missing(path: &Path, field: &str, expected: &str) -> ClientError {
    config_invalid(path, field, format!("缺失（需要 {expected}）"))
}

/// JSON 值的类型名（错误提示用）。
fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn require_string(
    object: &Map<String, Value>,
    path: &Path,
    field: &str,
) -> Result<String, ClientError> {
    match object.get(field) {
        None => Err(missing(path, field, "string")),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(config_invalid(
            path,
            field,
            format!("需要 string，收到 {}", kind_of(other)),
        )),
    }
}

fn require_port(object: &Map<String, Value>, path: &Path) -> Result<u16, ClientError> {
    let field = "port";
    match object.get(field) {
        None => Err(missing(path, field, "1-65535 的整数")),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(port) if (1..=65535).contains(&port) => Ok(port as u16),
            _ => Err(config_invalid(
                path,
                field,
                "需要 1-65535 的整数".to_string(),
            )),
        },
        Some(other) => Err(config_invalid(
            path,
            field,
            format!("需要 number，收到 {}", kind_of(other)),
        )),
    }
}

fn require_pid(object: &Map<String, Value>, path: &Path) -> Result<u32, ClientError> {
    let field = "pid";
    match object.get(field) {
        None => Err(missing(path, field, "正整数")),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(pid) if pid > 0 && pid <= u64::from(u32::MAX) => Ok(pid as u32),
            _ => Err(config_invalid(path, field, "需要正整数".to_string())),
        },
        Some(other) => Err(config_invalid(
            path,
            field,
            format!("需要 number，收到 {}", kind_of(other)),
        )),
    }
}

fn require_i64(object: &Map<String, Value>, path: &Path, field: &str) -> Result<i64, ClientError> {
    match object.get(field) {
        None => Err(missing(path, field, "整数（epoch 毫秒）")),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(value) => Ok(value),
            None => Err(config_invalid(
                path,
                field,
                "需要整数（epoch 毫秒）".to_string(),
            )),
        },
        Some(other) => Err(config_invalid(
            path,
            field,
            format!("需要 number，收到 {}", kind_of(other)),
        )),
    }
}

fn require_bool(
    object: &Map<String, Value>,
    path: &Path,
    field: &str,
) -> Result<bool, ClientError> {
    match object.get(field) {
        None => Err(missing(path, field, "bool")),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(other) => Err(config_invalid(
            path,
            field,
            format!("需要 bool，收到 {}", kind_of(other)),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::code;

    fn sample_path() -> &'static Path {
        Path::new("C:/tmp/bb-home/daemon.json")
    }

    const COMPLETE: &str = r#"{"pid":123,"port":52911,"token":"0123456789abcdef","version":"0.4.5","startedAt":1700000000000,"tls":false}"#;

    #[test]
    fn parses_complete_daemon_json() {
        let info = parse_daemon_json(sample_path(), COMPLETE).expect("valid daemon.json");
        assert_eq!(info.port, 52911);
        assert_eq!(info.pid, 123);
        assert_eq!(info.version, "0.4.5");
        assert_eq!(info.started_at, 1_700_000_000_000);
        assert!(!info.tls);
        assert!(info.token_present());
        assert_eq!(info.token_length(), 16);
    }

    #[test]
    fn debug_never_contains_token() {
        let info = parse_daemon_json(sample_path(), COMPLETE).expect("valid daemon.json");
        let debug = format!("{info:?}");
        assert!(
            !debug.contains("0123456789abcdef"),
            "Debug 泄露 token: {debug}"
        );
        assert!(debug.contains("token_present: true"));
        assert!(debug.contains("token_length: 16"));
    }

    #[test]
    fn missing_field_reports_path_and_field() {
        let text = r#"{"port":52911,"token":"x","version":"0.4.5","tls":false}"#;
        let error = parse_daemon_json(sample_path(), text).expect_err("pid 缺失应报错");
        let message = error.to_string();
        // 对外错误码对齐 Node：daemon.json 缺失/损坏/字段不对时，Node CLI 的 ensureDaemon()
        // 与 MCP 的 daemonInfo() 都落到 E_DAEMON（不会重连、也不会被当成"配置项取值无效"），
        // 精确诊断放在 message 里。见 error.rs `ClientError::code()` 的说明。
        assert_eq!(error.code(), code::DAEMON);
        assert!(message.contains("daemon.json"), "{message}");
        assert!(message.contains("pid"), "{message}");
    }

    #[test]
    fn bad_json_reports_path() {
        let error = parse_daemon_json(sample_path(), "{not json").expect_err("坏 JSON 应报错");
        assert_eq!(error.code(), code::DAEMON);
        assert!(error.to_string().contains("daemon.json"));
    }

    #[test]
    fn tls_true_is_read_verbatim() {
        let text = COMPLETE.replace("\"tls\":false", "\"tls\":true");
        let info = parse_daemon_json(sample_path(), &text).expect("tls:true 仍应解析");
        assert!(info.tls);
    }

    #[test]
    fn protocol_fields_are_optional_and_parsed() {
        // 旧 daemon.json（Node 产品形状）没有协议字段 → 兼容。
        let legacy = parse_daemon_json(sample_path(), COMPLETE).expect("legacy");
        assert_eq!(legacy.protocol_version(), None);
        assert!(legacy.features.is_empty());

        let text = COMPLETE.replace(
            "\"tls\":false",
            "\"tls\":false,\"protocolVersion\":\"2.0\",\"features\":[\"lease-v2\",\"queue-v1\"]",
        );
        let info = parse_daemon_json(sample_path(), &text).expect("with protocol");
        assert_eq!(info.protocol_version(), Some("2.0"));
        assert!(info.supports_feature("lease-v2"));
        assert!(!info.supports_feature("missing"));
    }

    #[test]
    fn default_home_uses_localappdata_and_never_legacy_node_dir() {
        let local = std::ffi::OsStr::new(r"C:\Users\tester\AppData\Local");
        let profile = std::ffi::OsStr::new(r"C:\Users\tester");
        let home = default_home(Some(local), Some(profile));
        assert_eq!(home, std::path::PathBuf::from(r"C:\Users\tester\AppData\Local\BridgeDeck\state"));
        assert!(!home.ends_with(".browser-bridge"));
        let fallback = default_home(None, Some(profile));
        assert_eq!(fallback, std::path::PathBuf::from(r"C:\Users\tester\.bridgedeck"));
    }
}
