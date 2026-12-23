//! 单视频轨 faststart MP4 写出器（moov 前置，`ftyp + moov + mdat`）。
//!
//! 时间线逐项复刻 Node CLI 写出器的可观察行为：
//! - 视频轨/影片时标都是 57600；
//! - 样本按加入顺序（解码顺序）写入；每个关键帧开启一个处理批次，批次内按展示
//!   时间戳排序得到解码时间戳；`stts` 由相邻解码时间差（最后一个样本用真实时长）
//!   游程编码，`ctts` 为 `round((pts-dts)*57600)` 的游程编码；
//! - `startTimestampOffset = 第一批次的最小展示时间戳`；所有样本平移后写入，
//!   偏移非零时写 `elst`（正偏移=前导空 edit + 完整 media，负偏移=裁掉负时间段）；
//! - 分块规则：当前块内展示时间跨过 0.5s 就开新块；块内样本按加入顺序连续存放；
//! - `stss` 仅在存在非关键帧时写出；
//! - 大文件使用 `co64` / 64 位 `mdat`。
//!
//! 字节布局（`ftyp` 品牌、`hdlr` 名字、省略 `udta`/`btrt`）与 Node 不同，
//! 但样本载荷、展示时间戳、时长、关键帧标记一致；差异记录在审计报告里。

use std::ops::Range;

use crate::error::MediaError;
use crate::num::js_number;
use crate::num::js_round;

/// 写出的媒体时标（影片与视频轨共用）。
pub const GLOBAL_TIMESCALE: u32 = 57_600;
/// 分块门槛（秒）。
const MIN_CHUNK_DURATION: f64 = 0.5;

/// 一个待写出的样本：载荷 + 展示时间戳（秒）+ 时长（秒）+ 关键帧标记。
#[derive(Debug, Clone)]
pub struct WriteSample<'a> {
    pub data: &'a [u8],
    pub timestamp: f64,
    pub duration: f64,
    pub key: bool,
}

/// 写出参数（单视频轨）。
pub struct TrackSpec<'a> {
    pub sample_entry: &'a [u8],
    pub coded_width: u32,
    pub coded_height: u32,
    /// `avc` / `hevc` / ...（仅用于 `ftyp` 兼容品牌）。
    pub codec: Option<&'a str>,
    pub samples: &'a [WriteSample<'a>],
}

