//! 冻结 S2 判据：冻结轨的实时播放（T-FIX-2005088）。
//!
//! ## 它补的是哪一格
//!
//! S1 只给了模型层冻结事实；实时侧仍对冻结轨跑合成器＋插入链 —— 冻结后听到的
//! 还是 live 声，与烘焙 PCM 无关。修后：`render_branch` 里冻结轨的源是
//! `EngineSnapshot::frozen_audio`（按绝对帧切片），插入链跳过，下游（参数增益 /
//! 电平 / PDC / 相位 / 声相求和）与 live 轨同一条；冻结总线不收 live 输入
//! （`route_panned` 挡在槽外），自己的烘焙走 `defer_own_to_forward` 的暂存路。
//!
//! ## 六条判据
//!
//! | # | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | ① | 冻结轨播烘焙（恒值 0.5）：输出峰值 0.5、片内逐样本恒定、烘焙尾后静音；注入的片段 PCM（0.25）不漏声 | 源是烘焙，不是合成器/片段 |
//! | ② | 冻结轨跳过插入链：武装压缩器的轨，冻结时输出仍是未压缩的 0.5，`insert_strip_frames == 0` 且 `insert_detector_level_db == None`；红对照（同工程不冻结）链跑起来、峰值被压低 | 旁路判据（红对照） |
//! | ③ | 冻结而无烘焙 ⇒ 回退 live 声源（片段 PCM 0.5 照常出声） | 烘焙失败不静默 |
//! | ④ | 立体声烘焙（L 0.5 / R −0.25）左右分路保留 | 分声道强制（右声道不丢） |
//! | ⑤ | 冻结轨自身延迟计 0：live 轨延迟 128 时，冻结轨的烘焙晚 128 帧起声；红对照（不冻结）两者同帧起声 | PDC 置零 |
//! | ⑥ | 冻结轨停住时静音（烘焙不重复播同一片） | 走带状态 |

mod support;

use std::sync::Arc;

use yeban_engine::audio_clip::AudioPcm;
use yeban_engine::snapshot::{EngineSnapshot, FrozenAudio};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, EntityId, LoopConfig,
    ParameterValue, RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};

use support::{audio_clip_asset, audio_clip_project, render_snapshot};

/// 夹具采样率（`support` 的工程用模型默认 `audio_config`；本文件**现读**它）。
fn fixture_rate(project: &YebanProjectV1) -> u32 {
    project.audio_config.sample_rate.hz()
}

/// 平面立体声烘焙（左右恒值）。
fn bake(left: f32, right: f32, frames: usize, sample_rate: u32) -> FrozenAudio {
    FrozenAudio::new(
        Arc::from(vec![left; frames].into_boxed_slice()),
        Arc::from(vec![right; frames].into_boxed_slice()),
        sample_rate,
    )
    .expect("等长左右声道必须合法")
}

/// 一段交织单声道常量 PCM（`frames` 帧、每帧 `value`）。
fn mono_pcm(value: f32, frames: usize, sample_rate: u32) -> AudioPcm {
    let samples: Arc<[f32]> = Arc::from(vec![value; frames].into_boxed_slice());
    AudioPcm::new(samples, 1, sample_rate).expect("单声道常量 PCM 必须合法")
}

/// 冻结一条轨（模型层 `TrackV3::frozen = Some(true)`）。
fn freeze_track(project: &mut YebanProjectV1, track: EntityId) {
    project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条轨")
        .frozen = Some(true);
}

/// 从工程构造快照并注入一轨烘焙（**构造期**，允许分配）。
fn snapshot_with_bake(
    project: &YebanProjectV1,
    track: EntityId,
    audio: FrozenAudio,
) -> EngineSnapshot {
    EngineSnapshot::from_project(project, 1)
        .expect("夹具工程必须能编译成快照")
        .with_frozen_audio(track, audio)
        .expect("注入的烘焙必须被接受")
}

