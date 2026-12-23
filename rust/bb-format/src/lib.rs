//! Pure Rust port of the formatting helpers in `cli/lib/format.mjs`.

use chrono::{Datelike, Local, TimeZone, Timelike, Utc};
use chrono_tz::Tz;

pub fn probe_time(ts_ms: i64) -> String {
    let utc = Utc.timestamp_millis_opt(ts_ms).single().unwrap();
    let tz: Tz = "Asia/Shanghai".parse().unwrap();
    let local = utc.with_timezone(&tz);
    let local_system = Local.timestamp_millis_opt(ts_ms).single().unwrap();
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02} / {} / {}",
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute(),
        local.second(),
        local_system.format("%Y-%m-%d %H:%M:%S"),
        local.offset()
    )
}

pub fn probe_fixed(x: f64) -> String {
    let mut buffer = ryu_js::Buffer::new();
    buffer.format_to_fixed(x, 1).to_string()
}
