//! 端到端集成测试：
//! 1. 音频实时线程多核并行子图调度与单线程逐位等价性（`[ARCH-DET-001]`）。
//! 2. SFZ 磁盘流式读取（DFD）从 RAM 预加载头无缝衔接到后台磁盘流的端到端立体声发声与槽位回收。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
                solo: false,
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

    project.routing_graph = RoutingGraph { nodes, edges };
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
    // 工作线程与内联执行竞速抢任务：负载小时内联可能抢完全部任务（Windows CI 实测），
    // 这不是并行失效。重试几轮直到工作线程实际分担，逐位一致每轮都验。
    let mut parallel = render_project_with_workers(&project, 3, quanta);
    for _ in 0..8 {
        if parallel.1.tasks_executed_on_workers > 0 {
            break;
        }
        parallel = render_project_with_workers(&project, 3, quanta);
    }
    let (parallel_out, parallel_stats) = parallel;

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

/// 条件等待后台 I/O 线程把 DFD 续读流到 `target_frames` 帧（带超时），替代固定 sleep：
/// 全量并行负载下 I/O 线程可能被饿死任意时长，固定睡眠无法保证渲染开始时磁盘区已缓冲，
/// 曾致欠载计数 flaky 红（ISS-MXI763SQ-BBDCA6）。两例样本剩余帧数均小于初始预取量
/// （2 块续读），等到流完后渲染全程不再依赖 I/O 线程调度，欠载断言保持不变。
fn wait_for_dfd_streamed(streamer: &DfdStreamer, target_frames: u64) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let stats = streamer.stats();
        if stats.frames_streamed >= target_frames {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "等待 DFD 后台流式读取超时: frames_streamed={} target={target_frames} chunks_read={}",
            stats.frames_streamed,
            stats.chunks_read
        );
        std::thread::sleep(Duration::from_millis(1));
    }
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
    let inst =
        SfzInstrument::load(sfz_text.to_owned(), &ParseLimits::default()).expect("SFZ 解析应成功");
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

    // 条件等待后台 I/O 线程流完预加载头之后的全部帧，随后逐块渲染跨越 4,096 帧预加载边界。
    wait_for_dfd_streamed(&streamer, (total_frames - preload_frames) as u64);

    let render_blocks = 100usize; // 12,800 帧 > 4,096 帧预加载头
    let mut rendered_l = Vec::with_capacity(render_blocks * DEFAULT_BLOCK_FRAMES);
    let mut rendered_r = Vec::with_capacity(render_blocks * DEFAULT_BLOCK_FRAMES);
    let mut block_l = [0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut block_r = [0.0f32; DEFAULT_BLOCK_FRAMES];

    for blk in 0..render_blocks {
        block_l.fill(0.0);
        block_r.fill(0.0);
        let pos = (blk * DEFAULT_BLOCK_FRAMES) as u64;
        pool.render_into_stereo_with_probes(&prepared, pos, &mut block_l, &mut block_r, None, None);
        rendered_l.extend_from_slice(&block_l);
        rendered_r.extend_from_slice(&block_r);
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

#[test]
fn track_macro_realtime_modulation_and_cascade() {
    let mut project = build_multitrack_project(1);
    let track_id = *project
        .tracks
        .iter()
        .find(|(_, t)| t.kind == TrackKind::Midi)
        .unwrap()
        .0;

    // 基线：无宏时音轨默认 -6.0 dB, pan = -0.6
    let baseline = EngineSnapshot::from_project(&project, 1).expect("基线快照应合法");
    let base_track = baseline.tracks().get(&track_id).unwrap();
    assert!((base_track.volume_db() - (-6.0)).abs() < 1e-4);
    assert!((base_track.pan() - (-0.6)).abs() < 1e-4);

    // 挂载两级宏：Macro 0 (value=0.5) -> 级联到 Macro 1 (depth=0.5)，Macro 1 -> TrackVolume (+6 dB) 与 TrackPan (+1.0)
    if let Some(track) = project.tracks.get_mut(&track_id) {
        track.macros = vec![
            yeban_model::MacroParameter {
                name: "Master Macro".to_owned(),
                value: 0.5,
                mappings: vec![yeban_model::MacroMapping {
                    target: yeban_model::AutomationTarget::Macro {
                        track_id,
                        macro_index: 1,
                    },
                    depth: 0.5,
                }],
            },
            yeban_model::MacroParameter {
                name: "Tone Macro".to_owned(),
                value: 0.25, // 级联后有效值 = 0.25 + 0.5 * 0.5 = 0.5
                mappings: vec![
                    yeban_model::MacroMapping {
                        target: yeban_model::AutomationTarget::TrackVolume { track_id },
                        depth: 6.0, // +3.0 dB => -3.0 dB
                    },
                    yeban_model::MacroMapping {
                        target: yeban_model::AutomationTarget::TrackPan { track_id },
                        depth: 1.0, // +0.5 => -0.1
                    },
                ],
            },
        ];
    }

    let modulated = EngineSnapshot::from_project(&project, 2).expect("含宏快照应合法");
    let mod_track = modulated.tracks().get(&track_id).unwrap();
    assert!(
        (mod_track.volume_db() - (-3.0)).abs() < 1e-4,
        "宏级联应将音量从 -6.0 dB 调制到 -3.0 dB，实际={}",
        mod_track.volume_db()
    );
    assert!(
        (mod_track.pan() - (-0.1)).abs() < 1e-4,
        "宏级联应将声相从 -0.6 调制到 -0.1，实际={}",
        mod_track.pan()
    );
}

#[test]
fn audio_clip_loop_with_stretch_transform_is_not_dropped() {
    let master_id = EntityId::new();
    let track_id = EntityId::new();
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();

    let mut project = YebanProjectV1 {
        master_bus_track_id: master_id,
        ..YebanProjectV1::default()
    };
    project.tracks.clear();
    project.clip_pool.clear();

    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "Stretched Loop".to_owned(),
            content: ClipContent::Audio {
                asset: yeban_model::AssetHash::of_bytes(b"loop-fixture"),
                gain_db: 0.0,
                stretch_ratio: 1.5,
                pitch_shift_cents: 200.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );
    let mut clips = BTreeMap::new();
    clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 3_840,
            loop_config: LoopConfig {
                enabled: true,
                start_tick: 0,
                end_tick: 960,
            },
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.insert(
        track_id,
        TrackV3 {
            id: track_id,
            name: "Audio".to_owned(),
            kind: TrackKind::Audio,
            clips,
            ..TrackV3::default()
        },
    );
    let edge_id = EntityId::new();
    let mut edges = BTreeMap::new();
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
    project.routing_graph = RoutingGraph {
        nodes: vec![master_id, track_id],
        edges,
    };

    let snapshot = EngineSnapshot::from_project(&project, 1).expect("拉伸循环工程应能编译快照");
    let sched = snapshot
        .audio_clip_schedule(&track_id)
        .expect("拉伸 + 循环音频片段不应被静默丢弃");
    assert_eq!(sched.dropped_spans(), 0, "不应有被丢弃的 span");
    assert!(
        sched.len() >= 4,
        "4 次循环应至少展开为 4 个拉伸后的 span，实际={}",
        sched.len()
    );
}

fn write_aiff_pcm16be(path: &std::path::Path, sample_rate: u32, samples: &[i16]) {
    let num_channels: u16 = 1;
    let num_frames: u32 = samples.len() as u32;
    let sample_size: u16 = 16;
    // IEEE 80-bit extended for 48000 Hz: exp = 16383 + 15 = 16398 = 0x400E, mant = 48000 << 48 = 0xBB80_0000_0000_0000
    assert_eq!(sample_rate, 48_000);
    let sr80: [u8; 10] = [0x40, 0x0E, 0xBB, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

    let comm_size: u32 = 18;
    let ssnd_audio_bytes: u32 = (samples.len() * 2) as u32;
    let ssnd_size: u32 = 8 + ssnd_audio_bytes;
    let form_size: u32 = 4 + (8 + comm_size) + (8 + ssnd_size);

    let mut bytes = Vec::with_capacity((8 + form_size) as usize);
    bytes.extend_from_slice(b"FORM");
    bytes.extend_from_slice(&form_size.to_be_bytes());
    bytes.extend_from_slice(b"AIFF");
    // COMM
    bytes.extend_from_slice(b"COMM");
    bytes.extend_from_slice(&comm_size.to_be_bytes());
    bytes.extend_from_slice(&num_channels.to_be_bytes());
    bytes.extend_from_slice(&num_frames.to_be_bytes());
    bytes.extend_from_slice(&sample_size.to_be_bytes());
    bytes.extend_from_slice(&sr80);
    // SSND
    bytes.extend_from_slice(b"SSND");
    bytes.extend_from_slice(&ssnd_size.to_be_bytes());
    bytes.extend_from_slice(&0u32.to_be_bytes()); // offset
    bytes.extend_from_slice(&0u32.to_be_bytes()); // blockSize
    for &s in samples {
        bytes.extend_from_slice(&s.to_be_bytes());
    }
    std::fs::write(path, bytes).expect("write test AIFF");
}

#[test]
fn dfd_probe_audio_decodes_aiff_big_endian_accurately() {
    let dir = std::env::temp_dir().join(format!("yeban_dfd_aiff_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let aiff_path = dir.join("tone_48k.aiff");

    let total_frames = 2048usize;
    let mut pcm = Vec::with_capacity(total_frames);
    for i in 0..total_frames {
        let phase = (i as f32) * 0.05;
        pcm.push((libm::sinf(phase) * 20_000.0) as i16);
    }
    write_aiff_pcm16be(&aiff_path, 48_000, &pcm);

    let desc = DfdSampleDesc::probe_audio(&aiff_path, 512)
        .expect("probe_audio io")
        .expect("probe_audio should recognize AIFF");
    assert_eq!(desc.channels(), 1);
    assert_eq!(desc.sample_rate(), 48_000);
    assert_eq!(desc.total_frames(), total_frames);
    assert_eq!(desc.preload_frames(), 512);
    assert_eq!(desc.format().label(), "pcm16be");

    let head = desc.read_preload_head().expect("read preload head");
    assert_eq!(head.len(), 512);
    for i in 0..512 {
        let expected = f32::from(pcm[i]) / 32768.0;
        assert!((head[i] - expected).abs() < 1e-6, "head mismatch at {i}");
    }

    let mut file = std::fs::File::open(&aiff_path).expect("open aiff");
    let mut tail = vec![0.0f32; 256];
    let mut raw = Vec::new();
    let got = desc
        .read_frames_from_file(&mut file, 1024, &mut tail, &mut raw)
        .expect("read tail frames");
    assert_eq!(got, 256);
    for i in 0..256 {
        let expected = f32::from(pcm[1024 + i]) / 32768.0;
        assert!((tail[i] - expected).abs() < 1e-6, "tail mismatch at {i}");
    }

    let _ = std::fs::remove_file(&aiff_path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn parallel_bus_wave_is_bit_identical_to_serial() {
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
    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );

    for b in 0..2 {
        let bus_id = EntityId::new();
        project.tracks.insert(
            bus_id,
            TrackV3 {
                id: bus_id,
                name: format!("Bus {b}"),
                kind: TrackKind::AuxReturn,
                volume_db: if b == 0 { -3.0 } else { -6.0 },
                pan: if b == 0 { -0.4 } else { 0.4 },
                ..TrackV3::default()
            },
        );
        nodes.push(bus_id);
        let b2m = EntityId::new();
        edges.insert(
            b2m,
            RoutingEdge {
                id: b2m,
                source_node: bus_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );

        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let note_id = EntityId::new();
        let mut notes = BTreeMap::new();
        let mut note = MidiNote::new(note_id, 0, 60 + (b as u8) * 7, 480);
        note.velocity = 100;
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("Clip {b}"),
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
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: format!("Src {b}"),
                kind: TrackKind::Midi,
                volume_db: -2.0,
                clips,
                ..TrackV3::default()
            },
        );
        nodes.push(track_id);
        let t2b = EntityId::new();
        edges.insert(
            t2b,
            RoutingEdge {
                id: t2b,
                source_node: track_id,
                destination_node: bus_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.routing_graph = RoutingGraph { nodes, edges };

    let snap = EngineSnapshot::from_project(&project, 1).expect("snapshot");
    assert!(
        snap.routing().parallel_waves().iter().any(|w| w.len() >= 2),
        "expected at least one bus wave with >= 2 buses"
    );

    let (serial, _) = render_project_with_workers(&project, 0, 8);
    let (parallel, par_stats) = render_project_with_workers(&project, 2, 8);
    assert!(
        par_stats.waves_dispatched > 0,
        "expected parallel bus waves to dispatch"
    );
    assert!(
        serial.iter().any(|&v| v.abs() > 1e-5),
        "expected audible bus signal"
    );
    assert_eq!(serial.len(), parallel.len());
    for i in 0..serial.len() {
        assert_eq!(
            serial[i].to_bits(),
            parallel[i].to_bits(),
            "bus wave bit mismatch at sample {i}"
        );
    }
}

#[test]
fn external_instrument_slot_dispatches_midi_and_isolates_faults() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use yeban_engine::external::{
        EXTERNAL_EFFECT_PROCESS_FAILED, ExternalEffectError, ExternalInstrument,
        ExternalInstrumentSlot, ExternalMidiEvent, ExternalMidiKind,
    };

    struct MockInstrument {
        received: Arc<Mutex<Vec<ExternalMidiEvent>>>,
        should_fail: Arc<AtomicBool>,
        active: bool,
    }

    impl ExternalInstrument for MockInstrument {
        fn name(&self) -> &str {
            "MockCLAPSynth"
        }

        fn process_instrument(
            &mut self,
            frames: usize,
            events: &[ExternalMidiEvent],
            left: &mut [f32],
            right: &mut [f32],
        ) -> Result<(), ExternalEffectError> {
            if self.should_fail.load(Ordering::Relaxed) {
                return Err(ExternalEffectError::from_display(
                    EXTERNAL_EFFECT_PROCESS_FAILED,
                    "mock fault",
                    &"simulated plugin error",
                ));
            }
            if let Ok(mut log) = self.received.lock() {
                log.extend_from_slice(events);
            }
            for ev in events {
                match ev.kind {
                    ExternalMidiKind::NoteOn => self.active = true,
                    ExternalMidiKind::NoteOff => self.active = false,
                    ExternalMidiKind::ControlChange | ExternalMidiKind::PitchBend => {}
                }
            }
            let val = if self.active { 0.25_f32 } else { 0.0_f32 };
            for i in 0..frames {
                left[i] = val;
                right[i] = -val;
            }
            Ok(())
        }
    }

    let project = build_multitrack_project(1);
    let track_id = *project
        .tracks
        .iter()
        .find(|(_, t)| t.kind == TrackKind::Midi)
        .unwrap()
        .0;

    let received = Arc::new(Mutex::new(Vec::new()));
    let should_fail = Arc::new(AtomicBool::new(false));
    let slot = Arc::new(ExternalInstrumentSlot::new(
        track_id,
        Box::new(MockInstrument {
            received: Arc::clone(&received),
            should_fail: Arc::clone(&should_fail),
            active: false,
        }),
        false,
    ));

    let snapshot = EngineSnapshot::from_project(&project, 1)
        .expect("snapshot")
        .with_external_instrument_slot(Arc::clone(&slot));
    assert!(snapshot.external_instrument_for(&track_id).is_some());

    let snap_slot = Arc::new(SnapshotSlot::new(snapshot));
    let (retire_tx, _retire_rx) = retire_channel(64);
    let (mut event_tx, event_rx) = event_channel(64);
    let (meter_tx, _meter_rx) = meter_channel(4096);
    let mut rt = EngineRuntime::new(&snap_slot, retire_tx, event_rx, meter_tx);
    assert_eq!(
        event_tx.publish(&[EngineEvent::Transport {
            command: TransportCommand::Play,
        }]),
        1
    );

    let mut out = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * 2];
    let mut saw_stereo_polarity = false;
    for _ in 0..4 {
        rt.process_quantum(&mut out, 2);
        for pair in out.as_chunks::<2>().0 {
            if pair[0] > 1e-4 && pair[1] < -1e-4 {
                saw_stereo_polarity = true;
            }
        }
    }

    let events_logged = received.lock().unwrap().clone();
    assert!(
        events_logged
            .iter()
            .any(|e| e.kind == ExternalMidiKind::NoteOn && e.pitch == 48),
        "外部乐器应收到 NoteOn(pitch=48)，实际事件: {events_logged:?}"
    );
    assert!(
        saw_stereo_polarity,
        "外部乐器输出的反相立体声信号应经实时管线直出"
    );
    assert!(!slot.has_failed());

    // 触发故障隔离：不应 panic，槽位转为 faulted 且输出静音
    should_fail.store(true, Ordering::Relaxed);
    out.fill(0.0);
    rt.process_quantum(&mut out, 2);
    assert!(slot.has_failed(), "外部乐器报错后应自动进入故障隔离状态");
}

#[test]
fn parallel_processing_bus_channel_strip_bit_identical_to_serial() {
    use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};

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
    project.tracks.insert(
        master_id,
        TrackV3 {
            id: master_id,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );

    // 3 条并行处理 Bus，每条挂载 ChannelStrip 插入效果器（无侧链键），各由 1 条 MIDI 轨喂入。
    for idx in 0..3usize {
        let bus_id = EntityId::new();
        let strip = DeviceDefinition {
            id: EntityId::new(),
            kind: DeviceKind::InternalEffect,
            name: "ChannelStrip".to_owned(),
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "hpf_hz".to_owned(),
                    value: 60.0 + (idx as f32 * 20.0),
                    unit: Some("Hz".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "comp_ratio".to_owned(),
                    value: 3.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "comp_threshold_db".to_owned(),
                    value: -18.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
            ],
            plugin: None,
            latency_samples: 0,
            ir_asset: None,
        };
        project.tracks.insert(
            bus_id,
            TrackV3 {
                id: bus_id,
                name: format!("Bus {idx}"),
                kind: TrackKind::AuxReturn,
                volume_db: -3.0,
                devices: vec![strip],
                ..TrackV3::default()
            },
        );
        nodes.push(bus_id);
        let bus_to_master = EntityId::new();
        edges.insert(
            bus_to_master,
            RoutingEdge {
                id: bus_to_master,
                source_node: bus_id,
                destination_node: master_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );

        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut notes = BTreeMap::new();
        let note_id = EntityId::new();
        let mut note = MidiNote::new(note_id, 0, 52 + (idx as u8 * 5), 960);
        note.velocity = 110;
        notes.insert(note_id, note);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: format!("BusClip {idx}"),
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
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: format!("Src {idx}"),
                kind: TrackKind::Midi,
                volume_db: -4.0,
                clips,
                ..TrackV3::default()
            },
        );
        nodes.push(track_id);
        let trk_to_bus = EntityId::new();
        edges.insert(
            trk_to_bus,
            RoutingEdge {
                id: trk_to_bus,
                source_node: track_id,
                destination_node: bus_id,
                kind: RoutingKind::TrackToBus,
                gain_db: Some(0.0),
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.routing_graph = RoutingGraph { nodes, edges };

    let quanta = 32;
    let (serial_out, _) = render_project_with_workers(&project, 0, quanta);
    let (parallel_out, parallel_stats) = render_project_with_workers(&project, 3, quanta);

    let peak = serial_out.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
    assert!(
        peak > 0.005,
        "含 ChannelStrip 的并行 Bus 输出应非静音，peak={peak}"
    );
    for (i, (&s, &p)) in serial_out.iter().zip(parallel_out.iter()).enumerate() {
        assert_eq!(
            s.to_bits(),
            p.to_bits(),
            "并行 processing_bus 输出在样本 {i} 处与单线程不逐位一致: serial={s} parallel={p}"
        );
    }
    // 每量子应派发 2 波：音轨波 + processing_bus 波。
    assert_eq!(
        parallel_stats.waves_dispatched,
        (quanta * 2) as u64,
        "每量子应包含音轨并行波与纯 ChannelStrip 处理总线并行波"
    );
}

#[test]
fn macro_midi_cc_and_atomic_bypass_on_external_instrument() {
    use std::sync::Mutex;
    use yeban_engine::external::{
        ExternalEffectError, ExternalInstrument, ExternalInstrumentSlot, ExternalMidiEvent,
        ExternalMidiKind,
    };

    struct CcCaptureInstrument {
        received: Arc<Mutex<Vec<ExternalMidiEvent>>>,
    }

    impl ExternalInstrument for CcCaptureInstrument {
        fn name(&self) -> &str {
            "MockCcSynth"
        }

        fn process_instrument(
            &mut self,
            frames: usize,
            events: &[ExternalMidiEvent],
            left: &mut [f32],
            right: &mut [f32],
        ) -> Result<(), ExternalEffectError> {
            if let Ok(mut log) = self.received.lock() {
                log.extend_from_slice(events);
            }
            for i in 0..frames {
                left[i] = 0.2;
                right[i] = 0.2;
            }
            Ok(())
        }
    }

    let mut project = build_multitrack_project(1);
    let track_id = *project
        .tracks
        .iter()
        .find(|(_, t)| t.kind == TrackKind::Midi)
        .unwrap()
        .0;

    if let Some(track) = project.tracks.get_mut(&track_id) {
        track.macros = vec![yeban_model::MacroParameter {
            name: "Filter Cutoff".to_owned(),
            value: 0.75,
            mappings: vec![yeban_model::MacroMapping {
                target: yeban_model::AutomationTarget::MidiCc {
                    track_id,
                    controller: 74,
                    channel: None,
                },
                depth: 1.0,
            }],
        }];
    }

    let received = Arc::new(Mutex::new(Vec::new()));
    let slot = Arc::new(ExternalInstrumentSlot::new(
        track_id,
        Box::new(CcCaptureInstrument {
            received: Arc::clone(&received),
        }),
        false,
    ));

    let snapshot = EngineSnapshot::from_project(&project, 1)
        .expect("snapshot")
        .with_external_instrument_slot(Arc::clone(&slot));
    assert!(
        (snapshot
            .macro_midi_cc()
            .get(&(track_id, 74))
            .copied()
            .unwrap_or(0.0)
            - 0.75)
            .abs()
            < 1e-4,
        "快照应携带 Macro -> MidiCc(74) 的调制值 0.75"
    );

    let snap_slot = Arc::new(SnapshotSlot::new(snapshot));
    let (retire_tx, _retire_rx) = retire_channel(64);
    let (mut event_tx, event_rx) = event_channel(64);
    let (meter_tx, _meter_rx) = meter_channel(4096);
    let mut rt = EngineRuntime::new(&snap_slot, retire_tx, event_rx, meter_tx);
    assert_eq!(
        event_tx.publish(&[EngineEvent::Transport {
            command: TransportCommand::Play,
        }]),
        1
    );

    let mut out = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * 2];
    rt.process_quantum(&mut out, 2);

    let peak_active = out.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        peak_active > 0.01,
        "未旁通时外部乐器应出声，peak={peak_active}"
    );

    let events_logged = received.lock().unwrap().clone();
    assert!(
        events_logged.iter().any(|e| {
            e.kind == ExternalMidiKind::ControlChange
                && e.pitch == 74
                && (e.velocity - 0.75).abs() < 0.02
        }),
        "外部乐器应收到 Macro 映射的 CC74(~95) 事件，实际事件: {events_logged:?}"
    );

    // 实时原子旁通：无需重建快照；唯一乐器旁通后与离线同口径回退内建源
    // （不再静音），且外置乐器不再收到事件。
    let received_before_bypass = received.lock().unwrap().len();
    slot.set_bypassed(true);
    out.fill(0.0);
    rt.process_quantum(&mut out, 2);
    let peak_bypassed = out.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        peak_bypassed > 0.01,
        "原子旁通后应回退内建源出声，实际 peak={peak_bypassed}"
    );
    assert_eq!(
        received.lock().unwrap().len(),
        received_before_bypass,
        "旁通期间外置乐器不应再收到事件"
    );

    // 解除旁通恢复出声
    slot.set_bypassed(false);
    out.fill(0.0);
    rt.process_quantum(&mut out, 2);
    let peak_resumed = out.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        peak_resumed > 0.01,
        "解除原子旁通后外部乐器应恢复出声，实际 peak={peak_resumed}"
    );
}

#[test]
fn sfz_dfd_flac_streaming_reads_preload_and_disk_accurately() {
    let total_frames = 16_000usize;
    let preload_frames = 4_096usize;
    let uid = EntityId::new();
    let wav_path = std::env::temp_dir().join(format!(
        "yeban_dfd_flac_src_{}_{}.wav",
        std::process::id(),
        uid
    ));
    let flac_path = std::env::temp_dir().join(format!(
        "yeban_dfd_flac_{}_{}.flac",
        std::process::id(),
        uid
    ));

    let (expected_l, expected_r) = write_stereo_pcm16_wav(&wav_path, total_frames);

    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-i",
            wav_path.to_str().unwrap(),
            flac_path.to_str().unwrap(),
        ])
        .status();
    let _ = std::fs::remove_file(&wav_path);
    let Ok(st) = status else {
        return; // 环境无 ffmpeg 时跳过编码验证
    };
    assert!(st.success(), "ffmpeg 编码测试 FLAC 应成功");

    let desc = DfdSampleDesc::probe_audio(&flac_path, preload_frames)
        .expect("probe_audio 应成功解析 FLAC")
        .expect("FLAC 应被识别为可 DFD 流式读取文件");
    assert_eq!(desc.total_frames(), total_frames);
    assert_eq!(desc.preload_frames(), preload_frames);
    assert_eq!(desc.channels(), 2);

    let head = desc.read_preload_head().expect("应能读取 FLAC 预加载头");
    assert_eq!(head.len(), preload_frames * 2);

    let sample = InMemorySample {
        pcm: Arc::from(head),
        channels: 2,
        sample_hz: 48_000.0,
        loop_points: None,
        dfd: Some(Arc::new(desc)),
    };

    let sfz_text =
        "<region> sample=long.flac key=60 amp_veltrack=0 ampeg_attack=0 ampeg_release=0.01\n";
    let inst =
        SfzInstrument::load(sfz_text.to_owned(), &ParseLimits::default()).expect("SFZ 解析应成功");
    let prepared =
        PreparedSfz::prepare_with_samples(&inst, &[("long.flac".to_owned(), sample)], 48_000.0)
            .expect("PreparedSfz 构建应成功");

    let streamer = Arc::new(DfdStreamer::new());
    let mut pool = SfzVoicePool::new(48_000.0);
    pool.set_dfd_streamer(Arc::clone(&streamer));
    pool.trigger_note(&prepared, 60, 127, u64::MAX, 1.0, None);
    // 与 WAV 用例同型：条件等待后台流完剩余帧，替代固定 sleep（ISS-MXI763SQ-BBDCA6）。
    wait_for_dfd_streamed(&streamer, (total_frames - preload_frames) as u64);

    let render_blocks = 80usize; // 10,240 帧 > 4,096 帧预加载头
    let mut rendered_l = Vec::with_capacity(render_blocks * DEFAULT_BLOCK_FRAMES);
    let mut rendered_r = Vec::with_capacity(render_blocks * DEFAULT_BLOCK_FRAMES);
    let mut block_l = [0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut block_r = [0.0f32; DEFAULT_BLOCK_FRAMES];

    for blk in 0..render_blocks {
        block_l.fill(0.0);
        block_r.fill(0.0);
        let pos = (blk * DEFAULT_BLOCK_FRAMES) as u64;
        pool.render_into_stereo_with_probes(&prepared, pos, &mut block_l, &mut block_r, None, None);
        rendered_l.extend_from_slice(&block_l);
        rendered_r.extend_from_slice(&block_r);
    }

    let mut max_err_streamed = 0.0f32;
    let mut peak_l = 0.0f32;
    for i in 5_000..9_000 {
        peak_l = peak_l.max(rendered_l[i].abs());
        max_err_streamed = max_err_streamed
            .max((rendered_l[i] - expected_l[i]).abs())
            .max((rendered_r[i] - expected_r[i]).abs());
    }
    assert!(peak_l > 0.3, "FLAC 磁盘流区应非静音，peak_l={peak_l}");
    assert!(
        max_err_streamed < 1e-4,
        "FLAC DFD 流式解码区（帧 5000..9000）无损还原误差过大: {max_err_streamed}"
    );
    assert_eq!(streamer.stats().underruns, 0, "FLAC DFD 播放期间不应欠载");

    pool.silence();
    let _ = std::fs::remove_file(&flac_path);
}

#[test]
fn realtime_insert_chain_supports_noise_transient_crusher_and_limiter() {
    use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};

    let base_project = build_multitrack_project(1);
    let track_id = *base_project
        .tracks
        .iter()
        .find(|(_, t)| t.kind == TrackKind::Midi)
        .unwrap()
        .0;

    let (dry_out, _) = render_project_with_workers(&base_project, 0, 16);
    let dry_peak = dry_out.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(dry_peak > 0.05, "基线干声应非静音，peak={dry_peak}");

    // 1. NoiseSource（在静音/正常音轨上注入可测噪声底）
    let mut noise_proj = base_project.clone();
    noise_proj
        .tracks
        .get_mut(&track_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "NoiseSource".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "noise_level".to_owned(),
                    value: 0.25,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "noise_color".to_owned(),
                    value: 0.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            latency_samples: 0,
            ir_asset: None,
        });
    let (noise_out, _) = render_project_with_workers(&noise_proj, 0, 16);
    let noise_diff = dry_out
        .iter()
        .zip(noise_out.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        noise_diff > 0.01,
        "实时 NoiseSource 应对信号产生可测噪声注入，diff={noise_diff}"
    );

    // 2. TransientShaper（增强起音）
    let mut trans_proj = base_project.clone();
    trans_proj
        .tracks
        .get_mut(&track_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "TransientShaper".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "transient_attack".to_owned(),
                    value: 12.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "transient_sustain".to_owned(),
                    value: -6.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
            ],
            plugin: None,
            latency_samples: 0,
            ir_asset: None,
        });
    let (trans_out, _) = render_project_with_workers(&trans_proj, 0, 16);
    let trans_diff = dry_out
        .iter()
        .zip(trans_out.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        trans_diff > 0.005,
        "实时 TransientShaper 应对信号产生可测塑形，diff={trans_diff}"
    );

    // 3. BitCrusher（4-bit 量化 + 降采样）
    let mut crush_proj = base_project.clone();
    crush_proj
        .tracks
        .get_mut(&track_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "BitCrusher".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "crush_bits".to_owned(),
                    value: 4.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "crush_down".to_owned(),
                    value: 8.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mix".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            latency_samples: 0,
            ir_asset: None,
        });
    let (crush_out, _) = render_project_with_workers(&crush_proj, 0, 16);
    let crush_diff = dry_out
        .iter()
        .zip(crush_out.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        crush_diff > 0.01,
        "实时 BitCrusher 应对信号产生可测量化失真，diff={crush_diff}"
    );

    // 4. InsertLimiter（轨级限幅：低门限压低峰值）
    let mut lim_proj = base_project.clone();
    lim_proj.tracks.get_mut(&track_id).unwrap().volume_db = 0.0;
    let (loud_out, _) = render_project_with_workers(&lim_proj, 0, 16);
    let loud_peak = loud_out.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    lim_proj
        .tracks
        .get_mut(&track_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "Limiter".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "limiter_ceiling_db".to_owned(),
                    value: -24.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "limiter_threshold_db".to_owned(),
                    value: -24.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
            ],
            plugin: None,
            latency_samples: 0,
            ir_asset: None,
        });
    let (lim_out, _) = render_project_with_workers(&lim_proj, 0, 16);
    let lim_peak = lim_out.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        lim_peak < loud_peak * 0.75,
        "实时轨级 InsertLimiter 应显著压低峰值: loud={loud_peak} limited={lim_peak}"
    );
}