/// 与 Node 写出器的包序校验一致：首个包必须是关键帧；包时间戳不得早于
/// 上一个 GOP 的最大时间戳（关键帧之间为一个 GOP）。
pub fn validate_packet_order(samples: &[WriteSample<'_>]) -> Result<(), MediaError> {
    let mut max_timestamp: Option<f64> = None;
    let mut max_before_last_key: Option<f64> = None;
    for sample in samples {
        if max_timestamp.is_none() {
            if !sample.key {
                return Err(MediaError::new("First packet must be a key packet."));
            }
            max_before_last_key = None;
            max_timestamp = Some(sample.timestamp);
            continue;
        }
        let boundary = if sample.key {
            max_timestamp
        } else {
            max_before_last_key
        };
        if let Some(boundary) = boundary {
            if sample.timestamp < boundary {
                return Err(MediaError::new(format!(
                    "Timestamps cannot be smaller than the largest timestamp of the previous GOP (a GOP begins with a key packet and ends right before the next key packet). Got {}s, but largest timestamp is {}s.",
                    js_number(sample.timestamp),
                    js_number(boundary),
                )));
            }
        }
        if sample.key {
            max_before_last_key = max_timestamp;
        }
        max_timestamp = Some(match max_timestamp {
            Some(current) => current.max(sample.timestamp),
            None => sample.timestamp,
        });
    }
    Ok(())
}

fn is_u32(value: i64) -> bool {
    (0..=u32::MAX as i64).contains(&value)
}

fn is_i32(value: i64) -> bool {
    (i32::MIN as i64..=i32::MAX as i64).contains(&value)
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn box_bytes(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = 8usize + payload.len();
    let mut out = Vec::with_capacity(size);
    push_u32(&mut out, size as u32);
    out.extend_from_slice(typ);
    out.extend_from_slice(payload);
    out
}

fn full_box(typ: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let size = 12usize + payload.len();
    let mut out = Vec::with_capacity(size);
    push_u32(&mut out, size as u32);
    out.extend_from_slice(typ);
    out.push(version);
    out.extend_from_slice(&flags.to_be_bytes()[1..]);
    out.extend_from_slice(payload);
    out
}

fn identity_matrix() -> [u32; 9] {
    [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000]
}

fn push_matrix(out: &mut Vec<u8>) {
    for value in identity_matrix() {
        push_u32(out, value);
    }
}

/// 时间线游程编码结果 + 分块结果。
struct Timeline {
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i32)>,
    start_offset: f64,
    media_duration: i64,
    movie_duration: i64,
    chunks: Vec<Vec<usize>>,
    all_key: bool,
}

fn process_timestamp_groups(samples: &[WriteSample<'_>]) -> Result<Timeline, MediaError> {
    let count = samples.len();
    let mut batches: Vec<Range<usize>> = Vec::new();
    let mut start = 0usize;
    for index in 1..count {
        if samples[index].key {
            batches.push(start..index);
            start = index;
        }
    }
    batches.push(start..count);

    let mut stts: Vec<(u32, u32)> = Vec::new();
    let mut ctts: Vec<(u32, i32)> = Vec::new();
    let mut last_units: Option<f64> = None;
    let mut start_offset: Option<f64> = None;

    for batch in &batches {
        let mut sorted: Vec<f64> = batch
            .clone()
            .map(|index| samples[index].timestamp)
            .collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        if start_offset.is_none() {
            start_offset = sorted.first().copied();
        }
        for (position, index) in batch.clone().enumerate() {
            let sample = &samples[index];
            let decode_timestamp = sorted[position];
            let composition_offset =
                js_round((sample.timestamp - decode_timestamp) * GLOBAL_TIMESCALE as f64) as i64;
            let duration_units = js_round(sample.duration * GLOBAL_TIMESCALE as f64) as i64;
            if let Some(units) = last_units {
                let timescale_units = decode_timestamp * GLOBAL_TIMESCALE as f64;
                let delta = js_round(timescale_units - units) as i64;
                if delta < 0 {
                    // Node 侧此处是断言；真实媒体里只会在跨 GOP 的异常时间戳出现。
                    return Err(MediaError::new("Assertion failed"));
                }
                last_units = Some(units + delta as f64);

                // 与 Node 相同的 stts 游程编码更新顺序。
                let mut entry_index = stts.len() - 1;
                if stts[entry_index].0 == 1 {
                    stts[entry_index].1 = delta as u32;
                    if entry_index >= 1 && stts[entry_index - 1].1 == delta as u32 {
                        stts[entry_index - 1].0 += 1;
                        stts.pop();
                        entry_index -= 1;
                    }
                } else if stts[entry_index].1 != delta as u32 {
                    stts[entry_index].0 -= 1;
                    stts.push((1, delta as u32));
                    entry_index = stts.len() - 1;
                }
                if stts[entry_index].1 == duration_units as u32 {
                    stts[entry_index].0 += 1;
                } else {
                    stts.push((1, duration_units as u32));
                }

                let last_ctts = ctts.last_mut().expect("首个样本已写入 ctts");
                if last_ctts.1 == composition_offset as i32 {
                    last_ctts.0 += 1;
                } else {
                    ctts.push((1, composition_offset as i32));
                }
            } else {
                last_units = Some(decode_timestamp * GLOBAL_TIMESCALE as f64);
                stts.push((1, duration_units as u32));
                ctts.push((1, composition_offset as i32));
            }
        }
    }

    let start_offset = start_offset.unwrap_or(0.0);
    let mut min_timestamp = f64::INFINITY;
    let mut max_end = f64::NEG_INFINITY;
    for sample in samples {
        min_timestamp = min_timestamp.min(sample.timestamp);
        max_end = max_end.max(sample.timestamp + sample.duration);
    }
    let span = if min_timestamp.is_finite() {
        max_end - min_timestamp
    } else {
        0.0
    };
    let media_duration = js_round(span * GLOBAL_TIMESCALE as f64) as i64;
    let offset_units = js_round(start_offset * GLOBAL_TIMESCALE as f64) as i64;
    let movie_duration = (media_duration + offset_units).max(0);

    // 分块：当前块起点取块内最小时间戳；跨过 0.5s 时开新块。
    let mut chunks: Vec<Vec<usize>> = Vec::new();
    let mut current: Option<(f64, Vec<usize>)> = None;
    for index in 0..count {
        let timestamp = samples[index].timestamp;
        let mut begin_new = current.is_none();
        if let Some((chunk_start, _)) = current.as_mut() {
            if timestamp < *chunk_start {
                *chunk_start = timestamp;
            }
            if timestamp - *chunk_start >= MIN_CHUNK_DURATION {
                begin_new = true;
            }
        }
        if begin_new {
            if let Some((_, indices)) = current.take() {
                chunks.push(indices);
            }
            current = Some((timestamp, vec![index]));
        } else if let Some((_, indices)) = current.as_mut() {
            indices.push(index);
        }
    }
    if let Some((_, indices)) = current.take() {
        chunks.push(indices);
    }

    Ok(Timeline {
        stts,
        ctts,
        start_offset,
        media_duration,
        movie_duration,
        chunks,
        all_key: samples.iter().all(|sample| sample.key),
    })
}

fn build_ftyp(codec: Option<&str>) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"isom");
    push_u32(&mut payload, 0x200);
    payload.extend_from_slice(b"isom");
    if codec == Some("avc") {
        payload.extend_from_slice(b"avc1");
    }
    payload.extend_from_slice(b"mp41");
    box_bytes(b"ftyp", &payload)
}

