//! MP4/ISO-BMFF 读取层（基于 `mp4box` 的盒子树与样本表）。
//!
//! 读取结果与 Node CLI 的可见语义一致：
//! - 每条轨道的样本按解码顺序给出，时间戳是**带编辑列表偏移的展示时间戳**；
//! - 渐进式文件里 `ctts` 存在时，样本时长取展示顺序里到下一个样本的间隔
//!   （最后一个展示样本仍用 `stts` 的 delta）；没有 `ctts` 时直接用 `stts`；
//! - 分片文件按 `moof` 分组，同样在片段内按展示顺序修正时长，片段最后一个样本
//!   保留 `trun`/默认时长；
//! - 编辑列表：取第一个非空 edit，前导空 edit 的时长换算到轨道时标后从
//!   `media_time` 里扣除（支持负 `media_time` 与多空 edit）。
//!
//! 只实现视频单轨的读取语义；`getPrimaryVideoTrack` 的音频配对排序属于已知差异，
//! 见 crate 文档。

use std::collections::HashMap;
use std::io::Cursor;

use mp4box::{track_samples_from_reader, Box as Mp4Box, StructuredData};

use crate::error::MediaError;
use crate::num::{js_round, js_round_to_multiple};

/// 一个压缩样本（载荷不在这里，只保存文件区间）。
#[derive(Debug, Clone)]
pub struct Sample {
    /// 展示时间戳（轨道时标；`dts + composition_offset`，可能为负）。
    pub pts: i64,
    /// 解码时间戳（轨道时标，从 0 起）。
    pub dts: i64,
    /// 样本时长（轨道时标，已按上面的规则归一）。
    pub duration: i64,
    /// 是否关键帧（`stss` 命中，或无 `stss` 时视为全部关键帧）。
    pub key: bool,
    /// 载荷在文件内的偏移与长度。
    pub offset: u64,
    pub size: u32,
}

/// 一条轨道的元数据与样本。
#[derive(Debug, Clone)]
pub struct Track {
    pub id: u32,
    /// `vide` / `soun` / ...
    pub handler: String,
    pub timescale: u32,
    /// 编辑列表偏移（轨道时标）；没有编辑列表时为 0。
    pub edit_offset: i64,
    /// 视频编码名（`avc`/`hevc`/`vp9`/`av1`/`vp8`/`prores`）；未知编码为 `None`。
    pub codec: Option<String>,
    /// 原始视频 sample entry（`avc1`/`hvc1`/... 整个盒子），写出时原样复制。
    pub sample_entry: Vec<u8>,
    /// sample entry 里的编码尺寸（不是 SPS 解析结果）。
    pub coded_width: u32,
    pub coded_height: u32,
    /// 展示尺寸（`pasp` 像素宽高比 + `tkhd` 旋转），合并时的分辨率比较用它。
    pub display_width: u32,
    pub display_height: u32,
    /// 顺时针旋转角度（0/90/180/270）。
    pub rotation: i64,
    /// `btrt` 的 maxBitrate（主视频轨排序用）。
    pub max_bitrate: Option<u32>,
    /// 是否所有样本都是关键帧（空轨道按 `every` 语义视为 true）。
    pub all_key: bool,
    /// `tkhd` 的 enabled 位（默认轨排序用）。
    pub enabled: bool,
    pub samples: Vec<Sample>,
}

/// 解析后的 MP4。
#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub movie_timescale: u32,
    pub tracks: Vec<Track>,
}

/// 主视频轨：与 Node `getPrimaryVideoTrack` 相同的排序口径子集
/// （默认轨 > 非全关键帧 > 更高 maxBitrate；同分保持文件顺序）。
///
/// 未实现：与音频轨可配对的偏好（`hasPairableAudioTrack`）。录制产物只有一条
/// 视频轨，不受影响。
pub fn primary_video_track(file: &ParsedFile) -> Option<&Track> {
    let mut candidates: Vec<&Track> = file
        .tracks
        .iter()
        .filter(|track| track.handler == "vide" && !track.sample_entry.is_empty())
        .collect();
    candidates.sort_by_key(|track| {
        (
            if track.enabled { 0u8 } else { 1u8 },
            if track.all_key { 1u8 } else { 0u8 },
            std::cmp::Reverse(track.max_bitrate.unwrap_or(0)),
        )
    });
    candidates.first().copied()
}

fn find_child<'a>(parent: &'a Mp4Box, typ: &str) -> Option<&'a Mp4Box> {
    parent
        .children
        .as_ref()?
        .iter()
        .find(|child| child.typ == typ)
}

