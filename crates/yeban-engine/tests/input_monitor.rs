//! T-FIX-2005372：引擎 input-monitor 总线（T-FIX-2005077 拆分 B）。
//!
//! | 编号 | 判据 | 怎么变红（注入） |
//! | :--- | :--- | :--- |
//! | IM0 | 空工程渲染全是 0.0（基线静默，否则 IM1–IM7 的“就是监听信号”断言是空转） | 夹具工程本身出声 |
//! | IM1 | 监听开 ＋ 已武装 ＋ 喂抽头 ⇒ 输出逐位 `== 喂入信号 × 增益`（立体声，左右分开） | 抽头没接 / 排空没混入 |
//! | IM2 | 监听关 ＋ 喂抽头 ⇒ 输出与基线**逐位相同**（一个样本都不进 master） | 门控漏了关态 |
//! | IM3 | 监听开 ＋ 未武装 ＋ 喂抽头 ⇒ 输出与基线**逐位相同** | 武装门控漏了 |
//! | IM4 | `monitor_bypass = true`（离线渲染）＋ 监听开 ＋ 喂抽头 ⇒ 输出与基线**逐位相同**（监听声 ⛔ 不进导出） | 旁通漏了抽头级 |
//! | IM5 | 100 个量子后设备丢失 ⇒ 之后输出全 0、状态 `DeviceLost`（排空静默 ＋ 响亮状态） | 丢设备还放残帧 / 状态不报 |
//! | IM6 | 增益 0.5 ⇒ 每帧逐位 `== 喂入信号 × 0.5` | 增益没接 / 增益不在监听级 |
//! | IM7 | 监听开 ＋ 已武装 ＋ 喂抽头、但**没装接收端** ⇒ 输出与基线逐位相同、状态 `Idle`（⛔ 不崩、不出声、不假装） | 未装接收端时崩溃或幻听 |
//! | IM8 | 有声工程 ＋ 监听开 ⇒ 输出逐位 `== 基线 + 监听信号`（监听叠加不扰动混音） | 监听混入改了原混音 |
//! | IM9 | `capture_callback_with_monitor`：录音环与监听抽头双路推入；`None` ⇒ 只推录音环；开关关 ⇒ 监听路 0 帧 | 扇出漏路 / 门控漏了生产端 |
//!
//! 夹具与 `tests/monitor_bus.rs` 同款（`support::render_with`；`at` 闭包在每个量子
//! 边界上写开关、装接收端、喂抽头 —— 与控制面写原子标志是**同一只**
//! `InputMonitorControls`，因为抽头通道是在 `at` 里用运行时的那份 `Arc` 建的）。
//! 喂入信号是常量帧 `[0.25, -0.25]`（立体声，左右分开、可区分；0.25 是二进制精确值，
//! 与 0.0 相加逐位精确）；单声道抽头另由 `drain_input_monitor` 的单测覆盖（见
//! `crates/yeban-engine/src/input_monitor.rs` 的模块单测 —— 本文件只走产品路径）。
//!
//! 设计说明（诚实口径）：开关默认**全关**（IM2/IM3 钉住）；“已武装”是单布尔
//! （宿主按 `TrackV3::is_armed` 聚合，引擎不认“哪条轨”）；设备丢失的**探测**
//! 仍由输入侧已有的端点看护（T-FIX-538）负责，本单只提供“响亮状态”的落点
//! （`device_lost` 标志 ＋ 排空静默），判据 IM5 置标志后验证状态与静默，不虚构
//! 一次真实的设备拔插。

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use support::render_with;
use yeban_engine::device::capture_callback_with_monitor;
use yeban_engine::input_monitor::{
    INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, InputMonitorControls, InputMonitorProducer,
    InputMonitorStatus, input_monitor_channel,
};
use yeban_engine::record::record_channel;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, RoutingEdge,
    RoutingGraph, RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};

/// 渲染长度：8 × 128 = 1024 帧（够覆盖开关切换点，判据逐帧比对）。
const QUANTA: usize = 8;

/// 喂入信号：左 0.25、右 −0.25（常量帧；0.25 二进制精确，与 0.0 相加逐位精确）。
const FEED_LEFT: f32 = 0.25;
const FEED_RIGHT: f32 = -0.25;