/// 一张效果器设备（`InternalEffect`；与 `channel_strip_insert.rs` 的 `effect` 同款）。
fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "Strip".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 武装通道条的 12 个参数（与 `channel_strip_insert.rs` 的 `ARMED_STRIP` 同款：
/// 三级都启用；阈值 −30 dB / 比率 8 ⇒ −6 dB 的信号必被重压）。
const ARMED_STRIP: [(&str, f32); 12] = [
    ("input_gain_db", -3.0),
    ("eq_low_gain", 8.0),
    ("eq_low_freq", 180.0),
    ("eq_mid_gain", -6.0),
    ("eq_mid_freq", 1_200.0),
    ("eq_mid_q", 1.4),
    ("eq_high_gain", -9.0),
    ("eq_high_freq", 6_000.0),
    ("cutoff_hz", 900.0),
    ("resonance", 0.3),
    ("threshold_db", -30.0),
    ("ratio", 8.0),
];

/// 把设备挂到夹具的那条轨上。
fn mount(project: &mut YebanProjectV1, track: EntityId, devices: Vec<DeviceDefinition>) {
    project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条轨")
        .devices = devices;
}

/// ① 冻结轨播烘焙：峰值 0.5、片内恒定、尾后静音；片段 PCM 不漏声。
#[test]
fn frozen_track_plays_its_bake_not_the_live_source() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let mut project = fixture.project.clone();
    freeze_track(&mut project, fixture.track);
    // 烘焙 24 000 帧（= 摆放长度）；片段 PCM 另注 0.25（live 源若漏声会现形）。
    let snapshot = snapshot_with_bake(&project, fixture.track, bake(0.5, 0.5, 24_000, rate))
        .with_audio_asset(&audio_clip_asset(), mono_pcm(0.25, 24_000, rate))
        .expect("片段 PCM 必须被接受");

    let rendered = render_snapshot(snapshot, 200);
    let inside = 24_000;
    let first = rendered.left[0];
    assert!(
        (first - 0.5).abs() < 1e-6,
        "烘焙 0.5 ⇒ 输出首样本必须是 0.5（实测 {first}）"
    );
    assert!(
        rendered.left[..inside]
            .iter()
            .all(|sample| *sample == first),
        "烘焙区间内左声道必须逐样本恒定"
    );
    assert!(
        rendered.right[..inside]
            .iter()
            .all(|sample| *sample == first),
        "单声道烘焙（L==R）⇒ 右声道必须与左声道同值"
    );
    assert!(
        rendered.left[inside..].iter().all(|sample| *sample == 0.0),
        "烘焙尾后必须静音（不越界读、不重复）"
    );
    assert!(
        rendered.right[inside..].iter().all(|sample| *sample == 0.0),
        "烘焙尾后右声道同样必须静音"
    );
}

