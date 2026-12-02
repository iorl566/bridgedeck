//! WebSocket 握手所需的 SHA-1 与 base64（RFC 6455 §4.2.2）。
//!
//! `Sec-WebSocket-Accept = base64(SHA-1(Sec-WebSocket-Key + GUID))`，GUID 固定为
//! `258EAFA5-E914-47DA-95CA-C5AB0DC85B11`。
//!
//! **安全说明**：这里的 SHA-1 **不是**密码学安全用途（RFC 6455 规定用它做握手校验），
//! 本 crate 的任何鉴权/配对证明都不使用 SHA-1；不引入第三方 crate 是为了保持零新依赖
//! （离线仓库无法拉取 crates.io）。
//!
//! 实现移植自仓库内既有的独立原型 `crates/bridge-cli/src/{sha1,base64}.rs`（同许可证），
//! 适配本 crate 的错误/测试风格。

/// SHA-1 初始状态（FIPS 180-4 §5.3.1）。
const INIT: [u32; 5] = [
    0x6745_2301,
    0xEFCD_AB89,
    0x98BA_DCFE,
    0x1032_5476,
    0xC3D2_E1F0,
];

/// 分块 SHA-1 状态机。
pub struct Sha1 {
    state: [u32; 5],
    buffer: [u8; 64],
    buffered: usize,
    processed: u64,
}

impl Default for Sha1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha1 {
    pub fn new() -> Self {
        Self {
            state: INIT,
            buffer: [0u8; 64],
            buffered: 0,
            processed: 0,
        }
    }

    /// 追加输入；分块调用与一次性调用结果相同。
    pub fn update(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        if self.buffered > 0 {
            let need = 64 - self.buffered;
            let take = need.min(rest.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&rest[..take]);
            self.buffered += take;
            rest = &rest[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.processed += 64;
                self.buffered = 0;
            }
        }
        while rest.len() >= 64 {
            let (block, tail) = rest.split_at(64);
            let mut chunk = [0u8; 64];
            chunk.copy_from_slice(block);
            self.compress(&chunk);
            self.processed += 64;
            rest = tail;
        }
        if !rest.is_empty() {
            self.buffer[..rest.len()].copy_from_slice(rest);
            self.buffered = rest.len();
        }
    }

    /// 收尾：补 `0x80`、补零、写 64 位大端 bit 长度。
    pub fn finish(mut self) -> [u8; 20] {
        let total_bytes = self.processed + self.buffered as u64;
        let bit_len = total_bytes.wrapping_mul(8);
        let mut tail = [0u8; 128];
        tail[0] = 0x80;
        let pad = if self.buffered < 56 {
            56 - self.buffered - 1
        } else {
            120 - self.buffered - 1
        };
        tail[1 + pad..1 + pad + 8].copy_from_slice(&bit_len.to_be_bytes());
        let fill = 1 + pad + 8;
        self.update(&tail[..fill]);
        let mut out = [0u8; 20];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut words = [0u32; 80];
        let mut chunks = block.chunks(4);
        for slot in words.iter_mut().take(16) {
            let chunk = chunks.next().expect("64 字节块按 4 切分恰好 16 段");
            *slot = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for index in 16..80 {
            let word = words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16];
            words[index] = word.rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (index, word) in words.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
    }
}

/// 一次性 SHA-1。
pub fn sha1(bytes: &[u8]) -> [u8; 20] {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    hasher.finish()
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 标准 base64 编码（RFC 4648 §4，带 `=` 填充）。
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let value = (u32::from(bytes[index]) << 16)
            | (u32::from(bytes[index + 1]) << 8)
            | u32::from(bytes[index + 2]);
        out.push(ALPHABET[(value >> 18) as usize & 0x3f] as char);
        out.push(ALPHABET[(value >> 12) as usize & 0x3f] as char);
        out.push(ALPHABET[(value >> 6) as usize & 0x3f] as char);
        out.push(ALPHABET[value as usize & 0x3f] as char);
        index += 3;
    }
    match &bytes[index..] {
        [only] => {
            let value = u32::from(*only) << 16;
            out.push(ALPHABET[(value >> 18) as usize & 0x3f] as char);
            out.push(ALPHABET[(value >> 12) as usize & 0x3f] as char);
            out.push('=');
            out.push('=');
        }
        [first, second] => {
            let value = (u32::from(*first) << 16) | (u32::from(*second) << 8);
            out.push(ALPHABET[(value >> 18) as usize & 0x3f] as char);
            out.push(ALPHABET[(value >> 12) as usize & 0x3f] as char);
            out.push(ALPHABET[(value >> 6) as usize & 0x3f] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// RFC 6455 握手魔数（§4.2.2）。
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// 由客户端 `Sec-WebSocket-Key` 计算响应 `Sec-WebSocket-Accept`。
pub fn accept_key(client_key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(client_key.as_bytes());
    hasher.update(WS_GUID.as_bytes());
    base64_encode(&hasher.finish())
}

#[cfg(test)]
#[path = "ws_crypto_tests.rs"]
mod tests;
