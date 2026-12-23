//! MCP 列表方法的游标分页原语（`mcp/cursor.mjs` 的纯 Rust 移植）。
//!
//! `resources/list`、`resources/templates/list`、`prompts/list`、`completion/complete`
//! 共用同一套编码/校验/过滤语义：不透明游标 `bb1.<label>.<offset-base36>`、单页上限
//! 默认 50 / 最大 200、越界或畸形游标一律 `E_BAD_ARG`（server 映射 -32602）。

use serde_json::{json, Map, Value};

/// 游标格式前缀（改格式即 bump 版本，旧游标会按 E_BAD_ARG 拒绝）。
pub const CURSOR_VERSION: &str = "bb1";
/// 列表分页默认单页条数。
pub const DEFAULT_LIMIT: usize = 50;
/// 列表分页最大单页条数。
pub const MAX_LIMIT: usize = 200;
/// 游标最大长度。
pub const MAX_CURSOR_LENGTH: usize = 512;

/// 游标/列表分页错误（code 固定 `E_BAD_ARG`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorError {
    /// 机器可读错误码。
    pub code: &'static str,
    /// 可读错误消息。
    pub message: String,
}

impl CursorError {
    fn bad(message: impl Into<String>) -> Self {
        Self {
            code: "E_BAD_ARG",
            message: message.into(),
        }
    }
}

/// 一页结果（`paginateList` 的返回）。
#[derive(Debug, Clone)]
pub struct Page<T> {
    /// 本页条目。
    pub page: Vec<T>,
    /// 过滤后的总条数。
    pub total: usize,
    /// 本页返回条数。
    pub returned: usize,
    /// 起始偏移。
    pub offset: usize,
    /// 单页上限。
    pub limit: usize,
    /// 是否还有下一页。
    pub has_more: bool,
    /// 下一页游标（仅 has_more 时有值）。
    pub next_cursor: Option<String>,
    /// 本次请求传入的游标（缺省为 None）。
    pub cursor: Option<String>,
    /// 分页标签。
    pub label: String,
}

/// 校验分页标签（`^[a-z][a-z0-9-]{0,31}$`）。
pub fn assert_label(label: &str) -> Result<String, CursorError> {
    let bytes = label.as_bytes();
    let ok = !bytes.is_empty()
        && label.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if !ok {
        return Err(CursorError::bad(format!(
            "分页标签非法：{}",
            json_string(label)
        )));
    }
    Ok(label.to_string())
}

/// 归一化单页条数（缺省/空串取 `default_limit`；显式非法一律报错）。
pub fn normalize_limit(
    value: Option<&Value>,
    default_limit: usize,
    max_limit: usize,
) -> Result<usize, CursorError> {
    let Some(value) = value else {
        return Ok(default_limit);
    };
    if value.is_null() {
        return Ok(default_limit);
    }
    if let Some(text) = value.as_str() {
        if text.is_empty() {
            return Ok(default_limit);
        }
    }
    let numeric = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_js_number(text.trim()),
        _ => None,
    };
    let Some(numeric) = numeric else {
        return Err(CursorError::bad(format!(
            "分页 limit 必须是 ≥1 的整数，实际 {}",
            json_string_value(value)
        )));
    };
    if !numeric.is_finite() || numeric.fract() != 0.0 || numeric < 1.0 {
        return Err(CursorError::bad(format!(
            "分页 limit 必须是 ≥1 的整数，实际 {}",
            json_string_value(value)
        )));
    }
    if numeric > max_limit as f64 {
        return Err(CursorError::bad(format!(
            "分页 limit 最大 {max_limit}，实际 {}",
            format_number(numeric)
        )));
    }
    Ok(numeric as usize)
}

/// 编码游标：`bb1.<label>.<offset-base36>`。
pub fn encode_cursor(offset: usize, label: &str) -> Result<String, CursorError> {
    let tag = assert_label(label)?;
    Ok(format!("{CURSOR_VERSION}.{tag}.{}", base36(offset)))
}

/// 解码游标（格式/版本/标签/偏移非法一律 `E_BAD_ARG`）。
pub fn decode_cursor(cursor: &str, label: &str) -> Result<usize, CursorError> {
    let tag = assert_label(label)?;
    if cursor.is_empty() {
        return Err(CursorError::bad("cursor 必须是非空字符串"));
    }
    if cursor.chars().count() > MAX_CURSOR_LENGTH {
        return Err(CursorError::bad(format!(
            "cursor 超长（>{MAX_CURSOR_LENGTH}）"
        )));
    }
    let parts: Vec<&str> = cursor.split('.').collect();
    if parts.len() != 3 {
        return Err(CursorError::bad(format!(
            "cursor 格式非法（应为 {CURSOR_VERSION}.{tag}.<offset>）"
        )));
    }
    if parts[0] != CURSOR_VERSION {
        return Err(CursorError::bad(format!(
            "cursor 版本不匹配（服务端 {CURSOR_VERSION}）"
        )));
    }
    if parts[1] != tag {
        return Err(CursorError::bad(format!(
            "cursor 属于 {} 列表，不能用于 {tag}",
            parts[1]
        )));
    }
    let raw = parts[2];
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
    {
        return Err(CursorError::bad(format!(
            "cursor 偏移非法：{}",
            json_string(raw)
        )));
    }
    let mut offset: u128 = 0;
    for byte in raw.bytes() {
        let digit = if byte.is_ascii_digit() {
            (byte - b'0') as u128
        } else {
            (byte - b'a' + 10) as u128
        };
        offset = offset.saturating_mul(36).saturating_add(digit);
        if offset > i64::MAX as u128 {
            return Err(CursorError::bad(format!(
                "cursor 偏移非法：{}",
                json_string(raw)
            )));
        }
    }
    Ok(offset as usize)
}