fn build_edts(timeline: &Timeline) -> Option<Vec<u8>> {
    let offset = timeline.start_offset;
    if offset == 0.0 || !offset.is_finite() {
        return None;
    }
    let mut payload = Vec::new();
    if offset > 0.0 {
        let start_offset = js_round(offset * GLOBAL_TIMESCALE as f64) as i64;
        let media_duration = timeline.media_duration;
        let needs_64 = !is_u32(start_offset) || !is_u32(media_duration);
        let version = if needs_64 { 1 } else { 0 };
        push_u32(&mut payload, 2);
        if needs_64 {
            push_u64(&mut payload, start_offset as u64);
            push_u64(&mut payload, (-1i64) as u64);
            push_u32(&mut payload, 0x0001_0000);
            push_u64(&mut payload, media_duration as u64);
            push_u64(&mut payload, 0);
            push_u32(&mut payload, 0x0001_0000);
        } else {
            push_u32(&mut payload, start_offset as u32);
            push_i32(&mut payload, -1);
            push_u32(&mut payload, 0x0001_0000);
            push_u32(&mut payload, media_duration as u32);
            push_i32(&mut payload, 0);
            push_u32(&mut payload, 0x0001_0000);
        }
        Some(full_box(b"elst", version, 0, &payload))
    } else {
        let media_time = js_round(-offset * GLOBAL_TIMESCALE as f64) as i64;
        let offset_units = js_round(offset * GLOBAL_TIMESCALE as f64) as i64;
        let media_duration = (timeline.media_duration + offset_units).max(0);
        let needs_64 = !is_i32(media_time) || !is_u32(media_duration);
        let version = if needs_64 { 1 } else { 0 };
        push_u32(&mut payload, 1);
        if needs_64 {
            push_u64(&mut payload, media_duration as u64);
            push_u64(&mut payload, media_time as u64);
            push_u32(&mut payload, 0x0001_0000);
        } else {
            push_u32(&mut payload, media_duration as u32);
            push_i32(&mut payload, media_time as i32);
            push_u32(&mut payload, 0x0001_0000);
        }
        Some(full_box(b"elst", version, 0, &payload))
    }
}

struct MovieBoxes<'a> {
    spec: &'a TrackSpec<'a>,
    timeline: &'a Timeline,
    chunk_offsets: &'a [u64],
    use_co64: bool,
}

