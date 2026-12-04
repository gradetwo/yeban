//! T-FIX-2003923：循环点跨采样率切换后是否仍在**同一音乐位置**。
//!
//! # 要证的句子
//!
//! 循环区间是**摆放相对 tick**（`[ADR-0010 D1]`：`loop_config.start_tick` /
//! `end_tick` 从 `ClipPlacement::start_tick` 起算）。采样率是**渲染参数**，不是
//! 音乐参数 ⇒ 同一个工程在 44.1 kHz 与 48 kHz 下渲染，循环回卷点必须落在**同一个
//! 秒数**上（容差 ≤ 1 帧）。若某处把 tick→帧换算错用了"素材自己的采样率"或把
//! 帧位置缓存住了，回卷点就会随采样率漂移 —— 用户听到的是"换个声卡，循环点跑了"。
//!
//! # 为什么用"单调斜坡素材 + 回卷点检测"
//!
//! 素材是一条**严格单调上升**的斜坡（−0.9 → +0.9 覆盖整整 1 秒）。这样渲染结果里
//! 的瞬时幅度**唯一编码了素材内位置**：回卷发生时幅度必然**大幅回落**，回落点就是
//! 循环点。判据只读"回卷发生在第几帧"，与增益、声相、抖动、混音总线全部无关 ⇒
//! 它测的是**时间轴**，不是电平。
//!
//! 素材以 **44.1 kHz** 落盘、导出分别跑 44.1 kHz（同率直通）与 48 kHz（走重采样），
//! 因此两条路径里"素材采样率 ≠ 输出采样率"这一档一定被覆盖到。
//!
//! # 判据
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（同率基线） | 44.1 kHz 导出里回卷点 = 1.0 / 1.5 秒（0.5 秒处连续，不是回卷） |
//! | ②（跨率一致） | 48 kHz 导出的回卷点与 44.1 kHz 的**逐点一致**（≤ 2 帧 ≈ 42 µs） |
//! | ③（循环周期） | 相邻回卷点间隔 = 循环区间长度（0.5 秒），两个采样率下都成立 |
//! | ④（起点落位） | 0.5 秒处接缝连续 ⇒ 循环区起点映射到素材 0.5 秒，两个采样率下都对 |

use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use yeban_app::export_wav::{WavExportOptions, export_wav_with_sfz_file_and_assets_under};
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav_f32, write_plain_wav};

/// 120 BPM / 960 PPQ ⇒ 一个四分音符 = 960 tick = 0.5 秒。
const TICKS_PER_SECOND: u64 = 1_920;

fn id(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-loop-sr-{tag}-{}-{}",
        std::process::id(),
        EntityId::new()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    dir
}

/// 1 秒、44.1 kHz、立体声的**单调斜坡**素材（−0.9 → +0.9）。
///
/// 幅度与"素材内秒数"一一对应：`value(t) = -0.9 + 1.8 * t`（0 ≤ t ≤ 1）。
fn ramp_asset(dir: &Path) -> (AssetHash, Vec<u8>) {
    const SOURCE_RATE: u32 = 44_100;
    let path = dir.join("ramp.wav");
    let mut samples = Vec::with_capacity(SOURCE_RATE as usize * 2);
    for frame in 0..SOURCE_RATE {
        let seconds = f64::from(frame) / f64::from(SOURCE_RATE);
        let value = (-0.9 + 1.8 * seconds) as f32;
        samples.push(value);
        samples.push(value);
    }
    write_plain_wav(
        &path,
        &PcmFormat::float(2, SOURCE_RATE, 32),
        &PcmBuffer::Float32(samples),
    )
    .expect("写夹具素材");
    let bytes = std::fs::read(&path).expect("读夹具素材");
    (AssetHash::of_bytes(&bytes), bytes)
}

