//! 命令分派层：把 133 个 CLI 命令按**组**拆成独立模块，每组一个目录、一个 owner。
//!
//! 背景（round 13 实测）：Rust CLI 只实现了 status/read/click 三个命令，而命令面实测有
//! **133 个**（`protocol/cli-commands.full.json`，由 `tools/probe-commands.mjs` 以真实行为枚举）。
//! 补齐需要并行作业，所以接口约定为：
//!
//! - 每个组模块目录暴露 `pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>>`；
//! - `None` = 不是本组的命令（继续问下一组）；`Some(Ok(code))` = 已处理；`Some(Err)` = 参数错误；
//! - 分组之间**互不引用**，共享逻辑放 [`common`]；
//! - `main.rs` 只在 status/read/click 之后追加一次 `commands::dispatch`。
//!
//! 这样多个 owner 可以并行改不同目录，不会在 `main.rs` / `lib.rs` 上产生写冲突。

pub mod browser;
pub mod common;
pub mod debug;

pub mod flows;
pub mod input;
pub mod input_extra;
pub mod inspect;
pub mod media;
pub mod nav;
pub mod recipe;
pub mod session;
pub mod state_ops;
pub mod wait;

use crate::args::{ArgError, Args};

/// 按组顺序尝试分派。返回 `None` 表示没有任何组认领该命令（由 `main.rs` 报"未实现"）。
pub fn dispatch(args: &Args) -> Option<Result<i32, ArgError>> {
    // 顺序无关正确性（各组只看自己的命令名）；按"高频 → 低频"排列便于早返回。
    nav::dispatch(args)
        .or_else(|| browser::dispatch(args))
        .or_else(|| input::dispatch(args))
        .or_else(|| input_extra::dispatch(args))
        .or_else(|| inspect::dispatch(args))
        .or_else(|| wait::dispatch(args))
        .or_else(|| session::dispatch(args))
        .or_else(|| state_ops::dispatch(args))
        .or_else(|| media::dispatch(args))
        .or_else(|| flows::dispatch(args))
}
