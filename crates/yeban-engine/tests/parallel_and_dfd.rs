//! 端到端集成测试：
//! 1. 音频实时线程多核并行子图调度与单线程逐位等价性（`[ARCH-DET-001]`）。
//! 2. SFZ 磁盘流式读取（DFD）从 RAM 预加载头无缝衔接到后台磁盘流的端到端立体声发声与槽位回收。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use yeban_engine::{
    block::DEFAULT_BLOCK_FRAMES,
    dfd::{DfdSampleDesc, DfdStreamer},
    meter::meter_channel,
    ring::{EngineEvent, TransportCommand, event_channel},
    rt::EngineRuntime,
    sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool},
    snapshot::{EngineSnapshot, SnapshotSlot, retire_channel},
};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, RoutingEdge,
    RoutingGraph, RoutingKind, SampleRate, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_sfz::ParseLimits;

fn build_multitrack_project(track_count: usize) -> YebanProjectV1 {
    let master_id = EntityId::new();
    let mut project = YebanProjectV1 {
        master_bus_track_id: master_id,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    project.tracks.clear();
    project.clip_pool.clear();

    let mut nodes = vec![master_id];
    let mut edges = BTreeMap::new();
    let master = TrackV3 {
        id: master_id,
        name: "Master".to_owned(),
        kind: TrackKind::Master,
        ..TrackV3::default()
    };
    project.tracks.insert(master_id, master);

    for idx in 0..track_count {
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();

        let base_pitch = 48u8 + (idx as u8 * 4);
        let mut notes = BTreeMap::new();
        for (start, pitch, vel) in [
            (0u64, base_pitch, 100u8),
            (120, base_pitch + 4, 96),
            (240, base_pitch + 7, 92),
            (480, base_pitch + 12, 104),
        ] {
            let note_id = EntityId::new();
            let mut note = MidiNote::new(note_id, start, pitch, 480);
            note.velocity = vel;
            notes.insert(note_id, note);
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("Clip {idx}"),
                content: ClipContent::Midi { notes },
            },
        );

        let mut clips = BTreeMap::new();
        clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 1_920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let track = TrackV3 {
            id: track_id,
            name: format!("Synth {idx}"),
            kind: TrackKind::Midi,
            volume_db: -6.0 - (idx as f32 * 0.5),
            pan: -0.6 + (idx as f32 * 0.24),
            clips,
            ..TrackV3::default()
        };
        project.tracks.insert(track_id, track);
        nodes.push(track_id);
        let edge_id = EntityId::new();
        edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );
    }

    project.routing_graph = RoutingGraph {
        nodes,
        edges,
        ..RoutingGraph::default()
    };
    project
}

fn render_project_with_workers(
    project: &YebanProjectV1,
    workers: usize,
    quanta: usize,
) -> (Vec<f32>, yeban_engine::rt_pool::RtPoolStats) {
    let snapshot = EngineSnapshot::from_project(project, 1).expect("多轨工程应能编译快照");
    let slot = Arc::new(SnapshotSlot::new(snapshot));
    let (retire_tx, _retire_rx) = retire_channel(64);
    let (mut event_tx, event_rx) = event_channel(64);
    let (meter_tx, _meter_rx) = meter_channel(4096);

    let mut runtime = EngineRuntime::new(&slot, retire_tx, event_rx, meter_tx);
    runtime.set_parallel_workers(workers);
    assert_eq!(
        event_tx.publish(&[EngineEvent::Transport {
            command: TransportCommand::Play,
        }]),
        1,
        "Play 事件应能入队"
    );

    let mut out = vec![0.0f32; quanta * DEFAULT_BLOCK_FRAMES * 2];
    for q in 0..quanta {
        let start = q * DEFAULT_BLOCK_FRAMES * 2;
        let end = start + DEFAULT_BLOCK_FRAMES * 2;
        runtime.process_quantum(&mut out[start..end], 2);
    }
    let stats = runtime.parallel_pool_stats();
    (out, stats)
}