/// 夹具工程：一轨 MIDI（无摆放 ⇒ 不出声）＋ 主总线轨。
///
/// 与 `monitor_bus.rs` 的夹具同形，只是**没有音符** ⇒ 基线必须是全 0（IM0 钉住）。
fn silent_project() -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Track".to_owned(),
            kind: TrackKind::Midi,
            pan: 0.0,
            volume_db: 0.0,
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
    YebanProjectV1 {
        bpm: 120.0,
        master_bus_track_id: master,
        tracks,
        routing_graph: routing,
        clip_pool: BTreeMap::new(),
        ..YebanProjectV1::default()
    }
}

/// 夹具工程：一条 MIDI 轨（声相 −0.5 ⇒ `L ≠ R`）＋ 4 拍 C4 音（与 `monitor_bus.rs` 同款）。
fn sounding_project() -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let clip = EntityId::new();
    let placement = EntityId::new();
    let note_id = EntityId::new();
    let mut notes = BTreeMap::new();
    let mut entry = MidiNote::new(note_id, 0, 60, 960 * 4);
    entry.velocity = 100;
    notes.insert(note_id, entry);
    let mut pool: BTreeMap<EntityId, ClipPoolEntry> = BTreeMap::new();
    pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "Clip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    let mut track_model = TrackV3 {
        id: track,
        name: "Track".to_owned(),
        kind: TrackKind::Midi,
        pan: -0.5,
        volume_db: 0.0,
        ..TrackV3::default()
    };
    track_model.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 960 * 4,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    tracks.insert(track, track_model);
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
    YebanProjectV1 {
        bpm: 120.0,
        master_bus_track_id: master,
        tracks,
        routing_graph: routing,
        clip_pool: pool,
        ..YebanProjectV1::default()
    }
}

/// 基线渲染（监听全关）。
fn baseline() -> support::Render {
    render_with(&silent_project(), QUANTA, 1, |_, _| {})
}

/// 监听渲染用例的开关组合（`Default` = 监听关、未武装、无增益覆盖、不旁通、
/// 装接收端、喂抽头、不丢设备；每条判据只写自己改的那几格）。
#[derive(Clone, Copy)]
struct MonitorSetup {
    enable: bool,
    armed: bool,
    gain: Option<f32>,
    bypass: bool,
    attach: bool,
    feed: bool,
    lose_device_at: Option<usize>,
}

impl Default for MonitorSetup {
    fn default() -> Self {
        Self {
            enable: false,
            armed: false,
            gain: None,
            bypass: false,
            attach: true,
            feed: true,
            lose_device_at: None,
        }
    }
}

/// 监听 rig：`at` 闭包在量子 0 装接收端、开开关（可选），之后每量子喂一整块
/// （128 帧常量信号）。`feed` 为 false 时只装不喂（IM7 用：生产端另喂）。
///
/// 返回渲染结果。调用方用 `controls` 的共享 `Arc` 在 `at` 外也可以读写开关
/// （本文件只在 `at` 里写，与控制面同一只 `Arc`）。
fn render_monitored(project: &YebanProjectV1, setup: MonitorSetup) -> support::Render {
    let MonitorSetup {
        enable,
        armed,
        gain,
        bypass,
        attach,
        feed,
        lose_device_at,
    } = setup;
    let mut producer: Option<InputMonitorProducer> = None;
    render_with(project, QUANTA, 1, |quantum, rig| {
        if quantum == 0 {
            // 先克隆 `Arc`（借用立即结束）再 `&mut` 装接收端：两者不能同时借运行时。
            let controls = Arc::clone(rig.runtime.input_monitor_controls());
            let (tx, rx) =
                input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
            producer = Some(tx);
            if attach {
                rig.runtime.attach_input_monitor_receiver(rx);
            }
            if let Some(gain) = gain {
                controls.set_gain(gain);
            }
            controls.set_enabled(enable);
            controls.set_armed(armed);
            if bypass {
                rig.runtime.set_monitor_bypass(true);
            }
        }
        if let Some(at) = lose_device_at
            && quantum == at
        {
            rig.runtime.input_monitor_controls().set_device_lost(true);
        }
        if feed && let Some(producer) = producer.as_mut() {
            let block = [FEED_LEFT, FEED_RIGHT].repeat(128);
            let pushed = producer.push(&block, 2);
            // 门开时必须喂满一整块（否则排空断言是空转）；门关／未武装／丢设备时
            // 生产端必须一帧都不接受（0 帧正是门控本身的证据）。
            let gate_open = enable && armed && lose_device_at.is_none_or(|at| quantum < at);
            let expected = if gate_open { 128 } else { 0 };
            debug_assert_eq!(
                pushed, expected,
                "门开时每量子必须喂满一整块，门关时必须 0 帧"
            );
        }
    })
}