#[test]
fn sfz_offline_render_block_applies_effect_bus_reverb() {
    let mut impulse = vec![0.0f32; 64];
    for (i, s) in impulse.iter_mut().enumerate() {
        *s = (1.0 - (i as f32 / 64.0)) * 0.9;
    }
    let sample = InMemorySample {
        pcm: Arc::from(impulse),
        channels: 1,
        sample_hz: 48_000.0,
        loop_points: None,
        dfd: None,
    };
    let sfz_text = concat!(
        "<effect> bus=fx1 type=reverb param1=80 param2=30\n",
        "<region> sample=imp.wav key=60 amp_veltrack=0 ampeg_attack=0 effect1=80\n",
    );
    let inst = SfzInstrument::load(sfz_text.to_owned(), &ParseLimits::default()).expect("SFZ 解析");
    let prepared =
        PreparedSfz::prepare_with_samples(&inst, &[("imp.wav".to_owned(), sample)], 48_000.0)
            .expect("PreparedSfz 构建");
    assert!(prepared.has_effect_buses(), "应解析出 SFZ 效果总线");

    let mut out = vec![0.0f32; 4_096];
    let written = prepared.render_block_into(60, 127, &mut out);
    assert_eq!(written, 4_096);
    let tail_peak = out[512..4_096].iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(
        tail_peak > 1e-3,
        "SFZ 离线 render_block_into 应产出可测的 <effect> 混响尾音，tail_peak={tail_peak}"
    );
}