#[test]
fn parallel_multitrack_bit_identical_to_serial() {
    let project = build_multitrack_project(6);
    let quanta = 64;

    let (serial_out, serial_stats) = render_project_with_workers(&project, 0, quanta);
    let (parallel_out, parallel_stats) = render_project_with_workers(&project, 3, quanta);

    assert_eq!(serial_out.len(), parallel_out.len());
    let peak = serial_out
        .iter()
        .fold(0.0f32, |acc, &sample| acc.max(sample.abs()));
    assert!(peak > 0.01, "多轨工程输出应非静音，实际峰值={peak}");

    for (i, (&s, &p)) in serial_out.iter().zip(parallel_out.iter()).enumerate() {
        assert_eq!(
            s.to_bits(),
            p.to_bits(),
            "多核并行输出与单线程基线在样本 {i} 处不逐位一致: serial={s} parallel={p}"
        );
    }

    assert_eq!(serial_stats.worker_count, 0);
    assert_eq!(serial_stats.waves_dispatched, 0);
    assert_eq!(parallel_stats.worker_count, 3);
    assert_eq!(parallel_stats.waves_dispatched, quanta as u64);
    assert_eq!(
        parallel_stats.tasks_executed_on_workers + parallel_stats.tasks_executed_inline,
        (quanta * 6) as u64
    );
    assert!(
        parallel_stats.tasks_executed_on_workers > 0,
        "多核工作线程应实际分担并行轨道任务"
    );
}

fn write_stereo_pcm16_wav(path: &std::path::Path, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let channels: u16 = 2;
    let sample_rate: u32 = 48_000;
    let bits_per_sample: u16 = 16;
    let block_align: u16 = channels * (bits_per_sample / 8);
    let byte_rate: u32 = sample_rate * u32::from(block_align);
    let data_bytes: u32 = (frames * usize::from(block_align)) as u32;
    let riff_size: u32 = 36 + data_bytes;

    let mut file = File::create(path).expect("应能创建临时 WAV 文件");
    file.write_all(b"RIFF").unwrap();
    file.write_all(&riff_size.to_le_bytes()).unwrap();
    file.write_all(b"WAVE").unwrap();
    file.write_all(b"fmt ").unwrap();
    file.write_all(&16u32.to_le_bytes()).unwrap();
    file.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    file.write_all(&channels.to_le_bytes()).unwrap();
    file.write_all(&sample_rate.to_le_bytes()).unwrap();
    file.write_all(&byte_rate.to_le_bytes()).unwrap();
    file.write_all(&block_align.to_le_bytes()).unwrap();
    file.write_all(&bits_per_sample.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&data_bytes.to_le_bytes()).unwrap();

    let mut expected_l = Vec::with_capacity(frames);
    let mut expected_r = Vec::with_capacity(frames);
    for i in 0..frames {
        // 左声道正向斜波，右声道负向斜波，便于区分立体声声道与位置偏移。
        let l_i16 = (((i % 2000) as i32 - 1000) * 20) as i16;
        let r_i16 = (-(((i % 1500) as i32 - 750) * 24)) as i16;
        file.write_all(&l_i16.to_le_bytes()).unwrap();
        file.write_all(&r_i16.to_le_bytes()).unwrap();
        expected_l.push(f32::from(l_i16) / 32_768.0);
        expected_r.push(f32::from(r_i16) / 32_768.0);
    }
    file.flush().unwrap();
    (expected_l, expected_r)
}

