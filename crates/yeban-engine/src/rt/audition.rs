//! A/B 盲听分支、场景发射量化与无缝交接辅助。

use std::sync::Arc;

use yeban_model::EntityId;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::snapshot::{EngineSnapshot, RetireProducer, SnapshotReader, SnapshotSlot};
use crate::synth::{MAX_TRACK_SLOTS, SynthEngine};
use crate::transport::Transport;

/// A/B 盲听的**第二份可渲染版本**（[ARCH-RT-005]）。
pub struct AuditionBranch {
    /// 第二份版本的读者。⚠ 在册化时它**立刻**锚住该槽当时的快照（见
    pub(super) reader: SnapshotReader,
    /// **第二个合成引擎**（[ARCH-RT-005] 片 2b）。
    pub(super) synth: Box<SynthEngine>,
    /// 第二分支的**输出缓冲**（构造期预分配固定长度，⛔ 回调内不增长）。
    pub(super) block: Box<AudioBlock<DEFAULT_BLOCK_FRAMES>>,
    /// 第二引擎已武装到哪个修订号（`None` ＝ 还没武装）。
    pub(super) armed_revision: Option<u64>,
    /// **等功率淡化表**：`fade[k] = crossfade_gains(k / fade_len)`，长度 `fade_len + 1`。
    pub(super) fade: Box<[(f32, f32)]>,
    /// 距**切换帧**还剩多少帧（控制路径置入；回调内只减）。
    pub(super) frames_until_switch: u64,
    /// 本次试听的**绝对切换帧**（来自 [`Transport::audition_switch_frame`]）。
    pub(super) switch_frame: u64,
    /// 第二分支**真的被渲染过**的块数（[MUST-GATE-001] 的**覆盖度见证**）。
    pub(super) blocks_read: u64,
}

/// 试听被**拒绝**的原因（[ARCH-RT-005] 片 2b 的**受限版**口径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionRefusal {
    /// 主线侧**还没有任何快照** ⇒ 无从保证"共用武装表" ⇒ 拒绝。
    NoMainSnapshot,
    /// **音频配置**不同：采样率 / 块长 / 声道数 / 声相律。
    AudioConfig,
    /// **设备链**不同：轨道集合、每轨混音参数（增益/声相/静音/独奏/器件数）或插入参数。
    DeviceChain,
    /// **自动化目标**不同（宿主投影的定长指纹）。
    AutomationTargets,
    /// **PDC 计划**不同（拓扑序 / 累积延迟 / 补偿延迟）。
    PdcPlan,
}

impl AuditionRefusal {
    /// 稳定短名（用于读数与错误报告；⛔ 不改语义）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoMainSnapshot => "no-main-snapshot",
            Self::AudioConfig => "audio-config",
            Self::DeviceChain => "device-chain",
            Self::AutomationTargets => "automation-targets",
            Self::PdcPlan => "pdc-plan",
        }
    }
}

/// 逐格片段激发的**拒绝原因**（与 [`AuditionRefusal`] 分开：A/B 试听不会
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipLaunchRefusal {
    /// 运行时没有挂第二分支（宿主必须先 attach）。
    NoBranch,
    /// 第二分支正在盲听或已在激发另一格。
    Busy,
    /// 片段结束帧不晚于切换帧（时值为空 / 时值换算后没有帧）。
    EmptySpan,
}

impl ClipLaunchRefusal {
    /// 稳定短名（宿主把它写进如实回执）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoBranch => "no-branch",
            Self::Busy => "busy",
            Self::EmptySpan => "empty-span",
        }
    }
}

/// **自动化目标的定长指纹**（[ARCH-RT-005] 片 2b）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationTargets {
    entities: [EntityId; MAX_TRACK_SLOTS],
    counts: [u16; MAX_TRACK_SLOTS],
    len: usize,
}

impl AutomationTargets {
    /// 没有任何自动化目标。
    #[must_use]
    pub fn empty() -> Self {
        Self {
            entities: [EntityId::default(); MAX_TRACK_SLOTS],
            counts: [0; MAX_TRACK_SLOTS],
            len: 0,
        }
    }

    /// 从**已按实体升序去重**的 `(实体, 目标条数)` 序列投影（多余项被截断）。
    #[must_use]
    pub fn from_sorted(pairs: &[(EntityId, u16)]) -> Self {
        let mut out = Self::empty();
        for (entity, count) in pairs.iter().take(MAX_TRACK_SLOTS) {
            out.entities[out.len] = *entity;
            out.counts[out.len] = *count;
            out.len += 1;
        }
        out
    }

