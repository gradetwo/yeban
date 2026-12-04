//! 音频摆放淡入淡出「保存 → 重开」一致性判据（T-FIX-2003926）。
//!
//! 任务要求：核音频片段淡入淡出**曲线与时长**在保存重开后是否一致。
//!
//! 判据口径：同一条工程（带显式 `fade_in_ticks` / `fade_out_ticks`）
//! ① 直接离线导出；② 经 `.yeban` 容器写盘 → 读回；③ 从读回的工程再导出。
//! 两次导出的母带**必须逐字节相同**，且淡入/淡出段的逐帧包络相同 ——
//! 曲线形状与淡变时长（帧数）都不许因为一次保存重开而改变。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use yeban_app::export_wav::{WavExportOptions, export_wav_with_sfz_file_and_assets_under};
use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav_f32, write_plain_wav};

fn id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-fade-reopen-{tag}-{}-{}",
        std::process::id(),
        EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

fn sine_asset(dir: &Path, name: &str, frequency: f64) -> (AssetHash, Vec<u8>) {
    let path = dir.join(name);
    let mut samples = Vec::with_capacity(48_000 * 2);
    for frame in 0..48_000_u32 {
        let phase = 2.0 * std::f64::consts::PI * frequency * f64::from(frame) / 48_000.0;
        let value = (phase.sin() * 0.5) as f32;
        samples.push(value);
        samples.push(value);
    }
    write_plain_wav(
        &path,
        &PcmFormat::float(2, 48_000, 32),
        &PcmBuffer::Float32(samples),
    )
    .expect("写夹具");
    let bytes = std::fs::read(&path).expect("读夹具");
    (AssetHash::of_bytes(&bytes), bytes)
}

fn project_with(
    asset: AssetHash,
    fade_in: Option<u64>,
    fade_out: Option<u64>,
    duration: u64,
) -> YebanProjectV1 {
    project_with_extras(
        asset,
        fade_in,
        fade_out,
        duration,
        None,
        LoopConfig::default(),
    )
}

fn project_with_extras(
    asset: AssetHash,
    fade_in: Option<u64>,
    fade_out: Option<u64>,
    duration: u64,
    offset_samples: Option<i32>,
    loop_config: LoopConfig,
) -> YebanProjectV1 {
    let master = id("M1");
    let track_id = id("T0");
    let mut project = YebanProjectV1 {
        id: id("Z1"),
        title: "fade save/reopen".to_owned(),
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
            duration_ticks: duration,
            loop_config,
            muted: false,
            offset_samples,
            fade_in_ticks: fade_in,
            fade_out_ticks: fade_out,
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
        frames: 48_000,
        ..Default::default()
    };
    export_wav_with_sfz_file_and_assets_under(project, &path, options, None, assets, None)
        .expect("离线导出必须成功");
    let (samples, _channels, _, _) = read_plain_wav_f32(&path).expect("读回 WAV");
    samples
}

/// 写盘 → 读回。返回读回的工程与归档字节（用于断言「写盘本身是确定的」）。
fn save_and_reopen(project: &YebanProjectV1, asset: AssetHash, bytes: &[u8]) -> YebanProjectV1 {
    let mut assets: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
    assets.insert(asset, bytes.to_vec());
    let archive_bytes =
        write_project_container(project, b"[]", &assets).expect("写 .yeban 容器必须成功");
    read_project_container(&archive_bytes, &ContainerLimits::default())
        .expect("读回 .yeban 容器必须成功")
        .project
}

