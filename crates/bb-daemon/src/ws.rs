//! WebSocket 帧编解码（RFC 6455 §5），供 daemon 的 `/ws` 扩展端点使用。
//!
//! 为什么手写而不是引入 `tungstenite`：仓库处于离线环境（无法从 crates.io 拉依赖），
//! 且本 crate 的依赖面被刻意限制在 serde/serde_json/thiserror。帧协议本身很小，
//! 手写后的代码量与审计面都远小于引入一个完整 WS 库。
//!
//! 范围（只做 daemon 作为**服务端**需要的部分）：
//! - 解码：必须带掩码的客户端帧（§5.3），支持分片头、控制帧、扩展长度；
//! - 编码：服务端**不加掩码**的帧；测试里也用它产出带掩码的客户端帧；
//! - 上限：单帧 16 MiB（与 Node daemon 一致），超出即拒绝。
//!
//! 未做（如实标注）：压缩扩展（permessage-deflate）、多片段消息重组的状态机
//! （解码层只给出单帧；fragmented 消息由调用方按 `fin` 拼接）。

/// 单帧负载上限（Node daemon 同样是 16 MiB）。
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// WebSocket 操作码（RFC 6455 §5.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpCode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
    Reserved(u8),
}

impl OpCode {
    pub fn from_byte(byte: u8) -> Self {
        match byte & 0x0f {
            0x0 => Self::Continuation,
            0x1 => Self::Text,
            0x2 => Self::Binary,
            0x8 => Self::Close,
            0x9 => Self::Ping,
            0xa => Self::Pong,
            other => Self::Reserved(other),
        }
    }

    pub fn to_byte(self) -> u8 {
        match self {
            Self::Continuation => 0x0,
            Self::Text => 0x1,
            Self::Binary => 0x2,
            Self::Close => 0x8,
            Self::Ping => 0x9,
            Self::Pong => 0xa,
            Self::Reserved(byte) => byte & 0x0f,
        }
    }

    /// 控制帧（Close/Ping/Pong）：不能分片、负载 ≤125 字节。
    pub fn is_control(self) -> bool {
        matches!(self, Self::Close | Self::Ping | Self::Pong)
    }
}

/// 解码出的一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub fin: bool,
    pub opcode: OpCode,
    pub payload: Vec<u8>,
}

/// 帧错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsError {
    /// 超过上限（应回 close 4009）。
    TooLarge,
    /// 客户端帧必须带掩码（§5.1）。
    Unmasked,
    /// 控制帧被分片或负载过长。
    BadControlFrame,
    /// 保留位/保留操作码。
    Reserved,
}

/// 编码一帧。`mask` 为 `Some` 时按客户端规则加掩码（测试与客户端模拟用）。
pub fn encode_frame(fin: bool, opcode: OpCode, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    let first = if fin { 0x80 } else { 0x00 } | opcode.to_byte();
    out.push(first);

    let mask_bit = if mask.is_some() { 0x80 } else { 0x00 };
    let len = payload.len();
    if len < 126 {
        out.push(mask_bit | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }

    match mask {
        Some(key) => {
            out.extend_from_slice(&key);
            out.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| byte ^ key[index % 4]),
            );
        }
        None => out.extend_from_slice(payload),
    }
    out
}

/// 尝试从缓冲区解出一帧；返回 `(帧, 消耗字节数)`，数据不足时返回 `Ok(None)`。
pub fn decode_frame(buffer: &[u8]) -> Result<Option<(Frame, usize)>, WsError> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    let first = buffer[0];
    let second = buffer[1];
    let fin = first & 0x80 != 0;
    // 没有协商任何扩展：RSV1..3 必须为 0
    if first & 0x70 != 0 {
        return Err(WsError::Reserved);
    }
    let opcode = OpCode::from_byte(first);
    if let OpCode::Reserved(_) = opcode {
        return Err(WsError::Reserved);
    }
    let masked = second & 0x80 != 0;
    if !masked {
        return Err(WsError::Unmasked);
    }
    let short_len = second & 0x7f;

    let mut cursor = 2;
    let payload_len = match short_len {
        126 => {
            if buffer.len() < cursor + 2 {
                return Ok(None);
            }
            let value = u16::from_be_bytes([buffer[cursor], buffer[cursor + 1]]) as usize;
            cursor += 2;
            value
        }
        127 => {
            if buffer.len() < cursor + 8 {
                return Ok(None);
            }
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&buffer[cursor..cursor + 8]);
            cursor += 8;
            let value = u64::from_be_bytes(bytes);
            if value > MAX_FRAME_BYTES as u64 {
                return Err(WsError::TooLarge);
            }
            value as usize
        }
        other => other as usize,
    };
    if payload_len > MAX_FRAME_BYTES {
        return Err(WsError::TooLarge);
    }
    if opcode.is_control() && (payload_len > 125 || !fin) {
        return Err(WsError::BadControlFrame);
    }
    if buffer.len() < cursor + 4 + payload_len {
        return Ok(None);
    }
    let mut key = [0u8; 4];
    key.copy_from_slice(&buffer[cursor..cursor + 4]);
    cursor += 4;
    let payload: Vec<u8> = buffer[cursor..cursor + payload_len]
        .iter()
        .enumerate()
        .map(|(index, byte)| byte ^ key[index % 4])
        .collect();
    Ok(Some((
        Frame {
            fin,
            opcode,
            payload,
        },
        cursor + payload_len,
    )))
}

/// 构造 close 帧负载（可选状态码 + 原因）。
pub fn close_payload(code: Option<u16>, reason: &str) -> Vec<u8> {
    match code {
        None => reason.as_bytes().to_vec(),
        Some(code) => {
            let mut out = Vec::with_capacity(2 + reason.len());
            out.extend_from_slice(&code.to_be_bytes());
            out.extend_from_slice(reason.as_bytes());
            out
        }
    }
}

/// 解析 close 帧负载。
pub fn parse_close_payload(payload: &[u8]) -> (Option<u16>, String) {
    if payload.len() < 2 {
        return (None, String::new());
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let reason = String::from_utf8_lossy(&payload[2..]).into_owned();
    (Some(code), reason)
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod tests;
