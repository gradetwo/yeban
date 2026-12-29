//! `EngineRuntime` 只读统计快照与武装态查询（无锁、零分配）。

use std::sync::Arc;

use yeban_model::EntityId;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::insert::{
    ChannelStrip, ChannelStripParams, CompressorParams, ConvolutionReverbParams, DelayParams,
    ReverbParams, SampleDelayParams, TapeParams,
};
use crate::transport::{Transport, TransportMirror, TransportReading};

use super::EngineRuntime;
use super::stats::EngineStats;

impl EngineRuntime {
    /// 本运行时预分配的轨道槽数（构造期由控制线程决定，运行期不变）。
    #[must_use]
    pub fn track_slots(&self) -> usize {
        self.synth.track_slots()
    }

    /// 当前累计统计（**只读快照**：无锁、零分配；读它不会影响渲染路径）。
    #[must_use]
    pub fn stats(&self) -> EngineStats {
        let retire = self.snapshot.retire_accounting();
        let synth_stats = self.synth.stats_summary();
        let pool_stats = self.rt_pool.stats();
        let dfd_stats = crate::dfd::DfdStreamer::shared_stats_if_initialized();
        EngineStats {
            quanta: self.quanta,
            events_applied: self.events_applied,
            note_steals: self.note_steals,
            orphan_note_offs: self.orphan_note_offs,
            snapshot_switches: self.snapshot.switches(),
            scene_launches_applied: self.scene_launches_applied,
            scene_slots_applied: self.scene_slots_applied,
            event_bulk_pops: self.event_bulk_pops,
            meter_frames: self.meter_frames,
            meter_bulk_publishes: self.meter_bulk_publishes,
            meter_capacity_drops: self
                .meter_capacity_drops
                .saturating_add(self.bank.capacity_drops()),
            meter_dropped_frames: self.meters.dropped(),
            ftz: self.ftz,
            rendered_samples: self.synth.position(),
            scheduled_notes: self.armed_scheduled_notes,
            note_schedule_drops: self.armed_note_schedule_drops,
            voice_steals: synth_stats.voice_steals,
            track_drops: self.synth.track_drops(),
            notes_triggered: self.synth.notes_triggered(),
            poly_notes_triggered: synth_stats.poly_notes_triggered,
            poly_active_voices: synth_stats.poly_active_voices,
            limiter_gain_reductions: self.limiter_gain_reductions,
            limiter_max_reduction: self.limiter_max_reduction,
            limiter_current_reduction: self.limiter_current_reduction,
            insert_gain_reductions: self.insert_gain_reductions,
            insert_max_reduction_db: self.insert_max_reduction_db,
            insert_current_reduction_db: self.insert_current_reduction_db,
            insert_detector_level_db: self.insert_detector_level_db,
            insert_strip_frames: self.insert_strip_frames,
            insert_strip_capacity_drops: self.insert_strip_capacity_drops,
            insert_reverb_frames: self.insert_reverb_frames,
            insert_reverb_rate_rejects: self.insert_reverb_rate_rejects,
            insert_reverb_capacity_drops: self.insert_reverb_capacity_drops,
            insert_sample_delay_frames: self.insert_sample_delay_frames,
            insert_sample_delay_capacity_rejects: self.insert_sample_delay_capacity_rejects,
            insert_sample_delay_capacity_drops: self.insert_sample_delay_capacity_drops,
            insert_convolution_frames: self.insert_convolution_frames,
            insert_convolution_rejects: self.insert_convolution_rejects,
            insert_convolution_capacity_drops: self.insert_convolution_capacity_drops,
            insert_tape_frames: self.insert_tape_frames,
            insert_tape_capacity_drops: self.insert_tape_capacity_drops,
            insert_delay_frames: self.insert_delay_frames,
            insert_delay_rate_rejects: self.insert_delay_rate_rejects,
            insert_delay_capacity_drops: self.insert_delay_capacity_drops,
            master_insert_frames: self.master_insert_frames,
            stereo_track_frames: self.stereo_track_frames,
            bus_insert_frames: self.bus_insert_frames,
            lane_key_edges_declared: self.lane_key_edges_declared,
            lane_key_edges_evaluated: self.lane_key_edges_evaluated,
            lane_key_edges_unevaluated: self.lane_key_edges_unevaluated,
            lane_group_capacity_drops: self.lane_group_capacity_drops,
            insert_lane_multi_device_drops: self.insert_lane_multi_device_drops,
            lane_choke_fallbacks: self.lane_choke_fallbacks,
            lane_bus_fallbacks: self.lane_bus_fallbacks,
            lane_insert_frames: self.lane_insert_frames,
            param_gain_frames: self.params.gain_frames(),
            param_master_gain_frames: self.params.master_gain_frames(),
            param_gain_rejects: self.params.rejections(),
            param_unmapped_events: self.params.unmapped(),
            param_capacity_drops: self.params.capacity_drops(),
            pdc_unarmed_nodes: self.pdc_unarmed_nodes,
            pdc_edge_unarmed_edges: self.pdc_edge_unarmed_edges,
            pdc_edge_clamped_frames: self.pdc_edge_clamped_frames,
            pdc_clamped_frames: self.pdc_clamped_frames,
            lane_pdc_unarmed_groups: self.lane_pdc_unarmed_groups,
            lane_pdc_clamped_frames: self.lane_pdc_clamped_frames,
            phase_unarmed_nodes: self.phase_unarmed_nodes,
            phase_clamped_frames: self.phase_clamped_frames,
            phase_processed_blocks: self.phase_bank.processed_blocks(),
            pdc_processed_blocks: self.pdc.processed_blocks(),
            pdc_alignment_frames: self.pdc_alignment_frames,
            engine_output_latency_frames: self.engine_output_latency_frames,
            xrun_count: self.xrun_count,
            max_gap_frames: self.max_gap_frames,
            callback_time_p50_ns: self.callback_time.quantile_ns(500),
            callback_time_p99_ns: self.callback_time.quantile_ns(990),
            callback_time_p999_ns: self.callback_time.quantile_ns(999),
            callback_time_max_ns: self.callback_time.max_ns,
            callback_time_over_budget: self.callback_time.over_budget,
            callback_time_over_70pct_budget: self.callback_time.over_70pct_budget,
            callback_time_samples: self.callback_time.samples,
            callback_time_budget_ns: self.callback_time.budget_ns,
            metronome_clicks: self.metronome.clicks(),
            drum_hits: self.synth.drum_hits(),
            drum_triggers: synth_stats.drum_triggers,
            drum_voice_steals: synth_stats.drum_voice_steals,
            drum_hat_chokes: synth_stats.drum_hat_chokes,
            drum_sounding_slot_frames: synth_stats.drum_sounding_slot_frames,
            drum_active_slots: synth_stats.drum_active_slots,
            quanta_per_second: self.armed_quanta_per_second,
            transport_state: self.transport.state(),
            position_ticks: self.transport.position_ticks(),
            position_frames: self.transport.position_frames(),
            transport_commands: self.transport.commands_applied(),
            transport_quanta: self.transport.quanta_played(),
            snapshot_stash_events: self.snapshot.stash_events(),
            retire_pending: retire.pending(),
            retire_drained: retire.drained(),
            retire_drain_calls: retire.drain_calls(),
            retire_pruned: self.snapshot.pruned(),
            input_monitor_receivers_installed: self.input_monitor_handover_stats.installed,
            input_monitor_receivers_retired: self.input_monitor_handover_stats.retired,
            input_monitor_stale_frames_discarded: self
                .input_monitor_handover_stats
                .stale_frames_discarded,
            release_thread_is_main: retire.release_thread_is_owner(),
            foreign_drains: retire.foreign_drains(),
            parallel_worker_count: pool_stats.worker_count as u32,
            parallel_waves_dispatched: pool_stats.waves_dispatched,
            dfd_active_slots: dfd_stats.active_slots as u32,
            dfd_underruns: dfd_stats.underruns,
            dfd_frames_streamed: dfd_stats.frames_streamed,
        }
    }

