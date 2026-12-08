//! 任务单 `#158`：**总线（aux 返回）上的插入链** —— 让 `SendToAux` 送进 Aux 的
//! 信号在**实时监听**里也过那条总线自己的 EQ / 混响 / 卷积混响。
//!
//! `#154` 把路由图接进了实时引擎，但总线暂存池里的**累积信号**只乘边增益 ⇒ 送到 aux
//! 的只是"干"总线：混响只有**导出**里响（离线 `RenderPlan` 在**求和之后**给每个
//! 非 master 节点跑 `InsertChain`），监听里听不到。本文件判的就是这条缺口被补上。
//!
//! | 编号 | 判据 | 怎么变红（注入） |
//! | :--- | :--- | :--- |
//! | B1 | 总线 `reverb_wet: 1` ⇒ 音符结束后 **200–700 ms** 的尾窗 RMS 显著高于 `reverb_wet: 0`；且 `insert_reverb_frames == 渲染帧数`（每量子每节点**恰好一次**） | 转发前不跑链（尾窗 = 0，计数 0）/ 逐轨与转发各跑一次（计数 2×、尾巴两倍速衰减） |
//! | B2 | 总线 `eq_low_gain: +12` ⇒ 低频夹具 RMS 上升（给 dB 读数） | 总线 EQ 没接 / 参数没进器件 |
//! | B3 | `bypassed = true` ⇒ 回到干信号（与"没有设备"逐位相同）且三个插入计数全 0 | 旁通设备仍被武装 |
//! | B4 | **快路**：无设备总线 ⇒ 三个插入计数 0、输出与**直连 master** 逐位相同；同夹具挂设备 ⇒ 计数 > 0 且输出不同 | 无设备总线也进插入路径（下混会改变**硬声相**的 L/R） |
//! | B5 | 尺寸红线 ＋ 三件器件类型的 `size_of` 读数（裁决 (甲) 的代价背景） | 为"左右各一套"加每总线状态 |
//! | B6 | **卷积混响**也在总线上生效：`conv_wet: 1` 与无设备臂的**差信号**（＝纯湿输出）在 IR 长度窗内非零；`insert_convolution_frames == 渲染帧数` | 卷积级没接 / 只跑在逐轨路径 |
//!
//! 判据全部走**产品路径**：`YebanProjectV1` → `EngineSnapshot::from_project` →
//! `EngineRuntime::process_quantum`（`support::render`）。夹具的时间栅格与
//! `tests/bus_routing.rs` 相同：120 BPM / 48 kHz / 960 PPQ ⇒ **1 tick = 25 样本**。
//!
//! ⚠ **本文件不证明"与导出逐位相同"**：实时总线插入是**下混成单声道**（裁决 (甲)），
//! 离线是**真立体声**插入；对齐的是"有/没有"插入，不是逐位（报告 §7 登记）。

mod support;

use std::collections::BTreeMap;

use support::{NoteSpec, render, rms_peak};
use yeban_engine::insert::{ChannelStrip, ConvolutionReverb, Reverb};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::sfz_instrument::{PreparedRegion, SfzVoice, SfzVoicePool};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, DeviceDefinition, DeviceKind, EntityId, LoopConfig,
    MidiNote, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind, TrackKind, TrackV3,
    YebanProjectV1,
};

/// B1 的渲染长度：2,400 × 128 = 307,200 帧 = 6.4 s @48 kHz（尾窗必须落在音符之后很远）。
const TAIL_QUANTA: usize = 2_400;

/// B2/B3/B4 的渲染长度：400 × 128 = 51,200 帧 ≈ 1.07 s（足够覆盖 1 s 的音符）。
const SHORT_QUANTA: usize = 400;

/// 一个待摆放的音符（与 `support::NoteSpec` 同形，这里只做别名，便于阅读）。
type Note = NoteSpec;

/// 一条测试轨的声明。
struct TrackSpec {
    id: EntityId,
    kind: TrackKind,
    pan: f32,
    volume_db: f32,
    notes: Vec<Note>,
    devices: Vec<DeviceDefinition>,
}

impl TrackSpec {
    fn midi_notes(id: EntityId, pan: f32, volume_db: f32, notes: Vec<Note>) -> Self {
        Self {
            id,
            kind: TrackKind::Midi,
            pan,
            volume_db,
            notes,
            devices: Vec::new(),
        }
    }

    fn aux(id: EntityId, devices: Vec<DeviceDefinition>) -> Self {
        Self {
            id,
            kind: TrackKind::AuxReturn,
            pan: 0.0,
            volume_db: 0.0,
            notes: Vec::new(),
            devices,
        }
    }
}

/// 一条测试边。
struct EdgeSpec {
    source: EntityId,
    destination: EntityId,
    kind: RoutingKind,
}

/// 一张效果器设备（`InternalEffect`，与 `tests/reverb_insert.rs` 同款）。
fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "Effect".to_owned(),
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

/// 一台混响设备；`wet = 0` 是"武装但器件的 `is_active()` 为假"的那一档。
fn reverb_device(wet: f32, size: f32) -> DeviceDefinition {
    effect(&[("reverb_size", size), ("reverb_wet", wet)])
}