fn build_stbl(boxes: &MovieBoxes<'_>) -> Vec<u8> {
    let timeline = boxes.timeline;
    let samples = boxes.spec.samples;

    let mut stsd_payload = Vec::new();
    push_u32(&mut stsd_payload, 1);
    stsd_payload.extend_from_slice(boxes.spec.sample_entry);
    let stsd = full_box(b"stsd", 0, 0, &stsd_payload);

    let mut stts_payload = Vec::new();
    push_u32(&mut stts_payload, timeline.stts.len() as u32);
    for (count, delta) in &timeline.stts {
        push_u32(&mut stts_payload, *count);
        push_u32(&mut stts_payload, *delta);
    }
    let stts = full_box(b"stts", 0, 0, &stts_payload);

    let needs_ctts =
        timeline.ctts.len() > 1 || timeline.ctts.iter().any(|(_, offset)| *offset != 0);
    let mut ctts_boxes = Vec::new();
    if needs_ctts {
        let mut ctts_payload = Vec::new();
        push_u32(&mut ctts_payload, timeline.ctts.len() as u32);
        for (count, offset) in &timeline.ctts {
            push_u32(&mut ctts_payload, *count);
            push_i32(&mut ctts_payload, *offset);
        }
        ctts_boxes.push(full_box(b"ctts", 1, 0, &ctts_payload));

        let least = timeline.ctts.iter().map(|(_, o)| *o).min().unwrap_or(0) as i64;
        let greatest = timeline.ctts.iter().map(|(_, o)| *o).max().unwrap_or(0) as i64;
        let mut composition_start = i64::MAX;
        let mut composition_end = i64::MIN;
        for sample in samples {
            composition_start =
                composition_start.min(js_round(sample.timestamp * GLOBAL_TIMESCALE as f64) as i64);
            composition_end = composition_end.max(js_round(
                (sample.timestamp + sample.duration) * GLOBAL_TIMESCALE as f64,
            ) as i64);
        }
        if composition_end < 2i64.pow(31) {
            let mut cslg_payload = Vec::new();
            push_i32(&mut cslg_payload, (-least).max(0) as i32);
            push_i32(&mut cslg_payload, least as i32);
            push_i32(&mut cslg_payload, greatest as i32);
            push_i32(
                &mut cslg_payload,
                if composition_start == i64::MAX {
                    0
                } else {
                    composition_start as i32
                },
            );
            push_i32(
                &mut cslg_payload,
                if composition_end == i64::MIN {
                    0
                } else {
                    composition_end as i32
                },
            );
            ctts_boxes.push(full_box(b"cslg", 0, 0, &cslg_payload));
        }
    }

    // stsc：按块内样本数游程编码。
    let mut stsc_entries: Vec<(u32, u32)> = Vec::new();
    for (index, chunk) in timeline.chunks.iter().enumerate() {
        let samples_per_chunk = chunk.len() as u32;
        if stsc_entries
            .last()
            .map(|(_, count)| *count != samples_per_chunk)
            .unwrap_or(true)
        {
            stsc_entries.push((index as u32 + 1, samples_per_chunk));
        }
    }
    let mut stsc_payload = Vec::new();
    push_u32(&mut stsc_payload, stsc_entries.len() as u32);
    for (first_chunk, samples_per_chunk) in &stsc_entries {
        push_u32(&mut stsc_payload, *first_chunk);
        push_u32(&mut stsc_payload, *samples_per_chunk);
        push_u32(&mut stsc_payload, 1);
    }
    let stsc = full_box(b"stsc", 0, 0, &stsc_payload);

    let mut stsz_payload = Vec::new();
    push_u32(&mut stsz_payload, 0);
    push_u32(&mut stsz_payload, samples.len() as u32);
    for sample in samples {
        push_u32(&mut stsz_payload, sample.data.len() as u32);
    }
    let stsz = full_box(b"stsz", 0, 0, &stsz_payload);

    let mut offset_payload = Vec::new();
    push_u32(&mut offset_payload, boxes.chunk_offsets.len() as u32);
    for offset in boxes.chunk_offsets {
        if boxes.use_co64 {
            push_u64(&mut offset_payload, *offset);
        } else {
            push_u32(&mut offset_payload, *offset as u32);
        }
    }
    let offset_box = if boxes.use_co64 {
        full_box(b"co64", 0, 0, &offset_payload)
    } else {
        full_box(b"stco", 0, 0, &offset_payload)
    };

    let stss = if timeline.all_key {
        None
    } else {
        let mut payload = Vec::new();
        let keys: Vec<u32> = samples
            .iter()
            .enumerate()
            .filter(|(_, sample)| sample.key)
            .map(|(index, _)| index as u32 + 1)
            .collect();
        push_u32(&mut payload, keys.len() as u32);
        for key in keys {
            push_u32(&mut payload, key);
        }
        Some(full_box(b"stss", 0, 0, &payload))
    };

    let mut payload = Vec::new();
    payload.extend_from_slice(&stsd);
    payload.extend_from_slice(&stts);
    for extra in &ctts_boxes {
        payload.extend_from_slice(extra);
    }
    payload.extend_from_slice(&stsc);
    payload.extend_from_slice(&stsz);
    payload.extend_from_slice(&offset_box);
    if let Some(stss) = &stss {
        payload.extend_from_slice(stss);
    }
    box_bytes(b"stbl", &payload)
}

