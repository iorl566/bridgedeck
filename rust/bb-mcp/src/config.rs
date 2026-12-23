//! 运行时配置：从环境变量解析 home、技能目录、快照持久化、订阅/进度/审批开关。
//!
//! 解析口径与 `mcp/snapshot*.mjs`、`mcp/subscriptions.mjs`、`mcp/progress.mjs`、
//! `mcp/approval-*.mjs` 一致：非法值回退默认，收紧类上限只能变小、不能放大。

use std::path::{Path, PathBuf};

use bb_client::discovery;

use crate::persist::SnapshotLimits;
use crate::subscriptions::SubscriptionLimits;

/// 进度通知默认单次上限（与 `tools` 分档里的 stream 档一致）。
pub const PROGRESS_MAX_NOTIFICATIONS: u64 = 240;

/// 进程级运行时配置。
#[derive(Debug, Clone)]
pub struct Runtime {
    /// 状态目录（`BB_HOME` 或 `~/.browser-bridge`）。
    pub home: PathBuf,
    /// 技能文档目录（`skill/`）。
    pub skill_dir: PathBuf,
    /// 快照持久化目录。
    pub snapshot_dir: PathBuf,
    /// 快照持久化上限。
    pub snapshot_limits: SnapshotLimits,
    /// 快照持久化是否开启（`BB_MCP_SNAPSHOT=off` 关闭写入）。
    pub snapshot_enabled: bool,
    /// 订阅上限与开关。
    pub subscription_limits: SubscriptionLimits,
    /// 进度通知单次上限（`BB_MCP_PROGRESS_MAX` 收紧后）。
    pub progress_max_notifications: u64,
    /// 进度通知是否开启（`BB_MCP_PROGRESS=off` 关闭）。
    pub progress_enabled: bool,
    /// 审批哈希链账本是否开启（`BB_MCP_APPROVAL_AUDIT=off` 关闭）。
    pub approval_audit_enabled: bool,
    /// 原始 `BB_MCP_APPROVAL`（用于 `envEnforced`/`envDisabled` 声明）。
    pub approval_value: Option<String>,
}

impl Runtime {
    /// 从进程环境解析。
    pub fn from_env() -> Self {
        Self {
            home: discovery::resolve_home(),
            skill_dir: resolve_skill_dir(),
            snapshot_dir: resolve_snapshot_dir(&discovery::resolve_home()),
            snapshot_limits: SnapshotLimits::from_env(),
            snapshot_enabled: !snapshots_disabled(env_value("BB_MCP_SNAPSHOT").as_deref()),
            subscription_limits: SubscriptionLimits::from_env(),
            progress_max_notifications: progress_max_notifications(
                env_value("BB_MCP_PROGRESS_MAX").as_deref(),
            ),
            progress_enabled: !progress_disabled(env_value("BB_MCP_PROGRESS").as_deref()),
            approval_audit_enabled: !approval_audit_disabled(
                env_value("BB_MCP_APPROVAL_AUDIT").as_deref(),
            ),
            approval_value: env_value("BB_MCP_APPROVAL"),
        }
    }

    /// 指定 home 的运行时（单测/自测用；其余字段按默认值）。
    pub fn for_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let home = if home.is_absolute() {
            home
        } else {
            std::env::current_dir()
                .map(|dir| dir.join(&home))
                .unwrap_or(home)
        };
        Self {
            skill_dir: resolve_skill_dir(),
            snapshot_dir: home.join("mcp-snapshots"),
            snapshot_limits: SnapshotLimits::default(),
            snapshot_enabled: true,
            subscription_limits: SubscriptionLimits::default(),
            progress_max_notifications: PROGRESS_MAX_NOTIFICATIONS,
            progress_enabled: true,
            approval_audit_enabled: true,
            approval_value: None,
            home,
        }
    }

    /// 测试用：指定 home 且关闭磁盘持久化（不读写任何用户目录）。
    pub fn for_tests(home: impl Into<PathBuf>) -> Self {
        let mut runtime = Self::for_home(home);
        runtime.snapshot_enabled = false;
        runtime
    }

    /// `update-state.json` 路径。
    pub fn update_state_file(&self) -> PathBuf {
        self.home.join("update-state.json")
    }
}