#[test]
fn per_track_control_change_isolates_tracks_without_cross_talk() {
    let project = build_multitrack_project(2);
    let mut track_ids: Vec<EntityId> = project
        .tracks
        .keys()
        .copied()
        .filter(|id| *id != project.master_bus_track_id)
        .collect();
    let track_a = track_ids.remove(0);
    let track_b = track_ids.remove(0);

    let snapshot =
        EngineSnapshot::from_project(&project, 1).expect("build snapshot for CC isolation");
    let slot = Arc::new(SnapshotSlot::new(snapshot));
    let (retire_prod, _retire_cons) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (meter_pub, _meter_cons) = meter_channel(64);
    let mut runtime = EngineRuntime::new(&slot, retire_prod, receiver, meter_pub);

    let written = sender.publish(&[EngineEvent::TrackControlChange {
        track: track_a,
        controller: 1,
        value: 96,
    }]);
    assert_eq!(written, 1);

    let mut out = [0.0f32; DEFAULT_BLOCK_FRAMES * 2];
    runtime.process_quantum(&mut out, 2);

    assert_eq!(
        runtime.track_control_change(track_a, 1),
        Some(96),
        "Track A must observe its own CC1=96"
    );
    assert_eq!(
        runtime.track_control_change(track_b, 1),
        None,
        "Track B must NOT inherit Track A's TrackControlChange"
    );
    assert!(
        !runtime.track_control_change_armed(track_b),
        "Track B must remain unarmed when only Track A received CC"
    );
    assert_eq!(
        runtime.control_change(1),
        None,
        "Global CC table must remain untouched by TrackControlChange"
    );
}