#[test]
fn sfz_dfd_voice_streams_past_preload_head_bit_accurately() {
    let total_frames = 20_000usize;
    let preload_frames = 4_096usize;
    let tmp_path = std::env::temp_dir().join(format!(
        "yeban_dfd_e2e_{}_{}.wav",
        std::process::id(),
        EntityId::new()
    ));
    let (expected_l, expected_r) = write_stereo_pcm16_wav(&tmp_path, total_frames);

    let desc = DfdSampleDesc::probe_wav(&tmp_path, preload_frames)
        .expect("probe_wav 应成功解析临时 WAV")
        .expect("临时 WAV 应被识别为可流式 PCM 文件");
    assert_eq!(desc.total_frames(), total_frames);
    assert_eq!(desc.preload_frames(), preload_frames);
    assert_eq!(desc.channels(), 2);

    let head = desc.read_preload_head().expect("应能读取 RAM 预加载头");
    assert_eq!(head.len(), preload_frames * 2);

    let sample = InMemorySample {
        pcm: Arc::from(head),
        channels: 2,
        sample_hz: 48_000.0,
        loop_points: None,
        dfd: Some(Arc::new(desc)),
    };

    let sfz_text =
        "<region> sample=long_stereo.wav key=60 amp_veltrack=0 ampeg_attack=0 ampeg_release=0.01\n";
    let inst = SfzInstrument::load(sfz_text.to_owned(), &ParseLimits::default())
        .expect("SFZ 解析应成功");
    let samples = vec![("long_stereo.wav".to_owned(), sample)];
    let prepared = PreparedSfz::prepare_with_samples(&inst, &samples, 48_000.0)
        .expect("PreparedSfz 构建应成功");

    let streamer = Arc::new(DfdStreamer::new());
    let mut pool = SfzVoicePool::new(48_000.0);
    pool.set_dfd_streamer(Arc::clone(&streamer));

    pool.trigger_note(&prepared, 60, 127, u64::MAX, 1.0, None);
    assert_eq!(
        streamer.stats().active_slots,
        1,
        "触发 DFD 声部后应占用 1 个流槽"
    );

    // 稍作等待让后台 I/O 线程预填第一段磁盘流，随后逐块渲染跨越 4,096 帧预加载边界。
    std::thread::sleep(Duration::from_millis(30));

    let render_blocks = 100usize; // 12,800 帧 > 4,096 帧预加载头
    let mut rendered_l = Vec::with_capacity(render_blocks * DEFAULT_BLOCK_FRAMES);
    let mut rendered_r = Vec::with_capacity(render_blocks * DEFAULT_BLOCK_FRAMES);
    let mut block_l = [0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut block_r = [0.0f32; DEFAULT_BLOCK_FRAMES];

    for blk in 0..render_blocks {
        block_l.fill(0.0);
        block_r.fill(0.0);
        let pos = (blk * DEFAULT_BLOCK_FRAMES) as u64;
        pool.render_into_stereo_with_probes(
            &prepared,
            pos,
            &mut block_l,
            &mut block_r,
            None,
            None,
        );
        rendered_l.extend_from_slice(&block_l);
        rendered_r.extend_from_slice(&block_r);
        if blk % 16 == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    // 验证 RAM 预加载头区（帧 512..1024）与磁盘流区（帧 6000..10000）均精确还原立体声 PCM。
    let mut max_err_preload = 0.0f32;
    for i in 512..1024 {
        max_err_preload = max_err_preload
            .max((rendered_l[i] - expected_l[i]).abs())
            .max((rendered_r[i] - expected_r[i]).abs());
    }
    assert!(
        max_err_preload < 1e-4,
        "RAM 预加载区误差过大: {max_err_preload}"
    );

    let mut max_err_streamed = 0.0f32;
    let mut streamed_peak_l = 0.0f32;
    let mut streamed_peak_r = 0.0f32;
    for i in 6_000..10_000 {
        streamed_peak_l = streamed_peak_l.max(rendered_l[i].abs());
        streamed_peak_r = streamed_peak_r.max(rendered_r[i].abs());
        max_err_streamed = max_err_streamed
            .max((rendered_l[i] - expected_l[i]).abs())
            .max((rendered_r[i] - expected_r[i]).abs());
    }
    assert!(
        streamed_peak_l > 0.3 && streamed_peak_r > 0.3,
        "磁盘流区输出应非静音: L={streamed_peak_l} R={streamed_peak_r}"
    );
    assert!(
        max_err_streamed < 1e-4,
        "磁盘流式读取区（帧 6000..10000）误差过大: {max_err_streamed}"
    );

    let mid_stats = streamer.stats();
    assert_eq!(mid_stats.underruns, 0, "流式播放期间不应发生欠载");
    assert!(
        mid_stats.chunks_read >= 1 && mid_stats.frames_streamed >= 8_000,
        "后台 I/O 线程应完成磁盘流式读取: chunks={} frames={}",
        mid_stats.chunks_read,
        mid_stats.frames_streamed
    );

    pool.silence();
    assert_eq!(
        streamer.stats().active_slots,
        0,
        "静默声部后 DFD 流槽应完全归还，不得泄漏"
    );

    let _ = std::fs::remove_file(&tmp_path);
}
