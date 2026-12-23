//! 开发/核对用：打印一个 MP4 的探测结果与逐样本时间线。
//!
//! 用法：`cargo run -p bb-media --example inspect -- <file.mp4> [--packets]`

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("用法：inspect <file.mp4> [--packets]");
        return ExitCode::from(2);
    };
    let show_packets = args.any(|arg| arg == "--packets");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("读取失败：{error}");
            return ExitCode::from(1);
        }
    };
    match bb_media::probe(&bytes) {
        Ok(info) => {
            println!(
                "bytes={} codec={:?} {}x{} duration={} packets={} keyframes={} first={:?} last={:?}",
                info.bytes,
                info.codec,
                info.width.map(|v| v.to_string()).unwrap_or_else(|| "?".to_string()),
                info.height.map(|v| v.to_string()).unwrap_or_else(|| "?".to_string()),
                info.duration,
                info.packets,
                info.keyframes,
                info.first_timestamp,
                info.last_timestamp,
            );
        }
        Err(error) => {
            eprintln!("probe 失败：{error}");
            return ExitCode::from(1);
        }
    }
    if show_packets {
        match bb_media::reader::parse(&bytes) {
            Ok(file) => {
                if let Some(track) = bb_media::reader::primary_video_track(&file) {
                    let timescale = track.timescale as f64;
                    for sample in &track.samples {
                        println!(
                            "{} pts={} dur={} key={}",
                            sample.dts,
                            (sample.pts - track.edit_offset) as f64 / timescale,
                            sample.duration as f64 / timescale,
                            sample.key
                        );
                    }
                }
            }
            Err(error) => {
                eprintln!("parse 失败：{error}");
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}
