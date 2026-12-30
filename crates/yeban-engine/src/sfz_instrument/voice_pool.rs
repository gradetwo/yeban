//! 实时侧定长 SFZ 声部池 `SfzVoice` 与 `SfzVoicePool`。

use std::sync::Arc;

use yeban_dsp::polysynth::{NO_PITCH_SHAPE, steal_fade_frames_for};
use yeban_dsp::voice_filter::{ThreeBandEq, ThreeBandEqBand, ThreeBandEqKind, VoiceFilter};
use yeban_sfz::instrument::{LoopMode, NotePolyphony, OffMode, Polyphony};
use yeban_sfz::modulation::{AmpegParam, tune_ratio_from_cents};
use yeban_sfz::pitch_eg::{PitchEg, PitchEgSource};
use yeban_sfz::playback::LoopWindow;

use super::bus_bank::BusBank;
use super::envelope::{
    AmpegRun, AmpegShape, AmpegStage, ENV_RELEASING, ENV_STAGE_IDLE, EgRun, EgSpan, EgVoiceState,
    ModEgRun, ampeg_run_from_values, env_stage_of, seconds_to_frames,
};
use super::fade::{EnvRun, FadeRamp};
use super::lfo::{LfoSpan, LfoVoiceState};
use super::{
    BusSend, DfdReadCtx, PreparedRegion, PreparedSfz, mix_span_into, rate_is_usable, reduce_travel,
};

/// 每轨的 **SFZ 声部数上限**（定长池）。
pub const SFZ_VOICES_PER_TRACK: usize = 16;

/// 每个音高独立维护的 round-robin 力度层上限（零堆分配，ISS-MY54UBPL-5306AA）。
const RR_VEL_LAYERS: usize = 8;

/// ✂️ **实时侧的一个 SFZ 声部**：定长、`Copy`、无指针 [ARCH-RT-001]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfzVoice {
    /// 源采样位置（帧；浮点 ⇒ 分数速率与线性插值）。
    pub(super) position: f32,
    /// 每样本的源位置增量（触发时从摊平表抄来）。
    pub(super) rate: f32,
    /// ⭐ **引擎层的轨增益门**（`track_gain` ＝ 可闻门 × 推子；触发期抄下，此后不变）。
    pub(super) track_gain: f32,
    /// 触发该声部的音高（诊断与判据用）。
    note: u8,
    /// 触发该声部的力度（诊断与判据用）。
    velocity: u8,
    /// 是否在发声（`false` ⇒ 逐样本循环整段跳过）。
    active: bool,
    /// ⭐ **包络段位**（任务 `#92`；编码见 [`ENV_STAGE_IDLE`] 一族常量，
    pub(super) env_stage: u8,
    /// ⭐ **包络段内计数**（任务 `#92`）：**自触发起的帧数**（进入释放/等回绕后**冻结**）。
    pub(super) env_counter: u32,
    /// ⭐ **该声部播哪一份摊平样本**（[`PreparedSfz::samples`] 的下标；触发时抄自
    sample_index: u16,
    /// ⭐ **该声部来自哪一条摊平区域**（[`PreparedSfz::regions`] 的下标；触发时抄下）。
    region_index: u16,
    /// **行进边界**：见类型文档的"终点口径"。
    source_end: u64,
    /// **引擎侧终点**（绝对样本位置）：来自 [`crate::synth::ScheduledNote::end_sample`]。
    pub(super) end_sample: u64,
    /// ⭐ **DFD 磁盘流槽句柄**（`DfdStreamHandle::NONE` 表示全量内存样本）。
    dfd_handle: crate::dfd::DfdStreamHandle,
}

impl SfzVoice {
    /// 空闲声部（哨兵；`active == false` ⇒ 不参与渲染）。
    pub const EMPTY: Self = Self {
        position: 0.0,
        rate: 0.0,
        track_gain: 0.0,
        note: 0,
        velocity: 0,
        active: false,
        env_stage: ENV_STAGE_IDLE,
        env_counter: 0,
        sample_index: PreparedRegion::NO_SAMPLE,
        region_index: 0,
        source_end: 0,
        end_sample: 0,
        dfd_handle: crate::dfd::DfdStreamHandle::NONE,
    };

    /// 组装一个**在发声**的声部（**触发期**调用；⛔ 逐样本路径不调用）。
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        note: u8,
        velocity: u8,
        rate: f32,
        track_gain: f32,
        sample_index: u16,
        region_index: u16,
        source_start: f32,
        source_end: u64,
        end_sample: u64,
    ) -> Self {
        Self {
            position: source_start,
            rate,
            track_gain,
            note,
            velocity,
            active: true,
            env_stage: ENV_STAGE_IDLE,
            env_counter: 0,
            sample_index,
            region_index,
            source_end,
            end_sample,
            dfd_handle: crate::dfd::DfdStreamHandle::NONE,
        }
    }

    /// 是否在发声。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// ⭐ **该声部的包络段位**（任务 `#92`）；`None` ＝ 该声部**没有**包络
    #[must_use]
    pub const fn envelope_stage(&self) -> Option<AmpegStage> {
        env_stage_of(self.env_stage)
    }

    /// ⭐ **原始段位字节**（含释放位；T-FIX-2012515 的包络形状缓存键用）。
    #[must_use]
    pub(crate) const fn envelope_stage_byte(&self) -> u8 {
        self.env_stage
    }

    /// ⭐ **该声部的包络段内计数**（自触发起的帧数；释放/等回绕期冻结）。
    #[must_use]
    pub const fn envelope_counter(&self) -> u32 {
        self.env_counter
    }

    /// 触发该声部的音高。
    #[must_use]
    pub const fn note(&self) -> u8 {
        self.note
    }

    /// 触发该声部的力度。
    #[must_use]
    pub const fn velocity(&self) -> u8 {
        self.velocity
    }

    /// ⭐ 该声部播哪一份摊平样本（[`PreparedSfz::samples`] 的下标）。
    #[must_use]
    pub const fn sample_index(&self) -> u16 {
        self.sample_index
    }

    /// ⭐ 该声部来自哪一条摊平区域（[`PreparedSfz::regions`] 的下标）。
    #[must_use]
    pub const fn region_index(&self) -> u16 {
        self.region_index
    }

    /// ⭐ **该声部的引擎层轨增益门**（`track_gain`；任务单 `#108` 起 ⛔ 不含乐器层增益）。
    #[must_use]
    pub const fn track_gain(&self) -> f32 {
        self.track_gain
    }

    /// 当前源采样位置（帧）。
    #[must_use]
    pub const fn source_position(&self) -> f32 {
        self.position
    }

    /// ⭐⭐ **该声部的基准步进**（`region.rate_per_note[note]` 的触发期副本；反向时为**负**）。
    #[must_use]
    pub const fn rate(&self) -> f32 {
        self.rate
    }

    /// 源采样终点（半开）。
    #[must_use]
    pub const fn source_end(&self) -> u64 {
        self.source_end
    }

    /// 引擎侧终点（绝对样本位置）。
    #[must_use]
    pub const fn end_sample(&self) -> u64 {
        self.end_sample
    }

    /// 释放（退休）。⛔ 不是堆释放：只是把状态翻回哨兵 [红线 7]。
    pub(crate) fn silence(&mut self) {
        *self = Self::EMPTY;
    }
}

/// 每轨的 **SFZ 声部池**：定长 `[SfzVoice; 16]`，**全 `Copy`** [ARCH-RT-001]。
#[derive(Debug)]
struct EqBank {
    left: [ThreeBandEq; SFZ_VOICES_PER_TRACK],
    right: [ThreeBandEq; SFZ_VOICES_PER_TRACK],
}

impl EqBank {
    fn new() -> Self {
        Self {
            left: [ThreeBandEq::BYPASSED; SFZ_VOICES_PER_TRACK],
            right: [ThreeBandEq::BYPASSED; SFZ_VOICES_PER_TRACK],
        }
    }

    fn reset(&mut self, index: usize) {
        self.left[index].reset();
        self.right[index].reset();
    }
}

