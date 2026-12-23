//! resources 列表索引层（`mcp/resource-index.mjs` 的纯 Rust 移植）：
//! 种类判定 / 排序 / 过滤 / 分页 / 分布统计。

use serde_json::{json, Map, Value};

use crate::cursor::{filter_rows, paginate, CursorError};

/// 资源种类（`INDEX_KINDS`）。
pub const KINDS: [&str; 8] = [
    "skill-main",
    "skill-reference",
    "update-state",
    "protocol-summary",
    "observation",
    "evidence",
    "journal",
    "unknown",
];

/// 动态资源种类。
pub const DYNAMIC_KINDS: [&str; 3] = ["observation", "evidence", "journal"];

/// 排序方式白名单。
pub const SORT_MODES: [&str; 4] = ["catalog", "kind", "uri", "priority"];

/// 默认优先级权重（`KIND_PRIORITY`）。
pub fn kind_priority(kind: &str) -> f64 {
    match kind {
        "observation" => 0.9,
        "skill-main" => 0.8,
        "skill-reference" | "evidence" | "journal" => 0.7,
        "protocol-summary" => 0.6,
        "update-state" => 0.4,
        _ => 0.1,
    }
}

/// 从 URI 派生资源种类（只看形状，不信任行内字段）。
pub fn resource_kind_of(uri: &str) -> &'static str {
    let Some(rest) = uri.strip_prefix("bridge://") else {
        return "unknown";
    };
    let rest = rest.split('?').next().unwrap_or("");
    let segments: Vec<&str> = rest.split('/').collect();
    let host = segments.first().copied().unwrap_or("");
    match host {
        "skill" => {
            if segments.len() == 2 && segments[1] == "SKILL.md" {
                "skill-main"
            } else if segments.len() == 3
                && segments[1] == "references"
                && segments[2].len() >= 3
                && segments[2][segments[2].len() - 3..].eq_ignore_ascii_case(".md")
            {
                "skill-reference"
            } else {
                "unknown"
            }
        }
        "update" => {
            if segments.get(1) == Some(&"state") {
                "update-state"
            } else {
                "unknown"
            }
        }
        "protocol" => {
            if segments.get(1) == Some(&"summary") {
                "protocol-summary"
            } else {
                "unknown"
            }
        }
        "observation" => {
            if segments.len() == 2 && !segments[1].is_empty() {
                "observation"
            } else {
                "unknown"
            }
        }
        "debug" => {
            if segments.len() == 3 && segments[1] == "evidence" && !segments[2].is_empty() {
                "evidence"
            } else if segments.len() == 3 && segments[1] == "journal" && !segments[2].is_empty() {
                "journal"
            } else {
                "unknown"
            }
        }
        _ => "unknown",
    }
}

/// 行优先级：行内 `annotations.priority` 优先，其次按 kind 权重。
pub fn resource_priority_of(row: &Value) -> f64 {
    if let Some(priority) = row
        .get("annotations")
        .and_then(|annotations| annotations.get("priority"))
        .and_then(Value::as_f64)
    {
        return priority;
    }
    let uri = row.get("uri").and_then(Value::as_str).unwrap_or("");
    kind_priority(resource_kind_of(uri))
}

/// 给行补充 `kind` / `dynamic` 字段。
pub fn decorate_row(row: &Value) -> Value {
    let uri = row.get("uri").and_then(Value::as_str).unwrap_or("");
    let kind = resource_kind_of(uri);
    let mut map = match row {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    map.insert("kind".to_string(), Value::String(kind.to_string()));
    map.insert(
        "dynamic".to_string(),
        Value::Bool(DYNAMIC_KINDS.contains(&kind)),
    );
    Value::Object(map)
}

/// 按方式排序（`catalog` 保持入参顺序）。
pub fn sort_rows(rows: &[Value], sort: &str) -> Result<Vec<Value>, CursorError> {
    let mode = normalize_sort(sort)?;
    let mut list: Vec<Value> = rows.to_vec();
    let uri_of = |row: &Value| {
        row.get("uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    match mode {
        "catalog" => {}
        "kind" => list.sort_by(|a, b| {
            resource_kind_of(&uri_of(a))
                .cmp(resource_kind_of(&uri_of(b)))
                .then_with(|| uri_of(a).cmp(&uri_of(b)))
        }),
        "uri" => list.sort_by_key(uri_of),
        _ => list.sort_by(|a, b| {
            resource_priority_of(b)
                .partial_cmp(&resource_priority_of(a))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| uri_of(a).cmp(&uri_of(b)))
        }),
    }
    Ok(list)
}

/// 校验排序方式；非法 → `E_BAD_ARG`。
pub fn normalize_sort(sort: &str) -> Result<&'static str, CursorError> {
    match sort {
        "" => Ok("catalog"),
        "catalog" => Ok("catalog"),
        "kind" => Ok("kind"),
        "uri" => Ok("uri"),
        "priority" => Ok("priority"),
        other => Err(CursorError {
            code: "E_BAD_ARG",
            message: format!(
                "resources 排序方式必须是 catalog|kind|uri|priority，实际 {}",
                serde_json::to_string(other).unwrap_or_else(|_| "\"\"".to_string())
            ),
        }),
    }
}

