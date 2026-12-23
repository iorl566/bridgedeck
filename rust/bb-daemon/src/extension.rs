//! `/ws` 扩展端点：WebSocket 握手后的最小会话循环（RFC 6455 + Node 扩展协议子集）。
//!
//! 协议对齐 Node `daemon/server.mjs`：
//! - 扩展首帧 `{type:'hello', protocol, browserId, ...}` → daemon 回 `{type:'hello-ack', ...}`；
//! - `ping` → `pong`；`close` 帧 → 回 close 并结束；
//! - 命令响应 `call-res` 目前只记录（命令转发与租约/队列属后续切片）。
//!
//! 认证：本切片**不实现** challenge-response/配对（Node 有完整实现），
//! 因此 `/ws` 目前只接受本机回环连接，并在 `hello-ack.localAuth.state` 里如实标 `unpaired`。
//! 未完成的能力不做隐藏：`hello-ack.localAuth.state` 会如实标注。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use std::sync::Arc;

use serde_json::{json, Value};

use crate::state::{DaemonState, ExtensionHandle};
use crate::ws::{close_payload, decode_frame, encode_frame, OpCode, WsError};

/// 单次读超时：没有数据时定期醒来发 ping 保活（Node daemon 是 15s 一次心跳）。
const READ_TIMEOUT: Duration = Duration::from_secs(15);

/// 握手后的会话循环。返回时连接已关闭。
pub fn run(state: &DaemonState, stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(READ_TIMEOUT));
    let mut buffer: Vec<u8> = Vec::new();
    let mut registered_id: Option<String> = None;
    // 本连接注册时使用的句柄：断开清理只注销自己，避免旧连接晚退时误删同实例的新连接。
    let mut registered_handle: Option<Arc<ExtensionHandle>> = None;
    // 与 Node 一致：握手后 5s 内没收到 hello 就关（Node close 4008 'hello timeout'）。
    let hello_deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut greeted = false;
    let mut auth = crate::auth::AuthSession::new();
    let mut auth_token: Option<String> = None;
    // 分片消息重组：跨多次 TCP 读取保留；浏览器会按分片发送较大的 `call-res`。
    let mut fragments: Vec<u8> = Vec::new();

    loop {
        let mut chunk = [0u8; 4096];
        let read_timeout = if greeted {
            READ_TIMEOUT
        } else {
            Duration::from_secs(5)
        };
        let _ = stream.set_read_timeout(Some(read_timeout));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error) => {
                // 读超时不是断开：Node daemon 每 15s 发 ping 保活，这里同样发 ping 并继续。
                let timed_out = matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                );
                if timed_out && greeted {
                    let ping = json!({"type": "ping"});
                    let _ = stream.write_all(&encode_frame(
                        true,
                        OpCode::Text,
                        ping.to_string().as_bytes(),
                        None,
                    ));
                    continue;
                }
                if !greeted && std::time::Instant::now() >= hello_deadline {
                    send_close(stream, 4008, "hello timeout");
                }
                break;
            }
        }

        loop {
            let decoded = match decode_frame(&buffer) {
                Ok(Some(value)) => value,
                // 帧还没收全（TCP 分片/大响应）：回到外层继续读，不能当连接结束。
                Ok(None) => break,
                Err(WsError::TooLarge) => {
                    trace_ws(state, "decode-error too-large");
                    send_close(stream, 4009, "frame too large");
                    return;
                }
                Err(error) => {
                    trace_ws(state, &format!("decode-error {error:?}"));
                    send_close(stream, 1002, "protocol error");
                    return;
                }
            };
            let (frame, consumed) = decoded;
            buffer.drain(..consumed);
            trace_ws(
                state,
                &format!(
                    "frame opcode={:?} fin={} len={}",
                    frame.opcode,
                    frame.fin,
                    frame.payload.len()
                ),
            );
            if matches!(frame.opcode, OpCode::Text | OpCode::Continuation) {
                let end = frame.payload.len().min(100);
                let preview = String::from_utf8_lossy(&frame.payload[..end]);
                trace_ws(state, &format!("  preview={preview}"));
            }

            match frame.opcode {
                OpCode::Close => {
                    let (code, reason) = crate::ws::parse_close_payload(&frame.payload);
                    let _ = stream.write_all(&encode_frame(
                        true,
                        OpCode::Close,
                        &close_payload(code, &reason),
                        None,
                    ));
                    if let (Some(id), Some(handle)) =
                        (registered_id.take(), registered_handle.take())
                    {
                        state.unregister_extension(&id, &handle);
                    }
                    return;
                }
                OpCode::Ping => {
                    let _ =
                        stream.write_all(&encode_frame(true, OpCode::Pong, &frame.payload, None));
                }
                OpCode::Pong => {}
                OpCode::Text => {
                    if !fragments.is_empty() {
                        send_close(stream, 1002, "unexpected text frame during fragmentation");
                        return;
                    }
                    if frame.fin {
                        let _ = handle_text(
                            state,
                            stream,
                            &frame.payload,
                            &mut registered_id,
                            &mut registered_handle,
                            &mut greeted,
                            &mut auth,
                            &mut auth_token,
                        );
                    } else {
                        fragments = frame.payload;
                    }
                }
                OpCode::Continuation => {
                    if fragments.is_empty() {
                        send_close(stream, 1002, "unexpected continuation frame");
                        return;
                    }
                    fragments.extend_from_slice(&frame.payload);
                    if fragments.len() > crate::ws::MAX_FRAME_BYTES {
                        send_close(stream, 4009, "frame too large");
                        return;
                    }
                    if frame.fin {
                        let payload = std::mem::take(&mut fragments);
                        let _ = handle_text(
                            state,
                            stream,
                            &payload,
                            &mut registered_id,
                            &mut registered_handle,
                            &mut greeted,
                            &mut auth,
                            &mut auth_token,
                        );
                    }
                }
                _ => {}
            }
        }
    }
    if let (Some(id), Some(handle)) = (registered_id.take(), registered_handle.take()) {
        state.unregister_extension(&id, &handle);
    }
}