/// 组装工程（音轨 + 片段池 + 路由图）。
fn build_project(master: EntityId, tracks: &[TrackSpec], edges: &[EdgeSpec]) -> YebanProjectV1 {
    let mut map = BTreeMap::new();
    let mut pool = BTreeMap::new();
    for spec in tracks {
        let mut track = TrackV3 {
            id: spec.id,
            name: "Track".to_owned(),
            kind: spec.kind,
            pan: spec.pan,
            volume_db: spec.volume_db,
            devices: spec.devices.clone(),
            ..TrackV3::default()
        };
        if !spec.notes.is_empty() {
            let clip = EntityId::new();
            let placement = EntityId::new();
            let mut note_map = BTreeMap::new();
            for note in &spec.notes {
                let id = EntityId::new();
                let mut entry = MidiNote::new(id, note.start_tick, note.pitch, note.duration_ticks);
                entry.velocity = note.velocity;
                note_map.insert(id, entry);
            }
            pool.insert(
                clip,
                ClipPoolEntry {
                    id: clip,
                    name: "Clip".to_owned(),
                    content: ClipContent::Midi { notes: note_map },
                },
            );
            let span = spec
                .notes
                .iter()
                .map(|note| note.start_tick + note.duration_ticks)
                .max()
                .unwrap_or(480);
            track.clips.insert(
                placement,
                ClipPlacement {
                    id: placement,
                    clip_id: clip,
                    start_tick: 0,
                    duration_ticks: span,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
        }
        map.insert(spec.id, track);
    }
    map.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );

    let mut routing = RoutingGraph {
        nodes: Vec::new(),
        ..RoutingGraph::default()
    };
    for spec in tracks {
        routing.nodes.push(spec.id);
    }
    routing.nodes.push(master);
    for edge in edges {
        let id = EntityId::new();
        routing.edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: edge.source,
                destination_node: edge.destination,
                kind: edge.kind,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }

    YebanProjectV1 {
        bpm: 120.0,
        master_bus_track_id: master,
        tracks: map,
        routing_graph: routing,
        clip_pool: pool,
        ..YebanProjectV1::default()
    }
}

/// 夹具：轨 A `SendToAux` → aux → `BusToMaster` → master。
fn send_project(
    note: Note,
    pan: f32,
    volume_db: f32,
    aux_devices: Vec<DeviceDefinition>,
) -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let aux = EntityId::new();
    build_project(
        master,
        &[
            TrackSpec::midi_notes(track, pan, volume_db, vec![note]),
            TrackSpec::aux(aux, aux_devices),
        ],
        &[
            EdgeSpec {
                source: track,
                destination: aux,
                kind: RoutingKind::SendToAux,
            },
            EdgeSpec {
                source: aux,
                destination: master,
                kind: RoutingKind::BusToMaster,
            },
        ],
    )
}

/// 对照夹具：轨 A **直连 master**（没有 aux，也没有路由边）。
fn direct_project(note: Note, pan: f32) -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    build_project(
        master,
        &[TrackSpec::midi_notes(track, pan, 0.0, vec![note])],
        &[],
    )
}

/// 尾窗（B1）：音符在 tick 960 结束 = 样本 **24,000**；200 ms = 9,600 样本，
/// 700 ms = 33,600 样本 ⇒ `[33_600, 57_600)`。2,400 个量子 = 307,200 帧 ⇒ 窗口在内。
const TAIL_WINDOW: core::ops::Range<usize> = 33_600..57_600;

/// 线性 RMS → dBFS（与 `tests/channel_strip_insert.rs` 的 C10 同一把尺子）。
fn dbfs(linear: f64) -> f64 {
    20.0 * (linear.max(1e-12)).log10()
}

/// 快照里这份工程**确实**启用了总线暂存池（否则本文件的夹具根本没走到那条路径）。
fn assert_uses_buses(project: &YebanProjectV1) {
    let snapshot = EngineSnapshot::from_project(project, 1).expect("夹具必须能编译成快照");
    assert!(
        snapshot.routing().uses_buses(),
        "夹具必须有非 master 目的地（否则总线转发段不进）"
    );
}

