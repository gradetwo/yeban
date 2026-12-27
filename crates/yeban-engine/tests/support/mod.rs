//! 集成判据共用的**夹具与渲染驱动**（`line/engine-sound`）。

#![allow(dead_code)]

use std::collections::BTreeMap;

use yeban_engine::meter::meter_channel;
use yeban_engine::ring::event_channel;
use yeban_engine::rt::{EngineRuntime, EngineStats};
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, retire_channel};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, EntityId, LoopConfig,
    MidiNote, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3,
    YebanProjectV1,
};

/// 判据用的采样率/速度：`1 tick = 60 × 48000 / (120 × 960) = 25` 样本。
pub const FIXTURE_BPM: f64 = 120.0;

/// 一个待摆放的音符（夹具输入）。
#[derive(Clone, Copy, Debug)]
pub struct NoteSpec {
    /// 起点 (tick)。
    pub start_tick: u64,
    /// 时值 (tick)。
    pub duration_ticks: u64,
    /// 音高。
    pub pitch: u8,
    /// 力度。
    pub velocity: u8,
}

impl NoteSpec {
    /// 中音 C、力度 100、四分音符（与 `MidiNote::default` 同口径）。
    #[must_use]
    pub const fn quarter(pitch: u8) -> Self {
        Self {
            start_tick: 0,
            duration_ticks: 960,
            pitch,
            velocity: 100,
        }
    }

    /// 指定起点/时值/音高/力度。
    #[must_use]
    pub const fn at(start_tick: u64, duration_ticks: u64, pitch: u8, velocity: u8) -> Self {
        Self {
            start_tick,
            duration_ticks,
            pitch,
            velocity,
        }
    }
}

/// 夹具的**混音参数**（`line/engine-mix` 新增：声相与音色之前，夹具没有这两项）。
#[derive(Clone, Copy, Debug)]
pub struct MixSpec {
    /// 音量 (dB)。
    pub volume_db: f32,
    /// 声相 -1.0..=1.0（0 = 居中）。
    pub pan: f32,
    /// 滤波器截止频率 (Hz)；`None` = 不挂乐器设备（音色旁通）。
    pub cutoff_hz: Option<f32>,
    /// 共振（0..1）。
    pub resonance: f32,
}

impl Default for MixSpec {
    fn default() -> Self {
        Self {
            volume_db: 0.0,
            pan: 0.0,
            cutoff_hz: None,
            resonance: 0.0,
        }
    }
}

impl MixSpec {
    /// 只改音量。
    #[must_use]
    pub const fn volume(volume_db: f32) -> Self {
        Self {
            volume_db,
            pan: 0.0,
            cutoff_hz: None,
            resonance: 0.0,
        }
    }

    /// 只改声相。
    #[must_use]
    pub const fn pan(pan: f32) -> Self {
        Self {
            volume_db: 0.0,
            pan,
            cutoff_hz: None,
            resonance: 0.0,
        }
    }

    /// 挂一个带截止频率的内置乐器设备（⇒ 声部滤波器启用）。
    #[must_use]
    pub const fn tone(cutoff_hz: f32, resonance: f32) -> Self {
        Self {
            volume_db: 0.0,
            pan: 0.0,
            cutoff_hz: Some(cutoff_hz),
            resonance,
        }
    }
}

/// 一个夹具工程的句柄。
#[derive(Clone, Debug)]
pub struct Fixture {
    /// 工程（可 clone 出任意多份**完全相同**的输入 ⇒ 确定性判据）。
    pub project: YebanProjectV1,
    /// 主总线节点。
    pub master: EntityId,
    /// 唯一的 MIDI 轨。
    pub track: EntityId,
}

/// 只有主总线、**没有任何轨道**的工程（"空工程"）。
#[must_use]
pub fn empty_project() -> YebanProjectV1 {
    let master = EntityId::new();
    YebanProjectV1 {
        master_bus_track_id: master,
        routing_graph: RoutingGraph {
            nodes: vec![master],
            ..RoutingGraph::default()
        },
        ..YebanProjectV1::default()
    }
}

/// 主总线 + 一条 MIDI 轨，**没有任何片段**的工程（"无音符工程"）。
#[must_use]
pub fn bare_track_project() -> Fixture {
    build(&[], TrackKind::Midi, true)
}

