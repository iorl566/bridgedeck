//! data URL 写盘：`screenshot` / `longshot recover` 的响应里是 `dataUrl`（base64），
//! 与 Node 的 `writeDataUrl` 一致，由 CLI 本地解码落盘（daemon/扩展不写用户磁盘）。

use std::path::Path;

/// 解码 `data:<mime>;base64,<payload>` 并写入 `out`（父目录必须存在，与 Node 同口径）。
pub fn write_data_url(out: &str, data_url: &str) -> Result<usize, String> {
    let payload = data_url
        .split_once(",")
        .map(|(_, payload)| payload)
        .ok_or_else(|| "dataUrl 格式非法（缺逗号）".to_string())?;
    if !data_url.starts_with("data:") || !data_url.contains(";base64") {
        return Err("dataUrl 不是 base64 编码".to_string());
    }
    let bytes = decode_base64(payload).ok_or_else(|| "dataUrl base64 解码失败".to_string())?;
    let path = Path::new(out);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            return Err(format!("输出目录不存在：{}", parent.display()));
        }
    }
    std::fs::write(path, &bytes).map_err(|error| format!("写文件失败（{out}）：{error}"))?;
    Ok(bytes.len())
}

/// 标准 base64 编码（无换行，带 `=` 填充）。
pub fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map(|value| u32::from(*value));
        let b2 = chunk.get(2).map(|value| u32::from(*value));
        let triple = (b0 << 16) | (b1.unwrap_or(0) << 8) | b2.unwrap_or(0);
        output.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        output.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if b1.is_some() {
            output.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
        if b2.is_some() {
            output.push(ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
    }
    output
}

/// 标准 base64 解码（无 URL-safe、忽略空白；非法字符返回 None）。
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0_u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_rfc4648_vectors() {
        assert_eq!(decode_base64("").unwrap(), Vec::<u8>::new());
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("Zm9vYmFy").unwrap(), b"foobar");
        assert!(decode_base64("!!").is_none());
    }

    #[test]
    fn encodes_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        // 往返一致
        let bytes: Vec<u8> = (0..=255u8).collect();
        assert_eq!(decode_base64(&encode_base64(&bytes)).unwrap(), bytes);
    }

    #[test]
    fn writes_png_like_payload() {
        let dir = std::env::temp_dir().join(format!(
            "bb-dataurl-{}-{}",
            std::process::id(),
            crate::sha256::sha256_hex(
                format!(
                    "{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|v| v.as_nanos())
                        .unwrap_or(0)
                )
                .as_bytes()
            )
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let out = dir.join("x.png");
        let written = write_data_url(out.to_str().unwrap(), "data:image/png;base64,iVBORw0KGgo=")
            .expect("write");
        assert_eq!(written, 8);
        assert!(out.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