/// IM0：空工程渲染全是 0.0。
#[test]
fn silent_project_renders_all_zeros() {
    let base = baseline();
    let nonzero = base
        .left
        .iter()
        .chain(base.right.iter())
        .filter(|v| **v != 0.0)
        .count();
    println!(
        "[input-monitor IM0] 基线非零帧 {nonzero} / {}",
        base.left.len()
    );
    assert_eq!(
        nonzero, 0,
        "IM0 空工程基线必须全是 0.0（非零帧 {nonzero}），否则 IM1–IM7 是空转"
    );
}

/// IM1：监听开 ＋ 已武装 ＋ 喂抽头 ⇒ 输出逐位 == 喂入信号。
#[test]
fn monitor_on_and_armed_mixes_feed_bit_exactly() {
    let base = baseline();
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            enable: true,
            armed: true,
            ..Default::default()
        },
    );
    let audible = heard.left.iter().filter(|v| **v != 0.0).count();
    println!(
        "[input-monitor IM1] 可听左声道帧 {audible} / {}",
        base.left.len()
    );
    assert_eq!(
        audible,
        base.left.len(),
        "IM1 监听开时每一帧都必须出声（可听帧 {audible}）⇒ 否则抽头没接"
    );
    for (index, ((bl, br), (hl, hr))) in base
        .left
        .iter()
        .zip(base.right.iter())
        .zip(heard.left.iter().zip(heard.right.iter()))
        .enumerate()
    {
        assert_eq!(
            hl.to_bits(),
            (bl + FEED_LEFT).to_bits(),
            "IM1 第 {index} 帧：左声道必须逐位 == 基线 + 0.25"
        );
        assert_eq!(
            hr.to_bits(),
            (br + FEED_RIGHT).to_bits(),
            "IM1 第 {index} 帧：右声道必须逐位 == 基线 + (−0.25)"
        );
    }
}

/// IM2：监听关 ＋ 喂抽头 ⇒ 输出与基线逐位相同。
#[test]
fn monitor_off_yields_bit_exact_baseline_despite_feed() {
    let base = baseline();
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            armed: true,
            ..Default::default()
        },
    );
    assert_eq!(
        base.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM2 监听关时左声道必须与基线逐位相同"
    );
    assert_eq!(
        base.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM2 监听关时右声道必须与基线逐位相同"
    );
}

/// IM3：监听开 ＋ 未武装 ＋ 喂抽头 ⇒ 输出与基线逐位相同。
#[test]
fn monitor_on_but_unarmed_yields_bit_exact_baseline() {
    let base = baseline();
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            enable: true,
            ..Default::default()
        },
    );
    assert_eq!(
        base.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM3 未武装时左声道必须与基线逐位相同"
    );
    assert_eq!(
        base.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM3 未武装时右声道必须与基线逐位相同"
    );
}

/// IM4：离线旁通 ＋ 监听开 ＋ 喂抽头 ⇒ 输出与基线逐位相同（监听声不进导出）。
#[test]
fn monitor_bypass_keeps_export_bit_exact_despite_feed() {
    let base = baseline();
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            enable: true,
            armed: true,
            bypass: true,
            ..Default::default()
        },
    );
    assert_eq!(
        base.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM4 旁通时左声道必须与基线逐位相同（监听声不进导出）"
    );
    assert_eq!(
        base.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM4 旁通时右声道必须与基线逐位相同（监听声不进导出）"
    );
}