/// 主总线 + 一条 MIDI 轨 + 一个含给定音符的 MIDI 片段。
#[must_use]
pub fn note_project(notes: &[NoteSpec]) -> Fixture {
    build(notes, TrackKind::Midi, false)
}

/// 同 [`note_project`]，但轨道带上混音参数（音量 / 声相 / 内置乐器音色）。
#[must_use]
pub fn tuned_project(notes: &[NoteSpec], mix: MixSpec) -> Fixture {
    let mut fixture = note_project(notes);
    let track = fixture.track;
    let entry = fixture
        .project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条 MIDI 轨");
    entry.volume_db = mix.volume_db;
    entry.pan = mix.pan;
    if let Some(cutoff_hz) = mix.cutoff_hz {
        let device = EntityId::new();
        entry.devices = vec![DeviceDefinition {
            id: device,
            name: "Hollow".to_owned(),
            kind: DeviceKind::InternalInstrument,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "cutoff_hz".to_owned(),
                    value: cutoff_hz,
                    unit: Some("Hz".to_owned()),
                    param_id: None,
                },
                ParameterValue {
                    name: "resonance".to_owned(),
                    value: mix.resonance,
                    unit: None,
                    param_id: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        }];
    }
    fixture
}

/// 音频片段夹具用的**素材哈希**（`audio_clip_project` 的 `ClipContent::Audio` 引用的那个）。
#[must_use]
pub fn audio_clip_asset() -> yeban_model::AssetHash {
    yeban_model::AssetHash::of_bytes(b"engine-sound-fixture")
}

/// 主总线 + 一条**音频**轨 + 一个 `ClipContent::Audio` 摆放（起点 tick 0、时值 960）。
#[must_use]
pub fn audio_clip_project() -> Fixture {
    audio_clip_project_at(0, 960, 0.0)
}

/// 同 [`audio_clip_project`]，但显式给出摆放的**起点 tick / 时值 / 片段增益 (dB)**。
#[must_use]
pub fn audio_clip_project_at(start_tick: u64, duration_ticks: u64, gain_db: f32) -> Fixture {
    let master = EntityId::new();
    let track = EntityId::new();
    let clip = EntityId::new();
    let placement = EntityId::new();

    let mut pool = BTreeMap::new();
    pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "Kick".to_owned(),
            content: ClipContent::Audio {
                asset: audio_clip_asset(),
                gain_db,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
                reverse: false,
                pan: 0.0,
                send_db: -60.0,
            },
        },
    );
    let mut placements = BTreeMap::new();
    placements.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick,
            duration_ticks,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );

    let mut tracks = BTreeMap::new();
    tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Audio".to_owned(),
            kind: TrackKind::Audio,
            clips: placements,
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

    Fixture {
        project: YebanProjectV1 {
            bpm: FIXTURE_BPM,
            master_bus_track_id: master,
            tracks,
            routing_graph: routing,
            clip_pool: pool,
            ..YebanProjectV1::default()
        },
        master,
        track,
    }
}

/// 通用构造：一条轨（给定类型）+ 可选的一个 MIDI 片段摆放。
#[must_use]
pub fn build(notes: &[NoteSpec], kind: TrackKind, without_clip: bool) -> Fixture {
    let master = EntityId::new();
    let track = EntityId::new();
    let mut tracks = BTreeMap::new();
    let mut pool = BTreeMap::new();

    let mut midi_track = TrackV3 {
        id: track,
        name: "Track".to_owned(),
        kind,
        ..TrackV3::default()
    };
    if !without_clip {
        let clip = EntityId::new();
        let placement = EntityId::new();
        let mut note_map = BTreeMap::new();
        for spec in notes {
            let id = EntityId::new();
            let mut note = MidiNote::new(id, spec.start_tick, spec.pitch, spec.duration_ticks);
            note.velocity = spec.velocity;
            note_map.insert(id, note);
        }
        pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: "Clip".to_owned(),
                content: ClipContent::Midi { notes: note_map },
            },
        );
        let span = notes
            .iter()
            .map(|spec| spec.start_tick + spec.duration_ticks)
            .max()
            .unwrap_or(960);
        midi_track.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: span,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
    }
    tracks.insert(track, midi_track);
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

    Fixture {
        project: YebanProjectV1 {
            bpm: FIXTURE_BPM,
            master_bus_track_id: master,
            tracks,
            routing_graph: routing,
            clip_pool: pool,
            ..YebanProjectV1::default()
        },
        master,
        track,
    }
}

