// Existing style lint kept as-is to preserve behavior; gate runs clippy with -D warnings.
#![allow(clippy::redundant_closure)]

//! Self-contained media tests: build synthetic single-track MP4s through the
//! public muxer, then exercise probe / remux / trim / split / merge against the
//! reader and packet-order contract. The oracle corpus in
//! `rust/tools/gen-video-cases.mjs` covers Node parity separately.

use bb_media::mux::{mux, validate_packet_order, TrackSpec, WriteSample};
use bb_media::num::{js_number, js_round};
use bb_media::{merge, probe, remux, split, trim};

const AVCC_HEX: &str = "01640020ffe1000b67640020ac16c9028032c801000468ee3cb0fdf8f800";

fn hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let high = (pair[0] as char).to_digit(16).expect("hex") as u8;
        let low = (pair[1] as char).to_digit(16).expect("hex") as u8;
        out.push((high << 4) | low);
    }
    out
}

fn avc_entry(typ: &[u8; 4], width: u16, height: u16) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&[0u8; 6]);
    payload.extend_from_slice(&1u16.to_be_bytes());
    payload.extend_from_slice(&[0u8; 16]);
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&height.to_be_bytes());
    payload.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    payload.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes());
    payload.extend_from_slice(&1u16.to_be_bytes());
    payload.extend_from_slice(&[0u8; 32]);
    payload.extend_from_slice(&24u16.to_be_bytes());
    payload.extend_from_slice(&0xffffu16.to_be_bytes());
    let avcc = hex(AVCC_HEX);
    let avcc_box_size = (8 + avcc.len()) as u32;
    payload.extend_from_slice(&avcc_box_size.to_be_bytes());
    payload.extend_from_slice(b"avcC");
    payload.extend_from_slice(&avcc);
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(typ);
    out.extend_from_slice(&payload);
    out
}

fn payload(index: u8) -> Vec<u8> {
    vec![0, 0, 0, 3, 0x65, index, 0x42]
}

fn video_file(pts: &[f64], keys: &[usize], width: u16, height: u16) -> Vec<u8> {
    let data: Vec<Vec<u8>> = (0..pts.len()).map(|index| payload(index as u8)).collect();
    let samples: Vec<WriteSample<'_>> = pts
        .iter()
        .enumerate()
        .map(|(index, timestamp)| WriteSample {
            data: &data[index],
            timestamp: *timestamp,
            duration: 0.1,
            key: keys.contains(&index),
        })
        .collect();
    let entry = avc_entry(b"avc1", width, height);
    mux(&TrackSpec {
        sample_entry: &entry,
        coded_width: width as u32,
        coded_height: height as u32,
        codec: Some("avc"),
        samples: &samples,
    })
    .expect("mux")
}

fn frames(count: usize) -> Vec<f64> {
    (0..count).map(|index| index as f64 / 10.0).collect()
}

