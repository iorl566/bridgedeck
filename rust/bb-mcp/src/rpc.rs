//! MCP stdio 传输的 JSON-RPC 2.0 信封层（解码 / 分类 / 应答 / 版本协商）。
//!
//! 与 `mcp/wire.mjs` 一致：错误码、批量数组拒绝、id 校验、`params` 必须是对象、
//! 通知静默、未知 method → -32601、协议版本协商（不认识就回默认版本，不假装支持）。
//!
//! 纯函数、无 IO：不读文件、不写 stdout，便于离线单测。

use serde_json::{json, Value};

/// JSON-RPC 2.0 固定版本串。
pub const JSONRPC_VERSION: &str = "2.0";

/// 标准 JSON-RPC 错误码 + MCP 自定义码（与 `mcp/wire.mjs` 的 `JSONRPC_ERRORS` 同值）。
pub mod code {
    /// 解析失败（非法 JSON）。
    pub const PARSE_ERROR: i64 = -32700;
    /// 非法请求（信封/批量数组/id/params 形状）。
    pub const INVALID_REQUEST: i64 = -32600;
    /// 未知 method。
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// 参数非法。
    pub const INVALID_PARAMS: i64 = -32602;
    /// 服务端错误。
    pub const INTERNAL_ERROR: i64 = -32603;
    /// 资源不存在。
    pub const RESOURCE_NOT_FOUND: i64 = -32002;
    /// 资源暂不可用。
    pub const RESOURCE_UNAVAILABLE: i64 = -32001;
    /// 资源被拒。
    pub const RESOURCE_FORBIDDEN: i64 = -32003;
}

/// 本 server 支持的协议版本（新 → 旧，与 `mcp/wire.mjs` 一致）。
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// 默认协商结果（与 Node 一致：仍是 2024-11-05）。
pub const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// 单行最大字节数（防超大行撑爆内存；与 `WIRE_LIMITS.maxLineBytes` 一致）。
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// id 最大长度（与 `WIRE_LIMITS.maxIdLength` 一致）。
pub const MAX_ID_LENGTH: usize = 128;

/// 通知型方法（没有 id 也必须被接受；有 id 也不回响应）。
pub const NOTIFICATION_METHODS: [&str; 3] = [
    "notifications/initialized",
    "initialized",
    "notifications/cancelled",
];

/// server 声明支持的线上方法（`initialize` 的
/// `experimental["browser-bridge/wire"].methods`；顺序与现有实现一致）。
pub const WIRE_METHODS: [&str; 17] = [
    "initialize",
    "notifications/initialized",
    "initialized",
    "ping",
    "tools/list",
    "tools/call",
    "resources/list",
    "resources/templates/list",
    "resources/read",
    "resources/subscribe",
    "resources/unsubscribe",
    "prompts/list",
    "prompts/get",
    "completion/complete",
    "shutdown",
    "exit",
    "notifications/cancelled",
];

/// 一条 JSON-RPC 请求（`id` 原样保留：string / number / null）。
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// 请求 id（`Value::Null` 表示客户端显式传 `"id": null`）。
    pub id: Value,
    /// 方法名。
    pub method: String,
    /// 参数（缺省时为空对象）。
    pub params: Value,
}

/// 一行 stdio 文本的解码结果。
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    /// 请求：必须回一帧。
    Request(Request),
    /// 通知：绝不回帧。
    Notification {
        /// 方法名。
        method: String,
        /// 参数。
        params: Value,
    },
    /// 本 server 不发送请求；收到响应按噪声忽略。
    Ignore,
    /// 非法信封：回 `rpc_code` 错误帧（id 尽量回填）。
    Invalid {
        /// 回填的 id（`Value::Null` 表示无法回填）。
        id: Value,
        /// JSON-RPC 错误码。
        rpc_code: i64,
        /// 错误消息。
        message: String,
    },
    /// 空行/纯空白：直接忽略（Node 读循环 `if (!line.trim()) return;`）。
    Empty,
}

/// 严格解析 + 分类一行文本（server 读循环的一站式入口）。
pub fn decode_line(text: &str) -> Decoded {
    let line = text.trim();
    if line.is_empty() {
        return Decoded::Empty;
    }
    let bytes = line.len();
    if bytes > MAX_LINE_BYTES {
        return invalid(
            Value::Null,
            code::INVALID_REQUEST,
            format!("Invalid Request: 单行 {bytes} 字节超过上限 {MAX_LINE_BYTES}"),
        );
    }
    let parsed: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(err) => {
            return invalid(
                Value::Null,
                code::PARSE_ERROR,
                format!("Parse error: {err}"),
            )
        }
    };
    classify(parsed)
}