fn raw<'a>(bytes: &'a [u8], b: &Mp4Box) -> Option<&'a [u8]> {
    let start = usize::try_from(b.offset).ok()?;
    let end = start.checked_add(usize::try_from(b.size).ok()?)?;
    bytes.get(start..end)
}

fn read_u16(raw: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(raw.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(raw: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(raw.get(at..at + 4)?.try_into().ok()?))
}

fn read_i32(raw: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(raw.get(at..at + 4)?.try_into().ok()?))
}

/// `avc1`/`hvc1`/... → Node 的编码名。
fn codec_name(sample_entry_typ: &str) -> Option<&'static str> {
    match sample_entry_typ.to_ascii_lowercase().as_str() {
        "avc1" | "avc3" => Some("avc"),
        "hvc1" | "hev1" => Some("hevc"),
        "vp08" => Some("vp8"),
        "vp09" => Some("vp9"),
        "av01" => Some("av1"),
        "apch" | "apcn" | "apcs" | "apco" | "ap4h" | "ap4x" => Some("prores"),
        _ => None,
    }
}

/// 旋转矩阵（`tkhd` 里 9 个 16.16 定点数）→ 顺时针角度（0/90/180/270）。
///
/// 与 Node `extractRotationFromMatrix` 同口径：先按行列式判断是否翻转，
/// 再 `atan2(b, ±a)`，四舍五入到 90 度的整数倍并归一化到 `[0, 360)`。
fn rotation_from_matrix(raw: &[u8], version: u8) -> i64 {
    let matrix_at = if version == 1 { 60 } else { 48 };
    let Some(values) = (0..9)
        .map(|index| read_i32(raw, matrix_at + index * 4))
        .collect::<Option<Vec<_>>>()
    else {
        return 0;
    };
    let a = values[0] as f64 / 65536.0;
    let b = values[1] as f64 / 65536.0;
    let c = values[3] as f64 / 65536.0;
    let d = values[4] as f64 / 65536.0;
    let flipped = a * d - b * c < 0.0;
    let radians = b.atan2(if flipped { -a } else { a });
    let degrees = js_round_to_multiple(radians * 180.0 / std::f64::consts::PI, 90.0);
    let normalized = ((degrees % 360.0) + 360.0) % 360.0;
    normalized as i64
}

/// 读 `pasp`：返回 `(hSpacing, vSpacing)`。
fn read_pasp(entry: &Mp4Box, bytes: &[u8]) -> Option<(u32, u32)> {
    let pasp = find_child(entry, "pasp")?;
    let data = raw(bytes, pasp)?;
    Some((read_u32(data, 8)?, read_u32(data, 12)?))
}

/// 读 `btrt` 的 maxBitrate。
fn read_max_bitrate(entry: &Mp4Box, bytes: &[u8]) -> Option<u32> {
    let btrt = find_child(entry, "btrt")?;
    let data = raw(bytes, btrt)?;
    let max_bitrate = read_u32(data, 12)?;
    (max_bitrate > 0).then_some(max_bitrate)
}

fn normalize_durations(samples: &mut [Sample]) {
    if samples.len() <= 1 {
        return;
    }
    let mut order: Vec<usize> = (0..samples.len()).collect();
    order.sort_by(|&a, &b| samples[a].pts.cmp(&samples[b].pts).then(a.cmp(&b)));
    for window in order.windows(2) {
        let current = window[0];
        let next = window[1];
        samples[current].duration = samples[next].pts - samples[current].pts;
    }
}

/// 每个 `moof` 里给某条轨道贡献了多少样本（按文件顺序）。
fn fragment_sample_counts(boxes: &[Mp4Box], track_id: u32) -> Vec<usize> {
    let mut counts = Vec::new();
    for moof in boxes.iter().filter(|b| b.typ == "moof") {
        let Some(kids) = &moof.children else {
            continue;
        };
        for traf in kids.iter().filter(|b| b.typ == "traf") {
            let Some(tkids) = &traf.children else {
                continue;
            };
            let mut id = None;
            let mut count = 0usize;
            let mut has_run = false;
            for child in tkids {
                match &child.structured_data {
                    Some(StructuredData::TrackFragmentHeader(header)) => {
                        id = Some(header.track_id);
                    }
                    Some(StructuredData::TrackFragmentRun(run)) => {
                        has_run = true;
                        count += run.samples.len();
                    }
                    _ => {}
                }
            }
            if has_run && id == Some(track_id) {
                counts.push(count);
            }
        }
    }
    counts
}

