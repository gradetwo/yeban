//! T-FIX-2020316：合成大采样工程冷启采样解码峰值 RSS 实测。
//!
//! 固定口径（ISS-MY88SW87-E0811E 的剩余峰值形态）：
//! - 1 条 31.8M 帧、44.1 kHz、立体声、32-bit float WAV 采样（254.4 MB 源字节）；
//! - 工程采样率 96 kHz（采样被重采样到 69.26M 帧 = 554 MB f32）；
//! - 冷启主链路：`EngineHost::prewarm_project_assets`（后台解码+重采样）→
//!   `install_prewarmed_assets` → `reload`（arm 音频片段进快照）。
//!
//! 读数取 `/proc/self/status` 的 `VmHWM`（进程峰值 RSS 高水位，kB）与 `VmRSS`。
//! 无头测试进程口径（无 Slint 窗口/无声卡）；同机同口径对比前后。
//!
//! 重型样本默认 ignore，显式运行：
//!
//! `cargo test -p yeban-app --features ui-test-port --test t20261229_large_sample_cold_start_rss -- --ignored --nocapture`

use yeban_app::engine_host::EngineHost;
use yeban_model::project::{SampleRate, TrackKind, TrackV3};
use yeban_model::{
    AssetHash, AssetMetadata, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MediaKind,
    RoutingGraph, YebanProjectV1,
};

fn status_kb(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field)
            && let Some(rest) = rest.strip_prefix(':')
        {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .expect("parse status kB");
        }
    }
    panic!("status 缺字段 {field}");
}

/// 31.8M 帧 44.1 kHz 立体声 32-bit float WAV（数据区非零填充，实际提交物理页）。
fn make_large_wav(frames: usize) -> Vec<u8> {
    const CHANNELS: usize = 2;
    const BITS: u16 = 32;
    const SAMPLE_RATE: u32 = 44_100;
    let data_len = frames * CHANNELS * (BITS as usize / 8);
    let data_len_u32 = u32::try_from(data_len).expect("data len fits u32");
    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len_u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&3_u16.to_le_bytes()); // IEEE float
    wav.extend_from_slice(&(CHANNELS as u16).to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * (CHANNELS * BITS as usize / 8) as u32).to_le_bytes());
    wav.extend_from_slice(&((CHANNELS * BITS as usize / 8) as u16).to_le_bytes());
    wav.extend_from_slice(&BITS.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len_u32.to_le_bytes());
    let start = wav.len();
    wav.resize(start + data_len, 0);
    // 1 KB 非零浮点块循环填充：避免 calloc 零页共享掩盖 RSS，且 memcpy 够快。
    let pattern: Vec<u8> = (0..256usize)
        .flat_map(|i| {
            let value = ((i % 17) as f32 / 32.0 - 0.25) * 0.001;
            value.to_le_bytes()
        })
        .collect();
    let data = &mut wav[start..];
    let mut offset = 0usize;
    while offset < data.len() {
        let take = pattern.len().min(data.len() - offset);
        data[offset..offset + take].copy_from_slice(&pattern[..take]);
        offset += take;
    }
    wav
}

fn large_sample_project(hash: &AssetHash, wav_bytes: &[u8], frames: usize) -> YebanProjectV1 {
    let mut project = YebanProjectV1::default();
    project.audio_config.sample_rate = SampleRate::Hz96000;
    let master = EntityId::new();
    project.master_bus_track_id = master;
    let track_id = EntityId::new();
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Large Sample".to_owned(),
            content: ClipContent::Audio {
                asset: hash.clone(),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );
    let mut track = TrackV3 {
        id: track_id,
        name: "Large Audio".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 960,
            ..ClipPlacement::default()
        },
    );
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph = RoutingGraph {
        nodes: vec![master, track_id],
        ..RoutingGraph::default()
    };
    project.routing_graph.sort_nodes();
    project.assets.insert(
        hash.clone(),
        AssetMetadata {
            hash: hash.clone(),
            original_path: "synthetic/large-31.8m-44k1-stereo-f32.wav".to_owned(),
            byte_len: u64::try_from(wav_bytes.len()).unwrap_or(u64::MAX),
            media_kind: MediaKind::Audio,
            license: "generated".to_owned(),
            frames: Some(u64::try_from(frames).unwrap_or(u64::MAX)),
            sample_rate: Some(44_100),
        },
    );
    project
}

#[test]
#[ignore = "RSS benchmark (31.8M frames, ~1.6 GB peak): run with --ignored --nocapture"]
fn synthetic_large_sample_cold_start_peak_rss() {
    let frames = std::env::var("YEBAN_BENCH_FRAMES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(31_800_000);
    let rss_start = status_kb("VmRSS");
    let hwm_start = status_kb("VmHWM");
    let wav = make_large_wav(frames);
    let wav_bytes = wav.len();
    let hash = AssetHash::of_bytes(&wav);
    let project = large_sample_project(&hash, &wav, frames);
    let assets = vec![(hash, wav)];
    let rss_loaded = status_kb("VmRSS");
    let hwm_loaded = status_kb("VmHWM");

    let t0 = std::time::Instant::now();
    let prewarmed = EngineHost::prewarm_project_assets(&project, &assets, None, &|| false);
    let prewarm_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let rss_after_prewarm = status_kb("VmRSS");
    let hwm_after_prewarm = status_kb("VmHWM");

    let mut host = EngineHost::new();
    host.set_quiet_diagnostics(true);
    host.install_prewarmed_assets(prewarmed);
    let report = host
        .reload(&project, 1)
        .expect("reload synthetic large project");
    assert_eq!(report.tracks, 2, "master + audio track");
    let audio_report = host.audio_clip_report();
    assert_eq!(audio_report.injected_assets, 1, "大采样必须注入成功");
    assert_eq!(audio_report.resampled_assets, 1, "44.1k→96k 必须重采样");
    assert_eq!(
        audio_report.skipped.len(),
        0,
        "不得静默跳过: {:?}",
        audio_report.skipped
    );
    assert!(audio_report.spans_attached >= 1, "至少一个音频摆放接上 PCM");
    let readings = host.audio_cache_readings();
    let rss_after_reload = status_kb("VmRSS");
    let hwm_after_reload = status_kb("VmHWM");

    println!(
        "[large-sample-rss] frames={frames} wav_bytes={wav_bytes} project_rate=96000 \
         source_rate=44100 decoded_f32_bytes={decoded} resampled_f32_bytes={resampled} \
         rss_start_kb={rss_start} hwm_start_kb={hwm_start} \
         rss_loaded_kb={rss_loaded} hwm_loaded_kb={hwm_loaded} \
         prewarm_ms={prewarm_ms:.1} \
         rss_after_prewarm_kb={rss_after_prewarm} hwm_after_prewarm_kb={hwm_after_prewarm} \
         rss_after_reload_kb={rss_after_reload} hwm_after_reload_kb={hwm_after_reload} \
         peak_rss_mb={:.1} final_rss_mb={:.1} decodes={} resamples={}",
        hwm_after_reload as f64 / 1024.0,
        rss_after_reload as f64 / 1024.0,
        readings.decodes,
        readings.resamples,
        decoded = frames * 2 * 4,
        resampled = (frames as f64 * 96_000.0 / 44_100.0).round() as usize * 2 * 4,
    );
}