/// B1：**实时总线上有混响**。
///
/// 判据：音符结束后 200–700 ms 的尾窗里，`reverb_wet: 1` 的 RMS 显著高于
/// `reverb_wet: 0`；并且 `insert_reverb_frames` **恰好等于渲染帧数**（每量子每节点
/// 一次 —— 若逐轨阶段也跑，计数会翻倍、混响尾巴会以两倍速衰减）。
#[test]
fn b1_the_bus_reverb_tail_is_audible_after_the_note_ends() {
    let note = Note::at(0, 960, 48, 40);
    let dry_project = send_project(note, 0.0, 0.0, vec![reverb_device(0.0, 0.8)]);
    let wet_project = send_project(note, 0.0, 0.0, vec![reverb_device(1.0, 0.8)]);
    assert_uses_buses(&wet_project);
    let dry = render(&dry_project, TAIL_QUANTA);
    let wet = render(&wet_project, TAIL_QUANTA);

    let (dry_tail, _) = rms_peak(&dry.left[TAIL_WINDOW]);
    let (wet_tail, _) = rms_peak(&wet.left[TAIL_WINDOW]);
    let expected_frames = (TAIL_QUANTA * 128) as u64;
    println!(
        "[#158/B1] 尾窗 [{}..{})：wet=0 RMS={:.9}（{:.3} dBFS）；wet=1 RMS={:.9}（{:.3} dBFS）；\
         两档差={:+.3} dB；insert_reverb_frames: wet=0 {} / wet=1 {}（渲染帧数 {}）；\
         limiter_gain_reductions={}",
        TAIL_WINDOW.start,
        TAIL_WINDOW.end,
        dry_tail,
        dbfs(dry_tail),
        wet_tail,
        dbfs(wet_tail),
        dbfs(wet_tail) - dbfs(dry_tail),
        dry.stats.insert_reverb_frames,
        wet.stats.insert_reverb_frames,
        expected_frames,
        wet.stats.limiter_gain_reductions,
    );

    assert_eq!(
        dry.stats.insert_reverb_frames, 0,
        "wet=0 ⇒ 器件的 is_active() 为假 ⇒ 状态不推进、计数必须为 0"
    );
    assert_eq!(
        wet.stats.insert_reverb_frames, expected_frames,
        "总线混响必须**恰好每量子处理一次**（每节点每量子一次）"
    );
    // ⭐ **stage 20**：总线插入链自己的覆盖度读数 —— 与"轨上器件"分开口径。
    // ⚠ `wet=0` 的臂**仍挂着已武装器件**（`has_armed_insert_devices` 为真）⇒ 链照样跑
    // （与主总线 M5 的"武装即跑"同一口径），只是混响级不推进。
    assert_eq!(
        dry.stats.bus_insert_frames, expected_frames,
        "已武装但湿声为 0 ⇒ 总线链照样每量子跑一次（⛔ 不是 0）"
    );
    assert_eq!(
        wet.stats.bus_insert_frames, expected_frames,
        "处理型总线的插入链必须每量子恰好处理一次（⛔ 不是 2×）"
    );
    assert!(
        dry_tail < 1e-5,
        "wet=0 的尾窗必须是静音（release 0.05 s ≪ 200 ms）：{dry_tail:.9}"
    );
    assert!(
        wet_tail > 1e-3,
        "wet=1 的尾窗必须听到混响尾巴（> 1e-3）：{wet_tail:.9}"
    );
    assert!(
        wet_tail > 10.0 * dry_tail,
        "wet=1 的尾窗 RMS 必须显著高于 wet=0 基线（实得 {:.1}×）",
        wet_tail / dry_tail.max(f64::MIN_POSITIVE)
    );
    assert_eq!(
        wet.stats.limiter_gain_reductions, 0,
        "尾窗读数必须整体低于母线限制器阈值 ⇒ 归因唯一"
    );
    // 每量子每节点**恰好一次**的电平发布：A + aux + master = 3 帧/量子。
    // `meter_frames + meter_dropped_frames` 是"应发布帧数"（队列容量不足时后者补上）。
    assert_eq!(
        wet.stats.meter_frames + wet.stats.meter_dropped_frames,
        3 * TAIL_QUANTA as u64,
        "三条可渲染节点每量子恰好一帧（处理型总线的电平帧被搬到转发阶段，⛔ 不重复计量）"
    );
}

/// B2：**EQ 在总线上也生效**。
///
/// 夹具音高 36（C2 ≈ 65.4 Hz）+ 总线 `eq_low_gain: +12 dB`（低架）。轨音量 −12 dB
/// 让提升之后仍低于母线限制器阈值（否则 RMS 差不能唯一归因给通道条）。
#[test]
fn b2_the_bus_eq_raises_the_low_band() {
    let note = Note::at(0, 1_920, 36, 40);
    let plain = send_project(note, 0.0, -12.0, Vec::new());
    let boosted = send_project(
        note,
        0.0,
        -12.0,
        vec![effect(&[("eq_low_gain", 12.0), ("eq_low_freq", 200.0)])],
    );
    assert_uses_buses(&boosted);
    let plain = render(&plain, SHORT_QUANTA);
    let boosted = render(&boosted, SHORT_QUANTA);

    // 只看**音符还在响**的窗口（0..1 s = 0..48,000 样本），尾巴不参与。
    let window = 0..48_000;
    let (plain_rms, plain_peak) = rms_peak(&plain.left[window.clone()]);
    let (boosted_rms, boosted_peak) = rms_peak(&boosted.left[window]);
    println!(
        "[#158/B2] 低频夹具（pitch 36 ≈ 65.4 Hz，轨音量 −12 dB）：无设备 RMS={:.9}（{:.3} dBFS，峰值 {:.6}）；\
         总线 EQ +12 dB RMS={:.9}（{:.3} dBFS，峰值 {:.6}）；差={:+.3} dB；\
         insert_strip_frames={}；limiter_gain_reductions={}",
        plain_rms,
        dbfs(plain_rms),
        plain_peak,
        boosted_rms,
        dbfs(boosted_rms),
        boosted_peak,
        dbfs(boosted_rms) - dbfs(plain_rms),
        boosted.stats.insert_strip_frames,
        boosted.stats.limiter_gain_reductions,
    );

    assert_eq!(
        plain.stats.insert_strip_frames, 0,
        "无设备的总线必须走快路（通道条计数 0）"
    );
    assert_eq!(
        boosted.stats.insert_strip_frames,
        (SHORT_QUANTA * 128) as u64,
        "总线通道条必须**恰好每量子处理一次**"
    );
    assert_eq!(
        boosted.stats.limiter_gain_reductions, 0,
        "提升臂必须整体低于母线限制器阈值 ⇒ RMS 差归因唯一"
    );
    assert!(
        boosted_peak < 0.9,
        "峰值 {boosted_peak:.6} 必须低于限制器阈值 0.9"
    );
    assert!(
        dbfs(boosted_rms) - dbfs(plain_rms) > 3.0,
        "总线上的 +12 dB 低架必须让低频夹具的 RMS 上升 > 3 dB（实得 {:+.3} dB）",
        dbfs(boosted_rms) - dbfs(plain_rms)
    );
    assert_ne!(
        plain.left_bits(),
        boosted.left_bits(),
        "总线 EQ 必须真的改变输出（逐位相同 ⇒ 链路没接上）"
    );
}

