//! 客户端错误：稳定错误码 + 人类可读消息 + 恢复建议。
//!
//! 错误码与 Node 侧唯一真源 `lib/error-codes.mjs` 同名；这里只登记 bb-client
//! 自己会产生的码。daemon 业务错误码一律原样透传，不在客户端改写。
//!
//! 安全约束：错误文本里只允许出现 daemon.json 的路径与字段名，绝不出现 token。

use std::path::PathBuf;

/// bb-client 自产的错误码（与 `lib/error-codes.mjs` 一致）。
pub mod code {
    /// 读不到 daemon.json（daemon 未运行）。
    pub const NO_DAEMON: &str = "E_NO_DAEMON";
    /// daemon.json 不是合法 JSON，或字段缺失/类型不对。
    pub const CONFIG_INVALID: &str = "E_CONFIG_INVALID";
    /// daemon.json 声明 tls:true，本客户端拒绝降级明文。
    pub const UNSUPPORTED_CAPABILITY: &str = "E_UNSUPPORTED_CAPABILITY";
    /// 连接失败/连接中断。
    pub const DAEMON: &str = "E_DAEMON";
    /// 连接/读写超时。
    pub const DAEMON_TIMEOUT: &str = "E_DAEMON_TIMEOUT";
    /// daemon 拒绝 token。
    pub const AUTH: &str = "E_AUTH";
}

/// 恢复建议（取自 `lib/error-codes.mjs` 的 ERROR_RECOVERY 子集）。
#[derive(Debug, Clone, Copy)]
pub struct Recovery {
    /// 重试策略：no / transient / after-action。
    pub retry: &'static str,
    /// 下一步提示；空串表示没有登记（JSON 输出里不追加 hint）。
    pub hint: &'static str,
}

/// 按错误码取恢复建议；未登记的一律 `retry=no`、无 hint（与 Node 一致）。
pub fn recovery(code: &str) -> Recovery {
    let (retry, hint) = match code {
        code::NO_DAEMON => ("after-action", "daemon 未运行：先启动 daemon"),
        code::DAEMON => ("after-action", "daemon 不可用：先启动 daemon"),
        code::UNSUPPORTED_CAPABILITY => ("no", "当前版本不支持，换能力"),
        code::CONFIG_INVALID => ("after-action", "daemon.json 内容无效：先检查或重新生成"),
        _ => ("no", ""),
    };
    Recovery { retry, hint }
}

/// 客户端侧错误（daemon 业务错误不走这里，而是原样透传 daemon 的 error 对象）。
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// daemon.json 不存在或读不出来。
    #[error(
        "无法读取 daemon 状态文件 {}（{detail}）；daemon 未运行？先运行 bridge daemon start",
        path.display()
    )]
    NoDaemon { path: PathBuf, detail: String },

    /// daemon.json 不是合法 JSON。
    #[error("daemon.json 不是合法 JSON：{}（{detail}）", path.display())]
    BadJson { path: PathBuf, detail: String },

    /// daemon.json 字段缺失或类型不对。
    #[error("daemon.json 字段无效：{} 的字段 `{field}` {detail}", path.display())]
    ConfigInvalid {
        path: PathBuf,
        field: String,
        detail: String,
    },

    /// daemon.json 声明 tls:true。
    #[error(
        "daemon.json 声明 tls:true（{}）：本客户端只支持明文 HTTP/1.1，不支持 HTTPS/WSS，拒绝降级明文",
        path.display()
    )]
    TlsUnsupported { path: PathBuf },

    /// 传输层能力不支持（例如 Transfer-Encoding: chunked）。
    #[error("daemon 使用了本客户端不支持的传输能力：{detail}")]
    UnsupportedCapability { detail: String },

    /// 连接失败或在传输中中断。
    #[error("无法连接 daemon（127.0.0.1:{port}）：{detail}")]
    Connect { port: u16, detail: String },

    /// 连接/读写超时。
    #[error("daemon 响应超时（127.0.0.1:{port}，{timeout_ms}ms）：{detail}")]
    Timeout {
        port: u16,
        timeout_ms: u64,
        detail: String,
    },

    /// HTTP 响应体不是 JSON。
    #[error("daemon 返回非 JSON 响应（HTTP {status}）")]
    NonJson { status: u16 },

    /// HTTP 401：token 不被接受。
    #[error(
        "daemon 拒绝 token；{} 可能已过期。运行 bridge daemon stop 后重试",
        path.display()
    )]
    Auth { path: PathBuf },

    /// 协议/响应格式问题。
    #[error("daemon 响应不合法：{detail}")]
    Protocol { detail: String },
}

impl ClientError {
    /// 稳定的 bridge 错误码。
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoDaemon { .. } => code::DAEMON,
            // 兼容性优先：daemon.json 损坏时 Node CLI 报 E_DAEMON，而 E_DAEMON 在 MCP/SDK 里是
            // transport/terminal 类（reconnect 只对连接类码生效）。若这里报 E_CONFIG_INVALID，
            // 客户端会把它当成"配置项取值无效"，既不会重连、也拿不到 daemon 的恢复playbook。
            // 因此 code 对齐 E_DAEMON，把"哪一行坏了"的精确诊断放进 message。
            Self::BadJson { .. } | Self::ConfigInvalid { .. } => code::DAEMON,
            Self::TlsUnsupported { .. } | Self::UnsupportedCapability { .. } => {
                code::UNSUPPORTED_CAPABILITY
            }
            Self::Connect { .. } | Self::Protocol { .. } | Self::NonJson { .. } => code::DAEMON,
            Self::Timeout { .. } => code::DAEMON_TIMEOUT,
            Self::Auth { .. } => code::AUTH,
        }
    }
}