/// 已解析 JSON 值的分类（与 `mcp/wire.mjs: classifyMessage` 一致）。
fn classify(value: Value) -> Decoded {
    if value.is_array() {
        return invalid(
            Value::Null,
            code::INVALID_REQUEST,
            "Invalid Request: 不支持 JSON-RPC batch 数组（逐条发送）".to_string(),
        );
    }
    let Value::Object(object) = value else {
        return invalid(
            Value::Null,
            code::INVALID_REQUEST,
            "Invalid Request: 消息必须是 JSON 对象".to_string(),
        );
    };
    let has_id = object.contains_key("id");
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    if has_id && !valid_id(&id) {
        return invalid(
            Value::Null,
            code::INVALID_REQUEST,
            "Invalid Request: id 必须是字符串/有限数字/null".to_string(),
        );
    }
    // 响应（带 result/error）：本 server 不发请求，按噪声忽略，绝不反回一帧。
    if object.contains_key("result") || object.contains_key("error") {
        return Decoded::Ignore;
    }
    let method = match object.get("method").and_then(Value::as_str) {
        Some(method) if !method.trim().is_empty() => method.to_string(),
        _ => {
            return invalid(
                if has_id { id } else { Value::Null },
                code::INVALID_REQUEST,
                "Invalid Request: 缺少字符串 method".to_string(),
            )
        }
    };
    if let Some(version) = object.get("jsonrpc") {
        if version.as_str() != Some(JSONRPC_VERSION) {
            return invalid(
                if has_id { id } else { Value::Null },
                code::INVALID_REQUEST,
                "Invalid Request: jsonrpc 必须是 \"2.0\"".to_string(),
            );
        }
    }
    let params = match object.get("params") {
        None => json!({}),
        Some(Value::Object(params)) => Value::Object(params.clone()),
        Some(_) => {
            return invalid(
                if has_id { id } else { Value::Null },
                code::INVALID_PARAMS,
                "Invalid params: params 必须是对象".to_string(),
            )
        }
    };
    if NOTIFICATION_METHODS.contains(&method.as_str()) {
        return Decoded::Notification { method, params };
    }
    if !has_id {
        return Decoded::Notification { method, params };
    }
    Decoded::Request(Request { id, method, params })
}

/// id 是否合法：string（1..=128）/ 有限 number / null。
fn valid_id(id: &Value) -> bool {
    match id {
        Value::Null => true,
        Value::Number(number) => number.as_f64().map(f64::is_finite).unwrap_or(false),
        Value::String(text) => {
            let length = text.chars().count();
            length > 0 && length <= MAX_ID_LENGTH
        }
        _ => false,
    }
}

fn invalid(id: Value, rpc_code: i64, message: String) -> Decoded {
    Decoded::Invalid {
        id,
        rpc_code,
        message,
    }
}

/// 成功应答对象（`{"jsonrpc":"2.0","id":…,"result":…}`）。
pub fn result_message(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": JSONRPC_VERSION, "id": id, "result": result})
}

/// 错误应答对象（与 `errorResponse` 一致：id 缺省回 null）。
pub fn error_message(id: &Value, rpc_code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": {"code": rpc_code, "message": message},
    })
}

/// 序列化成一行 newline-delimited JSON（stdout 只放这个）。
pub fn serialize(message: &Value) -> String {
    let mut text = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

/// 协议版本协商结果（与 `negotiateProtocolVersion` 的返回对象一致）。
#[derive(Debug, Clone, PartialEq)]
pub struct Negotiated {
    /// 协商后的版本。
    pub version: &'static str,
    /// 客户端请求的版本（规范化后；缺省/空为 None）。
    pub requested: Option<String>,
    /// 请求的版本是否在支持表里。
    pub supported: bool,
    /// 是否发生了降级（请求了不支持的版本）。
    pub fallback: bool,
    /// 协商原因（机器可读）。
    pub reason: &'static str,
}

/// 协议版本协商：请求的版本支持就原样回，否则回默认版本并标 fallback。
pub fn negotiate(requested: Option<&str>) -> Negotiated {
    let asked = requested
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    if let Some(asked_text) = asked.as_deref() {
        if let Some(version) = SUPPORTED_PROTOCOL_VERSIONS
            .iter()
            .copied()
            .find(|candidate| *candidate == asked_text)
        {
            return Negotiated {
                version,
                requested: Some(asked_text.to_string()),
                supported: true,
                fallback: false,
                reason: "requested-version-supported",
            };
        }
    }
    let omitted = asked.is_none();
    Negotiated {
        version: DEFAULT_PROTOCOL_VERSION,
        fallback: !omitted,
        supported: false,
        requested: asked,
        reason: if omitted {
            "client-omitted-version"
        } else {
            "requested-version-unsupported"
        },
    }
}

/// 协商结果 → initialize 里的 `experimental["browser-bridge/wire"].negotiated`。
pub fn negotiated_json(negotiated: &Negotiated) -> Value {
    json!({
        "version": negotiated.version,
        "requested": negotiated.requested,
        "supported": negotiated.supported,
        "fallback": negotiated.fallback,
        "reason": negotiated.reason,
        "supportedVersions": SUPPORTED_PROTOCOL_VERSIONS,
    })
}

/// 线格式能力快照（initialize 的 `experimental["browser-bridge/wire"]`）。
pub fn wire_snapshot(negotiated: &Negotiated) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "batch": false,
        "batchErrorCode": code::INVALID_REQUEST,
        "methods": WIRE_METHODS,
        "notificationMethods": NOTIFICATION_METHODS,
        "limits": {"maxLineBytes": MAX_LINE_BYTES, "maxIdLength": MAX_ID_LENGTH},
        "protocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
        "defaultProtocolVersion": DEFAULT_PROTOCOL_VERSION,
        "negotiated": negotiated_json(negotiated),
    })
}

#[cfg(test)]
#[path = "rpc_tests.rs"]
mod tests;