/// 协议版本兼容判定（与 Node `protocolSupported` 同口径）：major 必须等于 2；
/// 缺省/非法/1.x/3.x+ 一律拒绝。minor 偏斜（2.x）接受。
fn protocol_major_supported(raw: Option<&Value>) -> bool {
    let Some(value) = raw.and_then(Value::as_str) else {
        return false;
    };
    let mut parts = value.trim().split('.');
    let Some(major) = parts.next().and_then(|part| part.parse::<u64>().ok()) else {
        return false;
    };
    major == 2
}

/// 处理一条文本消息；返回 `Some(true)` 表示本帧完成了注册/应答。
///
/// 认证流程（对齐 Node `daemon/server.mjs` + `lib/auth-challenge.mjs`）：
/// 1. `hello{ authChallenge:true, authKeyId }` → daemon 回 `{type:'auth-challenge', challenge, alg}`；
/// 2. 扩展回 `{type:'auth-response', challenge, proof}`，proof = HMAC(token, "bridgedeck-auth-v1\n"+challenge)；
/// 3. 校验通过 → 正常注册，hello-ack 带 `serverProof`（HMAC(token, "bridgedeck-server-v1\n"+challenge)）；
/// 4. 失败 → `hello-error E_AUTH_FAILED` + close 4003。
///
/// 未开认证时保持旧行为（hello-ack.localAuth.state = "unpaired"）；严格模式（local.trust strict=true）
/// 调试追踪：记录 WS 帧与解析结果到 `BB_WS_TRACE` 或 `<home>/ws-trace.log`（仅排障用）。
fn trace_ws(state: &DaemonState, line: &str) {
    use std::io::Write;
    let path = std::env::var_os("BB_WS_TRACE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| state.home().join("ws-trace.log"));
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// 下未认证的 hello 直接 `E_PAIR_REQUIRED`。
fn handle_text(
    state: &DaemonState,
    stream: &mut TcpStream,
    payload: &[u8],
    registered: &mut Option<String>,
    registered_handle: &mut Option<Arc<ExtensionHandle>>,
    greeted: &mut bool,
    auth: &mut crate::auth::AuthSession,
    auth_token: &mut Option<String>,
) -> Option<bool> {
    let text = std::str::from_utf8(payload).ok()?;
    // 观察/VOM 响应可能超过 serde_json 默认的 128 层嵌套上限；关闭该上限再解析。
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.disable_recursion_limit();
    let message = match <Value as serde::Deserialize>::deserialize(&mut deserializer) {
        Ok(message) => message,
        Err(error) => {
            trace_ws(
                state,
                &format!("parse-error len={} error={error}", payload.len()),
            );
            return None;
        }
    };
    if message.get("type").and_then(Value::as_str) == Some("call-res") {
        trace_ws(
            state,
            &format!(
                "call-res len={} id={} ok={}",
                payload.len(),
                message.get("id").cloned().unwrap_or(Value::Null),
                message.get("ok").cloned().unwrap_or(Value::Null)
            ),
        );
    }
    match message.get("type").and_then(Value::as_str)? {
        "hello" => {
            if !protocol_major_supported(message.get("protocol")) {
                return Some(hello_error(
                    stream,
                    "E_PROTOCOL_UNSUPPORTED",
                    "扩展协议版本与 daemon（2.0）不兼容",
                    4004,
                ));
            }
            let wants_auth = message
                .get("authChallenge")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let key_id = message
                .get("authKeyId")
                .and_then(Value::as_str)
                .unwrap_or("");
            // Node 语义：`authChallenge:true` 只表示"客户端支持挑战-应答"，
            // 真正发起 challenge 的前提是 authKeyId 能解析出密钥（authInfo 非空）。
            // 未配对/未知 keyId 时**不拒绝**，按普通 hello 继续（严格模式另判）——
            // 0.4.5 扩展首次连接就是这种形状，之前这里错误地回 E_PAIR_REQUIRED。
            let auth_secret = if wants_auth && !key_id.is_empty() {
                state.pairing().find_secret_by_key_id(key_id)
            } else {
                None
            };
            if let Some((secret, _scope, local)) = auth_secret {
                {
                    let challenge = crate::auth::AuthSession::new_challenge();
                    if !auth.begin(message.clone(), &secret, &challenge, local) {
                        return Some(hello_error(
                            stream,
                            "E_AUTH_BUSY",
                            "认证握手已在进行中",
                            4003,
                        ));
                    }
                    let frame = json!({
                        "type": "auth-challenge",
                        "challenge": challenge,
                        "alg": "hmac-sha256",
                    });
                    let _ = stream.write_all(&encode_frame(
                        true,
                        OpCode::Text,
                        frame.to_string().as_bytes(),
                        None,
                    ));
                    // 还没注册：等 auth-response
                    return Some(false);
                }
            }
            if state.pairing().is_strict() {
                return Some(hello_error(
                    stream,
                    "E_PAIR_REQUIRED",
                    "严格模式要求配对：先运行 bridge daemon pair",
                    4003,
                ));
            }
            register_and_ack(
                state,
                stream,
                &message,
                &mut HandshakeState {
                    registered,
                    handle: registered_handle,
                    greeted,
                    auth_token,
                },
                None,
                false,
                None,
            )
        }
        "auth-response" => {
            let challenge = message
                .get("challenge")
                .and_then(Value::as_str)
                .unwrap_or("");
            let proof = message.get("proof").and_then(Value::as_str).unwrap_or("");
            match auth.verify(challenge, proof) {
                Err(_code) => {
                    auth.fail("E_AUTH_FAILED");
                    Some(hello_error(
                        stream,
                        "E_AUTH_FAILED",
                        "challenge-response 校验失败",
                        4003,
                    ))
                }
                Ok((hello, secret, challenge, _local)) => {
                    let server = crate::auth::server_proof(&secret, &challenge);
                    let token = secret.clone();
                    register_and_ack(
                        state,
                        stream,
                        &hello,
                        &mut HandshakeState {
                            registered,
                            handle: registered_handle,
                            greeted,
                            auth_token,
                        },
                        Some(server),
                        true,
                        Some(&token),
                    )
                }
            }
        }
        "auth-commit" => {
            // 分阶段激活：扩展用（新）token 对 commitTxn 签名 → pending 转 active
            let txn = message.get("txn").and_then(Value::as_str).unwrap_or("");
            let proof = message.get("proof").and_then(Value::as_str).unwrap_or("");
            let Some(token) = auth_token.clone() else {
                return Some(hello_error(
                    stream,
                    "E_AUTH_FAILED",
                    "auth-commit 需要先完成 challenge-response",
                    4003,
                ));
            };
            match state.pairing().commit_with_token(&token, txn, proof) {
                Err(_) => Some(hello_error(
                    stream,
                    "E_AUTH_FAILED",
                    "commit 证明校验失败",
                    4003,
                )),
                Ok(_scope) => {
                    if let Some(id) = registered.as_ref() {
                        let ack = hello_ack_frame(
                            id.clone(),
                            None,
                            true,
                            state.pairing().is_strict(),
                            None,
                        );
                        let _ = stream.write_all(&encode_frame(
                            true,
                            OpCode::Text,
                            ack.to_string().as_bytes(),
                            None,
                        ));
                    }
                    Some(true)
                }
            }
        }
        "res" | "call-res" => {
            // 扩展对 daemon 命令的响应：0.4.5 产品扩展发 {type:'res', id, ok, result|error}；
            // TS 扩展发 {type:'call-res'}。id 可能是数字或字符串（normalizeId）→ 两种都要认。
            let id = message.get("id").and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|text| text.parse::<u64>().ok()))
            });
            if let Some(id) = id {
                state.resolve_pending(id, message);
            }
            Some(true)
        }
        "ping" => {
            let _ = stream.write_all(&encode_frame(
                true,
                OpCode::Text,
                json!({"type": "pong"}).to_string().as_bytes(),
                None,
            ));
            Some(true)
        }
        _ => Some(false),
    }
}

