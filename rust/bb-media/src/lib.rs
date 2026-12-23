// Existing style lints kept as-is to preserve byte-level behavior; gate runs clippy with -D warnings.
#![allow(clippy::manual_clamp, clippy::needless_range_loop)]

//! `bb-media`：BridgeDeck 本地视频/MP4 的 packet 级操作。
//!
//! 目标：在不解码、不重编码的前提下，用 Rust 完成 `video info/trim/split/merge`
//! 以及 `video save` 的 fMP4 → faststart 重封装；输出样本载荷、展示时间戳、时长与
//! 关键帧标记与 Node CLI 保持一致，字节布局差异记录在
//! `.ref/rust-port/audit/video-mp4.md`。
//!
//! # 范围
//!
//! - 只处理**主视频轨**；音频、字幕与额外视频轨不复制（与 Node 当前行为一致）。
//! - 支持 H.264（`avc1`/`avc3`）、HEVC（`hvc1`/`hev1`）、VP8/VP9、AV1、ProRes 的
//!   sample entry 原样透传；不解析 SPS/PPS，也不做解码。
//! - 读取渐进式与分片（`moof`/`mdat`）MP4；写出统一为 moov 前置的渐进式 MP4。
//! - 不处理加密轨（`encv` 等）的 sample entry 解密。
//!
//! # 已知差异
//!
//! - `merge` 的时间偏移按 Node 逐包累加的语义复刻（同一输入内的后续包也继续后移），
//!   因此输出时间戳与“首尾相接”的直觉不同；这是 Node 侧当前行为，修 Node 时需要
//!   同步改这里。
//! - 分片输入的 B 帧跨片段时长、SPS 像素宽高比（`pasp` 之外的 SPS SAR）以及
//!   `getPrimaryVideoTrack` 的音频配对排序未实现，详见审计报告。
//! - `stsd` 原样复制来源 sample entry（Node 会按 decoder config 重建）；`ftyp`
//!   品牌、`hdlr` 名字、`udta`/`btrt`/`cslg` 之外的辅助盒与 Node 不完全相同。

pub mod error;
pub mod mux;
pub mod num;
pub mod ops;
pub mod reader;

pub use error::MediaError;
pub use ops::{
    merge, probe, remux, split, trim, Merged, ProbeInfo, Remuxed, SplitPart, SplitResult, Trimmed,
};