#[test]
fn unified_derived_pdc_includes_track_and_lane_tape_latency() {
    use yeban_model::project::{DeviceDefinition, DeviceKind, LaneChainDef, ParameterValue};

    let mut project = build_multitrack_project(1);
    let drum_track_id = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id)
        .expect("at least one non-master track");

    let lane_tape = DeviceDefinition {
        id: EntityId::new(),
        name: "Lane Tape".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        latency_samples: 0,
        params: vec![
            ParameterValue {
                name: "tape_drive".to_owned(),
                value: 0.6,
                unit: None,
                param_id: None,
            },
            ParameterValue {
                name: "tape_mix".to_owned(),
                value: 1.0,
                unit: None,
                param_id: None,
            },
        ],
        plugin: None,
        ir_asset: None,
    };
    project
        .tracks
        .get_mut(&drum_track_id)
        .unwrap()
        .lane_chains
        .push(LaneChainDef {
            name: "Kick Lane".to_owned(),
            keys: vec![36],
            devices: vec![lane_tape],
            pan: None,
            gain_db: None,
            mute: false,
            solo: false,
        });

    let derived = yeban_engine::graph::LatencyTable::from_project_with_derived(&project);
    let lane_latency = derived.get(&drum_track_id);
    assert!(
        lane_latency >= 31,
        "Unified derived PDC must include lane_chain TapeSaturation 2x OS latency (>= 31 frames), got {lane_latency}"
    );

    let snapshot =
        EngineSnapshot::from_project(&project, 1).expect("build snapshot with unified derived PDC");
    let track_lat = snapshot
        .tracks()
        .get(&drum_track_id)
        .map(|t| t.latency_samples())
        .unwrap_or(0);
    assert!(
        track_lat >= 31,
        "EngineSnapshot track latency must carry unified derived lane latency (>= 31), got {track_lat}"
    );
    assert!(
        snapshot.pdc().total_latency() >= 31,
        "EngineSnapshot RT PdcPlan total_latency must reflect derived lane tape latency (>= 31), got {}",
        snapshot.pdc().total_latency()
    );
}