fn count_by(rows: &[Value], key: impl Fn(&Value) -> String) -> Map<String, Value> {
    let mut counts = Map::new();
    for row in rows {
        let key = key(row);
        let current = counts.get(&key).and_then(Value::as_u64).unwrap_or(0);
        counts.insert(key, Value::from(current + 1));
    }
    counts
}

/// 一致的索引摘要（`summarizeResources`）。
pub fn summarize(rows: &[Value]) -> Value {
    let dynamic = rows
        .iter()
        .filter(|row| {
            DYNAMIC_KINDS.contains(&resource_kind_of(
                row.get("uri").and_then(Value::as_str).unwrap_or(""),
            ))
        })
        .count();
    let by_kind = count_by(rows, |row| {
        resource_kind_of(row.get("uri").and_then(Value::as_str).unwrap_or("")).to_string()
    });
    let by_mime = count_by(rows, |row| {
        row.get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string()
    });
    let unknown: Vec<Value> = rows
        .iter()
        .filter(|row| {
            resource_kind_of(row.get("uri").and_then(Value::as_str).unwrap_or("")) == "unknown"
        })
        .map(|row| row.get("uri").cloned().unwrap_or(Value::Null))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut duplicates = Vec::new();
    for row in rows {
        let uri = row
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !seen.insert(uri.clone()) {
            duplicates.push(Value::String(uri));
        }
    }
    json!({
        "total": rows.len(),
        "byKind": Value::Object(by_kind),
        "byMime": Value::Object(by_mime),
        "dynamic": dynamic,
        "static": rows.len() - dynamic,
        "unknown": unknown,
        "duplicates": duplicates,
    })
}

/// 一次完成“过滤 → 排序 → 分页”的 resources/list 处理（`queryResources`）。
pub struct QueryResult {
    /// 过滤后的摘要。
    pub summary: Value,
    /// 实际页。
    pub page: Vec<Value>,
    /// 分页信息。
    pub paged: Value,
    /// 过滤后的条数。
    pub filtered: usize,
    /// 排序方式。
    pub sort: String,
}

/// 处理 resources/list 的行集合。
pub fn query_resources(
    rows: &[Value],
    cursor: Option<&Value>,
    limit: Option<&Value>,
    query: Option<&str>,
    kind: Option<&str>,
    mime_type: Option<&str>,
    sort: &str,
    label: &str,
) -> Result<QueryResult, CursorError> {
    let mode = normalize_sort(sort)?;
    let has_filter = query.map(|text| !text.trim().is_empty()).unwrap_or(false)
        || kind.map(|text| !text.is_empty()).unwrap_or(false)
        || mime_type.map(|text| !text.is_empty()).unwrap_or(false);
    let has_paging = limit.map(|value| !value.is_null()).unwrap_or(false)
        || cursor
            .map(|value| !value.is_null() && value.as_str() != Some(""))
            .unwrap_or(false);
    if !has_filter && !has_paging && mode == "catalog" {
        let total = rows.len();
        return Ok(QueryResult {
            summary: summarize(rows),
            page: rows.to_vec(),
            paged: json!({
                "total": total,
                "returned": total,
                "offset": 0,
                "limit": total,
                "hasMore": false,
                "nextCursor": null,
                "label": label,
                "defaulted": true,
            }),
            filtered: total,
            sort: mode.to_string(),
        });
    }
    let decorated: Vec<Value> = rows.iter().map(decorate_row).collect();
    let filtered = if has_filter {
        filter_rows(&decorated, query, kind, mime_type)
    } else {
        decorated
    };
    let ordered = sort_rows(&filtered, mode)?;
    let page = paginate(&ordered, cursor, limit, label, 50, 200)?;
    let summary = summarize(&ordered);
    let filtered_count = ordered.len();
    Ok(QueryResult {
        summary,
        page: page.page.clone(),
        paged: json!({
            "page": Value::Array(page.page.clone()),
            "total": page.total,
            "returned": page.returned,
            "offset": page.offset,
            "limit": page.limit,
            "hasMore": page.has_more,
            "nextCursor": page.next_cursor,
            "cursor": page.cursor,
            "label": page.label,
        }),
        filtered: filtered_count,
        sort: mode.to_string(),
    })
}