fn approx(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn js_rounding_matches_node_math_round() {
    assert_eq!(js_round(0.5), 1.0);
    assert_eq!(js_round(1.5), 2.0);
    assert_eq!(js_round(2.5), 3.0);
    assert_eq!(js_round(-0.5), 0.0);
    assert_eq!(js_round(-2.5), -2.0);
    assert_eq!(js_number(16.0), "16");
    assert_eq!(js_number(0.15), "0.15");
}

#[test]
fn packet_order_requires_key_first_and_gop_order() {
    let key = |timestamp: f64| WriteSample {
        data: b"x",
        timestamp,
        duration: 0.1,
        key: true,
    };
    let delta = |timestamp: f64| WriteSample {
        data: b"x",
        timestamp,
        duration: 0.1,
        key: false,
    };
    let error = validate_packet_order(&[delta(0.0)]).expect_err("首包非关键帧");
    assert_eq!(error.message(), "First packet must be a key packet.");

    // 第二 GOP 的关键帧早于上一 GOP 的最大时间戳。
    let error = validate_packet_order(&[key(0.0), key(0.2), key(0.1)]).expect_err("GOP 顺序");
    assert!(
        error
            .message()
            .starts_with("Timestamps cannot be smaller than the largest timestamp"),
        "{}",
        error.message()
    );
    assert!(error
        .message()
        .contains("Got 0.1s, but largest timestamp is 0.2s."));
    // B 帧在首个 GOP 内可以乱序。
    validate_packet_order(&[key(0.0), delta(0.3), delta(0.1), delta(0.2), key(0.4)]).expect("B 帧");
}

#[test]
fn mux_probe_roundtrip() {
    let file = video_file(&frames(10), &[0, 5], 320, 180);
    let info = probe(&file).expect("probe");
    assert_eq!(info.codec.as_deref(), Some("avc"));
    assert_eq!(info.width, Some(320));
    assert_eq!(info.height, Some(180));
    assert_eq!(info.packets, 10);
    assert_eq!(info.keyframes, 2);
    approx(info.duration, 1.0);
    approx(info.first_timestamp.unwrap(), 0.0);
    approx(info.last_timestamp.unwrap(), 1.0);
}

#[test]
fn remux_preserves_every_packet() {
    let file = video_file(&frames(12), &[0, 4, 8], 320, 180);
    let remuxed = remux(&file).expect("remux").expect("有视频轨");
    assert_eq!(remuxed.packets, 12);
    assert_eq!(remuxed.codec, "avc");
    assert_eq!(remuxed.input_bytes, file.len());
    let before = bb_media::reader::parse(&file).expect("parse input");
    let after = bb_media::reader::parse(&remuxed.bytes).expect("parse output");
    let before_track = bb_media::reader::primary_video_track(&before).unwrap();
    let after_track = bb_media::reader::primary_video_track(&after).unwrap();
    assert_eq!(before_track.samples.len(), after_track.samples.len());
    for (left, right) in before_track.samples.iter().zip(after_track.samples.iter()) {
        assert_eq!(left.pts, right.pts);
        assert_eq!(left.duration, right.duration);
        assert_eq!(left.key, right.key);
        assert_eq!(
            &file[left.offset as usize..(left.offset + left.size as u64) as usize],
            &remuxed.bytes[right.offset as usize..(right.offset + right.size as u64) as usize]
        );
    }
    let info = probe(&remuxed.bytes).expect("probe remux");
    approx(info.duration, 1.2);
    let output = &remuxed.bytes;
    let moov = output
        .windows(4)
        .position(|window| window == b"moov")
        .expect("moov");
    let mdat = output
        .windows(4)
        .position(|window| window == b"mdat")
        .expect("mdat");
    assert!(moov < mdat, "moov 应在 mdat 前");
}

#[test]
fn trim_keeps_absolute_timeline_and_reports_errors() {
    let file = video_file(&frames(10), &[0, 5], 320, 180);
    let trimmed = trim(&file, 0.5, Some(1.0)).expect("trim");
    assert_eq!(trimmed.packets, 5);
    assert_eq!(trimmed.codec, "avc");
    let info = probe(&trimmed.bytes).expect("probe trimmed");
    assert_eq!(info.packets, 5);
    approx(info.first_timestamp.unwrap(), 0.5);
    approx(info.last_timestamp.unwrap(), 1.0);
    approx(info.duration, 1.0);

    let error = trim(&file, 0.25, None).expect_err("切在 GOP 中间");
    assert_eq!(error.message(), "First packet must be a key packet.");

    let error = trim(&file, 5.0, None).expect_err("范围外");
    assert_eq!(error.message(), "指定时间范围内没有视频帧");
}

#[test]
fn split_groups_by_keyframes_and_respects_limits() {
    let file = video_file(&frames(20), &[0, 5, 10, 15], 320, 180);
    let two = split(&file, 2).expect("split 2");
    assert_eq!(two.parts.len(), 2);
    assert_eq!(two.parts[0].packets, 10);
    assert_eq!(two.parts[1].packets, 10);
    approx(two.parts[0].start, 0.0);
    approx(two.parts[0].end, 1.0);
    approx(two.parts[1].start, 1.0);
    approx(two.parts[1].end, 2.0);
    let part_info = probe(&two.parts[1].bytes).expect("probe part");
    approx(part_info.first_timestamp.unwrap(), 1.0);
    approx(part_info.duration, 2.0);

    // 关键帧只有 4 个时，请求 10 段只输出 4 段。
    let many = split(&file, 10).expect("split 10");
    assert_eq!(many.parts.len(), 4);
    // 请求 1 段按 Node 口径提升为 2 段。
    let one = split(&file, 1).expect("split 1");
    assert_eq!(one.parts.len(), 2);

    // 只有一个关键帧 → 只输出一段。
    let single_key = video_file(&frames(8), &[0], 320, 180);
    let grouped = split(&single_key, 3).expect("split single key");
    assert_eq!(grouped.parts.len(), 1);
    assert_eq!(grouped.parts[0].packets, 8);
}

#[test]
fn merge_accumulates_offsets_like_node() {
    let file = video_file(&frames(3), &[0], 320, 180);
    let merged = merge(&[("a.mp4", &file), ("b.mp4", &file)]).expect("merge");
    assert_eq!(merged.packets, 6);
    assert_eq!(merged.inputs, 2);
    assert_eq!(merged.width, Some(320));
    assert_eq!(merged.height, Some(180));
    approx(merged.duration, 1.2);

    let info = probe(&merged.bytes).expect("probe merge");
    assert_eq!(info.packets, 6);
    approx(info.last_timestamp.unwrap(), 1.2);
    approx(info.duration, 1.2);

    let parsed = bb_media::reader::parse(&merged.bytes).expect("parse merge");
    let track = bb_media::reader::primary_video_track(&parsed).unwrap();
    let timestamps: Vec<f64> = track
        .samples
        .iter()
        .map(|sample| (sample.pts - track.edit_offset) as f64 / track.timescale as f64)
        .collect();
    let expected = [0.0, 0.2, 0.5, 0.6, 0.8, 1.1];
    for (actual, expected) in timestamps.iter().zip(expected.iter()) {
        approx(*actual, *expected);
    }
}

#[test]
fn merge_checks_codec_and_display_dimensions() {
    let small = video_file(&frames(4), &[0, 2], 320, 180);
    let large = video_file(&frames(4), &[0, 2], 640, 360);
    let error = merge(&[("a.mp4", &small), ("b.mp4", &large)]).expect_err("分辨率不一致");
    assert_eq!(
        error.message(),
        "合并文件的分辨率不一致：320x180 != 640x360"
    );

    // 同一 payload/时标，只换 sample entry 的编码类型 → 编码不一致。
    let data: Vec<Vec<u8>> = (0..4).map(|index| payload(index)).collect();
    let samples: Vec<WriteSample<'_>> = data
        .iter()
        .enumerate()
        .map(|(index, bytes)| WriteSample {
            data: bytes,
            timestamp: index as f64 / 10.0,
            duration: 0.1,
            key: index == 0 || index == 2,
        })
        .collect();
    let vp9_entry = avc_entry(b"vp09", 320, 180);
    let vp9 = mux(&TrackSpec {
        sample_entry: &vp9_entry,
        coded_width: 320,
        coded_height: 180,
        codec: Some("vp9"),
        samples: &samples,
    })
    .expect("mux vp9");
    let error = merge(&[("a.mp4", &small), ("b.mp4", &vp9)]).expect_err("编码不一致");
    assert_eq!(error.message(), "合并文件的编码不一致：avc != vp9");
}

#[test]
fn bframe_source_keeps_presentation_timestamps() {
    let pts = [0.0, 0.3, 0.1, 0.2, 0.4, 0.7, 0.5, 0.6];
    let file = video_file(&pts, &[0, 4], 320, 180);
    let info = probe(&file).expect("probe bframes");
    assert_eq!(info.packets, 8);
    assert_eq!(info.keyframes, 2);
    approx(info.duration, 0.8);
    approx(info.first_timestamp.unwrap(), 0.0);
    approx(info.last_timestamp.unwrap(), 0.7);

    let parsed = bb_media::reader::parse(&file).expect("parse bframes");
    let track = bb_media::reader::primary_video_track(&parsed).unwrap();
    let timestamps: Vec<f64> = track
        .samples
        .iter()
        .map(|sample| (sample.pts - track.edit_offset) as f64 / track.timescale as f64)
        .collect();
    for (actual, expected) in timestamps.iter().zip(pts.iter()) {
        approx(*actual, *expected);
    }
    for sample in &track.samples {
        approx(sample.duration as f64 / track.timescale as f64, 0.1);
    }

    // Remux of a B-frame source must stay readable and preserve the order.
    let remuxed = remux(&file).expect("remux bframes").expect("track");
    let after = bb_media::reader::parse(&remuxed.bytes).expect("parse remux");
    let after_track = bb_media::reader::primary_video_track(&after).unwrap();
    assert_eq!(after_track.samples.len(), 8);
    for (left, right) in track.samples.iter().zip(after_track.samples.iter()) {
        assert_eq!(left.pts, right.pts);
        assert_eq!(left.duration, right.duration);
    }
}