    /// 有效项数。
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// 是否为空。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// 两份版本的**拓扑**是否一致；不一致 ⇒ `Some(原因)`（[ARCH-RT-005] 片 2b）。
#[must_use]
pub fn audition_topology_mismatch(
    main: &EngineSnapshot,
    proposal: &EngineSnapshot,
    main_automation: AutomationTargets,
    proposal_automation: AutomationTargets,
) -> Option<AuditionRefusal> {
    if main.sample_rate() != proposal.sample_rate()
        || main.block_frames() != proposal.block_frames()
        || main.channels() != proposal.channels()
        || main.pan_law() != proposal.pan_law()
    {
        return Some(AuditionRefusal::AudioConfig);
    }
    if main.tracks() != proposal.tracks()
        || main.inserts() != proposal.inserts()
        || main.lane_chains() != proposal.lane_chains()
    {
        return Some(AuditionRefusal::DeviceChain);
    }
    if main_automation != proposal_automation {
        return Some(AuditionRefusal::AutomationTargets);
    }
    if main.pdc() != proposal.pdc() {
        return Some(AuditionRefusal::PdcPlan);
    }
    None
}

/// 一次**排队等待量化点**的场景启动（[ARCH-RT-005 族]：⭐ 照 [`AuditionBranch`] 的形状）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingSceneLaunch {
    /// 目标场景身份（⭐ 只作读数；引擎不认识场景实体）。
    pub scene_id: Option<yeban_model::EntityId>,
    /// 该场景的 **tempo 覆盖**（BPM）。
    pub tempo_bpm: f64,
    /// 生效的**绝对帧**（由 `switch_frame` 与当前位置在控制路径算好）。
    pub switch_frame: u64,
    /// 距生效帧还剩多少帧（控制路径置入；回调内只减）。
    pub frames_until_switch: u64,
    /// 武装时走带是**停住**的 ⇒ 到点时先起播，再应用 tempo 覆盖。
    pub start_transport: bool,
}

impl PendingSceneLaunch {
    /// 控制路径：按**当前位置**与**生效帧**武装一次启动。
    #[must_use]
    pub fn arm(
        scene_id: Option<yeban_model::EntityId>,
        tempo_bpm: f64,
        switch_frame: u64,
        position_frames: u64,
        start_transport: bool,
    ) -> Self {
        Self {
            scene_id,
            tempo_bpm,
            switch_frame,
            frames_until_switch: switch_frame.saturating_sub(position_frames),
            start_transport,
        }
    }

    /// 本次启动的**绝对生效帧**。
    #[must_use]
    pub const fn switch_frame(&self) -> u64 {
        self.switch_frame
    }

    /// 距生效还有多少帧（`0` ＝ 本块内就该生效）。
    #[must_use]
    pub const fn frames_until_switch(&self) -> u64 {
        self.frames_until_switch
    }

    /// 实时路径：走完 `frames` 帧 ⇒ 若已跨过生效帧就返回 `true`（**恰好一次**）。
    pub const fn advance(&mut self, frames: u64) -> bool {
        self.frames_until_switch = self.frames_until_switch.saturating_sub(frames);
        self.frames_until_switch == 0
    }
}

/// 场景启动的**生效帧** —— 控制面 [`EngineRuntime::queue_scene_launch`] 与事件面
pub(super) fn scene_launch_switch_frame(
    transport: &Transport,
    quantization: yeban_model::LaunchQuantization,
    time_signature: yeban_model::TimeSignature,
    bar_grid: Option<&yeban_model::BarGrid>,
) -> u64 {
    let position_frames = transport.position_frames();
    match quantization {
        yeban_model::LaunchQuantization::Off => position_frames,
        other => {
            let tick = crate::transport::next_launch_quantization_tick_with_grid(
                transport.position_ticks(),
                other,
                time_signature,
                bar_grid,
            );
            transport.frames_for_tick(tick)
        }
    }
}

/// 武装一次场景启动（`queue_scene_launch` 的**唯一本体**）。
pub(super) fn arm_scene_launch(
    transport: &Transport,
    pending: &mut Option<PendingSceneLaunch>,
    scene_id: Option<EntityId>,
    tempo_bpm: f64,
    quantization: yeban_model::LaunchQuantization,
    time_signature: yeban_model::TimeSignature,
    bar_grid: Option<&yeban_model::BarGrid>,
) {
    let position_frames = transport.position_frames();
    let switch_frame = scene_launch_switch_frame(transport, quantization, time_signature, bar_grid);
    *pending = Some(PendingSceneLaunch::arm(
        scene_id,
        tempo_bpm,
        switch_frame,
        position_frames,
        !transport.is_playing(),
    ));
}