/// 读取一个环境变量（缺失/空白返回 `None`）。
pub fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// 快照持久化是否被显式关闭（off/0/false/disabled）。
pub fn snapshots_disabled(value: Option<&str>) -> bool {
    matches!(
        value.unwrap_or("").trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false" | "disabled"
    )
}

/// 订阅推送是否被显式关闭。
pub fn subscription_disabled(value: Option<&str>) -> bool {
    matches!(
        value.unwrap_or("").trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false" | "disabled"
    )
}

/// 进度通知是否被显式关闭。
pub fn progress_disabled(value: Option<&str>) -> bool {
    matches!(
        value.unwrap_or("").trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false" | "disabled"
    )
}

/// 审批账本是否被显式关闭。
pub fn approval_audit_disabled(value: Option<&str>) -> bool {
    matches!(
        value.unwrap_or("").trim().to_ascii_lowercase().as_str(),
        "off" | "0" | "false" | "disabled"
    )
}

/// 正整数解析（与 Node `positiveInt` 一致：非法/0/负数回退）。
pub fn positive_int(value: Option<&str>, fallback: u64) -> u64 {
    let text = value.unwrap_or("").trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return fallback;
    }
    text.parse::<u64>()
        .ok()
        .filter(|number| *number > 0)
        .unwrap_or(fallback)
}

/// `BB_MCP_PROGRESS_MAX` → 单次进度通知上限（只能收紧）。
pub fn progress_max_notifications(value: Option<&str>) -> u64 {
    let parsed = positive_int(value, PROGRESS_MAX_NOTIFICATIONS);
    parsed.min(PROGRESS_MAX_NOTIFICATIONS)
}

/// 快照目录：`BB_MCP_SNAPSHOT_DIR` 优先，否则 `home/mcp-snapshots`。
pub fn resolve_snapshot_dir(home: &Path) -> PathBuf {
    if let Some(configured) = env_value("BB_MCP_SNAPSHOT_DIR") {
        return absolute_path(Path::new(&configured));
    }
    home.join("mcp-snapshots")
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// 技能文档目录：优先可执行文件旁的仓库布局，其次当前工作目录，最后 `skill/`。
pub fn resolve_skill_dir() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // rust/target/{debug,release}/<exe> → 仓库根 skill/
            candidates.push(dir.join("..").join("..").join("..").join("skill"));
            candidates.push(dir.join("..").join("..").join("skill"));
            candidates.push(dir.join("skill"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("skill"));
    }
    for candidate in &candidates {
        if candidate.join("SKILL.md").is_file() {
            return normalize(candidate);
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from("skill"))
}

fn normalize(path: &Path) -> PathBuf {
    path.components().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positive_int_parses_and_falls_back() {
        assert_eq!(positive_int(Some("10"), 240), 10);
        assert_eq!(positive_int(Some(" 5 "), 240), 5);
        assert_eq!(positive_int(Some("0"), 240), 240);
        assert_eq!(positive_int(Some("-1"), 240), 240);
        assert_eq!(positive_int(Some("abc"), 240), 240);
        assert_eq!(positive_int(None, 240), 240);
    }

    #[test]
    fn progress_max_only_tightens() {
        assert_eq!(progress_max_notifications(Some("10")), 10);
        assert_eq!(progress_max_notifications(Some("1000")), 240);
        assert_eq!(progress_max_notifications(None), 240);
    }

    #[test]
    fn switches_accept_documented_off_values() {
        for value in ["off", "0", "false", "disabled", "OFF"] {
            assert!(snapshots_disabled(Some(value)));
            assert!(subscription_disabled(Some(value)));
            assert!(progress_disabled(Some(value)));
            assert!(approval_audit_disabled(Some(value)));
        }
        assert!(!snapshots_disabled(None));
        assert!(!snapshots_disabled(Some("on")));
    }

    #[test]
    fn runtime_for_home_uses_given_directory() {
        let runtime = Runtime::for_home("target-test-home");
        assert!(runtime.home.ends_with("target-test-home"));
        assert_eq!(runtime.snapshot_dir, runtime.home.join("mcp-snapshots"));
        assert!(runtime.snapshot_enabled);
        assert_eq!(runtime.progress_max_notifications, 240);
    }
}