/// B3：**旁通生效** —— `bypassed = true` 的设备不武装 ⇒ 回到干信号。
///
/// 对照是"**没有设备**"的同一条工程：两者必须**逐位相同**（旁通不是"参数取成透明"，
/// 而是整台设备在构造期就被 `InsertParams::from_devices` 跳过）。
#[test]
fn b3_a_bypassed_bus_insert_returns_the_dry_signal() {
    let note = Note::at(0, 960, 48, 40);
    let mut bypassed_reverb = reverb_device(1.0, 0.8);
    bypassed_reverb.bypassed = true;
    let dry = send_project(note, 0.0, 0.0, Vec::new());
    let bypassed = send_project(note, 0.0, 0.0, vec![bypassed_reverb]);
    assert_uses_buses(&bypassed);
    let dry = render(&dry, SHORT_QUANTA);
    let bypassed = render(&bypassed, SHORT_QUANTA);

    let (dry_tail, _) = rms_peak(&dry.left[30_000..]);
    let (bypassed_tail, _) = rms_peak(&bypassed.left[30_000..]);
    println!(
        "[#158/B3] bypassed=true：fingerprint={:#018x}（无设备 {:#018x}）；\
         insert_strip/reverb/convolution={}/{}/{}；尾段 RMS={:.9}（无设备 {:.9}）",
        bypassed.fingerprint(),
        dry.fingerprint(),
        bypassed.stats.insert_strip_frames,
        bypassed.stats.insert_reverb_frames,
        bypassed.stats.insert_convolution_frames,
        bypassed_tail,
        dry_tail,
    );

    assert_eq!(
        dry.fingerprint(),
        bypassed.fingerprint(),
        "bypassed=true 必须与'没有设备'逐位相同"
    );
    assert_eq!(bypassed.stats.insert_strip_frames, 0);
    assert_eq!(bypassed.stats.insert_reverb_frames, 0);
    assert_eq!(bypassed.stats.insert_convolution_frames, 0);
    assert!(
        bypassed_tail < 1e-6,
        "旁通之后尾段必须回到干信号（静音）：{bypassed_tail:.9}"
    );
}

/// B4：**快路可判** —— 无设备的总线不进插入路径。
///
/// 两条腿：
/// 1. 无设备总线（硬声相 → L ≠ R）：三个插入计数为 0，且输出与**直连 master**
///    逐位相同（证明发送仍然只是"搬运"，没有被动过）；
/// 2. **正对照**：同一夹具只多挂一台湿混响 ⇒ 计数 > 0 且输出**必须不同**
///    （下混会改变硬声相的左右分配 —— 这正是裁决 (甲) 的代价，不是偶然）。
#[test]
fn b4_a_bus_without_devices_stays_on_the_fast_path() {
    let note = Note::at(0, 960, 48, 40);
    let direct = direct_project(note, -1.0);
    let fast = send_project(note, -1.0, 0.0, Vec::new());
    let armed = send_project(note, -1.0, 0.0, vec![reverb_device(1.0, 0.8)]);
    assert_uses_buses(&fast);
    let direct = render(&direct, SHORT_QUANTA);
    let fast = render(&fast, SHORT_QUANTA);
    let armed = render(&armed, SHORT_QUANTA);

    println!(
        "[#158/B4] 无设备总线：insert counts={}/{}/{}；fingerprint={:#018x}（直连 {:#018x}）；\
         挂设备：insert_reverb_frames={}；fingerprint={:#018x}",
        fast.stats.insert_strip_frames,
        fast.stats.insert_reverb_frames,
        fast.stats.insert_convolution_frames,
        fast.fingerprint(),
        direct.fingerprint(),
        armed.stats.insert_reverb_frames,
        armed.fingerprint(),
    );

    assert_eq!(fast.stats.insert_strip_frames, 0, "无设备 ⇒ 通道条快路");
    assert_eq!(fast.stats.insert_reverb_frames, 0, "无设备 ⇒ 混响快路");
    assert_eq!(fast.stats.insert_convolution_frames, 0, "无设备 ⇒ 卷积快路");
    assert_eq!(
        fast.fingerprint(),
        direct.fingerprint(),
        "无设备总线的输出必须与直连 master 逐位相同（发送只被搬运）"
    );

    // 正对照：设备真的武装之后，路径必须进、输出必须变。
    assert!(
        armed.stats.insert_reverb_frames > 0,
        "挂了湿混响的总线必须真的进插入路径（计数 > 0）"
    );
    assert_ne!(
        armed.fingerprint(),
        fast.fingerprint(),
        "总线插入必须改变输出（逐位相同 ⇒ 混响被接到了不参与混音的地方）"
    );
}