fn build_moov(boxes: &MovieBoxes<'_>) -> Vec<u8> {
    let timeline = boxes.timeline;

    // mvhd
    let mut mvhd_payload = Vec::new();
    let mvhd_v1 = !is_u32(timeline.movie_duration);
    if mvhd_v1 {
        push_u64(&mut mvhd_payload, 0);
        push_u64(&mut mvhd_payload, 0);
        push_u32(&mut mvhd_payload, GLOBAL_TIMESCALE);
        push_u64(&mut mvhd_payload, timeline.movie_duration as u64);
    } else {
        push_u32(&mut mvhd_payload, 0);
        push_u32(&mut mvhd_payload, 0);
        push_u32(&mut mvhd_payload, GLOBAL_TIMESCALE);
        push_u32(&mut mvhd_payload, timeline.movie_duration as u32);
    }
    push_u32(&mut mvhd_payload, 0x0001_0000);
    push_u16(&mut mvhd_payload, 0x0100);
    mvhd_payload.extend_from_slice(&[0u8; 10]);
    push_matrix(&mut mvhd_payload);
    mvhd_payload.extend_from_slice(&[0u8; 24]);
    push_u32(&mut mvhd_payload, 2);
    let mvhd = full_box(b"mvhd", if mvhd_v1 { 1 } else { 0 }, 0, &mvhd_payload);

    // tkhd
    let mut tkhd_payload = Vec::new();
    let tkhd_v1 = !is_u32(timeline.movie_duration);
    if tkhd_v1 {
        push_u64(&mut tkhd_payload, 0);
        push_u64(&mut tkhd_payload, 0);
        push_u32(&mut tkhd_payload, 1);
        push_u32(&mut tkhd_payload, 0);
        push_u64(&mut tkhd_payload, timeline.movie_duration as u64);
    } else {
        push_u32(&mut tkhd_payload, 0);
        push_u32(&mut tkhd_payload, 0);
        push_u32(&mut tkhd_payload, 1);
        push_u32(&mut tkhd_payload, 0);
        push_u32(&mut tkhd_payload, timeline.movie_duration as u32);
    }
    tkhd_payload.extend_from_slice(&[0u8; 8]);
    push_u16(&mut tkhd_payload, 0);
    push_u16(&mut tkhd_payload, 0);
    push_u16(&mut tkhd_payload, 0);
    push_u16(&mut tkhd_payload, 0);
    push_matrix(&mut tkhd_payload);
    push_u32(&mut tkhd_payload, boxes.spec.coded_width << 16);
    push_u32(&mut tkhd_payload, boxes.spec.coded_height << 16);
    let tkhd = full_box(b"tkhd", if tkhd_v1 { 1 } else { 0 }, 3, &tkhd_payload);

    // mdhd
    let mut mdhd_payload = Vec::new();
    let mdhd_v1 = !is_u32(timeline.media_duration);
    if mdhd_v1 {
        push_u64(&mut mdhd_payload, 0);
        push_u64(&mut mdhd_payload, 0);
        push_u32(&mut mdhd_payload, GLOBAL_TIMESCALE);
        push_u64(&mut mdhd_payload, timeline.media_duration as u64);
    } else {
        push_u32(&mut mdhd_payload, 0);
        push_u32(&mut mdhd_payload, 0);
        push_u32(&mut mdhd_payload, GLOBAL_TIMESCALE);
        push_u32(&mut mdhd_payload, timeline.media_duration as u32);
    }
    push_u16(&mut mdhd_payload, 0x55c4);
    push_u16(&mut mdhd_payload, 0);
    let mdhd = full_box(b"mdhd", if mdhd_v1 { 1 } else { 0 }, 0, &mdhd_payload);

    let mut hdlr_payload = Vec::new();
    push_u32(&mut hdlr_payload, 0);
    hdlr_payload.extend_from_slice(b"vide");
    hdlr_payload.extend_from_slice(&[0u8; 12]);
    hdlr_payload.extend_from_slice(b"VideoHandler\0");
    let hdlr = full_box(b"hdlr", 0, 0, &hdlr_payload);

    let mut vmhd_payload = Vec::new();
    push_u16(&mut vmhd_payload, 0);
    push_u16(&mut vmhd_payload, 0);
    push_u16(&mut vmhd_payload, 0);
    push_u16(&mut vmhd_payload, 0);
    let vmhd = full_box(b"vmhd", 0, 1, &vmhd_payload);

    let mut dref_payload = Vec::new();
    push_u32(&mut dref_payload, 1);
    dref_payload.extend_from_slice(&full_box(b"url ", 0, 1, &[]));
    let dref = full_box(b"dref", 0, 0, &dref_payload);
    let dinf = box_bytes(b"dinf", &dref);

    let stbl = build_stbl(boxes);
    let mut minf_payload = Vec::new();
    minf_payload.extend_from_slice(&vmhd);
    minf_payload.extend_from_slice(&dinf);
    minf_payload.extend_from_slice(&stbl);
    let minf = box_bytes(b"minf", &minf_payload);

    let mut mdia_payload = Vec::new();
    mdia_payload.extend_from_slice(&mdhd);
    mdia_payload.extend_from_slice(&hdlr);
    mdia_payload.extend_from_slice(&minf);
    let mdia = box_bytes(b"mdia", &mdia_payload);

    let mut trak_payload = Vec::new();
    trak_payload.extend_from_slice(&tkhd);
    if let Some(edts) = build_edts(timeline) {
        trak_payload.extend_from_slice(&box_bytes(b"edts", &edts));
    }
    trak_payload.extend_from_slice(&mdia);
    let trak = box_bytes(b"trak", &trak_payload);

    let mut moov_payload = Vec::new();
    moov_payload.extend_from_slice(&mvhd);
    moov_payload.extend_from_slice(&trak);
    box_bytes(b"moov", &moov_payload)
}

