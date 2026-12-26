// Existing style lints kept as-is to preserve byte-level behavior; gate runs clippy with -D warnings.
#![allow(
    dead_code,
    unused_assignments,
    clippy::collapsible_if,
    clippy::format_in_format_args,
    clippy::if_same_then_else,
    clippy::len_zero,
    clippy::manual_map,
    clippy::needless_borrow,
    clippy::needless_lifetimes,
    clippy::question_mark,
    clippy::redundant_closure,
    clippy::self_assignment,
    clippy::single_element_loop,
    clippy::unnecessary_lazy_evaluations,
    clippy::unnecessary_min_or_max,
    clippy::unnecessary_sort_by,
    clippy::useless_format
)]

//! bb-cli 库：bridge CLI 的参数解析 / `status` / `read` / `click` / 格式化 / JSON 契约输出。
//!
//! ## 职责
//! - [`args`]：全局与命令标志解析（参数错误 → 退出码 2）。
//! - [`target`]：`<ref|selector>` / `--ref` / `--selector` / `--text` / `--stable-ref` 目标解析。
//! - [`control`]：会话/tab/context/observation 控制参数（Node `withControl` 子集）。
//! - [`rpc`]：发现 daemon 并调用一次 RPC（不自动拉起 daemon）。
//! - [`status`]：`status` 子命令（表格 / `{ok,result}` 快路径信封）。
//! - [`read`] / [`click`]：页面字段读取与点击（Node `cmdRead` / `case 'click'` 的核心子集）。
//! - [`output`]：`--json` 的 `bb.cli/1` 信封 + 错误映射（与 Node CLI 逐字段对齐）。
//! - [`format`]：等宽表格 / 中文宽度 / uptime / 本地时间。
//!
//! ## README 注释：已解析但 阶段 1 未实现的选项（显式拒绝，不静默忽略）
//! 这些选项在参数解析阶段**接受**（不会报「未知选项」），执行前统一返回
//! 退出码 2 + `E_UNSUPPORTED_CAPABILITY`，消息为
//! 「选项 --x 尚未在 Rust CLI 实现（阶段 1 进行中）」：
//!
//! - `click`：`--capture` / `--image-x` / `--image-y`（click-point 视觉坐标）、
//!    `--follow`、`--wait-navigation`、`--human`、`--synthetic`、`--trusted`
//! - `read`：`--closed-shadow-text`（Node 走 `shadow.read`）
//! - `read` / `click` 公共控制项：`--session-scope` / `--expect` / `--depends-on` /
//!    `--settle` / `--node-scope` / `--focus` / `--wait-timeout` / `--heal` /
//!    `--accept-dialog`
//!
//! `--human=false` / `--synthetic=false` 这类显式关闭写法不算「使用未实现能力」，
//! 按 Node 的布尔解析语义视为关闭（不拒绝）。
//!
//! ## 约束
//! - `--version` / `--help` 快路径在 `main.rs`：不读文件系统、不联网（启动下限 6.8ms）。
//! - 未实现的子命令明确报「未实现」并以退出码 2 结束，绝不假装成功。
//! - `src/` 单文件 ≤ 400 行。

pub mod arg_contract;
pub mod args;
pub mod firefox_helper;
pub mod click;
pub mod commands;
pub mod control;
pub mod dataurl;
pub mod dry_run;
pub mod entry;
pub mod format;
pub mod help;
pub mod output;
pub mod read;
pub mod remote;
pub mod rpc;
pub mod sha256;
pub mod status;
pub mod target;
pub mod win_spawn;

/// crate 名（阶段 0 起供骨架自检/日志使用）。
pub const CRATE_NAME: &str = "bb-cli";
