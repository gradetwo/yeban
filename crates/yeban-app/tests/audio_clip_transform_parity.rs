//! T-FIX-2005297 验收：音频片段的弹性拉伸 / 音高移动在**离线导出**与
//! **实时走带**两条腿上必须一致。
//!
//! 两条判据：① 2× 拉伸 ⇒ 输出时长翻倍、基频不变；② +1200 音分 ⇒ 时长不变、
//! 440 Hz 移到约 880 Hz。两条都同时读实时快照与 `--export-wav` 生产入口。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::cli::{self, run_batch};
use yeban_app::host::ProductionLoop;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_model::container::write_project_container;
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, RoutingEdge,
    RoutingGraph, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav, write_plain_wav};

const RATE: u32 = 48_000;
const BPM: f64 = 120.0;
const START_TICK: u64 = 4_800;
const DURATION_TICKS: u64 = 4_800;
const ASSET_FRAMES: usize = 120_000;
const I24_SCALE: f32 = 8_388_608.0;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-transform-parity-{tag}-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn project_with_audio(asset: AssetHash, stretch: f32, pitch: f32) -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let clip = EntityId::new();
    let placement = EntityId::new();
    let mut tracks = BTreeMap::new();
    tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Audio".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        },
    );
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    let mut clip_pool = BTreeMap::new();
    clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "take".to_owned(),
            content: ClipContent::Audio {
                asset,
                gain_db: 0.0,
                stretch_ratio: stretch,
                pitch_shift_cents: pitch,
            },
        },
    );
    let mut routing = RoutingGraph {
        nodes: vec![track, master],
        ..RoutingGraph::default()
    };
    let edge = EntityId::new();
    routing.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: track,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let mut placements = BTreeMap::new();
    placements.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: START_TICK,
            duration_ticks: DURATION_TICKS,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut project = YebanProjectV1 {
        bpm: BPM,
        master_bus_track_id: master,
        tracks,
        routing_graph: routing,
        clip_pool,
        ..YebanProjectV1::default()
    };
    project.tracks.get_mut(&track).expect("音频轨在表里").clips = placements;
    project.validate().expect("弹性参数在值域内");
    project
}

fn pool_source(
    pool: Rc<RefCell<BTreeMap<AssetHash, Vec<u8>>>>,
) -> yeban_app::audio_inject::AudioAssetSource {
    Box::new(move |hash| pool.borrow().get(hash).cloned())
}

fn realtime_channels(
    project: &YebanProjectV1,
    hash: AssetHash,
    bytes: Vec<u8>,
    quanta: usize,
) -> (Vec<f32>, Vec<f32>) {
    let pool: Rc<RefCell<BTreeMap<AssetHash, Vec<u8>>>> = Rc::new(RefCell::new(BTreeMap::new()));
    pool.borrow_mut().insert(hash, bytes);
    let production =
        ProductionLoop::start_with_audio_source(project, 0, Some(pool_source(Rc::clone(&pool))))
            .expect("产品装配点必须建起一代引擎");
    let engine = production.engine_handle();
    engine.borrow_mut().play();
    let mut left = Vec::with_capacity(quanta * DEFAULT_BLOCK_FRAMES);
    let mut right = Vec::with_capacity(quanta * DEFAULT_BLOCK_FRAMES);
    let mut block = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * 2];
    let mut host = engine.borrow_mut();
    let runtime = host
        .runtime_for_criteria()
        .expect("刚 reload 过的宿主必须有控制线程可用的运行时");
    for _ in 0..quanta {
        block.fill(0.0);
        runtime.process_quantum(&mut block, 2);
        for [left_sample, right_sample] in block.as_chunks::<2>().0 {
            left.push(*left_sample);
            right.push(*right_sample);
        }
    }
    (left, right)
}