/// 主总线 + **两条** MIDI 轨（各自的片段与音符）+ 两条 `TrackToBus` 边。
#[must_use]
pub fn two_track_project(
    first_notes: &[NoteSpec],
    second_notes: &[NoteSpec],
) -> (YebanProjectV1, EntityId, EntityId) {
    let master = EntityId::new();
    let first = EntityId::new();
    let second = EntityId::new();
    let mut tracks = BTreeMap::new();
    let mut pool = BTreeMap::new();
    let mut routing = RoutingGraph {
        nodes: vec![first, second, master],
        ..RoutingGraph::default()
    };

    for (track, notes) in [(first, first_notes), (second, second_notes)] {
        let clip = EntityId::new();
        let placement = EntityId::new();
        let mut note_map = BTreeMap::new();
        for spec in notes {
            let id = EntityId::new();
            let mut note = MidiNote::new(id, spec.start_tick, spec.pitch, spec.duration_ticks);
            note.velocity = spec.velocity;
            note_map.insert(id, note);
        }
        pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: "Clip".to_owned(),
                content: ClipContent::Midi { notes: note_map },
            },
        );
        let span = notes
            .iter()
            .map(|spec| spec.start_tick + spec.duration_ticks)
            .max()
            .unwrap_or(960);
        let mut midi_track = TrackV3 {
            id: track,
            name: "Track".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        midi_track.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: span,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        tracks.insert(track, midi_track);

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

    (
        YebanProjectV1 {
            bpm: FIXTURE_BPM,
            master_bus_track_id: master,
            tracks,
            routing_graph: routing,
            clip_pool: pool,
            ..YebanProjectV1::default()
        },
        first,
        second,
    )
}

/// PDC 槽位重绑夹具里**长支路**的设备链上报延迟（采样点）。
pub const PDC_REBIND_LATENCY: u32 = 400;

/// PDC 槽位重绑夹具的**音符时值**（tick）：960 = 一个四分音符 = 24 000 帧。
pub const PDC_REBIND_NOTE_TICKS: u64 = 960;

/// PDC 槽位重绑夹具的**力度**。
const PDC_REBIND_VELOCITY: u8 = 40;

/// **PDC 槽位重绑**夹具的角色（`line/engine-20` 新增）。
#[derive(Clone, Debug)]
pub struct PdcRebindFixture {
    /// 满计划：`removed` / `keeper` / `slow` / `master` 四条节点都在。
    pub project: YebanProjectV1,
    /// 剪掉 `removed` 之后的工程（同一组身份、同一条 `slow`、同一条 `master`）。
    pub pruned: YebanProjectV1,
    /// 被剪掉的支路（键序最小 ⇒ 占第 1 槽，且它有音频历史）。
    pub removed: EntityId,
    /// 幸存支路（键序第二 ⇒ 剪枝后下移进第 1 槽；它自己**没有音符**）。
    pub keeper: EntityId,
    /// 长支路（键序第三；它的上报延迟钉住 `L_max`，它自己**没有音符**）。
    pub slow: EntityId,
    /// 主总线（键序最大）。
    pub master: EntityId,
}

/// 构造 [`PdcRebindFixture`]。
#[must_use]
pub fn pdc_rebind_fixture() -> PdcRebindFixture {
    let mut ids: [EntityId; 4] = core::array::from_fn(|_| EntityId::new());
    ids.sort_unstable();
    assert!(
        ids.windows(2).all(|pair| pair[0] != pair[1]),
        "四个身份必须两两不同：{ids:?}"
    );
    let [removed, keeper, slow, master] = ids;
    PdcRebindFixture {
        project: rebind_project(removed, keeper, slow, master, true),
        pruned: rebind_project(removed, keeper, slow, master, false),
        removed,
        keeper,
        slow,
        master,
    }
}

/// 一条没有任何片段的 MIDI 轨（渲染出来是逐位静音）。
fn rebind_silent_track(id: EntityId, name: &str) -> TrackV3 {
    TrackV3 {
        id,
        name: name.to_owned(),
        kind: TrackKind::Midi,
        ..TrackV3::default()
    }
}

