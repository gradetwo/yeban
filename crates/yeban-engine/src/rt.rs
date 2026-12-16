//! 渲染量子驱动：**不依赖 cpal** 的回调内逻辑。[ARCH-TOP-002, ARCH-RT-001, ARCH-UI-002]

use std::sync::Arc;

use yeban_dsp::band_solo::BandSoloFilter;
use yeban_dsp::oversample::OS_TAPS;
use yeban_dsp::smoothing::ParamSmoother;
use yeban_model::EntityId;
use yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::cc_state::{ControlChangeState, TrackControlChangeBank};
use crate::fpu::{self, FtzDazOutcome};
use crate::graph::{CompensationBank, EdgeBank, PhaseBank};
use crate::input_monitor::{
    InputMonitorControls, InputMonitorHandoverCarry, InputMonitorHandoverConsumer,
    InputMonitorHandoverStats, InputMonitorRetireProducer, InputMonitorStatus,
    discard_input_monitor, drain_input_monitor_smoothed,
};
use crate::insert::{
    AmpCab, BitCrusher, CANONICAL_INSERT_STAGES, ChannelStrip, Clipper, CombFilter, CombParams,
    ConvolutionReverb, CrushParams, DeEsser, Delay, DelayParams, InsertLimiter, InsertStage,
    Modulation, MultibandComp, NoiseGate, NoiseParams, NoiseSource, Reverb, SampleDelay,
    TapeSaturation, TransientParams, TransientShaper, VocalRider, VocalShifter,
};
use crate::meter::{MeterBank, MeterFrame, MeterPublisher, SCRATCH_METERS};
use crate::metronome::{MetronomeVoice, render_quantum as render_metronome_quantum};
use crate::mixer::{BusLimiter, MonitorControls, MonitorSmoothers, PanLaw};
use crate::param::{
    MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT, ParamTable, SEND_GAIN_SLOT, SEND_SLOTS,
    STRIP_OUTPUT_GAIN_SLOT, TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT, decode_amp_cab_field,
    decode_clipper_field, decode_conv_field, decode_deesser_field, decode_delay_field,
    decode_gate_field, decode_midi_cc, decode_mod_field, decode_multiband_comp_field,
    decode_reverb_field, decode_sample_delay_field, decode_strip_field, decode_tape_field,
    decode_vocal_rider_field, decode_vocal_shifter_field,
};
use crate::record::RecordReceiver;
use crate::ring::{EngineEvent, EventReceiver, SCRATCH_EVENTS, TransportCommand};
use crate::routing::RouteTarget;
use crate::rt_probe::{self, RtDiagEvent};
use crate::snapshot::{EngineSnapshot, RetireProducer, SnapshotReader, SnapshotSlot};
use crate::stats_mirror::EngineStatsMirror;
use crate::synth::{MAX_TRACK_SLOTS, SynthEngine};
use crate::transport::{Transport, TransportEffect, TransportMirror, next_beat_tick};

const _: () = crate::block::assert_supported_frames::<DEFAULT_BLOCK_FRAMES>();
const _: () = assert!(SCRATCH_EVENTS >= DEFAULT_BLOCK_FRAMES);

/// 实时 PDC 延迟线池的**槽位数**（⛔ 不再派生自声部池的轨道数）。
pub const PDC_SLOTS: usize = 64;

/// 插入链器件池的**槽位数**：[`PDC_SLOTS`] 条轨 ＋ **1 条主总线**
pub const INSERT_SLOTS: usize = PDC_SLOTS + 1;

/// 单条轨或泳道的已武装插入阶段顺序槽位：前 `len` 项有效。
type StageOrderSlot = ([InsertStage; 20], u8);

/// ⭐ **lane 组链槽位**（逐件处理，期 5）：带非空组链的组按 (轨序, 组序)
pub const LANE_INSERT_SLOTS: usize = 64;

/// ⭐ **lane 键抽头池槽位**（期 5）：一个槽位 = 一个 `(轨, 源组)` 的立体声
pub const LANE_KEY_TAP_SLOTS: usize = 128;

/// 每条 PDC 延迟线的**最大补偿延迟**（采样点）。
pub const MAX_PDC_DELAY_FRAMES: usize = 8192;

/// 手动相位对齐第一层：逐轨延时线池的**单线容量上限**（采样点）。
pub const MAX_PHASE_DELAY_FRAMES: usize = 2 * PHASE_ALIGN_MAX_ABS_SAMPLES as usize;

mod audition;
mod bus_mix;
mod init;
mod inserts;
mod inspect;
mod pdc;
mod render;
mod stats;

pub use audition::{
    AuditionBranch, AuditionRefusal, AutomationTargets, ClipLaunchRefusal, PendingHandoff,
    PendingSceneLaunch, audition_topology_mismatch,
};
pub use stats::{
    CALLBACK_TIME_BUCKET_WIDTH_NS, CALLBACK_TIME_BUCKETS, CallbackTimeHistogram, EngineStats,
};

use audition::{arm_or_apply_handoff, arm_scene_launch, blend_equal_power};
use bus_mix::{pan_bus, pan_bus_smoothed, saturate_bus_to_finite, scale_bus};
use pdc::LanePdcBank;
use render::{cursor_schedules, lane_choke_split, render_branch};

/// 本快照的插入器件**武装顺序**：全部轨道按键序，**主总线收尾**（任务单 `#173`）。
fn master_last(
    current: &EngineSnapshot,
) -> impl Iterator<Item = (&EntityId, &crate::insert::InsertParams)> {
    let master = current.master();
    current
        .inserts()
        .iter()
        .filter(move |(id, _)| **id != master)
        .chain(current.inserts().get_key_value(&master))
}

/// 在 `master_last` 顺序的槽表里以 O(log N) 零分配定位 `track` 的连续槽区间。
/// 表尾可能有一段 `master` 槽（其 ID 未必大于前面），其余前缀按 `EntityId` 升序排列。
#[inline]
fn track_multiband_gr_db(
    armed: &[(EntityId, bool)],
    pool: &[MultibandComp],
    track: EntityId,
) -> [f32; 3] {
    for (idx, &(id, is_armed)) in armed.iter().enumerate() {
        if is_armed && id == track {
            return pool[idx].band_gain_reduction_db();
        }
    }
    [0.0; 3]
}

fn track_slot_range<T>(slice: &[(EntityId, T)], track: EntityId) -> core::ops::Range<usize> {
    let len = slice.len();
    if len == 0 {
        return 0..0;
    }
    let tail_id = slice[len - 1].0;
    let mut split = len - 1;
    while split > 0 && slice[split - 1].0 == tail_id {
        split -= 1;
    }
    if track == tail_id {
        return split..len;
    }
    let prefix = &slice[..split];
    let lo = prefix.partition_point(|(id, _)| *id < track);
    let mut hi = lo;
    while hi < split && prefix[hi].0 == track {
        hi += 1;
    }
    lo..hi
}

