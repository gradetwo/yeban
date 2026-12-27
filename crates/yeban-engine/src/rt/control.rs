//! `EngineRuntime` 控制面接口：A/B 盲听、场景发射、输入监听与片段触发。

use std::sync::Arc;

use yeban_model::EntityId;

use crate::cc_state::ControlChangeState;
use crate::input_monitor::{
    InputMonitorControls, InputMonitorHandoverCarry, InputMonitorHandoverConsumer,
    InputMonitorHandoverStats, InputMonitorRetireProducer, InputMonitorStatus,
    discard_input_monitor,
};
use crate::mixer::MonitorControls;
use crate::record::RecordReceiver;
use crate::snapshot::{EngineSnapshot, RetireProducer, SnapshotSlot};
use crate::stats_mirror::EngineStatsMirror;
use crate::transport::next_beat_tick;

use super::EngineRuntime;
use super::audition::{
    AuditionBranch, AuditionRefusal, AutomationTargets, ClipLaunchRefusal, arm_or_apply_handoff,
    arm_scene_launch, audition_topology_mismatch,
};

impl EngineRuntime {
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

    /// Replace the runtime's shared input-monitor controls with the host's
    /// persistent `Arc` so already-open `InputMonitorProducer`s never observe
    /// a stale copy after project/device reloads.
    pub fn attach_input_monitor_controls(&mut self, controls: Arc<InputMonitorControls>) {
        self.input_monitor = controls;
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
    pub(super) fn install_pending_input_monitor_receivers(&mut self) {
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
}