/// 每轨的 **SFZ 声部池**：定长 `[SfzVoice; 16]`，全 `Copy`；EQ 状态内联在池级 `EqBank`。
#[derive(Debug)]
pub struct SfzVoicePool {
    /// ⭐ **实时弯音轮值**（7 位，`None` ＝ 一条 `0xE0` 都没收到过；本单新增）。
    pitch_wheel: Option<u8>,
    prev_pitch_wheel: Option<u8>,
    /// ⭐ **`ampeg_dynamic=0` 的段级包络形状缓存**（T-FIX-2012515；每槽 28 B
    ampeg_shapes: [AmpegShape; SFZ_VOICES_PER_TRACK],
    /// 定长声部表（下标稳定 ⇒ 触发分配是确定性的：取最低空闲槽 [ARCH-DET-001]）。
    voices: [SfzVoice; SFZ_VOICES_PER_TRACK],
    /// 每槽**挂起**的待接管声部（淡出窗口里与 victim 共用一个槽 ⇒ 定容池也能同时
    pending: [SfzVoice; SFZ_VOICES_PER_TRACK],
    /// 该槽是否有挂起声部。
    pending_active: [bool; SFZ_VOICES_PER_TRACK],
    /// 每槽的窃取淡出状态（非淡出恒 [`FadeRamp::NONE`]）。
    fade: [FadeRamp; SFZ_VOICES_PER_TRACK],
    /// 每槽最近一次触发的序号（越大越晚；victim 键的第二段）。
    order: [u64; SFZ_VOICES_PER_TRACK],
    /// 下一个触发序号（单调递增、`wrapping_add`）。
    order_counter: u64,
    /// 窃取淡出帧数（默认 3 ms × 采样率；`0` ＝ 硬窃取，判据可注入）。
    steal_fade_frames: u32,
    /// 因池满被**丢弃**的声部数（**累计、单调递增**；与 [`Self::active_count`] 的量规配对）。
    dropped: u64,
    /// 池满时**窃取**（换掉别人）的声部数（**累计、单调递增**）。
    stolen: u64,
    /// ⭐ **效果总线运行态**（`ADR-0077` D5）：无 `<effect bus=fxN>` ⇒ `None`。
    buses: Option<Box<BusBank>>,
    /// ⭐ **ARIA 三段 EQ 的逐槽状态**（左右各一只 `ThreeBandEq`；
    eq: EqBank,
    /// 本池至今重建过几次总线（判据仪器：稳态渲染必须**不增长**）。
    bus_builds: u64,
    /// ⭐ **每音高的触发计数**（round-robin 的推进量；`seq_*` 用）。
    seq_occurrence: [u32; 128],
    /// ⭐ **释放族的每音高触发计数**（本片；与 [`Self::seq_occurrence`] **分开**）。
    release_occurrence: [u32; 128],
    /// 按 `(lovel, hivel)` 力度层独立计数的 round-robin 状态（零堆分配，ISS-MY54UBPL-5306AA）。
    seq_layer_bounds: [[(u8, u8); RR_VEL_LAYERS]; 128],
    seq_layer_len: [u8; 128],
    seq_layer_occ: [[u32; RR_VEL_LAYERS]; 128],
    release_layer_bounds: [[(u8, u8); RR_VEL_LAYERS]; 128],
    release_layer_len: [u8; 128],
    release_layer_occ: [[u32; RR_VEL_LAYERS]; 128],
    /// ⭐ **每个键最近一次 note-on 的绝对帧**（本片；`rt_decay` 的按住时长起点）。
    key_on_frame: [u64; 128],
    /// ⭐ **每个键最近一次 note-on 的力度**（本片；释放声部的力度来源）。
    key_velocity: [u8; 128],
    /// ⭐ **池的采样率**（本片；`rt_decay` 的帧 → 秒）。
    sample_rate: f32,
    /// ⭐ **延音踏板是否踩下**（CC64 ≥ 64；本片）。
    pedal_down: bool,
    /// ⭐ **被踏板挂住的键**（键已松开、等踏板松开；本片）。
    sustained: [bool; 128],
    /// ⭐ `#341`：**触发那一刻**"其它音符的按住数"（`trigger=first` / `legato` 用）。
    held_notes: Option<u32>,
    /// ⭐ **上一次 `trigger_note` 的音高**（portamento 的 key delta 来源）。
    last_key: Option<u8>,
    /// ⭐ **最后按下的 keyswitch 键**（T-FIX-2016973；`None` ＝ 开机态，
    /// 门控落到各区域的 `sw_default`）。
    last_keyswitch: Option<u8>,
    /// 前一次触发的演奏音符（`sw_previous` 真连奏音程门控用）。
    last_played_note: Option<u8>,
    /// ⭐ **此刻按住的键位图**（T-FIX-2016973；`sw_down` / `sw_up` 的状态源）。
    keys_down: [u64; 2],
    /// ⭐ **每键按住的到期帧**（T-FIX-2016973）：离线调度音符的 `end_sample`；
    /// 实时路径为 `u64::MAX`，靠 note-off 清位。到期后视为已松开。
    keys_down_until: [u64; 128],
    /// ⭐ **正在滑音的槽**（`u8::MAX` ＝ 没有）。
    porta_slot: u8,
    /// 该滑音声部的 key delta（半音；`CC141` 在求值处取绝对值）。
    porta_delta: i8,
    /// 该滑音声部自触发起的帧数。
    porta_frame: u32,
    /// ⭐ **弯音形状下标（每槽一份）**：触发该槽声部的音符在调度表旁表
    pitch_shape: [u16; SFZ_VOICES_PER_TRACK],
    /// ⭐ 挂起声部的弯音形状下标（与 [`Self::pending`] 同步写入、提升时同步搬运；
    pending_pitch_shape: [u16; SFZ_VOICES_PER_TRACK],
    /// ⭐ **该槽声部的音符起始帧**（引擎绝对位置）：弯音局部时间的原点
    note_start: [u64; SFZ_VOICES_PER_TRACK],
    /// ⭐ 挂起声部的音符起始帧（与 [`Self::pending`] 同步写入、提升时同步搬运；
    pending_note_start: [u64; SFZ_VOICES_PER_TRACK],
    /// ⭐ **该槽声部的起播延迟帧数**（`delay` / `delay_ccN`；相对
    delay_frames: [u32; SFZ_VOICES_PER_TRACK],
    /// ⭐ 挂起声部的起播延迟帧数（与 [`Self::pending`] 同步写入、提升时搬运；
    pending_delay_frames: [u32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **每槽声部的已回绕次数**（T-FIX-282：`loop_count` 的计数器）。
    loop_wraps: [u32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **挂起声部的已回绕次数**（与 [`Self::pending`] 同步写入、提升时同步搬运；
    pending_loop_wraps: [u32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **每槽声部的 `count` 已播遍数**（T-FIX-645：整段重复的逐声部计数；
    count_plays: [u32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **挂起声部的 `count` 已播遍数**（与 [`Self::pending`] 同步写入、提升时同步搬运；
    pending_count_plays: [u32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **每槽声部的 `count` 重播起点**（T-FIX-645：行进起点；`f32` × 16 ＝
    count_restart: [f32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **挂起声部的 `count` 重播起点**（与 [`Self::pending`] 同步写入、提升时同步搬运；
    pending_count_restart: [f32; SFZ_VOICES_PER_TRACK],
    /// ⭐ **每槽声部的静态滤波器**（SFZ 滤波静态族；`yeban-dsp` 的
    filters: [VoiceFilter; SFZ_VOICES_PER_TRACK],
    /// ⭐ **每槽声部的右声道滤波器**（立体声样本通路片；88 B × 16 ＝ 1408 B / 池）。
    filters_r: [VoiceFilter; SFZ_VOICES_PER_TRACK],
    /// T-FIX-279：第二级滤波器（左/右各一份，与 `filters` 同四处赋值）。
    filters2: [VoiceFilter; SFZ_VOICES_PER_TRACK],
    filters2_r: [VoiceFilter; SFZ_VOICES_PER_TRACK],
    /// ⭐ **每槽两族调制包络的持久状态**（SFZ 包络族片；`[fil, pitch]` 各一份
    eg_states: [(EgVoiceState, EgVoiceState); SFZ_VOICES_PER_TRACK],
    /// ⭐ **LFO 推进状态**（SFZ LFO 片）：与 `eg_states` 同款池侧持有、
    lfo_states: [LfoVoiceState; SFZ_VOICES_PER_TRACK],
    /// 是否曾经触发过声部或踏板挂起（`false` 时 `silence()` 直接 O(1) 返回，避免非 SFZ 轨每量子清空 ~18KB 状态）。
    dirty: bool,
    /// 可选自定义 DFD 流式读取器（`None` 时按需使用进程共享 `DfdStreamer::shared()`）。
    dfd_streamer: Option<Arc<crate::dfd::DfdStreamer>>,
    /// 立体声左声道渲染期间暂缓释放 DFD 流槽，待右声道渲染完毕后再释放。
    defer_dfd_release: bool,
    /// 离线渲染无限复音溢出池开关（实时音频回调恒 `false`，`extra_pools` 恒空，零堆分配）。
    allow_overflow: bool,
    /// 离线 >16 层叠加溢出子池（实时模式恒空；ISS-MY6XTCI6-65645A）。
    extra_pools: Vec<Box<SfzVoicePool>>,
}

/// ⭐ **立体声双跑的槽状态快照**（立体声样本通路片）。
#[derive(Clone, Copy)]
struct SlotRenderSnapshot {
    voice: SfzVoice,
    pending: SfzVoice,
    pending_active: bool,
    fade: FadeRamp,
    filter: VoiceFilter,
    filter2: VoiceFilter,
    eg_states: (EgVoiceState, EgVoiceState),
    lfo_state: LfoVoiceState,
    pitch_shape: u16,
    pending_pitch_shape: u16,
    note_start: u64,
    pending_note_start: u64,
    delay_frames: u32,
    pending_delay_frames: u32,
    /// ⭐ 每槽的已回绕次数（T-FIX-282；与 `position` 同一条快照纪律）。
    loop_wraps: u32,
    /// ⭐ 挂起侧的已回绕次数（T-FIX-282；同上）。
    pending_loop_wraps: u32,
    /// ⭐ 每槽的 `count` 已播遍数（T-FIX-645；与 `loop_wraps` 同一条快照纪律）。
    count_plays: u32,
    /// ⭐ 挂起侧的 `count` 已播遍数（T-FIX-645；同上）。
    pending_count_plays: u32,
    porta_frame: u32,
}

impl SfzVoicePool {
    /// ⭐ **设实时弯音轮值**（7 位；`None` ＝ 不清/未收到）。本单新增。
    pub fn set_pitch_wheel(&mut self, wheel: Option<u8>) {
        self.pitch_wheel = wheel;
        for extra in &mut self.extra_pools {
            extra.set_pitch_wheel(wheel);
        }
    }

    /// 启用/关闭离线 SFZ >16 层复音溢出池（仅离线渲染使用，实时回调恒保持 `false`）。
    pub fn set_offline_overflow(&mut self, enabled: bool) {
        self.allow_overflow = enabled;
        if !enabled {
            self.extra_pools.clear();
        }
    }

    /// ⭐ 控制线程**预热**总线（构造 `Vec` 与 `Reverb`；⛔ 不在音频回调里发生）。
    /// 判据 SFX-9（ADR-0077）：渲染之前总线已建好，稳态渲染零重建
    /// （`bus_builds` 不增长）。
    pub fn warm_buses(&mut self, plan: &PreparedSfz, frames: usize) {
        if !plan.has_effect_buses() {
            return;
        }
        if self.buses.as_deref().is_some_and(|bank| {
            bank.frames >= frames
                && bank.kinds == plan.bus_kinds()
                && bank.orders == plan.bus_orders()
                && bank.tone == plan.bus_tone()
        }) {
            return;
        }
        self.buses = Some(Box::new(BusBank::new(
            plan.bus_kinds(),
            plan.bus_orders(),
            plan.bus_tone(),
            plan.bus_offsets(),
            frames,
            self.sample_rate,
        )));
        self.bus_builds = self.bus_builds.saturating_add(1);
    }

    /// 运行期 `set_params` 写过多少次（判据 A03 的迟滞读数；无总线 ⇒ 0）。
    #[must_use]
    pub fn bus_param_writes(&self) -> u64 {
        self.buses.as_deref().map_or(0, |bank| bank.tune_writes)
    }

    /// 本池至今重建过几次总线（`0` ＝ 从未；稳态渲染时必须**不增长**）。
    /// 判据 A02（ADR-0077 §7.4.9）：运行期 CC 热改同一轮里本读数保持 1
    /// （零重建）——重建只发生在计划形状变化时，`tune` 永不重建。
    #[must_use]
    pub const fn bus_builds(&self) -> u64 {
        self.bus_builds
    }

    /// ⭐ 把总线运行态**取出来**（`take` ＋ 归还）：逐槽渲染期间 `self.buses` 是
    fn take_bank(&mut self, plan: &PreparedSfz, frames: usize) -> Option<Box<BusBank>> {
        if !plan.has_effect_buses() {
            return self.buses.take();
        }
        let rebuilt = match self.buses.as_deref() {
            Some(bank)
                if bank.frames >= frames
                    && bank.kinds == plan.bus_kinds()
                    && bank.tone == plan.bus_tone() =>
            {
                false
            }
            Some(_) | None => true,
        };
        if rebuilt {
            self.buses = Some(Box::new(BusBank::new(
                plan.bus_kinds(),
                plan.bus_orders(),
                plan.bus_tone(),
                plan.bus_offsets(),
                frames,
                self.sample_rate,
            )));
            self.bus_builds = self.bus_builds.saturating_add(1);
        }
        let mut bank = self.buses.take();
        if let Some(bank) = bank.as_deref_mut() {
            bank.clear(frames);
        }
        bank
    }

    /// 取本槽的双跑快照（见 [`SlotRenderSnapshot`]）。
    fn snapshot_slot(&self, index: usize) -> SlotRenderSnapshot {
        SlotRenderSnapshot {
            voice: self.voices[index],
            pending: self.pending[index],
            pending_active: self.pending_active[index],
            fade: self.fade[index],
            filter: self.filters[index],
            filter2: self.filters2[index],
            eg_states: self.eg_states[index],
            lfo_state: self.lfo_states[index],
            pitch_shape: self.pitch_shape[index],
            pending_pitch_shape: self.pending_pitch_shape[index],
            note_start: self.note_start[index],
            pending_note_start: self.pending_note_start[index],
            delay_frames: self.delay_frames[index],
            pending_delay_frames: self.pending_delay_frames[index],
            loop_wraps: self.loop_wraps[index],
            pending_loop_wraps: self.pending_loop_wraps[index],
            count_plays: self.count_plays[index],
            pending_count_plays: self.pending_count_plays[index],
            porta_frame: self.porta_frame,
        }
    }

    /// 恢复本槽的双跑快照（⛔ 不动 `filters_r`，理由见 [`SlotRenderSnapshot`]）。
    fn restore_slot(&mut self, index: usize, snapshot: &SlotRenderSnapshot) {
        self.voices[index] = snapshot.voice;
        self.pending[index] = snapshot.pending;
        self.pending_active[index] = snapshot.pending_active;
        self.fade[index] = snapshot.fade;
        self.filters[index] = snapshot.filter;
        self.filters2[index] = snapshot.filter2;
        self.eg_states[index] = snapshot.eg_states;
        self.lfo_states[index] = snapshot.lfo_state;
        self.pitch_shape[index] = snapshot.pitch_shape;
        self.pending_pitch_shape[index] = snapshot.pending_pitch_shape;
        self.note_start[index] = snapshot.note_start;
        self.pending_note_start[index] = snapshot.pending_note_start;
        self.delay_frames[index] = snapshot.delay_frames;
        self.pending_delay_frames[index] = snapshot.pending_delay_frames;
        self.loop_wraps[index] = snapshot.loop_wraps;
        self.pending_loop_wraps[index] = snapshot.pending_loop_wraps;
        self.count_plays[index] = snapshot.count_plays;
        self.pending_count_plays[index] = snapshot.pending_count_plays;
        self.porta_frame = snapshot.porta_frame;
    }
}

/// ⭐ **逐块路径的四个区域读数**（[`SfzVoicePool::slot_readings`] 的产物）。
#[derive(Clone, Debug, PartialEq)]
struct SlotReadings {
    /// 有效循环窗口（[`PreparedRegion::loop_window`] 的归约结果）。
    loop_window: Option<LoopWindow>,
    /// ⭐ **循环重复次数**（T-FIX-282：[`PreparedRegion::loop_count`] 原样；
    loop_count: u32,
    /// ⭐ **整段总播放次数**（T-FIX-645：[`PreparedRegion::count`] 的生效值，
    plays_total: u32,
    /// ⭐ **循环接缝交叉淡化长度**（T-FIX-282：[`PreparedRegion::loop_crossfade_frames`]；
    loop_crossfade_frames: u32,
    /// ⭐ **本块的逐样本增益**（任务单 `#108`）＝ **乐器层**
    gain: f32,
    /// ⭐⭐ **本块的逐样本步进**（任务单 `#116`）＝ `voice.rate()`（触发期抄下的**基准**
    pub(super) rate: f32,
    /// **生效的引擎终点**：`u64::MAX` ＝「本块不由 `end_sample` 截止」（见 `slot_readings`）。
    limit: u64,
    /// ⭐ **包络眼里的 note-off 帧**：`u64::MAX` ＝「**不理会** note-off」
    note_off: u64,
    /// ⭐ note-off 之后是否**继续循环**（`loop_continuous` ＋ 有效窗口；
    loop_during_release: bool,
    /// 该区域的帧口径包络参数；`None` ＝ 透明包络（⛔ 逐样本不加浮点运算）。
    env: Option<AmpegRun>,
    /// ⭐ **portamento 的 pitch 轨迹**；`None` ＝ 该区域音高不随时间变化。
    pitch: Option<PitchTrack>,
    /// ⭐ **滤波包络的帧口径形状**（SFZ 包络族片）；`None` ＝ 透明或无滤波可调。
    fil_run: Option<EgRun>,
    /// ⭐ **音高包络的帧口径形状**（[`PreparedRegion::pitcheg_run`]；同上）。
    pitch_run: Option<EgRun>,
    /// ⭐ fileg 的调制基准（Hz）＝ 配置本槽滤波时用的同一个静态有效截止。
    base_cutoff_hz: f32,
}

/// ⭐ **一个声部的 pitch 轨迹**（portamento）：包络 ＋ key delta ＋ 已走帧数。
#[derive(Debug, Clone, PartialEq)]
struct PitchTrack {
    /// 该区域的 pitch 包络（已按 `egN_pitch_oncc140|141` 定好来源）。
    eg: PitchEg,
    /// key delta（**有符号**半音；`KeyDeltaAbsolute` 已在构造处取了绝对值）。
    key_delta: f32,
    /// 自触发起的帧数（`SfzVoice::eg_frame` 的快照）。
    frames: u32,
}

impl PitchTrack {
    /// `frame` 那一帧的**速率乘子** `2^(cents / 1200)`。
    fn ratio_at(&self, frame: u32, hz: f32) -> f32 {
        if hz.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) || !hz.is_finite() {
            return 1.0;
        }
        let cents = self.eg.cents_at(frame as f32 / hz, self.key_delta);
        if !cents.is_finite() {
            return 1.0;
        }
        libm::exp2f(cents / 1200.0)
    }
}

/// ⭐ **弯音音分 → 速率乘子** `2^(cents / 1200)`（本单新增）：与
fn bend_ratio(cents: f32) -> f32 {
    if cents.is_finite() {
        libm::exp2f(cents / 1200.0)
    } else {
        1.0
    }
}

/// 分声道渲染的**栈上分块长**（一个槽每趟渲染 ≤ 这么多帧，再按声相加进左右总线）。
pub const STEREO_CHUNK_FRAMES: usize = 128;

impl SfzVoicePool {
    /// ⭐ `#341`：设定**本次触发**的"其它音符按住数"。
    pub fn set_held_notes(&mut self, held: Option<u32>) {
        self.held_notes = held;
    }

    /// ⭐ **设延音踏板状态**（CC64 ≥ 64；本片）。返回是否发生 **down → up** 的跃变。
    pub fn set_pedal(&mut self, down: bool) -> bool {
        let released = self.pedal_down && !down;
        self.pedal_down = down;
        released
    }

    /// ⭐ 踏板此刻是否踩下（本片）。
    #[must_use]
    pub const fn pedal_down(&self) -> bool {
        self.pedal_down
    }

    /// ⭐ 标记"该键已松开、等踏板"（本片）。
    pub fn mark_sustained(&mut self, note: u8) {
        self.sustained[note as usize] = true;
        // 物理键已松开：keyswitch 按住态同步清除（T-FIX-2016973）。
        self.clear_key_down(note);
        self.dirty = true;
    }

    /// ⭐ **该键在 `frame` 时刻是否按住**（T-FIX-2016973）：位图 ＋ 到期帧，
    /// 离线音符到期后自动视为松开，实时靠 note-off 清位。
    fn key_down_at(&self, key: u8, frame: u64) -> bool {
        self.keys_down[usize::from(key) / 64] & (1u64 << (key % 64)) != 0
            && self.keys_down_until[usize::from(key)] > frame
    }

    /// 清掉某键的按住位（note-off / 踏板挂起；T-FIX-2016973）。
    fn clear_key_down(&mut self, note: u8) {
        self.keys_down[usize::from(note) / 64] &= !(1u64 << (note % 64));
        self.keys_down_until[usize::from(note)] = 0;
    }

    /// ⭐ 该键是否被踏板挂住（本片）。
    #[must_use]
    pub fn sustained(&self, note: u8) -> bool {
        self.sustained[note as usize]
    }

    /// ⭐ 清掉某键的挂起位（note-on 重触发 / 踏板松开之后；本片）。
    pub fn clear_sustained(&mut self, note: u8) {
        self.sustained[note as usize] = false;
    }

    /// 空池（⛔ 无分配：整个池是栈上/结构体内的定长数组）；淡出帧数按 `sample_rate` 定。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self {
            pitch_wheel: None,
            prev_pitch_wheel: None,
            ampeg_shapes: [AmpegShape::EMPTY; SFZ_VOICES_PER_TRACK],
            voices: [SfzVoice::EMPTY; SFZ_VOICES_PER_TRACK],
            pending: [SfzVoice::EMPTY; SFZ_VOICES_PER_TRACK],
            pending_active: [false; SFZ_VOICES_PER_TRACK],
            fade: [FadeRamp::NONE; SFZ_VOICES_PER_TRACK],
            order: [0; SFZ_VOICES_PER_TRACK],
            order_counter: 0,
            steal_fade_frames: steal_fade_frames_for(sample_rate),
            dropped: 0,
            stolen: 0,
            buses: None,
            eq: EqBank::new(),
            bus_builds: 0,
            seq_occurrence: [0; 128],
            release_occurrence: [0; 128],
            seq_layer_bounds: [[(u8::MAX, 0); RR_VEL_LAYERS]; 128],
            seq_layer_len: [0; 128],
            seq_layer_occ: [[0; RR_VEL_LAYERS]; 128],
            release_layer_bounds: [[(u8::MAX, 0); RR_VEL_LAYERS]; 128],
            release_layer_len: [0; 128],
            release_layer_occ: [[0; RR_VEL_LAYERS]; 128],
            key_on_frame: [0; 128],
            key_velocity: [0; 128],
            sample_rate,
            pedal_down: false,
            sustained: [false; 128],
            held_notes: None,
            last_key: None,
            last_keyswitch: None,
            last_played_note: None,
            keys_down: [0; 2],
            keys_down_until: [0; 128],
            porta_slot: u8::MAX,
            porta_delta: 0,
            porta_frame: 0,
            pitch_shape: [NO_PITCH_SHAPE; SFZ_VOICES_PER_TRACK],
            pending_pitch_shape: [NO_PITCH_SHAPE; SFZ_VOICES_PER_TRACK],
            note_start: [0; SFZ_VOICES_PER_TRACK],
            pending_note_start: [0; SFZ_VOICES_PER_TRACK],
            delay_frames: [0; SFZ_VOICES_PER_TRACK],
            pending_delay_frames: [0; SFZ_VOICES_PER_TRACK],
            loop_wraps: [0; SFZ_VOICES_PER_TRACK],
            pending_loop_wraps: [0; SFZ_VOICES_PER_TRACK],
            count_plays: [0; SFZ_VOICES_PER_TRACK],
            pending_count_plays: [0; SFZ_VOICES_PER_TRACK],
            count_restart: [0.0; SFZ_VOICES_PER_TRACK],
            pending_count_restart: [0.0; SFZ_VOICES_PER_TRACK],
            filters: [VoiceFilter::BYPASSED; SFZ_VOICES_PER_TRACK],
            filters_r: [VoiceFilter::BYPASSED; SFZ_VOICES_PER_TRACK],
            filters2: [VoiceFilter::BYPASSED; SFZ_VOICES_PER_TRACK],
            filters2_r: [VoiceFilter::BYPASSED; SFZ_VOICES_PER_TRACK],
            eg_states: [(EgVoiceState::INERT, EgVoiceState::INERT); SFZ_VOICES_PER_TRACK],
            lfo_states: [LfoVoiceState::INERT; SFZ_VOICES_PER_TRACK],
            dirty: false,
            dfd_streamer: None,
            defer_dfd_release: false,
            allow_overflow: false,
            extra_pools: Vec::new(),
        }
    }

    /// 注入自定义 DFD 流式读取器（用于测试隔离或自定义流槽容量）。
    pub fn set_dfd_streamer(&mut self, streamer: Arc<crate::dfd::DfdStreamer>) {
        for extra in &mut self.extra_pools {
            extra.set_dfd_streamer(Arc::clone(&streamer));
        }
        self.dfd_streamer = Some(streamer);
    }

    fn active_dfd_streamer(&self) -> &crate::dfd::DfdStreamer {
        match self.dfd_streamer.as_deref() {
            Some(s) => s,
            None => crate::dfd::DfdStreamer::shared().as_ref(),
        }
    }

    fn release_dfd_handle(&self, handle: crate::dfd::DfdStreamHandle) {
        if !self.defer_dfd_release && handle.is_valid() {
            self.active_dfd_streamer().release_slot(handle);
        }
    }

    /// 空池（48 kHz 的 3 ms 淡出）；引擎侧用 [`Self::new`] 传**真实采样率**。
    #[must_use]
    pub fn empty() -> Self {
        Self::new(yeban_dsp::DEFAULT_SAMPLE_RATE_F32)
    }

    /// 采样率变化（快照边界）：重算 3 ms 的帧数。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.steal_fade_frames = steal_fade_frames_for(sample_rate);
        self.sample_rate = sample_rate;
        for extra in &mut self.extra_pools {
            extra.set_sample_rate(sample_rate);
        }
    }

    /// 覆盖窃取淡出帧数（**判据/注入用**；`0` ＝ 硬窃取）。
    pub fn set_steal_fade_frames(&mut self, frames: u32) {
        self.steal_fade_frames = frames;
    }

    /// 当前窃取淡出帧数（默认 3 ms × 采样率）。
    #[must_use]
    pub const fn steal_fade_frames(&self) -> u32 {
        self.steal_fade_frames
    }

    /// ⭐ **为一个音符建声部**：**每一条匹配区域**占一个槽（多匹配 ＝ 叠加）。
    pub fn trigger_note(
        &mut self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        end_sample: u64,
        track_gain: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> usize {
        self.trigger_note_with_pitch(
            plan,
            note,
            velocity,
            0,
            end_sample,
            track_gain,
            cc,
            NO_PITCH_SHAPE,
            0.0,
        )
    }

    /// ⭐ **带弯音形状的触发**（本单新增）：在 [`Self::trigger_note`] 之上多带两件
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_note_with_pitch(
        &mut self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        start_sample: u64,
        end_sample: u64,
        track_gain: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
        pitch_shape: u16,
        tune_cents: f32,
    ) -> usize {
        self.trigger_event(
            plan,
            note,
            velocity,
            start_sample,
            end_sample,
            track_gain,
            cc,
            pitch_shape,
            tune_cents,
            yeban_sfz::instrument::TriggerEvent::NoteOn,
        )
    }

    /// ⭐ **note-off 触发释放族**（`trigger=release` / `release_key`；本片）。
    pub fn trigger_release(
        &mut self,
        plan: &PreparedSfz,
        note: u8,
        off_frame: u64,
        track_gain: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> usize {
        if !plan.has_release_regions() {
            return 0;
        }
        let velocity = self.key_velocity[note as usize];
        self.trigger_event(
            plan,
            note,
            velocity,
            off_frame,
            u64::MAX,
            track_gain,
            cc,
            NO_PITCH_SHAPE,
            0.0,
            yeban_sfz::instrument::TriggerEvent::NoteOff {
                pedal_down: self.pedal_down,
            },
        )
    }

    /// ⭐ **踏板松开触发**（`PedalUp`；本片）：只让 `trigger=release` 的区域响，
    pub fn trigger_pedal_up(
        &mut self,
        plan: &PreparedSfz,
        note: u8,
        off_frame: u64,
        track_gain: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> usize {
        if !plan.has_release_regions() {
            return 0;
        }
        let velocity = self.key_velocity[note as usize];
        self.trigger_event(
            plan,
            note,
            velocity,
            off_frame,
            u64::MAX,
            track_gain,
            cc,
            NO_PITCH_SHAPE,
            0.0,
            yeban_sfz::instrument::TriggerEvent::PedalUp,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger_event(
        &mut self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        start_sample: u64,
        end_sample: u64,
        track_gain: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
        pitch_shape: u16,
        tune_cents: f32,
        event: yeban_sfz::instrument::TriggerEvent,
    ) -> usize {
        let n = note as usize;
        self.dirty = true;
        let is_note_on = event == yeban_sfz::instrument::TriggerEvent::NoteOn;
        let is_cc = matches!(
            event,
            yeban_sfz::instrument::TriggerEvent::ControlChange { .. }
        );
        let key_delta = if is_note_on {
            match self.last_key {
                Some(previous) => i32::from(note) - i32::from(previous),
                None => 0,
            }
        } else {
            0
        };
        if is_note_on {
            let was_sustained = self.sustained[n];
            self.last_key = Some(note);
            self.key_on_frame[n] = start_sample;
            self.key_velocity[n] = velocity;
            self.sustained[n] = false;
            if was_sustained {
                self.damp_same_key_voices(note);
            }
            // keyswitch 运行时状态（T-FIX-2016973）：按住位图 ＋ 到期帧；
            // keyswitch 域内按键更新奏法记录，立即对本次及后续触发生效。
            self.keys_down[n / 64] |= 1u64 << (note % 64);
            self.keys_down_until[n] = end_sample;
            if plan.is_keyswitch_key(note) {
                self.last_keyswitch = Some(note);
            }
        }
        let mut created = 0usize;
        let mut active_before: u16 = 0;
        for (index, voice) in self.voices.iter().enumerate() {
            if voice.is_active() {
                active_before |= 1u16 << index;
            }
        }
        let (occurrence, rr_fallback) = if plan.has_round_robin() || plan.has_rand() {
            let layer_bounds = self.rr_velocity_layer_key(plan, note, velocity, is_note_on);
            let occurrence = if is_note_on {
                self.next_occurrence_for_layer(note, layer_bounds)
            } else {
                self.next_release_occurrence_for_layer(note, layer_bounds)
            };
            let fallback = if plan.has_round_robin() {
                self.round_robin_fallback(plan, note, velocity, occurrence, cc, event, start_sample)
            } else {
                None
            };
            (occurrence, fallback)
        } else {
            (0, None)
        };
        let rand = if plan.has_rand() {
            Some(yeban_sfz::instrument::trigger_rand(
                u64::from(occurrence),
                note,
                1,
            ))
        } else {
            None
        };
        let regions = plan.regions();
        // keyswitch 状态快照（T-FIX-2016973）：`self.is_key_down` 在循环前半段只读，免抄 1 KB `keys_down_until`。
        let last_keyswitch = self.last_keyswitch;
        let previous_note = self.last_played_note;
        if !plan.is_keyswitch_key(note) {
            self.last_played_note = Some(note);
        }
        let candidate_indices: &[u16] = if is_note_on {
            plan.note_on_region_indices(note)
        } else if is_cc {
            plan.cc_trigger_region_indices()
        } else {
            plan.release_region_indices(note)
        };
        for &raw_region_index in candidate_indices {
            let region_index = usize::from(raw_region_index);
            let region = &regions[region_index];
            let accepted = if is_note_on {
                region.accepts(note, velocity)
            } else if let yeban_sfz::instrument::TriggerEvent::ControlChange {
                controller,
                old,
                new,
            } = event
            {
                region.cc_trigger_crosses(controller, old, new)
            } else {
                region.release_accepts(note, velocity)
            };
            if !accepted || !region.trigger.responds_to(event) {
                continue;
            }
            if !region.selects_occurrence(occurrence) && rr_fallback != Some(raw_region_index) {
                continue;
            }
            if let Some(rand) = rand
                && !region.selects_rand(rand)
            {
                continue;
            }
            if !region.cc_gates_ok(cc) {
                continue;
            }
            if !region.keyswitch_ok(last_keyswitch, |key| {
                self.keys_down[usize::from(key) / 64] & (1u64 << (key % 64)) != 0
                    && self.keys_down_until[usize::from(key)] > start_sample
            }) {
                continue;
            }
            if !region.trigger.held_notes_ok(self.held_notes) {
                continue;
            }
            if !region.keyswitch_gate().previous_ok(previous_note) {
                continue;
            }
            // SFZ spec (matching standalone yeban_render_sfz_wav): triggering a region with
            // `group = G` chokes active voices whose `off_by == G`, including `one_shot` voices.
            if region.group != 0 {
                self.stop_off_by_victims(plan, region.group, active_before);
            }
            let sample = some_or_continue!(plan.sample(region.sample_index));
            let pcm_len = sample.frames();
            let rate = region.rate_per_note[n] * tune_ratio_from_cents(tune_cents);
            if !rate_is_usable(rate) || pcm_len == 0 {
                continue;
            }
            let Some((source_start, source_end)) =
                region.span_bounds_with_rand(pcm_len, rand.unwrap_or(0.0))
            else {
                continue;
            };
            let (source_start, rate, source_end) =
                reduce_travel(region.direction(), rate, source_start, source_end);
            let held_seconds = if is_note_on || is_cc {
                0.0
            } else {
                let held_frames = start_sample.saturating_sub(self.key_on_frame[n]);
                held_frames as f32 / self.sample_rate.max(1.0)
            };
            let voice_gain = track_gain
                * region.amp_random_gain(rand.unwrap_or(0.0))
                * region.rt_decay_gain(held_seconds);
            let delay_frames = region.delay_frames(cc, plan.engine_hz());
            let mut voice = SfzVoice::new(
                note,
                velocity,
                rate,
                voice_gain,
                region.sample_index,
                raw_region_index,
                source_start,
                source_end,
                end_sample,
            );
            if let Some(dfd_desc) = sample.dfd() {
                let initial_start = (source_start.max(0.0) as usize).max(sample.preload_frames());
                if let Some(handle) = self
                    .active_dfd_streamer()
                    .claim_slot(dfd_desc, initial_start)
                {
                    voice.dfd_handle = handle;
                }
            }
            self.enforce_note_polyphony(
                plan,
                note,
                velocity,
                region.group(),
                region.note_polyphony(),
                active_before,
            );
            self.enforce_polyphony(plan, region.group(), region.polyphony(), active_before);
            match self.voices.iter().position(|voice| !voice.active) {
                Some(index) => {
                    self.install_voice_in_slot(
                        index,
                        plan,
                        region,
                        voice,
                        pitch_shape,
                        start_sample,
                        delay_frames,
                        note,
                        velocity,
                        key_delta,
                    );
                    created += 1;
                }
                None if self.allow_overflow => {
                    if self.install_voice_in_overflow(
                        plan,
                        region,
                        voice,
                        pitch_shape,
                        start_sample,
                        delay_frames,
                        note,
                        velocity,
                        key_delta,
                    ) {
                        created += 1;
                    }
                }
                None => self.steal(plan, voice, pitch_shape, start_sample, delay_frames),
            }
        }
        created
    }

    /// ⭐ **CC 跨门限直接触发**（T-FIX-2006224）：实时/离线共用。
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_cc(
        &mut self,
        plan: &PreparedSfz,
        controller: u8,
        old: u8,
        new: u8,
        start_sample: u64,
        end_sample: u64,
        track_gain: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> usize {
        let event = yeban_sfz::instrument::TriggerEvent::ControlChange {
            controller,
            old,
            new,
        };
        self.trigger_event(
            plan,
            60,
            127,
            start_sample,
            end_sample,
            track_gain,
            cc,
            NO_PITCH_SHAPE,
            0.0,
            event,
        )
    }

    /// SFZ `group`/`off_by` choke: stop active voices whose `off_by == group` (including `one_shot`).
    fn stop_off_by_victims(&mut self, plan: &PreparedSfz, group: u32, active_before: u16) {
        if !self.extra_pools.is_empty() {
            for extra in &mut self.extra_pools {
                extra.stop_off_by_victims(plan, group, u16::MAX);
            }
        }
        for index in 0..SFZ_VOICES_PER_TRACK {
            if active_before & (1u16 << index) == 0 || !self.voices[index].is_active() {
                continue;
            }
            let region_index = usize::from(self.voices[index].region_index);
            let victim_region = some_or_continue!(plan.regions().get(region_index));
            if victim_region.off_by() != group {
                continue;
            }
            if victim_region.off_mode() == OffMode::Time {
                if let Some(fade) = plan.precomputed_off_fade(region_index) {
                    self.fade[index] = fade;
                } else {
                    let frames =
                        seconds_to_frames(victim_region.off_time_seconds(), plan.engine_hz());
                    if frames == 0 {
                        self.voices[index].silence();
                        self.fade[index] = FadeRamp::NONE;
                    } else {
                        self.fade[index] = FadeRamp::new_shaped(
                            frames,
                            victim_region.off_curve(),
                            victim_region.off_shape(),
                        );
                    }
                }
                continue;
            }
            let hard_stop =
                victim_region.off_mode() == OffMode::Fast || victim_region.ampeg_is_transparent();
            if hard_stop {
                if self.steal_fade_frames > 0 {
                    if !self.fade[index].is_fading() {
                        self.fade[index] = FadeRamp::new(self.steal_fade_frames);
                    }
                } else {
                    self.voices[index].silence();
                    self.fade[index] = FadeRamp::NONE;
                }
            } else if self.voices[index].env_stage & ENV_RELEASING == 0 {
                self.voices[index].end_sample = 0;
            }
        }
    }

    /// 延音踏板下同音重触发：把该键先前被踏板挂住的声部淡出/停掉，避免叠声失控。
    fn damp_same_key_voices(&mut self, note: u8) {
        for index in 0..SFZ_VOICES_PER_TRACK {
            if self.voices[index].is_active() && self.voices[index].note() == note {
                if self.steal_fade_frames > 0 {
                    if !self.fade[index].is_fading() {
                        self.fade[index] = FadeRamp::new(self.steal_fade_frames);
                    }
                } else {
                    self.voices[index].silence();
                    self.fade[index] = FadeRamp::NONE;
                }
            }
            if self.pending_active[index] && self.pending[index].note() == note {
                self.pending[index].silence();
                self.pending_active[index] = false;
                self.pending_delay_frames[index] = 0;
            }
        }
    }

    /// ⭐ **`note_polyphony` 上限**（任务单 `#100`）：把**同键**（`group` × 音高）的
    fn enforce_note_polyphony(
        &mut self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        group: u32,
        policy: NotePolyphony,
        active_before: u16,
    ) {
        if policy.is_unlimited() {
            return;
        }
        let limit = policy.limit as usize;
        let mut standing = self.standing_same_key(plan, note, group, active_before);
        loop {
            if standing < limit {
                break;
            }
            let Some(victim) =
                self.note_polyphony_victim(plan, note, velocity, group, policy, active_before)
            else {
                break;
            };
            if self.steal_fade_frames > 0 {
                self.fade[victim] = FadeRamp::new(self.steal_fade_frames);
            } else {
                self.voices[victim].silence();
                self.fade[victim] = FadeRamp::NONE;
            }
            standing -= 1;
        }
    }

    /// **同键在场声部数**（`note` ＋ `group`；只数未进入防咔哒淡出的 `active` 声部）。零分配、零 I/O。
    fn standing_same_key(
        &self,
        plan: &PreparedSfz,
        note: u8,
        group: u32,
        active_before: u16,
    ) -> usize {
        (0..SFZ_VOICES_PER_TRACK)
            .filter(|index| {
                let voice = self.voices[*index];
                (active_before & (1u16 << *index)) != 0
                    && voice.is_active()
                    && !self.fade[*index].is_fading()
                    && voice.note() == note
                    && self.voice_group(plan, *index) == Some(group)
            })
            .count()
    }

    /// **第 `index` 槽的声部来自哪条区域的 `group`**（`region_index` 回查；
    fn voice_group(&self, plan: &PreparedSfz, index: usize) -> Option<u32> {
        let region_index = usize::from(self.voices[index].region_index());
        plan.regions().get(region_index).map(PreparedRegion::group)
    }

    /// `note_polyphony` 的下一个让位对象：**同键**（`note` ＋ `group`）且**有资格**
    fn note_polyphony_victim(
        &self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        group: u32,
        policy: NotePolyphony,
        active_before: u16,
    ) -> Option<usize> {
        let mut best: Option<(u8, u64, usize)> = None;
        for index in 0..SFZ_VOICES_PER_TRACK {
            let voice = self.voices[index];
            if (active_before & (1u16 << index)) == 0
                || !voice.is_active()
                || self.fade[index].is_fading()
                || voice.note() != note
                || self.voice_group(plan, index) != Some(group)
                || !policy.masks(voice.velocity(), velocity)
            {
                continue;
            }
            let key = (voice.velocity(), self.order[index], index);
            if best.is_none_or(|current| key < current) {
                best = Some(key);
            }
        }
        best.map(|(_, _, index)| index)
    }

    /// ⭐ **`polyphony` 施加**（T-FIX-2003149；SFZ v2 的 group 级跨音高复音硬上限）。
    ///
    /// Respects `active_before` so sibling overlapping layers spawned by the same note-on
    /// never steal one another.
    fn enforce_polyphony(
        &mut self,
        plan: &PreparedSfz,
        group: u32,
        policy: Polyphony,
        active_before: u16,
    ) {
        if policy.is_unlimited() {
            return;
        }
        let limit = policy.limit as usize;
        let mut standing = self.standing_in_group(plan, group, active_before);
        while standing >= limit {
            let Some(victim) = self.polyphony_victim(plan, group, active_before) else {
                break;
            };
            if self.steal_fade_frames > 0 {
                self.fade[victim] = FadeRamp::new(self.steal_fade_frames);
            } else {
                self.voices[victim].silence();
                self.fade[victim] = FadeRamp::NONE;
            }
            standing -= 1;
        }
    }

    /// 同一 polyphony group 的**在场声部数**（只数未淡出的 `active`、⛔ 不分音高、⛔ 不含 `retiring`
    fn standing_in_group(&self, plan: &PreparedSfz, group: u32, active_before: u16) -> usize {
        (0..SFZ_VOICES_PER_TRACK)
            .filter(|index| {
                (active_before & (1u16 << *index)) != 0
                    && self.voices[*index].is_active()
                    && !self.fade[*index].is_fading()
                    && self.voice_group(plan, *index) == Some(group)
            })
            .count()
    }

    /// `polyphony` 的让位对象：同一 group 的在场声部里，排序键
    fn polyphony_victim(
        &self,
        plan: &PreparedSfz,
        group: u32,
        active_before: u16,
    ) -> Option<usize> {
        let mut best: Option<(u8, u64, usize)> = None;
        for index in 0..SFZ_VOICES_PER_TRACK {
            let voice = self.voices[index];
            if (active_before & (1u16 << index)) == 0
                || !voice.is_active()
                || self.fade[index].is_fading()
                || self.voice_group(plan, index) != Some(group)
            {
                continue;
            }
            let key = (voice.velocity(), self.order[index], index);
            if best.is_none_or(|current| key < current) {
                best = Some(key);
            }
        }
        best.map(|(_, _, index)| index)
    }

    /// ⭐ **池满时换掉一个声部**（`trigger_note` 的池满分支）。
    fn steal(
        &mut self,
        plan: &PreparedSfz,
        voice: SfzVoice,
        pitch_shape: u16,
        note_start: u64,
        delay_frames: u32,
    ) {
        let Some(victim) = self.select_victim() else {
            self.release_dfd_handle(voice.dfd_handle);
            self.dropped = self.dropped.saturating_add(1);
            return;
        };
        self.order_counter = self.order_counter.wrapping_add(1);
        let order = self.order_counter;
        let fade = FadeRamp::new(self.steal_fade_frames);
        self.stolen = self.stolen.saturating_add(1);
        if !fade.is_fading() {
            self.release_dfd_handle(self.voices[victim].dfd_handle);
            self.voices[victim] = voice;
            self.ampeg_shapes[victim] = AmpegShape::EMPTY;
            self.pitch_shape[victim] = pitch_shape;
            self.note_start[victim] = note_start;
            self.delay_frames[victim] = delay_frames;
            self.pending_delay_frames[victim] = 0;
            self.pending_pitch_shape[victim] = NO_PITCH_SHAPE;
            self.loop_wraps[victim] = 0;
            self.pending_loop_wraps[victim] = 0;
            self.count_plays[victim] = 0;
            self.pending_count_plays[victim] = 0;
            self.count_restart[victim] = self.voices[victim].position;
            self.pending_count_restart[victim] = 0.0;
            self.order[victim] = order;
            self.pending_active[victim] = false;
            self.fade[victim] = FadeRamp::NONE;
            self.filters[victim] = plan
                .regions()
                .get(usize::from(voice.region_index))
                .map_or(VoiceFilter::BYPASSED, |region| {
                    region.voice_filter(plan.engine_hz(), voice.note(), voice.velocity())
                });
            self.filters2[victim] = plan
                .regions()
                .get(usize::from(voice.region_index))
                .map_or(VoiceFilter::BYPASSED, |region| {
                    region.voice_filter2(plan.engine_hz(), voice.note(), voice.velocity())
                });
            self.filters_r[victim] = self.filters[victim];
            self.filters2_r[victim] = self.filters2[victim];
            self.eq.reset(victim);
            self.eg_states[victim] = (EgVoiceState::INERT, EgVoiceState::INERT);
            self.lfo_states[victim] = LfoVoiceState::INERT;
            return;
        }
        if self.pending_active[victim] {
            self.release_dfd_handle(self.pending[victim].dfd_handle);
            self.dropped = self.dropped.saturating_add(1);
        }
        self.pending[victim] = voice;
        self.pending_pitch_shape[victim] = pitch_shape;
        self.pending_note_start[victim] = note_start;
        self.pending_delay_frames[victim] = delay_frames;
        self.pending_loop_wraps[victim] = 0;
        self.pending_count_plays[victim] = 0;
        self.pending_count_restart[victim] = self.pending[victim].position;
        self.pending_active[victim] = true;
        self.order[victim] = order;
        self.fade[victim] = fade;
    }

    /// ⭐ **确定性窃取目标**（同一输入序列永远同一结果 [ARCH-DET-001]）。
    #[must_use]
    pub fn select_victim(&self) -> Option<usize> {
        let mut best: Option<(u8, u64, u32)> = None;
        let mut best_index = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                continue;
            }
            let key = (
                u8::from(!self.fade[index].is_fading()),
                self.order[index],
                index as u32,
            );
            if best.is_none_or(|current| key < current) {
                best = Some(key);
                best_index = Some(index);
            }
        }
        best_index
    }

    /// 渲染本池的**全部活声部**到 `out`（`position` ＝ 本量子的**引擎绝对**起点）。
    pub fn render_into(&mut self, plan: &PreparedSfz, position: u64, out: &mut [f32]) {
        self.render_into_with_cc(plan, position, out, None);
    }

    /// ⭐ **带 MIDI CC 探针的逐块渲染**（任务单 `#107`）：语义、退休口径与窃取淡出
    pub fn render_into_with_cc(
        &mut self,
        plan: &PreparedSfz,
        position: u64,
        out: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
    ) {
        self.render_into_with_probes(plan, position, out, cc, None);
    }

    /// ⭐ **带音高探针的逐块渲染**（弯音线新增）：在 [`Self::render_into_with_cc`]
    pub fn render_into_with_probes(
        &mut self,
        plan: &PreparedSfz,
        position: u64,
        out: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
        pitch: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        let mut bank = self.take_bank(plan, out.len());
        for index in 0..SFZ_VOICES_PER_TRACK {
            if !self.voices[index].active && !self.pending_active[index] {
                continue;
            }
            let sends = plan.region_effect_sends(self.voices[index].region_index);
            let bus = bank
                .as_deref_mut()
                .and_then(|bank| bank.send_for(sends, out.len()));
            self.render_slot(index, plan, position, out, cc, pitch, 0, bus);
        }
        if let Some(mut bank) = bank {
            bank.tune(cc);
            bank.apply(out);
            self.buses = Some(bank);
        }
        if !self.extra_pools.is_empty() {
            for extra in &mut self.extra_pools {
                extra.render_into_with_probes(plan, position, out, cc, pitch);
            }
        }
        self.prev_pitch_wheel = self.pitch_wheel;
    }

    /// ⭐ **分声道渲染**（区域 `pan` 的落点）。
    pub fn render_into_stereo_with_probes(
        &mut self,
        plan: &PreparedSfz,
        position: u64,
        left: &mut [f32],
        right: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
        pitch: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        let frames = left.len().min(right.len());
        left[..frames].fill(0.0);
        right[..frames].fill(0.0);
        let mut bank = self.take_bank(plan, frames);
        for index in 0..SFZ_VOICES_PER_TRACK {
            if !self.voices[index].active && !self.pending_active[index] {
                continue;
            }
            let pan = plan.region_pan_with_cc(usize::from(self.voices[index].region_index), cc);
            let (gain_l, gain_r) = crate::mixer::centered_pan_gains(
                pan / 100.0,
                crate::mixer::PanLaw::ConstantPowerMinus3dB,
            );
            let voice = self.voices[index];
            let stereo_voice = voice.active
                && plan
                    .sample(voice.sample_index)
                    .is_some_and(|sample| sample.channels() >= 2);
            let sends = plan.region_effect_sends(self.voices[index].region_index);
            let mut offset = 0usize;
            while offset < frames {
                let len = (frames - offset).min(STEREO_CHUNK_FRAMES);
                let block_position = position.saturating_add(offset as u64);
                if stereo_voice {
                    let region_index = usize::from(self.voices[index].region_index);
                    let width = plan.region_width_with_cc(region_index, cc);
                    let image_position = plan.region_position_with_cc(region_index, cc);
                    let mut chunk_l = [0.0f32; STEREO_CHUNK_FRAMES];
                    let mut chunk_r = [0.0f32; STEREO_CHUNK_FRAMES];
                    let before = self.snapshot_slot(index);
                    let bus = bank
                        .as_deref_mut()
                        .and_then(|bank| bank.send_for_slice(sends, offset, len, 0.5));
                    self.defer_dfd_release = true;
                    self.render_slot(
                        index,
                        plan,
                        block_position,
                        &mut chunk_l[..len],
                        cc,
                        pitch,
                        0,
                        bus,
                    );
                    let after_left = self.snapshot_slot(index);
                    self.restore_slot(index, &before);
                    self.defer_dfd_release = false;
                    let bus = bank
                        .as_deref_mut()
                        .and_then(|bank| bank.send_for_slice(sends, offset, len, 0.5));
                    self.render_slot(
                        index,
                        plan,
                        block_position,
                        &mut chunk_r[..len],
                        cc,
                        pitch,
                        1,
                        bus,
                    );
                    self.restore_slot(index, &after_left);
                    for slot in 0..len {
                        chunk_l[slot] *= gain_l;
                        chunk_r[slot] *= gain_r;
                    }
                    crate::mixer::apply_stereo_width_position(
                        &mut chunk_l[..len],
                        &mut chunk_r[..len],
                        width,
                        image_position,
                    );
                    for slot in 0..len {
                        left[offset + slot] += chunk_l[slot];
                        right[offset + slot] += chunk_r[slot];
                    }
                } else {
                    let mut chunk = [0.0f32; STEREO_CHUNK_FRAMES];
                    let bus = bank.as_deref_mut().and_then(|bank| {
                        bank.send_for_slice(sends, offset, len, (gain_l + gain_r) * 0.5)
                    });
                    self.render_slot(
                        index,
                        plan,
                        block_position,
                        &mut chunk[..len],
                        cc,
                        pitch,
                        0,
                        bus,
                    );
                    for (slot, value) in chunk[..len].iter().enumerate() {
                        left[offset + slot] += value * gain_l;
                        right[offset + slot] += value * gain_r;
                    }
                }
                offset += len;
            }
        }
        if let Some(bank) = bank.as_deref_mut() {
            bank.tune(cc);
            bank.apply_stereo(&mut left[..frames], &mut right[..frames]);
        }
        self.buses = bank;
        if !self.extra_pools.is_empty() {
            let mut extra_l = vec![0.0f32; frames];
            let mut extra_r = vec![0.0f32; frames];
            for extra in &mut self.extra_pools {
                if extra.has_active_voices() {
                    extra.render_into_stereo_with_probes(
                        plan,
                        position,
                        &mut extra_l,
                        &mut extra_r,
                        cc,
                        pitch,
                    );
                    for i in 0..frames {
                        left[i] += extra_l[i];
                        right[i] += extra_r[i];
                    }
                }
            }
        }
        self.prev_pitch_wheel = self.pitch_wheel;
    }

    /// 渲染**一个槽**（`render_into` 的逐槽体；拆出来是为了借用清晰）。
    #[allow(clippy::too_many_arguments)]
    fn render_slot(
        &mut self,
        index: usize,
        plan: &PreparedSfz,
        position: u64,
        out: &mut [f32],
        cc: Option<&dyn Fn(u8) -> u8>,
        pitch: Option<&dyn Fn(u16, u64) -> f32>,
        channel: usize,
        mut bus: Option<BusSend<'_>>,
    ) {
        let mut offset = 0usize;
        let mut victim_stopped = false;
        if self.voices[index].active && self.fade[index].is_fading() {
            let voice = self.voices[index];
            let Some(readings) = self.slot_readings(plan, index, voice, plan.engine_hz(), cc)
            else {
                self.silence_slot(index);
                return;
            };
            let limit = readings
                .limit
                .saturating_sub(position)
                .min(out.len() as u64) as usize;
            if limit == 0 {
                self.silence_slot(index);
                return;
            }
            let Some(sample) = plan.sample(voice.sample_index) else {
                self.silence_slot(index);
                return;
            };
            let mut local = voice.position;
            let mut fade = self.fade[index];
            let mut filter = if channel == 0 {
                self.filters[index]
            } else {
                self.filters_r[index]
            };
            let mut filter2 = if channel == 0 {
                self.filters2[index]
            } else {
                self.filters2_r[index]
            };
            let fetch_channel = channel.min(usize::from(sample.channels().max(1)) - 1);
            let mut env = readings.env.map(|run| {
                EnvRun::new(
                    run,
                    voice.env_stage,
                    voice.env_counter,
                    readings.note_off,
                    position,
                    readings.loop_during_release,
                )
            });
            let victim_states = self.eg_states[index];
            let mut egs = EgSpan {
                fil: readings.fil_run.map(|run| {
                    ModEgRun::from_state(run, victim_states.0, readings.note_off, position)
                }),
                pitch: readings.pitch_run.map(|run| {
                    ModEgRun::from_state(run, victim_states.1, readings.note_off, position)
                }),
                base_cutoff_hz: readings.base_cutoff_hz,
            };
            let mut lfos = plan.regions().get(usize::from(voice.region_index)).map_or(
                LfoSpan::NONE,
                |region| {
                    region.lfo_span(
                        plan,
                        voice.note(),
                        voice.velocity(),
                        cc,
                        self.lfo_states[index],
                    )
                },
            );
            let mut eq = if channel == 0 {
                self.eq.left[index]
            } else {
                self.eq.right[index]
            };
            let inactive = ThreeBandEqBand {
                kind: ThreeBandEqKind::Peak,
                freq_hz: 0.0,
                bw_octaves: 1.0,
                gain_db: 0.0,
                active: false,
            };
            let eq_bands = plan
                .regions()
                .get(usize::from(voice.region_index))
                .map_or([inactive; 3], |region| {
                    region.eq_dsp_bands(voice.velocity(), cc)
                });
            if eq_bands.iter().any(|band| band.active) || !eq.is_bypassed() {
                eq.configure(eq_bands, plan.engine_hz());
            }
            let dfd_streamer_ref = self.dfd_streamer.as_deref();
            let dfd_ctx = sample.dfd().and_then(|desc| {
                voice.dfd_handle.is_valid().then(|| DfdReadCtx {
                    streamer: dfd_streamer_ref
                        .unwrap_or_else(|| crate::dfd::DfdStreamer::shared().as_ref()),
                    handle: voice.dfd_handle,
                    desc,
                })
            });
            let written = mix_span_into(
                sample.pcm(),
                usize::from(sample.channels().max(1)),
                fetch_channel,
                dfd_ctx,
                &mut local,
                readings.rate,
                readings.rate,
                readings.gain,
                voice.source_end,
                readings.loop_window,
                readings.loop_count,
                readings.loop_crossfade_frames,
                &mut self.loop_wraps[index],
                readings.plays_total,
                self.count_restart[index],
                &mut self.count_plays[index],
                &mut fade,
                &mut env,
                &mut filter,
                &mut filter2,
                &mut eq,
                &mut egs,
                &mut lfos,
                plan.region_base_cutoff_hz(
                    usize::from(voice.region_index),
                    voice.note(),
                    voice.velocity(),
                ),
                plan.region_cutoff_cc_delta_hz(
                    usize::from(voice.region_index),
                    voice.note(),
                    voice.velocity(),
                    cc,
                ),
                plan.region_resonance_cc_delta_db(usize::from(voice.region_index), cc),
                plan.region_filter2_modulation(
                    usize::from(voice.region_index),
                    voice.note(),
                    voice.velocity(),
                    cc,
                ),
                None,
                position.saturating_sub(self.note_start[index]),
                plan.engine_hz(),
                &mut out[..limit],
            );
            self.voices[index].position = local;
            self.fade[index] = fade;
            if channel == 0 {
                self.filters[index] = filter;
                self.filters2[index] = filter2;
                self.eq.left[index] = eq;
            } else {
                self.filters_r[index] = filter;
                self.filters2_r[index] = filter2;
                self.eq.right[index] = eq;
            }
            offset = written;
            victim_stopped = written < limit;
        }
        if self.pending_active[index] && (!self.fade[index].is_fading() || victim_stopped) {
            self.release_dfd_handle(self.voices[index].dfd_handle);
            self.voices[index] = self.pending[index];
            self.pending[index].dfd_handle = crate::dfd::DfdStreamHandle::NONE;
            self.ampeg_shapes[index] = AmpegShape::EMPTY;
            self.pitch_shape[index] = self.pending_pitch_shape[index];
            self.note_start[index] = self.pending_note_start[index];
            self.delay_frames[index] = self.pending_delay_frames[index];
            self.pending_delay_frames[index] = 0;
            self.loop_wraps[index] = self.pending_loop_wraps[index];
            self.count_plays[index] = self.pending_count_plays[index];
            self.count_restart[index] = self.pending_count_restart[index];
            self.pending_active[index] = false;
            self.fade[index] = FadeRamp::NONE;
            let promoted = self.voices[index];
            self.filters[index] = plan
                .regions()
                .get(usize::from(promoted.region_index))
                .map_or(VoiceFilter::BYPASSED, |region| {
                    region.voice_filter(plan.engine_hz(), promoted.note(), promoted.velocity())
                });
            self.filters2[index] = plan
                .regions()
                .get(usize::from(promoted.region_index))
                .map_or(VoiceFilter::BYPASSED, |region| {
                    region.voice_filter2(plan.engine_hz(), promoted.note(), promoted.velocity())
                });
            self.filters_r[index] = self.filters[index];
            self.filters2_r[index] = self.filters2[index];
            self.eq.reset(index);
            self.eg_states[index] = (EgVoiceState::INERT, EgVoiceState::INERT);
            self.lfo_states[index] = LfoVoiceState::INERT;
        }
        let voice = self.voices[index];
        if !voice.active {
            return;
        }
        let elapsed = (position + offset as u64).saturating_sub(self.note_start[index]);
        let remaining_delay = u64::from(self.delay_frames[index]).saturating_sub(elapsed);
        if remaining_delay > 0 {
            let skip = usize::try_from(remaining_delay)
                .unwrap_or(usize::MAX)
                .min(out.len() - offset);
            offset += skip;
            if offset >= out.len() {
                return;
            }
        }
        let Some(readings) = self.slot_readings(plan, index, voice, plan.engine_hz(), cc) else {
            self.silence_slot(index);
            return;
        };
        if readings.limit <= position.saturating_add(offset as u64) {
            self.silence_slot(index);
            return;
        }
        let remaining = readings
            .limit
            .saturating_sub(position)
            .min(out.len() as u64) as usize;
        let Some(sample) = plan.sample(voice.sample_index) else {
            self.silence_slot(index);
            return;
        };
        let mut local = voice.position;
        let mut fade = self.fade[index];
        let mut filter = if channel == 0 {
            self.filters[index]
        } else {
            self.filters_r[index]
        };
        let mut filter2 = if channel == 0 {
            self.filters2[index]
        } else {
            self.filters2_r[index]
        };
        let mut eq = if channel == 0 {
            self.eq.left[index]
        } else {
            self.eq.right[index]
        };
        let inactive = ThreeBandEqBand {
            kind: ThreeBandEqKind::Peak,
            freq_hz: 0.0,
            bw_octaves: 1.0,
            gain_db: 0.0,
            active: false,
        };
        let eq_bands = plan
            .regions()
            .get(usize::from(voice.region_index))
            .map_or([inactive; 3], |region| {
                region.eq_dsp_bands(voice.velocity(), cc)
            });
        if eq_bands.iter().any(|band| band.active) || !eq.is_bypassed() {
            eq.configure(eq_bands, plan.engine_hz());
        }
        let fetch_channel = channel.min(usize::from(sample.channels().max(1)) - 1);
        let mut env = readings.env.map(|run| {
            EnvRun::new(
                run,
                voice.env_stage,
                voice.env_counter,
                readings.note_off,
                position + offset as u64,
                readings.loop_during_release,
            )
        });
        let slot_states = self.eg_states[index];
        let abs_base = position + offset as u64;
        let mut lfos =
            plan.regions()
                .get(usize::from(voice.region_index))
                .map_or(LfoSpan::NONE, |region| {
                    region.lfo_span(
                        plan,
                        voice.note(),
                        voice.velocity(),
                        cc,
                        self.lfo_states[index],
                    )
                });
        let mut egs = EgSpan {
            fil: readings
                .fil_run
                .map(|run| ModEgRun::from_state(run, slot_states.0, readings.note_off, abs_base)),
            pitch: readings
                .pitch_run
                .map(|run| ModEgRun::from_state(run, slot_states.1, readings.note_off, abs_base)),
            base_cutoff_hz: readings.base_cutoff_hz,
        };
        let frames = remaining.saturating_sub(offset);
        let (rate, rate_end) = match readings.pitch {
            Some(track) => {
                let hz = plan.engine_hz();
                let end_frame = track.frames.saturating_add(frames as u32);
                (
                    readings.rate * track.ratio_at(track.frames, hz),
                    readings.rate * track.ratio_at(end_frame, hz),
                )
            }
            None => (readings.rate, readings.rate),
        };
        let (rate, rate_end) = match pitch {
            Some(probe) if self.pitch_shape[index] != NO_PITCH_SHAPE => {
                let shape = self.pitch_shape[index];
                let local_start = position
                    .saturating_add(offset as u64)
                    .saturating_sub(self.note_start[index]);
                let local_end = local_start.saturating_add(frames as u64);
                (
                    rate * bend_ratio(probe(shape, local_start)),
                    rate_end * bend_ratio(probe(shape, local_end)),
                )
            }
            _ => (rate, rate_end),
        };
        let (rate, rate_end) = match (self.prev_pitch_wheel, self.pitch_wheel) {
            (prev, Some(wheel)) => {
                let region = &plan.regions()[usize::from(self.voices[index].region_index)];
                let end_mult = bend_ratio(region.bend_cents(wheel));
                let start_mult = prev.map_or(end_mult, |pw| bend_ratio(region.bend_cents(pw)));
                (rate * start_mult, rate_end * end_mult)
            }
            (Some(pw), None) => {
                let region = &plan.regions()[usize::from(self.voices[index].region_index)];
                let start_mult = bend_ratio(region.bend_cents(pw));
                (rate * start_mult, rate_end)
            }
            (None, None) => (rate, rate_end),
        };
        if !rate_is_usable(rate) || !rate_is_usable(rate_end) {
            self.silence_slot(index);
            return;
        }
        let dfd_streamer_ref = self.dfd_streamer.as_deref();
        let dfd_ctx = sample.dfd().and_then(|desc| {
            voice.dfd_handle.is_valid().then(|| DfdReadCtx {
                streamer: dfd_streamer_ref
                    .unwrap_or_else(|| crate::dfd::DfdStreamer::shared().as_ref()),
                handle: voice.dfd_handle,
                desc,
            })
        });
        let written = mix_span_into(
            sample.pcm(),
            usize::from(sample.channels().max(1)),
            fetch_channel,
            dfd_ctx,
            &mut local,
            rate,
            rate_end,
            readings.gain,
            voice.source_end,
            readings.loop_window,
            readings.loop_count,
            readings.loop_crossfade_frames,
            &mut self.loop_wraps[index],
            readings.plays_total,
            self.count_restart[index],
            &mut self.count_plays[index],
            &mut fade,
            &mut env,
            &mut filter,
            &mut filter2,
            &mut eq,
            &mut egs,
            &mut lfos,
            readings.base_cutoff_hz,
            plan.region_cutoff_cc_delta_hz(
                usize::from(voice.region_index),
                voice.note(),
                voice.velocity(),
                cc,
            ),
            plan.region_resonance_cc_delta_db(usize::from(voice.region_index), cc),
            plan.region_filter2_modulation(
                usize::from(voice.region_index),
                voice.note(),
                voice.velocity(),
                cc,
            ),
            bus.as_mut(),
            (position + offset as u64).saturating_sub(self.note_start[index]),
            plan.engine_hz(),
            &mut out[offset..remaining],
        );
        self.voices[index].position = local;
        self.fade[index] = fade;
        if channel == 0 {
            self.filters[index] = filter;
            self.filters2[index] = filter2;
            self.eq.left[index] = eq;
        } else {
            self.filters_r[index] = filter;
            self.filters2_r[index] = filter2;
            self.eq.right[index] = eq;
        }
        if self.porta_slot as usize == index {
            self.porta_frame = self.porta_frame.saturating_add(written as u32);
        }
        if let Some(run) = env {
            run.write_back(&mut self.voices[index]);
            self.ampeg_shapes[index].stage = self.voices[index].env_stage;
        }
        if let Some(fil) = &egs.fil {
            fil.write_back(&mut self.eg_states[index].0);
        }
        if let Some(pitch) = &egs.pitch {
            pitch.write_back(&mut self.eg_states[index].1);
        }
        self.lfo_states[index] = lfos.state();
        if written < remaining - offset {
            self.silence_slot(index);
        }
    }

    /// ⭐ **逐块路径的三个区域读数**（任务 `#92` 起）：有效循环窗口 ／ 生效的引擎终点 ／
    fn slot_readings(
        &mut self,
        plan: &PreparedSfz,
        slot: usize,
        voice: SfzVoice,
        engine_hz: f32,
        cc: Option<&dyn Fn(u8) -> u8>,
    ) -> Option<SlotReadings> {
        let region = plan.regions().get(voice.region_index as usize)?;
        let sample = plan.sample(voice.sample_index)?;
        let pcm_len = sample.frames();
        let loop_window = region.loop_window(pcm_len, sample.loop_points());
        let gain = region.gain_at_with_cc_and_vars(
            voice.note(),
            voice.velocity(),
            cc,
            plan.region_var_mods(region),
        ) * voice.track_gain();
        let tune_ratio = region.tune_ratio_with_cc_and_vars(cc, plan.region_var_mods(region));
        let rate = voice.rate() * tune_ratio;
        if !rate_is_usable(rate) {
            return None;
        }
        let env = if region.ampeg_dynamic || cc.is_none() {
            region.ampeg_run_with_cc_and_velocity(engine_hz, voice.velocity(), cc)
        } else {
            let stage = voice.envelope_stage_byte();
            if self.ampeg_shapes[slot].stage != stage {
                let mut values = [0.0f32; AmpegParam::COUNT];
                for param in AmpegParam::ALL {
                    values[param.index()] = region
                        .ampeg_value_with_cc_and_velocity(param, voice.velocity(), cc)
                        .0;
                }
                self.ampeg_shapes[slot] = AmpegShape { values, stage };
            }
            ampeg_run_from_values(&self.ampeg_shapes[slot].values, engine_hz)
        };
        let end_sample = if region.ignores_note_off() || env.is_some() {
            u64::MAX
        } else {
            voice.end_sample
        };
        let pitch = if self.porta_slot as usize == slot {
            region
                .pitch_eg(plan)
                .filter(|eg| !eg.is_transparent())
                .map(|mut eg| {
                    eg.time1 = eg.time1_at(cc);
                    let key_delta = match eg.source {
                        PitchEgSource::KeyDeltaAbsolute => f32::from(self.porta_delta).abs(),
                        PitchEgSource::KeyDelta => f32::from(self.porta_delta),
                    };
                    PitchTrack {
                        eg,
                        key_delta,
                        frames: self.porta_frame,
                    }
                })
        } else {
            None
        };
        Some(SlotReadings {
            loop_window,
            loop_count: region.loop_count(),
            loop_crossfade_frames: region.loop_crossfade_frames(),
            plays_total: region.count().unwrap_or(1),
            gain,
            rate,
            limit: end_sample,
            note_off: if region.ignores_note_off() {
                u64::MAX
            } else {
                voice.end_sample
            },
            loop_during_release: matches!(region.loop_mode(), LoopMode::LoopContinuous)
                && loop_window.is_some(),
            env,
            pitch,
            fil_run: region.fileg_run_with_cc(plan, voice.note(), voice.velocity(), engine_hz, cc),
            pitch_run: region.pitcheg_run_with_cc(plan, voice.velocity(), engine_hz, cc),
            base_cutoff_hz: region
                .base_cutoff_hz(voice.note(), voice.velocity())
                .unwrap_or(0.0),
        })
    }

    /// 释放**一个**槽：声部与挂起者一起退休（淡出状态归 [`FadeRamp::NONE`]）。
    fn silence_slot(&mut self, index: usize) {
        self.release_dfd_handle(self.voices[index].dfd_handle);
        self.release_dfd_handle(self.pending[index].dfd_handle);
        self.voices[index].dfd_handle = crate::dfd::DfdStreamHandle::NONE;
        self.pending[index].dfd_handle = crate::dfd::DfdStreamHandle::NONE;
        self.voices[index].silence();
        self.pitch_shape[index] = NO_PITCH_SHAPE;
        self.pending_pitch_shape[index] = NO_PITCH_SHAPE;
        self.note_start[index] = 0;
        self.pending_note_start[index] = 0;
        self.delay_frames[index] = 0;
        self.pending_delay_frames[index] = 0;
        self.loop_wraps[index] = 0;
        self.pending_loop_wraps[index] = 0;
        self.count_plays[index] = 0;
        self.pending_count_plays[index] = 0;
        self.count_restart[index] = 0.0;
        self.pending_count_restart[index] = 0.0;
        self.pending_active[index] = false;
        self.fade[index] = FadeRamp::NONE;
        self.filters[index] = VoiceFilter::BYPASSED;
        self.filters2[index] = VoiceFilter::BYPASSED;
        self.filters_r[index] = VoiceFilter::BYPASSED;
        self.filters2_r[index] = VoiceFilter::BYPASSED;
        self.eq.reset(index);
        self.eg_states[index] = (EgVoiceState::INERT, EgVoiceState::INERT);
        self.lfo_states[index] = LfoVoiceState::INERT;
        self.ampeg_shapes[index] = AmpegShape::EMPTY;
    }

    /// 释放**全部**声部（`seek` / 换音源 ⇒ ⛔ 不留上一件音源的尾巴）。
    pub fn silence(&mut self) {
        if !self.dirty {
            return;
        }
        for index in 0..SFZ_VOICES_PER_TRACK {
            self.silence_slot(index);
        }
        for extra in &mut self.extra_pools {
            extra.silence();
        }
        self.seq_occurrence = [0; 128];
        self.release_occurrence = [0; 128];
        self.seq_layer_bounds = [[(u8::MAX, 0); RR_VEL_LAYERS]; 128];
        self.seq_layer_len = [0; 128];
        self.seq_layer_occ = [[0; RR_VEL_LAYERS]; 128];
        self.release_layer_bounds = [[(u8::MAX, 0); RR_VEL_LAYERS]; 128];
        self.release_layer_len = [0; 128];
        self.release_layer_occ = [[0; RR_VEL_LAYERS]; 128];
        self.key_on_frame = [0; 128];
        self.key_velocity = [0; 128];
        self.sustained = [false; 128];
        // keyswitch 回开机态（T-FIX-2016973）：奏法记录与按住态全清。
        self.last_keyswitch = None;
        self.last_played_note = None;
        self.keys_down = [0; 2];
        self.keys_down_until = [0; 128];
        self.dirty = false;
    }

    #[allow(clippy::too_many_arguments)]
    fn install_voice_in_slot(
        &mut self,
        index: usize,
        plan: &PreparedSfz,
        region: &PreparedRegion,
        voice: SfzVoice,
        pitch_shape: u16,
        start_sample: u64,
        delay_frames: u32,
        note: u8,
        velocity: u8,
        key_delta: i32,
    ) {
        self.order_counter = self.order_counter.wrapping_add(1);
        self.order[index] = self.order_counter;
        self.voices[index] = voice;
        self.ampeg_shapes[index] = AmpegShape::EMPTY;
        self.pitch_shape[index] = pitch_shape;
        self.note_start[index] = start_sample;
        self.delay_frames[index] = delay_frames;
        self.pending_delay_frames[index] = 0;
        self.pending_pitch_shape[index] = NO_PITCH_SHAPE;
        self.pending_active[index] = false;
        self.loop_wraps[index] = 0;
        self.pending_loop_wraps[index] = 0;
        self.count_plays[index] = 0;
        self.pending_count_plays[index] = 0;
        self.count_restart[index] = self.voices[index].position;
        self.pending_count_restart[index] = 0.0;
        self.fade[index] = FadeRamp::NONE;
        self.filters[index] = region.voice_filter(plan.engine_hz(), note, velocity);
        self.filters2[index] = region.voice_filter2(plan.engine_hz(), note, velocity);
        self.filters_r[index] = self.filters[index];
        self.filters2_r[index] = self.filters2[index];
        self.eq.reset(index);
        self.eg_states[index] = (EgVoiceState::INERT, EgVoiceState::INERT);
        self.lfo_states[index] = LfoVoiceState::INERT;
        if region.pitch_eg(plan).is_some_and(|eg| !eg.is_transparent()) {
            self.porta_slot = index as u8;
            self.porta_delta = key_delta.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8;
            self.porta_frame = 0;
        }
        self.dirty = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn install_voice_in_overflow(
        &mut self,
        plan: &PreparedSfz,
        region: &PreparedRegion,
        voice: SfzVoice,
        pitch_shape: u16,
        start_sample: u64,
        delay_frames: u32,
        note: u8,
        velocity: u8,
        key_delta: i32,
    ) -> bool {
        for extra in &mut self.extra_pools {
            if let Some(index) = extra.voices.iter().position(|v| !v.active) {
                extra.install_voice_in_slot(
                    index,
                    plan,
                    region,
                    voice,
                    pitch_shape,
                    start_sample,
                    delay_frames,
                    note,
                    velocity,
                    key_delta,
                );
                return true;
            }
        }
        let mut extra = Box::new(Self::new(self.sample_rate));
        extra.steal_fade_frames = self.steal_fade_frames;
        extra.pitch_wheel = self.pitch_wheel;
        extra.prev_pitch_wheel = self.prev_pitch_wheel;
        if let Some(ref streamer) = self.dfd_streamer {
            extra.set_dfd_streamer(Arc::clone(streamer));
        }
        extra.install_voice_in_slot(
            0,
            plan,
            region,
            voice,
            pitch_shape,
            start_sample,
            delay_frames,
            note,
            velocity,
            key_delta,
        );
        self.extra_pools.push(extra);
        true
    }

    fn rr_velocity_layer_key(
        &self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        is_note_on: bool,
    ) -> Option<(u8, u8)> {
        let regions = plan.regions();
        let indices = if is_note_on {
            plan.note_on_region_indices(note)
        } else {
            plan.release_region_indices(note)
        };
        for &raw in indices {
            let region = &regions[usize::from(raw)];
            if region.seq_length() <= 1 {
                continue;
            }
            let accepted = if is_note_on {
                region.accepts(note, velocity)
            } else {
                region.release_accepts(note, velocity)
            };
            if accepted {
                return Some(if is_note_on {
                    region.velocity_bounds()
                } else {
                    region.release_velocity_bounds()
                });
            }
        }
        None
    }

    fn next_occurrence_for_layer(&mut self, note: u8, layer: Option<(u8, u8)>) -> u32 {
        let Some(bounds) = layer else {
            return self.next_occurrence(note);
        };
        let n = note as usize;
        let len = self.seq_layer_len[n] as usize;
        if let Some(slot) = self.seq_layer_bounds[n][..len]
            .iter()
            .position(|&b| b == bounds)
        {
            let occ = self.seq_layer_occ[n][slot];
            self.seq_layer_occ[n][slot] = occ.wrapping_add(1);
            return occ;
        }
        let slot = if len < RR_VEL_LAYERS {
            self.seq_layer_bounds[n][len] = bounds;
            self.seq_layer_occ[n][len] = 0;
            self.seq_layer_len[n] = (len + 1) as u8;
            len
        } else {
            0
        };
        let occ = self.seq_layer_occ[n][slot];
        self.seq_layer_occ[n][slot] = occ.wrapping_add(1);
        occ
    }

    fn next_release_occurrence_for_layer(&mut self, note: u8, layer: Option<(u8, u8)>) -> u32 {
        let Some(bounds) = layer else {
            return self.next_release_occurrence(note);
        };
        let n = note as usize;
        let len = self.release_layer_len[n] as usize;
        if let Some(slot) = self.release_layer_bounds[n][..len]
            .iter()
            .position(|&b| b == bounds)
        {
            let occ = self.release_layer_occ[n][slot];
            self.release_layer_occ[n][slot] = occ.wrapping_add(1);
            return occ;
        }
        let slot = if len < RR_VEL_LAYERS {
            self.release_layer_bounds[n][len] = bounds;
            self.release_layer_occ[n][len] = 0;
            self.release_layer_len[n] = (len + 1) as u8;
            len
        } else {
            0
        };
        let occ = self.release_layer_occ[n][slot];
        self.release_layer_occ[n][slot] = occ.wrapping_add(1);
        occ
    }

    /// ⭐ 某音高的**下一个**轮替序号（0-based；读后**自增**）。
    fn next_occurrence(&mut self, note: u8) -> u32 {
        let slot = &mut self.seq_occurrence[note as usize];
        let occurrence = *slot;
        *slot = occurrence.wrapping_add(1);
        occurrence
    }

    /// ⭐ 某音高的**下一个释放族轮替序号**（本片；与 [`Self::next_occurrence`] 同一形态、
    fn next_release_occurrence(&mut self, note: u8) -> u32 {
        let slot = &mut self.release_occurrence[note as usize];
        let occurrence = *slot;
        *slot = occurrence.wrapping_add(1);
        occurrence
    }

    /// ⭐ **轮替组一个都选不中时的兜底**：返回唯一允许发声的那个区域下标。
    #[allow(clippy::too_many_arguments)]
    fn round_robin_fallback(
        &self,
        plan: &PreparedSfz,
        note: u8,
        velocity: u8,
        occurrence: u32,
        cc: Option<&dyn Fn(u8) -> u8>,
        event: yeban_sfz::instrument::TriggerEvent,
        frame: u64,
    ) -> Option<u16> {
        let mut first: Option<u16> = None;
        let regions = plan.regions();
        let candidate_indices: &[u16] = if event == yeban_sfz::instrument::TriggerEvent::NoteOn {
            plan.note_on_region_indices(note)
        } else {
            plan.release_region_indices(note)
        };
        for &raw_index in candidate_indices {
            let index = usize::from(raw_index);
            let region = &regions[index];
            let accepted = if event == yeban_sfz::instrument::TriggerEvent::NoteOn {
                region.accepts(note, velocity)
            } else {
                region.release_accepts(note, velocity)
            };
            if region.seq_length() <= 1
                || !accepted
                || !region.cc_gates_ok(cc)
                || !region.keyswitch_ok(self.last_keyswitch, |key| self.key_down_at(key, frame))
                || !region.keyswitch_gate().previous_ok(self.last_played_note)
            {
                continue;
            }
            if region.selects_occurrence(occurrence) {
                return None;
            }
            if first.is_none() {
                first = Some(raw_index);
            }
        }
        first
    }

    /// 活声部数（**量规**：可升可降；淡出中的声部**仍计**）。
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
            + self
                .extra_pools
                .iter()
                .map(|extra| extra.active_count())
                .sum::<usize>()
    }

    /// 挂起声部数（**量规**：某个槽正在淡出、新声部等接管时的占用数）。
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending_active.iter().filter(|active| **active).count()
            + self
                .extra_pools
                .iter()
                .map(|extra| extra.pending_count())
                .sum::<usize>()
    }

    /// 因池满被丢弃的声部数（**累计**，单调递增）。
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }

    /// 池满时**窃取**（换掉别人）的声部数（**累计**，单调递增）。
    #[must_use]
    pub const fn stolen(&self) -> u64 {
        self.stolen
    }

    /// 某槽剩余的窃取淡出帧数（`0` ＝ 不在淡出；下标越界也返回 `0`）。
    #[must_use]
    pub fn fade_remaining_at(&self, index: usize) -> u32 {
        self.fade.get(index).map_or(0, |fade| {
            if fade.is_fading() {
                fade.remaining()
            } else {
                0
            }
        })
    }

    /// 只读声部表（判据用）。
    #[must_use]
    pub const fn voices(&self) -> &[SfzVoice; SFZ_VOICES_PER_TRACK] {
        &self.voices
    }

    /// 是否有仍在发声（含软窃取挂起与淡出中）的声部（实时止音与停止态渲染门用）。
    #[must_use]
    pub fn has_active_voices(&self) -> bool {
        (0..SFZ_VOICES_PER_TRACK)
            .any(|i| self.voices[i].active || self.pending_active[i] || self.fade[i].fading)
            || self
                .extra_pools
                .iter()
                .any(|extra| extra.has_active_voices())
    }

    /// 实时 `NoteOff`：把仍在发声（含软窃取挂起）且匹配 `note` 的声部推进到释放点 `note_off_frame`。
    pub fn release_note(&mut self, plan: &PreparedSfz, note: u8, note_off_frame: u64) -> bool {
        // 物理键已松开：keyswitch 按住态同步清除（T-FIX-2016973）。
        self.clear_key_down(note);
        let mut released = false;
        let regions = plan.regions();
        for index in 0..SFZ_VOICES_PER_TRACK {
            let voice = self.voices[index];
            if !voice.active || voice.note() != note {
                continue;
            }
            let delay_end =
                self.note_start[index].saturating_add(u64::from(self.delay_frames[index]));
            if note_off_frame < delay_end {
                self.voices[index].silence();
                self.delay_frames[index] = 0;
                self.fade[index] = FadeRamp::NONE;
                released = true;
                continue;
            }
            let ignores = regions
                .get(usize::from(voice.region_index()))
                .is_some_and(PreparedRegion::ignores_note_off);
            if ignores {
                released = true;
                continue;
            }
            let voice = &mut self.voices[index];
            if voice.env_stage & ENV_RELEASING == 0 && voice.end_sample > note_off_frame {
                voice.end_sample = note_off_frame;
                released = true;
            }
        }
        for index in 0..SFZ_VOICES_PER_TRACK {
            if !self.pending_active[index] {
                continue;
            }
            let pending = self.pending[index];
            if pending.note() != note {
                continue;
            }
            let delay_end = self.pending_note_start[index]
                .saturating_add(u64::from(self.pending_delay_frames[index]));
            if note_off_frame < delay_end {
                self.pending[index].silence();
                self.pending_delay_frames[index] = 0;
                self.pending_active[index] = false;
                self.pending_pitch_shape[index] = NO_PITCH_SHAPE;
                self.pending_note_start[index] = 0;
                self.pending_loop_wraps[index] = 0;
                self.pending_count_plays[index] = 0;
                self.pending_count_restart[index] = 0.0;
                released = true;
                continue;
            }
            let ignores = regions
                .get(usize::from(pending.region_index()))
                .is_some_and(PreparedRegion::ignores_note_off);
            if ignores {
                released = true;
                continue;
            }
            let pending = &mut self.pending[index];
            if pending.end_sample > note_off_frame {
                pending.end_sample = note_off_frame;
                released = true;
            }
        }
        for extra in &mut self.extra_pools {
            released |= extra.release_note(plan, note, note_off_frame);
        }
        released
    }
}

#[cfg(test)]
mod wave_j_tests {
    use super::*;
    use crate::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument};
    use yeban_sfz::parser::ParseLimits;

    #[test]
    fn multi_velocity_layer_round_robin_triggers_all_regions() {
        let mut sfz = String::new();
        let layers = [(1, 31), (32, 63), (64, 95), (96, 127)];
        for (li, (lo, hi)) in layers.iter().enumerate() {
            for pos in 1..=4 {
                sfz.push_str(&format!(
                    "<region> sample=l{li}_r{pos}.wav key=60 lovel={lo} hivel={hi} seq_length=4 seq_position={pos}\n"
                ));
            }
        }
        let inst = SfzInstrument::load(sfz, &ParseLimits::default()).expect("parse");
        let sample = InMemorySample::sine(440.0, 48_000.0, 2048);
        let prepared = PreparedSfz::prepare(&inst, &sample, 48_000.0).expect("prepare");
        let mut pool = SfzVoicePool::new(48_000.0);
        pool.set_offline_overflow(true);

        // Interleave across the 4 velocity layers × 4 rounds = 16 distinct regions.
        // Do NOT call pool.silence() between triggers (that resets RR counters).
        let vels = [16u8, 48, 80, 112];
        let mut seen = std::collections::BTreeSet::new();
        for round in 0..4u64 {
            for (vi, &vel) in vels.iter().enumerate() {
                let start = round * 4000 + vi as u64 * 1000;
                let created = pool.trigger_note(&prepared, 60, vel, start, 1.0, None);
                assert_eq!(created, 1);
                for v in pool.voices() {
                    if v.is_active() {
                        seen.insert(v.region_index());
                    }
                }
            }
        }
        assert_eq!(
            seen.len(),
            16,
            "all 4×4 velocity×round-robin regions must trigger without phase locking: {seen:?}"
        );
    }

    #[test]
    fn offline_overflow_renders_more_than_16_layers_while_rt_caps_at_16() {
        let mut sfz = String::new();
        for layer in 0..20 {
            sfz.push_str(&format!(
                "<region> sample=l{layer}.wav key=60 lovel=0 hivel=127\n"
            ));
        }
        let inst = SfzInstrument::load(sfz, &ParseLimits::default()).expect("parse");
        let sample = InMemorySample::sine(440.0, 48_000.0, 2048);
        let prepared = PreparedSfz::prepare(&inst, &sample, 48_000.0).expect("prepare");

        let mut rt_pool = SfzVoicePool::new(48_000.0);
        rt_pool.trigger_note(&prepared, 60, 100, 2048, 0.05, None);
        assert_eq!(
            rt_pool.active_count(),
            SFZ_VOICES_PER_TRACK,
            "RT pool must stay capped at 16 voices"
        );

        let mut offline_pool = SfzVoicePool::new(48_000.0);
        offline_pool.set_offline_overflow(true);
        offline_pool.trigger_note(&prepared, 60, 100, 2048, 0.05, None);
        assert_eq!(
            offline_pool.active_count(),
            20,
            "offline overflow must preserve all 20 layered regions"
        );

        let mut rt_out = vec![0.0f32; 256];
        let mut off_out = vec![0.0f32; 256];
        rt_pool.render_into_with_cc(&prepared, 0, &mut rt_out, None);
        offline_pool.render_into_with_cc(&prepared, 0, &mut off_out, None);
        let rt_energy: f32 = rt_out.iter().map(|s| s * s).sum();
        let off_energy: f32 = off_out.iter().map(|s| s * s).sum();
        assert!(
            off_energy > rt_energy * 1.4,
            "20-layer offline sum should exceed 16-layer RT sum (off={off_energy}, rt={rt_energy})"
        );
    }
}
