//! 本地视频操作：探测、remux、裁剪、分段、合并。
//!
//! 语义与 Node CLI 的 `video info|trim|split|merge` 与保存路径的 faststart remux
//! 一致：只处理主视频轨（音频/字幕轨丢弃）、不重编码、样本载荷原样复制；
//! 时间戳/时长的可见结果（含编辑列表导致的前导空段与绝对时间线）保持一致。

use crate::error::MediaError;
use crate::mux::{mux, TrackSpec, WriteSample};
use crate::num::{js_number, js_round};
use crate::reader::{parse, primary_video_track, ParsedFile, Track};

/// `video info` 的返回字段（`path` 由 CLI 补）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeInfo {
    pub bytes: u64,
    pub codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: f64,
    pub packets: u64,
    pub keyframes: u64,
    pub first_timestamp: Option<f64>,
    pub last_timestamp: Option<f64>,
}

/// faststart 重封装结果。
#[derive(Debug, Clone)]
pub struct Remuxed {
    pub bytes: Vec<u8>,
    pub packets: usize,
    pub codec: String,
    pub input_bytes: usize,
}

/// `video trim` 结果。
#[derive(Debug, Clone)]
pub struct Trimmed {
    pub bytes: Vec<u8>,
    pub packets: usize,
    pub codec: String,
}

/// 一个分段。
#[derive(Debug, Clone)]
pub struct SplitPart {
    pub bytes: Vec<u8>,
    pub packets: usize,
    pub start: f64,
    pub end: f64,
    pub codec: Option<String>,
}

/// `video split` 结果（`path` 由 CLI 按 `--out-dir` 拼出）。
#[derive(Debug, Clone)]
pub struct SplitResult {
    pub parts: Vec<SplitPart>,
}

/// `video merge` 结果。
#[derive(Debug, Clone)]
pub struct Merged {
    pub bytes: Vec<u8>,
    pub packets: u64,
    pub codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Node 逐包累加的偏移终值（可能存在浮点尾差，保持同口径）。
    pub duration: f64,
    pub inputs: usize,
}

fn no_video() -> MediaError {
    MediaError::new("输入不是可识别的 MP4 视频")
}

fn no_video_with_path(path: &str) -> MediaError {
    MediaError::new(format!("输入不是可识别的 MP4 视频：{path}"))
}

fn packets<'a>(track: &Track, bytes: &'a [u8]) -> Vec<WriteSample<'a>> {
    let timescale = track.timescale as f64;
    track
        .samples
        .iter()
        .map(|sample| {
            let start = sample.offset as usize;
            let end = start + sample.size as usize;
            WriteSample {
                data: &bytes[start..end],
                timestamp: (sample.pts - track.edit_offset) as f64 / timescale,
                duration: sample.duration as f64 / timescale,
                key: sample.key,
            }
        })
        .collect()
}

fn track_included_in_duration(track: &Track) -> bool {
    match track.handler.as_str() {
        "vide" => !track.sample_entry.is_empty(),
        "soun" => true,
        _ => false,
    }
}

/// `input.computeDuration()`：所有可识别轨道里「展示顺序最后一个包」的结束时间
/// 四舍五入到轨道时标后的最大值；没有轨道时为 0。
fn compute_duration(file: &ParsedFile) -> f64 {
    let mut maximum = 0.0f64;
    for track in &file.tracks {
        if !track_included_in_duration(track) || track.samples.is_empty() {
            continue;
        }
        let some_last = track
            .samples
            .iter()
            .enumerate()
            .max_by(|(left_index, left), (right_index, right)| {
                left.pts.cmp(&right.pts).then(left_index.cmp(right_index))
            })
            .map(|(_, sample)| sample);
        let Some(last) = some_last else {
            continue;
        };
        let timescale = track.timescale as f64;
        let timestamp = (last.pts - track.edit_offset) as f64 / timescale;
        let duration = last.duration as f64 / timescale;
        let value = js_round((timestamp + duration) * timescale) / timescale;
        if value > maximum {
            maximum = value;
        }
    }
    maximum
}