/// 对一批行做游标分页（`paginateList`）。
pub fn paginate<T: Clone>(
    items: &[T],
    cursor: Option<&Value>,
    limit: Option<&Value>,
    label: &str,
    default_limit: usize,
    max_limit: usize,
) -> Result<Page<T>, CursorError> {
    let tag = assert_label(label)?;
    let size = normalize_limit(limit, default_limit, max_limit)?;
    let cursor_text = match cursor {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(CursorError::bad("cursor 必须是非空字符串")),
    };
    let offset = match cursor_text.as_deref() {
        Some(text) => decode_cursor(text, &tag)?,
        None => 0,
    };
    let total = items.len();
    let page = if offset >= total {
        Vec::new()
    } else {
        let end = offset.saturating_add(size).min(total);
        items[offset..end].to_vec()
    };
    let next_offset = offset.saturating_add(page.len());
    let has_more = !page.is_empty() && next_offset < total;
    let next_cursor = if has_more {
        Some(encode_cursor(next_offset, &tag)?)
    } else {
        None
    };
    Ok(Page {
        returned: page.len(),
        page,
        total,
        offset,
        limit: size,
        has_more,
        next_cursor,
        cursor: cursor_text,
        label: tag,
    })
}

/// 分页能力快照（initialize 的 `experimental["browser-bridge/list-pagination"]`）。
pub fn cursor_snapshot() -> Value {
    json!({
        "supported": true,
        "version": CURSOR_VERSION,
        "cursorParam": "cursor",
        "limitParam": "limit",
        "defaultLimit": DEFAULT_LIMIT,
        "maxLimit": MAX_LIMIT,
        "maxCursorLength": MAX_CURSOR_LENGTH,
        "methods": ["resources/list", "resources/templates/list", "prompts/list"],
        "opaque": true,
        "labelScoped": true,
    })
}

/// 大小写不敏感的子串匹配（`matchQuery`）；空 query 视为匹配。
pub fn match_query(row: &Value, query: Option<&str>) -> bool {
    let needle = query.unwrap_or("").trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    ["uri", "name", "title", "description"].iter().any(|field| {
        row.get(*field)
            .and_then(Value::as_str)
            .map(|value| value.to_lowercase().contains(&needle))
            .unwrap_or(false)
    })
}

/// 过滤行集合（`filterRows`）：kind/mimeType 精确匹配 + query 子串。
pub fn filter_rows(
    rows: &[Value],
    query: Option<&str>,
    kind: Option<&str>,
    mime_type: Option<&str>,
) -> Vec<Value> {
    let kind_filter = kind.filter(|value| !value.is_empty());
    let mime_filter = mime_type
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase);
    rows.iter()
        .filter(|row| {
            if let Some(expected) = kind_filter {
                let row_kind = row
                    .get("kind")
                    .and_then(Value::as_str)
                    .or_else(|| row.get("type").and_then(Value::as_str))
                    .unwrap_or("");
                if row_kind != expected {
                    return false;
                }
            }
            if let Some(expected) = &mime_filter {
                let row_mime = row
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase();
                if &row_mime != expected {
                    return false;
                }
            }
            match_query(row, query)
        })
        .cloned()
        .collect()
}

/// JS `Number(text)` 的近似（用于 limit 字符串归一化）。
fn parse_js_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|value| value as f64);
    }
    text.parse::<f64>().ok()
}

/// 数字 → JS 字符串（整数不显示小数点）。
fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// base36（小写）。
fn base36(mut value: usize) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_string();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[value % 36]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// JSON 字符串字面量（近似 `JSON.stringify(string)`）。
pub fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
}

/// `JSON.stringify(value)`（用于错误消息里的实参回显）。
pub fn json_string_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

/// 把分页结果包成 `_meta` 里的分页信息（`cursor.mjs` 的 `paging` 形状）。
pub fn paging_meta<T>(page: &Page<T>) -> Value {
    json!({
        "total": page.total,
        "returned": page.returned,
        "offset": page.offset,
        "limit": page.limit,
        "hasMore": page.has_more,
        "nextCursor": page.next_cursor,
        "cursorParam": "cursor",
        "limitParam": "limit",
        "defaultLimit": DEFAULT_LIMIT,
        "maxLimit": MAX_LIMIT,
    })
}

/// 以 Node 插入顺序构造对象（仅测试/文档用；语义比较不看键序）。
pub fn ordered(entries: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    Value::Object(map)
}

#[cfg(test)]
#[path = "cursor_tests.rs"]
mod tests;