/// 回编曲的**待生效项**（`HandoffToTimeline` 的武装形态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingHandoff {
    /// 生效 tick（960 PPQ）。
    pub at_tick: u64,
}

/// 回编曲武装/立即应用的**唯一本体**（控制面方法与实时侧事件出队共用）。
pub(super) fn arm_or_apply_handoff(
    transport: &Transport,
    pending_handoff: &mut Option<PendingHandoff>,
    active_scene_id: &mut Option<yeban_model::EntityId>,
    handoffs_applied: &mut u64,
    at_tick: u64,
) {
    if active_scene_id.is_none() {
        *pending_handoff = None;
        return;
    }
    if !transport.is_playing() || at_tick <= transport.position_ticks() {
        *active_scene_id = None;
        *handoffs_applied = handoffs_applied.saturating_add(1);
        *pending_handoff = None;
    } else {
        *pending_handoff = Some(PendingHandoff { at_tick });
    }
}

impl AuditionBranch {
    /// 控制路径：按采样率**预计算等功率淡化表**，并记下本次的**切换帧**。
    pub fn prepare(&mut self, sample_rate: u32, switch_frame: u64, position_frames: u64) {
        let len = crate::mixer::crossfade_len_frames(sample_rate as f32).max(1);
        if self.fade.len() != len + 1 {
            self.fade = (0..=len)
                .map(|index| crate::mixer::crossfade_gains(index as f32 / len as f32))
                .collect();
        }
        self.switch_frame = switch_frame;
        self.frames_until_switch = switch_frame.saturating_sub(position_frames);
    }

    /// 本次试听的**绝对切换帧**（`0` ＝ 还没开始过）。
    #[must_use]
    pub const fn switch_frame(&self) -> u64 {
        self.switch_frame
    }

    /// 已存下的切换倒计时（帧）。
    #[must_use]
    pub const fn frames_until_switch(&self) -> u64 {
        self.frames_until_switch
    }

    /// 第二分支真的被渲染过的块数（空闲时必须是 `0`）。
    #[must_use]
    pub const fn blocks_read(&self) -> u64 {
        self.blocks_read
    }

    /// 淡化表（`fade[k] = crossfade_gains(k / fade_len)`）；空 ＝ 还没 prepare。
    #[must_use]
    pub fn fade_table(&self) -> &[(f32, f32)] {
        &self.fade
    }

    /// 在册化第二份版本。
    #[must_use]
    pub fn attach(slot: &Arc<SnapshotSlot>, retire: RetireProducer) -> Self {
        Self {
            reader: SnapshotReader::attach(slot, retire),
            synth: Box::new(SynthEngine::new(yeban_model::DEFAULT_SAMPLE_RATE_HZ)),
            block: Box::new(AudioBlock::new()),
            armed_revision: None,
            fade: Box::default(),
            frames_until_switch: 0,
            switch_frame: 0,
            blocks_read: 0,
        }
    }

    /// 本分支当前持有的快照**修订号**（`None` ＝ 还没锚到过快照）。
    #[must_use]
    pub fn held_revision(&self) -> Option<u64> {
        self.reader.held().map(|snapshot| snapshot.revision())
    }
}

/// **等功率混合**：`out = out·g_out + other·g_in`，逐样本（[ARCH-RT-005] 片 2c）。
pub(super) fn blend_equal_power(
    out: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    other: &AudioBlock<DEFAULT_BLOCK_FRAMES>,
    frames: usize,
    frames_until_switch: u64,
    fade: &[(f32, f32)],
) {
    if fade.is_empty() {
        return;
    }
    let last = fade.len() - 1;
    let frames = frames.min(out.frames()).min(other.frames());
    let other_left = other.left();
    let other_right = other.right();
    let (out_left, out_right) = out.stereo_mut();
    for index in 0..frames {
        let offset = (index as u64).saturating_sub(frames_until_switch);
        #[allow(clippy::cast_possible_truncation)]
        let table_index = (offset as usize).min(last);
        let (gain_out, gain_in) = fade[table_index];
        out_left[index] = out_left[index] * gain_out + other_left[index] * gain_in;
        out_right[index] = out_right[index] * gain_out + other_right[index] * gain_in;
    }
}
