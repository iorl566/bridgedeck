//! 错误类型：消息文本与 CLI 的错误输出口径保持一致。
//!
//! Node CLI 的本地视频操作把两类错误直接打给用户：
//! - 无法识别的输入：`UnsupportedInputFormatError: Input has an unsupported or unrecognizable format.`
//! - 其余业务错误：`Error: <message>`（例如 `First packet must be a key packet.`、
//!   `指定时间范围内没有视频帧`）。
//!
//! [`MediaError::message`] 返回不带前缀的原始消息（`save` 的 `remuxError` 用它），
//! [`MediaError::display`] 返回 CLI stderr 使用的完整一行。

use std::fmt;

/// 本地媒体处理错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaError {
    message: String,
    unsupported_format: bool,
}

impl MediaError {
    /// 业务错误（CLI 显示为 `Error: <message>`）。
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            unsupported_format: false,
        }
    }

    /// 无法识别的输入（CLI 显示为 `UnsupportedInputFormatError: <message>`）。
    pub fn unsupported_format() -> Self {
        Self {
            message: "Input has an unsupported or unrecognizable format.".to_string(),
            unsupported_format: true,
        }
    }

    /// 原始消息（不带 `Error:` 前缀）。
    pub fn message(&self) -> &str {
        &self.message
    }

    /// CLI stderr 使用的完整一行。
    pub fn display(&self) -> String {
        if self.unsupported_format {
            format!("UnsupportedInputFormatError: {}", self.message)
        } else {
            format!("Error: {}", self.message)
        }
    }
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

impl std::error::Error for MediaError {}
