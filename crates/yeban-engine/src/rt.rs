//! 渲染量子驱动：**不依赖 cpal** 的回调内逻辑。[ARCH-TOP-002, ARCH-RT-001, ARCH-UI-002]

use std::sync::Arc;

use yeban_dsp::band_solo::BandSoloFilter;
use yeban_dsp::oversample::OS_TAPS;
use yeban_dsp::smoothing::ParamSmoother;
use yeban_model::EntityId;
use yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::cc_state::TrackControlChangeBank;
use crate::fpu::{self, FtzDazOutcome};
use crate::graph::{CompensationBank, EdgeBank, PhaseBank};
use crate::input_monitor::{
    InputMonitorControls, InputMonitorHandoverConsumer, InputMonitorHandoverStats,
    InputMonitorRetireProducer,
};
use crate::insert::{
    AmpCab, BitCrusher, ChannelStrip, Clipper, CombFilter, CombParams, ConvolutionReverb,
    CrushParams, DeEsser, Delay, DelayParams, Exciter, InsertLimiter, InsertStage, LimiterParams,
    Modulation, MultibandComp, NoiseGate, NoiseParams, NoiseSource, Reverb, SampleDelay,
    TapeSaturation, TransientParams, TransientShaper, VocalRider, VocalShifter,
};
use crate::meter::{MeterBank, MeterFrame, MeterPublisher, SCRATCH_METERS};
use crate::metronome::MetronomeVoice;
use crate::mixer::{BusLimiter, MonitorControls, MonitorSmoothers, PanLaw, SoloMode};
use crate::param::{ParamTable, SEND_SLOTS};
use crate::record::RecordReceiver;
use crate::ring::{EngineEvent, EventReceiver, SCRATCH_EVENTS};
use crate::routing::RouteTarget;
use crate::snapshot::{EngineSnapshot, RtModSource, SnapshotReader};
use crate::stats_mirror::EngineStatsMirror;
use crate::synth::SynthEngine;
use crate::transport::{Transport, TransportMirror};
use yeban_model::ModWaveform;

const _: () = crate::block::assert_supported_frames::<DEFAULT_BLOCK_FRAMES>();
const _: () = assert!(SCRATCH_EVENTS >= DEFAULT_BLOCK_FRAMES);

/// 实时 PDC 延迟线池的**槽位数**（⛔ 不再派生自声部池的轨道数）。
pub const PDC_SLOTS: usize = 64;

/// 插入链器件池的**槽位数**：[`PDC_SLOTS`] 条轨 ＋ **1 条主总线**
pub const INSERT_SLOTS: usize = PDC_SLOTS + 1;

/// 重型插入器件池（混响/卷积/延迟）按工程轨数动态分配时的余量槽位。
pub const INSERT_POOL_HEADROOM: usize = 4;

/// 单条轨或泳道的已武装插入阶段顺序槽位：前 `len` 项有效。
type StageOrderSlot = ([InsertStage; 20], u8);

/// ⭐ **lane 组链槽位**（逐件处理，期 5）：带非空组链的组按 (轨序, 组序)
pub const LANE_INSERT_SLOTS: usize = 64;

/// 重型 lane 器件池按工程实际非空 lane 组数动态分配时的余量槽位。
pub const LANE_INSERT_POOL_HEADROOM: usize = 4;

/// ⭐ **lane 键抽头池槽位**（期 5）：一个槽位 = 一个 `(轨, 源组)` 的立体声
pub const LANE_KEY_TAP_SLOTS: usize = 128;

/// 实时调制路由最大槽位数（零堆分配预分配上限）。
pub const MAX_MOD_ROUTES: usize = 64;

/// 确定性 SplitMix64，与 `yeban-render::automation::random_snh_value` 逐位一致。
#[inline]
fn rt_random_snh_value(seed: u64, step: u64) -> f32 {
    let mut z = seed ^ step.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    let unit = ((z >> 40) as f32) / ((1u32 << 24) as f32);
    unit * 2.0 - 1.0
}