/// ② 冻结轨跳过插入链（红对照：同工程不冻结时链跑起来、峰值被压低）。
#[test]
fn frozen_track_skips_its_insert_chain() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let mut project = fixture.project.clone();
    mount(&mut project, fixture.track, vec![effect(&ARMED_STRIP)]);
    freeze_track(&mut project, fixture.track);
    let snapshot = snapshot_with_bake(&project, fixture.track, bake(0.5, 0.5, 48_000, rate))
        .with_audio_asset(&audio_clip_asset(), mono_pcm(0.5, 48_000, rate))
        .expect("片段 PCM 必须被接受");

    let rendered = render_snapshot(snapshot, 200);
    let peak = rendered.left[..24_000]
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(
        (peak - 0.5).abs() < 1e-6,
        "冻结时烘焙必须未经压缩（期望峰值 0.5，实测 {peak}）"
    );
    assert_eq!(
        rendered.stats.insert_strip_frames, 0,
        "冻结时插入链一帧都不应处理"
    );
    assert_eq!(
        rendered.stats.insert_detector_level_db, None,
        "冻结时检波器应无读数（从来没有一台通道条处理过帧）"
    );

    // 红对照：同工程**不冻结** ⇒ 链跑起来（处理帧数 > 0、检波器有读数），
    // −6 dB 的信号被阈值 −30 dB / 比率 8 的压缩器重压 ⇒ 峰值远低于 0.5。
    let mut live_project = fixture.project.clone();
    mount(&mut live_project, fixture.track, vec![effect(&ARMED_STRIP)]);
    let rendered_live = render_snapshot(
        EngineSnapshot::from_project(&live_project, 1)
            .expect("夹具工程必须能编译成快照")
            .with_audio_asset(&audio_clip_asset(), mono_pcm(0.5, 48_000, rate))
            .expect("片段 PCM 必须被接受"),
        200,
    );
    assert!(
        rendered_live.stats.insert_strip_frames > 0,
        "不冻结时插入链必须处理帧（红对照）"
    );
    assert!(
        rendered_live.stats.insert_detector_level_db.is_some(),
        "不冻结时检波器必须有读数（红对照）"
    );
    let live_peak = rendered_live.left[..24_000]
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    // 链跑起来后的峰值（实测 ≈0.35）须 decisively 低于冻结时的 0.5：
    // 阈值 −30 dB / 比率 8 的压缩器对 −6 dB 信号的压限是确定的，
    // 0.4 的界留足余量（红对照的主证据是上面的两条计数器读数）。
    assert!(
        live_peak < 0.4,
        "不冻结时压缩器必须把峰值压下来（实测 {live_peak}，须 < 0.4）"
    );
}

/// ③ 冻结而无烘焙 ⇒ 回退 live 声源（片段 PCM 0.5 照常出声）。
#[test]
fn frozen_track_without_bake_falls_back_to_live_source() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let mut project = fixture.project.clone();
    freeze_track(&mut project, fixture.track);
    let snapshot = EngineSnapshot::from_project(&project, 1)
        .expect("夹具工程必须能编译成快照")
        .with_audio_asset(&audio_clip_asset(), mono_pcm(0.5, 24_000, rate))
        .expect("片段 PCM 必须被接受");

    let rendered = render_snapshot(snapshot, 200);
    let peak = rendered.left[..24_000]
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(
        (peak - 0.5).abs() < 1e-6,
        "无烘焙的冻结轨必须回退到 live 声源（期望峰值 0.5，实测 {peak}）"
    );
}

/// ④ 立体声烘焙左右分路保留（L 0.5 / R −0.25）。
#[test]
fn stereo_bake_keeps_both_channels() {
    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let mut project = fixture.project.clone();
    freeze_track(&mut project, fixture.track);
    let snapshot = snapshot_with_bake(&project, fixture.track, bake(0.5, -0.25, 24_000, rate));

    let rendered = render_snapshot(snapshot, 200);
    assert!(
        (rendered.left[0] - 0.5).abs() < 1e-6,
        "左声道必须是烘焙左值 0.5（实测 {}）",
        rendered.left[0]
    );
    assert!(
        (rendered.right[0] - (-0.25)).abs() < 1e-6,
        "右声道必须是烘焙右值 −0.25（实测 {}）",
        rendered.right[0]
    );
    assert!(
        rendered.left[..24_000]
            .iter()
            .all(|sample| (*sample - 0.5).abs() < 1e-6),
        "左声道烘焙区间内必须恒为 0.5"
    );
    assert!(
        rendered.right[..24_000]
            .iter()
            .all(|sample| (*sample - (-0.25)).abs() < 1e-6),
        "右声道烘焙区间内必须恒为 −0.25"
    );
}