fn chunk_offsets(timeline: &Timeline, samples: &[WriteSample<'_>], data_start: u64) -> Vec<u64> {
    let mut offsets = Vec::with_capacity(timeline.chunks.len());
    let mut position = data_start;
    for chunk in &timeline.chunks {
        offsets.push(position);
        for index in chunk {
            position += samples[*index].data.len() as u64;
        }
    }
    offsets
}

/// 写出单视频轨 faststart MP4。
pub fn mux(spec: &TrackSpec<'_>) -> Result<Vec<u8>, MediaError> {
    if spec.samples.is_empty() {
        return Err(MediaError::new("输入没有视频帧"));
    }
    validate_packet_order(spec.samples)?;
    let timeline = process_timestamp_groups(spec.samples)?;

    let payload_total: u64 = spec
        .samples
        .iter()
        .map(|sample| sample.data.len() as u64)
        .sum();
    let large_mdat = payload_total.saturating_add(8) >= (1u64 << 32);
    let mdat_header = if large_mdat { 16u64 } else { 8u64 };
    let ftyp = build_ftyp(spec.codec);

    let mut use_co64 = false;
    let mut offsets: Vec<u64> = Vec::new();
    for _ in 0..4 {
        let placeholders = vec![0u64; timeline.chunks.len()];
        let boxes = MovieBoxes {
            spec,
            timeline: &timeline,
            chunk_offsets: &placeholders,
            use_co64,
        };
        let moov_len = build_moov(&boxes).len();
        let data_start = ftyp.len() as u64 + moov_len as u64 + mdat_header;
        offsets = chunk_offsets(&timeline, spec.samples, data_start);
        let needs_co64 = offsets.iter().any(|offset| *offset >= (1u64 << 32));
        if needs_co64 && !use_co64 {
            use_co64 = true;
            continue;
        }
        break;
    }

    let boxes = MovieBoxes {
        spec,
        timeline: &timeline,
        chunk_offsets: &offsets,
        use_co64,
    };
    let moov = build_moov(&boxes);

    let mut out =
        Vec::with_capacity(ftyp.len() + moov.len() + mdat_header as usize + payload_total as usize);
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    if large_mdat {
        push_u32(&mut out, 1);
        out.extend_from_slice(b"mdat");
        push_u64(&mut out, payload_total + 16);
    } else {
        push_u32(&mut out, payload_total as u32 + 8);
        out.extend_from_slice(b"mdat");
    }
    for chunk in &timeline.chunks {
        for index in chunk {
            out.extend_from_slice(spec.samples[*index].data);
        }
    }
    Ok(out)
}