/// 探测主视频轨的容器元数据（`video info`）。
pub fn probe(bytes: &[u8]) -> Result<ProbeInfo, MediaError> {
    let file = parse(bytes)?;
    let track = primary_video_track(&file).ok_or_else(no_video)?;
    let duration_seconds = compute_duration(&file);
    let codec = track.codec.clone();
    let width = if codec.is_some() && track.coded_width > 0 {
        Some(track.coded_width)
    } else {
        None
    };
    let height = if codec.is_some() && track.coded_height > 0 {
        Some(track.coded_height)
    } else {
        None
    };
    let packets = track.samples.len() as u64;
    let keyframes = track.samples.iter().filter(|sample| sample.key).count() as u64;
    let timescale = track.timescale as f64;
    let first_timestamp = track
        .samples
        .first()
        .map(|sample| (sample.pts - track.edit_offset) as f64 / timescale);
    let last_timestamp = track.samples.last().map(|sample| {
        (sample.pts - track.edit_offset) as f64 / timescale + sample.duration as f64 / timescale
    });
    Ok(ProbeInfo {
        bytes: bytes.len() as u64,
        codec,
        width,
        height,
        duration: js_round(duration_seconds * 1000.0) / 1000.0,
        packets,
        keyframes,
        first_timestamp,
        last_timestamp,
    })
}

/// fMP4 → faststart 的 packet 级重封装。
///
/// `Ok(None)` 对应 Node 侧返回 `null` 的情形：没有主视频轨、读不到编码名、没有视频帧。
/// 解析失败/包序非法返回 `Err`（CLI 作为 `remuxError` 回退原始字节）。
pub fn remux(input: &[u8]) -> Result<Option<Remuxed>, MediaError> {
    let file = parse(input)?;
    let Some(track) = primary_video_track(&file) else {
        return Ok(None);
    };
    let Some(codec) = track.codec.clone() else {
        return Ok(None);
    };
    let samples = packets(track, input);
    if samples.is_empty() {
        return Ok(None);
    }
    let out = mux(&TrackSpec {
        sample_entry: &track.sample_entry,
        coded_width: track.coded_width,
        coded_height: track.coded_height,
        codec: Some(codec.as_str()),
        samples: &samples,
    })?;
    if out.is_empty() {
        return Ok(None);
    }
    Ok(Some(Remuxed {
        bytes: out,
        packets: samples.len(),
        codec,
        input_bytes: input.len(),
    }))
}

/// 按展示时间范围裁剪（`start <= timestamp + duration` 且 `timestamp < end`）。
///
/// 首个选中的包不是关键帧时与 Node 一样失败（`First packet must be a key packet.`）；
/// 输出保留原始绝对时间线（通过前导空 edit 保留起始偏移）。
pub fn trim(input: &[u8], start_sec: f64, end_sec: Option<f64>) -> Result<Trimmed, MediaError> {
    let file = parse(input)?;
    let track = primary_video_track(&file).ok_or_else(no_video)?;
    let Some(codec) = track.codec.clone() else {
        return Err(MediaError::new("无法读取视频编码"));
    };
    let all = packets(track, input);
    let mut selected: Vec<WriteSample<'_>> = Vec::new();
    for packet in all {
        if packet.timestamp + packet.duration <= start_sec {
            continue;
        }
        if let Some(end) = end_sec {
            if packet.timestamp >= end {
                break;
            }
        }
        selected.push(packet);
    }
    if selected.is_empty() {
        return Err(MediaError::new("指定时间范围内没有视频帧"));
    }
    let out = mux(&TrackSpec {
        sample_entry: &track.sample_entry,
        coded_width: track.coded_width,
        coded_height: track.coded_height,
        codec: Some(codec.as_str()),
        samples: &selected,
    })?;
    Ok(Trimmed {
        bytes: out,
        packets: selected.len(),
        codec,
    })
}

/// 按关键帧均分成 `--parts` 段（最多 10 段；关键帧不足时输出段数可能少于请求值）。
pub fn split(input: &[u8], parts: i64) -> Result<SplitResult, MediaError> {
    let file = parse(input)?;
    let track = primary_video_track(&file).ok_or_else(no_video)?;
    let codec = track.codec.clone();
    let all = packets(track, input);
    if all.is_empty() {
        return Err(MediaError::new("输入没有视频帧"));
    }
    let key_indices: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, packet)| packet.key)
        .map(|(index, _)| index)
        .collect();
    let wanted = parts.max(2).min(10) as usize;
    let mut groups: Vec<(usize, usize)> = Vec::new();
    if key_indices.len() <= 1 {
        groups.push((0, all.len()));
    } else {
        let count = wanted.min(key_indices.len());
        for index in 0..count {
            let start = key_indices[index * key_indices.len() / count];
            let end = if index == count - 1 {
                all.len()
            } else {
                key_indices[(index + 1) * key_indices.len() / count]
            };
            if end > start {
                groups.push((start, end));
            }
        }
    }
    let mut result = Vec::with_capacity(groups.len());
    for (start, end) in groups {
        let chunk = &all[start..end];
        let out = mux(&TrackSpec {
            sample_entry: &track.sample_entry,
            coded_width: track.coded_width,
            coded_height: track.coded_height,
            codec: codec.as_deref(),
            samples: chunk,
        })?;
        let last = chunk.last().expect("分组非空");
        result.push(SplitPart {
            bytes: out,
            packets: chunk.len(),
            start: chunk[0].timestamp,
            end: last.timestamp + last.duration,
            codec: codec.clone(),
        });
    }
    Ok(SplitResult { parts: result })
}