/// 构造 hello-ack；`server_proof` 存在时带上（双向认证）。
fn hello_ack_frame(
    instance_id: String,
    server_proof: Option<String>,
    verified: bool,
    strict: bool,
    commit: Option<(String, String)>,
) -> Value {
    let mut ack = json!({
        "type": "hello-ack",
        "instanceId": instance_id,
        "daemonVersion": crate::DAEMON_VERSION,
        "protocol": crate::PROTOCOL_VERSION,
        "capabilities": ["observe", "frames", "dialog", "screenshot", "network", "rules", "video", "recording", "pairing", "unverified", "dom-read"],
        "localAuth": {"state": if verified { "verified" } else { "unpaired" }, "strict": strict},
    });
    if let Some(proof) = server_proof {
        if let Some(object) = ack.as_object_mut() {
            object.insert("serverProof".to_string(), Value::String(proof));
        }
    }
    if let Some((txn, proof)) = commit {
        if let Some(object) = ack.as_object_mut() {
            object.insert(
                "deviceStatus".to_string(),
                Value::String("pending".to_string()),
            );
            object.insert("commitTxn".to_string(), Value::String(txn));
            object.insert("commitProof".to_string(), Value::String(proof));
        }
    }
    ack
}

/// 握手过程中的可变状态（注册 id / 是否已问候 / 认证后的 token）。
struct HandshakeState<'a> {
    registered: &'a mut Option<String>,
    /// 本连接注册产生的句柄；断开时用它区分“当前连接”与“已被重连替换的旧连接”。
    handle: &'a mut Option<Arc<ExtensionHandle>>,
    greeted: &'a mut bool,
    auth_token: &'a mut Option<String>,
}

