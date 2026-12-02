//! RPC token 生成：`random hex`（与 Node `crypto.randomBytes(16).toString('hex')` 同形）。
//!
//! 优先用操作系统随机源：
//! - Windows：`BCryptGenRandom(BCRYPT_USE_SYSTEM_PREFERRED_RNG)`；
//! - 非 Windows：读 `/dev/urandom`。
//!
//! 若系统随机源不可用，回退到 `std::collections::hash_map::RandomState`（std 的
//! hashmap 种子来自 OS 随机）+ 进程/时间混入的确定性混合器。回退**不是**密码学保证，
//! 但本 daemon 只服务 127.0.0.1 的开发/影子场景；该差异写进 Phase 3 差距清单。
//!
//! 约束：token 只在内存与 `daemon.json` 里出现，任何日志/错误文本都不打印它。

use std::fmt::Write as _;

/// token 随机字节数（Node 用 16 字节 -> 32 hex）。
pub const TOKEN_BYTES: usize = 16;

/// 生成 32 字符小写 hex token。
pub fn random_token_hex() -> String {
    random_bytes_hex(TOKEN_BYTES)
}

/// 生成长度为 `bytes * 2` 的小写 hex 字符串。
pub fn random_bytes_hex(bytes: usize) -> String {
    let mut buffer = vec![0_u8; bytes.max(1)];
    if !fill_os_random(&mut buffer) {
        fill_fallback(&mut buffer);
    }
    let mut text = String::with_capacity(buffer.len() * 2);
    for byte in &buffer {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// 是否由 OS 随机源填充成功。
#[cfg(windows)]
fn fill_os_random(buffer: &mut [u8]) -> bool {
    #[link(name = "bcrypt")]
    extern "system" {
        #[allow(non_snake_case)]
        fn BCryptGenRandom(
            algorithm: *mut core::ffi::c_void,
            bytes: *mut u8,
            length: u32,
            flags: u32,
        ) -> i32;
    }
    /// `BCRYPT_USE_SYSTEM_PREFERRED_RNG`：algorithm 传 NULL，由系统选择。
    const USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let Ok(length) = u32::try_from(buffer.len()) else {
        return false;
    };
    // SAFETY: buffer 是可写切片，长度已转成 u32；句柄用系统首选 RNG 时允许为空。
    unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buffer.as_mut_ptr(),
            length,
            USE_SYSTEM_PREFERRED_RNG,
        ) == 0
    }
}

/// 非 Windows：读 `/dev/urandom`。
#[cfg(not(windows))]
fn fill_os_random(buffer: &mut [u8]) -> bool {
    use std::io::Read as _;
    match std::fs::File::open("/dev/urandom") {
        Ok(mut file) => file.read_exact(buffer).is_ok(),
        Err(_) => false,
    }
}

/// 兜底混合器：std RandomState 种子（OS 随机）+ 进程/时间/计数器。
fn fill_fallback(buffer: &mut [u8]) {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};

    let mut offset = 0;
    let mut counter: u64 = 0;
    let base_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos() as u64)
        .unwrap_or(0);
    while offset < buffer.len() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(counter);
        hasher.write_u64(u64::from(std::process::id()));
        hasher.write_u64(base_time);
        counter = counter.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let chunk = hasher.finish().to_le_bytes();
        let take = (buffer.len() - offset).min(chunk.len());
        buffer[offset..offset + take].copy_from_slice(&chunk[..take]);
        offset += take;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_32_lowercase_hex_chars() {
        let token = random_token_hex();
        assert_eq!(token.len(), TOKEN_BYTES * 2);
        assert!(token
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    }

    #[test]
    fn tokens_do_not_repeat() {
        let first = random_token_hex();
        let second = random_token_hex();
        assert_ne!(first, second);
    }

    #[test]
    fn fallback_still_produces_requested_length() {
        let mut buffer = [0_u8; 16];
        fill_fallback(&mut buffer);
        assert!(buffer.iter().any(|byte| *byte != 0));
        assert_eq!(random_bytes_hex(8).len(), 16);
        assert_eq!(random_bytes_hex(0).len(), 2, "0 也按 1 字节兜底");
    }
}
