//! `bridge://` 资源 URI 解析、分页查询串与字符分页（`mcp/resources.mjs` 的纯 Rust 移植）。
//!
//! 约束：只接受 `bridge://`；分页查询串只允许 `limit`/`offset`/`cursor`；`offset` 与
//! `cursor` 互斥；单段字符数默认 32768、上限 65536；整段 UTF-8 字节上限 256 KiB。
//! 字符计数与切片按 UTF-16 码元（与 JS `.length` / `.slice` 一致）。

use serde_json::{json, Value};

/// 资源文本 UTF-8 字节上限。
pub const MAX_RESOURCE_BYTES: usize = 256 * 1024;
/// 分页默认单段字符数。
pub const DEFAULT_PAGE_CHARS: usize = 32 * 1024;
/// 分页单段字符数上限。
pub const MAX_PAGE_CHARS: usize = 64 * 1024;

/// 资源错误（`ResourceError`）；`code` 取 `E_NOT_FOUND` / `E_BAD_ARG` / `E_TOO_LARGE`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceError {
    /// 机器可读错误码。
    pub code: &'static str,
    /// 可读错误消息。
    pub message: String,
}

impl ResourceError {
    /// 构造错误。
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// `E_NOT_FOUND`。
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("E_NOT_FOUND", message)
    }

    /// `E_BAD_ARG`。
    pub fn bad_arg(message: impl Into<String>) -> Self {
        Self::new("E_BAD_ARG", message)
    }
}

/// 资源种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    /// 技能主文档。
    SkillMain,
    /// 技能参考文档。
    SkillReference,
    /// 更新状态。
    UpdateState,
    /// 协议摘要。
    ProtocolSummary,
    /// 观察快照。
    Observation,
    /// 调试证据。
    Evidence,
    /// 调试时间线。
    Journal,
}

impl ResourceKind {
    /// 对外 `kind` 字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SkillMain => "skill-main",
            Self::SkillReference => "skill-reference",
            Self::UpdateState => "update-state",
            Self::ProtocolSummary => "protocol-summary",
            Self::Observation => "observation",
            Self::Evidence => "evidence",
            Self::Journal => "journal",
        }
    }

    /// 是否动态资源（内容随工具调用变化）。
    pub fn is_dynamic(self) -> bool {
        matches!(self, Self::Observation | Self::Evidence | Self::Journal)
    }
}

/// 解析后的分页参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paging {
    /// 是否带分页查询串。
    pub paged: bool,
    /// 字符偏移。
    pub offset: usize,
    /// 单段字符数。
    pub limit: usize,
    /// 是否显式传了 limit。
    pub limit_specified: bool,
}

/// 解析后的资源 URI。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedResource {
    /// 原始（trim 后）URI。
    pub raw: String,
    /// 去掉查询串的 base URI。
    pub base_uri: String,
    /// 资源种类。
    pub kind: ResourceKind,
    /// 资源 key（会话 id / 文件名 / `latest`）。
    pub key: Option<String>,
    /// 分页参数。
    pub paging: Paging,
}

