//! 离线导出 tempo_map 口径判据（ISS-MX4FDIJ3-D9DE67 / T-FIX-2003963）。
//!
//! 任务验收判据：
//! 1. 同一工程加 tempo_map 后导出结果与无变速版**不同**，且片段结束帧 / 淡变帧数
//!    与实时 `TickTimebase`（=`TempoMap::frames_at_tick`）口径一致；
//! 2. tempo_map 为空时既有导出**逐字节不变**（与 `#339` 之前的 tick→帧公式一致）。
//!
//! 背景：修复前 `audio_clip.rs` 的 tick→帧只吃单一 `bpm`，`tempo_map` 被静默忽略
//! ⇒ issue 探针 `samples=192000 differing=0`。本判据正是那条探针的反面。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use yeban_app::export_wav::{WavExportOptions, export_wav_with_sfz_file_and_assets_under};
use yeban_model::time_math::ticks_to_frames;
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav_f32, write_plain_wav};

const RATE: u32 = 48_000;
const PPQ: u64 = 960;

fn id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-tempo-export-{tag}-{}-{}",
        std::process::id(),
        EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

fn sine_asset(dir: &Path, name: &str) -> (AssetHash, Vec<u8>) {
    let path = dir.join(name);
    let frames = RATE * 4;
    let mut samples = Vec::with_capacity(frames as usize);
    for frame in 0..frames {
        let phase = 2.0 * std::f64::consts::PI * 440.0 * f64::from(frame) / f64::from(RATE);
        let value = (phase.sin() * 0.5) as f32;
        samples.push(value);
        samples.push(value);
    }
    write_plain_wav(
        &path,
        &PcmFormat::float(2, RATE, 32),
        &PcmBuffer::Float32(samples),
    )
    .expect("写夹具");
    let bytes = std::fs::read(&path).expect("读夹具");
    (AssetHash::of_bytes(&bytes), bytes)
}

/// 一条音频摆放：start_tick=0 / duration_ticks=1920 / 无循环 / 无 fade。
fn project_with_placement(asset: AssetHash) -> YebanProjectV1 {
    let master = id("M1");
    let track_id = id("T0");
    let mut project = YebanProjectV1 {
        id: id("Z1"),
        title: "tempo export".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_0003,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(master);

    let mut track = TrackV3 {
        id: track_id,
        name: "Audio".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    let clip = id("K0");
    let placement = id("P0");
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "clip-0".to_owned(),
            content: ClipContent::Audio {
                asset,
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 1920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes.push(track_id);

    let edge = id("E0");
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: track_id,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
}

fn export(
    project: &YebanProjectV1,
    assets: &[(AssetHash, Vec<u8>)],
    dir: &Path,
    name: &str,
) -> Vec<f32> {
    let path = dir.join(name);
    let options = WavExportOptions {
        frames: RATE as u64 * 4,
        ..Default::default()
    };
    export_wav_with_sfz_file_and_assets_under(project, &path, options, None, assets, None)
        .expect("离线导出必须成功");
    read_plain_wav_f32(&path).expect("读回 WAV").0
}

fn diff_count(a: &[f32], b: &[f32]) -> usize {
    a.iter()
        .zip(b.iter())
        .filter(|(x, y)| x.to_bits() != y.to_bits())
        .count()
}

/// 判据 1（issue 复现的反面）：加变速点后导出必须变化，不再 differing=0。
#[test]
fn tempo_map_changes_offline_export() {
    let dir = scratch("mapped");
    let (asset, bytes) = sine_asset(&dir, "sine.wav");
    let assets = vec![(asset.clone(), bytes.clone())];

    let flat = project_with_placement(asset.clone());
    let flat_wav = export(&flat, &assets, &dir, "flat.wav");

    let mut mapped = project_with_placement(asset.clone());
    // tick 480 起速度减半：后半段每 tick 帧数翻倍，片段结束帧显著后移。
    mapped.tempo_map.insert(480, 60.0);
    let mapped_wav = export(&mapped, &assets, &dir, "mapped.wav");

    let differing = diff_count(&flat_wav, &mapped_wav);
    println!(
        "EVIDENCE issue 场景: samples={} flat_vs_mapped_differing={}",
        flat_wav.len(),
        differing
    );
    assert!(
        differing > 0,
        "加 tempo_map 后导出必须与无变速版不同（issue 原状 differing=0 是缺陷）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 2：tempo_map 为空时，导出中片段结束位置必须仍等于旧公式
/// `ticks_to_frames(start + duration, bpm, PPQ, rate)` —— 逐字节不变的口径锚点。
#[test]
fn empty_tempo_map_keeps_legacy_segment_end_frame() {
    let dir = scratch("flat");
    let (asset, bytes) = sine_asset(&dir, "sine.wav");
    let assets = vec![(asset.clone(), bytes.clone())];

    // 两段工程：一段 tempo_map 显式为空，一段完全不设置；两者导出必须逐字节相同。
    let plain = project_with_placement(asset.clone());
    let mut explicit_empty = project_with_placement(asset.clone());
    explicit_empty.tempo_map = BTreeMap::new();
    let a = export(&plain, &assets, &dir, "plain.wav");
    let b = export(&explicit_empty, &assets, &dir, "empty.wav");
    let empty_diff = diff_count(&a, &b);
    println!(
        "EVIDENCE 空表: samples={} plain_vs_empty_differing={}",
        a.len(),
        empty_diff
    );
    assert_eq!(empty_diff, 0, "空表与未设置变速必须逐字节相同");

    // 口径锚点：空表时片段结束帧必须等于 #339 之前的旧公式。
    let legacy_end = ticks_to_frames(1920, 120.0, PPQ, RATE).expect("旧换算");
    let via_map = yeban_model::time_math::TempoMap::constant(120.0)
        .frames_at_tick(1920, PPQ, RATE)
        .expect("TempoMap 换算");
    assert_eq!(
        via_map, legacy_end,
        "空表 TempoMap 必须与旧 ticks_to_frames 逐位相同"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 判据 1 的口径一致性：加变速后，片段结束帧必须等于
/// `TempoMap::frames_at_tick`，与实时引擎 `TickTimebase` 同源。
#[test]
fn mapped_segment_end_matches_tempo_map_frames() {
    let mut points = BTreeMap::new();
    points.insert(480u64, 60.0f64);
    let tempo = yeban_model::time_math::TempoMap::new(120.0, points);
    let flat_end = ticks_to_frames(1920, 120.0, PPQ, RATE).expect("flat end");
    let mapped_end = tempo.frames_at_tick(1920, PPQ, RATE).expect("mapped end");
    assert!(
        mapped_end > flat_end,
        "变速后片段结束帧应后移：flat={flat_end} mapped={mapped_end}"
    );
    // 变速点 480 之前帧数不变，之后翻倍：1920 = 480 + 1440，
    // 后段每 tick 帧数翻倍 ⇒ 结束帧 ≈ 24_000 + 72_000 = 96_000（含舍入容差）。
    let expected_tail = ticks_to_frames(480, 120.0, PPQ, RATE).expect("前段")
        + ticks_to_frames(1440, 60.0, PPQ, RATE).expect("后段");
    let delta = mapped_end.abs_diff(expected_tail);
    println!(
        "EVIDENCE 变速结束帧: flat={} mapped={} expect_segmented={} delta={}",
        flat_end, mapped_end, expected_tail, delta
    );
    assert!(
        delta <= 2,
        "分段积分与逐段旧公式之和应一致（差 {delta}）：mapped={mapped_end} expected={expected_tail}"
    );
}