fn offline_channels(
    dir: &Path,
    tag: &str,
    project: &YebanProjectV1,
    bytes: &[u8],
) -> (Vec<f32>, Vec<f32>) {
    let hash = AssetHash::of_bytes(bytes);
    let mut assets = BTreeMap::new();
    assets.insert(hash, bytes.to_vec());
    let container = write_project_container(project, b"", &assets).expect("写容器");
    let container_path = dir.join(format!("{tag}.yeban"));
    std::fs::write(&container_path, &container).expect("落容器文件");
    let out = dir.join(format!("{tag}.wav"));
    let options = cli::parse(&[
        "--headless".to_owned(),
        "--open".to_owned(),
        container_path.display().to_string(),
        "--export-wav".to_owned(),
        out.display().to_string(),
        "--wav-seconds".to_owned(),
        "8".to_owned(),
    ])
    .expect("命令行必须可解析");
    run_batch(&options).expect("生产导出入口必须成功");
    let (format, buffer) = read_plain_wav(&out).expect("导出 WAV 必须可回读");
    assert_eq!(format.channels, 2, "离线导出必须是立体声");
    let interleaved: Vec<f32> = match &buffer {
        PcmBuffer::Int24(values) => values.iter().map(|v| *v as f32 / I24_SCALE).collect(),
        other => panic!("默认导出必须是 24-bit 整数: {other:?}"),
    };
    let mut left = Vec::with_capacity(interleaved.len() / 2);
    let mut right = Vec::with_capacity(interleaved.len() / 2);
    for [left_sample, right_sample] in interleaved.as_chunks::<2>().0 {
        left.push(*left_sample);
        right.push(*right_sample);
    }
    (left, right)
}

fn sine_wav(dir: &Path, tag: &str, frames: usize, frequency: f64) -> Vec<u8> {
    let path = dir.join(format!("{tag}-src.wav"));
    let samples: Vec<i16> = (0..frames)
        .map(|frame| {
            let phase = std::f64::consts::TAU * frequency * frame as f64 / f64::from(RATE);
            (phase.sin() * 8_192.0).round() as i16
        })
        .collect();
    write_plain_wav(
        &path,
        &PcmFormat::integer(1, RATE, 16),
        &PcmBuffer::Int16(samples),
    )
    .expect("写正弦夹具 WAV");
    std::fs::read(&path).expect("读正弦夹具 WAV")
}

fn crossing_hz(samples: &[f32], from: usize, to: usize) -> f64 {
    let mut previous: Option<f32> = None;
    let mut crossings = 0_u64;
    for sample in &samples[from..to] {
        if *sample == 0.0 {
            continue;
        }
        if previous.is_some_and(|prev| (prev > 0.0) != (*sample > 0.0)) {
            crossings = crossings.saturating_add(1);
        }
        previous = Some(*sample);
    }
    crossings as f64 * f64::from(RATE) / (2.0 * (to - from) as f64)
}

fn rms(samples: &[f32], range: core::ops::Range<usize>) -> f32 {
    let sum: f64 = samples[range]
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / 94_000.0).sqrt() as f32
}

#[test]
fn realtime_and_offline_agree_on_stretch_and_pitch_shift() {
    let dir = scratch("cases");
    let window = 122_000..216_000;
    let cases: [(&str, f32, f32, f64, usize); 2] = [
        ("stretch-2x", 2.0, 0.0, 440.0, 3_000),
        ("pitch-up-octave", 1.0, 1_200.0, 880.0, 2_000),
    ];
    for (tag, stretch, pitch, expected_hz, quanta) in cases {
        let bytes = sine_wav(&dir, tag, ASSET_FRAMES, 440.0);
        let hash = AssetHash::of_bytes(&bytes);
        let project = project_with_audio(hash.clone(), stretch, pitch);
        let realtime = realtime_channels(&project, hash, bytes.clone(), quanta);
        let offline = offline_channels(&dir, tag, &project, &bytes);
        let rt_hz = crossing_hz(&realtime.0, window.start, window.end);
        let of_hz = crossing_hz(&offline.0, window.start, window.end);
        let rt_rms = rms(&realtime.0, window.clone());
        let of_rms = rms(&offline.0, window.clone());
        println!(
            "[T-FIX-2005297/{tag}] 基频 实时={rt_hz:.2} 离线={of_hz:.2}（期望 {expected_hz}）；\
             RMS 实时={rt_rms:.6} 离线={of_rms:.6}；帧数 实时={} 离线={}",
            realtime.0.len(),
            offline.0.len()
        );
        assert!(
            (rt_hz - expected_hz).abs() <= 6.0,
            "{tag}: 实时基频 {rt_hz:.2} Hz，期望 {expected_hz} Hz"
        );
        assert!(
            (of_hz - expected_hz).abs() <= 6.0,
            "{tag}: 离线基频 {of_hz:.2} Hz，期望 {expected_hz} Hz"
        );
        assert!(
            (rt_hz - of_hz).abs() <= 2.0,
            "{tag}: 离线与实时基频必须一致：{of_hz:.2} vs {rt_hz:.2}"
        );
        assert!(
            (rt_rms - of_rms).abs() <= 1e-4 + 0.01 * of_rms.max(1e-6),
            "{tag}: RMS 实时 {rt_rms} vs 离线 {of_rms}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