/// 一条有一个 960 tick 长音符的 MIDI 轨（`t = 0` 起音，力度见
fn rebind_sounding_track(id: EntityId) -> (TrackV3, ClipPoolEntry) {
    let clip = EntityId::new();
    let placement = EntityId::new();
    let note_id = EntityId::new();
    let mut note = MidiNote::new(note_id, 0, 60, PDC_REBIND_NOTE_TICKS);
    note.velocity = PDC_REBIND_VELOCITY;
    let entry = ClipPoolEntry {
        id: clip,
        name: "Rebind clip".to_owned(),
        content: ClipContent::Midi {
            notes: BTreeMap::from([(note_id, note)]),
        },
    };
    let mut track = rebind_silent_track(id, "Removed");
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: PDC_REBIND_NOTE_TICKS,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    (track, entry)
}

/// 组装夹具工程；`keep_removed = false` 时**整条** `removed` 轨（及其路由边）都不存在。
fn rebind_project(
    removed: EntityId,
    keeper: EntityId,
    slow: EntityId,
    master: EntityId,
    keep_removed: bool,
) -> YebanProjectV1 {
    let mut tracks = BTreeMap::new();
    let mut pool = BTreeMap::new();
    let mut nodes = vec![keeper, slow, master];

    if keep_removed {
        let (track, clip) = rebind_sounding_track(removed);
        pool.insert(clip.id, clip);
        tracks.insert(removed, track);
        nodes.push(removed);
    }
    tracks.insert(keeper, rebind_silent_track(keeper, "Keeper"));

    let mut slow_track = rebind_silent_track(slow, "Slow");
    slow_track.devices = vec![DeviceDefinition {
        id: EntityId::new(),
        name: "Reported".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: Vec::new(),
        latency_samples: PDC_REBIND_LATENCY,
        plugin: None,
        ir_asset: None,
    }];
    tracks.insert(slow, slow_track);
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
        nodes,
        ..RoutingGraph::default()
    };
    for source in tracks.keys().copied().filter(|id| *id != master) {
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

    YebanProjectV1 {
        bpm: FIXTURE_BPM,
        master_bus_track_id: master,
        tracks,
        routing_graph: routing,
        clip_pool: pool,
        ..YebanProjectV1::default()
    }
}

/// 一次端到端渲染的结果。
#[derive(Clone, Debug)]
pub struct Render {
    /// 左声道（逐帧）。
    pub left: Vec<f32>,
    /// 右声道（逐帧）。
    pub right: Vec<f32>,
    /// 渲染结束时的引擎统计。
    pub stats: EngineStats,
    /// 渲染结束时音频线程持有的快照修订号。
    pub revision: Option<u64>,
}

impl Render {
    /// 帧数。
    #[must_use]
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    /// 左右声道里**非零**的样本数。
    #[must_use]
    pub fn nonzero(&self) -> usize {
        self.left
            .iter()
            .chain(self.right.iter())
            .filter(|sample| **sample != 0.0)
            .count()
    }

    /// 峰值（绝对值最大）。
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.left
            .iter()
            .chain(self.right.iter())
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
    }

    /// 指纹：对**全部样本的位模式**做 FNV-1a 64（含左右两声道）。
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for sample in self.left.iter().chain(self.right.iter()) {
            for byte in sample.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        hash
    }

    /// 左声道样本的位模式（逐位比较用）。
    #[must_use]
    pub fn left_bits(&self) -> Vec<u32> {
        self.left.iter().map(|sample| sample.to_bits()).collect()
    }
}

/// 从工程渲染 `quanta` 个量子（每个量子 128 帧）。
#[must_use]
pub fn render(project: &YebanProjectV1, quanta: usize) -> Render {
    render_with(project, quanta, 1, |_, _| {})
}

/// 同 [`render`]，但**显式打开母线限制器**（`limiter_enabled = true`）。
#[must_use]
pub fn render_with_limiter(project: &YebanProjectV1, quanta: usize) -> Render {
    render_with_limiter_and(project, quanta, |_, _| {})
}

/// 同 [`render_with_limiter`]，但允许在每个量子边界执行一个动作。
pub fn render_with_limiter_and<F>(project: &YebanProjectV1, quanta: usize, at: F) -> Render
where
    F: FnMut(usize, &mut Runtime),
{
    let snapshot = EngineSnapshot::from_project_with_limiter(project, 1, true)
        .expect("夹具工程必须能编译成快照");
    render_snapshot_with(snapshot, quanta, at)
}