/// B6：**卷积混响也在总线上生效** —— 第三件器件。
///
/// 隔离方法：`conv_wet: 0` 的臂与"没有设备"逐位相同（器件 `is_active()` 为假 ⇒
/// 整段跳过）；`conv_wet: 1` 的臂在**同一条干路**上叠加湿路径 ⇒ `wet - dry` **恰好是**
/// 总线卷积的湿输出（下混与干路两者完全相同）。IR 长度固定 0.1 s（引擎常量，不是
/// 旋钮）⇒ 尾窗取音符结束后的 **0–100 ms**（`24_000..28_800`）：那里干路的 release
/// 还在响，所以用**差信号**而不是绝对 RMS 来隔离湿尾。
#[test]
fn b6_the_bus_convolution_tail_is_audible() {
    let note = Note::at(0, 960, 48, 40);
    let dry_project = send_project(note, 0.0, 0.0, Vec::new());
    let wet_project = send_project(
        note,
        0.0,
        0.0,
        // IR 增益 −24 dB：卷积的湿路径比干路响约 30 dB（IR 归一化后 4 800 点求和），
        // 不衰减就会把母线限制器压进来 ⇒ 差信号不再唯一归因给卷积。
        vec![effect(&[("conv_wet", 1.0), ("conv_ir_gain_db", -24.0)])],
    );
    assert_uses_buses(&wet_project);
    let dry = render(&dry_project, TAIL_QUANTA);
    let wet = render(&wet_project, TAIL_QUANTA);

    let window = 24_000..28_800;
    let difference: Vec<f32> = wet
        .left
        .iter()
        .zip(&dry.left)
        .map(|(wet_sample, dry_sample)| wet_sample - dry_sample)
        .collect();
    let (diff_rms, diff_peak) = rms_peak(&difference[window.clone()]);
    let (dry_rms, _) = rms_peak(&dry.left[window.clone()]);
    let (wet_rms, _) = rms_peak(&wet.left[window]);
    let expected_frames = (TAIL_QUANTA * 128) as u64;
    println!(
        "[#158/B6] 尾窗 [24000..28800)（音符结束后的 0–100 ms＝IR 长度）：\
         干臂 RMS={:.9}；湿臂 RMS={:.9}；差信号（纯卷积湿输出）RMS={:.9}、峰值={:.9}；\
         insert_convolution_frames={}（渲染帧数 {}）；insert_reverb/strip={}/{}；\
         limiter_gain_reductions={}",
        dry_rms,
        wet_rms,
        diff_rms,
        diff_peak,
        wet.stats.insert_convolution_frames,
        expected_frames,
        wet.stats.insert_reverb_frames,
        wet.stats.insert_strip_frames,
        wet.stats.limiter_gain_reductions,
    );

    assert_eq!(
        wet.stats.insert_convolution_frames, expected_frames,
        "总线卷积必须**恰好每量子处理一次**"
    );
    assert_eq!(wet.stats.insert_reverb_frames, 0, "本夹具没有混响设备");
    assert_eq!(wet.stats.insert_strip_frames, 0, "本夹具没有通道条设备");
    assert_eq!(
        wet.stats.limiter_gain_reductions, 0,
        "两条臂都必须低于母线限制器阈值 ⇒ 差信号归因唯一"
    );
    assert!(
        diff_rms > 1e-4,
        "差信号（纯湿输出）在 IR 尾窗内必须非零：{diff_rms:.9}"
    );
    assert!(diff_peak > 1e-3, "纯湿输出的峰值必须可判：{diff_peak:.9}");
    assert_ne!(dry.left_bits(), wet.left_bits(), "总线卷积必须真的改变输出");
}