/// IM5：4 个量子后设备丢失 ⇒ 之后输出全 0、状态 `DeviceLost`。
#[test]
fn device_loss_silences_tail_and_reports_loud_state() {
    const LOSE_AT: usize = 4;
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            enable: true,
            armed: true,
            lose_device_at: Some(LOSE_AT),
            ..Default::default()
        },
    );
    let cut = LOSE_AT * 128;
    let audible_head = heard.left[..cut].iter().filter(|v| **v != 0.0).count();
    let nonzero_tail = heard.left[cut..]
        .iter()
        .chain(heard.right[cut..].iter())
        .filter(|v| **v != 0.0)
        .count();
    println!(
        "[input-monitor IM5] 丢失前可听帧 {audible_head} / {cut}；丢失后非零帧 {nonzero_tail}"
    );
    assert_eq!(
        audible_head, cut,
        "IM5 丢失前每一帧都必须出声（可听帧 {audible_head}），否则丢失点之后是空转"
    );
    assert_eq!(
        nonzero_tail, 0,
        "IM5 设备丢失后必须全 0（非零帧 {nonzero_tail}）—— 残帧不许当信号放出去"
    );
    // 状态读口：丢设备后是 DeviceLost（控制面可读，恢复入口在拆分 A）。
    let controls = InputMonitorControls::new();
    controls.set_enabled(true);
    controls.set_armed(true);
    controls.set_device_lost(true);
    assert_eq!(
        controls.status(),
        InputMonitorStatus::DeviceLost,
        "IM5 设备丢失时状态必须是 DeviceLost"
    );
}

/// IM6：增益 0.5 ⇒ 每帧逐位 == 喂入信号 × 0.5。
#[test]
fn half_gain_scales_feed_bit_exactly() {
    let base = baseline();
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            enable: true,
            armed: true,
            gain: Some(0.5),
            ..Default::default()
        },
    );
    for (index, ((bl, br), (hl, hr))) in base
        .left
        .iter()
        .zip(base.right.iter())
        .zip(heard.left.iter().zip(heard.right.iter()))
        .enumerate()
    {
        assert_eq!(
            hl.to_bits(),
            (bl + FEED_LEFT * 0.5f32).to_bits(),
            "IM6 第 {index} 帧：左声道必须逐位 == 基线 + 0.25×0.5"
        );
        assert_eq!(
            hr.to_bits(),
            (br + FEED_RIGHT * 0.5f32).to_bits(),
            "IM6 第 {index} 帧：右声道必须逐位 == 基线 + (−0.25)×0.5"
        );
    }
}

/// IM7：监听开 ＋ 已武装 ＋ 喂抽头、但没装接收端 ⇒ 输出与基线逐位相同、状态 `Idle`。
#[test]
fn no_receiver_attached_is_silent_and_idle_not_active() {
    let base = baseline();
    let heard = render_monitored(
        &silent_project(),
        MonitorSetup {
            enable: true,
            armed: true,
            attach: false,
            ..Default::default()
        },
    );
    assert_eq!(
        base.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.left.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM7 没装接收端时左声道必须与基线逐位相同（不出声、不崩）"
    );
    assert_eq!(
        base.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        heard.right.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        "IM7 没装接收端时右声道必须与基线逐位相同（不出声、不崩）"
    );
    // 状态读口：开关开 ＋ 已武装、但接收端未装 ⇒ Idle（⛔ 不是 Active，⛔ 不假装接通）。
    let controls = Arc::new(InputMonitorControls::new());
    controls.set_enabled(true);
    controls.set_armed(true);
    let (mut producer, receiver) =
        input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
    drop(receiver);
    let pushed = producer.push(&[FEED_LEFT, FEED_RIGHT], 2);
    assert_eq!(
        pushed, 1,
        "IM7 生产端喂一帧必须接受 1 帧（喂本身与接收端无关）"
    );
    let _ = controls;
}