/// 同 [`render`]，但允许在每个量子边界执行一个动作（用于"快照切换"判据）。
pub fn render_with<F>(project: &YebanProjectV1, quanta: usize, revision: u64, at: F) -> Render
where
    F: FnMut(usize, &mut Runtime),
{
    let snapshot =
        EngineSnapshot::from_project(project, revision).expect("夹具工程必须能编译成快照");
    render_snapshot_with(snapshot, quanta, at)
}

/// 同 [`render`]，但快照由调用方先构造好。
pub fn render_snapshot(snapshot: EngineSnapshot, quanta: usize) -> Render {
    render_snapshot_with(snapshot, quanta, |_, _| {})
}

/// [`render_with`] / [`render_snapshot`] 的共同实现（快照已就绪）。
fn render_snapshot_with<F>(snapshot: EngineSnapshot, quanta: usize, mut at: F) -> Render
where
    F: FnMut(usize, &mut Runtime),
{
    let slot = SnapshotSlot::new(snapshot);
    let (retire, queue) = retire_channel(64);
    let (_sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(4096);
    let runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
    let mut rig = Runtime {
        slot,
        queue,
        runtime,
    };

    let mut left = Vec::with_capacity(quanta * 128);
    let mut right = Vec::with_capacity(quanta * 128);
    let mut out = vec![0.0f32; 128 * 2];
    for quantum in 0..quanta {
        at(quantum, &mut rig);
        out.fill(0.0);
        rig.runtime.process_quantum(&mut out, 2);
        for frame in 0..128 {
            left.push(out[frame * 2]);
            right.push(out[frame * 2 + 1]);
        }
    }
    Render {
        left,
        right,
        stats: rig.runtime.stats(),
        revision: rig.runtime.revision(),
    }
}

/// 测试用的引擎装配（快照槽 + 退役队列 + 渲染驱动）。
pub struct Runtime {
    /// 快照槽（控制线程侧）。
    pub slot: std::sync::Arc<SnapshotSlot>,
    /// 退役回收队列（主线程侧）。
    pub queue: yeban_engine::snapshot::RetireQueue,
    /// 实时渲染驱动。
    pub runtime: EngineRuntime,
}

impl Runtime {
    /// 发布一份**等价**的新快照（只改 `revision`）⇒ 触发音频线程的快照切换。
    pub fn publish_equivalent(&self, project: &YebanProjectV1, revision: u64) {
        let snapshot = EngineSnapshot::from_project(project, revision).expect("等价快照");
        self.slot.publish(snapshot);
    }
}

/// 累计调谐（RMS）：返回 `(rms, peak)`。
#[must_use]
pub fn rms_peak(samples: &[f32]) -> (f64, f32) {
    let energy: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    let rms = if samples.is_empty() {
        0.0
    } else {
        (energy / samples.len() as f64).sqrt()
    };
    let peak = samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    (rms, peak)
}

/// 零交叉计数（音高判据）。
#[must_use]
pub fn zero_crossings(samples: &[f32]) -> usize {
    samples
        .windows(2)
        .filter(|pair| (pair[0] < 0.0) != (pair[1] < 0.0))
        .count()
}

/// 直接驱动 [`yeban_engine::synth::SynthEngine`] 的最小夹具。
pub struct SynthRig {
    /// 被测合成器。
    pub engine: yeban_engine::synth::SynthEngine,
    /// 该轨身份。
    pub track: EntityId,
    /// 采样率。
    pub sample_rate: f32,
}

impl SynthRig {
    /// 组装：48 kHz、一条轨、给定音色。
    #[must_use]
    pub fn new(tones: &yeban_engine::synth::ToneParams) -> Self {
        let track = EntityId::new();
        let mut engine = yeban_engine::synth::SynthEngine::new(48_000);
        engine.begin_snapshot(48_000, &[track], [(&track, tones)], []);
        Self {
            engine,
            track,
            sample_rate: 48_000.0,
        }
    }

    /// 渲染一段（`quanta` 个 128 帧量子），返回单声道样本。
    #[must_use]
    pub fn render(
        &mut self,
        schedule: &yeban_engine::synth::NoteSchedule,
        quanta: usize,
    ) -> Vec<f32> {
        let mut out = vec![0.0f32; 128];
        let mut rendered = Vec::with_capacity(quanta * 128);
        for _ in 0..quanta {
            self.engine
                .render_track(self.track, Some(schedule), None, &mut out);
            self.engine.advance(128);
            rendered.extend_from_slice(&out);
        }
        rendered
    }
}

/// 造一个已调度音符（48 kHz、力度 127、`gain` 由调用方给）。
#[must_use]
pub fn scheduled(
    start_sample: u64,
    end_sample: u64,
    pitch: u8,
    gain: f32,
    sample_rate: f32,
) -> yeban_engine::synth::ScheduledNote {
    let freq = yeban_dsp_note_to_hz(pitch);
    yeban_engine::synth::ScheduledNote::new(
        start_sample,
        end_sample,
        pitch,
        127,
        freq,
        gain,
        sample_rate,
    )
}

/// 等程律频率（夹具用；与 `yeban_dsp::math::note_to_hz` 同式）。
#[must_use]
pub fn yeban_dsp_note_to_hz(pitch: u8) -> f32 {
    440.0 * 2.0f32.powf((f32::from(pitch) - 69.0) / 12.0)
}

/// 相邻样本的**最大**位移（爆音判据的核心读数）。
#[must_use]
pub fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .fold(0.0f32, |worst, pair| worst.max((pair[1] - pair[0]).abs()))
}