fn codec_label(codec: &Option<String>) -> String {
    codec.clone().unwrap_or_else(|| "null".to_string())
}

fn dimension_label(value: Option<u32>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "null".to_string())
}

/// 按输入顺序拼接（兼容编码与展示分辨率；只保留第一条输入的 sample entry）。
///
/// 注意：时间偏移与 Node 侧逐包累加完全一致——`offset` 在每个包后更新为
/// `shifted.timestamp + shifted.duration`，因此同一输入内后续包也会被继续后移。
/// 这是 Node 侧当前行为，审计报告里作为已知差异记录。
pub fn merge(inputs: &[(&str, &[u8])]) -> Result<Merged, MediaError> {
    if inputs.len() < 2 {
        return Err(MediaError::new("合并至少需要两个 MP4 文件"));
    }
    let (first_path, first_bytes) = inputs[0];
    let first_file = parse(first_bytes)?;
    let first_track =
        primary_video_track(&first_file).ok_or_else(|| no_video_with_path(first_path))?;
    let codec = first_track.codec.clone();
    let width = if first_track.display_width > 0 {
        Some(first_track.display_width)
    } else {
        None
    };
    let height = if first_track.display_height > 0 {
        Some(first_track.display_height)
    } else {
        None
    };
    let sample_entry = first_track.sample_entry.clone();
    let coded_width = first_track.coded_width;
    let coded_height = first_track.coded_height;

    let mut all: Vec<WriteSample<'_>> = Vec::new();
    let mut offset = 0.0f64;

    let first_packets = packets(first_track, first_bytes);
    for packet in &first_packets {
        let timestamp = packet.timestamp + offset;
        let end = timestamp + packet.duration;
        all.push(WriteSample {
            data: packet.data,
            timestamp,
            duration: packet.duration,
            key: packet.key,
        });
        offset = offset.max(end);
    }

    for (path, bytes) in &inputs[1..] {
        let file = parse(bytes)?;
        let track = primary_video_track(&file).ok_or_else(|| no_video_with_path(path))?;
        if track.codec != codec {
            return Err(MediaError::new(format!(
                "合并文件的编码不一致：{} != {}",
                codec_label(&codec),
                codec_label(&track.codec)
            )));
        }
        let current_width = if track.display_width > 0 {
            Some(track.display_width)
        } else {
            width
        };
        let current_height = if track.display_height > 0 {
            Some(track.display_height)
        } else {
            height
        };
        if let (Some(expected_width), Some(expected_height)) = (width, height) {
            if current_width != Some(expected_width) || current_height != Some(expected_height) {
                return Err(MediaError::new(format!(
                    "合并文件的分辨率不一致：{}x{} != {}x{}",
                    dimension_label(width),
                    dimension_label(height),
                    dimension_label(current_width),
                    dimension_label(current_height)
                )));
            }
        }
        let file_packets = packets(track, bytes);
        for packet in &file_packets {
            let timestamp = packet.timestamp + offset;
            let end = timestamp + packet.duration;
            all.push(WriteSample {
                data: packet.data,
                timestamp,
                duration: packet.duration,
                key: packet.key,
            });
            offset = offset.max(end);
        }
    }

    if all.is_empty() {
        return Err(MediaError::new("输入没有视频帧"));
    }
    let out = mux(&TrackSpec {
        sample_entry: &sample_entry,
        coded_width,
        coded_height,
        codec: codec.as_deref(),
        samples: &all,
    })?;
    Ok(Merged {
        bytes: out,
        packets: all.len() as u64,
        codec,
        width,
        height,
        duration: offset,
        inputs: inputs.len(),
    })
}

/// 给调用方（如测试/工具）使用的 JS 数值格式化入口。
pub fn format_seconds(value: f64) -> String {
    js_number(value)
}