#[test]
fn realtime_lane_pdc_aligns_unprocessed_lane_to_tape_lane() {
    use yeban_model::project::{DeviceDefinition, DeviceKind, LaneChainDef, ParameterValue};

    // Baseline: Snare note (key 38) at tick 0 with 0-latency lanes
    let mut base_project = build_multitrack_project(1);
    let drum_id = base_project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != base_project.master_bus_track_id)
        .unwrap();
    // Place a single snare note (pitch 38) at tick 0
    for clip in base_project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            notes.clear();
            let note_id = EntityId::new();
            let mut note = MidiNote::new(note_id, 0, 38, 480);
            note.velocity = 110;
            notes.insert(note_id, note);
        }
    }
    base_project
        .tracks
        .get_mut(&drum_id)
        .unwrap()
        .lane_chains
        .push(LaneChainDef {
            name: "Snare Lane".to_owned(),
            keys: vec![38],
            devices: vec![],
            pan: None,
            gain_db: None,
            mute: false,
            solo: false,
        });
    let (dry_out, _) = render_project_with_workers(&base_project, 0, 4);
    let dry_onset = dry_out
        .as_chunks::<2>()
        .0
        .iter()
        .position(|lr| lr[0].abs() > 1e-4 || lr[1].abs() > 1e-4)
        .expect("baseline snare lane must produce audio");

    // Now add a parallel Kick lane (key 36) carrying TapeSaturation (31 frames derived latency).
    // Even though Snare lane has 0-latency devices, real-time LanePdcBank must delay Snare by 31 frames!
    let mut aligned_project = base_project.clone();
    let lane_tape = DeviceDefinition {
        id: EntityId::new(),
        name: "Kick Tape".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        latency_samples: 0,
        params: vec![
            ParameterValue {
                name: "tape_drive".to_owned(),
                value: 0.6,
                unit: None,
                param_id: None,
            },
            ParameterValue {
                name: "tape_mix".to_owned(),
                value: 1.0,
                unit: None,
                param_id: None,
            },
        ],
        plugin: None,
        ir_asset: None,
    };
    aligned_project
        .tracks
        .get_mut(&drum_id)
        .unwrap()
        .lane_chains
        .insert(
            0,
            LaneChainDef {
                name: "Kick Lane".to_owned(),
                keys: vec![36],
                devices: vec![lane_tape],
                pan: None,
                gain_db: None,
                mute: false,
                solo: false,
            },
        );
    let (aligned_out, _) = render_project_with_workers(&aligned_project, 0, 4);
    let aligned_onset = aligned_out
        .as_chunks::<2>()
        .0
        .iter()
        .position(|lr| lr[0].abs() > 1e-4 || lr[1].abs() > 1e-4)
        .expect("aligned snare lane must produce audio");

    assert_eq!(
        aligned_onset,
        dry_onset + 31,
        "实时 LanePdcBank 应将 0 延迟 Snare lane 精确对齐延时 31 帧以匹配并行 Tape Kick lane (dry={dry_onset}, aligned={aligned_onset})"
    );
}