    /// 本快照武装的**每轨 PDC 补偿延迟**（诊断/判据用；采样点）。
    #[must_use]
    pub fn armed_pdc_delay(&self, node: &EntityId) -> Option<usize> {
        self.pdc.line(node).map(crate::graph::DelayLine::delay)
    }

    /// 本快照武装的**每轨手动相位对齐**（诊断/判据用）。
    #[must_use]
    pub fn armed_phase_delay(&self, track: &EntityId) -> Option<(usize, bool)> {
        let delay = self.phase_bank.effective_delay(track)?;
        let invert = self.phase_bank.invert(track)?;
        Some((delay, invert))
    }

    /// 武装表里的**手动相位对齐**条数。
    #[must_use]
    pub const fn armed_phase_delay_slot_count(&self) -> usize {
        self.phase_bank.len()
    }

    /// 相位池**真的施加过非零延迟或反转**的"节点·量子"次数（见证；累计）。
    #[must_use]
    pub const fn phase_processed_blocks(&self) -> u64 {
        self.phase_bank.processed_blocks()
    }

    /// 相位池槽位**换过主人**的累计次数（见证；与 `pdc_rebindings` 同族）。
    #[must_use]
    pub const fn phase_rebindings(&self) -> u64 {
        self.phase_bank.rebindings()
    }

