//! 表格/时间格式化：逐行对齐 Node `cli/lib/format.mjs`（等宽表格 + 中文宽度 + 本地时间）。
//!
//! `format_time` 用 Windows `SystemTimeToTzSpecificLocalTime` 取本地时间（含夏令时），
//! 非 Windows 目标回落到 UTC。这里不引入第三方时间库（保持 阶段 1 依赖最小）。

/// 单个字符的显示宽度（中文/全角/emoji 记 2），与 Node `charWidth` 的码位区间一致。
pub fn char_width(character: char) -> usize {
    let code = character as u32;
    let wide = code >= 0x1100
        && (code <= 0x115f
            || (0x2e80..=0xa4cf).contains(&code)
            || (0xac00..=0xd7a3).contains(&code)
            || (0xf900..=0xfaff).contains(&code)
            || (0xfe30..=0xfe4f).contains(&code)
            || (0xff00..=0xff60).contains(&code)
            || (0xffe0..=0xffe6).contains(&code)
            || (0x1f300..=0x1f9ff).contains(&code));
    if wide {
        2
    } else {
        1
    }
}

/// 文本显示宽度。
pub fn text_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// 按显示宽度右补齐（不是字节补空格）。
pub fn pad_end_width(text: &str, width: usize) -> String {
    let mut padded = text.to_string();
    padded.push_str(&" ".repeat(width.saturating_sub(text_width(text))));
    padded
}

/// 截断文本并追加省略号；`max` 按字符计（Node 按 UTF-16 码元计，BMP 场景等价）。
pub fn truncate_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 简单等宽表格（按显示宽度对齐，兼容中文）。
pub fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(column, header)| {
            rows.iter().fold(text_width(header), |width, row| {
                let cell = row.get(column).map(String::as_str).unwrap_or_default();
                width.max(text_width(cell))
            })
        })
        .collect();
    let render_row = |cells: &[String]| -> String {
        let mut line = String::new();
        for (column, width) in widths.iter().enumerate() {
            if column > 0 {
                line.push_str("  ");
            }
            let cell = cells.get(column).map(String::as_str).unwrap_or_default();
            line.push_str(&pad_end_width(cell, *width));
        }
        line.trim_end().to_string()
    };
    let headers_row: Vec<String> = headers.iter().map(|header| (*header).to_string()).collect();
    let separators: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    let mut lines = vec![render_row(&headers_row), render_row(&separators)];
    for row in rows {
        lines.push(render_row(row));
    }
    lines.join("\n")
}

/// 运行时长：`65s` → `1m 5s`；`1d 2h 3m` 这类多级写法与 Node `formatUptime` 一致。
pub fn format_uptime(ms: i64) -> String {
    let total = u64::try_from(ms.max(0) / 1_000).unwrap_or(0);
    let days = total / 86_400;
    let hours = (total % 86_400) / 3_600;
    let minutes = (total % 3_600) / 60;
    let seconds = total % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// 每行加两个空格缩进（与 Node `indent` 一致）。
pub fn indent(text: &str) -> String {
    text.split('\n')
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// epoch 毫秒 → 本地时间 `YYYY-MM-DD HH:MM:SS`；`0` 视为「未提供」用当前时间。
pub fn format_time(ts_ms: i64) -> String {
    let millis = if ts_ms != 0 { ts_ms } else { now_millis() };
    #[cfg(windows)]
    if let Some(parts) = windows_local::to_local(millis) {
        let (year, month, day, hour, minute, second) = parts;
        return format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}");
    }
    let (year, month, day, hour, minute, second) = utc_parts(millis);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// epoch 毫秒 → UTC 的 (年, 月, 日, 时, 分, 秒)。
fn utc_parts(ts_ms: i64) -> (u16, u16, u16, u16, u16, u16) {
    let seconds = ts_ms.div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let time_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = time_of_day / 3_600;
    let minute = (time_of_day % 3_600) / 60;
    let second = time_of_day % 60;
    (
        u16::try_from(year).unwrap_or(1970),
        u16::try_from(month).unwrap_or(1),
        u16::try_from(day).unwrap_or(1),
        u16::try_from(hour).unwrap_or(0),
        u16::try_from(minute).unwrap_or(0),
        u16::try_from(second).unwrap_or(0),
    )
}

/// Howard Hinnant 的 civil_from_days：days since 1970-01-01 → (year, month, day)。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

#[cfg(windows)]
mod windows_local {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[allow(non_snake_case)]
    #[link(name = "kernel32")]
    // SAFETY: kernel32 FFI declarations; signatures mirror the Win32 time-zone conversion API.
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(
            time_zone_information: *const u8,
            universal_time: *const SystemTime,
            local_time: *mut SystemTime,
        ) -> i32;
    }

    /// UTC 时间戳 → 当前时区的本地墙钟时间（夏令时由系统时区库处理）。
    pub fn to_local(ts_ms: i64) -> Option<(u16, u16, u16, u16, u16, u16)> {
        let (year, month, day, hour, minute, second) = super::utc_parts(ts_ms);
        let universal = SystemTime {
            year,
            month,
            day_of_week: 0,
            day,
            hour,
            minute,
            second,
            milliseconds: 0,
        };
        let mut local = SystemTime::default();
        let ok =
            // SAFETY: 两个指针都指向本栈帧内有效的 SYSTEMTIME；时区参数传 NULL 表示当前时区。
            unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &universal, &mut local) };
        if ok == 0 {
            None
        } else {
            Some((
                local.year,
                local.month,
                local.day,
                local.hour,
                local.minute,
                local.second,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_matches_node_formatting() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(65_000), "1m 5s");
        assert_eq!(format_uptime(3_600_000), "1h 0m");
        assert_eq!(format_uptime(90_061_000), "1d 1h 1m");
    }

    #[test]
    fn table_pads_by_display_width() {
        let table = render_table(&["a", "中文"], &[vec!["1".to_string(), "值".to_string()]]);
        assert_eq!(table, "a  中文\n-  ----\n1  值");
    }

    #[test]
    fn truncation_appends_ellipsis() {
        assert_eq!(truncate_text("abcdef", 3), "ab…");
        assert_eq!(truncate_text("abc", 3), "abc");
    }

    #[test]
    fn format_time_epoch_is_deterministic_in_utc_fallback() {
        // 2026-01-02T03:04:05Z：本地时区不同只影响时区偏移，不改变格式形状。
        let text = format_time(1_767_323_045_000);
        assert_eq!(text.len(), 19, "{text}");
        assert!(text.starts_with("2026-01-0"), "{text}");
    }
}
