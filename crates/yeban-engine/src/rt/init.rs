//! `EngineRuntime` 构造与预分配初始化（全部堆分配发生在控制线程）。

use std::sync::Arc;

use yeban_dsp::band_solo::BandSoloFilter;
use yeban_dsp::oversample::OS_TAPS;
use yeban_dsp::smoothing::ParamSmoother;
use yeban_model::EntityId;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::cc_state::TrackControlChangeBank;
use crate::graph::{CompensationBank, EdgeBank, PhaseBank};
use crate::input_monitor::{InputMonitorControls, InputMonitorHandoverStats};
use crate::insert::{
    AmpCab, BitCrusher, CANONICAL_INSERT_STAGES, Clipper, CombFilter, CombParams,
    ConvolutionReverb, CrushParams, DeEsser, Delay, DelayParams, Exciter, InsertLimiter,
    LimiterParams, Modulation, MultibandComp, NoiseGate, NoiseGateParams, NoiseParams, NoiseSource,
    Reverb, SampleDelay, TapeSaturation, TransientParams, TransientShaper, VocalRider,
    VocalShifter,
};
use crate::meter::{MeterBank, MeterFrame, MeterPublisher, SCRATCH_METERS};
use crate::metronome::MetronomeVoice;
use crate::mixer::{BusLimiter, MonitorControls, MonitorSmoothers, PanLaw};
use crate::param::{ParamTable, SEND_SLOTS};
use crate::ring::{EngineEvent, EventReceiver, SCRATCH_EVENTS};
use crate::snapshot::{RetireProducer, SnapshotReader, SnapshotSlot};
use crate::stats_mirror::EngineStatsMirror;
use crate::synth::{MAX_TRACK_SLOTS, SynthEngine};
use crate::transport::{Transport, TransportMirror};

use super::pdc::LanePdcBank;
use super::stats::CallbackTimeHistogram;
use super::{
    EngineRuntime, INSERT_POOL_HEADROOM, INSERT_SLOTS, LANE_INSERT_POOL_HEADROOM,
    LANE_INSERT_SLOTS, LANE_KEY_TAP_SLOTS, MAX_PDC_DELAY_FRAMES, MAX_PHASE_DELAY_FRAMES, PDC_SLOTS,
};

impl EngineRuntime {
    /// 构造运行时（控制线程）：把快照读端、退役队列、事件端与各路镜像装起来。
    #[must_use]
    pub fn new(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
    ) -> Self {
        *Self::new_boxed_with_track_slots(
            slot,
            retire,
            events,
            meters,
            crate::synth::DEFAULT_TRACK_SLOTS,
        )
    }

    /// ⭐ **装箱构造**：`size_of::<EngineRuntime>()`（本机 = `58752 B`）那一份值
    #[must_use]
    pub fn new_boxed(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
    ) -> Box<Self> {
        Self::new_boxed_with_track_slots(
            slot,
            retire,
            events,
            meters,
            crate::synth::DEFAULT_TRACK_SLOTS,
        )
    }

    /// 与 [`Self::new_boxed`] 相同，但**显式指定声部池的轨道槽数**。
    pub fn new_boxed_with_track_slots(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
        track_slots: usize,
    ) -> Box<Self> {
        let mut place = Box::<Self>::new_uninit();
        // SAFETY: `write_into` 的有效性前提由本函数满足（`place` 是堆上一块有效、对齐、
        // 未初始化的 `Self`），它写满全部字段；`Box::assume_init` 再把
        // `Box<MaybeUninit<Self>>` 变成 `Box<Self>`（⛔ 不搬值、⛔ 不复制）。
        unsafe {
            Self::write_into(
                place.as_mut_ptr(),
                slot,
                retire,
                events,
                meters,
                track_slots,
            );
            place.assume_init()
        }
    }