    /// **见证**：PDC 补偿延迟线的槽位**换过主人**的累计次数
    #[must_use]
    pub const fn pdc_rebindings(&self) -> u64 {
        self.pdc.rebindings()
    }

    /// **声相自动化的覆盖度见证**：被**平滑**声相乘过的帧数（累计）。
    #[must_use]
    pub const fn pan_automation_frames(&self) -> u64 {
        self.pan_automation_frames
    }

    /// **主总线声相自动化的覆盖度见证**：被**平滑**主总线声相乘过的帧数（累计）。
    #[must_use]
    pub const fn master_pan_automation_frames(&self) -> u64 {
        self.master_pan_automation_frames
    }

    /// **不静默**：被拒绝的主总线声相自动化**值**数（非有限 / 负数）。
    #[must_use]
    pub const fn master_pan_automation_value_rejects(&self) -> u64 {
        self.master_pan_automation_value_rejects
    }

    /// ⭐ **stage 18 覆盖度见证**：**真的走了分声道渲染**的帧数（累计）。
    #[must_use]
    pub const fn stereo_track_frames(&self) -> u64 {
        self.stereo_track_frames
    }

    /// ⭐ **stage 20 覆盖度见证**：处理型总线插入链累计处理过的帧数。
    #[must_use]
    pub const fn bus_insert_frames(&self) -> u64 {
        self.bus_insert_frames
    }

    /// **不静默**：被拒绝的声相自动化**值**数（非有限 / 负数）。
    #[must_use]
    pub const fn pan_automation_value_rejects(&self) -> u64 {
        self.pan_automation_value_rejects
    }

    /// **R76 的读数**：已设好的声相自动化目标被**同量子的快照武装**取消掉的次数
    #[must_use]
    pub const fn pan_automation_resets(&self) -> u64 {
        self.pan_automation_resets
    }

    /// ⭐ 本快照武装的**逐边发送量表**（诊断/判据用；前
    #[must_use]
    pub fn armed_send_edges(&self) -> &[(EntityId, f32)] {
        &self.armed_sends[..self.armed_send_slots]
    }

    /// 本快照武装的发送量**表长**（`(边, 静态增益)` 的行数，上限 [`SEND_SLOTS`]）。
    #[must_use]
    pub const fn armed_send_table_len(&self) -> usize {
        self.armed_send_slots
    }

    /// ⭐ **收到过被接受的 `SendGain` 目标的边数**（武装 = 走平滑路径）。
    #[must_use]
    pub fn armed_send_slot_count(&self) -> usize {
        self.armed_send_armed[..self.armed_send_slots]
            .iter()
            .filter(|armed| **armed)
            .count()
    }

    /// 读一条边**当前**的发送量增益值（平滑器输出；未武装 ⇒ `None`）。
    #[must_use]
    pub fn armed_send_gain(&self, edge: &EntityId) -> Option<f32> {
        self.armed_sends[..self.armed_send_slots]
            .iter()
            .position(|(id, _)| id == edge)
            .map(|index| self.armed_send_gain[index].value())
    }

    /// 读一条边**当前的发送量目标值**（平滑器目标；未武装 ⇒ `None`）。
    #[must_use]
    pub fn armed_send_target(&self, edge: &EntityId) -> Option<f32> {
        self.armed_sends[..self.armed_send_slots]
            .iter()
            .position(|(id, _)| id == edge)
            .map(|index| self.armed_send_gain[index].target())
    }

    /// **覆盖度见证**：被**平滑**发送量乘过的帧数（累计）。
    #[must_use]
    pub const fn send_automation_frames(&self) -> u64 {
        self.send_automation_frames
    }

    /// **不静默**：被拒绝的发送量**值**数（非有限 / 负数）。
    #[must_use]
    pub const fn send_automation_value_rejects(&self) -> u64 {
        self.send_automation_value_rejects
    }

