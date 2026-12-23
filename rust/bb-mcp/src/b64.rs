//! 最小 Base64 编解码（上传内联文件、截图/PDF/长截图落盘、`transfer.read` 分块）。
//!
//! 不引入新依赖；标准字母表、`=` 填充；解码忽略 ASCII 空白并拒绝非法字符。

const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 编码为 Base64（无换行）。
pub fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((combined >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((combined >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((combined >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(combined & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// 解码 Base64；忽略空白，`=` 填充可选但必须合法。
pub fn decode(input: &str) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::with_capacity(input.len() / 4 * 3);
    let mut accumulator: u32 = 0;
    let mut bits: u32 = 0;
    let mut padding = 0usize;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 {
            return Err("Base64 在填充后仍有数据".to_string());
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("Base64 含非法字符：{:?}", byte as char)),
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buffer.push(((accumulator >> bits) & 0xff) as u8);
        }
    }
    // 余下的 2/4 位只能是编码填充位；padding 最多 2 且总长度需成组。
    if padding > 2 {
        return Err("Base64 填充过多".to_string());
    }
    if bits >= 6 {
        return Err("Base64 长度非法".to_string());
    }
    Ok(buffer)
}

/// 从 data URL（`data:...;base64,<payload>`）或裸 Base64 取 payload。
pub fn strip_data_url(value: &str) -> &str {
    match value.find(',') {
        Some(index) => &value[index + 1..],
        None => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(decode("Zg==").unwrap(), b"f");
        assert_eq!(decode("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn round_trips_binary_and_ignores_whitespace() {
        let data: Vec<u8> = (0u8..=255).collect();
        let encoded = encode(&data);
        assert_eq!(decode(&encoded).unwrap(), data);
        assert_eq!(decode("Zm9v\r\nYmFy").unwrap(), b"foobar");
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(decode("!!").is_err());
        assert!(decode("Z").is_err());
        assert!(decode("Zg===").is_err());
        assert!(decode("Zg==Zg").is_err());
    }

    #[test]
    fn data_url_prefix_is_removed() {
        assert_eq!(strip_data_url("data:image/png;base64,Zm9v"), "Zm9v");
        assert_eq!(strip_data_url("Zm9v"), "Zm9v");
    }
}