/// 注册扩展实例并回 hello-ack。
fn register_and_ack(
    state: &DaemonState,
    stream: &mut TcpStream,
    message: &Value,
    handshake: &mut HandshakeState<'_>,
    server_proof: Option<String>,
    verified: bool,
    token: Option<&str>,
) -> Option<bool> {
    // 与 Node 一致：hello 可带 8 位 hex instanceId 作为重连提示；否则现场生成 8 位 hex。
    let instance_id = message
        .get("instanceId")
        .and_then(Value::as_str)
        .filter(|value| value.len() == 8 && value.chars().all(|ch| ch.is_ascii_hexdigit()))
        .map(str::to_string)
        .unwrap_or_else(|| crate::random::random_token_hex()[..8].to_string());
    let browser = message
        .get("browser")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let capabilities: Vec<Value> = message
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .take(32)
                .map(|item| Value::String(item.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let info = json!({
        "instanceId": instance_id,
        "browser": browser,
        "protocol": message.get("protocol").cloned().unwrap_or(json!("2.0")),
        "browserVersion": message.get("browserVersion").cloned().unwrap_or(json!("")),
        "extVersion": message.get("extVersion").cloned().unwrap_or(json!("")),
        "userAgent": message.get("userAgent").cloned().unwrap_or(json!("")),
        "capabilities": capabilities,
        "connectedAt": crate::state::now_ms(),
        // `browsers` / `status.browsers` 的公开视图字段（Node `instancePublicView` 同名字段）：
        // 本机未配对连接如实标 `unpaired`，认证通过后为 `verified`。
        "localAuth": if verified { "verified" } else { "unpaired" },
    });
    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return Some(false),
    };
    let handle = Arc::new(ExtensionHandle::new(instance_id.clone(), info, writer));
    state.register_extension(Arc::clone(&handle));
    *handshake.registered = Some(instance_id.clone());
    *handshake.handle = Some(handle);
    *handshake.greeted = true;
    // 认证通过后记住 token：后续 auth-commit 用它验签
    if let Some(token) = token {
        *handshake.auth_token = Some(token.to_string());
    }
    let commit = token.and_then(|token| state.pairing().pending_commit_for_token(token));
    let ack = hello_ack_frame(
        instance_id,
        server_proof,
        verified,
        state.pairing().is_strict(),
        commit,
    );
    let _ = stream.write_all(&encode_frame(
        true,
        OpCode::Text,
        ack.to_string().as_bytes(),
        None,
    ));
    Some(true)
}

/// 发 `hello-error` 并按 Node 语义关连接。
fn hello_error(stream: &mut TcpStream, code: &str, message: &str, close_code: u16) -> bool {
    let frame = json!({"type": "hello-error", "code": code, "message": message});
    let _ = stream.write_all(&encode_frame(
        true,
        OpCode::Text,
        frame.to_string().as_bytes(),
        None,
    ));
    send_close(stream, close_code, code);
    true
}

fn send_close(stream: &mut TcpStream, code: u16, reason: &str) {
    let _ = stream.write_all(&encode_frame(
        true,
        OpCode::Close,
        &close_payload(Some(code), reason),
        None,
    ));
}