/// 从 `edts/elst` 计算编辑列表偏移（轨道时标）。
fn edit_offset(trak: &Mp4Box, movie_timescale: u32, track_timescale: u32) -> i64 {
    let Some(edts) = find_child(trak, "edts") else {
        return 0;
    };
    let Some(elst) = find_child(edts, "elst") else {
        return 0;
    };
    let Some(StructuredData::EditList(data)) = &elst.structured_data else {
        return 0;
    };

    let mut previous_empty: u64 = 0;
    let mut relevant = false;
    let mut offset: i64 = 0;
    for entry in &data.entries {
        if relevant {
            // Node：只支持第一个非空 edit；后续 edit 忽略。
            break;
        }
        if entry.media_time == -1 {
            previous_empty = previous_empty.saturating_add(entry.segment_duration);
            continue;
        }
        if entry.media_rate_integer != 1 || entry.media_rate_fraction != 0 {
            // Node：media rate 必须为 1，否则到此为止。
            break;
        }
        offset = entry.media_time;
        relevant = true;
    }
    if movie_timescale > 0 {
        let previous_seconds = previous_empty as f64 / movie_timescale as f64;
        offset -= js_round(previous_seconds * track_timescale as f64) as i64;
    }
    offset
}

fn video_dimensions(
    bytes: &[u8],
    entry: &Mp4Box,
    sample_entry: &[u8],
    rotation: i64,
) -> (u32, u32, u32, u32) {
    let coded_width = read_u16(sample_entry, 32).unwrap_or(0) as u32;
    let coded_height = read_u16(sample_entry, 34).unwrap_or(0) as u32;
    let mut square_width = coded_width;
    let mut square_height = coded_height;
    if let Some((num, den)) = read_pasp(entry, bytes) {
        if num > 0 && den > 0 {
            if num > den {
                square_width = js_round(coded_width as f64 * num as f64 / den as f64) as u32;
            } else {
                square_height = js_round(coded_height as f64 * den as f64 / num as f64) as u32;
            }
        }
    }
    if rotation % 180 == 0 {
        (coded_width, coded_height, square_width, square_height)
    } else {
        (coded_width, coded_height, square_height, square_width)
    }
}

struct TrackMeta {
    id: u32,
    handler: String,
    timescale: u32,
    edit_offset: i64,
    codec: Option<String>,
    sample_entry: Vec<u8>,
    coded_width: u32,
    coded_height: u32,
    display_width: u32,
    display_height: u32,
    rotation: i64,
    max_bitrate: Option<u32>,
    enabled: bool,
    ctts_present: bool,
}

fn collect_track_meta(bytes: &[u8], moov: &Mp4Box, movie_timescale: u32) -> Vec<TrackMeta> {
    let mut metas = Vec::new();
    let Some(children) = &moov.children else {
        return metas;
    };
    for trak in children.iter().filter(|b| b.typ == "trak") {
        let (Some(tkhd), Some(mdia)) = (find_child(trak, "tkhd"), find_child(trak, "mdia")) else {
            continue;
        };
        let Some(StructuredData::TrackHeader(tkhd_data)) = &tkhd.structured_data else {
            continue;
        };
        let (Some(mdhd), Some(hdlr)) = (find_child(mdia, "mdhd"), find_child(mdia, "hdlr")) else {
            continue;
        };
        let (
            Some(StructuredData::MediaHeader(mdhd_data)),
            Some(StructuredData::HandlerReference(hdlr_data)),
        ) = (&mdhd.structured_data, &hdlr.structured_data)
        else {
            continue;
        };
        let handler = hdlr_data.handler_type.clone();
        let timescale = mdhd_data.timescale;
        let edit = if timescale > 0 {
            edit_offset(trak, movie_timescale, timescale)
        } else {
            0
        };

        let mut meta = TrackMeta {
            id: tkhd_data.track_id,
            handler,
            timescale,
            edit_offset: edit,
            codec: None,
            sample_entry: Vec::new(),
            coded_width: 0,
            coded_height: 0,
            display_width: 0,
            display_height: 0,
            rotation: 0,
            max_bitrate: None,
            enabled: tkhd_data.flags & 0x1 != 0,
            ctts_present: false,
        };

        if meta.handler == "vide" {
            if let Some(stbl) = find_child(mdia, "minf").and_then(|minf| find_child(minf, "stbl")) {
                if let Some(ctts) = find_child(stbl, "ctts") {
                    if let Some(StructuredData::CompositionTimeToSample(data)) =
                        &ctts.structured_data
                    {
                        meta.ctts_present = !data.entries.is_empty();
                    }
                }
                if let Some(stsd) = find_child(stbl, "stsd") {
                    if let Some(entry) = stsd.children.as_ref().and_then(|kids| kids.first()) {
                        if let Some(entry_bytes) = raw(bytes, entry) {
                            meta.codec = codec_name(&entry.typ).map(str::to_string);
                            meta.sample_entry = entry_bytes.to_vec();
                            let track_version = tkhd_data.version;
                            let rotation = raw(bytes, tkhd)
                                .map(|data| rotation_from_matrix(data, track_version))
                                .unwrap_or(0);
                            let (coded_w, coded_h, display_w, display_h) =
                                video_dimensions(bytes, entry, entry_bytes, rotation);
                            meta.coded_width = coded_w;
                            meta.coded_height = coded_h;
                            meta.display_width = display_w;
                            meta.display_height = display_h;
                            meta.rotation = rotation;
                            meta.max_bitrate = read_max_bitrate(entry, bytes);
                        }
                    }
                }
            }
        }
        metas.push(meta);
    }
    metas
}