/// B5：**尺寸红线** ＋ 裁决 (甲) 的代价读数。
///
/// `#158` 本片**没有**新增每总线状态：总线复用逐轨武装池里**同一台**器件（它的
/// `TrackV3` 本来就在池里占一个槽位）⇒ 当时 `EngineRuntime` / `EngineSnapshot` 与
/// `#154` 之后**逐字节相同**（`180144` / `4576`）。
///
/// ⭐ 任务单 `#173` 的**代价**（本条判据就地改数，三件套）：主总线需要**自己的一格**
/// 插入槽位（它不在 `RoutingPlan::slots()` 里，不能挤掉一条轨的槽位）⇒
/// `INSERT_SLOTS = MAX_TRACK_SLOTS + 1 = 17`，`EngineRuntime` **180144 → 181936**
///
/// ⚠ ⭐ **`#261` 之后 186720 B**（`#173` 的 181936 ＋ 逐边发送量的；⭐ **S1 第一片**再 ＋16 ⇒ 现读 **186736**）——本判据
/// 四张定长表/副本 **4784 B**；仍低于 192 KiB = 196608 的红线）。上面那行是 `#173`
/// 当时的读数，⛔ 不删。
/// （**＋1792 B**；量法见下）。分项（按结构体字段的 `size_of` 逐项算）：
/// `armed_strips` ＋392、`reverb_pool` ＋1 312、`armed_reverbs` ＋24、
/// `armed_convs` ＋24、`armed_conv_ir_hashes` ＋8、新计数 `master_insert_frames` ＋8
/// ＝ 1 768，其余 24 B 是字段对齐的填充。**门槛不变**：181 936 < 196 608（余 14 672）。
/// `EngineSnapshot` 在 `#173` 时 **＋0**（主总线的设备投影在 `inserts` 映射里本来就有）；
/// ⭐ `#299` 起为 **4608 B**（＋32，见下面 `#299` 那一段）。
///
/// 这里同时打印三件器件的 `size_of`（"左右各一套"要各自再备 16 份的那三种类型），
/// 作为裁决里"缓存翻倍"的量化背景。
/// ⭐ 任务单 `#299` 的**代价**：`EngineSnapshot` **4576 → 4608 B**（＋32）——
/// 主总线声相两个 `f32`（＋8）＋ 与 `routing.slots()` 平行的 `Vec<BusOutputStage>`（＋24）。
/// ⭐ 七支合入后为 **4736 B**（＋48）——侧链 v1 给 `RoutingPlan` 新增 `key_routes` 与 `key_sources`
/// 两个 `BTreeMap` 字段（各 24 B）；快照字段表本身未变，`PdcPlan`／`PanLaw` 在合入里无改动，
/// 差值与两表之和精确对应。
/// `EngineRuntime` **不变**（`#299` 当时仍是 186720 B）：新增的两个主总线声相 `f32` 落在既有对齐填充里。
/// 分项：`Vec` 只是三个词（ptr/len/cap），真实表在堆上（每条总线 12 B，≤16 条 ⇒ ≤192 B），
/// 与 `track_scratch` / `routing_buses` 同一条"构造期预分配、回调零分配"纪律。
#[test]
fn b5_sizes_stay_under_the_192_kib_red_line() {
    let runtime = core::mem::size_of::<EngineRuntime>();
    let snapshot = core::mem::size_of::<EngineSnapshot>();
    let voice = core::mem::size_of::<SfzVoice>();
    let pool = core::mem::size_of::<SfzVoicePool>();
    let region = core::mem::size_of::<PreparedRegion>();
    let strip = core::mem::size_of::<ChannelStrip>();
    let reverb = core::mem::size_of::<Reverb>();
    let convolution = core::mem::size_of::<ConvolutionReverb>();
    // 余量用 saturating 算：超线时仍要打印读数，门由下面的 assert 把守。
    println!(
        "[#158/B5] size_of: EngineRuntime={runtime} EngineSnapshot={snapshot} \
         SfzVoice={voice} SfzVoicePool={pool} PreparedRegion={region}；\
         器件（单槽内联部分）ChannelStrip={strip} Reverb={reverb} ConvolutionReverb={convolution}；\
         门槛 204800；余量={}",
        204_800usize.saturating_sub(runtime)
    );
    // T-FIX-2004827: EngineRuntime 现读 52_704 B = 52_656 + 48 B（T-FIX-2004761 场景启动字段 active_scene_id/scene_slots_applied，提交 c84d56d63；实测）。
    // T-FIX-2005367: EngineRuntime 现读 52_752 B = 52_704 + 48 B（b33ada06c 实时弯音片：SynthEngine.live_bend: Option<(EntityId, u8)>；bisect + 字段探针实测，归因见本判据注释）。
    // T-FIX-2005298: EngineRuntime 现读 57_312 B = 52_752 + 4_560 B（归因见 tests/rt_new_boxed.rs 同名钉住点）。
    // T-FIX-2005372: EngineRuntime 现读 57_360 B = 57_312 + 48 B（输入监听片字段本体 40 B，叠加后对齐填充 +8 B，实测 +48 B；红线 204800 不变，余量 147440 B）。
    // T-FIX-2005449: EngineRuntime 现读 57_488 B = 57_360 + 128 B（交接片字段本体 136 B：交接消费端 24 + 退役生产端 24 + 暂存／待退 Option<RecordReceiver> 各 32 + 统计 24；8 B 落进既有对齐填充；字段探针实测；红线 204800 不变，余量 147312 B）。
    // T-FIX-2006223: EngineRuntime 现读 57_504 B = 57_488 + 16 B（右声道键抽头池 key_taps_r: Box<[[f32; 128]; 16]> 瘦指针 8 B ＋ 布局对齐填充 8 B，实测；堆上 8192 B 不计入值尺寸）。红线 204800 不变，余量 147296 B。
    // T-FIX-2006378: 57_536 B；T-FIX-2012515 (+304 B) + Compressor::knee_low_power (+64 B) => 57_904 B（红线 204800 不变，余量 146896 B）。
    assert_eq!(
        runtime, 57_904,
        "**T-FIX-68 两容量计数 ＋16 ⇒ 47904；T-FIX-238 回调观测 ＋16 ⇒ 47920**；**`P2`（轨道槽可配）之后从 200112 降到 45648，`P6` 之后为 45680**：声部池、插入池、混响池、\
         卷积池、声相表、键抽头表全部改成**构造期堆分配**（`Box<[_]>`）⇒ 结构体本身\
         只剩瘦指针，「每槽一格」的表不再随容量把它撑大；分配次数与回调内零分配\
         [MUST-GATE-001] 都不变。历史读数（⛔ 不删）：EngineRuntime 必须是 186736 B ＋ **round-robin 片 16 槽 × 512 B = 8192** ⇒ 194960 B（#261：逐边发送量表 ＋4784 B；\
         #173 的主总线插入 ＋1792 仍在里面；⭐ **S1 第一片** ＋16 B = 两个 `u64` 事件计数\
         `strip_output_gain_events` / `strip_output_gain_value_rejects`；⭐ **通道条 hpf/dyn-eq/width 片** ＋3536 B ⇒ 198496 B（通道条 376 → 584，＋208 ＝ HPF 立体声 biquad ×2 ＋ 动态 EQ 检波/峰值 biquad ×3 ＋ 包络 f32 ＋ 参数 5 标量，布局对齐到 8，× 17 内联槽位；十臂两 bool 落在填充里 ＋0）；⭐ **portamento 片** ＋256 B ⇒ 198752 B（池 ＋8，实测）；⭐ **mono-maker 片（`#344`）** ＋544 B ⇒ 199296 B（通道条 ＋32 × 17 内联槽位：side 低通 biquad 5 系数 ＋ 4 状态 ＝ 36 B，对齐后 ＋32）；⭐ **⭐ **nightfall 片** ＋816 B ⇒ 200112 B（通道条 ＋48 × 17 内联槽位，实测；余量 4688 B）；\
         ⭐ **`P6` 插入式限制器片** ＋32 B ⇒ **45680 B**（母线限制器为了可配阈值/天花板/真峰值，\
         新增 `ceiling: f32` ＋ `true_peak: bool` ＋ `history: [[f32; 3]; 2]`，越过既有对齐填充；\
         ⛔ 窗口已改为常量泛型 `Limiter<const W: usize>`，192 帧的环与峰队列**只**长在\
         `InsertLimiter = Limiter<192>` 上，`EngineRuntime` 里那份仍是 33 帧 ⇒ 没有多背 3.9 KB）； ⭐ **相位对齐片（手动层）＋160 B ⇒ 45 840 B**：`EngineRuntime` 新增 9 个字段：`phase_bank: PhaseBank` 72 B（实测；两条 `Vec` ＋ `armed`／`rebindings`／`processed_blocks` 3 个计数器）、`phase_unarmed_nodes`／`phase_clamped_frames` 各 8 B、`sample_delay_pool: Box<[SampleDelay]>` 与 `armed_sample_delays: Box<[(EntityId, bool)]>` 各 16 B（胖指针）、`armed_sample_delay_slots`／`sample_delay_capacity`／`insert_sample_delay_frames`／`insert_sample_delay_capacity_rejects` 各 8 B；字段本身合计 152 B，余 8 B 为字段重排后的布局填充；延迟线本体在构造期按上限堆分配，⛔ 回调内零分配 [MUST-GATE-001]；余量 204800 − 45840 = 158960 B。⭐ **频段独奏片（Songmap follow-ons (a)）＋48 B ⇒ 45 888 B**：新增 band_solo: BandSoloFilter（Biquad 36 B ＋ sample_rate 4 B ＋ Option<usize> 16 B ＝ 56 B，布局重排后落进 8 B 既有填充，实测 ＋48 B；余量 204800 − 45888 = 158912 B）。 ⭐ **pan stage 4 片 ＋512 B ⇒ 46 400 B**：`EngineRuntime` 新增 `track_scratch_r`（`[f32; 128]` ＝ 512 B，实时回调源侧分声道的右声道暂存）；余量 204800 − 46480 = 158320 B。 ⭐ **逐边 PDC 残余两形状修复片 ＋16 B ⇒ 46 496 B**：`EngineRuntime` 新增 `node_stash: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>`（胖指针 16 B）—— 有入边且非处理型总线节点的自有内容暂存池，与 `routing_buses` 同尺寸；池本体构造期堆分配 ⇒ 回调内零分配 [MUST-GATE-001] 不变；余量 204800 − 46496 = 158304 B。⭐ **逐件＋侧链期 5 片 ＋1392 B ⇒ 52 608 B**：lane 组链一族（记账见 `tests/audio_clip_render.rs` 的 A8：胖指针 192 B ＋组暂存对 1024 B ＋标量 80 B ＋布局填充 96 B）；余量 204800 − 52608 = 152192 B。 ⭐ **T-FIX-523/T-FIX-559 归因 ＋4688 B ⇒ 52 608 B**：BS.1770 真实响度片（`MeterBank.loudness: Option<GatedLoudness>`，bisect 实测 ＋4624 B）＋ 主总线 TrackPan 实时片（`EngineRuntime` 新增 5 个字段，＋64 B）；红线 204800 不变，余量 204800 − 52608 = 152192 B。 ⭐ **192 kHz K 加权标定片（提交 5d33d5ad）＋16 B ⇒ 52 624 B**：`KWeighting.calibration_gain: f64` 经 `GatedLoudness.k` → `MeterBank.loudness` 嵌套进入 `EngineRuntime`，16 B 对齐实测 +16 B（bisect 与字段表核对见 `tests/audio_clip_render.rs` 的 A8 同名归因）；余量 204800 − 52624 = 152176 B。 ⭐ **clip-launch 片（提交 1607632fc，T-FIX-2004298）＋16 B ⇒ 52 640 B**：EngineRuntime 新增 clip_launch_active／clip_launch_started／clip_launch_start_transport 三 bool ＋ clip_launch_end_frame: Option<u64>，bisect 实测 ＋16 B；余量 204800 − 52640 = 152160 B。 ⭐ **表头真峰值片（提交 d4d8538a9，T-FIX-2003941）＋16 B ⇒ 52 656 B**：MeterBank 新增 tp_prev_l／tp_prev_r 两组 [f32; 3]（内容 24 B，8 B 落入既有对齐填充，bisect 实测 ＋16 B）；余量 204800 − 52656 = 152144 B。⭐ **T-FIX-2004761 场景启动片（c84d56d63）后实测 52 704 B**（作者原记 52688 B，少算 16 B；B5 上次钉值 52656 B ⇒ ＋48 B；本单 EQ 不动 EngineRuntime，基线实测与改后同为 52704 B）；余量 204800 − 52704 = 152096 B。 ⭐ **实时弯音片（提交 b33ada06c，任务单 #136）＋48 B ⇒ 52_752 B**：`SynthEngine` 新增 `live_bend: Option<(EntityId, u8)>`；`EntityId` 是 `Ulid`（16 B 对齐）⇒ 元组 32 B ＋判别字节 ⇒ 48 B；`EngineRuntime.synth` 是内联 `SynthEngine`（`rt.rs:3741`）故 ＋48 B。bisect 实测：`75c7e0088` 现读 52_704 B、`b33ada06c` 首红 52_752 B；字段探针实测：`SynthEngine` 256 → 304 B（＋48）、`EngineEvent` 恒 48 B（`PitchBend` 变体落进既有最大变体，`scratch_events: [EngineEvent; 128]` 不动）、`PolySynth` 恒 6312 B（`live_bend_cents: f32` 落进尾填充）、`SfzVoicePool` 恒 17048 B（`pitch_wheel: Option<u8>` 落进填充）；`PreparedRegion` ＋8 B（`bend_up/down_cents` 两 `i32`）只在堆上 `Vec<PreparedRegion>` 里，⛔ 不进运行时。红线 204800 不变，余量 204800 − 52752 = 152048 B。见本判据文档）"
    );
    assert_eq!(
        snapshot, 5_040,
        "EngineSnapshot 必须是 5040 B（4912 + T-FIX-2005408 节拍器音量片 16 B + CLAP 外置插件片 16 B；4912 = 4896 + T-FIX-2005372 输入监听片 16 B；4896 = 4736 ＋逐件＋侧链期 5 的 112：快照 lane_chains／lane_schedules 两表各 24 B ＋ RoutingPlan 的 lane 键路由两表各 24 B 与声明/求值计数 16 B；4736 = #299 的 4608 ＋ 侧链 v1 的 48 ＋ stage 22 的两张 PDC 表 48：RoutingPlan 新增 key_routes 与 key_sources 两个 BTreeMap，各 24 B；⭐ T-FIX-2004761 场景启动片（c84d56d63）新增 scene_slots 表等实测再 ＋48 B ⇒ 4896 B；⭐ T-FIX-2005408 节拍器音量片（cfa176c87）`MetronomePlan` 新增 `volume: f32`，字段探针实测 `MetronomePlan` 4136 → 4144 B（＋8 B），快照 16 B 对齐后 ＋16 B ⇒ 4928 B；⭐ CLAP 外置插件片（d3c2d270f）新增 `external_effects: Vec<Arc<ExternalEffectSlot>>`（24 B，8 B 落进既有填充），字段表核对为 0ec11c53c→活尖端唯一快照字段增量，实测 ＋16 B ⇒ 4944 B；T-FIX-2014353 实时速度图投影再 ＋16 B ⇒ 5040 B（`EngineSnapshot.tempo_points: Option<Arc<[TempoPoint]>>` 胖指针 16 B）；本单只重钉上限，不动 EngineSnapshot 字段；见本判据文档）"
    );
    assert_eq!(voice, 40, "SfzVoice 必须仍是 40 B");
    assert_eq!(
        pool, 17_688,
        "SfzVoicePool 必须是 1712 B ＋ round-robin 的 512 B ＋ `#341` held_notes `Option<u32>` 的 8 B ＋ portamento 池级四字段 8 B ＋ 弯音旁表四数组 320 B ＋ 滤波片 filters 数组（16 × `VoiceFilter` 88 B）1408 B ＋ 包络族片 eg_states 数组（16 槽 × 两只 16 B 的 `EgVoiceState`）512 B ＋ filters 随 `VoiceFilter` 88 → 96 B 增 128 B ＋ LFO 片 lfo_states 数组（16 槽 × 12 B 的 `LfoVoiceState`）192 B ＝ 4800 B → ⭐ 立体声样本通路片修订：filters_r 数组（16 槽 × 96 B）＋1536 B ＝ 8200 B → ⭐ **stage 29 曲线折线片修订：`FadeRamp::knots`（12 段 × 12 B）＋144 B／槽 × 16 槽 ＝ ＋2304 ⇒ 10504 B（链上未逐项列出的后续片 1864 B 在内）** → ⭐ T-FIX-278 增益型滤波片（＋128，本判据钉值当时未跟进）＋ T-FIX-282 循环次数片（loop_wraps / pending_loop_wraps 两张表 ＋128）⇒ 10776 B ＋ ⭐ T-FIX-645 `count` 片（count_plays / pending_count_plays / count_restart / pending_count_restart 四张表 ＋256）⇒ 11032 B ＋ ⭐ 释放族片（`release_occurrence` 512 B ＋ `key_on_frame` 1024 B ＋ `key_velocity` 128 B ＋ `sustained` 128 B ＋ `sample_rate`/`pedal_down` 8 B ＝ 1800 B）＋ 逐槽状态表后续增长 1400 B（filters/eg/lfo/fade/pitch_shape/note_start 各表现读合计）⇒ **17176 B**"
    );
    // T-FIX-2005367: PreparedRegion 现读 6_664 B（b33ada06c 实时弯音片：bend_up_cents/bend_down_cents 两 i32；bisect + 字段探针实测，归因见本判据注释）。
    // T-FIX-2006378: PreparedRegion 现读 6_688 B = 6_664 + 24 B——**基线漂移，非本单改动**：干净 pack66 红对照（/home/wangda/work/yeban-t2006378-red）同读 6_688 B，本单未动 sfz_instrument.rs 及其字段类型；钉值滞后于 sfz 侧合入（region delay / fil_type / effect reverb 片）。红线 204800 不变。
    assert_eq!(
        region, 6_688,
        "PreparedRegion 必须仍是 6160 B ＋ round-robin 的 8 B ＋ #331 off_time f32 的 8 B ＋ 随机轮替 lorand/hirand 两个 f32 的 8 B ＋ 键盘跟踪 amp_keytrack/amp_keycenter 两字段的 8 B ＋ 滤波片滤波六字段的 24 B ＋ 包络族片 ampeg_delay/ampeg_start 两 f32 与 fileg_eg/pitcheg_eg 两 u16 下标的 32 B ＝ 6248 B ＋ 本片 offset_random 的 u32 与 amp_random 的 f32 再 ＋8 ＝ 6256 B ＋ 声像族建模补全片 position/width 两 f32 再 ＋8（本链未逐项列出的释放掩码片 40 B 与 stage 19 片 8 B 在内）＝ 6312 B ＋ ⭐ **`ADR-0077` D5 的四路发送 `effect_sends: [f32; 4]` ＋16 B ＝ 6328 B → ⭐ T-FIX-278 增益型滤波片（＋8，本判据钉值当时未跟进）＋ T-FIX-282 循环次数片（loop_count u32 ＋ loop_crossfade_frames u32 ＋8）⇒ 6344 B ＋ ⭐ T-FIX-645 `count` 片（count: Option<u32> ＋8，含布局对齐）⇒ 6352 B ＋ ⭐ 释放族片区域字段 ＋24 B ＋ 本单前合入片累计 ＋80 B（polyphony ＋8、AMPEG_MOD_CAP 20→21 ＋72）⇒ 6456 B ＋ ⭐ 本单 T-FIX-2004937 EQ eq: [EqBand; 3] ＋168 B ⇒ **6624 B** ＋ ⭐ **实时弯音片（提交 b33ada06c，任务单 #136）＋8 B ⇒ 6632 B**：`PreparedRegion` 新增 `bend_up_cents: i32` 与 `bend_down_cents: i32`（各 4 B，8 B 对齐后 ＋8 B；bisect + 字段探针实测）"
    );
    assert!(runtime < 204_800, "EngineRuntime 必须 < 200 KiB");
}