/// ⑤ 冻结轨自身延迟计 0（红对照：不冻结时两者同帧起声）。
///
/// 两轨各带一个 128 帧延迟的空器件（只报延迟、不染色）：live 轨 D = 0，
/// 冻结轨 D = 128 ⇒ 烘焙晚 128 帧起声；不冻结时冻结轨的 D = 0 ⇒ 同帧起声。
#[test]
fn frozen_track_latency_counts_as_zero() {
    let (project, live, frozen) = two_track_latency_project();
    let rate = fixture_rate(&project);
    let mut frozen_project = project.clone();
    freeze_track(&mut frozen_project, frozen);
    let snapshot = snapshot_with_bake(&frozen_project, frozen, bake(0.5, 0.5, 48_000, rate));
    // 两轨的片段 PCM 各注各的（素材哈希不同 ⇒ 互不干扰）。
    let snapshot = snapshot
        .with_audio_asset(
            &yeban_model::AssetHash::of_bytes(b"frozen-pdc-live"),
            mono_pcm(0.25, 48_000, rate),
        )
        .expect("live 轨 PCM 必须被接受");
    let _ = live;
    let rendered = render_snapshot(snapshot, 200);
    // 前 128 帧只有 live 轨（0.25）；第 128 帧起两轨相加（0.75）。
    assert!(
        (rendered.left[0] - 0.25).abs() < 1e-6,
        "第 0 帧应只有 live 轨（期望 0.25，实测 {}）",
        rendered.left[0]
    );
    assert!(
        rendered.left[..128]
            .iter()
            .all(|sample| (*sample - 0.25).abs() < 1e-6),
        "前 128 帧必须只有 live 轨"
    );
    assert!(
        (rendered.left[128] - 0.75).abs() < 1e-6,
        "第 128 帧起冻结轨烘焙应汇入（期望 0.75，实测 {}）",
        rendered.left[128]
    );

    // 红对照：同工程**不冻结** ⇒ 冻结轨的 D = 0 ⇒ 两轨同帧起声（第 0 帧即 0.75）。
    let live_snapshot = EngineSnapshot::from_project(&project, 1)
        .expect("夹具工程必须能编译成快照")
        .with_audio_asset(
            &yeban_model::AssetHash::of_bytes(b"frozen-pdc-live"),
            mono_pcm(0.25, 48_000, rate),
        )
        .expect("live 轨 PCM 必须被接受")
        .with_audio_asset(
            &yeban_model::AssetHash::of_bytes(b"frozen-pdc-frozen"),
            mono_pcm(0.5, 48_000, rate),
        )
        .expect("冻结轨 PCM 必须被接受");
    let rendered_live = render_snapshot(live_snapshot, 200);
    assert!(
        (rendered_live.left[0] - 0.75).abs() < 1e-6,
        "不冻结时两轨应同帧起声（第 0 帧期望 0.75，实测 {}）",
        rendered_live.left[0]
    );
}

/// ⑤ 的夹具：主总线 + 两条音频轨（各 960 tick 摆放），每轨一个 128 帧延迟的空器件。
///
/// 两轨用**不同**的素材哈希（`frozen-pdc-live` / `frozen-pdc-frozen`），
/// 以便分别注入 PCM。
fn two_track_latency_project() -> (YebanProjectV1, EntityId, EntityId) {
    use std::collections::BTreeMap;

    let master = EntityId::new();
    let live = EntityId::new();
    let frozen = EntityId::new();
    let live_clip = EntityId::new();
    let frozen_clip = EntityId::new();

    let mut pool = BTreeMap::new();
    for (clip, asset) in [
        (
            live_clip,
            yeban_model::AssetHash::of_bytes(b"frozen-pdc-live"),
        ),
        (
            frozen_clip,
            yeban_model::AssetHash::of_bytes(b"frozen-pdc-frozen"),
        ),
    ] {
        pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: "Clip".to_owned(),
                content: ClipContent::Audio {
                    asset,
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
    }

    let mut tracks = BTreeMap::new();
    for (id, name, clip) in [(live, "Live", live_clip), (frozen, "Frozen", frozen_clip)] {
        let placement = EntityId::new();
        let mut placements = BTreeMap::new();
        placements.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        // 只报延迟、不染色的空器件（无参数 ⇒ 不武装插入链）。
        let latency_device = DeviceDefinition {
            id: EntityId::new(),
            name: "Latency".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![],
            latency_samples: 128,
            plugin: None,
        };
        tracks.insert(
            id,
            TrackV3 {
                id,
                name: name.to_owned(),
                kind: TrackKind::Audio,
                clips: placements,
                devices: vec![latency_device],
                ..TrackV3::default()
            },
        );
    }
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );

    let mut routing = RoutingGraph {
        nodes: vec![live, frozen, master],
        ..RoutingGraph::default()
    };
    for source in [live, frozen] {
        let edge = EntityId::new();
        routing.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: source,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }

    let project = YebanProjectV1 {
        bpm: 120.0,
        master_bus_track_id: master,
        tracks,
        routing_graph: routing,
        clip_pool: pool,
        ..YebanProjectV1::default()
    };
    (project, live, frozen)
}

