//! bb-audit：审计 JSONL 写入（Phase 3 / P3.2）。
//!
//! ## 职责
//! 把每次 `/rpc` 请求的**元数据**（方法、耗时、业务结论、错误码）追加写入
//! `<BB_HOME>/audit/YYYY-MM-DD.jsonl`，每行一条 JSON，与 Node daemon 的
//! `audit()`（`daemon/server.mjs`）逐字段对齐。
//!
//! ## 与 Node 的契约（lead 用真实 Node daemon 实测冻结）
//! - 文件名日期用 **UTC** 日期：Node 写的是
//!    `new Date().toISOString().slice(0, 10)`，而 `toISOString()` 本身就是 UTC。
//!    因此这里用 UTC 日期是**零差异**的选择，也不需要 chrono / 本地时区数据库
//!    （Windows 上的时区偏移在没有第三方库时无法可靠取得）。
//! - 行格式（无 BOM、LF 结尾、字段顺序与 Node 相同）：
//! - 成功：`{"id":"mx4aal5i-1","ts":1796104582038,"method":"status","ok":true,"durationMs":3}`
//! - 失败：`{"id":"mx4aatvh-1","ts":1796104593341,"method":"navigate","ok":false,"durationMs":1,"code":"E_BAD_ARG"}`
//! - `id = base36(ts) + "-" + 进程内递增序号`（序号从 1 开始）。
//! - 成功**不带** `code`；业务失败必带 `code`。
//!
//! ## 序号语义（明确选择）
//! 与 Node 的 `auditSeq` 一致：序号是**进程内**计数器，[`AuditLog::open`] 不读取历史
//! 文件，从 1 开始；daemon 重启后同一天文件里的序号会重新从 1 开始（Node 同样如此）。
//! 这比"续接文件行数"更贴近 Node 行为；代价是重启后同一天内 `id` 可能重复，因此
//! `id` 不应当作跨进程主键使用（Node 的实现同样如此）。
//!
//! ## 线程安全与失败策略
//! [`AuditLog`] 内部用 `Mutex` 串行化"取序号 + 追加写"，`&self` 可被多线程共享；
//! 写入失败返回 [`AuditError`] 而**绝不 panic**——审计失败不能拖垮请求路径。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// 审计子目录名（`<BB_HOME>/audit`，与 Node 一致）。
pub const AUDIT_DIR_NAME: &str = "audit";

/// 一毫秒对应的常数（epoch 毫秒 -> 天的整除）。
pub const MILLIS_PER_DAY: u64 = 86_400_000;

/// 一次请求的业务结论（决定行里的 `ok` 与可选 `code`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditOutcome<'a> {
    /// 业务成功：`ok:true`，不写 `code`。
    Ok,
    /// 业务失败：`ok:false`，写 `code`（与 Node `error.code || 'E_INTERNAL'` 同口径）。
    Failed { code: &'a str },
}

/// 审计写入错误（**只用于上报，不影响业务响应**）。
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    #[error("无法创建审计目录 {path}：{detail}")]
    Dir { path: String, detail: String },
    #[error("无法写入审计文件 {path}：{detail}")]
    Write { path: String, detail: String },
}

/// 时钟：返回 epoch 毫秒（单测注入固定时间，不依赖真实系统时间）。
type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

/// 审计 JSONL 写入器；`&self` 线程安全。
pub struct AuditLog {
    dir: PathBuf,
    clock: Clock,
    state: Mutex<SeqState>,
}

#[derive(Debug, Default)]
struct SeqState {
    /// 进程内序号，从 1 开始（Node `auditSeq` 同语义）。
    seq: u64,
}

/// 单行审计记录；字段顺序与 Node `audit()` 构造的对象一致。
#[derive(serde::Serialize)]
struct AuditRow<'a> {
    id: String,
    ts: u64,
    method: &'a str,
    ok: bool,
    #[serde(rename = "durationMs")]
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

impl AuditLog {
    /// 打开 `<home>/audit/`（不存在则创建），使用系统时钟。
    pub fn open(home: &Path) -> Result<Self, AuditError> {
        Self::with_clock(home, system_clock_ms)
    }

    /// 打开审计目录并注入时钟；`clock` 返回 epoch 毫秒。
    ///
    /// 单测用它固定时间/制造日期滚动——**不要在单测里依赖真实系统时间**。
    pub fn with_clock<F>(home: &Path, clock: F) -> Result<Self, AuditError>
    where
        F: Fn() -> u64 + Send + Sync + 'static,
    {
        let dir = audit_dir(home);
        std::fs::create_dir_all(&dir).map_err(|err| AuditError::Dir {
            path: dir.display().to_string(),
            detail: err.to_string(),
        })?;
        Ok(Self {
            dir,
            clock: Box::new(clock),
            state: Mutex::new(SeqState::default()),
        })
    }

    /// 审计目录（`<home>/audit`）。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 追加一条审计记录；成功返回 `Ok(())`，失败返回 [`AuditError`]（**不 panic**）。
    ///
    /// 整个函数持有内部锁：序号顺序 == 文件行顺序（并发时也不会交错）。
    pub fn record(
        &self,
        method: &str,
        outcome: AuditOutcome<'_>,
        duration_ms: u64,
    ) -> Result<(), AuditError> {
        let mut state = self.lock_state();
        let ts = (self.clock)();
        state.seq += 1;
        let seq = state.seq;
        let path = self.dir.join(format!("{}.jsonl", utc_date(ts)));
        let (ok, code) = match outcome {
            AuditOutcome::Ok => (true, None),
            AuditOutcome::Failed { code } => (false, Some(code)),
        };
        let row = AuditRow {
            id: format!("{}-{seq}", base36(ts)),
            ts,
            method,
            ok,
            duration_ms,
            code,
        };
        let mut line = serde_json::to_vec(&row).map_err(|err| AuditError::Write {
            path: path.display().to_string(),
            detail: format!("序列化审计行失败：{err}"),
        })?;
        line.push(b'\n');
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|err| AuditError::Write {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
        file.write_all(&line).map_err(|err| AuditError::Write {
            path: path.display().to_string(),
            detail: err.to_string(),
        })
    }

    /// 锁中毒也不 panic：审计只是旁路日志，继续用内部状态。
    fn lock_state(&self) -> MutexGuard<'_, SeqState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// 审计目录：`<home>/audit`。
pub fn audit_dir(home: &Path) -> PathBuf {
    home.join(AUDIT_DIR_NAME)
}

impl std::fmt::Debug for AuditLog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 只暴露目录；时钟/序号不进 Debug（避免测试输出噪音）。
        formatter
            .debug_struct("AuditLog")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// epoch 毫秒 -> `YYYY-MM-DD`（**UTC**；与 Node `toISOString().slice(0, 10)` 同口径）。
pub fn utc_date(ts_ms: u64) -> String {
    let (year, month, day) = civil_from_days((ts_ms / MILLIS_PER_DAY) as i64);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `u64` -> base36 小写（Node `Number.prototype.toString(36)` 同算法）。
pub fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_string();
    }
    let mut out = Vec::with_capacity(13);
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    // 只由上面的 ASCII 数字表组成，UTF-8 永远合法。
    String::from_utf8(out).expect("base36 只含 ASCII 字符")
}

/// Howard Hinnant `civil_from_days`：自 1970-01-01 起的天数 -> (年, 月, 日)。
///
/// 纯整数运算，不依赖 chrono；覆盖整个可用 `u64` 毫秒范围（约公元 58 万年）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153; // [0, 11]
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// 系统时钟（epoch 毫秒）；时钟回拨/早于 epoch 时按 0 处理。
fn system_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}