/// 零分配、`libm` L1 确定性的实时调制源求值器（与 `yeban-render` 同源）。
#[inline]
pub(super) fn eval_rt_mod_source(source: RtModSource, time_s: f64, env_state: f32) -> f32 {
    let t = if time_s.is_finite() {
        time_s.max(0.0)
    } else {
        0.0
    };
    match source {
        RtModSource::Lfo {
            waveform,
            rate_hz,
            phase,
        } => {
            if !rate_hz.is_finite() || rate_hz <= 0.0 || !phase.is_finite() {
                return 0.0;
            }
            let p = (t * f64::from(rate_hz) + f64::from(phase)).rem_euclid(1.0);
            match waveform {
                ModWaveform::Sine => libm::sin(2.0 * core::f64::consts::PI * p) as f32,
                ModWaveform::Triangle => (4.0 * (p - 0.5).abs() - 1.0) as f32,
                ModWaveform::Saw => (2.0 * p - 1.0) as f32,
                ModWaveform::Square => {
                    if p < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
            }
        }
        RtModSource::RandomSnh { rate_hz, seed } => {
            if !rate_hz.is_finite() || rate_hz <= 0.0 {
                return 0.0;
            }
            let step = (t * f64::from(rate_hz)).floor().max(0.0) as u64;
            rt_random_snh_value(seed, step)
        }
        RtModSource::EnvFollower { .. } => env_state,
    }
}

/// 每条 PDC 延迟线的**最大补偿延迟**（采样点）。
pub const MAX_PDC_DELAY_FRAMES: usize = 8192;

/// 手动相位对齐第一层：逐轨延时线池的**单线容量上限**（采样点）。
pub const MAX_PHASE_DELAY_FRAMES: usize = 2 * PHASE_ALIGN_MAX_ABS_SAMPLES as usize;

mod audition;
mod block;
mod bus_mix;
mod control;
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

use pdc::LanePdcBank;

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
    let exciters = &share.armed_exciters[..*share.armed_exciter_slots];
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
        || exciters[track_slot_range(exciters, track)]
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
    let exciters = &share.armed_exciters[..*share.armed_exciter_slots];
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
        || exciters[track_slot_range(exciters, track)]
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
    exciter_pool: &'a mut [Exciter],
    armed_exciters: &'a mut [(EntityId, bool)],
    armed_exciter_slots: &'a mut usize,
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
    lane_exciter_pool: &'a mut [Exciter],
    armed_lane_exciters: &'a mut [bool],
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
    solo_mode: SoloMode,
    cue_scratch_l: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    cue_scratch_r: &'a mut [f32; DEFAULT_BLOCK_FRAMES],
    cue_has_solo_tap: &'a mut bool,
    mod_env_states: &'a mut [f32],
    mod_gain_smoothers: &'a mut [ParamSmoother],
    mod_gain_active: &'a mut [bool],
    mod_pan_active: &'a mut [bool],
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
    /// Pre-allocated stereo cue/headphone scratch buffers (zero RT heap allocation).
    cue_scratch_l: [f32; DEFAULT_BLOCK_FRAMES],
    cue_scratch_r: [f32; DEFAULT_BLOCK_FRAMES],
    /// 上一次同步增益门时使用的独奏监听模式（切换 SIP/PFL/AFL 时立即刷新）。
    last_solo_mode: SoloMode,
    /// 本量子 Cue 总线是否已写入至少一条 PFL/AFL 独奏抽头。
    cue_has_solo_tap: bool,
    /// 实时调制路由的包络跟随状态（零堆分配预分配）。
    mod_env_states: Box<[f32]>,
    /// 实时调制路由的逐轨音量比例平滑器。
    mod_gain_smoothers: Box<[ParamSmoother]>,
    /// 实时调制路由当前是否正在调制对应轨音量。
    mod_gain_active: Box<[bool]>,
    /// 实时调制路由当前是否正在调制对应轨声像。
    mod_pan_active: Box<[bool]>,
    /// 主总线调制路由的音量比例平滑器。
    mod_master_gain: ParamSmoother,
    /// 主总线当前是否有激活的音量调制路由。
    mod_master_gain_active: bool,
    /// 主总线当前是否有激活的声像调制路由。
    mod_master_pan_active: bool,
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
    exciter_pool: Box<[Exciter]>,
    armed_exciters: Box<[(EntityId, bool)]>,
    armed_exciter_slots: usize,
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
    armed_limiter_params: Box<[LimiterParams]>,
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
    lane_exciter_pool: Box<[Exciter]>,
    armed_lane_exciters: Box<[bool]>,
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
            let is_last_chunk = offset + frames >= total_frames;
            let mut tb_l = [0.0_f32; DEFAULT_BLOCK_FRAMES];
            let mut tb_r = [0.0_f32; DEFAULT_BLOCK_FRAMES];
            let have_input_buf = self.render_block(frames, is_last_chunk, &mut tb_l, &mut tb_r);
            let (left, right) = self.block.stereo_mut();
            let n = frames.min(left.len());
            self.band_solo
                .process_in_place(&mut left[..n], &mut right[..n]);
            if !self.monitor_bypass {
                let (solo_mode, cue_gain, cue_mute, talkback_active, talkback_dim, monitor_level) =
                    self.monitor.snapshot_cue();
                let cue_on_main = self.monitor.cue_audition_on_main();
                let (bus, bus_gain, bus_mute) = self.monitor.snapshot_bus();
                let (dim, mono, side) = self.monitor.snapshot();
                if channels >= 4 || (channels == 2 && cue_on_main) {
                    if solo_mode == SoloMode::Sip || !self.cue_has_solo_tap {
                        self.cue_scratch_l[..n].copy_from_slice(&left[..n]);
                        self.cue_scratch_r[..n].copy_from_slice(&right[..n]);
                    }
                    if talkback_active && have_input_buf {
                        for i in 0..n {
                            self.cue_scratch_l[i] += tb_l[i];
                            self.cue_scratch_r[i] += tb_r[i];
                        }
                    }
                    self.monitor_smoothers.apply_cue(
                        &mut self.cue_scratch_l[..n],
                        &mut self.cue_scratch_r[..n],
                        cue_gain,
                        cue_mute,
                    );
                    if channels == 2 && cue_on_main {
                        left[..n].copy_from_slice(&self.cue_scratch_l[..n]);
                        right[..n].copy_from_slice(&self.cue_scratch_r[..n]);
                    }
                }
                let effective_dim = dim || (talkback_active && talkback_dim);
                let effective_bus_gain = bus_gain * monitor_level;
                self.monitor_smoothers.apply(
                    &mut left[..n],
                    &mut right[..n],
                    bus,
                    effective_bus_gain,
                    bus_mute,
                    effective_dim,
                    mono,
                    side,
                );
                let translation_profile = self.monitor.translation_profile();
                let streaming_norm_preview = self.monitor.streaming_norm_preview();
                let streaming_norm_gain = self.monitor.streaming_norm_gain();
                self.monitor_smoothers.apply_translation_and_streaming(
                    &mut left[..n],
                    &mut right[..n],
                    translation_profile,
                    streaming_norm_preview,
                    streaming_norm_gain,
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
                        let sample = if channels >= 4 && !self.monitor_bypass && channel == 2 {
                            self.cue_scratch_l[frame]
                        } else if channels >= 4 && !self.monitor_bypass && channel == 3 {
                            self.cue_scratch_r[frame]
                        } else {
                            self.block.get(channel, frame).unwrap_or(0.0)
                        };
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
}

#[cfg(test)]
mod input_monitor_256_tests {
    use super::*;
    use crate::input_monitor::input_monitor_channel;
    use crate::meter::meter_channel;
    use crate::snapshot::SnapshotSlot;

    #[test]
    fn input_monitor_256_frame_outputs_both_halves_and_feeds_master_meter() {
        let project = yeban_model::samples::default_project();
        let master_id = project.master_bus_track_id;
        let snapshot = Arc::new(EngineSnapshot::from_project(&project, 1).expect("snapshot"));
        let slot = SnapshotSlot::from_arc(snapshot);
        let (events_tx, events_rx) = crate::ring::event_channel(64);
        drop(events_tx);
        let (meter_pub, mut meter_col) = meter_channel(1024);
        let (retire_prod, _retire_q) = crate::snapshot::retire_channel(4);
        let mut runtime = EngineRuntime::new(&slot, retire_prod, events_rx, meter_pub);

        let controls = Arc::new(InputMonitorControls::new());
        controls.set_enabled(true);
        controls.set_armed(true);
        controls.set_gain(1.0);
        controls.set_device_lost(false);
        runtime.attach_input_monitor_controls(Arc::clone(&controls));

        let (mut producer, receiver) = input_monitor_channel(&controls, 1024, 2);
        let input = vec![0.5_f32; 256 * 2];
        let _ = producer.push(&input, 2);
        runtime.input_monitor_receiver = Some(receiver);

        let mut out = vec![0.0_f32; 256 * 2];
        runtime.process_quantum(&mut out, 2);

        let first_half_peak = out[..128 * 2]
            .iter()
            .fold(0.0_f32, |acc, s| acc.max(s.abs()));
        let second_half_peak = out[128 * 2..]
            .iter()
            .fold(0.0_f32, |acc, s| acc.max(s.abs()));
        assert!(
            first_half_peak > 0.05,
            "first 128 frames must contain input monitor audio, got {first_half_peak}"
        );
        assert!(
            second_half_peak > 0.05,
            "second 128 frames must not be chopped to silence, got {second_half_peak}"
        );

        let mut scratch = [MeterFrame::measure(EntityId::new(), 0, &[]); 64];
        let count = meter_col.tick(&mut scratch);
        let master_peak = scratch[..count]
            .iter()
            .filter(|f| f.node == master_id)
            .fold(0.0_f32, |acc, f| acc.max(f.peak));
        assert!(
            master_peak > 0.05,
            "master meter must reflect summed input monitor audio, got {master_peak}"
        );
    }
}
