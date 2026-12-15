//! [`EngineStats`] 的**跨线程只读镜像**：控制面在音频线程之外读取引擎健康读数。

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::fpu::FtzDazOutcome;
use crate::rt::EngineStats;
use crate::transport::TransportState;

/// `Option<f32>` 打包后的"存在"位（高 32 位为 `1`）。
const SOME_FLAG: u64 = 1 << 32;

/// `Option<FtzDazOutcome>` 的编码：缺失。
const FTZ_NONE: u8 = 0;
/// `Option<FtzDazOutcome>` 的编码：[`FtzDazOutcome::Applied`]。
const FTZ_APPLIED: u8 = 1;
/// `Option<FtzDazOutcome>` 的编码：[`FtzDazOutcome::Unsupported`]。
const FTZ_UNSUPPORTED: u8 = 2;

/// `Option<f32>` → `(存在标记, 位模式)` 打包。`None` ⇒ `0`。
#[must_use]
const fn pack_optional_f32(value: Option<f32>) -> u64 {
    match value {
        Some(value) => SOME_FLAG | (value.to_bits() as u64),
        None => 0,
    }
}

/// 打包 → `Option<f32>`。存在标记不是 `1` 时一律回落 `None`（含"读到撕裂值"的情形）。
#[must_use]
const fn unpack_optional_f32(packed: u64) -> Option<f32> {
    if packed & SOME_FLAG == SOME_FLAG {
        Some(f32::from_bits(packed as u32))
    } else {
        None
    }
}

/// [`Option<FtzDazOutcome>`] → `u8`。`match` 是穷举的 ⇒ 新增枚举变体会**编译失败**。
#[must_use]
const fn encode_ftz(value: Option<FtzDazOutcome>) -> u8 {
    match value {
        None => FTZ_NONE,
        Some(FtzDazOutcome::Applied) => FTZ_APPLIED,
        Some(FtzDazOutcome::Unsupported) => FTZ_UNSUPPORTED,
    }
}

/// `u8` → [`Option<FtzDazOutcome>`]。未知编码回落 `None`（不发明第三种状态）。
#[must_use]
const fn decode_ftz(code: u8) -> Option<FtzDazOutcome> {
    match code {
        FTZ_APPLIED => Some(FtzDazOutcome::Applied),
        FTZ_UNSUPPORTED => Some(FtzDazOutcome::Unsupported),
        _ => None,
    }
}

/// [`TransportState`] → `u8`。
#[must_use]
const fn encode_transport(value: TransportState) -> u8 {
    value.code()
}

/// `u8` → [`TransportState`]。未知编码回落 [`TransportState::Stopped`]
#[must_use]
const fn decode_transport(code: u8) -> TransportState {
    TransportState::from_code(code)
}