/// 资源种类分布（`resourceKindOf` 的对外查询）。
pub fn kinds_priority_table() -> Value {
    let mut map = Map::new();
    for kind in KINDS {
        if kind == "unknown"
            || kind == "skill-main"
            || kind == "skill-reference"
            || kind == "update-state"
            || kind == "protocol-summary"
            || kind == "observation"
            || kind == "evidence"
            || kind == "journal"
        {
            map.insert(kind.to_string(), json!(kind_priority(kind)));
        }
    }
    Value::Object(map)
}

/// 索引能力快照（`resourceIndexSnapshot`）。
pub fn index_snapshot(templates: usize) -> Value {
    json!({
        "kinds": KINDS,
        "dynamicKinds": DYNAMIC_KINDS,
        "staticKinds": ["skill-main", "skill-reference", "update-state", "protocol-summary"],
        "sortModes": SORT_MODES,
        "kindPriority": {
            "observation": 0.9,
            "skill-main": 0.8,
            "skill-reference": 0.7,
            "evidence": 0.7,
            "journal": 0.7,
            "protocol-summary": 0.6,
            "update-state": 0.4,
            "unknown": 0.1
        },
        "templates": templates,
        "defaultSort": "catalog",
        "uriScheme": "bridge://",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_derivation_matches_uri_shapes() {
        assert_eq!(resource_kind_of("bridge://skill/SKILL.md"), "skill-main");
        assert_eq!(
            resource_kind_of("bridge://skill/references/environment.md"),
            "skill-reference"
        );
        assert_eq!(resource_kind_of("bridge://update/state"), "update-state");
        assert_eq!(
            resource_kind_of("bridge://protocol/summary"),
            "protocol-summary"
        );
        assert_eq!(resource_kind_of("bridge://observation/s1"), "observation");
        assert_eq!(resource_kind_of("bridge://debug/evidence/s1"), "evidence");
        assert_eq!(resource_kind_of("bridge://debug/journal/s1"), "journal");
        assert_eq!(resource_kind_of("bridge://nope"), "unknown");
        assert_eq!(resource_kind_of("http://x/y"), "unknown");
        assert_eq!(
            resource_kind_of("bridge://observation/latest?limit=1"),
            "observation"
        );
    }

    #[test]
    fn sort_modes_are_stable() {
        let rows = vec![
            json!({"uri": "bridge://skill/SKILL.md", "annotations": {"priority": 0.8}}),
            json!({"uri": "bridge://observation/latest", "annotations": {"priority": 0.9}}),
            json!({"uri": "bridge://update/state", "annotations": {"priority": 0.4}}),
        ];
        assert_eq!(
            sort_rows(&rows, "catalog").unwrap()[0]["uri"],
            "bridge://skill/SKILL.md"
        );
        assert_eq!(
            sort_rows(&rows, "uri").unwrap()[0]["uri"],
            "bridge://observation/latest"
        );
        assert_eq!(
            sort_rows(&rows, "priority").unwrap()[0]["uri"],
            "bridge://observation/latest"
        );
        assert_eq!(
            sort_rows(&rows, "kind").unwrap()[0]["uri"],
            "bridge://observation/latest"
        );
        assert!(sort_rows(&rows, "nope").is_err());
    }

    #[test]
    fn index_snapshot_shape() {
        let snap = index_snapshot(4);
        assert_eq!(snap["templates"], 4);
        assert_eq!(snap["defaultSort"], "catalog");
        assert_eq!(snap["uriScheme"], "bridge://");
        assert_eq!(snap["sortModes"].as_array().unwrap().len(), 4);
        assert_eq!(snap["kinds"].as_array().unwrap().len(), 8);
    }
}