/// 把 JSON `params.uri` 转成 JS `String(uri == null ? '' : uri)` 的近似文本。
pub fn uri_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => {
            if let Some(value) = number.as_i64() {
                value.to_string()
            } else if let Some(value) = number.as_u64() {
                value.to_string()
            } else {
                number.as_f64().map(format_js_number).unwrap_or_default()
            }
        }
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => uri_text(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

fn format_js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// 拆分 URI：`raw` / `base` / `base_uri` / 查询串。
pub fn split_uri(uri: &str) -> Result<(String, String, String, String), ResourceError> {
    let raw = uri.trim().to_string();
    let Some(rest) = raw.strip_prefix("bridge://") else {
        return Err(ResourceError::bad_arg(format!(
            "只支持 bridge:// 资源：{raw}"
        )));
    };
    let (base, query) = match rest.find('?') {
        Some(index) => (&rest[..index], &rest[index + 1..]),
        None => (rest, ""),
    };
    if base.is_empty() {
        return Err(ResourceError::not_found(format!(
            "资源 URI 缺少路径：{raw}"
        )));
    }
    Ok((
        raw.clone(),
        base.to_string(),
        format!("bridge://{base}"),
        query.to_string(),
    ))
}

/// 解析分页查询串（`parsePagingQuery`）。
pub fn parse_paging_query(query: &str, uri: &str) -> Result<Paging, ResourceError> {
    let mut values: Vec<(String, String)> = Vec::new();
    if !query.is_empty() {
        for piece in query.split('&') {
            if piece.is_empty() {
                continue;
            }
            let (raw_name, raw_value) = match piece.find('=') {
                Some(index) => (&piece[..index], &piece[index + 1..]),
                None => (piece, ""),
            };
            let name = decode_component(raw_name, uri)?;
            if !matches!(name.as_str(), "limit" | "offset" | "cursor") {
                return Err(ResourceError::bad_arg(format!(
                    "未知资源查询参数 {name}（只支持 limit/offset/cursor）：{uri}"
                )));
            }
            if values.iter().any(|(key, _)| key == &name) {
                return Err(ResourceError::bad_arg(format!(
                    "资源查询参数重复：{name}（{uri}）"
                )));
            }
            let value = decode_component(raw_value, uri)?;
            values.push((name, value));
        }
    }
    let get = |name: &str| {
        values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    if get("offset").is_some() && get("cursor").is_some() {
        return Err(ResourceError::bad_arg(format!(
            "offset 与 cursor 不能同时出现（cursor 是 offset 的别名）：{uri}"
        )));
    }
    let mut limit = DEFAULT_PAGE_CHARS;
    let limit_specified = get("limit").is_some();
    if let Some(text) = get("limit") {
        limit = parse_offset_name("limit", &text, uri)?;
        if limit < 1 || limit > MAX_PAGE_CHARS {
            return Err(ResourceError::bad_arg(format!(
                "limit 必须在 1..{MAX_PAGE_CHARS} 之间，实际 {limit}（{uri}）"
            )));
        }
    }
    let mut offset = 0;
    if let Some(text) = get("cursor") {
        offset = parse_offset_name("cursor", &text, uri)?;
    }
    if let Some(text) = get("offset") {
        offset = parse_offset_name("offset", &text, uri)?;
    }
    Ok(Paging {
        paged: !values.is_empty(),
        offset,
        limit,
        limit_specified,
    })
}

/// 解析资源 URI（`parseResourceUri`）。
pub fn parse_resource_uri(uri: &str) -> Result<ParsedResource, ResourceError> {
    let (raw, base, base_uri, query) = split_uri(uri)?;
    let paging = parse_paging_query(&query, &raw)?;
    let segments: Vec<&str> = base.split('/').collect();
    let head = segments[0];
    match head {
        "skill" => {
            if base == "skill/SKILL.md" {
                return Ok(ParsedResource {
                    raw,
                    base_uri,
                    kind: ResourceKind::SkillMain,
                    key: Some("SKILL.md".to_string()),
                    paging,
                });
            }
            if let Some(rest) = base.strip_prefix("skill/references/") {
                if rest.is_empty() || rest.contains('/') {
                    return Err(ResourceError::bad_arg(format!("技能参考名非法：{raw}")));
                }
                let name = decode_component(rest, &raw)?;
                if !valid_skill_reference_name(&name) {
                    return Err(ResourceError::bad_arg(format!("技能参考名非法：{raw}")));
                }
                return Ok(ParsedResource {
                    raw,
                    base_uri,
                    kind: ResourceKind::SkillReference,
                    key: Some(name),
                    paging,
                });
            }
            Err(ResourceError::not_found(format!("未知技能资源：{raw}")))
        }
        "update" => expect_exact(
            &raw,
            &base,
            "update/state",
            ResourceKind::UpdateState,
            paging,
        ),
        "protocol" => expect_exact(
            &raw,
            &base,
            "protocol/summary",
            ResourceKind::ProtocolSummary,
            paging,
        ),
        "observation" => {
            if segments.len() != 2 || segments[1].is_empty() {
                return Err(ResourceError::not_found(format!(
                    "观察资源需要 /bridge://observation/{{session}}：{raw}"
                )));
            }
            let key = decode_component(segments[1], &raw)?;
            Ok(ParsedResource {
                raw,
                base_uri,
                kind: ResourceKind::Observation,
                key: Some(key),
                paging,
            })
        }
        "debug" => {
            let section = segments.get(1).copied().unwrap_or("");
            if section != "evidence" && section != "journal" {
                return Err(ResourceError::not_found(format!(
                    "未知调试资源：{raw}（支持 debug/evidence/{{session}} 与 debug/journal/{{session}}）"
                )));
            }
            if segments.len() != 3 || segments[2].is_empty() {
                return Err(ResourceError::not_found(format!(
                    "调试资源需要 /bridge://debug/{section}/{{session}}：{raw}"
                )));
            }
            let key = decode_component(segments[2], &raw)?;
            Ok(ParsedResource {
                raw,
                base_uri,
                kind: if section == "evidence" {
                    ResourceKind::Evidence
                } else {
                    ResourceKind::Journal
                },
                key: Some(key),
                paging,
            })
        }
        _ => Err(ResourceError::not_found(format!("未知资源：{raw}"))),
    }
}

fn expect_exact(
    raw: &str,
    base: &str,
    expected: &str,
    kind: ResourceKind,
    paging: Paging,
) -> Result<ParsedResource, ResourceError> {
    if base != expected {
        return Err(ResourceError::not_found(format!(
            "未知资源：{raw}（期望 {expected}）"
        )));
    }
    Ok(ParsedResource {
        raw: raw.to_string(),
        base_uri: format!("bridge://{base}"),
        kind,
        key: None,
        paging,
    })
}

/// 技能参考名规则：`^[a-z0-9._-]+\.md$`（大小写不敏感）。
pub fn valid_skill_reference_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".md").or_else(|| {
        if name.len() >= 3 && name[name.len() - 3..].eq_ignore_ascii_case(".md") {
            Some(&name[..name.len() - 3])
        } else {
            None
        }
    }) else {
        return false;
    };
    !stem.is_empty()
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn parse_offset_name(name: &str, value: &str, uri: &str) -> Result<usize, ResourceError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ResourceError::bad_arg(format!(
            "资源分页参数 {name} 必须是非负整数：{}（{uri}）",
            json_string(value)
        )));
    }
    Ok(value.parse::<usize>().unwrap_or(usize::MAX))
}