/// 解析 MP4 字节；无法识别/损坏时返回 `UnsupportedInputFormatError`。
pub fn parse(bytes: &[u8]) -> Result<ParsedFile, MediaError> {
    if bytes.len() < 8 {
        return Err(MediaError::unsupported_format());
    }
    let boxes = mp4box::get_boxes(&mut Cursor::new(bytes), bytes.len() as u64, true)
        .map_err(|_| MediaError::unsupported_format())?;
    let moov = boxes
        .iter()
        .find(|b| b.typ == "moov")
        .ok_or_else(MediaError::unsupported_format)?;
    let movie_timescale = moov
        .children
        .as_ref()
        .and_then(|kids| kids.iter().find(|b| b.typ == "mvhd"))
        .and_then(|mvhd| match &mvhd.structured_data {
            Some(StructuredData::MovieHeader(data)) => Some(data.timescale),
            _ => None,
        })
        .filter(|timescale| *timescale > 0)
        .ok_or_else(MediaError::unsupported_format)?;

    let sample_tracks = track_samples_from_reader(Cursor::new(bytes))
        .map_err(|_| MediaError::unsupported_format())?;
    let mut sample_by_id: HashMap<u32, mp4box::TrackSamples> = sample_tracks
        .into_iter()
        .map(|track| (track.track_id, track))
        .collect();

    let metas = collect_track_meta(bytes, moov, movie_timescale);
    let mut tracks = Vec::new();
    for meta in metas {
        let Some(sample_track) = sample_by_id.remove(&meta.id) else {
            continue;
        };
        let timescale = if meta.timescale > 0 {
            meta.timescale
        } else {
            sample_track.timescale
        };
        if timescale == 0 {
            continue;
        }
        let mut samples: Vec<Sample> = sample_track
            .samples
            .iter()
            .map(|sample| Sample {
                pts: sample.dts as i64 + sample.rendered_offset,
                dts: sample.dts as i64,
                duration: sample.duration as i64,
                key: sample.is_sync,
                offset: sample.file_offset,
                size: sample.size,
            })
            .collect();

        // 分片样本在样本表之后追加；恢复每个片段的样本区间。
        let counts = fragment_sample_counts(&boxes, meta.id);
        let fragment_total: usize = counts.iter().sum();
        let progressive = if fragment_total > 0 && fragment_total <= samples.len() {
            samples.len() - fragment_total
        } else {
            samples.len()
        };
        if meta.ctts_present && progressive > 0 {
            normalize_durations(&mut samples[..progressive]);
        }
        if fragment_total > 0 && fragment_total <= samples.len() {
            let mut cursor = progressive;
            for count in counts {
                if count > 0 && cursor + count <= samples.len() {
                    normalize_durations(&mut samples[cursor..cursor + count]);
                }
                cursor += count;
            }
        }

        let all_key = samples.iter().all(|sample| sample.key);
        let samples_valid = samples.iter().all(|sample| {
            let end = sample.offset.checked_add(sample.size as u64);
            end.is_some_and(|end| end <= bytes.len() as u64)
        });
        if !samples_valid {
            return Err(MediaError::unsupported_format());
        }
        tracks.push(Track {
            id: meta.id,
            handler: meta.handler,
            timescale,
            edit_offset: meta.edit_offset,
            codec: meta.codec,
            sample_entry: meta.sample_entry,
            coded_width: meta.coded_width,
            coded_height: meta.coded_height,
            display_width: meta.display_width,
            display_height: meta.display_height,
            rotation: meta.rotation,
            max_bitrate: meta.max_bitrate,
            all_key,
            enabled: meta.enabled,
            samples,
        });
    }
    Ok(ParsedFile {
        movie_timescale,
        tracks,
    })
}