    /// 构造期**唯一的**字段写入点（[`Self::new`] 与 [`Self::new_boxed`] 共用）。
    unsafe fn write_into(
        dst: *mut Self,
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
        events: EventReceiver,
        meters: MeterPublisher,
        track_slots: usize,
    ) {
        let track_slots =
            track_slots.clamp(crate::synth::MIN_TRACK_SLOTS, crate::synth::MAX_TRACK_SLOTS);
        let armed_reverb_sample_rate = slot.current().sample_rate();
        let pool_track_count = slot.current().tracks().len().max(1);
        let insert_pool_slots = pool_track_count
            .saturating_add(INSERT_POOL_HEADROOM)
            .clamp(1, INSERT_SLOTS);
        let pool_lane_groups = slot
            .current()
            .lane_chains()
            .values()
            .flatten()
            .filter(|group| !group.insert().is_empty())
            .count();
        let lane_pool_slots = pool_lane_groups
            .saturating_add(LANE_INSERT_POOL_HEADROOM)
            .clamp(1, LANE_INSERT_SLOTS);
        let mut reverb_pool: Vec<Reverb> = Vec::with_capacity(insert_pool_slots);
        for _ in 0..insert_pool_slots {
            let mut reverb = Reverb::new();
            reverb.set_sample_rate(armed_reverb_sample_rate as f32);
            reverb_pool.push(reverb);
        }
        let reverb_pool = reverb_pool.into_boxed_slice();
        // SAFETY: `dst` 有效、对齐、未初始化；本字段（`@drained reverb_pool`）在此只写
        // 这一次，且发生在 `write_fields!` 的穷尽解构**之前** ⇒ 解构时它已初始化。
        unsafe {
            core::ptr::write(core::ptr::addr_of_mut!((*dst).reverb_pool), reverb_pool);
        }
        let armed_tape_sample_rate = armed_reverb_sample_rate;
        let mut tape_pool: Vec<TapeSaturation> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut tape = TapeSaturation::new();
            tape.configure(armed_tape_sample_rate as f32);
            tape_pool.push(tape);
        }
        let tape_pool = tape_pool.into_boxed_slice();
        let mut clipper_pool: Vec<Clipper> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut clipper = Clipper::new();
            clipper.configure(armed_reverb_sample_rate as f32);
            clipper_pool.push(clipper);
        }
        let clipper_pool = clipper_pool.into_boxed_slice();
        let amp_cab_pool = (0..INSERT_SLOTS)
            .map(|_| AmpCab::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let multiband_pool = (0..INSERT_SLOTS)
            .map(|_| MultibandComp::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let deesser_pool = (0..INSERT_SLOTS)
            .map(|_| DeEsser::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let exciter_pool = (0..INSERT_SLOTS)
            .map(|_| Exciter::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let max_pool_sr = armed_reverb_sample_rate.max(192_000) as f32;
        let vocal_rider_pool = (0..INSERT_SLOTS)
            .map(|_| {
                let mut rider = VocalRider::new(max_pool_sr);
                rider.set_sample_rate(armed_reverb_sample_rate as f32);
                rider
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let vocal_shifter_pool = (0..INSERT_SLOTS)
            .map(|_| {
                let mut shifter = VocalShifter::new(max_pool_sr);
                shifter.set_sample_rate(armed_reverb_sample_rate as f32);
                shifter
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let mut gate_pool: Vec<NoiseGate> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            gate_pool.push(NoiseGate::new(
                NoiseGateParams::default(),
                armed_reverb_sample_rate as f32,
            ));
        }
        let gate_pool = gate_pool.into_boxed_slice();
        let mut limiter_pool: Vec<InsertLimiter> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            limiter_pool.push(InsertLimiter::with_config(
                LimiterParams::default().config(armed_reverb_sample_rate as f32),
            ));
        }
        let limiter_pool = limiter_pool.into_boxed_slice();
        let transient_pool = vec![TransientShaper::new(); INSERT_SLOTS].into_boxed_slice();
        let crusher_pool = vec![BitCrusher::new(); INSERT_SLOTS].into_boxed_slice();
        let mut comb_pool: Vec<[CombFilter; 2]> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut l = CombFilter::new();
            l.prepare(yeban_dsp::comb::MAX_SR);
            let mut r = CombFilter::new();
            r.prepare(yeban_dsp::comb::MAX_SR);
            comb_pool.push([l, r]);
        }
        let comb_pool = comb_pool.into_boxed_slice();
        let mut noise_pool: Vec<NoiseSource> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            noise_pool.push(NoiseSource::new(NoiseParams::default()));
        }
        let noise_pool = noise_pool.into_boxed_slice();
        let sample_delay_capacity = slot
            .current()
            .inserts()
            .values()
            .flat_map(|insert| insert.sample_delay())
            .map(|params| params.delay_samples)
            .chain(
                slot.current()
                    .lane_chains()
                    .values()
                    .flatten()
                    .flat_map(|group| group.insert().sample_delay())
                    .map(|params| params.delay_samples),
            )
            .max()
            .unwrap_or(0);
        let mut sample_delay_pool: Vec<SampleDelay> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            let mut device = SampleDelay::new();
            device.configure_with_capacity(armed_reverb_sample_rate as f32, sample_delay_capacity);
            sample_delay_pool.push(device);
        }
        let sample_delay_pool = sample_delay_pool.into_boxed_slice();
        let armed_delay_sample_rate = armed_reverb_sample_rate;
        let mut delay_pool: Vec<Delay> = Vec::with_capacity(insert_pool_slots);
        for _ in 0..insert_pool_slots {
            let mut delay = Delay::new();
            delay.configure(armed_delay_sample_rate as f32);
            delay_pool.push(delay);
        }
        let delay_pool = delay_pool.into_boxed_slice();
        let armed_conv_sample_rate = armed_reverb_sample_rate;
        let conv_placeholder_frames = crate::insert::convolution_ir_frames(armed_conv_sample_rate);
        let placeholder = vec![0.0f32; conv_placeholder_frames];
        let mut conv_pool: Vec<ConvolutionReverb> = Vec::with_capacity(insert_pool_slots);
        for _ in 0..insert_pool_slots {
            let mut conv = ConvolutionReverb::new();
            conv.set_sample_rate(armed_conv_sample_rate as f32);
            conv.set_impulse_response(&placeholder, &placeholder, &placeholder, &placeholder);
            conv_pool.push(conv);
        }
        let conv_pool = conv_pool.into_boxed_slice();
        let mut lane_reverb_pool: Vec<Reverb> = Vec::with_capacity(lane_pool_slots);
        for _ in 0..lane_pool_slots {
            let mut reverb = Reverb::new();
            reverb.set_sample_rate(armed_reverb_sample_rate as f32);
            lane_reverb_pool.push(reverb);
        }
        let lane_reverb_pool = lane_reverb_pool.into_boxed_slice();
        let mut lane_sample_delay_pool: Vec<SampleDelay> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut device = SampleDelay::new();
            device.configure_with_capacity(armed_reverb_sample_rate as f32, sample_delay_capacity);
            lane_sample_delay_pool.push(device);
        }
        let lane_sample_delay_pool = lane_sample_delay_pool.into_boxed_slice();
        let mut lane_conv_pool: Vec<ConvolutionReverb> = Vec::with_capacity(lane_pool_slots);
        for _ in 0..lane_pool_slots {
            let mut conv = ConvolutionReverb::new();
            conv.set_sample_rate(armed_conv_sample_rate as f32);
            conv.set_impulse_response(&placeholder, &placeholder, &placeholder, &placeholder);
            lane_conv_pool.push(conv);
        }
        let lane_conv_pool = lane_conv_pool.into_boxed_slice();
        let mut lane_tape_pool: Vec<TapeSaturation> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut tape = TapeSaturation::new();
            tape.configure(armed_reverb_sample_rate as f32);
            lane_tape_pool.push(tape);
        }
        let lane_tape_pool = lane_tape_pool.into_boxed_slice();
        let mut lane_delay_pool: Vec<Delay> = Vec::with_capacity(lane_pool_slots);
        for _ in 0..lane_pool_slots {
            let mut delay = Delay::new();
            delay.configure(armed_reverb_sample_rate as f32);
            lane_delay_pool.push(delay);
        }
        let lane_delay_pool = lane_delay_pool.into_boxed_slice();
        let mut lane_modulation_pool: Vec<Modulation> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_modulation_pool.push(Modulation::new(armed_reverb_sample_rate as f32));
        }
        let lane_modulation_pool = lane_modulation_pool.into_boxed_slice();
        let mut lane_clipper_pool: Vec<Clipper> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut clipper = Clipper::new();
            clipper.configure(armed_reverb_sample_rate as f32);
            lane_clipper_pool.push(clipper);
        }
        let lane_clipper_pool = lane_clipper_pool.into_boxed_slice();
        let lane_amp_cab_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| AmpCab::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_multiband_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| MultibandComp::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_deesser_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| DeEsser::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_exciter_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| Exciter::new(armed_reverb_sample_rate as f32))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_vocal_rider_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| {
                let mut rider = VocalRider::new(max_pool_sr);
                rider.set_sample_rate(armed_reverb_sample_rate as f32);
                rider
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let lane_vocal_shifter_pool = (0..LANE_INSERT_SLOTS)
            .map(|_| {
                let mut shifter = VocalShifter::new(max_pool_sr);
                shifter.set_sample_rate(armed_reverb_sample_rate as f32);
                shifter
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let mut lane_gate_pool: Vec<NoiseGate> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_gate_pool.push(NoiseGate::new(
                NoiseGateParams::default(),
                armed_reverb_sample_rate as f32,
            ));
        }
        let lane_gate_pool = lane_gate_pool.into_boxed_slice();
        let mut lane_limiter_pool: Vec<InsertLimiter> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_limiter_pool.push(InsertLimiter::with_config(
                LimiterParams::default().config(armed_reverb_sample_rate as f32),
            ));
        }
        let lane_limiter_pool = lane_limiter_pool.into_boxed_slice();
        let lane_transient_pool =
            vec![TransientShaper::new(); LANE_INSERT_SLOTS].into_boxed_slice();
        let lane_crusher_pool = vec![BitCrusher::new(); LANE_INSERT_SLOTS].into_boxed_slice();
        let mut lane_comb_pool: Vec<[CombFilter; 2]> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            let mut l = CombFilter::new();
            l.prepare(yeban_dsp::comb::MAX_SR);
            let mut r = CombFilter::new();
            r.prepare(yeban_dsp::comb::MAX_SR);
            lane_comb_pool.push([l, r]);
        }
        let lane_comb_pool = lane_comb_pool.into_boxed_slice();
        let mut lane_noise_pool: Vec<NoiseSource> = Vec::with_capacity(LANE_INSERT_SLOTS);
        for _ in 0..LANE_INSERT_SLOTS {
            lane_noise_pool.push(NoiseSource::new(NoiseParams::default()));
        }
        let lane_noise_pool = lane_noise_pool.into_boxed_slice();
        let mut modulation_pool: Vec<Modulation> = Vec::with_capacity(INSERT_SLOTS);
        for _ in 0..INSERT_SLOTS {
            modulation_pool.push(Modulation::new(armed_reverb_sample_rate as f32));
        }
        let modulation_pool = modulation_pool.into_boxed_slice();
        let params = ParamTable::with_slots(armed_reverb_sample_rate as f32, track_slots);
        let armed_master = slot.current().master();
        let armed_bpm = {
            let bpm = slot.current().bpm();
            if bpm.is_finite() && bpm > 0.0 {
                bpm
            } else {
                yeban_model::project::DEFAULT_BPM
            }
        };
        macro_rules! write_fields {
            (@drained $($drained:ident),*; $( put!($field:ident, $value:expr); )*) => {{
                $(
                    // SAFETY: 调用方是本函数 —— `dst` 有效、对齐、未初始化；每个字段名在
                    // 本清单里恰好出现一次（`@drained` 那一组由本函数别处各写一次）
                    // ⇒ 每次展开都只写一个字段，写满后 `*dst` 完整初始化。
                    unsafe {
                        core::ptr::write(core::ptr::addr_of_mut!((*dst).$field), $value)
                    };
                )*
                // ⭐ **编译期字段普查**：穷尽解构（⛔ 无 `..`）⇒ 本清单必须与
                // `struct EngineRuntime` 的字段**逐个对上**，否则这一行不编译（报
                // "pattern requires .. due to inaccessible fields"）。⚠ 照它的提示补 `..`
                // 就等于把本断言**关掉** ⇒ 正确修法是**把漏掉的字段写回清单**。
                // 全部绑定为 `_` ⇒ 只读：⛔ 不搬值、⛔ 不分配、⛔ 不改任何字段。
                // SAFETY: 上面已把**全部**字段各写一次（`@drained` 那一组由本函数别处
                // 各写一次）⇒ `*dst` 是一份合法、已初始化的 `Self` ⇒ 取共享引用合法。
                let Self { $($drained: _,)* $($field: _,)* } = unsafe { &*dst };
            }};
        }
        write_fields! {
            @drained reverb_pool;
            put!(snapshot, SnapshotReader::attach(slot, retire));
            put!(audition, None);
            put!(audition_active, false);
            put!(clip_launch_active, false);
            put!(clip_launch_started, false);
            put!(clip_launch_start_transport, false);
            put!(clip_launch_end_frame, None);
            put!(pending_launch, None);
            put!(scene_launches_applied, 0);
            put!(active_scene_id, None);
            put!(scene_slots_applied, 0);
            put!(pending_handoff, None);
            put!(handoffs_applied, 0);
            put!(events, events);
            put!(control_change, TrackControlChangeBank::new());
            put!(meters, meters);
            put!(block, AudioBlock::new());
            put!(
                band_solo,
                BandSoloFilter::new(armed_reverb_sample_rate as f32)
            );
            put!(monitor, Arc::new(MonitorControls::new()));
            put!(monitor_bypass, false);
            put!(monitor_smoothers, MonitorSmoothers::new(yeban_dsp::DEFAULT_SAMPLE_RATE_F32));
            put!(input_monitor, Arc::new(InputMonitorControls::new()));
            put!(input_monitor_receiver, None);
            put!(input_monitor_handover, None);
            put!(input_monitor_retire, None);
            put!(input_monitor_staged, None);
            put!(input_monitor_pending_retire, None);
            put!(
                input_monitor_handover_stats,
                InputMonitorHandoverStats::default()
            );
            put!(scratch_events, [EngineEvent::IDLE; SCRATCH_EVENTS]);
            put!(scratch_meters, [MeterFrame::default(); SCRATCH_METERS]);
            put!(track_scratch, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(track_scratch_r, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(cue_scratch_l, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(cue_scratch_r, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(last_solo_mode, crate::mixer::SoloMode::Sip);
            put!(cue_has_solo_tap, false);
            put!(
                mod_env_states,
                vec![0.0f32; super::MAX_MOD_ROUTES].into_boxed_slice()
            );
            put!(
                mod_gain_smoothers,
                (0..MAX_TRACK_SLOTS)
                    .map(|_| {
                        let mut s =
                            ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32);
                        s.snap_to(1.0);
                        s
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice()
            );
            put!(
                mod_gain_active,
                vec![false; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                mod_pan_active,
                vec![false; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(mod_master_gain, {
                let mut s = ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32);
                s.snap_to(1.0);
                s
            });
            put!(mod_master_gain_active, false);
            put!(mod_master_pan_active, false);
            put!(rt_pool, crate::rt_pool::RtSubgraphPool::auto());
            put!(
                parallel_scratch_l,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; crate::synth::MAX_PARALLEL_TRACK_JOBS]
                    .into_boxed_slice()
            );
            put!(
                parallel_scratch_r,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; crate::synth::MAX_PARALLEL_TRACK_JOBS]
                    .into_boxed_slice()
            );
            put!(
                routing_buses,
                vec![AudioBlock::new(); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                node_stash,
                vec![AudioBlock::new(); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                key_taps,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                key_taps_r,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(
                key_tap_filled,
                vec![false; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(bank, MeterBank::new());
            put!(synth, SynthEngine::with_track_slots(yeban_model::DEFAULT_SAMPLE_RATE_HZ, track_slots));
            put!(
                transport,
                Transport::free_running(yeban_model::DEFAULT_SAMPLE_RATE_HZ, armed_bpm)
            );
            put!(transport_mirror, Arc::new(TransportMirror::new()));
            put!(stats_mirror, Arc::new(EngineStatsMirror::new()));
            put!(limiter, BusLimiter::new());
            put!(limiter_was_enabled, false);
            put!(
                pdc,
                CompensationBank::preallocated(PDC_SLOTS, MAX_PDC_DELAY_FRAMES)
            );
            put!(
                edge_pdc,
                EdgeBank::preallocated(PDC_SLOTS, MAX_PDC_DELAY_FRAMES)
            );
            put!(lane_pdc, LanePdcBank::preallocated());
            put!(pdc_unarmed_nodes, 0);
            put!(pdc_edge_unarmed_edges, 0);
            put!(pdc_edge_clamped_frames, 0);
            put!(pdc_clamped_frames, 0);
            put!(lane_pdc_unarmed_groups, 0);
            put!(lane_pdc_clamped_frames, 0);
            put!(
                phase_bank,
                PhaseBank::preallocated(PDC_SLOTS, MAX_PHASE_DELAY_FRAMES)
            );
            put!(phase_unarmed_nodes, 0);
            put!(phase_clamped_frames, 0);
            put!(pdc_alignment_frames, 0);
            put!(engine_output_latency_frames, 0);
            put!(xrun_count, 0);
            put!(max_gap_frames, 0);
            put!(armed_pan_law, PanLaw::default());
            put!(
                armed_pan_gains,
                vec![(EntityId::default(), 1.0f32, 1.0f32); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(armed_pan_slots, 0);
            put!(
                armed_pan_l,
                vec![ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32); MAX_TRACK_SLOTS]
                    .into_boxed_slice()
            );
            put!(
                armed_pan_r,
                vec![ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32); MAX_TRACK_SLOTS]
                    .into_boxed_slice()
            );
            put!(
                armed_pan_armed,
                vec![false; MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(pan_automation_frames, 0);
            put!(stereo_track_frames, 0);
            put!(bus_insert_frames, 0);
            put!(pan_automation_value_rejects, 0);
            put!(pan_automation_resets, 0);
            put!(
                armed_sends,
                [(EntityId::default(), 1.0); SEND_SLOTS]
            );
            put!(armed_send_slots, 0);
            put!(
                armed_send_gain,
                core::array::from_fn(|_| ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32))
            );
            put!(armed_send_armed, [false; SEND_SLOTS]);
            put!(
                armed_send_replay,
                core::array::from_fn(|_| ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32))
            );
            put!(send_advanced, [false; SEND_SLOTS]);
            put!(send_automation_frames, 0);
            put!(send_automation_value_rejects, 0);
            put!(send_automation_resets, 0);
            put!(send_capacity_drops, 0);
            put!(armed_master_gain, 1.0);
            put!(armed_master_pan_left, 1.0);
            put!(armed_master_pan_right, 1.0);
            put!(
                armed_master_pan_l,
                ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32)
            );
            put!(
                armed_master_pan_r,
                ParamSmoother::with_default_time(yeban_dsp::DEFAULT_SAMPLE_RATE_F32)
            );
            put!(armed_master_pan_armed, false);
            put!(master_pan_automation_frames, 0);
            put!(master_pan_automation_value_rejects, 0);
            put!(armed_metronome_enabled, false);
            put!(armed_metronome_ticks_per_beat, 0);
            put!(armed_metronome_beats_per_bar, 0);
            put!(armed_metronome_grid_digest, 0);
            put!(metronome, MetronomeVoice::new());
            put!(limiter_gain_reductions, 0);
            put!(limiter_max_reduction, 0.0);
            put!(limiter_current_reduction, 0.0);
            put!(
                armed_strips,
                vec![(EntityId::default(), None); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_insert_slots, 0);
            put!(strip_output_gain_events, 0);
            put!(strip_output_gain_value_rejects, 0);
            put!(
                armed_reverbs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_reverb_slots, 0);
            put!(armed_reverb_sample_rate, armed_reverb_sample_rate);
            put!(reverb_scratch, [[0.0; DEFAULT_BLOCK_FRAMES]; 2]);
            put!(tape_pool, tape_pool);
            put!(clipper_pool, clipper_pool);
            put!(
                armed_clippers,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_clipper_slots, 0);
            put!(amp_cab_pool, amp_cab_pool);
            put!(
                armed_amp_cabs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_amp_cab_slots, 0);
            put!(multiband_pool, multiband_pool);
            put!(
                armed_multibands,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_multiband_slots, 0);
            put!(deesser_pool, deesser_pool);
            put!(
                armed_deessers,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_deesser_slots, 0);
            put!(exciter_pool, exciter_pool);
            put!(
                armed_exciters,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_exciter_slots, 0);
            put!(vocal_rider_pool, vocal_rider_pool);
            put!(
                armed_vocal_riders,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_vocal_rider_slots, 0);
            put!(vocal_shifter_pool, vocal_shifter_pool);
            put!(
                armed_vocal_shifters,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_vocal_shifter_slots, 0);
            put!(gate_pool, gate_pool);
            put!(
                armed_gates,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_gate_slots, 0);
            put!(limiter_pool, limiter_pool);
            put!(
                armed_limiters,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_limiter_slots, 0);
            put!(
                armed_limiter_params,
                vec![LimiterParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(transient_pool, transient_pool);
            put!(
                armed_transients,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_transient_slots, 0);
            put!(
                armed_transient_params,
                vec![TransientParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(crusher_pool, crusher_pool);
            put!(
                armed_crushers,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_crusher_slots, 0);
            put!(
                armed_crusher_params,
                vec![CrushParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(comb_pool, comb_pool);
            put!(
                armed_combs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_comb_slots, 0);
            put!(
                armed_comb_params,
                vec![CombParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(noise_pool, noise_pool);
            put!(
                armed_noises,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_noise_slots, 0);
            put!(
                armed_noise_params,
                vec![NoiseParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_tapes,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_tape_slots, 0);
            put!(armed_tape_sample_rate, armed_tape_sample_rate);
            put!(tape_io, [[0.0; DEFAULT_BLOCK_FRAMES]; 2]);
            put!(tape_upsampled, [0.0; 2 * DEFAULT_BLOCK_FRAMES]);
            put!(
                tape_scratch,
                [0.0; OS_TAPS - 1 + 2 * DEFAULT_BLOCK_FRAMES]
            );
            put!(sample_delay_pool, sample_delay_pool);
            put!(
                armed_sample_delays,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_sample_delay_slots, 0);
            put!(sample_delay_capacity, sample_delay_capacity);
            put!(conv_pool, conv_pool);
            put!(
                armed_convs,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_conv_slots, 0);
            put!(armed_conv_ir_hashes, vec![0u64; INSERT_SLOTS].into_boxed_slice());
            put!(armed_conv_sample_rate, armed_conv_sample_rate);
            put!(conv_scratch, [0.0; 2 * DEFAULT_BLOCK_FRAMES]);
            put!(delay_pool, delay_pool);
            put!(
                armed_delays,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_delay_slots, 0);
            put!(armed_delay_sample_rate, armed_delay_sample_rate);
            put!(
                armed_delay_params,
                vec![DelayParams::default(); INSERT_SLOTS].into_boxed_slice()
            );
            put!(delay_scratch, [[0.0; DEFAULT_BLOCK_FRAMES]; 2]);
            put!(modulation_pool, modulation_pool);
            put!(
                armed_modulations,
                vec![(EntityId::default(), false); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_modulation_slots, 0);
            put!(insert_gain_reductions, 0);
            put!(insert_max_reduction_db, 0.0);
            put!(insert_current_reduction_db, 0.0);
            put!(insert_detector_level_db, None);
            put!(insert_strip_frames, 0);
            put!(insert_strip_capacity_drops, 0);
            put!(insert_reverb_frames, 0);
            put!(insert_reverb_rate_rejects, 0);
            put!(insert_reverb_capacity_drops, 0);
            put!(insert_sample_delay_frames, 0);
            put!(insert_sample_delay_capacity_rejects, 0);
            put!(insert_sample_delay_capacity_drops, 0);
            put!(insert_convolution_frames, 0);
            put!(insert_convolution_rejects, 0);
            put!(insert_convolution_capacity_drops, 0);
            put!(insert_tape_frames, 0);
            put!(insert_tape_capacity_drops, 0);
            put!(insert_delay_frames, 0);
            put!(insert_delay_rate_rejects, 0);
            put!(insert_delay_capacity_drops, 0);
            put!(master_insert_frames, 0);
            put!(
                armed_lane_strips,
                vec![(EntityId::default(), 0u8, None); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_lane_slots, 0);
            put!(lane_reverb_pool, lane_reverb_pool);
            put!(
                armed_lane_reverbs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_sample_delay_pool, lane_sample_delay_pool);
            put!(
                armed_lane_sample_delays,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_conv_pool, lane_conv_pool);
            put!(
                armed_lane_convs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_conv_ir_hashes,
                vec![0u64; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_tape_pool, lane_tape_pool);
            put!(
                armed_lane_tapes,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_delay_pool, lane_delay_pool);
            put!(
                armed_lane_delays,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_delay_params,
                vec![DelayParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_modulation_pool, lane_modulation_pool);
            put!(
                armed_lane_modulations,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_clipper_pool, lane_clipper_pool);
            put!(
                armed_lane_clippers,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_amp_cab_pool, lane_amp_cab_pool);
            put!(
                armed_lane_amp_cabs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_multiband_pool, lane_multiband_pool);
            put!(
                armed_lane_multibands,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_deesser_pool, lane_deesser_pool);
            put!(
                armed_lane_deessers,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_exciter_pool, lane_exciter_pool);
            put!(
                armed_lane_exciters,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_vocal_rider_pool, lane_vocal_rider_pool);
            put!(
                armed_lane_vocal_riders,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_vocal_shifter_pool, lane_vocal_shifter_pool);
            put!(
                armed_lane_vocal_shifters,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_gate_pool, lane_gate_pool);
            put!(
                armed_lane_gates,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_track_stage_orders,
                vec![(EntityId::default(), (CANONICAL_INSERT_STAGES, 0)); INSERT_SLOTS].into_boxed_slice()
            );
            put!(armed_track_stage_order_slots, 0);
            put!(
                armed_lane_stage_orders,
                vec![(CANONICAL_INSERT_STAGES, CANONICAL_INSERT_STAGES.len() as u8); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_limiter_pool, lane_limiter_pool);
            put!(
                armed_lane_limiters,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_transient_pool, lane_transient_pool);
            put!(
                armed_lane_transients,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_transient_params,
                vec![TransientParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_crusher_pool, lane_crusher_pool);
            put!(
                armed_lane_crushers,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_crusher_params,
                vec![CrushParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_comb_pool, lane_comb_pool);
            put!(
                armed_lane_combs,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_comb_params,
                vec![CombParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(lane_noise_pool, lane_noise_pool);
            put!(
                armed_lane_noises,
                vec![false; LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                armed_lane_noise_params,
                vec![NoiseParams::default(); LANE_INSERT_SLOTS].into_boxed_slice()
            );
            put!(
                lane_active_tracks,
                vec![EntityId::default(); MAX_TRACK_SLOTS].into_boxed_slice()
            );
            put!(lane_active_track_count, 0);
            put!(lane_scratch, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(lane_scratch_r, [0.0; DEFAULT_BLOCK_FRAMES]);
            put!(
                lane_key_taps_l,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; LANE_KEY_TAP_SLOTS].into_boxed_slice()
            );
            put!(
                lane_key_taps_r,
                vec![[0.0; DEFAULT_BLOCK_FRAMES]; LANE_KEY_TAP_SLOTS].into_boxed_slice()
            );
            put!(
                lane_key_tap_filled,
                vec![false; LANE_KEY_TAP_SLOTS].into_boxed_slice()
            );
            put!(lane_key_edges_declared, 0);
            put!(lane_key_edges_evaluated, 0);
            put!(lane_key_edges_unevaluated, 0);
            put!(lane_group_capacity_drops, 0);
            put!(insert_lane_multi_device_drops, 0);
            put!(lane_choke_fallbacks, 0);
            put!(lane_bus_fallbacks, 0);
            put!(lane_group_drops_seen, 0);
            put!(lane_insert_frames, 0);
            put!(params, params);
            put!(armed_master, armed_master);
            put!(armed_revision, None);
            put!(quanta, 0);
            put!(events_applied, 0);
            put!(note_steals, 0);
            put!(orphan_note_offs, 0);
            put!(event_bulk_pops, 0);
            put!(meter_frames, 0);
            put!(meter_bulk_publishes, 0);
            put!(meter_capacity_drops, 0);
            put!(ftz, None);
            put!(ftz_ready, false);
            put!(armed_quanta_per_second, None);
            put!(armed_sample_rate, 0);
            put!(callback_time, CallbackTimeHistogram::default());
            put!(armed_scheduled_notes, 0);
            put!(armed_note_schedule_drops, 0);
        }
        // 先发布一次初值：控制面在**第一次量子之前**就能读到"Playing / tick 0"，
        // 而不是一个与引擎实际状态不符的冷值（`TransportReading::cold`）。
        // SAFETY: 上面已把**全部**字段各写一次 ⇒ `*dst` 现在是一份合法、已初始化的
        // `EngineRuntime` ⇒ 取共享引用合法（`publish` 只读这两个字段）。
        let runtime: &Self = unsafe { &*dst };
        runtime.transport.publish(&runtime.transport_mirror);
        let cold = runtime.stats();
        runtime.stats_mirror.publish(&cold);
    }
}