/// 百分号解码（`decodeURIComponent`）；非法编码 → `E_BAD_ARG`。
pub fn decode_component(value: &str, uri: &str) -> Result<String, ResourceError> {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(ResourceError::bad_arg(format!(
                    "资源 URI 含非法百分号编码：{uri}"
                )));
            }
            let high = hex_value(bytes[index + 1]);
            let low = hex_value(bytes[index + 2]);
            match (high, low) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    index += 3;
                }
                _ => {
                    return Err(ResourceError::bad_arg(format!(
                        "资源 URI 含非法百分号编码：{uri}"
                    )))
                }
            }
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| ResourceError::bad_arg(format!("资源 URI 含非法百分号编码：{uri}")))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `encodeURIComponent` 的等价实现（用于会话级 URI）。
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// URI 的 `base` 部分（拆分后无查询串）。
pub fn base_uri_of(uri: &str) -> Option<String> {
    split_uri(uri).ok().map(|(_, _, base, _)| base)
}

/// 分页结果（`pageResourceText` 的返回）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagedText {
    /// 实际文本（可能带分页/截断标记）。
    pub text: String,
    /// `_meta` 字段。
    pub meta: Value,
}

/// 按分页参数切段；未带分页参数时退化为整段 + 字节截断。
pub fn page_resource_text(
    text: &str,
    paging: Option<Paging>,
    uri: &str,
) -> Result<PagedText, ResourceError> {
    let total_chars = utf16_len(text);
    let paging = paging.unwrap_or(Paging {
        paged: false,
        offset: 0,
        limit: DEFAULT_PAGE_CHARS,
        limit_specified: false,
    });
    if !paging.paged {
        let clipped = truncate_text(text, uri);
        let truncated = clipped != text;
        return Ok(PagedText {
            text: clipped,
            meta: json!({
                "paged": false,
                "totalChars": total_chars,
                "returnedChars": total_chars,
                "truncatedBytes": truncated,
                "nextCursor": null,
                "nextUri": null,
            }),
        });
    }
    if paging.offset > total_chars {
        return Err(ResourceError::bad_arg(format!(
            "分页 offset {} 超过内容长度 {total_chars}（{uri}）",
            paging.offset
        )));
    }
    let end = total_chars.min(paging.offset.saturating_add(paging.limit));
    let chunk = utf16_slice(text, paging.offset, end);
    let has_more = end < total_chars;
    let next_uri = if has_more {
        let base = split_uri(uri)?.2;
        Some(format!("{base}?limit={}&cursor={end}", paging.limit))
    } else {
        None
    };
    let clipped = truncate_text(&chunk, uri);
    let truncated = clipped != chunk;
    let marker = match &next_uri {
        Some(next) if has_more => format!(
            "\n\n…[paged] 本段字符 {}–{} / {}；续读 {next}",
            paging.offset, end, total_chars
        ),
        _ => String::new(),
    };
    let mut output = clipped;
    output.push_str(&marker);
    Ok(PagedText {
        text: output,
        meta: json!({
            "paged": true,
            "offset": paging.offset,
            "limit": paging.limit,
            "totalChars": total_chars,
            "returnedChars": end - paging.offset,
            "truncatedBytes": truncated,
            "hasMore": has_more,
            "nextCursor": if has_more { Some(end.to_string()) } else { None },
            "nextUri": next_uri,
        }),
    })
}

/// UTF-8 字节截断（超过 256 KiB 时保留可读标记）。
pub fn truncate_text(text: &str, uri: &str) -> String {
    if text.len() <= MAX_RESOURCE_BYTES {
        return text.to_string();
    }
    let mut end = MAX_RESOURCE_BYTES;
    while end > 0 && (text.as_bytes()[end] & 0xc0) == 0x80 {
        end -= 1;
    }
    let clipped = &text[..end];
    format!(
        "{clipped}\n\n…[truncated] resource {uri} 超过 {MAX_RESOURCE_BYTES} 字节，已截断；请用 CLI 读取完整内容。"
    )
}

/// UTF-16 码元长度（JS `.length`）。
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 按 UTF-16 码元切片（JS `.slice(start, end)`；`end` 为排他）。
pub fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = start.min(units.len());
    let end = end.min(units.len());
    if start >= end {
        return String::new();
    }
    String::from_utf16_lossy(&units[start..end])
}

/// JSON 字符串字面量（错误回显）。
pub fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

#[cfg(test)]
#[path = "uri_tests.rs"]
mod tests;