/// 一次渲染里某个位置的**最大**相邻位移（用于"窃取发生处"的局部读数）。
#[must_use]
pub fn max_step_in(samples: &[f32], from: usize, to: usize) -> f32 {
    let to = to.min(samples.len());
    if from >= to {
        return 0.0;
    }
    max_step(&samples[from..to])
}

/// 走带判据的装配：**保留事件生产端**，因此可以在量子之间真的发走带命令。
pub struct TransportRig {
    /// 快照槽（控制线程侧）。
    pub slot: std::sync::Arc<SnapshotSlot>,
    /// 退役回收队列（主线程侧）。
    pub queue: yeban_engine::snapshot::RetireQueue,
    /// 事件生产端（控制线程侧）。
    pub sender: yeban_engine::ring::EventSender,
    /// 实时渲染驱动。
    pub runtime: EngineRuntime,
    /// 最近一个量子的交错输出（左/右）。
    pub output: Vec<f32>,
}

impl TransportRig {
    /// 按工程建装配（48 kHz 由 `audio_config` 决定；`quanta` 由调用方逐个驱动）。
    #[must_use]
    pub fn new(project: &YebanProjectV1, revision: u64) -> Self {
        let snapshot = EngineSnapshot::from_project(project, revision).expect("夹具工程必须能编译");
        let slot = SnapshotSlot::new(snapshot);
        let (retire, queue) = retire_channel(64);
        let (sender, receiver) = event_channel(64);
        let (publisher, _collector) = meter_channel(4096);
        let runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
        Self {
            slot,
            queue,
            sender,
            runtime,
            output: vec![0.0f32; 128 * 2],
        }
    }

    /// 发一批走带命令（**恰好一次**批量 API；返回实际写入条数）。
    pub fn send(&mut self, commands: &[yeban_engine::ring::TransportCommand]) -> usize {
        let events: Vec<yeban_engine::ring::EngineEvent> = commands
            .iter()
            .map(|command| yeban_engine::ring::EngineEvent::Transport { command: *command })
            .collect();
        self.sender.publish(&events)
    }

    /// 推一个 128 帧的量子（真实运行时量子长度 [ARCH-DET-001]）。
    pub fn quantum(&mut self) {
        self.output.fill(0.0);
        self.runtime.process_quantum(&mut self.output, 2);
    }

    /// 推 `count` 个量子。
    pub fn quanta(&mut self, count: usize) {
        for _ in 0..count {
            self.quantum();
        }
    }

    /// 左声道（本量子）。
    #[must_use]
    pub fn left(&self) -> Vec<f32> {
        self.output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| pair[0])
            .collect()
    }

    /// 本量子两声道里非零样本数（"停住是否真的静音"的读数）。
    #[must_use]
    pub fn nonzero(&self) -> usize {
        self.output.iter().filter(|sample| **sample != 0.0).count()
    }
}
