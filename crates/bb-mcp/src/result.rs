//! MCP `tools/call` 的结果包装（与 `mcp/server.mjs` 的 `toolResult()` 同形状）。
//!
//! 成功：`{content:[{type:"text",text:<pretty JSON>}], isError:false, _meta:{tier,timeoutMs,elapsedMs}}`
//! 失败：`{content:[{type:"text",text:<code>: <message>…}], isError:true,
//! _meta:{tier, errorCode, elapsedMs, error:<结构化记录>}}`
//! 未知工具 / 参数校验失败：与 Node 一样回 `isError:true` 的 result（不是 JSON-RPC error）。
//!
//! 注意：`content[].text` 用 2 空格缩进（对齐 `JSON.stringify(payload, null, 2)`）；对象键序按
//! serde_json 的字典序，Node 保留插入序 —— 语义相同、字节序不同（已知差异）。

use serde_json::{json, Value};

use crate::args::ArgError;
use crate::error::{envelope, Failure};
use crate::tools::Tool;

/// 工具结果的 `content[0].text`：2 空格缩进的 JSON（对齐 Node `JSON.stringify(x, null, 2)`）。
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_string())
}

/// 未知工具：`isError:true`，文本与 Node 逐字一致（不含 `_meta`）。
pub fn unknown_tool(name: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("未知工具：{name}")}],
        "isError": true,
    })
}

/// 成功结果：daemon 结果原样包成 JSON 文本 + 分档/耗时元数据。
pub fn success(tool: &Tool, payload: &Value, elapsed_ms: u64) -> Value {
    json!({
        "content": [{"type": "text", "text": pretty(payload)}],
        "isError": false,
        "_meta": {
            "browser-bridge/tier": tool.tier_json(),
            "browser-bridge/timeoutMs": tool.timeout_ms(),
            "browser-bridge/elapsedMs": elapsed_ms,
        },
    })
}

/// 入参校验失败：与 Node 同文本/同 `_meta`（`validation` 清单 + 首个错误码）。
pub fn validation_failure(tool: &Tool, errors: &[ArgError]) -> Value {
    let text = crate::args::format_errors(errors);
    let first_code = errors
        .first()
        .map(|error| error.code)
        .unwrap_or(crate::args::codes::UNEXPECTED);
    let validation: Vec<Value> = errors.iter().map(ArgError::to_json).collect();
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": true,
        "_meta": {
            "browser-bridge/tier": tool.tier_json(),
            "browser-bridge/validation": validation,
            "browser-bridge/errorCode": first_code,
            "browser-bridge/recovery": crate::recovery::plan_for(first_code, Some(&tool.name)),
        },
    })
}

/// daemon/传输失败：`<code>: <message>`（+ 下一步）+ 结构化错误记录。
pub fn failure(failure: &Failure, tool: &Tool, elapsed_ms: u64) -> Value {
    let tier = tool.tier_json();
    let envelope = envelope(failure, &tool.name, &tier, elapsed_ms);
    json!({
        "content": [{"type": "text", "text": envelope.text}],
        "isError": true,
        "_meta": {
            "browser-bridge/tier": tier,
            "browser-bridge/errorCode": failure.normalized_code(),
            "browser-bridge/elapsedMs": elapsed_ms,
            "browser-bridge/error": envelope.record,
            "browser-bridge/recovery": crate::recovery::plan_for(failure.normalized_code(), Some(&tool.name)),
        },
    })
}

#[cfg(test)]
#[path = "result_tests.rs"]
mod tests;