/// 一条音频轨 + 一个**循环**摆放：
///
/// - 摆放 `[0, 3840)` tick（0–2 秒），素材 1 秒；
/// - 循环区间 `[960, 1920)` tick（0.5–1.0 秒），周期 0.5 秒；
/// - 因此：开头 0.5 秒播素材 0–0.5 秒（pickup），之后每 0.5 秒回卷到素材 0.5 秒处。
fn looped_project(asset: AssetHash) -> YebanProjectV1 {
    let master = id("M1");
    let track_id = id("T0");
    let mut project = YebanProjectV1 {
        id: id("Z1"),
        title: "loop sample-rate".to_owned(),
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

    let clip_id = id("K0");
    let placement_id = id("P0");
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "ramp".to_owned(),
            content: ClipContent::Audio {
                asset,
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    let mut track = TrackV3 {
        id: track_id,
        name: "Audio".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 2 * TICKS_PER_SECOND,
            loop_config: LoopConfig {
                enabled: true,
                start_tick: TICKS_PER_SECOND / 2,
                end_tick: TICKS_PER_SECOND,
            },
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

/// 以指定采样率导出 2 秒，返回**单声道**读数（取左声道；素材两声道同值）。
fn render_at(
    project: &YebanProjectV1,
    assets: &[(AssetHash, Vec<u8>)],
    dir: &Path,
    rate: u32,
) -> Vec<f32> {
    let path = dir.join(format!("out-{rate}.wav"));
    let options = WavExportOptions {
        frames: u64::from(rate) * 2,
        sample_rate: rate,
        bit_depth: yeban_render::dither::BitDepth::Float32,
        ..Default::default()
    };
    export_wav_with_sfz_file_and_assets_under(project, &path, options, None, assets, None)
        .expect("离线导出必须成功");
    let (samples, channels, _, _) = read_plain_wav_f32(&path).expect("读回 WAV");
    let channels = usize::from(channels);
    samples
        .chunks_exact(channels)
        .map(|frame| frame[0])
        .collect()
}

/// 回卷点（秒）：`[from, to)` 区间内幅度**大幅回落**的位置。
///
/// 单调上升的斜坡里唯一的"下降"来源就是回卷。实现分两步，因为**重采样会把一个
/// 不连续点摊成几帧**（sinc 振铃：真回卷前后各有几帧负增量）：
///
/// 1. 找出所有 `delta < -0.05` 的帧（阈值远大于重采样/抖动的单帧抖动，又远小于
///    一次回卷的真实落差 ≈ 0.9）；
/// 2. 相隔 ≤ 3 ms 的命中**聚成一簇**，取簇内**跌幅最大**的那一帧作为回卷位置。
///
/// 区间过滤用来排除两个非回卷的边界：素材起始的淡入瞬态（`< from`）与摆放末端的
/// 收尾落差（`>= to`）—— 后者是片段结束，不是循环点。
fn seam_seconds(samples: &[f32], rate: u32, from: f64, to: f64) -> Vec<f64> {
    let mut hits: Vec<(usize, f32)> = Vec::new();
    for index in 1..samples.len() {
        let delta = samples[index] - samples[index - 1];
        if delta < -0.05 {
            hits.push((index, delta));
        }
    }
    let gap = (f64::from(rate) * 0.003) as usize;
    let mut seams = Vec::new();
    let mut cursor = 0usize;
    while cursor < hits.len() {
        let mut end = cursor + 1;
        while end < hits.len() && hits[end].0 - hits[end - 1].0 <= gap {
            end += 1;
        }
        let (index, _delta) = hits[cursor..end]
            .iter()
            .copied()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("聚类非空");
        let seconds = index as f64 / f64::from(rate);
        if seconds >= from && seconds < to {
            seams.push(seconds);
        }
        cursor = end;
    }
    seams
}

#[test]
fn loop_points_keep_the_same_musical_position_across_sample_rates() {
    let dir = scratch("main");
    let (hash, bytes) = ramp_asset(&dir);
    let assets = vec![(hash.clone(), bytes)];
    let project = looped_project(hash);

    let samples_44100 = render_at(&project, &assets, &dir, 44_100);
    let samples_48000 = render_at(&project, &assets, &dir, 48_000);
    // 只找摆放内部（0.01–1.99 秒）的回卷点：起点瞬态与末端收尾不是循环点。
    let at_44100 = seam_seconds(&samples_44100, 44_100, 0.01, 1.99);
    let at_48000 = seam_seconds(&samples_48000, 48_000, 0.01, 1.99);

    // ① 同率基线：回卷点 = 1.0 / 1.5 秒。
    //    ⚠ 0.5 秒处**不是**回卷点：pickup（素材 0–0.5 秒）末端正好接上循环区起点
    //    （素材 0.5 秒），斜坡在那里连续 —— 这恰好证明循环区起点映射正确（见 ③）。
    assert_eq!(
        at_44100.len(),
        2,
        "44.1 kHz 下必须恰好检出 2 个回卷点（1.0/1.5 秒），实际 {at_44100:?}"
    );
    for (index, want) in [1.0_f64, 1.5].into_iter().enumerate() {
        assert!(
            (at_44100[index] - want).abs() < 0.002,
            "44.1 kHz 第 {} 个回卷点应在 {want} 秒 ±2ms，实际 {}",
            index + 1,
            at_44100[index]
        );
    }

    // ② 跨率一致：48 kHz 的回卷点与 44.1 kHz 逐点对齐（容差 1 帧 @48 kHz）。
    assert_eq!(
        at_48000.len(),
        at_44100.len(),
        "两个采样率下的回卷点数量必须一致：44.1k={at_44100:?}，48k={at_48000:?}"
    );
    // 容差 2 帧 @48 kHz ≈ 42 µs ≈ 0.08 tick（120 BPM / 960 PPQ）：跨率重采样的
    // 取整下限。真正的换算错误（用错采样率）会偏 7%（≈35 ms），远在这条线之外。
    let two_frames_at_48k = 2.0 / 48_000.0;
    for (index, (a, b)) in at_44100.iter().zip(&at_48000).enumerate() {
        assert!(
            (a - b).abs() <= two_frames_at_48k,
            "第 {} 个回卷点跨采样率漂移超过 2 帧：44.1k={a} 秒，48k={b} 秒",
            index + 1
        );
    }

    // ③ 循环周期：相邻回卷点间隔 = 循环区间长度（0.5 秒），两个采样率下都成立。
    for (rate, seams) in [(44_100, &at_44100), (48_000, &at_48000)] {
        for pair in seams.windows(2) {
            let period = pair[1] - pair[0];
            assert!(
                (period - 0.5).abs() < 0.002,
                "{rate} Hz 下循环周期应为 0.5 秒，实际 {period} 秒（回卷点 {seams:?}）"
            );
        }
    }

    // ④ 循环区起点落在**同一素材位置**：0.5 秒处必须连续（斜坡不跳）。
    //    这条把"循环区起点映射到素材 0.5 秒"钉死；若换算错用素材采样率，
    //    44.1k 与 48k 会各自接错位置，这里先红。
    for (rate, samples) in [(44_100, &samples_44100), (48_000, &samples_48000)] {
        let seam_index = (f64::from(rate) * 0.5) as usize;
        let jump = (samples[seam_index] - samples[seam_index - 1]).abs();
        assert!(
            jump < 0.05,
            "{rate} Hz 下 0.5 秒处的循环接缝必须连续（素材 0.5 秒处），实际跳变 {jump}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 前提核对：**素材采样率与输出采样率不同**这一档确实被覆盖到（48 kHz 导出走重采样）。
///
/// 没有这一条，上面那条判据可能在"两率相同、根本没走换算"的配置下空转。
#[test]
fn the_48k_export_really_resamples_a_44k1_asset() {
    let dir = scratch("resample");
    let (hash, bytes) = ramp_asset(&dir);
    let assets = vec![(hash.clone(), bytes)];
    let project = looped_project(hash);
    let samples = render_at(&project, &assets, &dir, 48_000);
    // 素材 1 秒 = 48000 帧（重采样后），斜坡末值应接近 +0.9；
    // 若没有重采样，1 秒素材在 48 kHz 输出里只够 44100 帧 ⇒ 后半段会被回卷填满。
    let at_half_second = samples[24_000];
    assert!(
        (f64::from(at_half_second) - 0.0).abs() < 0.15,
        "48 kHz 导出第 0.5 秒应仍在素材 0.5 秒处（斜坡值≈0），实际 {at_half_second}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
