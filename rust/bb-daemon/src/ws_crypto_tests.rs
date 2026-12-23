//! `ws_crypto` 单测：RFC 6455 / FIPS 180-4 已知向量。

use super::*;

#[test]
fn sha1_matches_fips_vectors() {
    // FIPS 180-4 附录：SHA-1("abc")
    let digest = sha1(b"abc");
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");

    // 空串
    let digest = sha1(b"");
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hex, "da39a3ee5e6b4b0d3255bfef95601890afd80709");
}

#[test]
fn sha1_chunked_equals_oneshot() {
    let data = b"the quick brown fox jumps over the lazy dog".repeat(5);
    let one = sha1(&data);
    let mut hasher = Sha1::new();
    for chunk in data.chunks(17) {
        hasher.update(chunk);
    }
    assert_eq!(one, hasher.finish());
}

#[test]
fn base64_matches_rfc4648_vectors() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
}

#[test]
fn accept_key_matches_rfc6455_example() {
    // RFC 6455 §1.3 官方示例
    assert_eq!(
        accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}
