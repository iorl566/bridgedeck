//! 列模型表格渲染（`cli/lib/table-views.mjs` 的 Rust 等价实现）。
//!
//! 用于 batch / quota / lease 裁决输出：列宽按显示宽度（中文 2 列）、可指定最大宽度
//! 截断、数字靠右、空值用 `—`、超过 `max_rows` 时追加省略行。

use crate::format::{text_width, truncate_text};

pub struct Col {
    pub header: &'static str,
    pub right: bool,
    pub max_width: usize,
}

impl Col {
    pub fn left(header: &'static str, max_width: usize) -> Self {
        Self {
            header,
            right: false,
            max_width,
        }
    }
    pub fn right(header: &'static str) -> Self {
        Self {
            header,
            right: true,
            max_width: 0,
        }
    }
}

fn pad(text: &str, width: usize, right: bool) -> String {
    let gap = width.saturating_sub(text_width(text));
    if right {
        format!("{}{}", " ".repeat(gap), text)
    } else {
        format!("{}{}", text, " ".repeat(gap))
    }
}

fn cell(text: &str, col: &Col) -> String {
    let raw = if text.is_empty() { "—" } else { text };
    if col.max_width > 0 {
        truncate_text(raw, col.max_width)
    } else {
        raw.to_string()
    }
}

/// 渲染表格；`rows` 的每个元素长度应与 `cols` 一致。
pub fn render(rows: &[Vec<String>], cols: &[Col], empty: &str, max_rows: usize) -> String {
    if rows.is_empty() {
        return empty.to_string();
    }
    let limit = if max_rows > 0 {
        max_rows.min(rows.len())
    } else {
        rows.len()
    };
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            cols.iter()
                .enumerate()
                .map(|(index, col)| cell(row.get(index).map(String::as_str).unwrap_or(""), col))
                .collect()
        })
        .collect();
    let widths: Vec<usize> = cols
        .iter()
        .enumerate()
        .map(|(index, col)| {
            cells.iter().fold(text_width(col.header), |width, row| {
                width.max(text_width(row.get(index).map(String::as_str).unwrap_or("")))
            })
        })
        .collect();
    let render_cells = |row: &[String]| -> String {
        let mut line = String::new();
        for (index, value) in row.iter().enumerate() {
            if index > 0 {
                line.push_str("  ");
            }
            line.push_str(&pad(value, widths[index], cols[index].right));
        }
        line.trim_end().to_string()
    };
    let header: Vec<String> = cols.iter().map(|col| col.header.to_string()).collect();
    let dashes: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    let mut lines = vec![render_cells(&header), render_cells(&dashes)];
    for row in cells.iter().take(limit) {
        lines.push(render_cells(row));
    }
    if limit < cells.len() {
        lines.push(format!(
            "… 还有 {} 行（用 --limit 调整）",
            cells.len() - limit
        ));
    }
    lines.join("\n")
}

/// 键值摘要块：`[label, value]`，缩进两格。
pub fn key_values(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(label, value)| format!("  {label}：{}", if value.is_empty() { "—" } else { value }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 毫秒时长（`formatMillis`）。
pub fn format_millis(ms: f64) -> String {
    let value = if ms.is_finite() && ms > 0.0 { ms } else { 0.0 };
    if value < 1000.0 {
        return format!("{}ms", value.round() as i64);
    }
    if value < 60_000.0 {
        return format!("{:.1}s", value / 1000.0);
    }
    let minutes = (value / 60_000.0).floor() as i64;
    let seconds = ((value % 60_000.0) / 1000.0).round() as i64;
    format!(
        "{minutes}m{}",
        if seconds > 0 {
            format!("{seconds}s")
        } else {
            String::new()
        }
    )
}

/// 百分比文本（0.1234 → 12.3%）。
pub fn format_percent(value: f64, digits: usize) -> String {
    if !value.is_finite() {
        return "—".to_string();
    }
    format!("{:.*}%", digits, value)
}