    /// **换主人取消**的读数：已设好的发送量目标被同量子的快照武装取消掉的次数。
    #[must_use]
    pub const fn send_automation_resets(&self) -> u64 {
        self.send_automation_resets
    }

    /// ⭐ **覆盖度见证**（S1 第一片）：被接受的 `output_gain_db` **落点数**（累计）。
    #[must_use]
    pub const fn strip_output_gain_events(&self) -> u64 {
        self.strip_output_gain_events
    }

    /// ⭐ **不静默**（S1 第一片）：被拒绝的 `output_gain_db` **值**数（非有限 / 负数）。
    #[must_use]
    pub const fn strip_output_gain_value_rejects(&self) -> u64 {
        self.strip_output_gain_value_rejects
    }

    /// **容量读数**：因 [`SEND_SLOTS`] 装满而没有武装的**边**数（累计）。
    #[must_use]
    pub const fn send_capacity_drops(&self) -> u64 {
        self.send_capacity_drops
    }

    /// ⭐ **读一个 MIDI CC 的当前值**（任务单 `#107`；会话运行态）。
    #[must_use]
    pub const fn control_change(&self, controller: u8) -> Option<u8> {
        self.control_change.global().received(controller)
    }

    /// ⭐ **整张全局 CC 表是否已 armed**（＝ 至少收到过一条全局 CC 事件；任务单 `#107`）。
    #[must_use]
    pub const fn control_change_armed(&self) -> bool {
        self.control_change.global().is_armed()
    }

    /// 全局 CC 表收到过事件的**控制器个数**（读数：分母 128；任务单 `#107`）。
    #[must_use]
    pub const fn control_change_received_count(&self) -> u32 {
        self.control_change.global().received_count()
    }

    /// **本量子**已计量的节点次数
    #[must_use]
    pub const fn meter_active_nodes(&self) -> usize {
        self.bank.active_nodes()
    }

    /// 走带状态机的只读视图（**实时侧状态**；同线程判据/诊断用）。
    #[must_use]
    pub const fn transport(&self) -> &Transport {
        &self.transport
    }

    /// 因**退役队列满**而被迫把旧快照寄存在读者手里的次数（[MUST-GATE-012] 的观测面）。
    #[must_use]
    pub const fn snapshot_stash_events(&self) -> u64 {
        self.snapshot.stash_events()
    }

    /// RT → 控制侧的走带读数镜面（原子量；跨线程安全）。
    #[must_use]
    pub const fn transport_mirror(&self) -> &Arc<TransportMirror> {
        &self.transport_mirror
    }

    /// 控制侧读到的走带读数（**一致的一帧**，无锁）。
    #[must_use]
    pub fn transport_reading(&self) -> TransportReading {
        self.transport_mirror.read()
    }

    /// 本快照武装的**声相增益表**（诊断/判据用；`(轨道, 左, 右)`，前
    #[must_use]
    pub fn armed_pan_gain(&self, track: &EntityId) -> Option<(f32, f32)> {
        self.armed_pan_gains[..self.armed_pan_slots]
            .iter()
            .find(|(id, _, _)| id == track)
            .map(|(_, left, right)| (*left, *right))
    }

    /// 武装表里的轨道条数。
    #[must_use]
    pub const fn armed_pan_slot_count(&self) -> usize {
        self.armed_pan_slots
    }