/// [`EngineStats`] 的**跨线程只读镜像**。
pub struct EngineStatsMirror {
    quanta: AtomicU64,
    events_applied: AtomicU64,
    note_steals: AtomicU64,
    orphan_note_offs: AtomicU64,
    snapshot_switches: AtomicU64,
    /// ⭐ 量化场景启动的生效次数（与 `rt.rs` 的 `EngineStats::scene_launches_applied` 同源）。
    scene_launches_applied: AtomicU64,
    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：场景启动应用的行槽位数（与 `rt.rs` 的
    scene_slots_applied: AtomicU64,
    event_bulk_pops: AtomicU64,
    meter_frames: AtomicU64,
    meter_bulk_publishes: AtomicU64,
    meter_capacity_drops: AtomicU64,
    meter_dropped_frames: AtomicU64,
    ftz: AtomicU8,
    rendered_samples: AtomicU64,
    scheduled_notes: AtomicU64,
    note_schedule_drops: AtomicU64,
    track_drops: AtomicU64,
    notes_triggered: AtomicU64,
    poly_notes_triggered: AtomicU64,
    poly_active_voices: AtomicU64,
    voice_steals: AtomicU64,
    limiter_gain_reductions: AtomicU64,
    limiter_max_reduction_bits: AtomicU32,
    limiter_current_reduction_bits: AtomicU32,
    insert_gain_reductions: AtomicU64,
    insert_max_reduction_db_bits: AtomicU32,
    insert_current_reduction_db_bits: AtomicU32,
    insert_detector_level_db: AtomicU64,
    insert_strip_frames: AtomicU64,
    /// 通道条池轨槽容量丢弃数（与 `rt.rs` 的 `EngineStats::insert_strip_capacity_drops` 同源）。
    insert_strip_capacity_drops: AtomicU64,
    insert_reverb_frames: AtomicU64,
    insert_reverb_rate_rejects: AtomicU64,
    insert_reverb_capacity_drops: AtomicU64,
    insert_sample_delay_frames: AtomicU64,
    insert_sample_delay_capacity_rejects: AtomicU64,
    /// 采样延迟池轨槽容量丢弃数（与 `rt.rs` 的 `EngineStats::insert_sample_delay_capacity_drops` 同源）。
    insert_sample_delay_capacity_drops: AtomicU64,
    insert_convolution_frames: AtomicU64,
    insert_convolution_rejects: AtomicU64,
    insert_convolution_capacity_drops: AtomicU64,
    /// 磁带饱和处理帧数（与 `rt.rs` 的 `EngineStats::insert_tape_frames` 同源）。
    insert_tape_frames: AtomicU64,
    /// 磁带饱和池轨槽容量丢弃数（与 `rt.rs` 的 `EngineStats::insert_tape_capacity_drops` 同源）。
    insert_tape_capacity_drops: AtomicU64,
    /// 乒乓延迟处理帧数（与 `rt.rs` 的 `EngineStats::insert_delay_frames` 同源）。
    insert_delay_frames: AtomicU64,
    /// 延迟采样率拒绝数（与 `rt.rs` 的 `EngineStats::insert_delay_rate_rejects` 同源）。
    insert_delay_rate_rejects: AtomicU64,
    /// 延迟池轨槽容量丢弃数（与 `rt.rs` 的 `EngineStats::insert_delay_capacity_drops` 同源）。
    insert_delay_capacity_drops: AtomicU64,
    master_insert_frames: AtomicU64,
    /// ⭐ 期 5：lane 键边声明数（与 `rt.rs` 的 `EngineStats::lane_key_edges_declared` 同源）。
    lane_key_edges_declared: AtomicU64,
    /// ⭐ 期 5：lane 键边已求值数（与 `EngineStats::lane_key_edges_evaluated` 同源）。
    lane_key_edges_evaluated: AtomicU64,
    /// ⭐ 期 5：lane 键边未求值数（与 `EngineStats::lane_key_edges_unevaluated` 同源）。
    lane_key_edges_unevaluated: AtomicU64,
    /// ⭐ 期 5：lane 容量丢弃数（与 `EngineStats::lane_group_capacity_drops` 同源）。
    lane_group_capacity_drops: AtomicU64,
    /// lane 组链多设备丢弃数（与 `rt.rs` 的 `EngineStats::insert_lane_multi_device_drops` 同源）。
    insert_lane_multi_device_drops: AtomicU64,
    /// ⭐ 期 5：lane 掐尾组回退数（与 `EngineStats::lane_choke_fallbacks` 同源）。
    lane_choke_fallbacks: AtomicU64,
    /// ⭐ 期 5：lane 处理型总线回退数（与 `EngineStats::lane_bus_fallbacks` 同源）。
    lane_bus_fallbacks: AtomicU64,
    /// ⭐ 期 5：lane 组链处理帧数（与 `EngineStats::lane_insert_frames` 同源）。
    lane_insert_frames: AtomicU64,
    /// ⭐ stage 18：分声道渲染帧数（与 `rt.rs` 的 `EngineStats::stereo_track_frames` 同源）。
    stereo_track_frames: AtomicU64,
    /// ⭐ stage 20：总线插入链帧数（与 `rt.rs` 的 `EngineStats::bus_insert_frames` 同源）。
    bus_insert_frames: AtomicU64,
    param_gain_frames: AtomicU64,
    param_master_gain_frames: AtomicU64,
    param_gain_rejects: AtomicU64,
    param_unmapped_events: AtomicU64,
    param_capacity_drops: AtomicU64,
    pdc_unarmed_nodes: AtomicU64,
    /// ⭐ stage 26：逐边补偿池未武装的**边**数。
    pdc_edge_unarmed_edges: AtomicU64,
    /// ⭐ stage 26：逐边补偿被容量钳掉的帧数。
    pdc_edge_clamped_frames: AtomicU64,
    pdc_clamped_frames: AtomicU64,
    /// 逐件（lane）PDC 池未武装的组数（含余量源）。
    lane_pdc_unarmed_groups: AtomicU64,
    /// 逐件（lane）PDC 被单槽容量钳掉的补齐帧数。
    lane_pdc_clamped_frames: AtomicU64,
    pdc_processed_blocks: AtomicU64,
    phase_unarmed_nodes: AtomicU64,
    phase_clamped_frames: AtomicU64,
    phase_processed_blocks: AtomicU64,
    pdc_alignment_frames: AtomicU32,
    engine_output_latency_frames: AtomicU32,
    /// 见 `EngineStats::xrun_count`。
    xrun_count: AtomicU64,
    /// 见 `EngineStats::max_gap_frames`。
    max_gap_frames: AtomicU64,
    /// 见 `EngineStats::callback_time_p50_ns`。
    callback_time_p50_ns: AtomicU64,
    /// 见 `EngineStats::callback_time_p99_ns`。
    callback_time_p99_ns: AtomicU64,
    /// 见 `EngineStats::callback_time_p999_ns`。
    callback_time_p999_ns: AtomicU64,
    /// 见 `EngineStats::callback_time_max_ns`。
    callback_time_max_ns: AtomicU64,
    /// 见 `EngineStats::callback_time_over_budget`。
    callback_time_over_budget: AtomicU64,
    /// 见 `EngineStats::callback_time_over_70pct_budget`。
    callback_time_over_70pct_budget: AtomicU64,
    /// 见 `EngineStats::callback_time_samples`。
    callback_time_samples: AtomicU64,
    /// 见 `EngineStats::callback_time_budget_ns`。
    callback_time_budget_ns: AtomicU64,
    metronome_clicks: AtomicU64,
    drum_hits: AtomicU64,
    drum_triggers: AtomicU64,
    drum_voice_steals: AtomicU64,
    drum_hat_chokes: AtomicU64,
    drum_sounding_slot_frames: AtomicU64,
    drum_active_slots: AtomicU64,
    quanta_per_second: AtomicU64,
    transport_state: AtomicU8,
    position_ticks: AtomicU64,
    position_frames: AtomicU64,
    transport_commands: AtomicU64,
    transport_quanta: AtomicU64,
    snapshot_stash_events: AtomicU64,
    retire_pending: AtomicU64,
    retire_drained: AtomicU64,
    retire_drain_calls: AtomicU64,
    retire_pruned: AtomicU64,
    input_monitor_receivers_installed: AtomicU64,
    input_monitor_receivers_retired: AtomicU64,
    input_monitor_stale_frames_discarded: AtomicU64,
    release_thread_is_main: AtomicBool,
    foreign_drains: AtomicU64,
    parallel_worker_count: AtomicU32,
    parallel_waves_dispatched: AtomicU64,
    dfd_active_slots: AtomicU32,
    dfd_underruns: AtomicU64,
    dfd_frames_streamed: AtomicU64,
}