/// `node` 在本快照里**有没有已武装的插入器件**（通道条／混响／卷积混响任一）。
fn has_armed_insert_devices(share: &BranchShare<'_>, node: &EntityId) -> bool {
    let track = *node;
    let strips = &share.armed_strips[..*share.armed_insert_slots];
    let reverbs = &share.armed_reverbs[..*share.armed_reverb_slots];
    let convs = &share.armed_convs[..*share.armed_conv_slots];
    let tapes = &share.armed_tapes[..*share.armed_tape_slots];
    let clippers = &share.armed_clippers[..*share.armed_clipper_slots];
    let amp_cabs = &share.armed_amp_cabs[..*share.armed_amp_cab_slots];
    let multibands = &share.armed_multibands[..*share.armed_multiband_slots];
    let deessers = &share.armed_deessers[..*share.armed_deesser_slots];
    let vocal_riders = &share.armed_vocal_riders[..*share.armed_vocal_rider_slots];
    let vocal_shifters = &share.armed_vocal_shifters[..*share.armed_vocal_shifter_slots];
    let delays = &share.armed_delays[..*share.armed_delay_slots];
    let limiters = &share.armed_limiters[..*share.armed_limiter_slots];
    let transients = &share.armed_transients[..*share.armed_transient_slots];
    let crushers = &share.armed_crushers[..*share.armed_crusher_slots];
    let combs = &share.armed_combs[..*share.armed_comb_slots];
    let noises = &share.armed_noises[..*share.armed_noise_slots];
    strips[track_slot_range(strips, track)]
        .iter()
        .any(|(_, strip)| strip.is_some())
        || reverbs[track_slot_range(reverbs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || convs[track_slot_range(convs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || tapes[track_slot_range(tapes, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || clippers[track_slot_range(clippers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || amp_cabs[track_slot_range(amp_cabs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || multibands[track_slot_range(multibands, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || deessers[track_slot_range(deessers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_riders[track_slot_range(vocal_riders, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_shifters[track_slot_range(vocal_shifters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || delays[track_slot_range(delays, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || limiters[track_slot_range(limiters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || transients[track_slot_range(transients, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || crushers[track_slot_range(crushers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || combs[track_slot_range(combs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || noises[track_slot_range(noises, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || share
            .external_effects
            .iter()
            .any(|slot| slot.track() == track && !slot.is_bypassed())
}

/// 判断 `node` 的已武装插入器件是否**仅包含**无侧链键的 `ChannelStrip`（可安全纳入多核波次并行）。
fn is_strip_only_insert(share: &BranchShare<'_>, node: &EntityId) -> bool {
    let track = *node;
    let strips = &share.armed_strips[..*share.armed_insert_slots];
    let has_strip = strips[track_slot_range(strips, track)]
        .iter()
        .any(|(_, strip)| strip.is_some());
    if !has_strip {
        return false;
    }
    let sample_delays = &share.armed_sample_delays[..*share.armed_sample_delay_slots];
    let modulations = &share.armed_modulations[..*share.armed_modulation_slots];
    let reverbs = &share.armed_reverbs[..*share.armed_reverb_slots];
    let convs = &share.armed_convs[..*share.armed_conv_slots];
    let tapes = &share.armed_tapes[..*share.armed_tape_slots];
    let clippers = &share.armed_clippers[..*share.armed_clipper_slots];
    let amp_cabs = &share.armed_amp_cabs[..*share.armed_amp_cab_slots];
    let multibands = &share.armed_multibands[..*share.armed_multiband_slots];
    let deessers = &share.armed_deessers[..*share.armed_deesser_slots];
    let vocal_riders = &share.armed_vocal_riders[..*share.armed_vocal_rider_slots];
    let vocal_shifters = &share.armed_vocal_shifters[..*share.armed_vocal_shifter_slots];
    let delays = &share.armed_delays[..*share.armed_delay_slots];
    let limiters = &share.armed_limiters[..*share.armed_limiter_slots];
    let transients = &share.armed_transients[..*share.armed_transient_slots];
    let crushers = &share.armed_crushers[..*share.armed_crusher_slots];
    let combs = &share.armed_combs[..*share.armed_comb_slots];
    let noises = &share.armed_noises[..*share.armed_noise_slots];
    !(sample_delays[track_slot_range(sample_delays, track)]
        .iter()
        .any(|(_, armed)| *armed)
        || modulations[track_slot_range(modulations, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || reverbs[track_slot_range(reverbs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || convs[track_slot_range(convs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || tapes[track_slot_range(tapes, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || clippers[track_slot_range(clippers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || amp_cabs[track_slot_range(amp_cabs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || multibands[track_slot_range(multibands, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || deessers[track_slot_range(deessers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_riders[track_slot_range(vocal_riders, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || vocal_shifters[track_slot_range(vocal_shifters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || delays[track_slot_range(delays, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || limiters[track_slot_range(limiters, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || transients[track_slot_range(transients, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || crushers[track_slot_range(crushers, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || combs[track_slot_range(combs, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || noises[track_slot_range(noises, track)]
            .iter()
            .any(|(_, armed)| *armed)
        || share
            .external_effects
            .iter()
            .any(|slot| slot.track() == track && !slot.is_bypassed()))
}

/// **一条出边**有没有收到过被接受的发送量目标（任务单 `#261`）。
fn send_armed(share: &BranchShare<'_>, route: &RouteTarget) -> bool {
    route
        .edge()
        .and_then(|edge| {
            share.armed_sends[..*share.armed_send_slots]
                .iter()
                .position(|(id, _)| *id == edge)
        })
        .is_some_and(|index| share.armed_send_armed[index])
}

/// **一条分支的共享混音状态**（[ARCH-RT-005] 片 2a 的借用视图）。
fn edges_share_one_shift(
    edge_pdc: &crate::graph::EdgeBank,
    node: &EntityId,
    routes: &[RouteTarget],
) -> bool {
    let mut seen: Option<usize> = None;
    for route in routes {
        let shift = edge_pdc.delay_of(node, &route.destination()).unwrap_or(0);
        match seen {
            None => seen = Some(shift),
            Some(first) if first != shift => return false,
            Some(_) => {}
        }
    }
    true
}

struct BranchShare<'a> {
    pdc: &'a mut CompensationBank,
    /// ⭐ **stage 26**：**逐边**补偿延迟池（键是 `(源, 目的)`）。
    edge_pdc: &'a mut EdgeBank,
    lane_pdc: &'a mut LanePdcBank,
    /// 手动相位对齐第一层：逐轨延时＋极性反转池（与 `pdc` 同款借用视图）。
    phase_bank: &'a mut PhaseBank,
    params: &'a mut ParamTable,
    /// ⭐ **只读**的 MIDI CC 会话运行态（任务单 `#107`）。
    control_change: &'a TrackControlChangeBank,
    /// ⭐ T-FIX-2005304：CLAP 外置效果器槽（只读；实时插入链末尾调用）。
    external_effects: &'a [std::sync::Arc<crate::external::ExternalEffectSlot>],
    bank: &'a mut MeterBank<SCRATCH_METERS>,
    armed_strips: &'a mut [(EntityId, Option<ChannelStrip>)],
    armed_insert_slots: &'a mut usize,
    reverb_pool: &'a mut [Reverb],
    armed_reverbs: &'a mut [(EntityId, bool)],
    armed_reverb_slots: &'a mut usize,
    reverb_scratch: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// 采样延迟池（手动相位对齐第一层；与 `reverb_pool` 同款借用视图）。
    sample_delay_pool: &'a mut [SampleDelay],
    armed_sample_delays: &'a mut [(EntityId, bool)],
    armed_sample_delay_slots: &'a mut usize,
    /// 采样延迟级累计处理帧数（与 `insert_reverb_frames` 同款计数器借用）。
    insert_sample_delay_frames: &'a mut u64,
    conv_pool: &'a mut Box<[ConvolutionReverb]>,
    armed_convs: &'a mut [(EntityId, bool)],
    armed_conv_slots: &'a mut usize,
    conv_scratch: &'a mut [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// 磁带饱和池（与 `reverb_pool` 同款借用视图；器件的延迟线是固定内联数组）。
    tape_pool: &'a mut [TapeSaturation],
    armed_tapes: &'a mut [(EntityId, bool)],
    armed_tape_slots: &'a mut usize,
    clipper_pool: &'a mut [Clipper],
    armed_clippers: &'a mut [(EntityId, bool)],
    armed_clipper_slots: &'a mut usize,
    amp_cab_pool: &'a mut [AmpCab],
    armed_amp_cabs: &'a mut [(EntityId, bool)],
    armed_amp_cab_slots: &'a mut usize,
    multiband_pool: &'a mut [MultibandComp],
    armed_multibands: &'a mut [(EntityId, bool)],
    armed_multiband_slots: &'a mut usize,
    deesser_pool: &'a mut [DeEsser],
    armed_deessers: &'a mut [(EntityId, bool)],
    armed_deesser_slots: &'a mut usize,
    vocal_rider_pool: &'a mut [VocalRider],
    armed_vocal_riders: &'a mut [(EntityId, bool)],
    armed_vocal_rider_slots: &'a mut usize,
    vocal_shifter_pool: &'a mut [VocalShifter],
    armed_vocal_shifters: &'a mut [(EntityId, bool)],
    armed_vocal_shifter_slots: &'a mut usize,
    gate_pool: &'a mut [NoiseGate],
    armed_gates: &'a mut [(EntityId, bool)],
    armed_gate_slots: &'a mut usize,
    limiter_pool: &'a mut [InsertLimiter],
    armed_limiters: &'a mut [(EntityId, bool)],
    armed_limiter_slots: &'a mut usize,
    transient_pool: &'a mut [TransientShaper],
    armed_transients: &'a mut [(EntityId, bool)],
    armed_transient_slots: &'a mut usize,
    armed_transient_params: &'a mut [TransientParams],
    crusher_pool: &'a mut [BitCrusher],
    armed_crushers: &'a mut [(EntityId, bool)],
    armed_crusher_slots: &'a mut usize,
    armed_crusher_params: &'a mut [CrushParams],
    comb_pool: &'a mut [[CombFilter; 2]],
    armed_combs: &'a mut [(EntityId, bool)],
    armed_comb_slots: &'a mut usize,
    armed_comb_params: &'a mut [CombParams],
    noise_pool: &'a mut [NoiseSource],
    armed_noises: &'a mut [(EntityId, bool)],
    armed_noise_slots: &'a mut usize,
    armed_noise_params: &'a mut [NoiseParams],
    insert_sample_rate: f32,
    /// 磁带饱和的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 `reverb_scratch` 同款）。
    tape_io: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// 磁带饱和的过采样工作缓冲：`2 × 量子长度`（器件接口要求，见 `TapeSaturation::process`）。
    tape_upsampled: &'a mut [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// 磁带饱和的过采样划痕缓冲：`OS_TAPS − 1 + 2 × 量子长度`（同上）。
    tape_scratch: &'a mut [f32; OS_TAPS - 1 + 2 * DEFAULT_BLOCK_FRAMES],
    /// 乒乓延迟池（与 `reverb_pool` 同款借用视图；延迟线在构造期按初始快照采样率分配）。
    delay_pool: &'a mut [Delay],
    armed_delays: &'a mut [(EntityId, bool)],
    armed_delay_slots: &'a mut usize,
    /// 各槽位武装进去的延迟参数（`Delay` 没有 `set_params`／`params()`，
    armed_delay_params: &'a mut [DelayParams],
    /// 调制效果池（合唱 / 镶边 / 颤音；与 `delay_pool` 同款借用视图）。
    modulation_pool: &'a mut [Modulation],
    armed_modulations: &'a mut [(EntityId, bool)],
    armed_modulation_slots: &'a mut usize,
    /// 乒乓延迟的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 `reverb_scratch` 同款）。
    delay_scratch: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    armed_pan_l: &'a mut [ParamSmoother],
    armed_pan_r: &'a mut [ParamSmoother],
    armed_pan_slots: &'a mut usize,
    armed_pan_armed: &'a mut [bool],
    /// ⭐ **逐边发送量武装表**（任务单 `#261`）：`(边身份, 静态线性边增益)`。
    armed_sends: &'a [(EntityId, f32)],
    armed_send_slots: &'a usize,
    /// 逐边的**绝对增益**平滑器（与 `armed_sends` 同下标）。
    armed_send_gain: &'a mut [ParamSmoother; SEND_SLOTS],
    armed_send_armed: &'a [bool; SEND_SLOTS],
    /// 本量子起点的平滑器副本（第二处施加时重放同一条曲线；见字段文档）。
    armed_send_replay: &'a mut [ParamSmoother; SEND_SLOTS],
    /// 本量子已经推进过的槽位（每个平滑器每量子只推进一次）。
    send_advanced: &'a mut [bool; SEND_SLOTS],
    send_automation_frames: &'a mut u64,
    track_scratch: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ stage 4：右声道暂存（见 `EngineRuntime::track_scratch_r` 的文档）。
    track_scratch_r: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// 实时多核并行子图调度池（预分配工作线程，运行期零分配）。
    rt_pool: &'a crate::rt_pool::RtSubgraphPool,
    /// 多核并行轨道渲染的左声道预分配暂存池（每项对应单条独立轨道）。
    parallel_scratch_l: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// 多核并行轨道渲染的右声道预分配暂存池。
    parallel_scratch_r: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// ⭐ **总线暂存池**（任务单 `#154`）：非 master 节点的立体声累积缓冲。
    routing_buses: &'a mut [AudioBlock<DEFAULT_BLOCK_FRAMES>],
    /// ⭐ **节点自有内容暂存池**（逐边 PDC 残余两形状修复；借用视图，见
    node_stash: &'a mut [AudioBlock<DEFAULT_BLOCK_FRAMES>],
    /// ⭐ **侧链键抽头池**（v1）：`[源槽位][帧]` 的单声道抽头，槽位 =
    key_taps: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// [`BranchShare::key_taps`] 的右声道（⭐ T-FIX-2006223：抽头池改为立体声，
    key_taps_r: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// 本量子各抽头槽位是否已写满（`render_branch` 起点清零）。
    key_tap_filled: &'a mut [bool],
    /// ⭐ **lane 组链武装表**（逐件处理，期 5）：统一槽位，身份 `(轨, 组首键)`
    armed_lane_strips: &'a mut [(EntityId, u8, Option<ChannelStrip>)],
    /// 本快照武装的 lane 组链条数（前 `n` 项有效）。
    armed_lane_slots: &'a mut usize,
    /// lane 混响池（统一槽位同下标）。
    lane_reverb_pool: &'a mut [Reverb],
    /// 各统一槽位的 lane 混响是否武装。
    armed_lane_reverbs: &'a mut [bool],
    /// lane 采样延迟池（统一槽位同下标）。
    lane_sample_delay_pool: &'a mut [SampleDelay],
    /// 各统一槽位的 lane 采样延迟是否武装。
    armed_lane_sample_delays: &'a mut [bool],
    /// lane 卷积池（统一槽位同下标）。
    lane_conv_pool: &'a mut Box<[ConvolutionReverb]>,
    /// 各统一槽位的 lane 卷积是否武装。
    armed_lane_convs: &'a mut [bool],
    /// lane 磁带饱和池（统一槽位同下标）。
    lane_tape_pool: &'a mut [TapeSaturation],
    /// 各统一槽位的 lane 磁带饱和是否武装。
    armed_lane_tapes: &'a mut [bool],
    /// lane 乒乓延迟池（统一槽位同下标）。
    lane_delay_pool: &'a mut [Delay],
    /// 各统一槽位的 lane 乒乓延迟是否武装。
    armed_lane_delays: &'a mut [bool],
    /// 各统一槽位武装进去的 lane 延迟参数（与 `armed_delay_params` 同一条理由）。
    armed_lane_delay_params: &'a mut [DelayParams],
    /// lane 调制效果池（合唱/镶边/颤音；统一槽位同下标）。
    lane_modulation_pool: &'a mut [Modulation],
    /// 各统一槽位的 lane 调制效果是否武装。
    armed_lane_modulations: &'a mut [bool],
    /// lane 软削波池（统一槽位同下标）。
    lane_clipper_pool: &'a mut [Clipper],
    /// 各统一槽位的 lane 软削波是否武装。
    armed_lane_clippers: &'a mut [bool],
    lane_amp_cab_pool: &'a mut [AmpCab],
    armed_lane_amp_cabs: &'a mut [bool],
    lane_multiband_pool: &'a mut [MultibandComp],
    armed_lane_multibands: &'a mut [bool],
    lane_deesser_pool: &'a mut [DeEsser],
    armed_lane_deessers: &'a mut [bool],
    lane_vocal_rider_pool: &'a mut [VocalRider],
    armed_lane_vocal_riders: &'a mut [bool],
    lane_vocal_shifter_pool: &'a mut [VocalShifter],
    armed_lane_vocal_shifters: &'a mut [bool],
    /// lane 噪声门池（统一槽位同下标）。
    lane_gate_pool: &'a mut [NoiseGate],
    /// 各统一槽位的 lane 噪声门是否武装。
    armed_lane_gates: &'a mut [bool],
    armed_track_stage_orders: &'a mut [(EntityId, StageOrderSlot)],
    armed_track_stage_order_slots: &'a mut usize,
    armed_lane_stage_orders: &'a mut [StageOrderSlot],
    /// lane 砖墙限制器池（统一槽位同下标）。
    lane_limiter_pool: &'a mut [InsertLimiter],
    /// 各统一槽位的 lane 限制器是否武装。
    armed_lane_limiters: &'a mut [bool],
    /// lane 瞬态整形池（统一槽位同下标）。
    lane_transient_pool: &'a mut [TransientShaper],
    /// 各统一槽位的 lane 瞬态整形是否武装。
    armed_lane_transients: &'a mut [bool],
    /// 各统一槽位的 lane 瞬态整形参数。
    armed_lane_transient_params: &'a mut [TransientParams],
    /// lane 位压碎池（统一槽位同下标）。
    lane_crusher_pool: &'a mut [BitCrusher],
    /// 各统一槽位的 lane 位压碎是否武装。
    armed_lane_crushers: &'a mut [bool],
    /// 各统一槽位的 lane 位压碎参数。
    armed_lane_crusher_params: &'a mut [CrushParams],
    /// lane 梳状滤波器池（统一槽位同下标，立体声 `[L, R]`）。
    lane_comb_pool: &'a mut [[CombFilter; 2]],
    /// 各统一槽位的 lane 梳状滤波器是否武装。
    armed_lane_combs: &'a mut [bool],
    /// 各统一槽位的 lane 梳状滤波器参数。
    armed_lane_comb_params: &'a mut [CombParams],
    /// lane 噪声发生器池（统一槽位同下标）。
    lane_noise_pool: &'a mut [NoiseSource],
    /// 各统一槽位的 lane 噪声发生器是否武装。
    armed_lane_noises: &'a mut [bool],
    /// 各统一槽位的 lane 噪声发生器参数。
    armed_lane_noise_params: &'a mut [NoiseParams],
    /// ⭐ 本快照**整轨 lane 化生效**的轨（武装期算好；只读借用）。
    lane_active_tracks: &'a [EntityId],
    /// lane 组渲染暂存（左/右，逐组复用）。
    lane_scratch: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// [`BranchShare::lane_scratch`] 的右声道。
    lane_scratch_r: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ **lane 键抽头池**（期 5）：`[槽位][帧]` 左右各一份（组渲染是立体声对）。
    lane_key_taps_l: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// [`BranchShare::lane_key_taps_l`] 的右声道。
    lane_key_taps_r: &'a mut [[f32; DEFAULT_BLOCK_FRAMES]],
    /// 本量子各 lane 抽头槽位是否已写满（`render_branch` 起点清零）。
    lane_key_tap_filled: &'a mut [bool],
    /// lane 组链累计处理帧数（与 `EngineStats::lane_insert_frames` 同源）。
    lane_insert_frames: &'a mut u64,
    scratch_meters: &'a mut [MeterFrame; SCRATCH_METERS],
    insert_gain_reductions: &'a mut u64,
    insert_max_reduction_db: &'a mut f32,
    insert_current_reduction_db: &'a mut f32,
    insert_detector_level_db: &'a mut Option<f32>,
    insert_strip_frames: &'a mut u64,
    insert_reverb_frames: &'a mut u64,
    insert_convolution_frames: &'a mut u64,
    insert_tape_frames: &'a mut u64,
    insert_delay_frames: &'a mut u64,
    /// ⭐ **主总线插入链**累计处理过的帧数（任务单 `#173`；0 = 从未处理）。
    master_insert_frames: &'a mut u64,
    pan_automation_frames: &'a mut u64,
    /// ⭐ stage 18：本量子**真的走了分声道渲染**的帧数（跨轨累加）。
    stereo_track_frames: &'a mut u64,
    /// ⭐ stage 20：处理型总线插入链累计处理过的帧数。
    bus_insert_frames: &'a mut u64,
    meter_capacity_drops: &'a mut u64,
    pan_gains: &'a [(EntityId, f32, f32)],
}

/// 渲染驱动：音频回调持有的全部可变状态。
pub struct EngineRuntime {
    snapshot: SnapshotReader,
    /// A/B 盲听的第二份可渲染版本（[ARCH-RT-005] 片 1：**持有**，⛔ 不参与渲染）。
    audition: Option<AuditionBranch>,
    /// 试听是否**已开始**（[ARCH-RT-005] 片 2b 的受限版）。
    audition_active: bool,
    /// ⭐ **逐格片段激发**是否正在进行（与 A/B 盲听共用第二分支的渲染管道，
    clip_launch_active: bool,
    /// 是否已越过量化切换帧（`false` = 已武装但还在等点）。
    clip_launch_started: bool,
    /// 这次激发是否要**在量化点起播**（点击走带停住时 = `true`）。
    clip_launch_start_transport: bool,
    /// 逐格激发的**绝对结束帧**（到点自动关 `clip_launch_active`，回到主线）。
    clip_launch_end_frame: Option<u64>,
    /// ⭐ **排队等待量化点**的场景启动（`None` ＝ 没有排队的启动）。
    pending_launch: Option<PendingSceneLaunch>,
    /// ⭐ 累计**真的生效**过的场景启动次数（缺席见证 ⇒ `==` 计数没有牙齿）。
    scene_launches_applied: u64,
    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：最近一次场景启动的 id（没有 ⇒
    active_scene_id: Option<yeban_model::EntityId>,
    /// ⭐ T-FIX-2004761：最近一次场景启动应用的**整行槽位数**（与
    scene_slots_applied: u64,
    /// ⭐ 回编曲待生效项（T-FIX-2012326）：`HandoffToTimeline` 武装后、到点前
    pending_handoff: Option<PendingHandoff>,
    /// ⭐ 累计**真的生效**过的回编曲次数（幂等见证 ⇒ `==` 计数没有牙齿）。
    handoffs_applied: u64,
    events: EventReceiver,
    /// ⭐ **MIDI CC 的会话运行态**（任务单 `#107`）。
    control_change: TrackControlChangeBank,
    meters: MeterPublisher,
    block: AudioBlock<DEFAULT_BLOCK_FRAMES>,
    /// ⭐ **频段独奏监听滤波器（Songmap follow-ons (a)）**：Alt+点总览图频段行时
    band_solo: BandSoloFilter,
    /// ⭐ **控制室监听开关（T-FIX-190）**：DIM / MONO / SIDE 的跨线程共享态
    monitor: Arc<MonitorControls>,
    /// ⭐ **监听旁通（T-FIX-190）**：离线渲染（`EngineHost::render_into`）在自己的
    monitor_bypass: bool,
    monitor_smoothers: MonitorSmoothers,
    /// ⭐ **输入监听开关（T-FIX-2005372）**：开／武装／增益／设备丢失的跨线程共享态
    input_monitor: Arc<InputMonitorControls>,
    /// ⭐ **输入监听抽头的接收端（T-FIX-2005372）**：[`yeban_record::RecordReceiver`]，
    input_monitor_receiver: Option<RecordReceiver>,
    /// ⭐ **输入监听交接面的运行侧（T-FIX-2005449）**：控制面投递新接收端的无锁环消费端。
    input_monitor_handover: Option<InputMonitorHandoverConsumer>,
    /// ⭐ **输入监听退役面的运行侧（T-FIX-2005449）**：换下来的旧接收端经它交回控制线程。
    input_monitor_retire: Option<InputMonitorRetireProducer>,
    /// ⭐ **暂存的新接收端（T-FIX-2005449）**：已从交接环取走、还没装进运行时的那一份。
    input_monitor_staged: Option<RecordReceiver>,
    /// ⭐ **暂存的退役接收端（T-FIX-2005449）**：已换下、还没送进退役环的那一份。
    input_monitor_pending_retire: Option<RecordReceiver>,
    /// ⭐ **输入监听交接计数（T-FIX-2005449）**：累计安装 / 退役 / 排空的陈旧帧数。
    input_monitor_handover_stats: InputMonitorHandoverStats,
    scratch_events: [EngineEvent; SCRATCH_EVENTS],
    scratch_meters: [MeterFrame; SCRATCH_METERS],
    /// 单轨渲染结果（声相之前、单声道）。复用同一个缓冲，避免每轨一份。
    track_scratch: [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ **右声道暂存**（stage 4）：只在"干净轨 ＋ 有源侧声相"时使用 —— 那次渲染
    track_scratch_r: [f32; DEFAULT_BLOCK_FRAMES],
    /// 实时多核并行子图调度池（构造期拉起工作线程，实时量子内零堆分配）。
    rt_pool: crate::rt_pool::RtSubgraphPool,
    /// 多核并行轨道渲染的预分配左声道暂存池（最多 `MAX_PARALLEL_TRACK_JOBS` 条轨）。
    parallel_scratch_l: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// 多核并行轨道渲染的预分配右声道暂存池。
    parallel_scratch_r: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// ⭐ **总线暂存池**（任务单 `#154`）：最多 [`MAX_TRACK_SLOTS`] 条非 master 节点的
    routing_buses: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>,
    /// ⭐ **节点自有内容暂存池**（逐边 PDC 残余两形状修复）：与 `routing_buses`
    node_stash: Box<[AudioBlock<DEFAULT_BLOCK_FRAMES>]>,
    /// ⭐ **侧链键抽头池**（v1）：`[源槽位][帧]` 的单声道抽头。
    key_taps: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// [`Self::key_taps`] 的右声道（⭐ T-FIX-2006223）。又一个瘦指针，值尺寸
    key_taps_r: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// 本量子各抽头槽位是否已写满（`render_branch` 起点清零）。
    key_tap_filled: Box<[bool]>,
    /// 每节点电平状态机（峰值保持 / 平滑 RMS）。
    bank: MeterBank<SCRATCH_METERS>,
    /// 声部池 + 播放头（**真的合成**：见 [`crate::synth`]）。
    synth: SynthEngine,
    /// **走带状态机**（960 PPQ 整数 tick；[`crate::transport`]）[MODEL-ISO-001]。
    transport: Transport,
    /// RT → 控制侧的走带读数镜面（原子量 + seqlock；无锁、零分配）。
    transport_mirror: Arc<TransportMirror>,
    /// **累计统计的跨线程只读镜像**（[`crate::stats_mirror`]）。
    stats_mirror: Arc<EngineStatsMirror>,
    /// 母线峰值限制器（前瞻式，立体声联动）[ARCH-DSP-001]。
    limiter: BusLimiter,
    /// ⭐ **上一份已武装快照的 `limiter_enabled`**（任务单 `#302`）。
    limiter_was_enabled: bool,
    /// **内部 PDC 延迟线池** [ARCH-PDC-001, ROAD-M2-004]。
    pdc: CompensationBank,
    /// ⭐ **stage 26**：逐边补偿池（与 `pdc` 同形，键是 `(源, 目的)`）。
    edge_pdc: EdgeBank,
    lane_pdc: LanePdcBank,
    /// 见 [`EngineStats::pdc_unarmed_nodes`]。
    pdc_unarmed_nodes: u64,
    /// 见 [`EngineStats::pdc_edge_unarmed_edges`]。
    pdc_edge_unarmed_edges: u64,
    /// 见 [`EngineStats::pdc_edge_clamped_frames`]。
    pdc_edge_clamped_frames: u64,
    /// 见 [`EngineStats::pdc_clamped_frames`]。
    pdc_clamped_frames: u64,
    /// 见 [`EngineStats::lane_pdc_unarmed_groups`]。
    lane_pdc_unarmed_groups: u64,
    /// 见 [`EngineStats::lane_pdc_clamped_frames`]。
    lane_pdc_clamped_frames: u64,
    /// 手动相位对齐第一层：逐轨延时＋极性反转的预分配池（与 `pdc` 同形）。
    phase_bank: PhaseBank,
    /// 见 [`EngineStats::phase_unarmed_nodes`]。
    phase_unarmed_nodes: u64,
    /// 见 [`EngineStats::phase_clamped_frames`]。
    phase_clamped_frames: u64,
    /// 见 [`EngineStats::pdc_alignment_frames`]（快照边界覆写；初值 0）。
    pdc_alignment_frames: u32,
    /// 见 [`EngineStats::engine_output_latency_frames`]（快照边界覆写；初值 0）。
    engine_output_latency_frames: u32,
    /// 见 [`EngineStats::xrun_count`]（音频回调线程累加；初值 0）。
    xrun_count: u64,
    /// 见 [`EngineStats::max_gap_frames`]（音频回调线程累加；初值 0）。
    max_gap_frames: u64,
    /// 本快照武装的声相衰减律（`audio_config.pan_law` 的投影）。
    armed_pan_law: PanLaw,
    /// 本快照武装的每轨声相增益 `(左, 右)`（构造期算好，实时侧只做乘法）。
    armed_pan_gains: Box<[(EntityId, f32, f32)]>,
    /// 本快照武装的声相增益条数（前 `n` 项有效）。
    armed_pan_slots: usize,
    /// **声相自动化的逐样本平滑器**（左 / 右），与 `armed_pan_gains` 同下标。
    armed_pan_l: Box<[ParamSmoother]>,
    /// 见 [`Self::armed_pan_l`]（右声道）。
    armed_pan_r: Box<[ParamSmoother]>,
    /// 本槽位是否收到过**被接受的**声相自动化目标（真 ⇒ 走平滑路径）。
    armed_pan_armed: Box<[bool]>,
    /// **覆盖度见证**：被**平滑**声相乘过的帧数（累计）。
    pan_automation_frames: u64,
    /// ⭐ **stage 18 覆盖度见证**：**真的走了分声道渲染**（源侧 `render_track_stereo`）
    stereo_track_frames: u64,
    /// ⭐ **stage 20 覆盖度见证**：**处理型总线的插入链**累计处理过的帧数（0 ＝ 从未处理）。
    bus_insert_frames: u64,
    /// 被拒绝的声相**值**数（非有限 / 负数）。
    pan_automation_value_rejects: u64,
    /// **R76 的读数**：已经设好的声相自动化目标被**同量子的快照武装**取消掉的次数。
    pan_automation_resets: u64,
    /// ⭐ **逐边发送量武装表**（任务单 `#261`）：`(边身份, 静态线性边增益)`。
    armed_sends: [(EntityId, f32); SEND_SLOTS],
    /// 本快照武装的发送量条数（前 `n` 项有效）。
    armed_send_slots: usize,
    /// **逐边的绝对增益平滑器**（与 `armed_sends` 同下标）。
    armed_send_gain: [ParamSmoother; SEND_SLOTS],
    /// 该槽位是否收到过**被接受的**发送量目标（真 ⇒ 走平滑路径）。
    armed_send_armed: [bool; SEND_SLOTS],
    /// 本量子**开始**时每条边的平滑器副本（任务单 `#261` 的重放源）。
    armed_send_replay: [ParamSmoother; SEND_SLOTS],
    /// 本量子**已经推进过**的发送量槽位（保证每个平滑器每量子只推进一次）。
    send_advanced: [bool; SEND_SLOTS],
    /// **覆盖度见证**：被**平滑**发送量乘过的帧数（累计）。
    send_automation_frames: u64,
    /// 被拒绝的发送量**值**数（非有限 / 负数）。
    send_automation_value_rejects: u64,
    /// **换主人取消**的读数：已设好的发送量目标被同量子的快照武装取消掉的次数。
    send_automation_resets: u64,
    /// **容量读数**：因 [`SEND_SLOTS`] 装满而没有武装的**边**数（累计）。
    send_capacity_drops: u64,
    /// 本快照武装的**主总线线性增益**（构造期由
    armed_master_gain: f32,
    /// 本快照武装的**主总线输出级声相**（任务单 `#299`；构造期
    armed_master_pan_left: f32,
    /// 见 [`Self::armed_master_pan_left`]（右声道）。
    armed_master_pan_right: f32,
    /// ⭐ **主总线声相自动化的逐样本平滑器**（左声道；T-FIX-537）。
    armed_master_pan_l: ParamSmoother,
    /// 见 [`Self::armed_master_pan_l`]（右声道）。
    armed_master_pan_r: ParamSmoother,
    /// 本主总线是否收到过**被接受的**声相自动化目标（真 ⇒ 走平滑路径）。
    armed_master_pan_armed: bool,
    /// **覆盖度见证**：被**平滑**主总线声相乘过的帧数（累计）。
    master_pan_automation_frames: u64,
    /// 被拒绝的主总线声相**值**数（非有限 / 负数）。
    master_pan_automation_value_rejects: u64,
    /// 本快照是否开启节拍器（`transport.metronome_enabled` 的投影）。
    armed_metronome_enabled: bool,
    /// 本快照武装的**拍栅格**：一拍多少 tick（`PPQ × 4 / 拍号分母`，构造期算好）。
    armed_metronome_ticks_per_beat: u64,
    /// 本快照武装的一小节拍数（拍号分子）。
    armed_metronome_beats_per_bar: u64,
    /// 本快照武装的**逐小节网格摘要**（含顶层拍号；换档 ⇒ 重对齐）。
    armed_metronome_grid_digest: u64,
    /// **节拍器运行态**（游标 / 下一拍 / 累计触发数）。
    metronome: MetronomeVoice,
    /// 累计被限制器压过的样本数（与 [`EngineStats::limiter_gain_reductions`] 同源）。
    limiter_gain_reductions: u64,
    /// 累计最大压限量（与 [`EngineStats::limiter_max_reduction`] 同源）。
    limiter_max_reduction: f32,
    /// **上一个有快照的量子**结束时的瞬时压限量
    limiter_current_reduction: f32,
    /// **每轨插入链**：`(轨道, 通道条)`，前 [`Self::armed_insert_slots`] 项有效。
    armed_strips: Box<[(EntityId, Option<ChannelStrip>)]>,
    /// 本快照武装的插入器件条数（前 `n` 项有效）。
    armed_insert_slots: usize,
    /// ⭐ **被接受的 `output_gain_db` 落点数**（累计，S1 第一片）。
    strip_output_gain_events: u64,
    /// 被拒绝的 `output_gain_db` **值**数（非有限 / 负数，S1 第一片）。
    strip_output_gain_value_rejects: u64,
    /// **混响延迟线池**：每槽一台，**构造期**按初始快照的采样率预分配
    reverb_pool: Box<[Reverb]>,
    /// 本快照武装的混响 `(轨道, 是否武装)`；前 [`Self::armed_reverb_slots`] 项有效。
    armed_reverbs: Box<[(EntityId, bool)]>,
    /// 本快照武装的混响条数（前 `n` 项有效）。
    armed_reverb_slots: usize,
    /// 混响延迟线池武装时用的采样率（**构造期**定，运行期不变；§8.5）。
    armed_reverb_sample_rate: u32,
    /// 混响的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（[`crate::insert`] §8.3）。
    reverb_scratch: [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// **磁带饱和池**：每槽一台，**构造期**按初始快照的采样率 `configure`
    tape_pool: Box<[TapeSaturation]>,
    /// 本快照武装的磁带饱和 `(轨道, 是否武装)`；前 [`Self::armed_tape_slots`] 项有效。
    armed_tapes: Box<[(EntityId, bool)]>,
    /// 本快照武装的磁带饱和条数（前 `n` 项有效）。
    armed_tape_slots: usize,
    /// 实时削波器池（构造期预配置缓冲，音频回调零分配）。
    clipper_pool: Box<[Clipper]>,
    /// 本快照武装的削波器 `(轨道, 是否武装)`；前 [`Self::armed_clipper_slots`] 项有效。
    armed_clippers: Box<[(EntityId, bool)]>,
    /// 本快照已武装的削波器条目数（`<= INSERT_SLOTS`）。
    armed_clipper_slots: usize,
    amp_cab_pool: Box<[AmpCab]>,
    armed_amp_cabs: Box<[(EntityId, bool)]>,
    armed_amp_cab_slots: usize,
    multiband_pool: Box<[MultibandComp]>,
    armed_multibands: Box<[(EntityId, bool)]>,
    armed_multiband_slots: usize,
    deesser_pool: Box<[DeEsser]>,
    armed_deessers: Box<[(EntityId, bool)]>,
    armed_deesser_slots: usize,
    vocal_rider_pool: Box<[VocalRider]>,
    armed_vocal_riders: Box<[(EntityId, bool)]>,
    armed_vocal_rider_slots: usize,
    vocal_shifter_pool: Box<[VocalShifter]>,
    armed_vocal_shifters: Box<[(EntityId, bool)]>,
    armed_vocal_shifter_slots: usize,
    /// 噪声门 / 侧链闪避器预分配池。
    gate_pool: Box<[NoiseGate]>,
    /// 本快照武装的噪声门 `(轨道, 是否武装)`；前 [`Self::armed_gate_slots`] 项有效。
    armed_gates: Box<[(EntityId, bool)]>,
    /// 本快照已武装的噪声门条目数（`<= INSERT_SLOTS`）。
    armed_gate_slots: usize,
    /// 轨级插入式限制器预分配池。
    limiter_pool: Box<[InsertLimiter]>,
    armed_limiters: Box<[(EntityId, bool)]>,
    armed_limiter_slots: usize,
    /// 瞬态塑形器预分配池。
    transient_pool: Box<[TransientShaper]>,
    armed_transients: Box<[(EntityId, bool)]>,
    armed_transient_slots: usize,
    armed_transient_params: Box<[TransientParams]>,
    /// 比特碾碎器预分配池。
    crusher_pool: Box<[BitCrusher]>,
    armed_crushers: Box<[(EntityId, bool)]>,
    armed_crusher_slots: usize,
    armed_crusher_params: Box<[CrushParams]>,
    /// 反馈梳状滤波器预分配池（立体声 `[L, R]`，构建期按 `MAX_SR` 预备，RT 零分配）。
    comb_pool: Box<[[CombFilter; 2]]>,
    armed_combs: Box<[(EntityId, bool)]>,
    armed_comb_slots: usize,
    armed_comb_params: Box<[CombParams]>,
    /// 噪声源预分配池。
    noise_pool: Box<[NoiseSource]>,
    armed_noises: Box<[(EntityId, bool)]>,
    armed_noise_slots: usize,
    armed_noise_params: Box<[NoiseParams]>,
    /// 磁带饱和池上一次武装的采样率（采样率变了武装期 `configure`，
    armed_tape_sample_rate: u32,
    /// 磁带饱和的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 [`Self::reverb_scratch`] 同款）。
    tape_io: [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// 磁带饱和的过采样工作缓冲：`2 × 量子长度`（器件接口要求，见 `TapeSaturation::process`）。
    tape_upsampled: [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// 磁带饱和的过采样划痕缓冲：`OS_TAPS − 1 + 2 × 量子长度`（同上）。
    tape_scratch: [f32; OS_TAPS - 1 + 2 * DEFAULT_BLOCK_FRAMES],
    /// **采样延迟池**：每槽一台，**构造期**按初始快照的最大延迟预分配
    sample_delay_pool: Box<[SampleDelay]>,
    /// 本快照武装的采样延迟 `(轨道, 是否武装)`；前 [`Self::armed_sample_delay_slots`] 项有效。
    armed_sample_delays: Box<[(EntityId, bool)]>,
    /// 本快照武装的采样延迟条数（前 `n` 项有效）。
    armed_sample_delay_slots: usize,
    /// 采样延迟池每槽的容量（最大 `delay_samples`，构造期定，运行期不变；
    sample_delay_capacity: usize,
    /// **卷积混响池**：每槽一台，**构造期**按初始快照的采样率把 IR 频谱与预延迟线
    conv_pool: Box<[ConvolutionReverb]>,
    /// 本快照武装的卷积混响 `(轨道, 是否武装)`；前 [`Self::armed_conv_slots`] 项有效。
    armed_convs: Box<[(EntityId, bool)]>,
    /// 本快照武装的卷积混响条数（前 `n` 项有效）。
    armed_conv_slots: usize,
    /// 每个槽位里**当前装着的那一份 IR** 的内容标识（[`ConvolutionPlan::ir_hash`]）。
    armed_conv_ir_hashes: Box<[u64]>,
    /// 卷积混响池武装时用的采样率（**构造期**定，运行期不变）。
    armed_conv_sample_rate: u32,
    /// 卷积混响的**交错立体声**暂存：`2 × 量子长度`（`[L, R, L, R, …]`）。
    conv_scratch: [f32; 2 * DEFAULT_BLOCK_FRAMES],
    /// **乒乓延迟池**：每槽一台，**构造期**按初始快照的采样率 `configure`
    delay_pool: Box<[Delay]>,
    /// 本快照武装的乒乓延迟 `(轨道, 是否武装)`；前 [`Self::armed_delay_slots`] 项有效。
    armed_delays: Box<[(EntityId, bool)]>,
    /// 本快照武装的乒乓延迟条数（前 `n` 项有效）。
    armed_delay_slots: usize,
    /// 延迟池武装时用的采样率（**构造期**定，运行期不变；§8.5 同款守卫）。
    armed_delay_sample_rate: u32,
    /// 各槽位武装进去的延迟参数（`Delay` 没有 `set_params`／`params()`，
    armed_delay_params: Box<[DelayParams]>,
    /// 乒乓延迟的**单声道取中值**暂存：`[左, 右]` 各一个量子长度（与 [`Self::reverb_scratch`] 同款）。
    delay_scratch: [[f32; DEFAULT_BLOCK_FRAMES]; 2],
    /// **调制效果池**（合唱 / 镶边 / 颤音）：每槽一台，构造期建好固定延迟线。
    modulation_pool: Box<[Modulation]>,
    /// 本快照武装的调制效果 `(轨道, 是否武装)`；前 `armed_modulation_slots` 项有效。
    armed_modulations: Box<[(EntityId, bool)]>,
    /// 本快照武装的调制效果条数（前 `n` 项有效）。
    armed_modulation_slots: usize,
    /// 累计被**插入器件的动态级**压过的帧数（与 [`EngineStats::insert_gain_reductions`] 同源）。
    insert_gain_reductions: u64,
    /// 插入器件累计最大衰减（dB；与 [`EngineStats::insert_max_reduction_db`] 同源）。
    insert_max_reduction_db: f32,
    /// 插入链动态级**当前**衰减（dB；量规，可升可降。与
    insert_current_reduction_db: f32,
    /// 插入链动态级**检波器**看到的电平（dBFS；量规，可升可降。`None` = 从来没有一台
    insert_detector_level_db: Option<f32>,
    /// 累计被**插入器件**处理过的帧数（与 [`EngineStats::insert_strip_frames`] 同源）。
    insert_strip_frames: u64,
    /// 因通道条池轨槽容量已满而未武装的设备数
    insert_strip_capacity_drops: u64,
    /// 累计被**插入器件的混响级**处理过的帧数（与 [`EngineStats::insert_reverb_frames`] 同源）。
    insert_reverb_frames: u64,
    /// 因混响延迟线的采样率不匹配而未武装的修订次数
    insert_reverb_rate_rejects: u64,
    /// 因混响池轨槽容量已满而未武装的设备数
    insert_reverb_capacity_drops: u64,
    /// 累计被**插入器件的采样延迟级**处理过的帧数
    insert_sample_delay_frames: u64,
    /// 因采样延迟量超过池容量而未武装的设备次数
    insert_sample_delay_capacity_rejects: u64,
    /// 因采样延迟池轨槽容量已满而未武装的设备数
    insert_sample_delay_capacity_drops: u64,
    /// 累计被**插入器件的卷积混响级**处理过的帧数
    insert_convolution_frames: u64,
    /// 因配置不可用而未武装的卷积混响设备次数
    insert_convolution_rejects: u64,
    /// 因卷积混响池轨槽容量已满而未武装的设备数
    insert_convolution_capacity_drops: u64,
    /// 累计被**插入器件的磁带饱和级**处理过的帧数
    insert_tape_frames: u64,
    /// 因磁带饱和池轨槽容量已满而未武装的设备数
    insert_tape_capacity_drops: u64,
    /// 累计被**插入器件的乒乓延迟级**处理过的帧数
    insert_delay_frames: u64,
    /// 因延迟线采样率不匹配而未武装的修订次数
    insert_delay_rate_rejects: u64,
    /// 因乒乓延迟池轨槽容量已满而未武装的设备数
    insert_delay_capacity_drops: u64,
    /// ⭐ **主总线插入链**累计处理过的帧数（任务单 `#173`；与
    master_insert_frames: u64,
    /// ⭐ **lane 组链武装表**（逐件处理，期 5）：`(轨, 组首键, 通道条)`，
    armed_lane_strips: Box<[(EntityId, u8, Option<ChannelStrip>)]>,
    /// 本快照武装的 lane 组链条数（前 `n` 项有效，统一槽位计数）。
    armed_lane_slots: usize,
    /// **lane 混响延迟线池**：每统一槽位一台，构造期按初始快照采样率预分配
    lane_reverb_pool: Box<[Reverb]>,
    /// 本快照各统一槽位的 lane 混响是否武装（与 [`Self::armed_lane_strips`] 同下标）。
    armed_lane_reverbs: Box<[bool]>,
    /// **lane 采样延迟池**：每统一槽位一台，容量与轨池共用
    lane_sample_delay_pool: Box<[SampleDelay]>,
    /// 本快照各统一槽位的 lane 采样延迟是否武装。
    armed_lane_sample_delays: Box<[bool]>,
    /// **lane 卷积混响池**：每统一槽位一台，构造期占位 IR 建好（纪律同
    lane_conv_pool: Box<[ConvolutionReverb]>,
    /// 本快照各统一槽位的 lane 卷积是否武装。
    armed_lane_convs: Box<[bool]>,
    /// 每个统一槽位当前装着的 IR 内容标识（纪律同 [`Self::armed_conv_ir_hashes`]）。
    armed_lane_conv_ir_hashes: Box<[u64]>,
    /// **lane 磁带饱和池**：每统一槽位一台，构造期 `configure`（纪律同
    lane_tape_pool: Box<[TapeSaturation]>,
    /// 本快照各统一槽位的 lane 磁带饱和是否武装。
    armed_lane_tapes: Box<[bool]>,
    /// **lane 乒乓延迟池**：每统一槽位一台，构造期按初始快照采样率 `configure`
    lane_delay_pool: Box<[Delay]>,
    /// 本快照各统一槽位的 lane 乒乓延迟是否武装。
    armed_lane_delays: Box<[bool]>,
    /// 各统一槽位武装进去的 lane 延迟参数（与 [`Self::armed_delay_params`] 同一条理由）。
    armed_lane_delay_params: Box<[DelayParams]>,
    /// **lane 调制效果池**：每统一槽位一台，构造期按初始快照采样率建好（纪律同
    lane_modulation_pool: Box<[Modulation]>,
    /// 本快照各统一槽位的 lane 调制效果是否武装。
    armed_lane_modulations: Box<[bool]>,
    /// lane 软削波池（统一槽位同下标）。
    lane_clipper_pool: Box<[Clipper]>,
    /// 各统一槽位的 lane 软削波是否武装。
    armed_lane_clippers: Box<[bool]>,
    lane_amp_cab_pool: Box<[AmpCab]>,
    armed_lane_amp_cabs: Box<[bool]>,
    lane_multiband_pool: Box<[MultibandComp]>,
    armed_lane_multibands: Box<[bool]>,
    lane_deesser_pool: Box<[DeEsser]>,
    armed_lane_deessers: Box<[bool]>,
    lane_vocal_rider_pool: Box<[VocalRider]>,
    armed_lane_vocal_riders: Box<[bool]>,
    lane_vocal_shifter_pool: Box<[VocalShifter]>,
    armed_lane_vocal_shifters: Box<[bool]>,
    /// lane 噪声门池（统一槽位同下标）。
    lane_gate_pool: Box<[NoiseGate]>,
    /// 各统一槽位的 lane 噪声门是否武装。
    armed_lane_gates: Box<[bool]>,
    armed_track_stage_orders: Box<[(EntityId, StageOrderSlot)]>,
    armed_track_stage_order_slots: usize,
    armed_lane_stage_orders: Box<[StageOrderSlot]>,
    /// lane 砖墙限制器池（统一槽位同下标）。
    lane_limiter_pool: Box<[InsertLimiter]>,
    /// 各统一槽位的 lane 限制器是否武装。
    armed_lane_limiters: Box<[bool]>,
    /// lane 瞬态整形池（统一槽位同下标）。
    lane_transient_pool: Box<[TransientShaper]>,
    /// 各统一槽位的 lane 瞬态整形是否武装。
    armed_lane_transients: Box<[bool]>,
    /// 各统一槽位的 lane 瞬态整形参数。
    armed_lane_transient_params: Box<[TransientParams]>,
    /// lane 位压碎池（统一槽位同下标）。
    lane_crusher_pool: Box<[BitCrusher]>,
    /// 各统一槽位的 lane 位压碎是否武装。
    armed_lane_crushers: Box<[bool]>,
    /// 各统一槽位的 lane 位压碎参数。
    armed_lane_crusher_params: Box<[CrushParams]>,
    /// lane 梳状滤波器池（统一槽位同下标，立体声 `[L, R]`）。
    lane_comb_pool: Box<[[CombFilter; 2]]>,
    /// 各统一槽位的 lane 梳状滤波器是否武装。
    armed_lane_combs: Box<[bool]>,
    /// 各统一槽位的 lane 梳状滤波器参数。
    armed_lane_comb_params: Box<[CombParams]>,
    /// lane 噪声发生器池（统一槽位同下标）。
    lane_noise_pool: Box<[NoiseSource]>,
    /// 各统一槽位的 lane 噪声发生器是否武装。
    armed_lane_noises: Box<[bool]>,
    /// 各统一槽位的 lane 噪声发生器参数。
    armed_lane_noise_params: Box<[NoiseParams]>,
    /// ⭐ 本快照里**整轨 lane 化生效**的轨（武装期算好：组全武装 + 带链组
    lane_active_tracks: Box<[EntityId]>,
    /// [`Self::lane_active_tracks`] 的有效项数。
    lane_active_track_count: usize,
    /// **lane 组渲染暂存**（左/右）：组渲染与组链的工作缓冲，逐组复用
    lane_scratch: [f32; DEFAULT_BLOCK_FRAMES],
    /// [`Self::lane_scratch`] 的右声道。
    lane_scratch_r: [f32; DEFAULT_BLOCK_FRAMES],
    /// ⭐ **lane 键抽头池**（期 5）：`[槽位][帧]`，左右各一份（组渲染是立体声
    lane_key_taps_l: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// [`Self::lane_key_taps_l`] 的右声道。
    lane_key_taps_r: Box<[[f32; DEFAULT_BLOCK_FRAMES]]>,
    /// 本量子各 lane 抽头槽位是否已写满（`render_branch` 起点清零）。
    lane_key_tap_filled: Box<[bool]>,
    /// 见 [`EngineStats::lane_key_edges_declared`]。
    lane_key_edges_declared: u64,
    /// 见 [`EngineStats::lane_key_edges_evaluated`]。
    lane_key_edges_evaluated: u64,
    /// 见 [`EngineStats::lane_key_edges_unevaluated`]。
    lane_key_edges_unevaluated: u64,
    /// 见 [`EngineStats::lane_group_capacity_drops`]。
    lane_group_capacity_drops: u64,
    /// 见 [`EngineStats::insert_lane_multi_device_drops`]。
    insert_lane_multi_device_drops: u64,
    /// 见 [`EngineStats::lane_choke_fallbacks`]。
    lane_choke_fallbacks: u64,
    /// 见 [`EngineStats::lane_bus_fallbacks`]。
    lane_bus_fallbacks: u64,
    /// lane 组槽位容量丢弃的**上次已入账值**（内部记账，不进 `EngineStats`）：
    lane_group_drops_seen: u64,
    /// 见 [`EngineStats::lane_insert_frames`]。
    lane_insert_frames: u64,
    /// **实时侧参数目标表**（[`crate::param`]）：`SetParam` → 逐样本平滑的逐轨增益乘子。
    params: ParamTable,
    /// 当前快照的主总线身份（事件边界用来判定"这个地址本表不消费"）。
    armed_master: EntityId,
    /// 已按哪一份快照的采样率/块长设置过弹道系数。
    armed_revision: Option<u64>,
    quanta: u64,
    events_applied: u64,
    /// ⭐ 环音符事件的窃取/重触发次数（⭐ 与 `events_applied` 分开；⭐ 见 `EngineStats`）。
    note_steals: u64,
    /// ⭐ `NoteOff` 找不到匹配声部的次数（⭐ 合并口径；⭐ 见 `EngineStats`）。
    orphan_note_offs: u64,
    event_bulk_pops: u64,
    meter_frames: u64,
    meter_bulk_publishes: u64,
    meter_capacity_drops: u64,
    ftz: Option<FtzDazOutcome>,
    ftz_ready: bool,
    /// 与 [`EngineStats::quanta_per_second`] 同源（实时侧只写一次, 控制面只读）。
    armed_quanta_per_second: Option<f32>,
    /// 与 [`EngineStats::callback_time_budget_ns`] 同源：重武装时抓取的快照采样率
    armed_sample_rate: u32,
    /// 音频回调执行耗时直方图（T-FIX-2012351；音频线程独占，见 [`CallbackTimeHistogram`]）。
    callback_time: CallbackTimeHistogram,
    /// 与 [`EngineStats::scheduled_notes`] 同源（武装快照时抓取）。
    armed_scheduled_notes: u64,
    /// 与 [`EngineStats::note_schedule_drops`] 同源（武装快照时抓取）。
    armed_note_schedule_drops: u64,
}

impl EngineRuntime {
    /// 组装渲染驱动。
    pub fn reserve_sfx_slot(&mut self, sample_rate: u32, track: EntityId) {
        self.synth.reserve_track_slot(sample_rate, track);
    }

    /// 某轨的 SFZ 总线构造次数（判据读数；`None` ＝ 还没有该轨的槽）。
    #[must_use]
    pub fn sfz_bus_builds(&self, track: EntityId) -> Option<u64> {
        self.synth.sfz_bus_builds(track)
    }

    /// 配置实时多核并行子图调度池的工作线程数（`0` 表示纯单线程；仅应在控制线程调用）。
    pub fn set_parallel_workers(&mut self, workers: usize) {
        self.rt_pool = crate::rt_pool::RtSubgraphPool::new(workers);
    }

    /// 读取实时多核并行子图调度池的原子统计快照（零分配、无锁）。
    #[must_use]
    pub fn parallel_pool_stats(&self) -> crate::rt_pool::RtPoolStats {
        self.rt_pool.stats()
    }

    /// ⭐ 控制线程预热某轨的 SFZ 效果总线（转发给 [`SynthEngine::warm_sfz_buses`]）。
    pub fn warm_sfz_buses(
        &mut self,
        track: EntityId,
        plan: &crate::sfz_instrument::PreparedSfz,
        frames: usize,
    ) {
        self.synth.warm_sfz_buses(track, plan, frames);
    }

    /// 挂上 A/B 盲听的**第二份可渲染版本**（[ARCH-RT-005] 片 1：**只持有**）。
    pub fn attach_audition_branch(&mut self, slot: &Arc<SnapshotSlot>, retire: RetireProducer) {
        self.audition = Some(AuditionBranch::attach(slot, retire));
    }

    /// 是否已挂上第二份可渲染版本（判据用它证明「管道不是死代码」）。
    #[must_use]
    pub fn has_audition_branch(&self) -> bool {
        self.audition.is_some()
    }

    /// **开始试听**（[ARCH-RT-005] 片 2b 的**准入判定**）。
    pub fn begin_audition(
        &mut self,
        proposal: &Arc<EngineSnapshot>,
        main_automation: AutomationTargets,
        proposal_automation: AutomationTargets,
    ) -> Result<(), AuditionRefusal> {
        let main = match self.snapshot.held() {
            Some(main) => Arc::clone(main),
            None => return Err(AuditionRefusal::NoMainSnapshot),
        };
        if let Some(reason) =
            audition_topology_mismatch(&main, proposal, main_automation, proposal_automation)
        {
            return Err(reason);
        }
        let sample_rate = proposal.sample_rate();
        let position_frames = self.transport.position_frames();
        let preroll = crate::mixer::audition_preroll_frames(sample_rate as f32) as u64;
        let mut tick = next_beat_tick(self.transport.position_ticks());
        while self
            .transport
            .frames_for_tick(tick)
            .saturating_sub(position_frames)
            < preroll
        {
            tick = next_beat_tick(tick);
        }
        let switch_frame = self.transport.frames_for_tick(tick);
        if let Some(branch) = self.audition.as_mut() {
            branch.prepare(sample_rate, switch_frame, position_frames);
        }
        self.audition_active = true;
        Ok(())
    }

    /// ⭐ 控制路径：**武装一次量化场景启动**（照 [`Self::begin_audition`] 的形状）。
    pub fn queue_scene_launch(
        &mut self,
        scene_id: Option<yeban_model::EntityId>,
        tempo_bpm: f64,
        quantization: yeban_model::LaunchQuantization,
        time_signature: yeban_model::TimeSignature,
    ) {
        let bar_grid = self
            .snapshot
            .begin_block()
            .and_then(|snapshot| snapshot.bar_grid());
        arm_scene_launch(
            &self.transport,
            &mut self.pending_launch,
            scene_id,
            tempo_bpm,
            quantization,
            time_signature,
            bar_grid,
        );
        self.snapshot.end_block();
    }

    /// ⭐ 控制路径：**取消**尚未生效的启动（幂等；⛔ 已生效的不受影响）。
    pub fn cancel_scene_launch(&mut self) {
        self.pending_launch = None;
    }

    /// ⭐ 控制路径：**回编曲**（`HandoffToTimeline` 的直接本体）。
    pub fn handoff_to_timeline(&mut self, at_tick: u64) {
        arm_or_apply_handoff(
            &self.transport,
            &mut self.pending_handoff,
            &mut self.active_scene_id,
            &mut self.handoffs_applied,
            at_tick,
        );
    }

    /// ⭐ 控制路径：**取消**尚未生效的回编曲（幂等；⛔ 已生效的不受影响）。
    pub fn cancel_handoff(&mut self) {
        self.pending_handoff = None;
    }

    /// ⭐ 频段独奏（Songmap follow-ons (a)）：设定监听总线的独奏频段。
    pub fn set_band_solo(&mut self, band: Option<u8>) {
        self.band_solo.set_band(band.map(usize::from));
    }

    /// 当前独奏的频段（`None` = 未激活，直通）。读口：控制面显示独奏态用。
    #[must_use]
    pub fn band_solo(&self) -> Option<u8> {
        self.band_solo.band().map(|band| band as u8)
    }

    /// 控制室监听开关的共享句柄（T-FIX-190）。
    #[must_use]
    pub const fn monitor_controls(&self) -> &Arc<MonitorControls> {
        &self.monitor
    }

    /// 当前这一代的 MIDI CC 会话表（只读快照；`Copy`，144 B）。
    #[must_use]
    pub const fn control_change_state(&self) -> ControlChangeState {
        *self.control_change.global()
    }

    /// 把宿主持有的 CC 会话表恢复到这一代运行时（T-FIX-2003135）。
    pub fn restore_control_change_state(&mut self, state: ControlChangeState) {
        self.control_change.restore_global(state);
    }

    /// ⭐ 逐轨 CC 读数（HD-65：本轨优先，否则回退到会话级全局 CC）。
    #[must_use]
    pub fn track_control_change(&self, track: EntityId, controller: u8) -> Option<u8> {
        self.control_change.received_for(track, controller)
    }

    /// ⭐ 逐轨 CC 是否已 armed（HD-65）。
    #[must_use]
    pub fn track_control_change_armed(&self, track: EntityId) -> bool {
        self.control_change.is_armed_for(track)
    }

    /// 离线渲染旁通（T-FIX-190）：`true` ⇒ `process_quantum` 跳过监听级。
    pub fn set_monitor_bypass(&mut self, bypass: bool) {
        self.monitor_bypass = bypass;
    }

    /// 当前旁通值（判据读口）。
    #[must_use]
    pub const fn monitor_bypass(&self) -> bool {
        self.monitor_bypass
    }

    /// 输入监听的共享句柄（T-FIX-2005372）。
    #[must_use]
    pub const fn input_monitor_controls(&self) -> &Arc<InputMonitorControls> {
        &self.input_monitor
    }

    /// 输入监听的状态（判据读口；控制面读口在宿主侧）。
    #[must_use]
    pub fn input_monitor_status(&self) -> InputMonitorStatus {
        let (enabled, armed, _, lost) = self.input_monitor.snapshot();
        if lost {
            InputMonitorStatus::DeviceLost
        } else if !enabled {
            InputMonitorStatus::Disabled
        } else if !armed || self.input_monitor_receiver.is_none() {
            InputMonitorStatus::Idle
        } else {
            InputMonitorStatus::Active
        }
    }

    /// 把输入监听抽头的接收端装进运行时（T-FIX-2005372）。
    pub fn attach_input_monitor_receiver(&mut self, receiver: RecordReceiver) {
        self.input_monitor_receiver = Some(receiver);
    }

    /// 把输入监听抽头的接收端从运行时取回来（换代时宿主用；`None` ⇒ 没装过）。
    pub fn take_input_monitor_receiver(&mut self) -> Option<RecordReceiver> {
        self.input_monitor_receiver.take()
    }

    /// 把输入监听交接面装进运行时（T-FIX-2005449）。
    pub fn attach_input_monitor_handover(
        &mut self,
        consumer: InputMonitorHandoverConsumer,
        retire: InputMonitorRetireProducer,
    ) {
        self.input_monitor_handover = Some(consumer);
        self.input_monitor_retire = Some(retire);
    }

    /// 把输入监听交接件从运行时取回来（换代时宿主用；`None` ⇒ 没装过交接面）。
    pub fn take_input_monitor_handover(&mut self) -> Option<InputMonitorHandoverCarry> {
        if self.input_monitor_handover.is_none() || self.input_monitor_retire.is_none() {
            return None;
        }
        Some(InputMonitorHandoverCarry {
            consumer: self
                .input_monitor_handover
                .take()
                .expect("上面已判交接面在场"),
            retire: self
                .input_monitor_retire
                .take()
                .expect("上面已判退役面在场"),
            staged: self.input_monitor_staged.take(),
            pending_retire: self.input_monitor_pending_retire.take(),
        })
    }

    /// 输入监听交接的累计计数（控制面读口；设备腿上读镜像里的同一份数）。
    #[must_use]
    pub const fn input_monitor_handover_stats(&self) -> InputMonitorHandoverStats {
        self.input_monitor_handover_stats
    }

    /// 输入监听交接：把控制面投递的新接收端在量子边界装进运行时（T-FIX-2005449）。
    fn install_pending_input_monitor_receivers(&mut self) {
        if self.input_monitor_handover.is_none() {
            return;
        }
        if let Some(old) = self.input_monitor_pending_retire.take()
            && !self.try_retire_input_monitor_receiver(old)
        {
            return;
        }
        for _ in 0..4 {
            let Some(rx) = self
                .input_monitor_handover
                .as_mut()
                .and_then(InputMonitorHandoverConsumer::take)
            else {
                break;
            };
            if let Some(mut prev) = self.input_monitor_staged.replace(rx) {
                let stale = discard_input_monitor(&mut prev);
                self.input_monitor_handover_stats.stale_frames_discarded = self
                    .input_monitor_handover_stats
                    .stale_frames_discarded
                    .saturating_add(stale as u64);
                if !self.try_retire_input_monitor_receiver(prev) {
                    return;
                }
            }
        }
        if self.input_monitor_pending_retire.is_some() {
            return;
        }
        let new = some_or_return!(self.input_monitor_staged.take());
        if let Some(mut old) = self.input_monitor_receiver.take() {
            let stale = discard_input_monitor(&mut old);
            self.input_monitor_handover_stats.stale_frames_discarded = self
                .input_monitor_handover_stats
                .stale_frames_discarded
                .saturating_add(stale as u64);
            if !self.try_retire_input_monitor_receiver(old) {
                self.input_monitor_staged = Some(new);
                return;
            }
        }
        self.input_monitor_receiver = Some(new);
        self.input_monitor_handover_stats.installed = self
            .input_monitor_handover_stats
            .installed
            .saturating_add(1);
    }

    /// 把一份旧接收端推进退役环；环满（或没接退役通道）⇒ 暂存进 `pending_retire`、返回 `false`。
    fn try_retire_input_monitor_receiver(&mut self, receiver: RecordReceiver) -> bool {
        match self.input_monitor_retire.as_mut() {
            Some(producer) => match producer.retire(receiver) {
                Ok(()) => {
                    self.input_monitor_handover_stats.retired =
                        self.input_monitor_handover_stats.retired.saturating_add(1);
                    true
                }
                Err(rtrb::PushError::Full(returned)) => {
                    self.input_monitor_pending_retire = Some(returned);
                    false
                }
            },
            None => {
                self.input_monitor_pending_retire = Some(receiver);
                false
            }
        }
    }

    /// 当前是否有排队的场景启动。
    #[must_use]
    pub const fn has_pending_scene_launch(&self) -> bool {
        self.pending_launch.is_some()
    }

    /// ⭐ 累计**真的生效**过的场景启动次数。
    #[must_use]
    pub const fn scene_launches_applied(&self) -> u64 {
        self.scene_launches_applied
    }

    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：最近一次场景启动应用的**整行槽位数**
    #[must_use]
    pub const fn scene_slots_applied(&self) -> u64 {
        self.scene_slots_applied
    }

    /// ⭐ T-FIX-2004761：最近一次场景启动的 id（未启动过 ⇒ `None`；取消不重置）。
    #[must_use]
    pub const fn active_scene_id(&self) -> Option<yeban_model::EntityId> {
        self.active_scene_id
    }

    /// ⭐ T-FIX-2004761：最近一次场景启动的整行槽位（轨道 → 摆放；未启动过 ⇒ 空）。
    #[must_use]
    pub fn active_scene_slots(
        &self,
    ) -> std::collections::BTreeMap<yeban_model::EntityId, yeban_model::EntityId> {
        match self.active_scene_id {
            Some(scene_id) => self
                .snapshot
                .held()
                .and_then(|current| current.scene_slots(&scene_id))
                .cloned()
                .unwrap_or_default(),
            None => std::collections::BTreeMap::new(),
        }
    }

    /// ⭐ T-FIX-2012326：当前播放权归属（由 `active_scene_id` 派生；未启动过场景 ⇒
    #[must_use]
    pub fn playback_owner(&self) -> yeban_model::PlaybackOwner {
        match self.active_scene_id {
            Some(scene_id) => yeban_model::PlaybackOwner::SessionScene(scene_id),
            None => yeban_model::PlaybackOwner::Timeline,
        }
    }

    /// ⭐ T-FIX-2012326：累计**真的生效**过的回编曲次数（幂等见证）。
    #[must_use]
    pub const fn handoffs_applied(&self) -> u64 {
        self.handoffs_applied
    }

    /// 结束试听（幂等；不分配）。逐格激发的读数一并清掉（同一根第二分支）。
    pub fn end_audition(&mut self) {
        self.audition_active = false;
        self.clip_launch_active = false;
        self.clip_launch_started = false;
        self.clip_launch_start_transport = false;
        self.clip_launch_end_frame = None;
    }

    /// ⭐ 控制路径：**武装一次逐格片段激发**（与 [`Self::begin_audition`] 共用
    pub fn begin_clip_launch(
        &mut self,
        switch_tick: u64,
        end_tick: u64,
        time_signature: yeban_model::TimeSignature,
        start_transport: bool,
    ) -> Result<(), ClipLaunchRefusal> {
        if self.audition.is_none() {
            return Err(ClipLaunchRefusal::NoBranch);
        }
        if self.audition_active || self.clip_launch_active {
            return Err(ClipLaunchRefusal::Busy);
        }
        let position_frames = self.transport.position_frames();
        let switch_frame = self.transport.frames_for_tick(switch_tick);
        let end_frame = if start_transport {
            switch_frame.saturating_add(self.transport.frames_for_tick(end_tick))
        } else {
            self.transport.frames_for_tick(end_tick)
        };
        if end_frame <= switch_frame {
            return Err(ClipLaunchRefusal::EmptySpan);
        }
        let sample_rate = self
            .snapshot
            .held()
            .map_or(yeban_model::DEFAULT_SAMPLE_RATE_HZ, |snapshot| {
                snapshot.sample_rate()
            });
        if let Some(branch) = self.audition.as_mut() {
            branch.prepare(sample_rate, switch_frame, position_frames);
        }
        self.audition_active = true;
        self.clip_launch_active = true;
        self.clip_launch_started = false;
        self.clip_launch_start_transport = start_transport;
        self.clip_launch_end_frame = Some(end_frame);
        let _ = time_signature; // 边界已由控制面按同一拍号算好；这里只用绝对 tick。
        Ok(())
    }

    /// 逐格激发是否正在进行（宿主/判据读口；⛔ 不是"已排队"）。
    #[must_use]
    pub const fn is_clip_launching(&self) -> bool {
        self.clip_launch_active
    }

    /// 本次逐格激发的结束帧（`None` ＝ 没有进行中的激发）。
    #[must_use]
    pub const fn clip_launch_end_frame(&self) -> Option<u64> {
        self.clip_launch_end_frame
    }

    /// 试听是否已开始。
    #[must_use]
    pub const fn is_auditioning(&self) -> bool {
        self.audition_active
    }

    /// 走带口径：**距下一拍**还有多少帧（与试听是否已开始无关）。
    #[must_use]
    pub fn frames_until_audition_switch(&self) -> u64 {
        self.transport.frames_until_audition_switch()
    }

    /// 本次试听**已存下的**倒计时（`None` ＝ 未挂第二分支）。
    #[must_use]
    pub fn audition_frames_until_switch(&self) -> Option<u64> {
        self.audition
            .as_ref()
            .map(AuditionBranch::frames_until_switch)
    }

    /// 第二分支**真的被渲染过**的块数（`None` ＝ 未挂上）。空闲时必须恒为 `0`。
    #[must_use]
    pub fn audition_blocks_read(&self) -> Option<u64> {
        self.audition.as_ref().map(AuditionBranch::blocks_read)
    }

    /// 本次试听的**绝对切换帧**（`None` ＝ 还没挂第二分支；`0` ＝ 还没开始过）。
    #[must_use]
    pub fn audition_switch_frame(&self) -> Option<u64> {
        self.audition.as_ref().map(AuditionBranch::switch_frame)
    }

    /// 第二分支当前持有的快照修订号（`None` ＝ 未挂上）。
    #[must_use]
    pub fn audition_held_revision(&self) -> Option<u64> {
        self.audition
            .as_ref()
            .and_then(AuditionBranch::held_revision)
    }

    /// 累计统计的**跨线程只读镜像**（构造期建好；`Arc` 的一份克隆）。
    #[must_use]
    pub fn stats_mirror(&self) -> Arc<EngineStatsMirror> {
        Arc::clone(&self.stats_mirror)
    }

    /// 处理一个（可能是任意长度的）输出缓冲：按 [`DEFAULT_BLOCK_FRAMES`] 切成整量子。
    pub fn process_quantum(&mut self, output: &mut [f32], channels: u16) {
        let started = std::time::Instant::now();
        self.arm_fpu_once();
        self.install_pending_input_monitor_receivers();
        let channels = usize::from(channels.max(1));
        let total_frames = output.len() / channels;
        let mut offset = 0usize;
        while offset < total_frames {
            let frames = (total_frames - offset).min(DEFAULT_BLOCK_FRAMES);
            self.render_block(frames);
            let (left, right) = self.block.stereo_mut();
            let n = frames.min(left.len());
            self.band_solo
                .process_in_place(&mut left[..n], &mut right[..n]);
            if !self.monitor_bypass {
                let (mon_enabled, mon_armed, mon_gain, mon_lost) = self.input_monitor.snapshot();
                if let Some(receiver) = self.input_monitor_receiver.as_mut() {
                    if mon_enabled && mon_armed && !mon_lost {
                        let smoother = self.monitor_smoothers.input_gain_smoother(mon_gain);
                        let _ = drain_input_monitor_smoothed(
                            receiver,
                            &mut left[..n],
                            &mut right[..n],
                            n,
                            smoother,
                        );
                    } else {
                        let _ = discard_input_monitor(receiver);
                    }
                }
                let (bus, bus_gain, bus_mute) = self.monitor.snapshot_bus();
                let (dim, mono, side) = self.monitor.snapshot();
                self.monitor_smoothers.apply(
                    &mut left[..n],
                    &mut right[..n],
                    bus,
                    bus_gain,
                    bus_mute,
                    dim,
                    mono,
                    side,
                );
            }
            if channels == 2 {
                for (frame, pair) in output[offset * 2..(offset + n) * 2]
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    pair[0] = left[frame];
                    pair[1] = right[frame];
                }
            } else if channels == 1 {
                for frame in 0..frames {
                    let left_s = self.block.get(0, frame).unwrap_or(0.0);
                    let right_s = self.block.get(1, frame).unwrap_or(0.0);
                    output[offset + frame] = (left_s + right_s) * 0.5;
                }
            } else {
                for frame in 0..frames {
                    let base = (offset + frame) * channels;
                    for channel in 0..channels {
                        let sample = self.block.get(channel, frame).unwrap_or(0.0);
                        output[base + channel] = sample;
                    }
                }
            }
            offset += frames;
        }
        let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.record_callback_time(elapsed_ns, total_frames);
        let stats = self.stats();
        self.stats_mirror.publish(&stats);
    }

    /// **记录一次音频回调时间戳跳跃**（设备腿的数据回调线程调用）。
    pub fn record_callback_gap(&mut self, gap_frames: u64) {
        if gap_frames == 0 {
            return;
        }
        self.xrun_count = self.xrun_count.saturating_add(1);
        if gap_frames > self.max_gap_frames {
            self.max_gap_frames = gap_frames;
        }
    }

    /// **记录一次音频回调的执行耗时**（T-FIX-2012351；`process_quantum` 出口调用）。
    pub fn record_callback_time(&mut self, elapsed_ns: u64, frames: usize) {
        self.callback_time
            .record(elapsed_ns, frames, self.armed_sample_rate);
    }

    /// 音频回调执行耗时直方图的当前快照（`Copy`；诊断/判据用）。
    #[must_use]
    pub fn callback_time_histogram(&self) -> CallbackTimeHistogram {
        self.callback_time
    }

    /// 每个回调线程**一次**：开启 FTZ/DAZ。
    fn arm_fpu_once(&mut self) {
        if !self.ftz_ready {
            self.ftz = Some(fpu::enable_ftz_daz());
            self.ftz_ready = true;
        }
    }

    /// 渲染一个量子（**实时路径**：零分配、零锁、零 I/O）。
    fn render_block(&mut self, frames: usize) {
        rt_probe::quantum_enter();
        let Self {
            snapshot,
            audition,
            audition_active,
            clip_launch_active,
            clip_launch_started,
            clip_launch_start_transport,
            clip_launch_end_frame,
            events,
            control_change,
            meters,
            block,
            band_solo,
            scratch_events,
            scratch_meters,
            track_scratch,
            track_scratch_r,
            rt_pool,
            parallel_scratch_l,
            parallel_scratch_r,
            routing_buses,
            node_stash,
            bank,
            synth,
            transport,
            transport_mirror,
            limiter,
            limiter_was_enabled,
            limiter_gain_reductions,
            limiter_max_reduction,
            limiter_current_reduction,
            armed_strips,
            armed_insert_slots,
            insert_gain_reductions,
            insert_max_reduction_db,
            insert_current_reduction_db,
            insert_detector_level_db,
            insert_strip_frames,
            insert_strip_capacity_drops,
            reverb_pool,
            armed_reverbs,
            armed_reverb_slots,
            armed_reverb_sample_rate,
            reverb_scratch,
            insert_reverb_frames,
            insert_reverb_rate_rejects,
            insert_reverb_capacity_drops,
            tape_pool,
            armed_tapes,
            armed_tape_slots,
            clipper_pool,
            armed_clippers,
            armed_clipper_slots,
            amp_cab_pool,
            armed_amp_cabs,
            armed_amp_cab_slots,
            multiband_pool,
            armed_multibands,
            armed_multiband_slots,
            deesser_pool,
            armed_deessers,
            armed_deesser_slots,
            vocal_rider_pool,
            armed_vocal_riders,
            armed_vocal_rider_slots,
            vocal_shifter_pool,
            armed_vocal_shifters,
            armed_vocal_shifter_slots,
            gate_pool,
            armed_gates,
            armed_gate_slots,
            limiter_pool,
            armed_limiters,
            armed_limiter_slots,
            transient_pool,
            armed_transients,
            armed_transient_slots,
            armed_transient_params,
            crusher_pool,
            armed_crushers,
            armed_crusher_slots,
            armed_crusher_params,
            comb_pool,
            armed_combs,
            armed_comb_slots,
            armed_comb_params,
            noise_pool,
            armed_noises,
            armed_noise_slots,
            armed_noise_params,
            armed_tape_sample_rate,
            tape_io,
            tape_upsampled,
            tape_scratch,
            insert_tape_frames,
            insert_tape_capacity_drops,
            sample_delay_pool,
            armed_sample_delays,
            armed_sample_delay_slots,
            sample_delay_capacity,
            insert_sample_delay_frames,
            insert_sample_delay_capacity_rejects,
            insert_sample_delay_capacity_drops,
            conv_pool,
            armed_convs,
            armed_conv_slots,
            armed_conv_ir_hashes,
            armed_conv_sample_rate,
            conv_scratch,
            insert_convolution_frames,
            insert_convolution_rejects,
            insert_convolution_capacity_drops,
            delay_pool,
            armed_delays,
            armed_delay_slots,
            armed_delay_sample_rate,
            armed_delay_params,
            delay_scratch,
            modulation_pool,
            armed_modulations,
            armed_modulation_slots,
            insert_delay_frames,
            insert_delay_rate_rejects,
            insert_delay_capacity_drops,
            master_insert_frames,
            armed_lane_strips,
            armed_lane_slots,
            lane_reverb_pool,
            armed_lane_reverbs,
            lane_sample_delay_pool,
            armed_lane_sample_delays,
            lane_conv_pool,
            armed_lane_convs,
            armed_lane_conv_ir_hashes,
            lane_tape_pool,
            armed_lane_tapes,
            lane_delay_pool,
            armed_lane_delays,
            armed_lane_delay_params,
            lane_modulation_pool,
            armed_lane_modulations,
            lane_clipper_pool,
            armed_lane_clippers,
            lane_amp_cab_pool,
            armed_lane_amp_cabs,
            lane_multiband_pool,
            armed_lane_multibands,
            lane_deesser_pool,
            armed_lane_deessers,
            lane_vocal_rider_pool,
            armed_lane_vocal_riders,
            lane_vocal_shifter_pool,
            armed_lane_vocal_shifters,
            lane_gate_pool,
            armed_lane_gates,
            armed_track_stage_orders,
            armed_track_stage_order_slots,
            armed_lane_stage_orders,
            lane_limiter_pool,
            armed_lane_limiters,
            lane_transient_pool,
            armed_lane_transients,
            armed_lane_transient_params,
            lane_crusher_pool,
            armed_lane_crushers,
            armed_lane_crusher_params,
            lane_comb_pool,
            armed_lane_combs,
            armed_lane_comb_params,
            lane_noise_pool,
            armed_lane_noises,
            armed_lane_noise_params,
            lane_active_tracks,
            lane_active_track_count,
            lane_scratch,
            lane_scratch_r,
            lane_key_taps_l,
            lane_key_taps_r,
            lane_key_tap_filled,
            lane_key_edges_declared,
            lane_key_edges_evaluated,
            lane_key_edges_unevaluated,
            lane_group_capacity_drops,
            insert_lane_multi_device_drops,
            lane_choke_fallbacks,
            lane_bus_fallbacks,
            lane_group_drops_seen,
            lane_insert_frames,
            params,
            armed_master,
            armed_pan_gains,
            armed_pan_slots,
            armed_pan_l,
            armed_pan_r,
            armed_pan_armed,
            pan_automation_frames,
            stereo_track_frames,
            bus_insert_frames,
            pan_automation_value_rejects,
            pan_automation_resets,
            armed_sends,
            armed_send_slots,
            armed_send_gain,
            armed_send_armed,
            armed_send_replay,
            send_advanced,
            send_automation_frames,
            send_automation_value_rejects,
            send_automation_resets,
            send_capacity_drops,
            strip_output_gain_events,
            strip_output_gain_value_rejects,
            pdc,
            edge_pdc,
            lane_pdc,
            pdc_unarmed_nodes,
            pdc_edge_unarmed_edges,
            pdc_edge_clamped_frames,
            pdc_clamped_frames,
            lane_pdc_unarmed_groups,
            lane_pdc_clamped_frames,
            phase_bank,
            phase_unarmed_nodes,
            phase_clamped_frames,
            pdc_alignment_frames,
            engine_output_latency_frames,
            armed_revision,
            armed_master_gain,
            armed_master_pan_left,
            armed_master_pan_right,
            armed_master_pan_l,
            armed_master_pan_r,
            armed_master_pan_armed,
            master_pan_automation_frames,
            master_pan_automation_value_rejects,
            armed_metronome_enabled,
            armed_metronome_ticks_per_beat,
            armed_metronome_beats_per_bar,
            armed_metronome_grid_digest,
            metronome,
            armed_scheduled_notes,
            armed_note_schedule_drops,
            quanta,
            events_applied,
            note_steals,
            orphan_note_offs,
            event_bulk_pops,
            meter_frames,
            meter_bulk_publishes,
            meter_capacity_drops,
            pending_launch,
            scene_launches_applied,
            active_scene_id,
            scene_slots_applied,
            pending_handoff,
            handoffs_applied,
            key_taps,
            key_taps_r,
            key_tap_filled,
            ..
        } = self;

        let current_snapshot = snapshot.begin_block();
        let mut early_armed = false;
        if !synth.has_armed_tracks()
            && let Some(current) = current_snapshot
        {
            let master = current.master();
            synth.begin_snapshot(
                current.sample_rate(),
                current.tracks().keys().filter(|id| **id != master),
                current.tones().iter().filter(|(id, _)| **id != master),
                current.drums().iter().filter(|(id, _)| **id != master),
            );
            synth.align_cursors(cursor_schedules(current, master));
            synth.set_track_gain_scales(current);
            synth.arm_lane_from_snapshot(current);
            early_armed = true;
        }

        *quanta = quanta.wrapping_add(1);
        let quantum = *quanta;

        let mut applied = 0usize;
        let mut pedal_transition: Option<bool> = None;
        let mut cc_crossings: [(Option<EntityId>, u8, u8, u8); 8] = [(None, 0, 0, 0); 8];
        let mut cc_crossing_count = 0usize;
        let mut seeked = false;
        let mut event_idx = 0usize;
        let mut post_seek_start = 0usize;
        let drained = events.drain_with(scratch_events, |event| {
            let current_idx = event_idx;
            event_idx += 1;
            if !event.is_idle() {
                applied += 1;
            }
            if let EngineEvent::SetParam { target, value } = event {
                let pan_index =
                    if target.slot == TRACK_PAN_LEFT_SLOT || target.slot == TRACK_PAN_RIGHT_SLOT {
                        armed_pan_gains[..*armed_pan_slots]
                            .iter()
                            .position(|(id, _, _)| *id == target.entity)
                    } else {
                        None
                    };
                let master_pan = (target.slot == MASTER_PAN_LEFT_SLOT
                    || target.slot == MASTER_PAN_RIGHT_SLOT)
                    && target.entity == *armed_master;
                let send_index = if target.slot == SEND_GAIN_SLOT {
                    armed_sends[..*armed_send_slots]
                        .iter()
                        .position(|(id, _)| *id == target.entity)
                } else {
                    None
                };
                let strip_index = if target.slot == STRIP_OUTPUT_GAIN_SLOT {
                    armed_strips[..*armed_insert_slots]
                        .iter()
                        .position(|(id, strip)| *id == target.entity && strip.is_some())
                } else {
                    None
                };
                if let Some(index) = pan_index {
                    if !value.is_finite() || value < 0.0 {
                        *pan_automation_value_rejects =
                            pan_automation_value_rejects.wrapping_add(1);
                    } else {
                        if target.slot == TRACK_PAN_LEFT_SLOT {
                            armed_pan_l[index].set_target(value);
                        } else {
                            armed_pan_r[index].set_target(value);
                        }
                        armed_pan_armed[index] = true;
                    }
                } else if master_pan {
                    if !value.is_finite() || value < 0.0 {
                        *master_pan_automation_value_rejects =
                            master_pan_automation_value_rejects.wrapping_add(1);
                    } else {
                        if target.slot == MASTER_PAN_LEFT_SLOT {
                            armed_master_pan_l.set_target(value);
                        } else {
                            armed_master_pan_r.set_target(value);
                        }
                        *armed_master_pan_armed = true;
                    }
                } else if let Some(index) = send_index {
                    if !value.is_finite() || value < 0.0 {
                        *send_automation_value_rejects =
                            send_automation_value_rejects.wrapping_add(1);
                    } else {
                        armed_send_gain[index].set_target(value);
                        armed_send_armed[index] = true;
                    }
                } else if let Some(index) = strip_index {
                    if !value.is_finite() || value < 0.0 {
                        *strip_output_gain_value_rejects =
                            strip_output_gain_value_rejects.wrapping_add(1);
                    } else if let Some((_, Some(strip))) = armed_strips.get_mut(index) {
                        strip.set_output_gain(value);
                        *strip_output_gain_events = strip_output_gain_events.wrapping_add(1);
                    } else {
                        let _ = params.accept(target, value, *armed_master);
                    }
                } else if let Some(field) = decode_strip_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_strips[..*armed_insert_slots], target.entity)
                        {
                            if let Some((_, Some(strip))) = armed_strips.get_mut(idx) {
                                let mut p = strip.params();
                                field.store(&mut p, value);
                                strip.set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_reverb_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_reverbs[..*armed_reverb_slots], target.entity)
                        {
                            if armed_reverbs[idx].1 {
                                let mut p = reverb_pool[idx].params();
                                field.store(&mut p, value);
                                reverb_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_conv_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_convs[..*armed_conv_slots], target.entity)
                        {
                            if armed_convs[idx].1 {
                                let mut p = conv_pool[idx].params();
                                field.store(&mut p, value);
                                conv_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_delay_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_delays[..*armed_delay_slots], target.entity)
                        {
                            if armed_delays[idx].1 {
                                let p = &mut armed_delay_params[idx];
                                let clean = field.sanitise(value);
                                match field {
                                    yeban_dsp::device_param::DelayField::TimeS => {
                                        p.time_s = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Feedback => {
                                        p.feedback = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Mix => {
                                        p.mix = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Damp => {
                                        p.damp = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::PingPong => {
                                        p.ping_pong = clean >= 0.5;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                } else if let Some(field) = decode_mod_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_modulations[..*armed_modulation_slots],
                            target.entity,
                        ) {
                            if armed_modulations[idx].1 {
                                let mut p = modulation_pool[idx].params();
                                field.store(&mut p, value);
                                modulation_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_sample_delay_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_sample_delays[..*armed_sample_delay_slots],
                            target.entity,
                        ) {
                            if armed_sample_delays[idx].1 {
                                let mut p = sample_delay_pool[idx].params();
                                field.store(&mut p, value);
                                sample_delay_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_tape_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_tapes[..*armed_tape_slots], target.entity)
                        {
                            if armed_tapes[idx].1 {
                                let mut p = tape_pool[idx].params();
                                field.store(&mut p, value);
                                tape_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_clipper_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_clippers[..*armed_clipper_slots], target.entity)
                        {
                            if armed_clippers[idx].1 {
                                let mut p = clipper_pool[idx].params();
                                field.store(&mut p, value);
                                clipper_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_gate_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_gates[..*armed_gate_slots], target.entity)
                        {
                            if armed_gates[idx].1 {
                                let mut p = *gate_pool[idx].params();
                                field.store(&mut p, value);
                                gate_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_amp_cab_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_amp_cabs[..*armed_amp_cab_slots], target.entity)
                        {
                            if armed_amp_cabs[idx].1 {
                                let mut p = amp_cab_pool[idx].params();
                                field.store(&mut p, value);
                                amp_cab_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_multiband_comp_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_multibands[..*armed_multiband_slots],
                            target.entity,
                        ) {
                            if armed_multibands[idx].1 {
                                let mut p = multiband_pool[idx].params();
                                field.store(&mut p, value);
                                multiband_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_deesser_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_deessers[..*armed_deesser_slots], target.entity)
                        {
                            if armed_deessers[idx].1 {
                                let mut p = deesser_pool[idx].params();
                                field.store(&mut p, value);
                                deesser_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_vocal_rider_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_vocal_riders[..*armed_vocal_rider_slots],
                            target.entity,
                        ) {
                            if armed_vocal_riders[idx].1 {
                                let mut p = vocal_rider_pool[idx].params();
                                field.store(&mut p, value);
                                vocal_rider_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_vocal_shifter_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_vocal_shifters[..*armed_vocal_shifter_slots],
                            target.entity,
                        ) {
                            if armed_vocal_shifters[idx].1 {
                                let mut p = vocal_shifter_pool[idx].params();
                                field.store(&mut p, value);
                                vocal_shifter_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(cc) = decode_midi_cc(target.slot) {
                    let sfz = current_snapshot.and_then(|snap| {
                        snap.sfz().get(&target.entity).map(|plan| plan.prepared())
                    });
                    let _ = synth.set_track_cc(target.entity, cc, value, sfz);
                } else {
                    let _ = params.accept(target, value, *armed_master);
                }
            }
            if let EngineEvent::Transport { command } = event {
                if matches!(
                    command,
                    crate::ring::TransportCommand::Stop | crate::ring::TransportCommand::Pause
                ) {
                    *pending_launch = None;
                    *pending_handoff = None;
                }
                if matches!(command, crate::ring::TransportCommand::Stop) {
                    *audition_active = false;
                    *clip_launch_active = false;
                    *clip_launch_started = false;
                    *clip_launch_start_transport = false;
                    *clip_launch_end_frame = None;
                }
                if let crate::ring::TransportCommand::HandoffToTimeline { at_tick } = command {
                    arm_or_apply_handoff(
                        transport,
                        pending_handoff,
                        active_scene_id,
                        handoffs_applied,
                        at_tick,
                    );
                }
                let tempo_points = current_snapshot
                    .and_then(|current| current.tempo_points())
                    .unwrap_or(&[]);
                if let TransportEffect::Seeked { frames, .. } =
                    transport.apply_with_tempo(command, tempo_points)
                {
                    synth.seek(frames);
                    post_seek_start = current_idx + 1;
                    seeked = true;
                    metronome.request_resync(transport.position_ticks());
                }
            }
            if let EngineEvent::MpeExpression {
                track,
                channel,
                pitch_bend_semitones,
                pressure,
                slide,
            } = event
            {
                let _ =
                    synth.set_mpe_expression(track, channel, pitch_bend_semitones, pressure, slide);
            }
            if let EngineEvent::PitchBend { track, wheel } = event {
                synth.set_live_pitch_bend(track, wheel);
            }
            if let EngineEvent::ControlChange { controller, value } = event {
                let global_cc = control_change.global();
                let pedal_before = if controller & 0x7F == 64 {
                    global_cc.is_received(64) && global_cc.value(64) >= 64
                } else {
                    false
                };
                let cc_old = if global_cc.is_received(controller & 0x7F) {
                    global_cc.value(controller & 0x7F)
                } else {
                    0
                };
                let _ = control_change.apply_global(controller, value);
                let cc_new = value & 0x7F;
                if cc_old != cc_new && cc_crossing_count < cc_crossings.len() {
                    cc_crossings[cc_crossing_count] = (None, controller & 0x7F, cc_old, cc_new);
                    cc_crossing_count += 1;
                }
                if controller & 0x7F == 64 {
                    let pedal_after = (value & 0x7F) >= 64;
                    if pedal_before != pedal_after {
                        pedal_transition = Some(pedal_after);
                    }
                }
            }
            if let EngineEvent::TrackControlChange {
                track,
                controller,
                value,
            } = event
            {
                let cc_old = control_change
                    .received_for(track, controller & 0x7F)
                    .unwrap_or(0);
                let _ = control_change.apply_track(track, controller, value);
                let cc_new = value & 0x7F;
                if cc_old != cc_new && cc_crossing_count < cc_crossings.len() {
                    cc_crossings[cc_crossing_count] =
                        (Some(track), controller & 0x7F, cc_old, cc_new);
                    cc_crossing_count += 1;
                }
            }
            if let EngineEvent::SceneLaunch {
                scene_id,
                tempo_bpm,
                quantization,
                time_signature,
            } = event
            {
                let bar_grid = current_snapshot.and_then(|snapshot| snapshot.bar_grid());
                arm_scene_launch(
                    transport,
                    pending_launch,
                    scene_id,
                    tempo_bpm,
                    quantization,
                    time_signature,
                    bar_grid,
                );
            }
            if let EngineEvent::BandSolo { band } = event {
                band_solo.set_band(band.map(usize::from));
            }
            if let EngineEvent::ClipLaunch {
                switch_tick,
                end_tick,
                time_signature: _,
                start_transport,
            } = event
            {
                let position_frames = transport.position_frames();
                let switch_frame = transport.frames_for_tick(switch_tick);
                let end_frame = if start_transport {
                    switch_frame.saturating_add(transport.frames_for_tick(end_tick))
                } else {
                    transport.frames_for_tick(end_tick)
                };
                if end_frame > switch_frame && !*audition_active {
                    if let Some(branch) = audition.as_mut() {
                        branch.prepare(
                            current_snapshot
                                .map_or(yeban_model::DEFAULT_SAMPLE_RATE_HZ, |snapshot| {
                                    snapshot.sample_rate()
                                }),
                            switch_frame,
                            position_frames,
                        );
                    }
                    *audition_active = true;
                    *clip_launch_active = true;
                    *clip_launch_started = false;
                    *clip_launch_start_transport = start_transport;
                    *clip_launch_end_frame = Some(end_frame);
                }
            }
        });
        *event_bulk_pops = event_bulk_pops.wrapping_add(1);
        *events_applied = events_applied.wrapping_add(applied as u64);

        let mut produced = 0usize;
        if let Some(current) = current_snapshot {
            let master = current.master();

            if let Some(down) = pedal_transition {
                for (track, plan) in current.sfz() {
                    synth.set_sustain_pedal(*track, down, Some(plan.prepared()));
                }
                for track in current.tracks().keys() {
                    synth.set_sustain_pedal(*track, down, None);
                }
            }

            if seeked {
                synth.realign_cursors(cursor_schedules(current, master));
                synth.realign_group_cursors(current.lane_group_schedules());
            }

            let revision = current.revision();
            if *armed_revision != Some(revision) {
                let quanta_per_second = current.sample_rate() as f32 / DEFAULT_BLOCK_FRAMES as f32;
                bank.set_quanta_per_second(quanta_per_second);
                bank.set_sample_rate(current.sample_rate() as f32);
                self.armed_quanta_per_second = Some(quanta_per_second);
                self.armed_sample_rate = current.sample_rate();
                *armed_revision = Some(revision);

                control_change.retain_tracks(|id| current.tracks().contains_key(&id));
                for (&track_id, plan) in current.sfz() {
                    let seeds = plan.prepared().cc_seeds();
                    if seeds.is_empty() {
                        continue;
                    }
                    seeds.for_each(|cc, value| {
                        let _ = control_change.seed_track(track_id, cc, value);
                    });
                }

                params.set_sample_rate(current.sample_rate() as f32);
                band_solo.set_sample_rate(current.sample_rate() as f32);
                *armed_master = master;

                if !early_armed {
                    synth.begin_snapshot(
                        current.sample_rate(),
                        current.tracks().keys().filter(|id| **id != master),
                        current.tones().iter().filter(|(id, _)| **id != master),
                        current.drums().iter().filter(|(id, _)| **id != master),
                    );
                    synth.align_cursors(cursor_schedules(current, master));
                    synth.set_track_gain_scales(current);
                    synth.arm_lane_from_snapshot(current);
                }
                transport.arm_with_tempo(
                    current.sample_rate(),
                    current.bpm(),
                    current.tempo_points(),
                );
                *armed_scheduled_notes = current.scheduled_notes() as u64;
                *armed_note_schedule_drops = current.note_schedule_drops();

                let shortfall = pdc.rearm(current.pdc());
                *pdc_unarmed_nodes = pdc_unarmed_nodes.wrapping_add(shortfall.unarmed_nodes as u64);
                *pdc_clamped_frames = pdc_clamped_frames.wrapping_add(shortfall.clamped_frames);
                let edge_shortfall = edge_pdc.rearm(current.pdc());
                let lane_shortfall = lane_pdc.rearm_from_snapshot(current);
                *lane_pdc_unarmed_groups =
                    lane_pdc_unarmed_groups.wrapping_add(lane_shortfall.unarmed_nodes as u64);
                *lane_pdc_clamped_frames =
                    lane_pdc_clamped_frames.wrapping_add(lane_shortfall.clamped_frames);
                *pdc_edge_unarmed_edges =
                    pdc_edge_unarmed_edges.wrapping_add(edge_shortfall.unarmed_nodes as u64);
                *pdc_edge_clamped_frames =
                    pdc_edge_clamped_frames.wrapping_add(edge_shortfall.clamped_frames);

                {
                    let mut phases: [(EntityId, i32, bool); PDC_SLOTS] =
                        [(EntityId::default(), 0, false); PDC_SLOTS];
                    let mut phase_count = 0usize;
                    let mut phase_overflow = 0usize;
                    let mut min_delay = 0i32;
                    for (id, params) in current.tracks() {
                        if *id == master {
                            continue;
                        }
                        min_delay = min_delay.min(params.delay_samples());
                    }
                    for (id, params) in current.tracks() {
                        if *id == master {
                            continue;
                        }
                        let delay = params.delay_samples();
                        let invert = params.invert_polarity();
                        if delay == 0 && !invert && min_delay == 0 {
                            continue;
                        }
                        if phase_count >= PDC_SLOTS {
                            phase_overflow += 1;
                            continue;
                        }
                        phases[phase_count] = (*id, delay, invert);
                        phase_count += 1;
                    }
                    let shortfall = phase_bank.rearm(&phases[..phase_count]);
                    *phase_unarmed_nodes = phase_unarmed_nodes
                        .wrapping_add(shortfall.unarmed_nodes as u64)
                        .wrapping_add(phase_overflow as u64);
                    *phase_clamped_frames =
                        phase_clamped_frames.wrapping_add(shortfall.clamped_frames);
                }

                *pdc_alignment_frames = current.pdc().total_latency();
                *engine_output_latency_frames = current.pdc().output_latency();

                let limiter_enabled = current.limiter_enabled();
                if limiter_enabled != *limiter_was_enabled {
                    limiter.reset();
                    *limiter_was_enabled = limiter_enabled;
                }

                self.armed_pan_law = current.pan_law();
                *armed_pan_slots = 0;
                let pan_sample_rate = current.sample_rate() as f32;
                for (id, params) in current.tracks() {
                    if *id == master || *armed_pan_slots >= MAX_TRACK_SLOTS {
                        continue;
                    }
                    let (gain_l, gain_r) = params.pan_gains(self.armed_pan_law);
                    let slot = *armed_pan_slots;
                    if armed_pan_gains[slot].0 != *id {
                        if armed_pan_armed[slot] {
                            *pan_automation_resets = pan_automation_resets.wrapping_add(1);
                        }
                        armed_pan_armed[slot] = false;
                    }
                    armed_pan_gains[slot] = (*id, gain_l, gain_r);
                    armed_pan_l[slot].set_sample_rate(pan_sample_rate);
                    armed_pan_r[slot].set_sample_rate(pan_sample_rate);
                    if !armed_pan_armed[slot] {
                        armed_pan_l[slot].snap_to(gain_l);
                        armed_pan_r[slot].snap_to(gain_r);
                    }
                    *armed_pan_slots += 1;
                }

                *armed_send_slots = 0;
                let send_sample_rate = current.sample_rate() as f32;
                let send_routing = current.routing();
                for node in send_routing.slots() {
                    for route in send_routing.routes(node) {
                        let Some(edge) = route.edge() else {
                            continue;
                        };
                        if *armed_send_slots >= SEND_SLOTS {
                            *send_capacity_drops = send_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_send_slots;
                        let static_gain = route.gain();
                        if armed_sends[slot].0 != edge {
                            if armed_send_armed[slot] {
                                *send_automation_resets = send_automation_resets.wrapping_add(1);
                            }
                            armed_send_armed[slot] = false;
                        }
                        armed_sends[slot] = (edge, static_gain);
                        armed_send_gain[slot].set_sample_rate(send_sample_rate);
                        if !armed_send_armed[slot] {
                            armed_send_gain[slot].snap_to(static_gain);
                        }
                        *armed_send_slots += 1;
                    }
                }

                *armed_master_gain = current.master_gain();
                *armed_master_pan_left = current.master_pan_left();
                *armed_master_pan_right = current.master_pan_right();
                armed_master_pan_l.set_sample_rate(current.sample_rate() as f32);
                armed_master_pan_r.set_sample_rate(current.sample_rate() as f32);
                if !*armed_master_pan_armed {
                    armed_master_pan_l.snap_to(current.master_pan_left());
                    armed_master_pan_r.snap_to(current.master_pan_right());
                }

                *armed_insert_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.strip().iter().copied() {
                        if *armed_insert_slots >= PDC_SLOTS && *id != master {
                            *insert_strip_capacity_drops =
                                insert_strip_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_insert_slots;
                        let sample_rate = current.sample_rate() as f32;
                        match &mut armed_strips[slot] {
                            (existing, Some(strip)) if *existing == *id => {
                                strip.set_params(params);
                                strip.set_sample_rate(sample_rate);
                            }
                            entry => {
                                *entry = (*id, Some(ChannelStrip::new(params, sample_rate)));
                            }
                        }
                        *armed_insert_slots += 1;
                    }
                }

                *armed_modulation_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.modulation().iter().copied() {
                        if *armed_modulation_slots >= PDC_SLOTS && *id != master {
                            *insert_strip_capacity_drops =
                                insert_strip_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_modulation_slots;
                        let (existing, was_armed) = armed_modulations[slot];
                        if existing == *id && was_armed {
                            modulation_pool[slot].set_sample_rate(current.sample_rate() as f32);
                            modulation_pool[slot].set_params(params);
                        } else {
                            modulation_pool[slot].reset();
                            modulation_pool[slot].set_sample_rate(current.sample_rate() as f32);
                            modulation_pool[slot].set_params(params);
                            armed_modulations[slot] = (*id, true);
                        }
                        *armed_modulation_slots += 1;
                    }
                }

                *armed_reverb_slots = 0;
                if current.sample_rate() == *armed_reverb_sample_rate {
                    for (id, insert) in master_last(current) {
                        for params in insert.reverb().iter().copied() {
                            if *armed_reverb_slots >= PDC_SLOTS && *id != master {
                                *insert_reverb_capacity_drops =
                                    insert_reverb_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_reverb_slots;
                            let sample_rate = current.sample_rate() as f32;
                            let (existing, was_armed) = armed_reverbs[slot];
                            if existing == *id && was_armed {
                                reverb_pool[slot].set_params(params);
                            } else {
                                reverb_pool[slot].set_sample_rate(sample_rate);
                                reverb_pool[slot].set_params(params);
                                armed_reverbs[slot] = (*id, true);
                            }
                            *armed_reverb_slots += 1;
                        }
                    }
                } else {
                    *insert_reverb_rate_rejects = insert_reverb_rate_rejects.wrapping_add(1);
                }

                *armed_conv_slots = 0;
                if current.sample_rate() == *armed_conv_sample_rate {
                    for (id, insert) in master_last(current) {
                        for plan in insert.convolution() {
                            if *armed_conv_slots >= PDC_SLOTS && *id != master {
                                *insert_convolution_capacity_drops =
                                    insert_convolution_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_conv_slots;
                            if plan.ir_frames() == 0
                                || plan.ir_frames()
                                    > crate::insert::convolution_ir_capacity_frames(
                                        *armed_conv_sample_rate,
                                    )
                            {
                                *insert_convolution_rejects =
                                    insert_convolution_rejects.wrapping_add(1);
                                continue;
                            }
                            let (existing, was_armed) = armed_convs[slot];
                            if existing == *id
                                && was_armed
                                && armed_conv_ir_hashes[slot] == plan.ir_hash()
                            {
                                conv_pool[slot].set_params(plan.params());
                            } else {
                                let right = plan.ir_r().unwrap_or_else(|| plan.ir());
                                let accepted = conv_pool[slot].set_impulse_response(
                                    plan.ir(),
                                    plan.silence(),
                                    plan.silence(),
                                    right,
                                );
                                if accepted != plan.ir_frames() {
                                    *insert_convolution_rejects =
                                        insert_convolution_rejects.wrapping_add(1);
                                    continue;
                                }
                                conv_pool[slot].set_params(plan.params());
                                armed_convs[slot] = (*id, true);
                                armed_conv_ir_hashes[slot] = plan.ir_hash();
                            }
                            *armed_conv_slots += 1;
                        }
                    }
                } else {
                    let unarmed = current
                        .inserts()
                        .values()
                        .map(|insert| insert.convolution().len())
                        .sum::<usize>() as u64;
                    *insert_convolution_rejects = insert_convolution_rejects.wrapping_add(unarmed);
                }

                *armed_sample_delay_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.sample_delay().iter().copied() {
                        if *armed_sample_delay_slots >= PDC_SLOTS && *id != master {
                            *insert_sample_delay_capacity_drops =
                                insert_sample_delay_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        if params.is_identity() {
                            continue;
                        }
                        if params.delay_samples > *sample_delay_capacity {
                            *insert_sample_delay_capacity_rejects =
                                insert_sample_delay_capacity_rejects.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_sample_delay_slots;
                        let (existing, was_armed) = armed_sample_delays[slot];
                        if existing == *id && was_armed {
                            sample_delay_pool[slot].set_params(params);
                        } else {
                            sample_delay_pool[slot].reset();
                            sample_delay_pool[slot].set_params(params);
                            armed_sample_delays[slot] = (*id, true);
                        }
                        *armed_sample_delay_slots += 1;
                    }
                }

                let tape_rate_changed = current.sample_rate() != *armed_tape_sample_rate;
                *armed_tape_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.saturation().iter().copied() {
                        if *armed_tape_slots >= PDC_SLOTS && *id != master {
                            *insert_tape_capacity_drops =
                                insert_tape_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_tape_slots;
                        let (existing, was_armed) = armed_tapes[slot];
                        if existing == *id && was_armed {
                            if tape_rate_changed {
                                tape_pool[slot].configure(current.sample_rate() as f32);
                            }
                            tape_pool[slot].set_params(params);
                        } else {
                            tape_pool[slot].configure(current.sample_rate() as f32);
                            tape_pool[slot].set_params(params);
                            armed_tapes[slot] = (*id, true);
                        }
                        *armed_tape_slots += 1;
                    }
                }
                *armed_tape_sample_rate = current.sample_rate();

                *armed_clipper_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.clipper().iter().copied() {
                        if *armed_clipper_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_clipper_slots;
                        clipper_pool[slot].set_params(params);
                        armed_clippers[slot] = (*id, true);
                        *armed_clipper_slots += 1;
                    }
                }
                let snap_rate_f32 = current.sample_rate() as f32;
                let prev_amp_cab_slots = *armed_amp_cab_slots;
                *armed_amp_cab_slots = 0;
                for (id, insert) in master_last(current) {
                    for (idx, params) in insert.amp_cab().iter().copied().enumerate() {
                        if *armed_amp_cab_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_amp_cab_slots;
                        let (existing, was_armed) = armed_amp_cabs[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            amp_cab_pool[slot].set_sample_rate(snap_rate_f32);
                            amp_cab_pool[slot].reset();
                        }
                        match insert.amp_cab_ir().get(idx).and_then(|ir| ir.as_ref()) {
                            Some(taps) => {
                                amp_cab_pool[slot].set_custom_cab_ir(taps);
                            }
                            None => {
                                amp_cab_pool[slot].clear_custom_cab_ir();
                            }
                        }
                        amp_cab_pool[slot].set_params(params);
                        armed_amp_cabs[slot] = (*id, true);
                        *armed_amp_cab_slots += 1;
                    }
                }
                for slot in *armed_amp_cab_slots..prev_amp_cab_slots {
                    armed_amp_cabs[slot].1 = false;
                }
                let prev_multiband_slots = *armed_multiband_slots;
                *armed_multiband_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.multiband_comp().iter().copied() {
                        if *armed_multiband_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_multiband_slots;
                        let (existing, was_armed) = armed_multibands[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            multiband_pool[slot].set_sample_rate(snap_rate_f32);
                            multiband_pool[slot].reset();
                        }
                        multiband_pool[slot].set_params(params);
                        armed_multibands[slot] = (*id, true);
                        *armed_multiband_slots += 1;
                    }
                }
                for slot in *armed_multiband_slots..prev_multiband_slots {
                    armed_multibands[slot].1 = false;
                }
                let prev_deesser_slots = *armed_deesser_slots;
                *armed_deesser_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.deesser().iter().copied() {
                        if *armed_deesser_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_deesser_slots;
                        let (existing, was_armed) = armed_deessers[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            deesser_pool[slot].set_sample_rate(snap_rate_f32);
                            deesser_pool[slot].reset();
                        }
                        deesser_pool[slot].set_params(params);
                        armed_deessers[slot] = (*id, true);
                        *armed_deesser_slots += 1;
                    }
                }
                for slot in *armed_deesser_slots..prev_deesser_slots {
                    armed_deessers[slot].1 = false;
                }
                let prev_vocal_rider_slots = *armed_vocal_rider_slots;
                *armed_vocal_rider_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.vocal_rider().iter().copied() {
                        if *armed_vocal_rider_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_vocal_rider_slots;
                        let (existing, was_armed) = armed_vocal_riders[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            vocal_rider_pool[slot].set_sample_rate(snap_rate_f32);
                            vocal_rider_pool[slot].reset();
                        }
                        vocal_rider_pool[slot].set_params(params);
                        armed_vocal_riders[slot] = (*id, true);
                        *armed_vocal_rider_slots += 1;
                    }
                }
                for slot in *armed_vocal_rider_slots..prev_vocal_rider_slots {
                    armed_vocal_riders[slot].1 = false;
                }
                let prev_vocal_shifter_slots = *armed_vocal_shifter_slots;
                *armed_vocal_shifter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.vocal_shifter().iter().copied() {
                        if *armed_vocal_shifter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_vocal_shifter_slots;
                        let (existing, was_armed) = armed_vocal_shifters[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            vocal_shifter_pool[slot].set_sample_rate(snap_rate_f32);
                            vocal_shifter_pool[slot].reset();
                        }
                        vocal_shifter_pool[slot].set_params(params);
                        armed_vocal_shifters[slot] = (*id, true);
                        *armed_vocal_shifter_slots += 1;
                    }
                }
                for slot in *armed_vocal_shifter_slots..prev_vocal_shifter_slots {
                    armed_vocal_shifters[slot].1 = false;
                }
                let prev_gate_slots = *armed_gate_slots;
                *armed_gate_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.gate().iter().copied() {
                        if *armed_gate_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_gate_slots;
                        let (existing, was_armed) = armed_gates[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            gate_pool[slot].set_sample_rate(snap_rate_f32);
                            gate_pool[slot].reset();
                        }
                        gate_pool[slot].set_params(params);
                        armed_gates[slot] = (*id, true);
                        *armed_gate_slots += 1;
                    }
                }
                for slot in *armed_gate_slots..prev_gate_slots {
                    armed_gates[slot].1 = false;
                }
                *armed_limiter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.limiter().iter().copied() {
                        if *armed_limiter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_limiter_slots;
                        let (existing, was_armed) = armed_limiters[slot];
                        if existing != *id || !was_armed {
                            limiter_pool[slot].reset();
                        }
                        limiter_pool[slot].configure(params.config(snap_rate_f32));
                        armed_limiters[slot] = (*id, true);
                        *armed_limiter_slots += 1;
                    }
                }
                *armed_transient_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.transient().iter().copied() {
                        if *armed_transient_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_transient_slots;
                        let (existing, was_armed) = armed_transients[slot];
                        if existing != *id || !was_armed {
                            transient_pool[slot] = TransientShaper::new();
                        }
                        armed_transient_params[slot] = params;
                        armed_transients[slot] = (*id, true);
                        *armed_transient_slots += 1;
                    }
                }
                *armed_crusher_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.crusher().iter().copied() {
                        if *armed_crusher_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_crusher_slots;
                        let (existing, was_armed) = armed_crushers[slot];
                        if existing != *id || !was_armed {
                            crusher_pool[slot] = BitCrusher::new();
                        }
                        armed_crusher_params[slot] = params;
                        armed_crushers[slot] = (*id, true);
                        *armed_crusher_slots += 1;
                    }
                }
                *armed_comb_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.comb().iter().copied() {
                        if *armed_comb_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_comb_slots;
                        let (existing, was_armed) = armed_combs[slot];
                        let sanitised = params.sanitised();
                        if existing != *id || !was_armed {
                            comb_pool[slot][0].reset();
                            comb_pool[slot][1].reset();
                        }
                        comb_pool[slot][0].tune(
                            current.sample_rate() as f32,
                            sanitised.freq_hz,
                            sanitised.resonance,
                        );
                        comb_pool[slot][1].tune(
                            current.sample_rate() as f32,
                            sanitised.freq_hz,
                            sanitised.resonance,
                        );
                        armed_comb_params[slot] = sanitised;
                        armed_combs[slot] = (*id, true);
                        *armed_comb_slots += 1;
                    }
                }
                *armed_noise_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.noise().iter().copied() {
                        if *armed_noise_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_noise_slots;
                        let (existing, was_armed) = armed_noises[slot];
                        if existing != *id || !was_armed {
                            noise_pool[slot].reset();
                            noise_pool[slot].reseed(params.seed_u32());
                        }
                        armed_noise_params[slot] = params;
                        armed_noises[slot] = (*id, true);
                        *armed_noise_slots += 1;
                    }
                }

                *armed_delay_slots = 0;
                if current.sample_rate() == *armed_delay_sample_rate {
                    for (id, insert) in master_last(current) {
                        for params in insert.delay().iter().copied() {
                            if *armed_delay_slots >= PDC_SLOTS && *id != master {
                                *insert_delay_capacity_drops =
                                    insert_delay_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_delay_slots;
                            let (existing, was_armed) = armed_delays[slot];
                            if existing == *id && was_armed {
                                armed_delay_params[slot] = params;
                            } else {
                                delay_pool[slot].reset();
                                armed_delay_params[slot] = params;
                                armed_delays[slot] = (*id, true);
                            }
                            *armed_delay_slots += 1;
                        }
                    }
                } else {
                    *insert_delay_rate_rejects = insert_delay_rate_rejects.wrapping_add(1);
                }

                *armed_track_stage_order_slots = 0;
                for (id, insert) in master_last(current) {
                    if insert.is_empty() {
                        continue;
                    }
                    if *armed_track_stage_order_slots >= PDC_SLOTS && *id != master {
                        continue;
                    }
                    let track = *id;
                    let mut active_stages = CANONICAL_INSERT_STAGES;
                    let mut active_len: u8 = 0;
                    for &stage in insert.stage_order() {
                        let armed = match stage {
                            InsertStage::SampleDelay => armed_sample_delays[track_slot_range(
                                &armed_sample_delays[..*armed_sample_delay_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Noise => armed_noises
                                [track_slot_range(&armed_noises[..*armed_noise_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Strip => armed_strips
                                [track_slot_range(&armed_strips[..*armed_insert_slots], track)]
                            .iter()
                            .any(|(_, s)| s.is_some()),
                            InsertStage::Modulation => armed_modulations[track_slot_range(
                                &armed_modulations[..*armed_modulation_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Transient => armed_transients[track_slot_range(
                                &armed_transients[..*armed_transient_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Tape => armed_tapes
                                [track_slot_range(&armed_tapes[..*armed_tape_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Gate => armed_gates
                                [track_slot_range(&armed_gates[..*armed_gate_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Crusher => armed_crushers
                                [track_slot_range(&armed_crushers[..*armed_crusher_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Comb => armed_combs
                                [track_slot_range(&armed_combs[..*armed_comb_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Clipper => armed_clippers
                                [track_slot_range(&armed_clippers[..*armed_clipper_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::AmpCab => armed_amp_cabs
                                [track_slot_range(&armed_amp_cabs[..*armed_amp_cab_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::VocalRider => armed_vocal_riders[track_slot_range(
                                &armed_vocal_riders[..*armed_vocal_rider_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::DeEsser => armed_deessers
                                [track_slot_range(&armed_deessers[..*armed_deesser_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Exciter => false,
                            InsertStage::VocalShifter => armed_vocal_shifters[track_slot_range(
                                &armed_vocal_shifters[..*armed_vocal_shifter_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::MultibandComp => armed_multibands[track_slot_range(
                                &armed_multibands[..*armed_multiband_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Reverb => armed_reverbs
                                [track_slot_range(&armed_reverbs[..*armed_reverb_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Convolution => armed_convs
                                [track_slot_range(&armed_convs[..*armed_conv_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Delay => armed_delays
                                [track_slot_range(&armed_delays[..*armed_delay_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Limiter => armed_limiters
                                [track_slot_range(&armed_limiters[..*armed_limiter_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                        };
                        if armed {
                            active_stages[usize::from(active_len)] = stage;
                            active_len += 1;
                        }
                    }
                    if active_len > 0 {
                        let slot = *armed_track_stage_order_slots;
                        armed_track_stage_orders[slot] = (track, (active_stages, active_len));
                        *armed_track_stage_order_slots += 1;
                    }
                }

                {
                    let routing = current.routing();
                    let sample_rate = current.sample_rate() as f32;
                    *armed_lane_slots = 0;
                    let lane_reverb_rate_ok = current.sample_rate() == *armed_reverb_sample_rate;
                    if !lane_reverb_rate_ok
                        && current
                            .lane_chains()
                            .values()
                            .flatten()
                            .any(|group| !group.insert().reverb().is_empty())
                    {
                        *insert_reverb_rate_rejects = insert_reverb_rate_rejects.wrapping_add(1);
                    }
                    let lane_conv_rate_ok = current.sample_rate() == *armed_conv_sample_rate;
                    if !lane_conv_rate_ok {
                        let unarmed = current
                            .lane_chains()
                            .values()
                            .flatten()
                            .map(|group| group.insert().convolution().len())
                            .sum::<usize>() as u64;
                        *insert_convolution_rejects =
                            insert_convolution_rejects.wrapping_add(unarmed);
                    }
                    let lane_delay_rate_ok = current.sample_rate() == *armed_delay_sample_rate;
                    if !lane_delay_rate_ok {
                        let unarmed = current
                            .lane_chains()
                            .values()
                            .flatten()
                            .map(|group| group.insert().delay().len())
                            .sum::<usize>() as u64;
                        *insert_delay_rate_rejects =
                            insert_delay_rate_rejects.wrapping_add(unarmed);
                    }
                    for (track, groups) in current.lane_chains() {
                        for group in groups {
                            let insert = group.insert();
                            if insert.is_empty() {
                                continue;
                            }
                            for n in [
                                insert.strip().len(),
                                insert.reverb().len(),
                                insert.convolution().len(),
                                insert.sample_delay().len(),
                                insert.saturation().len(),
                                insert.delay().len(),
                                insert.modulation().len(),
                                insert.clipper().len(),
                                insert.gate().len(),
                                insert.limiter().len(),
                                insert.transient().len(),
                                insert.crusher().len(),
                                insert.comb().len(),
                                insert.noise().len(),
                                insert.amp_cab().len(),
                                insert.multiband_comp().len(),
                                insert.deesser().len(),
                                insert.vocal_rider().len(),
                                insert.vocal_shifter().len(),
                            ] {
                                if n > 1 {
                                    *insert_lane_multi_device_drops =
                                        insert_lane_multi_device_drops.wrapping_add((n - 1) as u64);
                                }
                            }
                            if *armed_lane_slots >= LANE_INSERT_SLOTS {
                                continue;
                            }
                            let slot = *armed_lane_slots;
                            let first_key = group.first_key();
                            let same_identity = armed_lane_strips[slot].0 == *track
                                && armed_lane_strips[slot].1 == first_key;
                            match insert.strip().first().copied() {
                                Some(params) => match &mut armed_lane_strips[slot] {
                                    (_, _, Some(strip)) if same_identity => {
                                        strip.set_params(params);
                                        strip.set_sample_rate(sample_rate);
                                    }
                                    entry => {
                                        *entry = (
                                            *track,
                                            first_key,
                                            Some(ChannelStrip::new(params, sample_rate)),
                                        );
                                    }
                                },
                                None => {
                                    armed_lane_strips[slot] = (*track, first_key, None);
                                }
                            }
                            if lane_reverb_rate_ok {
                                if let Some(params) = insert.reverb().first().copied() {
                                    if same_identity && armed_lane_reverbs[slot] {
                                        lane_reverb_pool[slot].set_params(params);
                                    } else {
                                        lane_reverb_pool[slot].set_sample_rate(sample_rate);
                                        lane_reverb_pool[slot].set_params(params);
                                        armed_lane_reverbs[slot] = true;
                                    }
                                } else {
                                    armed_lane_reverbs[slot] = false;
                                }
                            } else {
                                armed_lane_reverbs[slot] = false;
                            }
                            if lane_conv_rate_ok {
                                match insert.convolution().first() {
                                    Some(plan)
                                        if plan.ir_frames() > 0
                                            && plan.ir_frames()
                                                <= crate::insert::convolution_ir_capacity_frames(
                                                    *armed_conv_sample_rate,
                                                ) =>
                                    {
                                        if same_identity
                                            && armed_lane_convs[slot]
                                            && armed_lane_conv_ir_hashes[slot] == plan.ir_hash()
                                        {
                                            lane_conv_pool[slot].set_params(plan.params());
                                        } else {
                                            let right = plan.ir_r().unwrap_or_else(|| plan.ir());
                                            let accepted = lane_conv_pool[slot]
                                                .set_impulse_response(
                                                    plan.ir(),
                                                    plan.silence(),
                                                    plan.silence(),
                                                    right,
                                                );
                                            if accepted != plan.ir_frames() {
                                                *insert_convolution_rejects =
                                                    insert_convolution_rejects.wrapping_add(1);
                                                armed_lane_convs[slot] = false;
                                            } else {
                                                lane_conv_pool[slot].set_params(plan.params());
                                                armed_lane_convs[slot] = true;
                                                armed_lane_conv_ir_hashes[slot] = plan.ir_hash();
                                            }
                                        }
                                    }
                                    Some(_) => {
                                        *insert_convolution_rejects =
                                            insert_convolution_rejects.wrapping_add(1);
                                        armed_lane_convs[slot] = false;
                                    }
                                    None => {
                                        armed_lane_convs[slot] = false;
                                    }
                                }
                            } else {
                                armed_lane_convs[slot] = false;
                            }
                            match insert.sample_delay().first().copied() {
                                Some(params) if !params.is_identity() => {
                                    if params.delay_samples > *sample_delay_capacity {
                                        *insert_sample_delay_capacity_rejects =
                                            insert_sample_delay_capacity_rejects.wrapping_add(1);
                                        armed_lane_sample_delays[slot] = false;
                                    } else if same_identity && armed_lane_sample_delays[slot] {
                                        lane_sample_delay_pool[slot].set_params(params);
                                    } else {
                                        lane_sample_delay_pool[slot].reset();
                                        lane_sample_delay_pool[slot].set_params(params);
                                        armed_lane_sample_delays[slot] = true;
                                    }
                                }
                                _ => {
                                    armed_lane_sample_delays[slot] = false;
                                }
                            }
                            match insert.saturation().first().copied() {
                                Some(params) => {
                                    if same_identity && armed_lane_tapes[slot] {
                                        if tape_rate_changed {
                                            lane_tape_pool[slot].configure(sample_rate);
                                        }
                                        lane_tape_pool[slot].set_params(params);
                                    } else {
                                        lane_tape_pool[slot].configure(sample_rate);
                                        lane_tape_pool[slot].set_params(params);
                                        armed_lane_tapes[slot] = true;
                                    }
                                }
                                None => {
                                    armed_lane_tapes[slot] = false;
                                }
                            }
                            if lane_delay_rate_ok {
                                match insert.delay().first().copied() {
                                    Some(params) => {
                                        if same_identity && armed_lane_delays[slot] {
                                            armed_lane_delay_params[slot] = params;
                                        } else {
                                            lane_delay_pool[slot].reset();
                                            armed_lane_delay_params[slot] = params;
                                            armed_lane_delays[slot] = true;
                                        }
                                    }
                                    None => {
                                        armed_lane_delays[slot] = false;
                                    }
                                }
                            } else {
                                armed_lane_delays[slot] = false;
                            }
                            match insert.modulation().first().copied() {
                                Some(params) => {
                                    if same_identity && armed_lane_modulations[slot] {
                                        lane_modulation_pool[slot].set_params(params);
                                    } else {
                                        lane_modulation_pool[slot]
                                            .set_sample_rate(*armed_reverb_sample_rate as f32);
                                        lane_modulation_pool[slot].reset();
                                        lane_modulation_pool[slot].set_params(params);
                                        armed_lane_modulations[slot] = true;
                                    }
                                }
                                None => {
                                    armed_lane_modulations[slot] = false;
                                }
                            }
                            match insert.clipper().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_clippers[slot]
                                        || tape_rate_changed
                                    {
                                        lane_clipper_pool[slot].configure(sample_rate);
                                    }
                                    lane_clipper_pool[slot].set_params(params);
                                    armed_lane_clippers[slot] = true;
                                }
                                None => {
                                    armed_lane_clippers[slot] = false;
                                }
                            }
                            match insert.amp_cab().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_amp_cabs[slot]
                                        || tape_rate_changed
                                    {
                                        lane_amp_cab_pool[slot].set_sample_rate(sample_rate);
                                        lane_amp_cab_pool[slot].reset();
                                    }
                                    match insert.amp_cab_ir().first().and_then(|ir| ir.as_ref()) {
                                        Some(taps) => {
                                            lane_amp_cab_pool[slot].set_custom_cab_ir(taps);
                                        }
                                        None => {
                                            lane_amp_cab_pool[slot].clear_custom_cab_ir();
                                        }
                                    }
                                    lane_amp_cab_pool[slot].set_params(params);
                                    armed_lane_amp_cabs[slot] = true;
                                }
                                None => {
                                    armed_lane_amp_cabs[slot] = false;
                                }
                            }
                            match insert.multiband_comp().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_multibands[slot]
                                        || tape_rate_changed
                                    {
                                        lane_multiband_pool[slot].set_sample_rate(sample_rate);
                                        lane_multiband_pool[slot].reset();
                                    }
                                    lane_multiband_pool[slot].set_params(params);
                                    armed_lane_multibands[slot] = true;
                                }
                                None => {
                                    armed_lane_multibands[slot] = false;
                                }
                            }
                            match insert.deesser().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_deessers[slot]
                                        || tape_rate_changed
                                    {
                                        lane_deesser_pool[slot].set_sample_rate(sample_rate);
                                        lane_deesser_pool[slot].reset();
                                    }
                                    lane_deesser_pool[slot].set_params(params);
                                    armed_lane_deessers[slot] = true;
                                }
                                None => {
                                    armed_lane_deessers[slot] = false;
                                }
                            }
                            match insert.vocal_rider().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_vocal_riders[slot]
                                        || tape_rate_changed
                                    {
                                        lane_vocal_rider_pool[slot].set_sample_rate(sample_rate);
                                        lane_vocal_rider_pool[slot].reset();
                                    }
                                    lane_vocal_rider_pool[slot].set_params(params);
                                    armed_lane_vocal_riders[slot] = true;
                                }
                                None => {
                                    armed_lane_vocal_riders[slot] = false;
                                }
                            }
                            match insert.vocal_shifter().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_vocal_shifters[slot]
                                        || tape_rate_changed
                                    {
                                        lane_vocal_shifter_pool[slot].set_sample_rate(sample_rate);
                                        lane_vocal_shifter_pool[slot].reset();
                                    }
                                    lane_vocal_shifter_pool[slot].set_params(params);
                                    armed_lane_vocal_shifters[slot] = true;
                                }
                                None => {
                                    armed_lane_vocal_shifters[slot] = false;
                                }
                            }
                            match insert.gate().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_gates[slot]
                                        || tape_rate_changed
                                    {
                                        lane_gate_pool[slot].set_sample_rate(sample_rate);
                                        lane_gate_pool[slot].reset();
                                    }
                                    lane_gate_pool[slot].set_params(params);
                                    armed_lane_gates[slot] = true;
                                }
                                None => {
                                    armed_lane_gates[slot] = false;
                                }
                            }
                            match insert.limiter().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_limiters[slot] {
                                        lane_limiter_pool[slot].reset();
                                    }
                                    lane_limiter_pool[slot].configure(params.config(sample_rate));
                                    armed_lane_limiters[slot] = true;
                                }
                                None => {
                                    armed_lane_limiters[slot] = false;
                                }
                            }
                            match insert.transient().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_transients[slot] {
                                        lane_transient_pool[slot] = TransientShaper::new();
                                    }
                                    armed_lane_transient_params[slot] = params;
                                    armed_lane_transients[slot] = true;
                                }
                                None => {
                                    armed_lane_transients[slot] = false;
                                }
                            }
                            match insert.crusher().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_crushers[slot] {
                                        lane_crusher_pool[slot] = BitCrusher::new();
                                    }
                                    armed_lane_crusher_params[slot] = params;
                                    armed_lane_crushers[slot] = true;
                                }
                                None => {
                                    armed_lane_crushers[slot] = false;
                                }
                            }
                            match insert.comb().first().copied() {
                                Some(params) => {
                                    let sanitised = params.sanitised();
                                    if !same_identity || !armed_lane_combs[slot] {
                                        lane_comb_pool[slot][0].reset();
                                        lane_comb_pool[slot][1].reset();
                                    }
                                    lane_comb_pool[slot][0].tune(
                                        current.sample_rate() as f32,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    lane_comb_pool[slot][1].tune(
                                        current.sample_rate() as f32,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    armed_lane_comb_params[slot] = sanitised;
                                    armed_lane_combs[slot] = true;
                                }
                                None => {
                                    armed_lane_combs[slot] = false;
                                }
                            }
                            match insert.noise().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_noises[slot] {
                                        lane_noise_pool[slot].reset();
                                        lane_noise_pool[slot].reseed(params.seed_u32());
                                    }
                                    armed_lane_noise_params[slot] = params;
                                    armed_lane_noises[slot] = true;
                                }
                                None => {
                                    armed_lane_noises[slot] = false;
                                }
                            }
                            let mut active_stages = CANONICAL_INSERT_STAGES;
                            let mut active_len: u8 = 0;
                            for &stage in insert.stage_order() {
                                let armed = match stage {
                                    InsertStage::SampleDelay => armed_lane_sample_delays[slot],
                                    InsertStage::Noise => armed_lane_noises[slot],
                                    InsertStage::Gate => armed_lane_gates[slot],
                                    InsertStage::Strip => armed_lane_strips[slot].2.is_some(),
                                    InsertStage::Modulation => armed_lane_modulations[slot],
                                    InsertStage::Transient => armed_lane_transients[slot],
                                    InsertStage::Tape => armed_lane_tapes[slot],
                                    InsertStage::Crusher => armed_lane_crushers[slot],
                                    InsertStage::Comb => armed_lane_combs[slot],
                                    InsertStage::Clipper => armed_lane_clippers[slot],
                                    InsertStage::Reverb => armed_lane_reverbs[slot],
                                    InsertStage::Convolution => false,
                                    InsertStage::Delay => armed_lane_delays[slot],
                                    InsertStage::Limiter => armed_lane_limiters[slot],
                                    InsertStage::AmpCab => armed_lane_amp_cabs[slot],
                                    InsertStage::MultibandComp => armed_lane_multibands[slot],
                                    InsertStage::DeEsser => armed_lane_deessers[slot],
                                    InsertStage::VocalRider => armed_lane_vocal_riders[slot],
                                    InsertStage::VocalShifter => armed_lane_vocal_shifters[slot],
                                    InsertStage::Exciter => false,
                                };
                                if armed {
                                    active_stages[usize::from(active_len)] = stage;
                                    active_len += 1;
                                }
                            }
                            armed_lane_stage_orders[slot] = (active_stages, active_len);
                            *armed_lane_slots += 1;
                        }
                    }

                    *lane_key_edges_declared =
                        lane_key_edges_declared.wrapping_add(routing.lane_edges_declared() as u64);
                    *lane_key_edges_evaluated = lane_key_edges_evaluated
                        .wrapping_add(routing.lane_edges_evaluated() as u64);
                    *lane_key_edges_unevaluated = lane_key_edges_unevaluated.wrapping_add(
                        (routing.lane_edges_declared() - routing.lane_edges_evaluated()) as u64,
                    );
                    let group_drops_total = synth.group_drops();
                    *lane_group_capacity_drops = lane_group_capacity_drops
                        .wrapping_add(group_drops_total - *lane_group_drops_seen);
                    *lane_group_drops_seen = group_drops_total;
                    *lane_group_capacity_drops = lane_group_capacity_drops.wrapping_add(
                        routing
                            .lane_key_tap_slots()
                            .saturating_sub(LANE_KEY_TAP_SLOTS) as u64,
                    );
                    *lane_active_track_count = 0;
                    for (track, groups) in current.lane_chains() {
                        if groups.is_empty() || *track == master {
                            continue;
                        }
                        let synth_ok = synth.lane_groups_armed_for(track) == groups.len();
                        let chains_ok = groups.iter().all(|group| {
                            group.insert().is_empty()
                                || armed_lane_strips[..*armed_lane_slots]
                                    .iter()
                                    .any(|(id, key, _)| id == track && *key == group.first_key())
                        });
                        if !synth_ok {
                            continue;
                        }
                        if !chains_ok {
                            *lane_group_capacity_drops = lane_group_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let choke_split = current
                            .sfz_plan(track)
                            .is_some_and(|plan| lane_choke_split(plan.prepared(), groups));
                        if choke_split {
                            *lane_choke_fallbacks = lane_choke_fallbacks.wrapping_add(1);
                            continue;
                        }
                        let bus_fallback = routing.has_incoming_audio(track)
                            && (armed_strips[..*armed_insert_slots]
                                .iter()
                                .any(|(id, strip)| id == track && strip.is_some())
                                || armed_reverbs[..*armed_reverb_slots]
                                    .iter()
                                    .any(|(id, armed)| *armed && id == track)
                                || armed_convs[..*armed_conv_slots]
                                    .iter()
                                    .any(|(id, armed)| *armed && id == track));
                        if bus_fallback {
                            *lane_bus_fallbacks = lane_bus_fallbacks.wrapping_add(1);
                            continue;
                        }
                        if *lane_active_track_count < lane_active_tracks.len() {
                            lane_active_tracks[*lane_active_track_count] = *track;
                            *lane_active_track_count += 1;
                        }
                    }
                }

                match current.metronome() {
                    Some(plan) => {
                        let grid_changed = *armed_metronome_grid_digest != plan.grid_digest();
                        *armed_metronome_enabled = true;
                        *armed_metronome_ticks_per_beat = plan.ticks_per_beat();
                        *armed_metronome_beats_per_bar = plan.beats_per_bar();
                        *armed_metronome_grid_digest = plan.grid_digest();
                        if grid_changed {
                            metronome.request_resync(transport.position_ticks());
                        }
                    }
                    None => {
                        *armed_metronome_enabled = false;
                        *armed_metronome_ticks_per_beat = 0;
                        *armed_metronome_beats_per_bar = 0;
                        *armed_metronome_grid_digest = 0;
                        metronome.silence();
                    }
                }
            }

            let running = transport.is_playing();
            {
                let cc_bank: &TrackControlChangeBank = &*control_change;
                for &event in &scratch_events[post_seek_start..drained] {
                    if let EngineEvent::NoteOn {
                        track,
                        pitch,
                        velocity,
                    } = event
                    {
                        let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
                        let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                            Some(&track_cc_probe)
                        } else {
                            None
                        };
                        if synth.note_on_with_sources(
                            track,
                            pitch,
                            velocity,
                            current.sfz_plan(&track).map(|plan| plan.prepared()),
                            track_cc,
                            running,
                        ) {
                            *note_steals = note_steals.wrapping_add(1);
                        }
                    }
                    if let EngineEvent::NoteOff { track, pitch } = event
                        && !synth.note_off_with_sources(
                            track,
                            pitch,
                            current.sfz_plan(&track).map(|plan| plan.prepared()),
                            running,
                        )
                    {
                        *orphan_note_offs = orphan_note_offs.wrapping_add(1);
                    }
                }
                for &(scope_track, controller, old, new) in &cc_crossings[..cc_crossing_count] {
                    for (track, plan) in current.sfz() {
                        if let Some(target) = scope_track
                            && target != *track
                        {
                            continue;
                        }
                        let track_cc_probe = |c: u8| cc_bank.value_for(*track, c);
                        let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(*track) {
                            Some(&track_cc_probe)
                        } else {
                            None
                        };
                        synth.trigger_cc(
                            *track,
                            plan.prepared(),
                            controller,
                            old,
                            new,
                            track_cc,
                            running,
                        );
                    }
                }
            }
            let block_start_frame = transport.position_frames();
            {
                let pan_slots = *armed_pan_slots;
                let mut share = BranchShare {
                    pdc: &mut *pdc,
                    edge_pdc: &mut *edge_pdc,
                    lane_pdc: &mut *lane_pdc,
                    phase_bank: &mut *phase_bank,
                    params: &mut *params,
                    control_change: &*control_change,
                    external_effects: current.external_effects(),
                    bank: &mut *bank,
                    armed_strips: &mut *armed_strips,
                    armed_insert_slots: &mut *armed_insert_slots,
                    reverb_pool: &mut *reverb_pool,
                    armed_reverbs: &mut *armed_reverbs,
                    armed_reverb_slots: &mut *armed_reverb_slots,
                    reverb_scratch: &mut *reverb_scratch,
                    tape_pool: &mut *tape_pool,
                    armed_tapes: &mut *armed_tapes,
                    armed_tape_slots: &mut *armed_tape_slots,
                    tape_io: &mut *tape_io,
                    tape_upsampled: &mut *tape_upsampled,
                    tape_scratch: &mut *tape_scratch,
                    clipper_pool: &mut *clipper_pool,
                    armed_clippers: &mut *armed_clippers,
                    armed_clipper_slots: &mut *armed_clipper_slots,
                    amp_cab_pool: &mut *amp_cab_pool,
                    armed_amp_cabs: &mut *armed_amp_cabs,
                    armed_amp_cab_slots: &mut *armed_amp_cab_slots,
                    multiband_pool: &mut *multiband_pool,
                    armed_multibands: &mut *armed_multibands,
                    armed_multiband_slots: &mut *armed_multiband_slots,
                    deesser_pool: &mut *deesser_pool,
                    armed_deessers: &mut *armed_deessers,
                    armed_deesser_slots: &mut *armed_deesser_slots,
                    vocal_rider_pool: &mut *vocal_rider_pool,
                    armed_vocal_riders: &mut *armed_vocal_riders,
                    armed_vocal_rider_slots: &mut *armed_vocal_rider_slots,
                    vocal_shifter_pool: &mut *vocal_shifter_pool,
                    armed_vocal_shifters: &mut *armed_vocal_shifters,
                    armed_vocal_shifter_slots: &mut *armed_vocal_shifter_slots,
                    gate_pool: &mut *gate_pool,
                    armed_gates: &mut *armed_gates,
                    armed_gate_slots: &mut *armed_gate_slots,
                    limiter_pool: &mut *limiter_pool,
                    armed_limiters: &mut *armed_limiters,
                    armed_limiter_slots: &mut *armed_limiter_slots,
                    transient_pool: &mut *transient_pool,
                    armed_transients: &mut *armed_transients,
                    armed_transient_slots: &mut *armed_transient_slots,
                    armed_transient_params: &mut *armed_transient_params,
                    crusher_pool: &mut *crusher_pool,
                    armed_crushers: &mut *armed_crushers,
                    armed_crusher_slots: &mut *armed_crusher_slots,
                    armed_crusher_params: &mut *armed_crusher_params,
                    comb_pool: &mut *comb_pool,
                    armed_combs: &mut *armed_combs,
                    armed_comb_slots: &mut *armed_comb_slots,
                    armed_comb_params: &mut *armed_comb_params,
                    noise_pool: &mut *noise_pool,
                    armed_noises: &mut *armed_noises,
                    armed_noise_slots: &mut *armed_noise_slots,
                    armed_noise_params: &mut *armed_noise_params,
                    insert_sample_rate: current.sample_rate() as f32,
                    sample_delay_pool: &mut *sample_delay_pool,
                    armed_sample_delays: &mut *armed_sample_delays,
                    armed_sample_delay_slots: &mut *armed_sample_delay_slots,
                    insert_sample_delay_frames: &mut *insert_sample_delay_frames,
                    conv_pool: &mut *conv_pool,
                    armed_convs: &mut *armed_convs,
                    armed_conv_slots: &mut *armed_conv_slots,
                    conv_scratch: &mut *conv_scratch,
                    delay_pool: &mut *delay_pool,
                    armed_delays: &mut *armed_delays,
                    armed_delay_slots: &mut *armed_delay_slots,
                    armed_delay_params: &mut *armed_delay_params,
                    modulation_pool: &mut *modulation_pool,
                    armed_modulations: &mut *armed_modulations,
                    armed_modulation_slots: &mut *armed_modulation_slots,
                    delay_scratch: &mut *delay_scratch,
                    armed_pan_l: &mut *armed_pan_l,
                    armed_pan_r: &mut *armed_pan_r,
                    armed_pan_slots: &mut *armed_pan_slots,
                    armed_pan_armed: &mut *armed_pan_armed,
                    armed_sends: &armed_sends[..*armed_send_slots],
                    armed_send_slots: &*armed_send_slots,
                    armed_send_gain: &mut *armed_send_gain,
                    armed_send_armed: &*armed_send_armed,
                    armed_send_replay: &mut *armed_send_replay,
                    send_advanced: &mut *send_advanced,
                    send_automation_frames: &mut *send_automation_frames,
                    track_scratch: &mut *track_scratch,
                    track_scratch_r: &mut *track_scratch_r,
                    rt_pool: &*rt_pool,
                    parallel_scratch_l: &mut *parallel_scratch_l,
                    parallel_scratch_r: &mut *parallel_scratch_r,
                    routing_buses: &mut *routing_buses,
                    node_stash: &mut *node_stash,
                    scratch_meters: &mut *scratch_meters,
                    insert_gain_reductions: &mut *insert_gain_reductions,
                    insert_max_reduction_db: &mut *insert_max_reduction_db,
                    insert_current_reduction_db: &mut *insert_current_reduction_db,
                    insert_detector_level_db: &mut *insert_detector_level_db,
                    insert_strip_frames: &mut *insert_strip_frames,
                    insert_reverb_frames: &mut *insert_reverb_frames,
                    insert_convolution_frames: &mut *insert_convolution_frames,
                    insert_tape_frames: &mut *insert_tape_frames,
                    insert_delay_frames: &mut *insert_delay_frames,
                    master_insert_frames: &mut *master_insert_frames,
                    pan_automation_frames: &mut *pan_automation_frames,
                    stereo_track_frames: &mut *stereo_track_frames,
                    bus_insert_frames: &mut *bus_insert_frames,
                    meter_capacity_drops: &mut *meter_capacity_drops,
                    pan_gains: &armed_pan_gains[..pan_slots],
                    key_taps: &mut *key_taps,
                    key_taps_r: &mut *key_taps_r,
                    key_tap_filled: &mut key_tap_filled[..],
                    armed_lane_strips: &mut *armed_lane_strips,
                    armed_lane_slots: &mut *armed_lane_slots,
                    lane_reverb_pool: &mut *lane_reverb_pool,
                    armed_lane_reverbs: &mut *armed_lane_reverbs,
                    lane_sample_delay_pool: &mut *lane_sample_delay_pool,
                    armed_lane_sample_delays: &mut *armed_lane_sample_delays,
                    lane_conv_pool: &mut *lane_conv_pool,
                    armed_lane_convs: &mut *armed_lane_convs,
                    lane_tape_pool: &mut *lane_tape_pool,
                    armed_lane_tapes: &mut *armed_lane_tapes,
                    lane_delay_pool: &mut *lane_delay_pool,
                    armed_lane_delays: &mut *armed_lane_delays,
                    armed_lane_delay_params: &mut *armed_lane_delay_params,
                    lane_modulation_pool: &mut *lane_modulation_pool,
                    armed_lane_modulations: &mut *armed_lane_modulations,
                    lane_clipper_pool: &mut *lane_clipper_pool,
                    armed_lane_clippers: &mut *armed_lane_clippers,
                    lane_amp_cab_pool: &mut *lane_amp_cab_pool,
                    armed_lane_amp_cabs: &mut *armed_lane_amp_cabs,
                    lane_multiband_pool: &mut *lane_multiband_pool,
                    armed_lane_multibands: &mut *armed_lane_multibands,
                    lane_deesser_pool: &mut *lane_deesser_pool,
                    armed_lane_deessers: &mut *armed_lane_deessers,
                    lane_vocal_rider_pool: &mut *lane_vocal_rider_pool,
                    armed_lane_vocal_riders: &mut *armed_lane_vocal_riders,
                    lane_vocal_shifter_pool: &mut *lane_vocal_shifter_pool,
                    armed_lane_vocal_shifters: &mut *armed_lane_vocal_shifters,
                    lane_gate_pool: &mut *lane_gate_pool,
                    armed_lane_gates: &mut *armed_lane_gates,
                    armed_track_stage_orders: &mut *armed_track_stage_orders,
                    armed_track_stage_order_slots,
                    armed_lane_stage_orders: &mut *armed_lane_stage_orders,
                    lane_limiter_pool: &mut *lane_limiter_pool,
                    armed_lane_limiters: &mut *armed_lane_limiters,
                    lane_transient_pool: &mut *lane_transient_pool,
                    armed_lane_transients: &mut *armed_lane_transients,
                    armed_lane_transient_params: &mut *armed_lane_transient_params,
                    lane_crusher_pool: &mut *lane_crusher_pool,
                    armed_lane_crushers: &mut *armed_lane_crushers,
                    armed_lane_crusher_params: &mut *armed_lane_crusher_params,
                    lane_comb_pool: &mut *lane_comb_pool,
                    armed_lane_combs: &mut *armed_lane_combs,
                    armed_lane_comb_params: &mut *armed_lane_comb_params,
                    lane_noise_pool: &mut *lane_noise_pool,
                    armed_lane_noises: &mut *armed_lane_noises,
                    armed_lane_noise_params: &mut *armed_lane_noise_params,
                    lane_active_tracks: &lane_active_tracks[..*lane_active_track_count],
                    lane_scratch: &mut *lane_scratch,
                    lane_scratch_r: &mut *lane_scratch_r,
                    lane_key_taps_l: &mut *lane_key_taps_l,
                    lane_key_taps_r: &mut *lane_key_taps_r,
                    lane_key_tap_filled: &mut lane_key_tap_filled[..],
                    lane_insert_frames: &mut *lane_insert_frames,
                };
                produced = render_branch(
                    &mut share,
                    synth,
                    block,
                    current,
                    frames,
                    running,
                    quantum,
                    block_start_frame,
                    true,
                    true,
                );

                if *audition_active
                    && let Some(branch) = audition.as_mut()
                    && let Some(proposal) = branch.reader.begin_block()
                {
                    if branch.armed_revision != Some(proposal.revision()) {
                        branch.synth.begin_snapshot(
                            proposal.sample_rate(),
                            proposal.tracks().keys().filter(|id| **id != master),
                            proposal.tones().iter().filter(|(id, _)| **id != master),
                            proposal.drums().iter().filter(|(id, _)| **id != master),
                        );
                        branch
                            .synth
                            .align_cursors(cursor_schedules(proposal, master));
                        branch.synth.set_track_gain_scales(proposal);
                        branch.synth.arm_lane_from_snapshot(proposal);
                        branch.armed_revision = Some(proposal.revision());
                    }
                    let _ = render_branch(
                        &mut share,
                        &mut branch.synth,
                        &mut branch.block,
                        proposal,
                        frames,
                        running,
                        quantum,
                        block_start_frame,
                        false,
                        false,
                    );
                    blend_equal_power(
                        block,
                        &branch.block,
                        frames,
                        branch.frames_until_switch,
                        &branch.fade,
                    );
                    branch.blocks_read = branch.blocks_read.saturating_add(1);
                    branch.frames_until_switch =
                        branch.frames_until_switch.saturating_sub(frames as u64);
                    if *clip_launch_active && *clip_launch_started && *clip_launch_start_transport {
                        let (out_left, out_right) = block.stereo_mut();
                        for (index, (left, right)) in branch
                            .block
                            .left()
                            .iter()
                            .zip(branch.block.right())
                            .take(frames)
                            .enumerate()
                        {
                            out_left[index] = *left;
                            out_right[index] = *right;
                        }
                    }
                }
            }

            if *clip_launch_active
                && !*clip_launch_started
                && audition
                    .as_ref()
                    .is_some_and(|branch| branch.frames_until_switch == 0)
            {
                *clip_launch_started = true;
                if *clip_launch_start_transport && !transport.is_playing() {
                    let _ = transport.apply(TransportCommand::Play);
                }
            }

            if *clip_launch_active
                && let Some(end_frame) = *clip_launch_end_frame
                && block_start_frame.saturating_add(frames as u64) >= end_frame
            {
                *audition_active = false;
                *clip_launch_active = false;
                *clip_launch_started = false;
                *clip_launch_start_transport = false;
                *clip_launch_end_frame = None;
            }

            if *armed_metronome_enabled && let Some(plan) = current.metronome() {
                render_metronome_quantum(metronome, plan, transport, block, frames);
            }

            if *armed_master_pan_armed {
                pan_bus_smoothed(block, &mut *armed_master_pan_l, &mut *armed_master_pan_r);
                *master_pan_automation_frames =
                    master_pan_automation_frames.wrapping_add(frames as u64);
            } else {
                let (master_pan_left, master_pan_right) =
                    (*armed_master_pan_left, *armed_master_pan_right);
                if master_pan_left != 1.0 || master_pan_right != 1.0 {
                    pan_bus(block, master_pan_left, master_pan_right);
                }
            }

            let master_gain = *armed_master_gain;
            if master_gain != 1.0 {
                scale_bus(block, master_gain);
            }

            let (master_left, master_right) = block.stereo_mut();
            params.apply_master(master_left, master_right);

            if running {
                let tempo_points = current_snapshot
                    .and_then(|current| current.tempo_points())
                    .unwrap_or(&[]);
                transport.advance_frames_with_tempo(frames as u64, tempo_points);
                synth.advance(frames);
            }

            if let Some(launch) = pending_launch
                && (running || launch.start_transport)
                && launch.advance(frames as u64)
            {
                transport.retune(launch.tempo_bpm);
                if launch.start_transport && !transport.is_playing() {
                    transport.apply(crate::ring::TransportCommand::Play);
                }
                if let Some(scene_id) = launch.scene_id
                    && let Some(current) = snapshot.begin_block()
                    && let Some(slots) = current.scene_slots(&scene_id)
                {
                    *active_scene_id = Some(scene_id);
                    *scene_slots_applied = slots.len() as u64;
                }
                *pending_launch = None;
                *scene_launches_applied = scene_launches_applied.saturating_add(1);
            }

            if let Some(handoff) = *pending_handoff
                && transport.position_ticks() >= handoff.at_tick
            {
                arm_or_apply_handoff(
                    transport,
                    pending_handoff,
                    active_scene_id,
                    handoffs_applied,
                    handoff.at_tick,
                );
            }

            let before = limiter.reduction_count();
            {
                let limiter_frames = frames.min(block.capacity());
                let (left, right) = block.stereo_mut();
                saturate_bus_to_finite(&mut left[..limiter_frames], &mut right[..limiter_frames]);
                if *limiter_was_enabled {
                    limiter
                        .process_stereo(&mut left[..limiter_frames], &mut right[..limiter_frames]);
                }
            }
            let reduced = limiter.reduction_count().saturating_sub(before);
            if reduced > 0 {
                *limiter_gain_reductions = limiter_gain_reductions.wrapping_add(reduced);
            }
            let reduction = 1.0 - limiter.gain();
            if reduction > *limiter_max_reduction {
                *limiter_max_reduction = reduction;
            }
            *limiter_current_reduction = reduction;

            if produced < scratch_meters.len() {
                let mb_gr = track_multiband_gr_db(
                    &armed_multibands[..*armed_multiband_slots],
                    multiband_pool,
                    master,
                );
                scratch_meters[produced] = bank
                    .measure_master_bus_stereo(master, quantum, block.left(), block.right())
                    .with_multiband_gr_db(mb_gr);
                produced += 1;
            } else {
                *meter_capacity_drops = meter_capacity_drops.wrapping_add(1);
                rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
            }
        } else {
            let running = transport.is_playing();
            for &event in &scratch_events[post_seek_start..drained] {
                if let EngineEvent::NoteOn {
                    track,
                    pitch,
                    velocity,
                } = event
                    && synth.note_on_with_sources(track, pitch, velocity, None, None, running)
                {
                    *note_steals = note_steals.wrapping_add(1);
                }
                if let EngineEvent::NoteOff { track, pitch } = event
                    && !synth.note_off_with_sources(track, pitch, None, running)
                {
                    *orphan_note_offs = orphan_note_offs.wrapping_add(1);
                }
            }
            block.silence();
            block.set_frames(frames);
            rt_probe::note_suppressed(RtDiagEvent::NoSnapshot);
        }
        snapshot.end_block();

        if produced > 0 {
            let published = meters.publish(&scratch_meters[..produced]);
            *meter_frames = meter_frames.wrapping_add(published as u64);
            *meter_bulk_publishes = meter_bulk_publishes.wrapping_add(1);
        }

        transport.publish(transport_mirror.as_ref());
        transport_mirror.store_clip_launch_active(*clip_launch_active && *clip_launch_started);
    }
}