    /// 本快照武装的**每轨插入器件（通道条）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_strip(&self, track: &EntityId) -> Option<ChannelStripParams> {
        self.armed_strips[..self.armed_insert_slots]
            .iter()
            .find(|(id, _)| id == track)
            .and_then(|(_, strip)| strip.as_ref())
            .map(ChannelStrip::params)
    }

    /// 本快照武装的**每轨插入器件的动态级参数**（通道条 `compressor` 字段的直读）。
    #[must_use]
    pub fn armed_compressor(&self, track: &EntityId) -> Option<CompressorParams> {
        self.armed_strip(track).map(|strip| strip.compressor)
    }

    /// 武装表里的**插入器件**条数。
    #[must_use]
    pub const fn armed_insert_slot_count(&self) -> usize {
        self.armed_insert_slots
    }

    /// 参数目标表里**已分配**的槽位数（[`crate::param`]；诊断/判据用）。
    #[must_use]
    pub const fn armed_param_slot_count(&self) -> usize {
        self.params.slot_count()
    }

    /// 某条轨当前的**参数增益乘子目标值**（`None` = 本表里没有它的槽位）。
    #[must_use]
    pub fn armed_param_target(&self, track: &EntityId) -> Option<f32> {
        self.params.target(*track)
    }

    /// 某条轨当前的**参数增益乘子输出值**（平滑中的瞬时值；`None` = 没有槽位）。
    #[must_use]
    pub fn armed_param_gain(&self, track: &EntityId) -> Option<f32> {
        self.params.gain(*track)
    }

    /// 主总线参数槽位当前的**目标值**（`None` = 从未收到过被接受的目标）。
    #[must_use]
    pub fn armed_master_param_target(&self) -> Option<f32> {
        self.params
            .master_armed()
            .then(|| self.params.master_target())
    }

    /// 主总线参数槽位当前的**输出值**（平滑中的瞬时值；同上口径）。
    #[must_use]
    pub fn armed_master_param_gain(&self) -> Option<f32> {
        self.params
            .master_armed()
            .then(|| self.params.master_gain())
    }

    /// 本快照武装的**每轨插入器件（混响）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_reverb(&self, track: &EntityId) -> Option<ReverbParams> {
        self.armed_reverbs[..self.armed_reverb_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.reverb_pool[index].params())
    }

    /// 武装表里的**混响**条数。
    #[must_use]
    pub const fn armed_reverb_slot_count(&self) -> usize {
        self.armed_reverb_slots
    }

    /// 本快照武装的**每轨插入器件（采样延迟）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_sample_delay(&self, track: &EntityId) -> Option<SampleDelayParams> {
        self.armed_sample_delays[..self.armed_sample_delay_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.sample_delay_pool[index].params())
    }

    /// 武装表里的**采样延迟**条数。
    #[must_use]
    pub const fn armed_sample_delay_slot_count(&self) -> usize {
        self.armed_sample_delay_slots
    }

    /// 采样延迟池每槽的容量（最大 `delay_samples`，构造期按初始快照定；
    #[must_use]
    pub const fn sample_delay_capacity(&self) -> usize {
        self.sample_delay_capacity
    }

    /// 混响延迟线池武装时用的采样率（**构造期**定；诊断/判据用）。
    #[must_use]
    pub const fn armed_reverb_sample_rate(&self) -> u32 {
        self.armed_reverb_sample_rate
    }

    /// 本快照武装的**每轨插入器件（磁带饱和）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_tape(&self, track: &EntityId) -> Option<TapeParams> {
        self.armed_tapes[..self.armed_tape_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.tape_pool[index].params())
    }

    /// 武装表里的**磁带饱和**条数。
    #[must_use]
    pub const fn armed_tape_slot_count(&self) -> usize {
        self.armed_tape_slots
    }

    /// 磁带饱和池上一次武装的采样率（诊断/判据用）。
    #[must_use]
    pub const fn armed_tape_sample_rate(&self) -> u32 {
        self.armed_tape_sample_rate
    }

    /// 本快照武装的**每轨插入器件（卷积混响）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_convolution(&self, track: &EntityId) -> Option<ConvolutionReverbParams> {
        self.armed_convs[..self.armed_conv_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.conv_pool[index].params())
    }

    /// 武装表里的**卷积混响**条数。
    #[must_use]
    pub const fn armed_convolution_slot_count(&self) -> usize {
        self.armed_conv_slots
    }

    /// 卷积混响池武装时用的采样率（**构造期**定；诊断/判据用）。
    #[must_use]
    pub const fn armed_convolution_sample_rate(&self) -> u32 {
        self.armed_conv_sample_rate
    }

    /// 本快照武装的**每轨插入器件（乒乓延迟）参数**（诊断/判据用）。
    #[must_use]
    pub fn armed_delay(&self, track: &EntityId) -> Option<DelayParams> {
        self.armed_delays[..self.armed_delay_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.armed_delay_params[index])
    }

    /// 武装表里的**乒乓延迟**条数。
    #[must_use]
    pub const fn armed_delay_slot_count(&self) -> usize {
        self.armed_delay_slots
    }

    /// 乒乓延迟池武装时用的采样率（**构造期**定；诊断/判据用）。
    #[must_use]
    pub const fn armed_delay_sample_rate(&self) -> u32 {
        self.armed_delay_sample_rate
    }

    /// 某条轨**武装进去的 IR 帧数**（诊断/判据用；`None` = 没有武装卷积混响）。
    #[must_use]
    pub fn armed_convolution_ir_frames(&self, track: &EntityId) -> Option<usize> {
        self.armed_convs[..self.armed_conv_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.conv_pool[index].ir_frames())
    }

    /// 某条轨武装的 `AmpCab` 是否装载了自定义 WAV 箱体 IR（诊断/判据用）。
    #[must_use]
    pub fn armed_amp_cab_has_custom_ir(&self, track: &EntityId) -> Option<bool> {
        self.armed_amp_cabs[..self.armed_amp_cab_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.amp_cab_pool[index].has_custom_cab_ir())
    }

    /// 某条轨武装的 `MultibandComp` 当前三段 `[低, 中, 高]` 增益衰减（dB，负值表示压缩；诊断/表头用）。
    #[must_use]
    pub fn armed_multiband_band_gr_db(&self, track: &EntityId) -> Option<[f32; 3]> {
        self.armed_multibands[..self.armed_multiband_slots]
            .iter()
            .position(|(id, armed)| *armed && id == track)
            .map(|index| self.multiband_pool[index].band_gain_reduction_db())
    }

    /// 本快照武装的**每轨鼓机音源**（[`crate::drums`]；诊断/判据用）。
    #[must_use]
    pub fn armed_drums(&self, track: &EntityId) -> Option<crate::drums::DrumsParams> {
        self.synth.drum_params(*track)
    }

    /// 武装为**鼓机音源**的槽位数（诊断/判据用）。
    #[must_use]
    pub fn armed_drum_slot_count(&self) -> usize {
        self.synth.armed_drum_slots()
    }

    /// 本快照武装的**每轨音色参数**（[`crate::synth::ToneParams`]；诊断/判据用）。
    #[must_use]
    pub fn armed_tone(&self, track: &EntityId) -> Option<crate::synth::ToneParams> {
        self.synth.tone_params(*track)
    }

    /// 本快照武装的**主总线线性增益**（诊断/判据用）。
    #[must_use]
    pub const fn armed_master_gain(&self) -> f32 {
        self.armed_master_gain
    }

    /// 本快照武装的**主总线输出级声相** `(pan_left, pan_right)`（任务单 `#299`；
    #[must_use]
    pub const fn armed_master_pan(&self) -> (f32, f32) {
        (self.armed_master_pan_left, self.armed_master_pan_right)
    }

    /// 本快照武装的**节拍器开关**（`transport.metronome_enabled` 的投影；
    #[must_use]
    pub const fn armed_metronome_enabled(&self) -> bool {
        self.armed_metronome_enabled
    }

    /// 本快照武装的**每拍 tick 数**（`PPQ × 4 / 拍号分母`；诊断/判据用）。
    #[must_use]
    pub const fn armed_metronome_ticks_per_beat(&self) -> u64 {
        self.armed_metronome_ticks_per_beat
    }

    /// 本快照武装的**一小节拍数**（拍号分子；诊断/判据用）。
    #[must_use]
    pub const fn armed_metronome_beats_per_bar(&self) -> u64 {
        self.armed_metronome_beats_per_bar
    }

    /// 累计触发过的咔哒声次数（= [`EngineStats::metronome_clicks`]）。
    #[must_use]
    pub const fn metronome_clicks(&self) -> u64 {
        self.metronome.clicks()
    }

    /// 播放头当前所在的绝对样本位置（0 = 工程 tick 0）。
    #[must_use]
    pub const fn position_samples(&self) -> u64 {
        self.synth.position()
    }

    /// 走带位置（960 PPQ 整数 tick）—— 判据/UI 的权威读数。
    #[must_use]
    pub const fn position_ticks(&self) -> u64 {
        self.transport.position_ticks()
    }

    /// 当前快照的模型层版本号（音频线程是否已追上模型线程）。
    #[must_use]
    pub fn revision(&self) -> Option<u64> {
        self.snapshot.held().map(|snapshot| snapshot.revision())
    }

    /// 最近一个量子的输出块（测试与诊断用；只读）。
    #[must_use]
    pub fn last_block(&self) -> &AudioBlock<DEFAULT_BLOCK_FRAMES> {
        &self.block
    }

    /// FTZ/DAZ 是否已在本线程生效 [ARCH-RT-003]。
    #[must_use]
    pub fn ftz_armed(&self) -> bool {
        self.ftz_ready
    }
}