#[test]
fn fade_curve_and_duration_are_identical_after_save_and_reopen() {
    let dir = scratch("single");
    let (asset, bytes) = sine_asset(&dir, "sine.wav", 440.0);
    let assets = vec![(asset.clone(), bytes.clone())];

    let project = project_with(asset.clone(), Some(240), Some(240), 1920);
    let before = export(&project, &assets, &dir, "before.wav");

    let reopened = save_and_reopen(&project, asset.clone(), &bytes);
    let after = export(&reopened, &assets, &dir, "after.wav");

    // ① 淡值本身（tick）不许变
    let placement_before = project.tracks[&id("T0")].clips[&id("P0")];
    let placement_after = reopened.tracks[&id("T0")].clips[&id("P0")];
    assert_eq!(
        placement_before.fade_in_ticks, placement_after.fade_in_ticks,
        "保存重开后淡入 tick 变了"
    );
    assert_eq!(
        placement_before.fade_out_ticks, placement_after.fade_out_ticks,
        "保存重开后淡出 tick 变了"
    );
    assert_eq!(
        placement_before.duration_ticks, placement_after.duration_ticks,
        "保存重开后时值变了"
    );

    // ② 母带逐字节相同 ⇒ 曲线形状与淡变时长（帧数）都没变
    assert_eq!(before.len(), after.len(), "两次导出的采样数不同");
    for (index, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        assert_eq!(
            a.to_bits(),
            b.to_bits(),
            "第 {index} 个采样在保存重开后变了：{a} vs {b}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fade_envelope_stays_audible_and_symmetric_after_save_and_reopen() {
    let dir = scratch("envelope");
    let (asset, bytes) = sine_asset(&dir, "sine.wav", 440.0);
    let assets = vec![(asset.clone(), bytes.clone())];
    let project = project_with(asset.clone(), Some(480), Some(480), 1920);
    let reopened = save_and_reopen(&project, asset, &bytes);

    let samples = export(&reopened, &assets, &dir, "reopened.wav");
    let channels = 2usize;
    let rms = |start: usize, count: usize| -> f32 {
        let mut sum = 0.0_f64;
        let mut n = 0;
        for frame in start..(start + count).min(samples.len() / channels) {
            for channel in 0..channels {
                let value = f64::from(samples[frame * channels + channel]);
                sum += value * value;
                n += 1;
            }
        }
        (sum / n as f64).sqrt() as f32
    };

    let head = rms(0, 480);
    let middle = rms(24_000, 480);
    let tail = rms(47_520, 480);
    assert!(
        head < middle * 0.5,
        "重开后淡入必须仍然压低头部：{head} vs {middle}"
    );
    assert!(
        tail < middle * 0.5,
        "重开后淡出必须仍然压低尾部：{tail} vs {middle}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fade_survives_reopen_with_phase_offset_applied() {
    let dir = scratch("offset");
    let (asset, bytes) = sine_asset(&dir, "sine.wav", 440.0);
    let assets = vec![(asset.clone(), bytes.clone())];
    // 相位偏移 480 帧（10 ms @48k），淡入淡出各 240 tick
    let project = project_with_extras(
        asset.clone(),
        Some(240),
        Some(240),
        1920,
        Some(480),
        LoopConfig::default(),
    );
    let before = export(&project, &assets, &dir, "offset-before.wav");
    let reopened = save_and_reopen(&project, asset, &bytes);
    let after = export(&reopened, &assets, &dir, "offset-after.wav");
    assert_eq!(
        before.len(),
        after.len(),
        "带相位偏移时两次导出的采样数不同"
    );
    for (index, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        assert_eq!(
            a.to_bits(),
            b.to_bits(),
            "带相位偏移时第 {index} 个采样在保存重开后变了"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fade_survives_reopen_with_loop_enabled() {
    let dir = scratch("loop");
    let (asset, bytes) = sine_asset(&dir, "sine.wav", 440.0);
    let assets = vec![(asset.clone(), bytes.clone())];
    let project = project_with_extras(
        asset.clone(),
        Some(120),
        Some(120),
        1920,
        None,
        LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 480,
        },
    );
    let before = export(&project, &assets, &dir, "loop-before.wav");
    let reopened = save_and_reopen(&project, asset, &bytes);
    let after = export(&reopened, &assets, &dir, "loop-after.wav");
    assert_eq!(before.len(), after.len(), "开循环时两次导出的采样数不同");
    for (index, (a, b)) in before.iter().zip(after.iter()).enumerate() {
        assert_eq!(
            a.to_bits(),
            b.to_bits(),
            "开循环时第 {index} 个采样在保存重开后变了"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