impl EngineStatsMirror {
    /// 引擎**冷值**的镜像（`const` ⇒ 可在静态量与常量里用；不分配）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            quanta: AtomicU64::new(0),
            events_applied: AtomicU64::new(0),
            note_steals: AtomicU64::new(0),
            orphan_note_offs: AtomicU64::new(0),
            snapshot_switches: AtomicU64::new(0),
            scene_launches_applied: AtomicU64::new(0),
            scene_slots_applied: AtomicU64::new(0),
            event_bulk_pops: AtomicU64::new(0),
            meter_frames: AtomicU64::new(0),
            meter_bulk_publishes: AtomicU64::new(0),
            meter_capacity_drops: AtomicU64::new(0),
            meter_dropped_frames: AtomicU64::new(0),
            ftz: AtomicU8::new(FTZ_NONE),
            rendered_samples: AtomicU64::new(0),
            scheduled_notes: AtomicU64::new(0),
            note_schedule_drops: AtomicU64::new(0),
            track_drops: AtomicU64::new(0),
            notes_triggered: AtomicU64::new(0),
            poly_notes_triggered: AtomicU64::new(0),
            poly_active_voices: AtomicU64::new(0),
            voice_steals: AtomicU64::new(0),
            limiter_gain_reductions: AtomicU64::new(0),
            limiter_max_reduction_bits: AtomicU32::new(0),
            limiter_current_reduction_bits: AtomicU32::new(0),
            insert_gain_reductions: AtomicU64::new(0),
            insert_max_reduction_db_bits: AtomicU32::new(0),
            insert_current_reduction_db_bits: AtomicU32::new(0),
            insert_detector_level_db: AtomicU64::new(0),
            insert_strip_frames: AtomicU64::new(0),
            insert_strip_capacity_drops: AtomicU64::new(0),
            insert_reverb_frames: AtomicU64::new(0),
            insert_reverb_rate_rejects: AtomicU64::new(0),
            insert_reverb_capacity_drops: AtomicU64::new(0),
            insert_sample_delay_frames: AtomicU64::new(0),
            insert_sample_delay_capacity_rejects: AtomicU64::new(0),
            insert_sample_delay_capacity_drops: AtomicU64::new(0),
            insert_convolution_frames: AtomicU64::new(0),
            insert_convolution_rejects: AtomicU64::new(0),
            insert_convolution_capacity_drops: AtomicU64::new(0),
            insert_tape_frames: AtomicU64::new(0),
            insert_tape_capacity_drops: AtomicU64::new(0),
            insert_delay_frames: AtomicU64::new(0),
            insert_delay_rate_rejects: AtomicU64::new(0),
            insert_delay_capacity_drops: AtomicU64::new(0),
            master_insert_frames: AtomicU64::new(0),
            lane_key_edges_declared: AtomicU64::new(0),
            lane_key_edges_evaluated: AtomicU64::new(0),
            lane_key_edges_unevaluated: AtomicU64::new(0),
            lane_group_capacity_drops: AtomicU64::new(0),
            insert_lane_multi_device_drops: AtomicU64::new(0),
            lane_choke_fallbacks: AtomicU64::new(0),
            lane_bus_fallbacks: AtomicU64::new(0),
            lane_insert_frames: AtomicU64::new(0),
            stereo_track_frames: AtomicU64::new(0),
            bus_insert_frames: AtomicU64::new(0),
            param_gain_frames: AtomicU64::new(0),
            param_master_gain_frames: AtomicU64::new(0),
            param_gain_rejects: AtomicU64::new(0),
            param_unmapped_events: AtomicU64::new(0),
            param_capacity_drops: AtomicU64::new(0),
            pdc_unarmed_nodes: AtomicU64::new(0),
            pdc_edge_unarmed_edges: AtomicU64::new(0),
            pdc_edge_clamped_frames: AtomicU64::new(0),
            pdc_clamped_frames: AtomicU64::new(0),
            lane_pdc_unarmed_groups: AtomicU64::new(0),
            lane_pdc_clamped_frames: AtomicU64::new(0),
            pdc_processed_blocks: AtomicU64::new(0),
            phase_unarmed_nodes: AtomicU64::new(0),
            phase_clamped_frames: AtomicU64::new(0),
            phase_processed_blocks: AtomicU64::new(0),
            pdc_alignment_frames: AtomicU32::new(0),
            engine_output_latency_frames: AtomicU32::new(0),
            xrun_count: AtomicU64::new(0),
            max_gap_frames: AtomicU64::new(0),
            callback_time_p50_ns: AtomicU64::new(0),
            callback_time_p99_ns: AtomicU64::new(0),
            callback_time_p999_ns: AtomicU64::new(0),
            callback_time_max_ns: AtomicU64::new(0),
            callback_time_over_budget: AtomicU64::new(0),
            callback_time_over_70pct_budget: AtomicU64::new(0),
            callback_time_samples: AtomicU64::new(0),
            callback_time_budget_ns: AtomicU64::new(0),
            metronome_clicks: AtomicU64::new(0),
            drum_hits: AtomicU64::new(0),
            drum_triggers: AtomicU64::new(0),
            drum_voice_steals: AtomicU64::new(0),
            drum_hat_chokes: AtomicU64::new(0),
            drum_sounding_slot_frames: AtomicU64::new(0),
            drum_active_slots: AtomicU64::new(0),
            quanta_per_second: AtomicU64::new(0),
            transport_state: AtomicU8::new(encode_transport(TransportState::Stopped)),
            position_ticks: AtomicU64::new(0),
            position_frames: AtomicU64::new(0),
            transport_commands: AtomicU64::new(0),
            transport_quanta: AtomicU64::new(0),
            snapshot_stash_events: AtomicU64::new(0),
            retire_pending: AtomicU64::new(0),
            retire_drained: AtomicU64::new(0),
            retire_drain_calls: AtomicU64::new(0),
            retire_pruned: AtomicU64::new(0),
            input_monitor_receivers_installed: AtomicU64::new(0),
            input_monitor_receivers_retired: AtomicU64::new(0),
            input_monitor_stale_frames_discarded: AtomicU64::new(0),
            release_thread_is_main: AtomicBool::new(true),
            foreign_drains: AtomicU64::new(0),
            parallel_worker_count: AtomicU32::new(0),
            parallel_waves_dispatched: AtomicU64::new(0),
            dfd_active_slots: AtomicU32::new(0),
            dfd_underruns: AtomicU64::new(0),
            dfd_frames_streamed: AtomicU64::new(0),
        }
    }

    /// 把一份**权威读数**逐字段存进镜像（实时路径：每量子一次；零分配零锁零 I/O）。
    pub fn publish(&self, stats: &EngineStats) {
        self.quanta.store(stats.quanta, Ordering::Relaxed);
        self.events_applied
            .store(stats.events_applied, Ordering::Relaxed);
        self.note_steals.store(stats.note_steals, Ordering::Relaxed);
        self.orphan_note_offs
            .store(stats.orphan_note_offs, Ordering::Relaxed);
        self.snapshot_switches
            .store(stats.snapshot_switches, Ordering::Relaxed);
        self.scene_launches_applied
            .store(stats.scene_launches_applied, Ordering::Relaxed);
        self.scene_slots_applied
            .store(stats.scene_slots_applied, Ordering::Relaxed);
        self.event_bulk_pops
            .store(stats.event_bulk_pops, Ordering::Relaxed);
        self.meter_frames
            .store(stats.meter_frames, Ordering::Relaxed);
        self.meter_bulk_publishes
            .store(stats.meter_bulk_publishes, Ordering::Relaxed);
        self.meter_capacity_drops
            .store(stats.meter_capacity_drops, Ordering::Relaxed);
        self.meter_dropped_frames
            .store(stats.meter_dropped_frames, Ordering::Relaxed);
        self.ftz.store(encode_ftz(stats.ftz), Ordering::Relaxed);
        self.rendered_samples
            .store(stats.rendered_samples, Ordering::Relaxed);
        self.scheduled_notes
            .store(stats.scheduled_notes, Ordering::Relaxed);
        self.note_schedule_drops
            .store(stats.note_schedule_drops, Ordering::Relaxed);
        self.track_drops.store(stats.track_drops, Ordering::Relaxed);
        self.notes_triggered
            .store(stats.notes_triggered, Ordering::Relaxed);
        self.poly_notes_triggered
            .store(stats.poly_notes_triggered, Ordering::Relaxed);
        self.poly_active_voices
            .store(stats.poly_active_voices, Ordering::Relaxed);
        self.voice_steals
            .store(stats.voice_steals, Ordering::Relaxed);
        self.limiter_gain_reductions
            .store(stats.limiter_gain_reductions, Ordering::Relaxed);
        self.limiter_max_reduction_bits
            .store(stats.limiter_max_reduction.to_bits(), Ordering::Relaxed);
        self.limiter_current_reduction_bits
            .store(stats.limiter_current_reduction.to_bits(), Ordering::Relaxed);
        self.insert_gain_reductions
            .store(stats.insert_gain_reductions, Ordering::Relaxed);
        self.insert_max_reduction_db_bits
            .store(stats.insert_max_reduction_db.to_bits(), Ordering::Relaxed);
        self.insert_current_reduction_db_bits.store(
            stats.insert_current_reduction_db.to_bits(),
            Ordering::Relaxed,
        );
        self.insert_detector_level_db.store(
            pack_optional_f32(stats.insert_detector_level_db),
            Ordering::Relaxed,
        );
        self.insert_strip_frames
            .store(stats.insert_strip_frames, Ordering::Relaxed);
        self.insert_strip_capacity_drops
            .store(stats.insert_strip_capacity_drops, Ordering::Relaxed);
        self.insert_reverb_frames
            .store(stats.insert_reverb_frames, Ordering::Relaxed);
        self.insert_reverb_rate_rejects
            .store(stats.insert_reverb_rate_rejects, Ordering::Relaxed);
        self.insert_reverb_capacity_drops
            .store(stats.insert_reverb_capacity_drops, Ordering::Relaxed);
        self.insert_sample_delay_frames
            .store(stats.insert_sample_delay_frames, Ordering::Relaxed);
        self.insert_sample_delay_capacity_rejects.store(
            stats.insert_sample_delay_capacity_rejects,
            Ordering::Relaxed,
        );
        self.insert_sample_delay_capacity_drops
            .store(stats.insert_sample_delay_capacity_drops, Ordering::Relaxed);
        self.insert_convolution_frames
            .store(stats.insert_convolution_frames, Ordering::Relaxed);
        self.insert_convolution_rejects
            .store(stats.insert_convolution_rejects, Ordering::Relaxed);
        self.insert_convolution_capacity_drops
            .store(stats.insert_convolution_capacity_drops, Ordering::Relaxed);
        self.insert_tape_frames
            .store(stats.insert_tape_frames, Ordering::Relaxed);
        self.insert_tape_capacity_drops
            .store(stats.insert_tape_capacity_drops, Ordering::Relaxed);
        self.insert_delay_frames
            .store(stats.insert_delay_frames, Ordering::Relaxed);
        self.insert_delay_rate_rejects
            .store(stats.insert_delay_rate_rejects, Ordering::Relaxed);
        self.insert_delay_capacity_drops
            .store(stats.insert_delay_capacity_drops, Ordering::Relaxed);
        self.master_insert_frames
            .store(stats.master_insert_frames, Ordering::Relaxed);
        self.lane_key_edges_declared
            .store(stats.lane_key_edges_declared, Ordering::Relaxed);
        self.lane_key_edges_evaluated
            .store(stats.lane_key_edges_evaluated, Ordering::Relaxed);
        self.lane_key_edges_unevaluated
            .store(stats.lane_key_edges_unevaluated, Ordering::Relaxed);
        self.lane_group_capacity_drops
            .store(stats.lane_group_capacity_drops, Ordering::Relaxed);
        self.insert_lane_multi_device_drops
            .store(stats.insert_lane_multi_device_drops, Ordering::Relaxed);
        self.lane_choke_fallbacks
            .store(stats.lane_choke_fallbacks, Ordering::Relaxed);
        self.lane_bus_fallbacks
            .store(stats.lane_bus_fallbacks, Ordering::Relaxed);
        self.lane_insert_frames
            .store(stats.lane_insert_frames, Ordering::Relaxed);
        self.stereo_track_frames
            .store(stats.stereo_track_frames, Ordering::Relaxed);
        self.bus_insert_frames
            .store(stats.bus_insert_frames, Ordering::Relaxed);
        self.param_gain_frames
            .store(stats.param_gain_frames, Ordering::Relaxed);
        self.param_master_gain_frames
            .store(stats.param_master_gain_frames, Ordering::Relaxed);
        self.param_gain_rejects
            .store(stats.param_gain_rejects, Ordering::Relaxed);
        self.param_unmapped_events
            .store(stats.param_unmapped_events, Ordering::Relaxed);
        self.param_capacity_drops
            .store(stats.param_capacity_drops, Ordering::Relaxed);
        self.pdc_unarmed_nodes
            .store(stats.pdc_unarmed_nodes, Ordering::Relaxed);

        self.pdc_edge_unarmed_edges
            .store(stats.pdc_edge_unarmed_edges, Ordering::Relaxed);
        self.pdc_edge_clamped_frames
            .store(stats.pdc_edge_clamped_frames, Ordering::Relaxed);
        self.pdc_clamped_frames
            .store(stats.pdc_clamped_frames, Ordering::Relaxed);
        self.lane_pdc_unarmed_groups
            .store(stats.lane_pdc_unarmed_groups, Ordering::Relaxed);
        self.lane_pdc_clamped_frames
            .store(stats.lane_pdc_clamped_frames, Ordering::Relaxed);
        self.pdc_processed_blocks
            .store(stats.pdc_processed_blocks, Ordering::Relaxed);
        self.phase_unarmed_nodes
            .store(stats.phase_unarmed_nodes, Ordering::Relaxed);
        self.phase_clamped_frames
            .store(stats.phase_clamped_frames, Ordering::Relaxed);
        self.phase_processed_blocks
            .store(stats.phase_processed_blocks, Ordering::Relaxed);
        self.pdc_alignment_frames
            .store(stats.pdc_alignment_frames, Ordering::Relaxed);
        self.engine_output_latency_frames
            .store(stats.engine_output_latency_frames, Ordering::Relaxed);
        self.xrun_count.store(stats.xrun_count, Ordering::Relaxed);
        self.max_gap_frames
            .store(stats.max_gap_frames, Ordering::Relaxed);
        self.callback_time_p50_ns
            .store(stats.callback_time_p50_ns, Ordering::Relaxed);
        self.callback_time_p99_ns
            .store(stats.callback_time_p99_ns, Ordering::Relaxed);
        self.callback_time_p999_ns
            .store(stats.callback_time_p999_ns, Ordering::Relaxed);
        self.callback_time_max_ns
            .store(stats.callback_time_max_ns, Ordering::Relaxed);
        self.callback_time_over_budget
            .store(stats.callback_time_over_budget, Ordering::Relaxed);
        self.callback_time_over_70pct_budget
            .store(stats.callback_time_over_70pct_budget, Ordering::Relaxed);
        self.callback_time_samples
            .store(stats.callback_time_samples, Ordering::Relaxed);
        self.callback_time_budget_ns
            .store(stats.callback_time_budget_ns, Ordering::Relaxed);
        self.metronome_clicks
            .store(stats.metronome_clicks, Ordering::Relaxed);
        self.drum_hits.store(stats.drum_hits, Ordering::Relaxed);
        self.drum_triggers
            .store(stats.drum_triggers, Ordering::Relaxed);
        self.drum_voice_steals
            .store(stats.drum_voice_steals, Ordering::Relaxed);
        self.drum_hat_chokes
            .store(stats.drum_hat_chokes, Ordering::Relaxed);
        self.drum_sounding_slot_frames
            .store(stats.drum_sounding_slot_frames, Ordering::Relaxed);
        self.drum_active_slots
            .store(stats.drum_active_slots, Ordering::Relaxed);
        self.quanta_per_second.store(
            pack_optional_f32(stats.quanta_per_second),
            Ordering::Relaxed,
        );
        self.transport_state
            .store(encode_transport(stats.transport_state), Ordering::Relaxed);
        self.position_ticks
            .store(stats.position_ticks, Ordering::Relaxed);
        self.position_frames
            .store(stats.position_frames, Ordering::Relaxed);
        self.transport_commands
            .store(stats.transport_commands, Ordering::Relaxed);
        self.transport_quanta
            .store(stats.transport_quanta, Ordering::Relaxed);
        self.snapshot_stash_events
            .store(stats.snapshot_stash_events, Ordering::Relaxed);
        self.retire_pending
            .store(stats.retire_pending, Ordering::Relaxed);
        self.retire_drained
            .store(stats.retire_drained, Ordering::Relaxed);
        self.retire_drain_calls
            .store(stats.retire_drain_calls, Ordering::Relaxed);
        self.retire_pruned
            .store(stats.retire_pruned, Ordering::Relaxed);
        self.input_monitor_receivers_installed
            .store(stats.input_monitor_receivers_installed, Ordering::Relaxed);
        self.input_monitor_receivers_retired
            .store(stats.input_monitor_receivers_retired, Ordering::Relaxed);
        self.input_monitor_stale_frames_discarded.store(
            stats.input_monitor_stale_frames_discarded,
            Ordering::Relaxed,
        );
        self.release_thread_is_main
            .store(stats.release_thread_is_main, Ordering::Relaxed);
        self.foreign_drains
            .store(stats.foreign_drains, Ordering::Relaxed);
        self.parallel_worker_count
            .store(stats.parallel_worker_count, Ordering::Relaxed);
        self.parallel_waves_dispatched
            .store(stats.parallel_waves_dispatched, Ordering::Relaxed);
        self.dfd_active_slots
            .store(stats.dfd_active_slots, Ordering::Relaxed);
        self.dfd_underruns
            .store(stats.dfd_underruns, Ordering::Relaxed);
        self.dfd_frames_streamed
            .store(stats.dfd_frames_streamed, Ordering::Relaxed);
    }

    /// 读出一份 [`EngineStats`]（任意线程；零分配零锁零 I/O）。
    #[must_use]
    pub fn read(&self) -> EngineStats {
        EngineStats {
            quanta: self.quanta.load(Ordering::Relaxed),
            events_applied: self.events_applied.load(Ordering::Relaxed),
            note_steals: self.note_steals.load(Ordering::Relaxed),
            orphan_note_offs: self.orphan_note_offs.load(Ordering::Relaxed),
            snapshot_switches: self.snapshot_switches.load(Ordering::Relaxed),
            scene_launches_applied: self.scene_launches_applied.load(Ordering::Relaxed),
            scene_slots_applied: self.scene_slots_applied.load(Ordering::Relaxed),
            event_bulk_pops: self.event_bulk_pops.load(Ordering::Relaxed),
            meter_frames: self.meter_frames.load(Ordering::Relaxed),
            meter_bulk_publishes: self.meter_bulk_publishes.load(Ordering::Relaxed),
            meter_capacity_drops: self.meter_capacity_drops.load(Ordering::Relaxed),
            meter_dropped_frames: self.meter_dropped_frames.load(Ordering::Relaxed),
            ftz: decode_ftz(self.ftz.load(Ordering::Relaxed)),
            rendered_samples: self.rendered_samples.load(Ordering::Relaxed),
            scheduled_notes: self.scheduled_notes.load(Ordering::Relaxed),
            note_schedule_drops: self.note_schedule_drops.load(Ordering::Relaxed),
            track_drops: self.track_drops.load(Ordering::Relaxed),
            notes_triggered: self.notes_triggered.load(Ordering::Relaxed),
            poly_notes_triggered: self.poly_notes_triggered.load(Ordering::Relaxed),
            poly_active_voices: self.poly_active_voices.load(Ordering::Relaxed),
            voice_steals: self.voice_steals.load(Ordering::Relaxed),
            limiter_gain_reductions: self.limiter_gain_reductions.load(Ordering::Relaxed),
            limiter_max_reduction: f32::from_bits(
                self.limiter_max_reduction_bits.load(Ordering::Relaxed),
            ),
            limiter_current_reduction: f32::from_bits(
                self.limiter_current_reduction_bits.load(Ordering::Relaxed),
            ),
            insert_gain_reductions: self.insert_gain_reductions.load(Ordering::Relaxed),
            insert_max_reduction_db: f32::from_bits(
                self.insert_max_reduction_db_bits.load(Ordering::Relaxed),
            ),
            insert_current_reduction_db: f32::from_bits(
                self.insert_current_reduction_db_bits
                    .load(Ordering::Relaxed),
            ),
            insert_detector_level_db: unpack_optional_f32(
                self.insert_detector_level_db.load(Ordering::Relaxed),
            ),
            insert_strip_frames: self.insert_strip_frames.load(Ordering::Relaxed),
            insert_strip_capacity_drops: self.insert_strip_capacity_drops.load(Ordering::Relaxed),
            insert_reverb_frames: self.insert_reverb_frames.load(Ordering::Relaxed),
            insert_reverb_rate_rejects: self.insert_reverb_rate_rejects.load(Ordering::Relaxed),
            insert_reverb_capacity_drops: self.insert_reverb_capacity_drops.load(Ordering::Relaxed),
            insert_sample_delay_frames: self.insert_sample_delay_frames.load(Ordering::Relaxed),
            insert_sample_delay_capacity_rejects: self
                .insert_sample_delay_capacity_rejects
                .load(Ordering::Relaxed),
            insert_sample_delay_capacity_drops: self
                .insert_sample_delay_capacity_drops
                .load(Ordering::Relaxed),
            insert_convolution_frames: self.insert_convolution_frames.load(Ordering::Relaxed),
            insert_convolution_rejects: self.insert_convolution_rejects.load(Ordering::Relaxed),
            insert_convolution_capacity_drops: self
                .insert_convolution_capacity_drops
                .load(Ordering::Relaxed),
            insert_tape_frames: self.insert_tape_frames.load(Ordering::Relaxed),
            insert_tape_capacity_drops: self.insert_tape_capacity_drops.load(Ordering::Relaxed),
            insert_delay_frames: self.insert_delay_frames.load(Ordering::Relaxed),
            insert_delay_rate_rejects: self.insert_delay_rate_rejects.load(Ordering::Relaxed),
            insert_delay_capacity_drops: self.insert_delay_capacity_drops.load(Ordering::Relaxed),
            master_insert_frames: self.master_insert_frames.load(Ordering::Relaxed),
            lane_key_edges_declared: self.lane_key_edges_declared.load(Ordering::Relaxed),
            lane_key_edges_evaluated: self.lane_key_edges_evaluated.load(Ordering::Relaxed),
            lane_key_edges_unevaluated: self.lane_key_edges_unevaluated.load(Ordering::Relaxed),
            lane_group_capacity_drops: self.lane_group_capacity_drops.load(Ordering::Relaxed),
            insert_lane_multi_device_drops: self
                .insert_lane_multi_device_drops
                .load(Ordering::Relaxed),
            lane_choke_fallbacks: self.lane_choke_fallbacks.load(Ordering::Relaxed),
            lane_bus_fallbacks: self.lane_bus_fallbacks.load(Ordering::Relaxed),
            lane_insert_frames: self.lane_insert_frames.load(Ordering::Relaxed),
            stereo_track_frames: self.stereo_track_frames.load(Ordering::Relaxed),
            bus_insert_frames: self.bus_insert_frames.load(Ordering::Relaxed),
            param_gain_frames: self.param_gain_frames.load(Ordering::Relaxed),
            param_master_gain_frames: self.param_master_gain_frames.load(Ordering::Relaxed),
            param_gain_rejects: self.param_gain_rejects.load(Ordering::Relaxed),
            param_unmapped_events: self.param_unmapped_events.load(Ordering::Relaxed),
            param_capacity_drops: self.param_capacity_drops.load(Ordering::Relaxed),
            pdc_unarmed_nodes: self.pdc_unarmed_nodes.load(Ordering::Relaxed),
            pdc_edge_unarmed_edges: self.pdc_edge_unarmed_edges.load(Ordering::Relaxed),
            pdc_edge_clamped_frames: self.pdc_edge_clamped_frames.load(Ordering::Relaxed),
            pdc_clamped_frames: self.pdc_clamped_frames.load(Ordering::Relaxed),
            lane_pdc_unarmed_groups: self.lane_pdc_unarmed_groups.load(Ordering::Relaxed),
            lane_pdc_clamped_frames: self.lane_pdc_clamped_frames.load(Ordering::Relaxed),
            pdc_processed_blocks: self.pdc_processed_blocks.load(Ordering::Relaxed),
            phase_unarmed_nodes: self.phase_unarmed_nodes.load(Ordering::Relaxed),
            phase_clamped_frames: self.phase_clamped_frames.load(Ordering::Relaxed),
            phase_processed_blocks: self.phase_processed_blocks.load(Ordering::Relaxed),
            pdc_alignment_frames: self.pdc_alignment_frames.load(Ordering::Relaxed),
            engine_output_latency_frames: self.engine_output_latency_frames.load(Ordering::Relaxed),
            xrun_count: self.xrun_count.load(Ordering::Relaxed),
            max_gap_frames: self.max_gap_frames.load(Ordering::Relaxed),
            callback_time_p50_ns: self.callback_time_p50_ns.load(Ordering::Relaxed),
            callback_time_p99_ns: self.callback_time_p99_ns.load(Ordering::Relaxed),
            callback_time_p999_ns: self.callback_time_p999_ns.load(Ordering::Relaxed),
            callback_time_max_ns: self.callback_time_max_ns.load(Ordering::Relaxed),
            callback_time_over_budget: self.callback_time_over_budget.load(Ordering::Relaxed),
            callback_time_over_70pct_budget: self
                .callback_time_over_70pct_budget
                .load(Ordering::Relaxed),
            callback_time_samples: self.callback_time_samples.load(Ordering::Relaxed),
            callback_time_budget_ns: self.callback_time_budget_ns.load(Ordering::Relaxed),
            metronome_clicks: self.metronome_clicks.load(Ordering::Relaxed),
            drum_hits: self.drum_hits.load(Ordering::Relaxed),
            drum_triggers: self.drum_triggers.load(Ordering::Relaxed),
            drum_voice_steals: self.drum_voice_steals.load(Ordering::Relaxed),
            drum_hat_chokes: self.drum_hat_chokes.load(Ordering::Relaxed),
            drum_sounding_slot_frames: self.drum_sounding_slot_frames.load(Ordering::Relaxed),
            drum_active_slots: self.drum_active_slots.load(Ordering::Relaxed),
            quanta_per_second: unpack_optional_f32(self.quanta_per_second.load(Ordering::Relaxed)),
            transport_state: decode_transport(self.transport_state.load(Ordering::Relaxed)),
            position_ticks: self.position_ticks.load(Ordering::Relaxed),
            position_frames: self.position_frames.load(Ordering::Relaxed),
            transport_commands: self.transport_commands.load(Ordering::Relaxed),
            transport_quanta: self.transport_quanta.load(Ordering::Relaxed),
            snapshot_stash_events: self.snapshot_stash_events.load(Ordering::Relaxed),
            retire_pending: self.retire_pending.load(Ordering::Relaxed),
            retire_drained: self.retire_drained.load(Ordering::Relaxed),
            retire_drain_calls: self.retire_drain_calls.load(Ordering::Relaxed),
            retire_pruned: self.retire_pruned.load(Ordering::Relaxed),
            input_monitor_receivers_installed: self
                .input_monitor_receivers_installed
                .load(Ordering::Relaxed),
            input_monitor_receivers_retired: self
                .input_monitor_receivers_retired
                .load(Ordering::Relaxed),
            input_monitor_stale_frames_discarded: self
                .input_monitor_stale_frames_discarded
                .load(Ordering::Relaxed),
            release_thread_is_main: self.release_thread_is_main.load(Ordering::Relaxed),
            foreign_drains: self.foreign_drains.load(Ordering::Relaxed),
            parallel_worker_count: self.parallel_worker_count.load(Ordering::Relaxed),
            parallel_waves_dispatched: self.parallel_waves_dispatched.load(Ordering::Relaxed),
            dfd_active_slots: self.dfd_active_slots.load(Ordering::Relaxed),
            dfd_underruns: self.dfd_underruns.load(Ordering::Relaxed),
            dfd_frames_streamed: self.dfd_frames_streamed.load(Ordering::Relaxed),
        }
    }
}

impl Default for EngineStatsMirror {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for EngineStatsMirror {
    /// 打印**读出来**的那一份读数（不是 92 个原子量的内部状态）。
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("EngineStatsMirror")
            .field("stats", &self.read())
            .finish()
    }
}