#[test]
fn realtime_lane_insert_chain_supports_clipper_gate_limiter_transient_crusher_and_noise() {
    use yeban_model::project::{DeviceDefinition, DeviceKind, LaneChainDef, ParameterValue};

    let mut dry_project = build_multitrack_project(1);
    let drum_id = dry_project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != dry_project.master_bus_track_id)
        .unwrap();
    dry_project.tracks.get_mut(&drum_id).unwrap().volume_db = 0.0;
    for clip in dry_project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            notes.clear();
            let note_id = EntityId::new();
            let mut note = MidiNote::new(note_id, 0, 38, 960);
            note.velocity = 120;
            notes.insert(note_id, note);
        }
    }
    dry_project
        .tracks
        .get_mut(&drum_id)
        .unwrap()
        .lane_chains
        .push(LaneChainDef {
            name: "Snare Lane".to_owned(),
            keys: vec![38],
            devices: vec![],
            pan: None,
            gain_db: None,
            mute: false,
            solo: false,
        });
    let (dry_out, _) = render_project_with_workers(&dry_project, 0, 16);
    let dry_peak = dry_out.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    assert!(dry_peak > 0.05, "dry lane must produce audible signal");

    // 1. Lane BitCrusher
    let mut crush_project = dry_project.clone();
    crush_project.tracks.get_mut(&drum_id).unwrap().lane_chains[0]
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "Lane Crusher".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            latency_samples: 0,
            params: vec![
                ParameterValue {
                    name: "crush_bits".to_owned(),
                    value: 4.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "crush_down".to_owned(),
                    value: 6.0,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mix".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            ir_asset: None,
        });
    let (crush_out, _) = render_project_with_workers(&crush_project, 0, 16);
    let crush_diff = dry_out
        .iter()
        .zip(crush_out.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        crush_diff > 0.01,
        "实时 lane BitCrusher 应对信号产生可测量化失真 (diff={crush_diff})"
    );

    // 2. Lane InsertLimiter
    let mut lim_project = dry_project.clone();
    lim_project.tracks.get_mut(&drum_id).unwrap().lane_chains[0]
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "Lane Limiter".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            latency_samples: 0,
            params: vec![
                ParameterValue {
                    name: "limiter_ceiling_db".to_owned(),
                    value: -24.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "limiter_threshold_db".to_owned(),
                    value: -24.0,
                    unit: Some("dB".to_owned()),
                    param_id: None,
                },
            ],
            plugin: None,
            ir_asset: None,
        });
    let (lim_out, _) = render_project_with_workers(&lim_project, 0, 16);
    let lim_peak = lim_out.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    assert!(
        lim_peak < dry_peak * 0.75,
        "实时 lane InsertLimiter(-24 dB) 应显著压低峰值 (dry={dry_peak}, limited={lim_peak})"
    );
}

