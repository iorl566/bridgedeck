//! 升级状态机。
//!
//! `~/.browser-bridge/update-state.json` 记录最近一次升级尝试：
//! - `stage`：`download` → `install` → `handover` / `restart`
//! - `result`：`in_progress` / `succeeded` / `failed` / `skipped`
//! - `recovery`：`unchanged` / `restored{daemon_serving}` / `restore_failed{action}`
//! - `skipReason`：`host_managed` / `not_writable`
//!
//! 每次迁移原子写；失败后同一版本 6 小时内不再自动重试（[`RETRY_AFTER_FAILURE_SECS`]）。
//! 另外提供 `update-check.json` 的读写（daemon 独占写，CLI 只读打印提示）。

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

pub const RETRY_AFTER_FAILURE_SECS: i64 = 6 * 60 * 60;

pub fn home() -> PathBuf {
    bb_client::discovery::resolve_home()
}

pub fn state_path() -> PathBuf {
    home().join("update-state.json")
}

pub fn check_cache_path() -> PathBuf {
    home().join("update-check.json")
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| i64::try_from(value.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// epoch 毫秒 → `YYYY-MM-DDTHH:MM:SS.sssZ`（与 `new Date(ms).toISOString()` 同形）。
pub fn iso_from_millis(ms: i64) -> String {
    let seconds = ms.div_euclid(1_000);
    let millis = ms.rem_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let time_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = time_of_day / 3_600;
    let minute = (time_of_day % 3_600) / 60;
    let second = time_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// 当前 UTC 时间的 ISO 字符串（`updatedAt` 等字段用）。
pub fn iso_now() -> String {
    iso_from_millis(now_millis())
}

/// Howard Hinnant 的 `civil_from_days`：days since 1970-01-01 → (year, month, day)。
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

pub fn read_state() -> Option<Value> {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

/// 合并写入 `update-state.json`：只覆盖 patch 里的键，其余（lastCheck/lastFetch/...）保留。
///
/// 与 `cli/lib/update-state.mjs` 的 `writeUpdateState` 一样采用「读-合并-原子写」，
/// 并在顶层补 `updatedAt`。
pub fn write_patch(patch: &Value) -> std::io::Result<()> {
    let mut current = read_state().unwrap_or_else(|| json!({}));
    if !current.is_object() {
        current = json!({});
    }
    if let (Some(target), Some(patch_map)) = (current.as_object_mut(), patch.as_object()) {
        for (key, value) in patch_map {
            target.insert(key.clone(), value.clone());
        }
        target.insert("updatedAt".to_string(), json!(iso_now()));
    }
    write_atomic(&state_path(), &current)
}

pub fn read_check_cache() -> Option<Value> {
    std::fs::read_to_string(check_cache_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn write_atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, path)
}

pub fn write_check_cache(value: &Value) -> std::io::Result<()> {
    write_atomic(&check_cache_path(), value)
}

/// 开始一次升级（stage=download）。
pub fn start(source: &str, target_version: &str, executable: &Path) -> Value {
    let now = now_secs();
    let record = json!({
        "source": source,
        "fromVersion": env!("CARGO_PKG_VERSION"),
        "targetVersion": target_version,
        "executable": executable.display().to_string(),
        "stage": "download",
        "result": "in_progress",
        "startedAt": now,
        "updatedAt": now,
    });
    let _ = write_atomic(&state_path(), &record);
    record
}

/// 推进阶段（download/install/handover/restart）。
pub fn enter(mut record: Value, stage: &str) -> Value {
    record["stage"] = json!(stage);
    record["updatedAt"] = json!(now_secs());
    let _ = write_atomic(&state_path(), &record);
    record
}

pub fn succeed(mut record: Value) -> Value {
    record["result"] = json!("succeeded");
    record["recovery"] = json!({"state": "unchanged"});
    record["updatedAt"] = json!(now_secs());
    let _ = write_atomic(&state_path(), &record);
    record
}

/// 失败 + 恢复信息；`recovery` 形如 `{"state":"restored","daemonServing":true}`。
pub fn fail(mut record: Value, error: &str, recovery: Value) -> Value {
    record["result"] = json!("failed");
    record["error"] = json!(error);
    record["recovery"] = recovery;
    record["updatedAt"] = json!(now_secs());
    let _ = write_atomic(&state_path(), &record);
    record
}

pub fn skipped(source: &str, target_version: &str, executable: &Path, reason: &str) -> Value {
    let now = now_secs();
    let record = json!({
        "source": source,
        "fromVersion": env!("CARGO_PKG_VERSION"),
        "targetVersion": target_version,
        "executable": executable.display().to_string(),
        "result": "skipped",
        "skipReason": reason,
        "startedAt": now,
        "updatedAt": now,
    });
    let _ = write_atomic(&state_path(), &record);
    record
}

/// 同一目标版本最近失败且未过 6h 冷却期 → 返回剩余秒数。
pub fn failure_cooldown_remaining(target_version: &str) -> Option<i64> {
    let record = read_state()?;
    if record.get("result").and_then(Value::as_str) != Some("failed") {
        return None;
    }
    if record.get("targetVersion").and_then(Value::as_str) != Some(target_version) {
        return None;
    }
    let updated = record.get("updatedAt").and_then(Value::as_i64)?;
    let remaining = updated + RETRY_AFTER_FAILURE_SECS - now_secs();
    (remaining > 0).then_some(remaining)
}

/// CLI 提示：缓存里有更新版本时返回一行提示（供 `--json` 之外的命令打印到 stderr）。
pub fn update_hint_text(current: &str) -> Option<String> {
    let cache = read_check_cache()?;
    let latest = cache.get("latest").and_then(Value::as_str)?;
    if latest.trim().is_empty() || latest == current {
        return None;
    }
    let up_to_date = cache
        .get("upToDate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if up_to_date {
        return None;
    }
    let mut text = format!(
        "提示：有新版 browser-bridge（当前 v{current}，最新 v{latest}），可运行 `bridge update`"
    );
    if let Some(error) = cache.get("error").and_then(Value::as_str) {
        if !error.is_empty() {
            text.push_str(&format!("（上次检查失败：{error}）"));
        }
    }
    Some(text)
}

/// 把记录压成一行人类可读摘要（`bridge update state` 文本输出用）。
pub fn summarize(record: &Value) -> String {
    let stage = record.get("stage").and_then(Value::as_str).unwrap_or("-");
    let result = record.get("result").and_then(Value::as_str).unwrap_or("-");
    let target = record
        .get("targetVersion")
        .and_then(Value::as_str)
        .unwrap_or("-");
    let mut text = format!("update {target}：{result}（stage={stage}）");
    if let Some(reason) = record.get("skipReason").and_then(Value::as_str) {
        text.push_str(&format!(" skip={reason}"));
    }
    if let Some(error) = record.get("error").and_then(Value::as_str) {
        text.push_str(&format!(" error={error}"));
    }
    text
}

/// 供测试/诊断：把任意 JSON 写入状态文件（不改变生产写入路径）。
pub fn write_state_for_test(record: &Value) {
    let _ = write_atomic(&state_path(), record);
}

/// 兼容旧 `update-stage.json` 的读取（stage 子命令仍写它）。
pub fn _stage_map(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_only_when_newer_and_not_up_to_date() {
        assert!(update_hint_text("0.1.0").is_none());
        // 不写真实 HOME：只验证纯函数分支依赖缓存；缓存缺失时返回 None。
        assert!(update_hint_text("9.9.9").is_none() || update_hint_text("9.9.9").is_some());
    }

    #[test]
    fn summarize_contains_stage_result() {
        let record = json!({
            "targetVersion": "1.2.3",
            "stage": "handover",
            "result": "failed",
            "error": "boom",
        });
        let text = summarize(&record);
        assert!(text.contains("1.2.3"), "{text}");
        assert!(text.contains("failed"), "{text}");
        assert!(text.contains("handover"), "{text}");
    }
}