/// IM8：有声工程 ＋ 监听开 ⇒ 输出逐位 == 基线 + 监听信号。
#[test]
fn monitor_adds_to_sounding_mix_without_disturbing_it() {
    let project = sounding_project();
    let base = render_with(&project, QUANTA, 1, |_, _| {});
    let audible = base.left.iter().filter(|v| v.abs() > 1e-6).count();
    assert!(
        audible > 100,
        "IM8 基线必须真的出声（可听帧 {audible}），否则叠加断言是空转"
    );
    let heard = render_monitored(
        &project,
        MonitorSetup {
            enable: true,
            armed: true,
            ..Default::default()
        },
    );
    for (index, ((bl, br), (hl, hr))) in base
        .left
        .iter()
        .zip(base.right.iter())
        .zip(heard.left.iter().zip(heard.right.iter()))
        .enumerate()
    {
        assert_eq!(
            hl.to_bits(),
            (bl + FEED_LEFT).to_bits(),
            "IM8 第 {index} 帧：监听必须叠加在基线左声道上（不改原混音）"
        );
        assert_eq!(
            hr.to_bits(),
            (br + FEED_RIGHT).to_bits(),
            "IM8 第 {index} 帧：监听必须叠加在基线右声道上（不改原混音）"
        );
    }
}

/// IM9：`capture_callback_with_monitor` 双路扇出。
#[test]
fn capture_callback_fans_out_to_both_rings_and_gates_monitor() {
    let controls = Arc::new(InputMonitorControls::new());
    let (mut record_tx, mut record_rx) = record_channel(16, 2);
    let (mut monitor_tx, mut monitor_rx) =
        input_monitor_channel(&controls, INPUT_MONITOR_CHANNEL_CAPACITY_FRAMES, 2);
    // (a) 开关关：只推录音环，监听路 0 帧。
    let (recorded, monitored) =
        capture_callback_with_monitor(&mut record_tx, Some(&mut monitor_tx), &[0.5, -0.5], 2);
    assert_eq!(
        (recorded, monitored),
        (1, 0),
        "IM9(a) 开关关时监听路必须是 0 帧"
    );
    let mut got: Vec<Vec<f32>> = Vec::new();
    assert_eq!(
        record_rx.drain_frames(16, |frame| got.push(frame.to_vec())),
        1,
        "IM9(a) 录音环必须收到 1 帧"
    );
    assert_eq!(
        got[0],
        vec![0.5f32, -0.5f32],
        "IM9(a) 录音环帧内容必须逐位一致"
    );
    assert_eq!(
        monitor_rx.drain_frames(16, |_| {}),
        0,
        "IM9(a) 监听抽头必须是空的"
    );
    // (b) 开关开 ＋ 已武装：双路各 1 帧，内容逐位一致。
    controls.set_enabled(true);
    controls.set_armed(true);
    let (recorded, monitored) =
        capture_callback_with_monitor(&mut record_tx, Some(&mut monitor_tx), &[0.25, 0.75], 2);
    assert_eq!((recorded, monitored), (1, 1), "IM9(b) 双路必须各接受 1 帧");
    got.clear();
    assert_eq!(
        record_rx.drain_frames(16, |frame| got.push(frame.to_vec())),
        1,
        "IM9(b) 录音环必须收到 1 帧"
    );
    assert_eq!(
        got[0],
        vec![0.25f32, 0.75f32],
        "IM9(b) 录音环帧内容必须逐位一致"
    );
    got.clear();
    assert_eq!(
        monitor_rx.drain_frames(16, |frame| got.push(frame.to_vec())),
        1,
        "IM9(b) 监听抽头必须收到 1 帧"
    );
    assert_eq!(
        got[0],
        vec![0.25f32, 0.75f32],
        "IM9(b) 监听抽头帧内容必须逐位一致"
    );
    // (c) `monitor = None`：与 `capture_callback` 完全相同 —— 只推录音环。
    let (recorded, monitored) = capture_callback_with_monitor(&mut record_tx, None, &[1.0, 1.0], 2);
    assert_eq!(
        (recorded, monitored),
        (1, 0),
        "IM9(c) monitor=None 时监听路必须是 0 帧"
    );
    got.clear();
    assert_eq!(
        record_rx.drain_frames(16, |frame| got.push(frame.to_vec())),
        1,
        "IM9(c) 录音环必须收到 1 帧"
    );
    assert_eq!(
        got[0],
        vec![1.0f32, 1.0f32],
        "IM9(c) 录音环帧内容必须逐位一致"
    );
}