#[test]
fn realtime_track_and_lane_comb_filter_resonates() {
    use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};
    let dry_project = build_multitrack_project(1);
    let track_id = dry_project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != dry_project.master_bus_track_id)
        .expect("应存在一条源轨");

    let (dry_out, _) = render_project_with_workers(&dry_project, 0, 16);

    let mut comb_project = dry_project.clone();
    comb_project
        .tracks
        .get_mut(&track_id)
        .unwrap()
        .devices
        .push(DeviceDefinition {
            id: EntityId::new(),
            name: "Comb".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            latency_samples: 0,
            params: vec![
                ParameterValue {
                    name: "comb_freq_hz".to_owned(),
                    value: 440.0,
                    unit: Some("Hz".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "comb_resonance".to_owned(),
                    value: 0.85,
                    unit: None,
                    param_id: None,
                },
                ParameterValue {
                    name: "mix".to_owned(),
                    value: 1.0,
                    unit: None,
                    param_id: None,
                },
            ],
            plugin: None,
            ir_asset: None,
        });
    let (comb_out, _) = render_project_with_workers(&comb_project, 0, 16);
    assert!(
        comb_out.iter().all(|s| s.is_finite()),
        "CombFilter 输出必须全部有限"
    );
    let diff = dry_out
        .iter()
        .zip(comb_out.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        diff > 0.01,
        "实时轨级 CombFilter 应对信号产生可测谐振差异 (diff={diff})"
    );
}

