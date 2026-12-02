//! `ws` 帧编解码单测（含 RFC 6455 示例帧）。

use super::*;

#[test]
fn decodes_masked_text_frame() {
    // 客户端 "Hello"：0x81 0x85 + mask(4) + 掩码后的负载
    let wire = encode_frame(true, OpCode::Text, b"Hello", Some([0x37, 0xfa, 0x21, 0x3d]));
    assert_eq!(wire[0], 0x81);
    assert_eq!(wire[1], 0x85); // 掩码位 + 长度 5
    let (frame, consumed) = decode_frame(&wire).expect("应能解码").expect("应完整");
    assert!(frame.fin);
    assert_eq!(frame.opcode, OpCode::Text);
    assert_eq!(frame.payload, b"Hello");
    assert_eq!(consumed, wire.len());
}

#[test]
fn partial_frame_returns_none() {
    let wire = encode_frame(true, OpCode::Text, b"partial", Some([1, 2, 3, 4]));
    for cut in 0..wire.len() {
        assert_eq!(decode_frame(&wire[..cut]).expect("前缀不应报错"), None);
    }
    assert!(decode_frame(&wire).expect("完整帧应可解").is_some());
}

#[test]
fn rejects_unmasked_client_frame() {
    let wire = encode_frame(true, OpCode::Text, b"x", None);
    assert_eq!(decode_frame(&wire).unwrap_err(), WsError::Unmasked);
}

#[test]
fn rejects_fragmented_control_frame() {
    let wire = encode_frame(false, OpCode::Ping, b"", Some([0, 0, 0, 0]));
    assert_eq!(decode_frame(&wire).unwrap_err(), WsError::BadControlFrame);
}

#[test]
fn rejects_reserved_bits_and_opcodes() {
    let mut wire = encode_frame(true, OpCode::Text, b"x", Some([0, 0, 0, 0]));
    wire[0] |= 0x40; // RSV1
    assert_eq!(decode_frame(&wire).unwrap_err(), WsError::Reserved);

    let wire = encode_frame(true, OpCode::Reserved(0x3), b"x", Some([0, 0, 0, 0]));
    assert_eq!(decode_frame(&wire).unwrap_err(), WsError::Reserved);
}

#[test]
fn decodes_extended_length_frames() {
    let payload = vec![b'a'; 300];
    let wire = encode_frame(true, OpCode::Binary, &payload, Some([9, 9, 9, 9]));
    assert_eq!(wire[1] & 0x7f, 126); // 16-bit extended length
    let (frame, consumed) = decode_frame(&wire).expect("应能解码").expect("应完整");
    assert_eq!(frame.payload.len(), 300);
    assert_eq!(consumed, wire.len());
}

#[test]
fn encodes_server_frames_without_mask() {
    let wire = encode_frame(true, OpCode::Text, b"hi", None);
    assert_eq!(wire[0], 0x81);
    assert_eq!(wire[1], 0x02); // 无掩码位
    assert_eq!(&wire[2..], b"hi");
}

#[test]
fn close_payload_round_trip() {
    let payload = close_payload(Some(4009), "frame too large");
    let (code, reason) = parse_close_payload(&payload);
    assert_eq!(code, Some(4009));
    assert_eq!(reason, "frame too large");

    let (code, reason) = parse_close_payload(b"");
    assert_eq!(code, None);
    assert_eq!(reason, "");
}