/// ⑥ 冻结轨停住时静音。
///
/// `support::render_snapshot` 只跑自由走带；`support::TransportRig::new` 只接受
/// 工程（注不进烘焙）⇒ 这里按同一配方手建迷你装配（快照槽 + 事件通道 +
/// `EngineRuntime`），先跑一个量子确认出声，再 `Stop`，断言停住后静音。
/// 停住的第一个量子允许 ≤66 个非零样本（母线限制器 33 帧前瞻尾巴，与
/// `transport_contract.rs` 的 `stopped_engine_is_silent_and_meters_still_publish`
/// 同口径）；第二个量子必须逐位全零。
#[test]
fn frozen_track_is_silent_when_transport_is_stopped() {
    use yeban_engine::meter::meter_channel;
    use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
    use yeban_engine::rt::EngineRuntime;
    use yeban_engine::snapshot::{RetireQueue, SnapshotSlot, retire_channel};

    struct StoppedRig {
        sender: yeban_engine::ring::EventSender,
        runtime: EngineRuntime,
        output: Vec<f32>,
        // 退役队列必须活着（`TransportRig` 同款：它是 `Runtime` 的字段）。
        _queue: RetireQueue,
    }

    impl StoppedRig {
        fn new(snapshot: EngineSnapshot) -> Self {
            let slot = SnapshotSlot::new(snapshot);
            let (retire, queue) = retire_channel(64);
            let (sender, receiver) = event_channel(64);
            let (publisher, _collector) = meter_channel(4096);
            let runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
            Self {
                sender,
                runtime,
                output: vec![0.0f32; 128 * 2],
                _queue: queue,
            }
        }

        fn send(&mut self, commands: &[TransportCommand]) -> usize {
            let events: Vec<EngineEvent> = commands
                .iter()
                .map(|command| EngineEvent::Transport { command: *command })
                .collect();
            self.sender.publish(&events)
        }

        fn quantum(&mut self) {
            self.output.fill(0.0);
            self.runtime.process_quantum(&mut self.output, 2);
        }

        fn nonzero(&self) -> usize {
            self.output.iter().filter(|sample| **sample != 0.0).count()
        }
    }

    let fixture = audio_clip_project();
    let rate = fixture_rate(&fixture.project);
    let mut project = fixture.project.clone();
    freeze_track(&mut project, fixture.track);
    let snapshot = snapshot_with_bake(&project, fixture.track, bake(0.5, 0.5, 48_000, rate));

    let mut rig = StoppedRig::new(snapshot);
    rig.quantum();
    assert!(rig.nonzero() > 0, "自由跑时冻结轨必须出声（烘焙在播）");
    assert_eq!(rig.send(&[TransportCommand::Stop]), 1);
    rig.quantum();
    assert!(
        rig.nonzero() <= 66,
        "停住后的尾巴只允许是限制器的 33 帧前瞻（实际 {} 个非零样本）",
        rig.nonzero()
    );
    rig.quantum();
    assert_eq!(
        rig.nonzero(),
        0,
        "停住后第二个量子必须逐位静音（烘焙不重复播同一片）"
    );
    assert_eq!(
        rig.runtime.stats().transport_state,
        yeban_engine::transport::TransportState::Stopped,
        "走带必须处于停住态"
    );
}