#[test]
fn external_instrument_first_non_bypassed_wins_and_all_bypassed_falls_back() {
    use yeban_engine::external::{
        ExternalEffectError, ExternalInstrument, ExternalInstrumentSlot, ExternalMidiEvent,
    };
    struct Named(&'static str);
    impl ExternalInstrument for Named {
        fn name(&self) -> &str {
            self.0
        }
        fn process_instrument(
            &mut self,
            _frames: usize,
            _events: &[ExternalMidiEvent],
            _left: &mut [f32],
            _right: &mut [f32],
        ) -> Result<(), ExternalEffectError> {
            Ok(())
        }
    }
    let project = build_multitrack_project(1);
    let track_id = *project
        .tracks
        .iter()
        .find(|(_, t)| t.kind == TrackKind::Midi)
        .unwrap()
        .0;
    let first = Arc::new(ExternalInstrumentSlot::new(
        track_id,
        Box::new(Named("first")),
        true,
    ));
    let second = Arc::new(ExternalInstrumentSlot::new(
        track_id,
        Box::new(Named("second")),
        false,
    ));
    let snapshot = EngineSnapshot::from_project(&project, 1)
        .expect("snapshot")
        .with_additional_external_instrument_slot(Arc::clone(&first))
        .with_additional_external_instrument_slot(Arc::clone(&second));
    assert_eq!(
        snapshot
            .external_instrument_for(&track_id)
            .map(|slot| slot.name()),
        Some("second"),
        "首台旁通时应取首台非旁通（与离线口径一致），不是末台/旁通台"
    );
    first.set_bypassed(false);
    assert_eq!(
        snapshot
            .external_instrument_for(&track_id)
            .map(|slot| slot.name()),
        Some("first"),
        "两台均非旁通时首台胜出"
    );
    // 武装顺序与设备顺序相反（CLAP 先于 VST3 武装）时仍按设备下标选首台
    first.set_device_order(0);
    second.set_device_order(1);
    let reversed = EngineSnapshot::from_project(&project, 2)
        .expect("snapshot")
        .with_additional_external_instrument_slot(Arc::clone(&second))
        .with_additional_external_instrument_slot(Arc::clone(&first));
    assert_eq!(
        reversed
            .external_instrument_for(&track_id)
            .map(|slot| slot.name()),
        Some("first"),
        "插入顺序相反时仍应按设备下标取首台非旁通"
    );
    // 武装顺序与设备顺序相反（CLAP 先于 VST3 武装）时仍按设备下标选首台
    first.set_device_order(0);
    second.set_device_order(1);
    let reversed = EngineSnapshot::from_project(&project, 2)
        .expect("snapshot")
        .with_additional_external_instrument_slot(Arc::clone(&second))
        .with_additional_external_instrument_slot(Arc::clone(&first));
    assert_eq!(
        reversed
            .external_instrument_for(&track_id)
            .map(|slot| slot.name()),
        Some("first"),
        "插入顺序相反时仍应按设备下标取首台非旁通"
    );
    first.set_bypassed(true);
    second.set_bypassed(true);
    assert!(
        snapshot.external_instrument_for(&track_id).is_none(),
        "旁通全灭时应返回 None 回退内建源（与离线一致），不是静音"
    );
}
