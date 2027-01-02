//! 不可变引擎快照、原子交换槽与退役回收队列。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::ThreadId;

use thiserror::Error;
use yeban_dsp::math::{db_to_gain, note_to_hz};
use yeban_model::project::DEFAULT_BPM;
use yeban_model::time_math::TempoMap;
use yeban_model::{
    AssetHash, AutomationLane, AutomationTarget, BlockSize, ClipContent, CurveType, EntityId,
    LaneChainDef, MidiNote, ModSource, ModWaveform, ModelError, RoutingGraph, TrackKind, TrackV3,
    YebanProjectV1,
};
use yeban_sfz::modulation::tune_ratio_from_cents;

use crate::audio_clip::{
    AudioClipError, AudioClipSchedule, AudioClipTransformKey, AudioPcm,
    project_audio_clips_with_tempo,
};
use crate::drums::DrumsParams;
use crate::graph::{LatencyTable, PdcError, PdcPlan};
use crate::insert::InsertParams;
use crate::metronome::MetronomePlan;
use crate::mixer::{PanLaw, centered_pan_gains};
use crate::routing::{LaneKeyLayout, RoutingPlan};
use crate::sfz_instrument::{PendingSfz, SfzPlan};
use crate::synth::{
    BendPoint, MAX_NOTES_PER_TRACK, NO_PITCH_SHAPE, NoteSchedule, PitchShape, ScheduledNote,
    SlideSpan, ToneParams, velocity_gain,
};
use crate::transport::TempoPoint;

/// `EngineSnapshot` **释放事件**的可观测探针（[MUST-GATE-012] 的运行期判据）。
pub mod release_probe {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};

    thread_local! {
        /// 本线程是否在观测窗口内（`const` 初始化 ⇒ 无惰性分配、无析构器）。
        static WATCHING: Cell<bool> = const { Cell::new(false) };
        /// 本线程在观测窗口内跑过的快照析构次数。
        static RELEASED_HERE: Cell<u64> = const { Cell::new(0) };
    }

    /// 进程内累计的快照析构次数（所有线程）。
    static RELEASED_TOTAL: AtomicU64 = AtomicU64::new(0);

    /// 每次 `EngineSnapshot::drop` 调用一次（由 `impl Drop` 唯一调用点保证）。
    pub(super) fn note_release() {
        RELEASED_TOTAL.fetch_add(1, Ordering::Relaxed);
        let _ = WATCHING.try_with(|watching| {
            if watching.get() {
                let _ = RELEASED_HERE.try_with(|count| count.set(count.get().saturating_add(1)));
            }
        });
    }

    /// 开始观测**本线程**上的快照析构（窗口之外调用）。
    pub fn watch_current_thread() {
        let _ = WATCHING.try_with(|watching| watching.set(true));
    }

    /// 结束观测**本线程**上的快照析构（计数保留，供
    pub fn unwatch_current_thread() {
        let _ = WATCHING.try_with(|watching| watching.set(false));
    }

    /// 本线程在最近一次观测窗口里跑过的快照析构次数。
    #[must_use]
    pub fn released_by_current_thread() -> u64 {
        WATCHING
            .try_with(|_| RELEASED_HERE.try_with(Cell::get).unwrap_or(0))
            .unwrap_or(0)
    }

    /// 清空本线程的观测计数（**不**改变 `WATCHING` 开关）。
    pub fn reset_current_thread() {
        let _ = RELEASED_HERE.try_with(|count| count.set(0));
    }

    /// 进程内累计的快照析构次数（跨线程；用**差值**做单窗口/单轮对账）。
    #[must_use]
    pub fn total() -> u64 {
        RELEASED_TOTAL.load(Ordering::Relaxed)
    }
}

/// 快照投影错误。
#[derive(Debug, Error, PartialEq)]
pub enum SnapshotError {
    /// PDC 拓扑计算失败（成环 / master 不在图里 / 边端点缺失）。
    #[error(transparent)]
    Pdc(#[from] PdcError),

    /// 模型层校验失败。
    #[error(transparent)]
    Model(#[from] ModelError),

    /// 工程没有可用的主总线节点 —— 无法确定 PDC 的关键路径终点。
    #[error("engine snapshot: project has no usable master bus node")]
    NoMasterBus,
    /// 工程的拍号图无法投影为有效小节网格。
    #[error("engine snapshot: invalid time signature map")]
    InvalidMeterGrid,
}

/// 音频线程需要的单轨参数（`TrackV3` 的**只读投影**）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackParams {
    kind: TrackKind,
    volume_db: f32,
    pan: f32,
    pan_mode: yeban_model::PanMode,
    mute: bool,
    solo: bool,
    solo_safe: bool,
    device_count: u32,
    latency_samples: u32,
    /// 手动相位对齐第一层：用户延时（采样，±4800；`None` = 0 的原值）。
    delay_samples: i32,
    /// 手动相位对齐第一层：极性反转（`None` = 不反转）。
    invert_polarity: bool,
    /// B8 轨级调律偏移（音分，±100；`None` = 0.0 的原值）。
    tune_offset_cents: f32,
    /// 冻结 S2（T-FIX-2005088）：本轨是否已冻结。冻结轨的实时源是烘焙 PCM，
    frozen: bool,
}

impl TrackParams {
    /// 从模型层音轨投影（**只读**，不改动模型）。
    #[must_use]
    pub fn from_track(track: &TrackV3, latency_samples: u32) -> Self {
        Self {
            kind: track.kind,
            volume_db: track.volume_db,
            pan: track.pan,
            pan_mode: track.pan_mode,
            mute: track.mute,
            solo: track.solo,
            solo_safe: track.solo_safe,
            device_count: u32::try_from(track.devices.len()).unwrap_or(u32::MAX),
            latency_samples,
            delay_samples: track.delay_samples.unwrap_or(0),
            invert_polarity: track.invert_polarity.unwrap_or(false),
            tune_offset_cents: track.tune_offset_cents.unwrap_or(0.0) as f32,
            frozen: track.is_frozen(),
        }
    }

    /// 音轨类型。
    #[must_use]
    pub const fn kind(&self) -> TrackKind {
        self.kind
    }

    /// 音量 (dB)。
    #[must_use]
    pub const fn volume_db(&self) -> f32 {
        self.volume_db
    }

    /// 声相 -1.0..=1.0。
    #[must_use]
    pub const fn pan(&self) -> f32 {
        self.pan
    }

    /// 声相模式（缺省 `StereoBalance`）。
    #[must_use]
    pub const fn pan_mode(&self) -> yeban_model::PanMode {
        self.pan_mode
    }

    /// 静音。
    #[must_use]
    pub const fn is_muted(&self) -> bool {
        self.mute
    }

    /// 独奏。
    #[must_use]
    pub const fn is_soloed(&self) -> bool {
        self.solo
    }

    /// 独奏安全。
    #[must_use]
    pub const fn is_solo_safe(&self) -> bool {
        self.solo_safe
    }

    /// 设备链长度。
    #[must_use]
    pub const fn device_count(&self) -> u32 {
        self.device_count
    }

    /// 本轨自身处理延迟（采样点）。
    #[must_use]
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    /// 手动相位对齐第一层：用户延时（采样，±4800；原始值，未做最小值平移）。
    #[must_use]
    pub const fn delay_samples(&self) -> i32 {
        self.delay_samples
    }

    /// 手动相位对齐第一层：极性反转。
    #[must_use]
    pub const fn invert_polarity(&self) -> bool {
        self.invert_polarity
    }

    /// B8 轨级调律偏移（音分；原始值，未换算）。
    #[must_use]
    pub const fn tune_offset_cents(&self) -> f32 {
        self.tune_offset_cents
    }

    /// 是否已冻结（T-FIX-2005088，冻结 S2）。
    #[must_use]
    pub const fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// 本轨的**源侧**声相增益 `(左, 右)`：由 `pan` 与**声相定律**在**构造期**算出。
    #[must_use]
    pub fn pan_gains(&self, law: PanLaw) -> (f32, f32) {
        centered_pan_gains(self.pan, law)
    }
}

/// ⭐ **一条总线节点的输出级**（任务单 `#299`）：`gate × pan`，全部在**构造期**算好。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusOutputStage {
    /// 可闻门：可闻 `1.0`、不可闻 `0.0`（`track_is_audible` 的 0/1 投影）。
    gate: f32,
    /// 线性推子（构造期 [`crate::synth::track_gain`]，T-FIX-2003387）。
    gain: f32,
    /// 左声道声相增益（构造期 [`centered_pan_gains`]）。
    pan_left: f32,
    /// 右声道声相增益（构造期 [`centered_pan_gains`]）。
    pan_right: f32,
    /// 原始声相位置（仅 `TruePan` 使用）。
    pan: f32,
    /// 声相模式。
    pan_mode: yeban_model::PanMode,
}

impl BusOutputStage {
    /// 恒等输出级（`gate = 1`、`pan = (1,1)`）—— 默认工程/中性总线。
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            gate: 1.0,
            gain: 1.0,
            pan_left: 1.0,
            pan_right: 1.0,
            pan: 0.0,
            pan_mode: yeban_model::PanMode::StereoBalance,
        }
    }

    /// 按已解析的路由级有效可闻性构造总线输出级（**构造期**；含 SIP 上下游穿透）。
    #[must_use]
    pub fn from_audibility(params: &TrackParams, audible: bool, law: PanLaw) -> Self {
        let gate = if audible { 1.0 } else { 0.0 };
        let gain = if audible {
            crate::synth::track_gain(params.volume_db())
        } else {
            0.0
        };
        let (pan_left, pan_right) = centered_pan_gains(params.pan(), law);
        Self {
            gate,
            gain,
            pan_left,
            pan_right,
            pan: params.pan(),
            pan_mode: params.pan_mode(),
        }
    }

    /// 从模型参数投影（**构造期**；`any_solo` 由调用方按全工程扫一次）。
    #[must_use]
    pub fn from_params(params: &TrackParams, any_solo: bool, law: PanLaw) -> Self {
        let audible = crate::synth::track_is_audible(
            params.is_muted(),
            params.is_soloed(),
            params.is_solo_safe(),
            any_solo,
        );
        Self::from_audibility(params, audible, law)
    }

    /// 恒等 ⇒ 实时侧连拷贝循环都不改（走 `copy_from_slice`）。
    #[must_use]
    pub const fn is_identity(&self) -> bool {
        self.gate == 1.0 && self.gain == 1.0 && self.pan_left == 1.0 && self.pan_right == 1.0
    }

    /// 可闻门（0/1 线性）。
    #[must_use]
    pub const fn gate(&self) -> f32 {
        self.gate
    }

    /// 线性推子（`volume_db` 的构造期投影；0 dB ⇒ `1.0`）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 左声道声相增益。
    #[must_use]
    pub const fn pan_left(&self) -> f32 {
        self.pan_left
    }

    /// 右声道声相增益。
    #[must_use]
    pub const fn pan_right(&self) -> f32 {
        self.pan_right
    }

    /// 原始声相位置（仅 `TruePan` 路径使用）。
    #[must_use]
    pub const fn pan(&self) -> f32 {
        self.pan
    }

    /// 声相模式（缺省 `StereoBalance`）。
    #[must_use]
    pub const fn pan_mode(&self) -> yeban_model::PanMode {
        self.pan_mode
    }
}

impl Default for BusOutputStage {
    /// 与 [`Self::identity`] 相同。
    fn default() -> Self {
        Self::identity()
    }
}

/// 主总线输出级声相（**构造期**；缺 master ⇒ 恒等）。
fn master_pan_of(
    tracks: &BTreeMap<EntityId, TrackParams>,
    master: EntityId,
    law: PanLaw,
) -> (f32, f32) {
    tracks
        .get(&master)
        .map_or((1.0, 1.0), |params| centered_pan_gains(params.pan(), law))
}

/// 与 `routing.slots()` **逐下标平行**的总线输出级表（**构造期**，遵循 SIP 路由穿透）。
fn bus_output_stages(
    tracks: &BTreeMap<EntityId, TrackParams>,
    audible_tracks: &BTreeMap<EntityId, bool>,
    routing: &RoutingPlan,
    law: PanLaw,
) -> Vec<BusOutputStage> {
    routing
        .slots()
        .iter()
        .map(|node| {
            if !routing.has_incoming_audio(node) {
                return BusOutputStage::identity();
            }
            tracks
                .get(node)
                .map_or_else(BusOutputStage::identity, |params| {
                    let audible = audible_tracks
                        .get(node)
                        .copied()
                        .unwrap_or(!params.is_muted());
                    BusOutputStage::from_audibility(params, audible, law)
                })
        })
        .collect()
}

/// ⭐ 一条轨的一个 **lane 组**的实时投影（逐件处理，期 5）。
#[derive(Clone, Debug, PartialEq)]
pub struct LaneGroupParams {
    /// 本组覆盖的键（模型校验保证严格升序、非空、组间不重叠）。
    keys: Vec<u8>,
    /// 本组的插入链投影（与轨链同一的四级实时子集在 rt 侧武装）。
    insert: InsertParams,
    /// 本组声相覆盖（`None` = 跟随命中声部的 SFZ 声像求值，与模型同口径）。
    pan: Option<f32>,
    /// 本组增益线性系数（`LaneChainDef::gain_db` 经 `db_to_gain` 在
    gain: Option<f32>,
    /// 本组作侧链**目的**时是否静态武装（链投影的通道条 `compressor_enabled`）。
    key_armed: bool,
    /// 本组逐件链的声明 + 推导延迟（帧；用于实时逐件并行对齐，ADR-0078 D5）。
    latency_frames: u32,
}

impl LaneGroupParams {
    /// 从模型的一组逐件链投影（**构造期**；`sample_rate` / `bpm` 的用途与
    ///
    /// 不含真实 IR 解析；需要真实 IR 时用 [`Self::from_chain_with_ir`]。
    #[must_use]
    pub fn from_chain(chain: &LaneChainDef, sample_rate: u32, bpm: f64) -> Self {
        Self::from_chain_with_ir(chain, sample_rate, bpm, &|_| None)
    }

    /// 同 [`Self::from_chain`]，但带真实 IR 解析（实时侧 P1 真实 IR）。
    #[must_use]
    pub fn from_chain_with_ir(
        chain: &LaneChainDef,
        sample_rate: u32,
        bpm: f64,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Self {
        let insert =
            InsertParams::from_devices_with_ir(&chain.devices, sample_rate, bpm, ir_resolver);
        let key_armed = insert
            .strip()
            .iter()
            .any(|params| params.compressor_enabled)
            || insert
                .multiband_comp()
                .iter()
                .any(|params| params.is_active())
            || !insert.gate().is_empty();
        let latency_frames = crate::graph::derived_devices_latency(&chain.devices, sample_rate);
        Self {
            keys: chain.keys.clone(),
            insert,
            pan: chain.pan,
            gain: chain.gain_db.map(db_to_gain),
            key_armed,
            latency_frames,
        }
    }

    /// 本组覆盖的键。
    #[must_use]
    pub fn keys(&self) -> &[u8] {
        &self.keys
    }

    /// 本组的首键（组身份；模型校验保证 `keys` 非空）。
    #[must_use]
    pub fn first_key(&self) -> u8 {
        self.keys.first().copied().unwrap_or(0)
    }

    /// 本组的插入链投影。
    #[must_use]
    pub const fn insert(&self) -> &InsertParams {
        &self.insert
    }

    /// 本组声相覆盖。
    #[must_use]
    pub const fn pan(&self) -> Option<f32> {
        self.pan
    }

    /// 本组增益线性系数（由 `gain_db` 构造期换算；`None` = 不覆盖）。
    #[must_use]
    pub const fn gain(&self) -> Option<f32> {
        self.gain
    }

    /// 本组作侧链目的时是否静态武装（见字段文档）。
    #[must_use]
    pub const fn key_armed(&self) -> bool {
        self.key_armed
    }

    /// 本组逐件链的声明 + 推导延迟（帧；用于实时逐件并行对齐，ADR-0078 D5）。
    #[must_use]
    pub const fn latency_frames(&self) -> u32 {
        self.latency_frames
    }
}

/// 把一条轨的调度表按组键集切成「逐组 ＋ 余量」（**构造期**）。
fn split_lane_schedule(schedule: &NoteSchedule, groups: &[LaneGroupParams]) -> Vec<NoteSchedule> {
    let fallback = groups.len();
    let mut pitch_to_part = [fallback; 128];
    for (part_idx, group) in groups.iter().enumerate().rev() {
        for &key in group.keys() {
            if let Some(slot) = pitch_to_part.get_mut(usize::from(key)) {
                *slot = part_idx;
            }
        }
    }
    let mut parts: Vec<Vec<ScheduledNote>> = vec![Vec::new(); fallback + 1];
    for note in schedule.notes() {
        let part = pitch_to_part
            .get(usize::from(note.pitch()))
            .copied()
            .unwrap_or(fallback);
        parts[part].push(*note);
    }
    parts
        .into_iter()
        .map(|notes| {
            NoteSchedule::from_sorted(notes)
                .with_track_gain(schedule.track_gain())
                .with_tune_cents(schedule.tune_cents())
                .with_pitch_shapes(schedule.pitch_shapes().to_vec())
        })
        .collect()
}

/// 插入池容量回执里的**器件级**（混响 / 卷积混响）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InsertCapacityStage {
    /// Freeverb 混响级（`insert.reverb()`）。
    Reverb,
    /// 卷积混响级（`insert.convolution()`）。
    Convolution,
}

/// 一条**超过插入池轨槽容量**的插入设备回执（见
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InsertCapacityDrop {
    /// 产生这条回执的快照修订号（与 [`EngineSnapshot::revision`] 同源）。
    pub revision: u64,
    /// 被挡住的轨道 / 总线身份（主总线不会出现在这里：它有独立保留槽）。
    pub track: EntityId,
    /// 被挡住的器件级。
    pub stage: InsertCapacityStage,
    /// 该设备在本级里**本应占的 1 基槽号**（`capacity + 1` 起）。
    pub slot: usize,
    /// 轨槽容量（[`crate::rt::PDC_SLOTS`]）；槽号 `> capacity` 即被挡。
    pub capacity: usize,
}

/// 冻结轨的烘焙 PCM（T-FIX-2005088，冻结 S2）。
#[derive(Clone, Debug, PartialEq)]
pub struct FrozenAudio {
    /// 左声道（平面；`frames` 帧）。
    left: Arc<[f32]>,
    /// 右声道（平面；与 `left` 等长）。
    right: Arc<[f32]>,
    /// 采样率 (Hz)——必须等于快照采样率。
    sample_rate: u32,
}

impl FrozenAudio {
    /// 包装一份平面立体声烘焙 PCM。
    pub fn new(
        left: Arc<[f32]>,
        right: Arc<[f32]>,
        sample_rate: u32,
    ) -> Result<Self, FrozenAudioError> {
        if left.len() != right.len() {
            return Err(FrozenAudioError::ChannelLengthMismatch {
                left: left.len(),
                right: right.len(),
            });
        }
        Ok(Self {
            left,
            right,
            sample_rate,
        })
    }

    /// 帧数（左右声道共有）。
    #[must_use]
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    /// 采样率 (Hz)。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 左声道全片。
    #[must_use]
    pub fn left(&self) -> &[f32] {
        &self.left
    }

    /// 右声道全片。
    #[must_use]
    pub fn right(&self) -> &[f32] {
        &self.right
    }

    /// `[start, start + frames)` 的左右切片；越过尾部时按静音截断
    #[must_use]
    pub fn slice(&self, start: u64, frames: usize) -> (&[f32], &[f32]) {
        let start = usize::try_from(start).unwrap_or(usize::MAX);
        let end = start.saturating_add(frames).min(self.left.len());
        if start >= end {
            return (&[], &[]);
        }
        (&self.left[start..end], &self.right[start..end])
    }
}

/// 烘焙 PCM 构造/注入失败（T-FIX-2005088，冻结 S2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrozenAudioError {
    /// 左右声道不等长。
    #[error(
        "frozen audio channels have different lengths: left {left} frames, right {right} frames"
    )]
    ChannelLengthMismatch {
        /// 左声道帧数。
        left: usize,
        /// 右声道帧数。
        right: usize,
    },
    /// 采样率与快照不一致 —— 引擎不重采样，宁可拒绝也不改标签/丢帧。
    #[error("frozen audio sample rate {pcm_rate} does not match snapshot {snapshot_rate}")]
    SampleRateMismatch {
        /// 烘焙 PCM 的采样率 (Hz)。
        pcm_rate: u32,
        /// 快照的采样率 (Hz)。
        snapshot_rate: u32,
    },
    /// 目标轨在本快照里未冻结 —— 烘焙只能武装给已冻结的轨。
    #[error(
        "track {track} is not frozen in this snapshot; frozen audio can only be armed for frozen tracks"
    )]
    TrackNotFrozen {
        /// 目标轨身份。
        track: EntityId,
    },
}

/// 实时调制源（零堆分配、`Copy`；包络跟随系数已在控制线程预计算）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RtModSource {
    /// 低频振荡器。
    Lfo {
        /// 波形类型。
        waveform: ModWaveform,
        /// 振荡频率（Hz）。
        rate_hz: f32,
        /// 初始归一化相位（0..1）。
        phase: f32,
    },
    /// 确定性随机采样保持。
    RandomSnh {
        /// 保持刷新速率（Hz）。
        rate_hz: f32,
        /// 随机种子。
        seed: u64,
    },
    /// 轨级包络跟随器（一阶峰值检波）。
    EnvFollower {
        /// 源轨道标识。
        source_track_id: EntityId,
        /// 预计算的起音系数。
        attack_coeff: f32,
        /// 预计算的释放系数。
        release_coeff: f32,
    },
}

/// 实时调制目标（当前覆盖轨/主总线音量与声像，零堆分配、`Copy`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RtModTarget {
    /// 轨道或主总线音量（dB 偏移）。
    TrackVolume {
        /// 目标轨道标识。
        track_id: EntityId,
        /// 静态推子 dB 值。
        static_db: f32,
        /// 静态推子线性增益。
        static_gain: f32,
    },
    /// 轨道或主总线声像（归一化偏移）。
    TrackPan {
        /// 目标轨道标识。
        track_id: EntityId,
        /// 静态声像位置（-1..1）。
        static_pan: f32,
    },
}

/// 预编译的实时调制路由条目。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompiledModRoute {
    /// 调制源。
    pub source: RtModSource,
    /// 调制目标。
    pub target: RtModTarget,
    /// 调制深度（目标单位）。
    pub depth: f32,
}

fn compile_env_coeff(ms: f32, sample_rate: u32) -> f32 {
    if !ms.is_finite() || ms <= 0.0 || sample_rate == 0 {
        0.0
    } else {
        libm::expf(-1000.0 / (ms * sample_rate as f32))
    }
}

fn compile_mod_routes(project: &YebanProjectV1, sample_rate: u32) -> Arc<[CompiledModRoute]> {
    let mut compiled = Vec::new();
    for route in &project.mod_routes {
        if !route.enabled || !route.depth.is_finite() || route.depth == 0.0 {
            continue;
        }
        let source = match &route.source {
            ModSource::Lfo {
                waveform,
                rate_hz,
                phase,
            } => {
                if !rate_hz.is_finite() || *rate_hz <= 0.0 || !phase.is_finite() {
                    continue;
                }
                RtModSource::Lfo {
                    waveform: *waveform,
                    rate_hz: *rate_hz,
                    phase: *phase,
                }
            }
            ModSource::RandomSnh { rate_hz, seed } => {
                if !rate_hz.is_finite() || *rate_hz <= 0.0 {
                    continue;
                }
                RtModSource::RandomSnh {
                    rate_hz: *rate_hz,
                    seed: *seed,
                }
            }
            ModSource::EnvFollower {
                source_track_id,
                attack_ms,
                release_ms,
            } => {
                if !project.tracks.contains_key(source_track_id) {
                    continue;
                }
                RtModSource::EnvFollower {
                    source_track_id: *source_track_id,
                    attack_coeff: compile_env_coeff(*attack_ms, sample_rate),
                    release_coeff: compile_env_coeff(*release_ms, sample_rate),
                }
            }
        };
        let target = match route.target {
            AutomationTarget::TrackVolume { track_id } => {
                let Some(track) = project.tracks.get(&track_id) else {
                    continue;
                };
                let static_db = track.volume_db;
                let static_gain = crate::synth::track_gain(static_db);
                RtModTarget::TrackVolume {
                    track_id,
                    static_db,
                    static_gain,
                }
            }
            AutomationTarget::TrackPan { track_id } => {
                let Some(track) = project.tracks.get(&track_id) else {
                    continue;
                };
                RtModTarget::TrackPan {
                    track_id,
                    static_pan: track.pan,
                }
            }
            _ => continue,
        };
        compiled.push(CompiledModRoute {
            source,
            target,
            depth: route.depth,
        });
    }
    Arc::from(compiled)
}

/// 不可变引擎快照：音频线程在每个渲染量子边界读取的唯一权威运行态
#[derive(Clone, Debug, PartialEq)]
pub struct EngineSnapshot {
    revision: u64,
    sample_rate: u32,
    /// 工程速度（BPM）——`YebanProjectV1::bpm` 的投影。
    bpm: f64,
    /// ⭐ `T-FIX-2012318`：工程 `tempo_map` 的**实时投影**（tick 0 基准段也含在内）。
    tempo_points: Option<Arc<[TempoPoint]>>,
    block_frames: usize,
    channels: u16,
    master: EntityId,
    tracks: BTreeMap<EntityId, TrackParams>,
    /// 每轨的音符调度表（`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    schedules: BTreeMap<EntityId, NoteSchedule>,
    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：每个场景的 **track×scene 槽位**
    scene_slots: BTreeMap<EntityId, BTreeMap<EntityId, EntityId>>,
    /// 每轨的**音色参数**（四极低通的三个旋钮）[ARCH-DSP-001, ROAD-M2-006]。
    tones: BTreeMap<EntityId, ToneParams>,
    /// 每轨的**插入链**（三件器件：通道条（其动态级即压缩器）、混响与卷积混响）
    inserts: BTreeMap<EntityId, InsertParams>,
    /// ⭐ T-FIX-2005304：**GUI 外置插件（CLAP）实时执行槽**。
    external_effects: Vec<std::sync::Arc<crate::external::ExternalEffectSlot>>,
    /// **GUI 外置乐器插件（CLAP/VST3）实时执行槽**（MIDI → 立体声）。
    external_instruments: Vec<std::sync::Arc<crate::external::ExternalInstrumentSlot>>,
    /// 经由实时宏映射产生的初始 MIDI CC 偏移（`(track_id, cc_num) -> normalized 0.0..=1.0`）。
    macro_midi_cc: BTreeMap<(EntityId, u8), f32>,
    /// 每轨的**鼓机音源**（`yeban_dsp::drums`）[ARCH-RT-001, ARCH-RT-004, ARCH-DSP-001]。
    drums: BTreeMap<EntityId, DrumsParams>,
    /// 每轨的 **SFZ 音源**（摊平后的区域表 ＋ PCM）[ARCH-RT-001, ROAD-M2-005]。
    sfz: BTreeMap<EntityId, SfzPlan>,
    /// 每轨的 **SFZ 待摊平项**（⭐ 只带一个路径字符串；任务单 `#78` 的接线）。
    sfz_pending: BTreeMap<EntityId, PendingSfz>,
    /// 声相衰减律（`audio_config.pan_law` 的投影）[MODEL-AST-002]。
    pan_law: PanLaw,
    /// 主总线**线性推子**（`master_bus_track_id` 那条轨的 `volume_db` 投影；
    master_gain: f32,
    /// 主总线**输出级声相**的左声道线性增益（任务单 `#299`）。
    master_pan_left: f32,
    /// 主总线**输出级声相**的右声道线性增益（见 [`Self::master_pan_left`]）。
    master_pan_right: f32,
    /// ⭐ **每条非主轨的 SIP 路由级有效可闻表**（构造期按 `RoutingPlan` 一次求值，实/离线同源）。
    audible_tracks: BTreeMap<EntityId, bool>,
    /// ⭐ **每条总线节点的输出级**（任务单 `#299`），与 [`Self::routing`] 的
    bus_outputs: Vec<BusOutputStage>,
    /// 当前快照里已调度的音符总条数（诊断/判据用）。
    scheduled_notes: usize,
    /// 因 [`MAX_NOTES_PER_TRACK`] 容量上限而被丢弃的音符条数（构造期计数）。
    note_schedule_drops: u64,
    pdc: PdcPlan,
    /// 构造这份 PDC 计划的路由图（VST3 实时通道追加一块传输延迟时按同一拓扑重算）。
    routing_graph: RoutingGraph,
    /// 构造这份 PDC 计划时用的逐节点自身延迟（见 [`Self::with_external_effect_slot_and_latency`]）。
    latencies: LatencyTable,
    /// ⭐ **母线限制器是否在这份快照里真的跑**（任务单 `#302`；默认 `false`）。
    limiter_enabled: bool,
    /// ⭐ **实时路由计划**（任务单 `#154`）：`routing_graph` 的边在这里被编译成
    routing: RoutingPlan,
    /// **节拍器计划**（`transport.metronome_enabled` 的投影）。
    metronome: Option<MetronomePlan>,
    /// 逐小节拍号网格（顶层拍号 + `time_signature_map`）；`None` = 恒速 / 单拍号工程。
    bar_grid: Option<Arc<yeban_model::BarGrid>>,
    /// ⭐ **每轨音频片段摆放表**（任务单 `#135`；`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    audio_clips: BTreeMap<EntityId, AudioClipSchedule>,
    /// ⭐ **每轨冻结烘焙 PCM**（T-FIX-2005088，冻结 S2；`BTreeMap` ⇒ 迭代顺序确定）。
    frozen_audio: BTreeMap<EntityId, FrozenAudio>,
    /// ⭐ 每轨的 **lane 组表**（逐件处理，期 5）：组序 = 模型 `lane_chains` 原序。
    lane_chains: BTreeMap<EntityId, Vec<LaneGroupParams>>,
    /// ⭐ 与 [`Self::lane_chains`] 同轨同序的**分调度表**：每轨
    lane_schedules: BTreeMap<EntityId, Vec<NoteSchedule>>,
    /// 预编译的实时调制路由（控制线程编译，音频线程零分配只读）。
    mod_routes: Arc<[CompiledModRoute]>,
}

impl EngineSnapshot {
    /// 从工程投影出一个快照 [ROAD-M2-002]。
    ///
    /// 不含真实 IR 解析；需要真实 IR 时用 [`Self::from_project_with_ir`]。
    pub fn from_project(project: &YebanProjectV1, revision: u64) -> Result<Self, SnapshotError> {
        Self::from_project_with_ir(project, revision, &|_| None)
    }

    /// ⭐ **带真实 IR 解析**的快照投影（实时侧 P1 真实 IR）。
    ///
    /// `ir_resolver` 按卷积设备的 `ir_asset` 哈希返回 WAV/AIFF 字节（与离线渲染
    /// `yeban_mcp` 的 IR 解析同口径）：解析成功时烘焙真实 IR 覆盖参数化合成 IR，
    /// 解析失败时**回退**到合成 IR。这样实时播放与离线渲染听到同一条卷积尾巴。
    pub fn from_project_with_ir(
        project: &YebanProjectV1,
        revision: u64,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_limiter_and_ir(project, revision, false, ir_resolver)
    }

    /// 同 [`from_project`](Self::from_project)，但可显式打开/关闭**母线限制器**。
    pub fn from_project_with_limiter(
        project: &YebanProjectV1,
        revision: u64,
        limiter_enabled: bool,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_limiter_and_ir(project, revision, limiter_enabled, &|_| None)
    }

    /// 同 [`Self::from_project_with_limiter`]，但带真实 IR 解析（P1 实时侧）。
    pub fn from_project_with_limiter_and_ir(
        project: &YebanProjectV1,
        revision: u64,
        limiter_enabled: bool,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<Self, SnapshotError> {
        let mut latencies = LatencyTable::from_project_with_derived(project);
        if limiter_enabled {
            latencies.add(
                project.master_bus_track_id,
                crate::mixer::BUS_LIMITER_LATENCY_FRAMES,
            );
        }
        for (id, track) in &project.tracks {
            if *id != project.master_bus_track_id && track.is_frozen() {
                latencies.set(*id, 0);
            }
        }
        let snapshot =
            Self::from_project_with_latencies_and_ir(project, revision, &latencies, ir_resolver)?;
        Ok(snapshot.with_limiter_enabled(limiter_enabled))
    }

    /// 同 [`from_project`](Self::from_project)，但延迟表由调用方显式提供。
    pub fn from_project_with_latencies(
        project: &YebanProjectV1,
        revision: u64,
        latencies: &LatencyTable,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_ir(project, revision, latencies, &|_| None)
    }

    /// 同 [`Self::from_project_with_latencies`]，但带真实 IR 解析（P1 实时侧）。
    pub fn from_project_with_latencies_and_ir(
        project: &YebanProjectV1,
        revision: u64,
        latencies: &LatencyTable,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo_and_ir(
            project,
            revision,
            latencies,
            &project.tempo(),
            ir_resolver,
        )
    }

    /// **显式速度图**入口：同 [`from_project`](Self::from_project)，但音符/音频摆放的
    pub fn from_project_with_tempo(
        project: &YebanProjectV1,
        revision: u64,
        tempo: &TempoMap,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo_and_ir_and_unity(
            project,
            revision,
            &LatencyTable::from_project_with_derived(project),
            tempo,
            &|_| None,
            None,
            Some(MAX_NOTES_PER_TRACK),
        )
    }

    /// **离线渲染**入口（`ISS-MXVVIP90-2384C5`）：不套用实时线程的 8192 单轨音符上限，
    /// 避免 20,000+ 音符轨道被静默截断（仍受 `MAX_MATERIALIZED_NOTE_COPIES` 护栏约束）。
    pub fn from_project_offline_with_tempo(
        project: &YebanProjectV1,
        revision: u64,
        tempo: &TempoMap,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo_and_ir_and_unity(
            project,
            revision,
            &LatencyTable::from_project_with_derived(project),
            tempo,
            &|_| None,
            None,
            None,
        )
    }

    /// 与 [`Self::from_project_with_tempo`] 相同，但将 `unity_volume_tracks` 中指定轨道的
    /// 初始推子按 `0.0 dB` 处理，避免调用方仅为了把总线推子归零而深拷贝整个工程。
    pub fn from_project_with_tempo_and_unity_tracks(
        project: &YebanProjectV1,
        revision: u64,
        tempo: &TempoMap,
        unity_volume_tracks: &std::collections::BTreeSet<EntityId>,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo_and_ir_and_unity(
            project,
            revision,
            &LatencyTable::from_project_with_derived(project),
            tempo,
            &|_| None,
            (!unity_volume_tracks.is_empty()).then_some(unity_volume_tracks),
            Some(MAX_NOTES_PER_TRACK),
        )
    }

    fn from_project_with_latencies_and_tempo_and_ir(
        project: &YebanProjectV1,
        revision: u64,
        latencies: &LatencyTable,
        tempo: &TempoMap,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo_and_ir_and_unity(
            project,
            revision,
            latencies,
            tempo,
            ir_resolver,
            None,
            Some(MAX_NOTES_PER_TRACK),
        )
    }

    fn from_project_with_latencies_and_tempo_and_ir_and_unity(
        project: &YebanProjectV1,
        revision: u64,
        latencies: &LatencyTable,
        tempo: &TempoMap,
        ir_resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
        unity_volume_tracks: Option<&std::collections::BTreeSet<EntityId>>,
        max_notes_per_track: Option<usize>,
    ) -> Result<Self, SnapshotError> {
        let macro_overrides = compute_macro_overrides(project);
        let effective_routing: std::borrow::Cow<'_, RoutingGraph> =
            if macro_overrides.send_gain_db.is_empty() {
                std::borrow::Cow::Borrowed(&project.routing_graph)
            } else {
                let mut g = project.routing_graph.clone();
                for (&edge_id, &gain_db) in &macro_overrides.send_gain_db {
                    if let Some(edge) = g.edges.get_mut(&edge_id) {
                        edge.gain_db = Some(gain_db);
                    }
                }
                std::borrow::Cow::Owned(g)
            };
        let routing_graph = effective_routing.as_ref();
        let master = project.master_bus_track_id;
        if master.is_nil() || !routing_graph.nodes.contains(&master) {
            return Err(SnapshotError::NoMasterBus);
        }
        routing_graph.validate()?;

        let mut tracks: BTreeMap<EntityId, TrackParams> = BTreeMap::new();
        let mut tones: BTreeMap<EntityId, ToneParams> = BTreeMap::new();
        let mut inserts: BTreeMap<EntityId, InsertParams> = BTreeMap::new();
        let mut drums: BTreeMap<EntityId, DrumsParams> = BTreeMap::new();
        let mut lane_chains: BTreeMap<EntityId, Vec<LaneGroupParams>> = BTreeMap::new();
        let mut sfz_pending: BTreeMap<EntityId, PendingSfz> = BTreeMap::new();
        let sample_rate = project.audio_config.sample_rate.hz();
        for (id, track) in &project.tracks {
            let mut tp = TrackParams::from_track(track, latencies.get(id));
            if unity_volume_tracks.is_some_and(|set| set.contains(id)) {
                tp.volume_db = 0.0;
            }
            if let Some(&vol) = macro_overrides.track_volume_db.get(id) {
                tp.volume_db = vol;
            }
            if let Some(&pan) = macro_overrides.track_pan.get(id) {
                tp.pan = pan;
            }
            tracks.insert(*id, tp);
            let effective_devices: std::borrow::Cow<'_, [_]> =
                if macro_overrides.has_device_override_for(id) {
                    let mut devs = track.devices.clone();
                    for (&(tid, slot_idx, param_idx), &val) in &macro_overrides.device_param {
                        if tid == *id
                            && let Some(param) = devs
                                .get_mut(slot_idx)
                                .and_then(|d| d.params.get_mut(param_idx))
                        {
                            param.value = val;
                        }
                    }
                    std::borrow::Cow::Owned(devs)
                } else {
                    std::borrow::Cow::Borrowed(track.devices.as_slice())
                };
            let devices = effective_devices.as_ref();
            tones.insert(*id, ToneParams::from_devices(devices));
            let insert =
                InsertParams::from_devices_with_ir(devices, sample_rate, project.bpm, ir_resolver);
            if !insert.is_empty() {
                inserts.insert(*id, insert);
            }
            if let Some(params) = DrumsParams::from_devices(devices) {
                drums.insert(*id, params);
            }
            if !track.lane_chains.is_empty() {
                lane_chains.insert(
                    *id,
                    track
                        .lane_chains
                        .iter()
                        .map(|chain| {
                            LaneGroupParams::from_chain_with_ir(
                                chain,
                                sample_rate,
                                project.bpm,
                                ir_resolver,
                            )
                        })
                        .collect(),
                );
            }
            if let Some(binding) = &track.sampler {
                sfz_pending.insert(
                    *id,
                    PendingSfz::with_octave_override(
                        binding.path.clone(),
                        binding.effective_octave_override(),
                    ),
                );
            }
        }
        let block = project.audio_config.block_size.frames() as usize;
        let (schedules, dropped) = project_schedules(project, tempo, max_notes_per_track);
        let audio_clips = project_audio_clips_with_tempo(project, tempo);
        let bar_grid = if project.time_signature_map.is_empty() {
            None
        } else {
            let grid =
                yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map)
                    .ok_or(SnapshotError::InvalidMeterGrid)?;
            Some(Arc::new(grid))
        };
        let mod_routes = compile_mod_routes(project, project.audio_config.sample_rate.hz());
        Self::from_parts(
            revision,
            project.audio_config.sample_rate.hz(),
            block,
            2,
            master,
            tracks,
            routing_graph,
            latencies,
        )
        .map(|snapshot| {
            snapshot
                .with_mod_routes(mod_routes)
                .with_macro_midi_cc(macro_overrides.midi_cc)
                .with_lane_chains(lane_chains, routing_graph)
                .with_schedules(schedules, dropped)
                .with_scene_slots(
                    project
                        .scenes
                        .iter()
                        .map(|(id, scene)| (*id, scene.slots.clone()))
                        .collect(),
                )
                .with_tones(tones)
                .with_inserts(inserts)
                .with_drums(drums)
                .with_sfz_pending(sfz_pending)
                .with_audio_clips(audio_clips)
                .with_pan_law(PanLaw::from_model(project.audio_config.pan_law))
                .with_tempo(tempo)
                .with_metronome(project.transport.metronome_enabled.then(|| {
                    MetronomePlan::with_grid(
                        project.audio_config.sample_rate.hz(),
                        project.time_signature,
                        bar_grid.clone(),
                    )
                    .with_volume(f32::from(project.transport.metronome_volume) / 100.0)
                }))
                .with_bar_grid(bar_grid)
        })
    }

    /// 低层构造：显式给出全部字段（离线渲染器与测试用）。
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        revision: u64,
        sample_rate: u32,
        block_frames: usize,
        channels: u16,
        master: EntityId,
        tracks: BTreeMap<EntityId, TrackParams>,
        routing: &RoutingGraph,
        latencies: &LatencyTable,
    ) -> Result<Self, SnapshotError> {
        let pdc = PdcPlan::compute(routing, master, latencies)?;
        let routing_plan = RoutingPlan::compile(routing, master, &tracks, pdc.order());
        let master_gain = tracks.get(&master).map_or(1.0, |params| {
            if params.is_muted() {
                0.0
            } else {
                crate::synth::track_gain(params.volume_db())
            }
        });
        let pan_law = PanLaw::default();
        let (master_pan_left, master_pan_right) = master_pan_of(&tracks, master, pan_law);
        let audible_tracks =
            crate::routing::resolve_solo_audibility(&tracks, master, &routing_plan);
        let bus_outputs = bus_output_stages(&tracks, &audible_tracks, &routing_plan, pan_law);
        Ok(Self {
            revision,
            sample_rate,
            bpm: DEFAULT_BPM,
            tempo_points: None,
            block_frames,
            channels,
            master,
            tracks,
            schedules: BTreeMap::new(),
            scene_slots: BTreeMap::new(),
            tones: BTreeMap::new(),
            inserts: BTreeMap::new(),
            drums: BTreeMap::new(),
            sfz: BTreeMap::new(),
            sfz_pending: BTreeMap::new(),
            pan_law,
            master_gain,
            master_pan_left,
            master_pan_right,
            audible_tracks,
            bus_outputs,
            scheduled_notes: 0,
            note_schedule_drops: 0,
            pdc,
            routing_graph: routing.clone(),
            latencies: latencies.clone(),
            limiter_enabled: false,
            routing: routing_plan,
            metronome: None,
            bar_grid: None,
            audio_clips: BTreeMap::new(),
            external_effects: Vec::new(),
            external_instruments: Vec::new(),
            macro_midi_cc: BTreeMap::new(),
            frozen_audio: BTreeMap::new(),
            lane_chains: BTreeMap::new(),
            lane_schedules: BTreeMap::new(),
            mod_routes: Arc::from([]),
        })
    }

    /// 附上预编译的实时调制路由（构造期允许分配）。
    #[must_use]
    pub fn with_mod_routes(mut self, mod_routes: Arc<[CompiledModRoute]>) -> Self {
        self.mod_routes = mod_routes;
        self
    }

    /// 预编译的实时调制路由列表。
    #[must_use]
    pub fn mod_routes(&self) -> &[CompiledModRoute] {
        &self.mod_routes
    }

    /// 附上音符调度表（构造期**允许分配**：这一步在控制线程上）。
    #[must_use]
    pub fn with_schedules(
        mut self,
        schedules: BTreeMap<EntityId, NoteSchedule>,
        dropped: u64,
    ) -> Self {
        self.scheduled_notes = schedules.values().map(NoteSchedule::len).sum();
        self.note_schedule_drops = dropped;
        self.schedules = schedules;
        self.lane_schedules = self
            .lane_chains
            .iter()
            .map(|(track, groups)| {
                let empty = NoteSchedule::default();
                let schedule = self.schedules.get(track).unwrap_or(&empty);
                (*track, split_lane_schedule(schedule, groups))
            })
            .collect();
        self
    }

    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：附上场景行的 track×scene 槽位表
    #[must_use]
    pub fn with_scene_slots(
        mut self,
        scene_slots: BTreeMap<EntityId, BTreeMap<EntityId, EntityId>>,
    ) -> Self {
        self.scene_slots = scene_slots;
        self
    }

    /// 取某个场景的整行槽位；场景不存在 / 没有槽位 ⇒ `None`。
    #[must_use]
    pub fn scene_slots(&self, scene_id: &EntityId) -> Option<&BTreeMap<EntityId, EntityId>> {
        self.scene_slots.get(scene_id)
    }

    /// ⭐ **附上每轨的 lane 组表**（逐件处理，期 5；见 [`Self::lane_chains`]）。
    #[must_use]
    pub fn with_lane_chains(
        mut self,
        lane_chains: BTreeMap<EntityId, Vec<LaneGroupParams>>,
        graph: &RoutingGraph,
    ) -> Self {
        let layouts: BTreeMap<EntityId, LaneKeyLayout> = lane_chains
            .iter()
            .map(|(track, groups)| {
                (
                    *track,
                    LaneKeyLayout {
                        groups: groups.iter().map(|group| group.keys().to_vec()).collect(),
                        armed_groups: groups.iter().map(LaneGroupParams::key_armed).collect(),
                    },
                )
            })
            .collect();
        self.routing.compile_lane_routes(graph, &layouts);
        self.lane_chains = lane_chains;
        self
    }

    /// 附上每轨的音色参数（**引擎侧临时形状**，见 [`crate::synth::ToneParams`]）。
    #[must_use]
    pub fn with_external_effect(
        mut self,
        track: EntityId,
        effect: Box<dyn crate::external::ExternalEffect>,
        bypassed: bool,
    ) -> Self {
        self.external_effects.push(std::sync::Arc::new(
            crate::external::ExternalEffectSlot::new(track, effect, bypassed),
        ));
        self
    }

    /// 同 [`Self::with_external_effect`]，但复用一个**已经激活**的槽（控制面增量发布时
    #[must_use]
    pub fn with_external_effect_slot(
        mut self,
        slot: std::sync::Arc<crate::external::ExternalEffectSlot>,
    ) -> Self {
        self.external_effects
            .retain(|existing| existing.track() != slot.track());
        self.external_effects.push(slot);
        self
    }

    /// 追加挂入一台已激活的外部效果器槽（不覆盖同轨或异轨已有槽位，支持多插件并行挂载）。
    #[must_use]
    pub fn with_additional_external_effect_slot(
        mut self,
        slot: std::sync::Arc<crate::external::ExternalEffectSlot>,
    ) -> Self {
        self.external_effects.push(slot);
        self
    }

    /// 追加挂入一台带延迟上报的已激活外部效果器槽，并同步重算 PDC。
    pub fn with_additional_external_effect_slot_and_latency(
        mut self,
        slot: std::sync::Arc<crate::external::ExternalEffectSlot>,
        extra_samples: u32,
    ) -> Result<Self, SnapshotError> {
        if extra_samples > 0 {
            let track = slot.track();
            let mut latencies = self.latencies.clone();
            latencies.add(track, extra_samples);
            self.pdc = PdcPlan::compute(&self.routing_graph, self.master, &latencies)?;
            self.latencies = latencies;
        }
        self.external_effects.push(slot);
        Ok(self)
    }

    /// 同 [`Self::with_external_effect_slot`]，但把**实时通道额外延迟**（例如 VST3
    pub fn with_external_effect_slot_and_latency(
        mut self,
        slot: std::sync::Arc<crate::external::ExternalEffectSlot>,
        extra_samples: u32,
    ) -> Result<Self, SnapshotError> {
        if extra_samples > 0 {
            let track = slot.track();
            let mut latencies = self.latencies.clone();
            latencies.add(track, extra_samples);
            self.pdc = PdcPlan::compute(&self.routing_graph, self.master, &latencies)?;
            self.latencies = latencies;
        }
        self.external_effects
            .retain(|existing| existing.track() != slot.track());
        self.external_effects.push(slot);
        Ok(self)
    }

    /// 本快照里的外置效果器槽（只读；音频线程按节点线性扫描）。
    #[must_use]
    pub fn external_effects(&self) -> &[std::sync::Arc<crate::external::ExternalEffectSlot>] {
        &self.external_effects
    }

    /// 挂入一台已激活的外置乐器槽（替换同轨旧乐器槽，供实时 MIDI 轨发声）。
    #[must_use]
    pub fn with_external_instrument_slot(
        mut self,
        slot: std::sync::Arc<crate::external::ExternalInstrumentSlot>,
    ) -> Self {
        self.external_instruments
            .retain(|existing| existing.track() != slot.track());
        self.external_instruments.push(slot);
        self
    }

    /// 追加挂入一台已激活的外置乐器槽（同轨多台全部保留：首台非旁通
    /// 口径由 [`Self::external_instrument_for`] 按设备下标选出，与离线一致；
    /// 不再末台覆盖首台）。
    #[must_use]
    pub fn with_additional_external_instrument_slot(
        mut self,
        slot: std::sync::Arc<crate::external::ExternalInstrumentSlot>,
    ) -> Self {
        self.external_instruments.push(slot);
        self
    }

    /// 本快照挂载的全部外置乐器槽。
    #[must_use]
    pub fn external_instruments(
        &self,
    ) -> &[std::sync::Arc<crate::external::ExternalInstrumentSlot>] {
        &self.external_instruments
    }

    /// 附上由实时宏计算得到的 MIDI CC 映射表。
    #[must_use]
    pub fn with_macro_midi_cc(mut self, macro_midi_cc: BTreeMap<(EntityId, u8), f32>) -> Self {
        self.macro_midi_cc = macro_midi_cc;
        self
    }

    /// 读取实时宏计算得到的 MIDI CC 映射表（`(track_id, controller) -> 0.0..=1.0`）。
    #[must_use]
    pub fn macro_midi_cc(&self) -> &BTreeMap<(EntityId, u8), f32> {
        &self.macro_midi_cc
    }

    /// 按轨查找首台未旁通的外置乐器槽（按设备下标最小，与离线
    /// `hosted_external_device_indices` 首台非旁通口径一致；同轨乐器
    /// 全部旁通时返回 `None`，实时与离线同回退内建源，不静音）。
    #[must_use]
    pub fn external_instrument_for(
        &self,
        track: &EntityId,
    ) -> Option<&std::sync::Arc<crate::external::ExternalInstrumentSlot>> {
        let mut best: Option<&std::sync::Arc<crate::external::ExternalInstrumentSlot>> = None;
        for slot in &self.external_instruments {
            if slot.track() != *track || slot.is_bypassed() {
                continue;
            }
            if best.is_none_or(|current| slot.device_order() < current.device_order()) {
                best = Some(slot);
            }
        }
        best
    }

    /// 某个节点是否挂了外置效果器。
    #[must_use]
    pub fn has_external_effect(&self, track: EntityId) -> bool {
        self.external_effects
            .iter()
            .any(|slot| slot.track() == track)
    }

    /// 附上每轨的音色参数（**引擎侧临时形状**，见 [`crate::synth::ToneParams`]）。
    #[must_use]
    pub fn with_tones(mut self, tones: BTreeMap<EntityId, ToneParams>) -> Self {
        self.tones = tones;
        self
    }

    /// 附上每轨的**插入链**（**引擎侧临时形状**，见 [`crate::insert::InsertParams`]）。
    #[must_use]
    pub fn with_inserts(mut self, inserts: BTreeMap<EntityId, InsertParams>) -> Self {
        self.inserts = inserts;
        self
    }

    /// 附上每轨的**鼓机音源**（**引擎侧临时形状**，见 [`crate::drums::DrumsParams`]）。
    #[must_use]
    pub fn with_drums(mut self, drums: BTreeMap<EntityId, DrumsParams>) -> Self {
        self.drums = drums;
        self
    }

    /// ⭐ **附上"每轨有一份 SFZ 待摊平"这一事实**（任务单 `#78`；见 [`Self::sfz_pending`]
    #[must_use]
    pub fn with_sfz_pending(mut self, pending: BTreeMap<EntityId, PendingSfz>) -> Self {
        self.sfz_pending = pending;
        self
    }

    /// ⭐ **给一条轨注入 SFZ 音源**（摊平后的区域表 ＋ PCM）。
    #[must_use]
    pub fn with_sfz(mut self, track: EntityId, plan: SfzPlan) -> Self {
        self.sfz_pending.remove(&track);
        self.sfz.insert(track, plan);
        self
    }

    /// 显式设置“母线限制器是否真的跑”（任务单 `#302`；见 [`Self::limiter_enabled`]）。
    #[must_use]
    pub const fn with_limiter_enabled(mut self, enabled: bool) -> Self {
        self.limiter_enabled = enabled;
        self
    }

    /// 母线限制器是否在这份快照里真的跑（见 [`Self::limiter_enabled`]）。
    #[must_use]
    pub const fn limiter_enabled(&self) -> bool {
        self.limiter_enabled
    }

    /// 覆盖声相衰减律（**投影自 `audio_config.pan_law`**；低层构造默认默认律）。
    #[must_use]
    pub fn with_pan_law(mut self, law: PanLaw) -> Self {
        self.pan_law = law;
        let (master_pan_left, master_pan_right) = master_pan_of(&self.tracks, self.master, law);
        self.master_pan_left = master_pan_left;
        self.master_pan_right = master_pan_right;
        let bus_outputs = bus_output_stages(&self.tracks, &self.audible_tracks, &self.routing, law);
        self.bus_outputs = bus_outputs;
        self
    }

    /// ⭐ **附上每轨音频片段摆放表**（任务单 `#135`；见 [`Self::audio_clips`] 的字段文档）。
    #[must_use]
    pub fn with_audio_clips(mut self, clips: BTreeMap<EntityId, AudioClipSchedule>) -> Self {
        self.audio_clips = clips;
        self
    }

    /// 原地按素材哈希注入 PCM（控制线程，允许分配；失败时不消耗快照，避免按资产克隆整份快照）。
    pub fn attach_audio_asset(
        &mut self,
        asset: &AssetHash,
        pcm: AudioPcm,
    ) -> Result<(), AudioClipError> {
        let mut cache = BTreeMap::new();
        self.attach_audio_asset_with_transforms(asset, pcm, &mut cache)
    }

    /// 同 [`Self::attach_audio_asset`]，跨轨共享外部弹性变换缓存（后台预渲染命中时
    /// 主线程不再跑 DSP；ISS-MY7ONQ4P-4E1EB5）。
    pub fn attach_audio_asset_with_transforms(
        &mut self,
        asset: &AssetHash,
        pcm: AudioPcm,
        cache: &mut BTreeMap<AudioClipTransformKey, Arc<AudioPcm>>,
    ) -> Result<(), AudioClipError> {
        if pcm.sample_rate() != self.sample_rate {
            return Err(AudioClipError::SampleRateMismatch {
                pcm_rate: pcm.sample_rate(),
                snapshot_rate: self.sample_rate,
            });
        }
        let pcm = Arc::new(pcm);
        for schedule in self.audio_clips.values_mut() {
            schedule.attach_pcm_transformed_with_cache(asset, &pcm, cache)?;
        }
        Ok(())
    }

    /// 本快照全部轨道所需的非恒等弹性变换键（后台预渲染与缓存剪枝共用）。
    #[must_use]
    pub fn audio_transform_keys(&self, sample_rate: u32) -> BTreeSet<AudioClipTransformKey> {
        let mut keys = BTreeSet::new();
        for schedule in self.audio_clips.values() {
            schedule.collect_transform_keys(sample_rate, &mut keys);
        }
        keys
    }

    /// ⭐ **按素材哈希注入 PCM**（任务单 `#135`；控制线程，允许分配）。
    pub fn with_audio_asset(
        mut self,
        asset: &AssetHash,
        pcm: AudioPcm,
    ) -> Result<Self, AudioClipError> {
        self.attach_audio_asset(asset, pcm)?;
        Ok(self)
    }

    /// 零全树扫描的混音标量增量投影（#4 / #14）：
    /// 调用方已通过 `CommitGraph` 确认本次过渡仅变更了 `changed_tracks` 的混音标量
    /// （`volume_db` / `pan` / `mute` / `solo` / `solo_safe` / `invert_polarity`）时，
    /// 跳过对 `clip_pool`（上万音符）和设备链的深比较，直接原地更新受影响轨道的 `TrackParams`、
    /// SIP 可闻表、主总线与总线段增益以及受影响轨的 `NoteSchedule`/`AudioClipSchedule` 增益，
    /// 与全量 `from_project_with_ir` 逐位等价。
    #[must_use]
    pub fn apply_mixer_scalar_update(
        &self,
        next: &YebanProjectV1,
        changed_tracks: &[EntityId],
        revision: u64,
    ) -> Option<Self> {
        if self.tracks.len() != next.tracks.len() || self.master != next.master_bus_track_id {
            return None;
        }
        for track_id in changed_tracks {
            if !self.tracks.contains_key(track_id) || !next.tracks.contains_key(track_id) {
                return None;
            }
        }
        let mut updated = self.clone().with_revision(revision);
        if changed_tracks.is_empty() {
            return Some(updated);
        }
        updated.apply_mixer_scalars_in_place(self, next, changed_tracks, &[])?;
        Some(updated)
    }

    fn apply_mixer_scalars_in_place(
        &mut self,
        prev_snapshot: &Self,
        next: &YebanProjectV1,
        mixer_dirty_tracks: &[EntityId],
        skip_schedule_tracks: &[EntityId],
    ) -> Option<()> {
        let macro_overrides = compute_macro_overrides(next);
        for track_id in mixer_dirty_tracks {
            let next_track = next.tracks.get(track_id)?;
            let latency = self
                .tracks
                .get(track_id)
                .map_or(0, TrackParams::latency_samples);
            let mut tp = TrackParams::from_track(next_track, latency);
            if let Some(&vol) = macro_overrides.track_volume_db.get(track_id) {
                tp.volume_db = vol;
            }
            if let Some(&pan) = macro_overrides.track_pan.get(track_id) {
                tp.pan = pan;
            }
            self.tracks.insert(*track_id, tp);
        }
        self.audible_tracks =
            crate::routing::resolve_solo_audibility(&self.tracks, self.master, &self.routing);
        self.master_gain = self.tracks.get(&self.master).map_or(1.0, |params| {
            if params.is_muted() {
                0.0
            } else {
                crate::synth::track_gain(params.volume_db())
            }
        });
        let (master_pan_left, master_pan_right) =
            master_pan_of(&self.tracks, self.master, self.pan_law);
        self.master_pan_left = master_pan_left;
        self.master_pan_right = master_pan_right;
        self.bus_outputs = bus_output_stages(
            &self.tracks,
            &self.audible_tracks,
            &self.routing,
            self.pan_law,
        );
        for (track_id, next_track) in &next.tracks {
            if skip_schedule_tracks.contains(track_id) {
                continue;
            }
            let audible = self
                .audible_tracks
                .get(track_id)
                .copied()
                .unwrap_or(!next_track.mute);
            let sched_gain = if !next_track.mute {
                crate::synth::track_gain(next_track.volume_db)
            } else {
                0.0
            };
            let new_gain = if audible {
                crate::synth::track_gain(next_track.volume_db)
            } else {
                0.0
            };
            if let Some(sched) = self.schedules.get_mut(track_id)
                && sched.track_gain().to_bits() != sched_gain.to_bits()
            {
                sched.set_track_gain(sched_gain);
            }
            if let Some(parts) = self.lane_schedules.get_mut(track_id) {
                for part in parts {
                    if part.track_gain().to_bits() != sched_gain.to_bits() {
                        part.set_track_gain(sched_gain);
                    }
                }
            }
            if let Some(audio_sched) = self.audio_clips.get_mut(track_id) {
                let prev_audible = prev_snapshot
                    .audible_tracks
                    .get(track_id)
                    .copied()
                    .unwrap_or_else(|| {
                        prev_snapshot
                            .tracks
                            .get(track_id)
                            .is_some_and(|tp| !tp.is_muted())
                    });
                if prev_audible != audible || mixer_dirty_tracks.contains(track_id) {
                    audio_sched.set_track_gain_scale(new_gain);
                }
            }
        }
        Some(())
    }

    /// 发布侧域级增量投影（C1 + 混音标量快路径）：
    /// 当两次工程状态仅在轨/主总线混音标量（音量/声相/静音/独奏/极性）或 MIDI 片段内容/摆放或纯界面字段变化
    /// （拓扑、采样率、速度、路由、设备链、自动化、冻结、音频片段摆放均未变化）时，
    /// 原地增量更新混音表、可闻性、总线段增益与发生 MIDI 变动的单轨 [`NoteSchedule`]，
    /// 复用其余轨道与已武装的 SFZ/音频/插件/冻结状态，跳过全量快照编译与 6 路武装扫描。
    ///
    /// 返回 `None` 表示发生了结构/设备/音频摆放/自动化变更，调用方应走完整重建路径。
    #[must_use]
    pub fn try_incremental_midi_update(
        &self,
        prev: &YebanProjectV1,
        next: &YebanProjectV1,
        revision: u64,
    ) -> Option<Self> {
        if prev.bpm.to_bits() != next.bpm.to_bits()
            || prev.tempo_map != next.tempo_map
            || prev.time_signature != next.time_signature
            || prev.time_signature_map != next.time_signature_map
            || prev.rng_seed != next.rng_seed
            || prev.audio_config != next.audio_config
            || prev.master_bus_track_id != next.master_bus_track_id
            || prev.routing_graph != next.routing_graph
            || prev.scenes != next.scenes
            || prev.transport != next.transport
            || prev.assets != next.assets
            || prev.embedded_samples != next.embedded_samples
            || prev.mod_routes != next.mod_routes
            || prev.tracks.len() != next.tracks.len()
        {
            return None;
        }
        let mut dirty_tracks: Vec<EntityId> = Vec::new();
        let mut mixer_dirty_tracks: Vec<EntityId> = Vec::new();
        for (id, next_track) in &next.tracks {
            let prev_track = prev.tracks.get(id)?;
            if prev_track.kind != next_track.kind
                || prev_track.delay_samples != next_track.delay_samples
                || prev_track.tune_offset_cents.map(f64::to_bits)
                    != next_track.tune_offset_cents.map(f64::to_bits)
                || prev_track.frozen != next_track.frozen
                || prev_track.sampler != next_track.sampler
                || prev_track.devices != next_track.devices
                || prev_track.lane_chains != next_track.lane_chains
                || prev_track.macros != next_track.macros
                || prev_track.automation_lanes != next_track.automation_lanes
            {
                return None;
            }
            if prev_track.volume_db.to_bits() != next_track.volume_db.to_bits()
                || prev_track.pan.to_bits() != next_track.pan.to_bits()
                || prev_track.mute != next_track.mute
                || prev_track.solo != next_track.solo
                || prev_track.solo_safe != next_track.solo_safe
                || prev_track.invert_polarity != next_track.invert_polarity
            {
                mixer_dirty_tracks.push(*id);
            }
            // 冻结轨内容变更必须重烘焙，走全量路径
            let clips_changed = prev_track.clips != next_track.clips
                || next_track.clips.values().any(|placement| {
                    prev.clip_pool.get(&placement.clip_id) != next.clip_pool.get(&placement.clip_id)
                });
            if clips_changed {
                if next_track.frozen.unwrap_or(false) {
                    return None;
                }
                // 若涉及音频片段（旧或新），走全量路径以正确重排 AudioClipSchedule
                let has_audio = prev_track.clips.values().any(|p| {
                    matches!(
                        prev.clip_pool.get(&p.clip_id).map(|e| &e.content),
                        Some(ClipContent::Audio { .. })
                    )
                }) || next_track.clips.values().any(|p| {
                    matches!(
                        next.clip_pool.get(&p.clip_id).map(|e| &e.content),
                        Some(ClipContent::Audio { .. })
                    )
                });
                if has_audio {
                    return None;
                }
                dirty_tracks.push(*id);
            }
        }

        let mut updated = self.clone().with_revision(revision);
        if mixer_dirty_tracks.is_empty() && dirty_tracks.is_empty() {
            return Some(updated);
        }

        if !mixer_dirty_tracks.is_empty() {
            updated.apply_mixer_scalars_in_place(self, next, &mixer_dirty_tracks, &dirty_tracks)?;
        }

        if dirty_tracks.is_empty() {
            return Some(updated);
        }

        let tempo = next.tempo();
        let timebase = crate::synth::TickTimebase::new(&tempo, self.sample_rate);
        let sample_rate_f32 = self.sample_rate as f32;
        for track_id in dirty_tracks {
            let track = next.tracks.get(&track_id)?;
            let audible = !next.track_effective_mute(track_id);
            let (schedule, dropped) = project_single_track_schedule(
                next,
                track,
                &timebase,
                audible,
                sample_rate_f32,
                Some(MAX_NOTES_PER_TRACK),
                project_placement_end_tick(next),
            );
            if let Some(groups) = updated.lane_chains.get(&track_id) {
                updated
                    .lane_schedules
                    .insert(track_id, split_lane_schedule(&schedule, groups));
            }
            updated.schedules.insert(track_id, schedule);
            updated.note_schedule_drops = updated.note_schedule_drops.saturating_add(dropped);
        }
        updated.scheduled_notes = updated.schedules.values().map(NoteSchedule::len).sum();
        Some(updated)
    }

    /// 原地附上**冻结轨的烘焙 PCM**（构造期，允许分配；失败时不消耗快照，无需克隆）。
    pub fn insert_frozen_audio(
        &mut self,
        track: EntityId,
        audio: FrozenAudio,
    ) -> Result<(), FrozenAudioError> {
        if audio.sample_rate() != self.sample_rate {
            return Err(FrozenAudioError::SampleRateMismatch {
                pcm_rate: audio.sample_rate(),
                snapshot_rate: self.sample_rate,
            });
        }
        if !self.tracks.get(&track).is_some_and(TrackParams::is_frozen) {
            return Err(FrozenAudioError::TrackNotFrozen { track });
        }
        self.frozen_audio.insert(track, audio);
        Ok(())
    }

    /// 附上**冻结轨的烘焙 PCM**（T-FIX-2005088，冻结 S2；构造期，允许分配）。
    pub fn with_frozen_audio(
        mut self,
        track: EntityId,
        audio: FrozenAudio,
    ) -> Result<Self, FrozenAudioError> {
        self.insert_frozen_audio(track, audio)?;
        Ok(self)
    }

    /// 某轨的冻结烘焙 PCM（`None` = 未冻结或未烘焙 ⇒ 实时侧走原声源）。
    #[must_use]
    pub fn frozen_audio(&self, track: &EntityId) -> Option<&FrozenAudio> {
        self.frozen_audio.get(track)
    }

    /// 覆盖工程速度（**投影自 `YebanProjectV1::bpm`**；低层构造默认 120 BPM）。
    #[must_use]
    pub const fn with_bpm(mut self, bpm: f64) -> Self {
        self.bpm = bpm;
        self
    }

    /// 附上工程的**速度图投影**（`TempoMap` ⇒ 实时可消费的整数速度点）。
    #[must_use]
    pub fn with_tempo(mut self, tempo: &TempoMap) -> Self {
        self.bpm = tempo.base_bpm();
        if tempo.is_constant() {
            self.tempo_points = None;
            return self;
        }
        let sample_rate = self.sample_rate;
        let mut points = Vec::with_capacity(tempo.points().count() + 1);
        points.push(TempoPoint::from_bpm(0, tempo.base_bpm(), 0));
        points.extend(tempo.points().map(|(tick, bpm)| {
            let frame = tempo
                .frames_at_tick(tick, yeban_model::PPQ, sample_rate)
                .unwrap_or(0);
            TempoPoint::from_bpm(tick, bpm, frame)
        }));
        self.tempo_points = Some(Arc::from(points.into_boxed_slice()));
        self
    }

    /// 附上**节拍器计划**（**投影自 `transport.metronome_enabled` 与 `time_signature`**）。
    #[must_use]
    pub fn with_metronome(mut self, metronome: Option<MetronomePlan>) -> Self {
        self.metronome = metronome;
        self
    }

    /// 改写快照修订号（内容变了 ⇒ 修订号必须变）。
    #[must_use]
    pub const fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    fn with_bar_grid(mut self, bar_grid: Option<Arc<yeban_model::BarGrid>>) -> Self {
        self.bar_grid = bar_grid;
        self
    }

    /// 预建的逐小节拍号网格，供量化路径借用。
    #[must_use]
    pub fn bar_grid(&self) -> Option<&yeban_model::BarGrid> {
        self.bar_grid.as_deref()
    }

    /// 节拍器计划：`None` = 本快照关闭（`transport.metronome_enabled = false`）。
    #[must_use]
    pub const fn metronome(&self) -> Option<&MetronomePlan> {
        match &self.metronome {
            Some(plan) => Some(plan),
            None => None,
        }
    }

    /// 本快照是否开启节拍器（`transport.metronome_enabled` 的投影）。
    #[must_use]
    pub const fn metronome_enabled(&self) -> bool {
        self.metronome.is_some()
    }

    /// 模型层提交版本号。
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// 采样率 (Hz)——来自 `audio_config.sample_rate`，本 crate 不再另立事实源。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 工程速度（BPM）——`YebanProjectV1::bpm` 的投影 [MODEL-AST-002]。
    #[must_use]
    pub const fn bpm(&self) -> f64 {
        self.bpm
    }

    /// ⭐ 实时速度点切片（`None` = 空速度图，恒定 BPM）。
    #[must_use]
    pub fn tempo_points(&self) -> Option<&[TempoPoint]> {
        self.tempo_points.as_deref()
    }

    /// 渲染量子帧数（[ARCH-DET-001] 的 L1 固定块长，默认 128）。
    #[must_use]
    pub const fn block_frames(&self) -> usize {
        self.block_frames
    }

    /// 输出通道数。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 主总线节点身份。
    #[must_use]
    pub const fn master(&self) -> EntityId {
        self.master
    }

    /// 音轨参数表（`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<EntityId, TrackParams> {
        &self.tracks
    }

    /// 单轨参数。
    #[must_use]
    pub fn track(&self, id: &EntityId) -> Option<&TrackParams> {
        self.tracks.get(id)
    }

    /// 全部音轨的音符调度表（`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn schedules(&self) -> &BTreeMap<EntityId, NoteSchedule> {
        &self.schedules
    }

    /// 单轨的音符调度表（没有该轨时为 `None`）。
    #[must_use]
    pub fn schedule(&self, id: &EntityId) -> Option<&NoteSchedule> {
        self.schedules.get(id)
    }

    /// ⭐ 全部带 lane 组的轨道（期 5；`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn lane_chains(&self) -> &BTreeMap<EntityId, Vec<LaneGroupParams>> {
        &self.lane_chains
    }

    /// ⭐ 单轨的 lane 组表（没有该轨时为 `None` ⇒ 实时侧走单路渲染）。
    #[must_use]
    pub fn lane_groups(&self, id: &EntityId) -> Option<&[LaneGroupParams]> {
        self.lane_chains.get(id).map(Vec::as_slice)
    }

    /// ⭐ 单轨的 lane 分调度表（逐组在前、余量最后，与 [`Self::lane_groups`]
    #[must_use]
    pub fn lane_schedules(&self, id: &EntityId) -> Option<&[NoteSchedule]> {
        self.lane_schedules.get(id).map(Vec::as_slice)
    }

    /// ⭐ 单轨的 lane **余量**调度表（分表最后一张）；没有 lane 组时为 `None`。
    #[must_use]
    pub fn lane_remainder_schedule(&self, id: &EntityId) -> Option<&NoteSchedule> {
        self.lane_schedules.get(id).and_then(|parts| parts.last())
    }

    /// ⭐ 全部组分调度表：`((轨, 组首键), &分表)`，按轨序、组序展开（期 5；
    pub fn lane_group_schedules(
        &self,
    ) -> impl Iterator<Item = ((EntityId, u8), &NoteSchedule)> + '_ {
        self.lane_chains.iter().flat_map(|(track, groups)| {
            let parts = self.lane_schedules.get(track);
            groups.iter().enumerate().filter_map(move |(index, group)| {
                parts
                    .and_then(|parts| parts.get(index))
                    .map(|schedule| ((*track, group.first_key()), schedule))
            })
        })
    }

    /// 全部音轨的**音色参数**（`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn tones(&self) -> &BTreeMap<EntityId, ToneParams> {
        &self.tones
    }

    /// 单轨的音色参数（没有该轨时为 `None` ⇒ 实时侧按旁通处理）。
    #[must_use]
    pub fn tone(&self, id: &EntityId) -> Option<&ToneParams> {
        self.tones.get(id)
    }

    /// 全部音轨的**插入链**（只含**非空**的链；`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn inserts(&self) -> &BTreeMap<EntityId, InsertParams> {
        &self.inserts
    }

    /// 单轨的插入链（没有该轨时为 `None` ⇒ 实时侧整段跳过）。
    #[must_use]
    pub fn insert_params(&self, id: &EntityId) -> Option<&InsertParams> {
        self.inserts.get(id)
    }

    /// ⭐ **装载回执**：超过插入池轨槽容量（[`crate::rt::PDC_SLOTS`]）而无法武装的
    #[must_use]
    pub fn insert_capacity_drops(&self) -> Vec<InsertCapacityDrop> {
        let capacity = crate::rt::PDC_SLOTS;
        let mut reverb_slot = 0usize;
        let mut convolution_slot = 0usize;
        let mut drops = Vec::new();
        for (id, insert) in &self.inserts {
            if *id == self.master {
                continue;
            }
            for _ in insert.reverb() {
                reverb_slot += 1;
                if reverb_slot > capacity {
                    drops.push(InsertCapacityDrop {
                        revision: self.revision,
                        track: *id,
                        stage: InsertCapacityStage::Reverb,
                        slot: reverb_slot,
                        capacity,
                    });
                }
            }
            for _ in insert.convolution() {
                convolution_slot += 1;
                if convolution_slot > capacity {
                    drops.push(InsertCapacityDrop {
                        revision: self.revision,
                        track: *id,
                        stage: InsertCapacityStage::Convolution,
                        slot: convolution_slot,
                        capacity,
                    });
                }
            }
        }
        drops
    }

    /// 全部音轨的**鼓机音源**（只含**识别出鼓机**的轨道；`BTreeMap` ⇒ 迭代顺序确定
    #[must_use]
    pub const fn drums(&self) -> &BTreeMap<EntityId, DrumsParams> {
        &self.drums
    }

    /// 单轨的鼓机音源（没有该轨时为 `None` ⇒ 实时侧照旧走复音合成器）。
    #[must_use]
    pub fn drum_params(&self, id: &EntityId) -> Option<&DrumsParams> {
        self.drums.get(id)
    }

    /// ⭐ 全部音轨的 **SFZ 音源**（`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn sfz(&self) -> &BTreeMap<EntityId, SfzPlan> {
        &self.sfz
    }

    /// ⭐ 单轨的 SFZ 音源（没有该轨时为 `None` ⇒ 实时侧照旧：鼓机优先，否则复音）。
    #[must_use]
    pub fn sfz_plan(&self, id: &EntityId) -> Option<&SfzPlan> {
        self.sfz.get(id)
    }

    /// ⭐ 全部轨道的**音频片段摆放表**（只含非空轨；`BTreeMap` ⇒ 顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn audio_clips(&self) -> &BTreeMap<EntityId, AudioClipSchedule> {
        &self.audio_clips
    }

    /// ⭐ 单轨的音频片段摆放表（没有该轨的音频摆放时为 `None` ⇒ 实时侧整段跳过）。
    #[must_use]
    pub fn audio_clip_schedule(&self, id: &EntityId) -> Option<&AudioClipSchedule> {
        self.audio_clips.get(id)
    }

    /// ⭐ 全快照的音频 **span 条数**（诊断/判据用）。
    #[must_use]
    pub fn audio_spans(&self) -> usize {
        self.audio_clips.values().map(AudioClipSchedule::len).sum()
    }

    /// ⭐ 全快照因单轨音频 span 上限而**未物化**的 span 数（T-FIX-247）。
    #[must_use]
    pub fn audio_span_drops(&self) -> usize {
        self.audio_clips
            .values()
            .map(AudioClipSchedule::dropped_spans)
            .sum()
    }

    /// ⭐ 全快照的音频**摆放数**（`#249`；⛔ 不随循环展开增长）。
    #[must_use]
    pub fn audio_placements(&self) -> usize {
        self.audio_clips
            .values()
            .map(AudioClipSchedule::placements)
            .sum()
    }

    /// ⭐ 全快照里**已注入 PCM** 的音频 span 条数。
    #[must_use]
    pub fn audio_pcm_spans(&self) -> usize {
        self.audio_clips
            .values()
            .map(AudioClipSchedule::pcm_spans)
            .sum()
    }

    /// ⭐ 全部音轨的 **SFZ 待摊平项**（只带路径；`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    #[must_use]
    pub const fn sfz_pending(&self) -> &BTreeMap<EntityId, PendingSfz> {
        &self.sfz_pending
    }

    /// ⭐ 单轨的 SFZ 待摊平项（`None` = 这条轨**没有** SFZ 绑定**或**它已经摊平了
    #[must_use]
    pub fn pending_sfz(&self, id: &EntityId) -> Option<&PendingSfz> {
        self.sfz_pending.get(id)
    }

    /// 声相衰减律（`audio_config.pan_law` 的投影）。
    #[must_use]
    pub const fn pan_law(&self) -> PanLaw {
        self.pan_law
    }

    /// 主总线**线性推子**（构造期由 `master` 那条 [`TrackParams::volume_db`] 算出；
    #[must_use]
    pub const fn master_gain(&self) -> f32 {
        self.master_gain
    }

    /// 主总线**输出级声相**的左声道线性增益（任务单 `#299`；构造期
    #[must_use]
    pub const fn master_pan_left(&self) -> f32 {
        self.master_pan_left
    }

    /// 主总线**输出级声相**的右声道线性增益（见 [`Self::master_pan_left`]）。
    #[must_use]
    pub const fn master_pan_right(&self) -> f32 {
        self.master_pan_right
    }

    /// ⭐ 第 `slot` 条总线节点的输出级（**与 [`Self::routing`] 的 `slots()`
    #[must_use]
    pub fn bus_output_stage(&self, slot: usize) -> Option<&BusOutputStage> {
        self.bus_outputs.get(slot)
    }

    /// 全部总线输出级（与 `routing().slots()` 同长；判据/诊断用）。
    #[must_use]
    pub fn bus_outputs(&self) -> &[BusOutputStage] {
        &self.bus_outputs
    }

    /// 某条非主轨在当前快照路由拓扑下的 SIP 有效可闻性（含 Bus 上下游独奏穿透）。
    #[must_use]
    pub fn is_track_audible(&self, track: &EntityId) -> bool {
        self.audible_tracks.get(track).copied().unwrap_or(false)
    }

    /// 本快照已调度的音符总条数。
    #[must_use]
    pub const fn scheduled_notes(&self) -> usize {
        self.scheduled_notes
    }

    /// 构造调度表时因容量上限丢弃的音符条数。
    #[must_use]
    pub const fn note_schedule_drops(&self) -> u64 {
        self.note_schedule_drops
    }

    /// PDC 计划（拓扑序 + 每节点补偿延迟）。
    #[must_use]
    pub const fn pdc(&self) -> &PdcPlan {
        &self.pdc
    }

    /// ⭐ 实时路由计划（任务单 `#154`）：`routing_graph` 的边 → 每节点的去向往哪、乘多少。
    #[must_use]
    pub const fn routing(&self) -> &RoutingPlan {
        &self.routing
    }

    /// 模型层 `BlockSize` 枚举是否与本快照的块长一致（L1 契约自检）。
    #[must_use]
    pub fn block_size_matches_enum(&self) -> bool {
        BlockSize::from_frames(self.block_frames as u32)
            .map(|size| size.frames() as usize == self.block_frames)
            .unwrap_or(false)
    }
}

/// [MUST-GATE-012] 的**释放线程**观测点：本快照的最后一个强引用被丢掉时记一次账。
impl Drop for EngineSnapshot {
    fn drop(&mut self) {
        release_probe::note_release();
    }
}

/// ⭐ **延音踏板控制器号**（MIDI 1.0：CC 64，`Damper Pedal / Sustain`）。
pub const SUSTAIN_PEDAL_CC: u8 = 64;

/// ⭐ **踏板通断阈值**（MIDI 1.0：`0..=63` = 抬起，`64..=127` = 踩下）。
pub const SUSTAIN_PEDAL_ON_THRESHOLD: f32 = 64.0;

/// 取一条轨的延音踏板泳道（`MidiCc{64}`），**读通且有点的才算**。
/// 把轨上全部启用的 CC64 延音踏板泳道编译为查询结构。
/// 多条并发泳道按所有节拍点取逐点最大值，并标记 `step: true` 保持阶梯语义
/// （避免污染 `yeban_model::CurveType`）。
fn sustain_pedal_compiled(track: &TrackV3) -> Option<CompiledSustainPedal> {
    let lanes: Vec<&AutomationLane> = track
        .automation_lanes
        .values()
        .filter(|lane| {
            matches!(
                lane.target,
                AutomationTarget::MidiCc {
                    controller: SUSTAIN_PEDAL_CC,
                    ..
                }
            )
        })
        .filter(|lane| lane.read_enabled && !lane.points.is_empty())
        .collect();
    if lanes.is_empty() {
        return None;
    }
    if lanes.len() == 1 {
        return Some(CompiledSustainPedal::from_lane(lanes[0]));
    }
    let mut ticks: BTreeSet<u64> = BTreeSet::new();
    for lane in &lanes {
        ticks.extend(lane.points.values().map(|point| point.tick));
    }
    let mut compiled: Vec<yeban_model::CompiledAutomationLane> = lanes
        .iter()
        .map(|lane| yeban_model::CompiledAutomationLane::from_lane(lane))
        .collect();
    let mut knots = Vec::with_capacity(ticks.len());
    for tick in ticks {
        let value = compiled
            .iter_mut()
            .filter_map(|lane| lane.value_at(tick))
            .fold(f32::NEG_INFINITY, f32::max);
        knots.push((tick, value, CurveType::Linear, true));
    }
    Some(CompiledSustainPedal { knots })
}

/// 预编译的延音踏板查询结构：每轨编译一次，逐音符 `O(log P)` 零分配查询。
///
/// 修复 `ISS-MXW12BNC-B0C81B`（首事件前默认为抬起 0.0，绝不向后钳位复活已结束音符）
/// 与 `ISS-MXW12AUO-F870C6`（未抬起踏板保持至全工程/摆放/CC64 尾端）。
struct CompiledSustainPedal {
    /// `(tick, value, curve, step)`；`step == true` 表示多泳道合并后的阶梯保持语义。
    knots: Vec<(u64, f32, CurveType, bool)>,
}

impl CompiledSustainPedal {
    fn from_lane(lane: &AutomationLane) -> Self {
        let knots = lane
            .points_in_tick_order()
            .into_iter()
            .map(|p| (p.tick, p.value, p.curve, false))
            .collect();
        Self { knots }
    }

    fn value_at(&self, tick: u64) -> Option<f32> {
        // 首条 CC64 事件之前默认踏板未踩下（0.0），绝不向前回钳到 first_value。
        if self.knots.is_empty() || tick < self.knots[0].0 {
            return None;
        }
        let idx = self.knots.partition_point(|&(t, _, _, _)| t <= tick);
        let (t0, v0, curve0, step0) = self.knots[idx - 1];
        if idx >= self.knots.len() || tick == t0 {
            return Some(v0);
        }
        if step0 {
            return Some(v0);
        }
        let (t1, v1, _, _) = self.knots[idx];
        match curve0 {
            CurveType::Linear
            | CurveType::Exponential
            | CurveType::Logarithmic
            | CurveType::SCurve
            | CurveType::Hold
            | CurveType::Step => {
                let span = t1.saturating_sub(t0) as f64;
                if span <= 0.0 {
                    Some(v0)
                } else {
                    let frac = (tick.saturating_sub(t0) as f64 / span).clamp(0.0, 1.0) as f32;
                    let eased = curve0.ease(frac);
                    Some((f64::from(v0) + f64::from(eased) * f64::from(v1 - v0)) as f32)
                }
            }
        }
    }

    fn hold_end_tick(&self, note_end_tick: u64, hold_ceiling_tick: u64) -> u64 {
        let Some(value) = self.value_at(note_end_tick) else {
            return note_end_tick;
        };
        // 两档判定，与实时侧 `quantized >= 64` 及手册登记同一条：
        // 0..=63 判为抬起（含 NaN），没有半踏板深度缩放。
        if value < SUSTAIN_PEDAL_ON_THRESHOLD || value.is_nan() {
            return note_end_tick;
        }
        let first_after = self
            .knots
            .partition_point(|&(t, _, _, _)| t <= note_end_tick);
        let mut prev_tick = note_end_tick;
        let mut prev_val = value;
        let mut prev_step = if first_after > 0 {
            self.knots[first_after - 1].3
        } else {
            true
        };
        let mut release_tick: Option<u64> = None;
        for &(tick1, value1, _curve1, step1) in &self.knots[first_after..] {
            if prev_val >= SUSTAIN_PEDAL_ON_THRESHOLD && value1 < SUSTAIN_PEDAL_ON_THRESHOLD {
                release_tick = Some(if prev_step {
                    tick1
                } else {
                    let span = tick1.saturating_sub(prev_tick) as f64;
                    let frac = f64::from(prev_val - SUSTAIN_PEDAL_ON_THRESHOLD)
                        / f64::from(prev_val - value1);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    {
                        (prev_tick as f64 + frac * span).round() as u64
                    }
                });
                break;
            }
            prev_tick = tick1;
            prev_val = value1;
            prev_step = step1;
        }
        let last_knot_tick = self.knots.last().map_or(0, |&(t, _, _, _)| t);
        let ceiling = hold_ceiling_tick.max(last_knot_tick);
        release_tick.unwrap_or(ceiling).max(note_end_tick)
    }
}

/// ⭐ **延音踏板保持终点**（ADR-0071）：音符在 `note_end_tick` 松键时，CC64 泳道
#[must_use]
pub fn pedal_hold_end_tick(lane: &AutomationLane, note_end_tick: u64, track_end_tick: u64) -> u64 {
    CompiledSustainPedal::from_lane(lane).hold_end_tick(note_end_tick, track_end_tick)
}

/// 全工程未静音摆放的最大尾端 tick（供永不释放的延音踏板兜底保持到曲末）。
fn project_placement_end_tick(project: &YebanProjectV1) -> u64 {
    project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .filter(|placement| project.placement_is_audible(placement))
        .map(|placement| {
            placement
                .start_tick
                .saturating_add(placement.duration_ticks)
        })
        .max()
        .unwrap_or(0)
}

/// 把工程的 MIDI 摆放投影成"每轨一份已调度音符表"[ROAD-M2-005, ROAD-M2-006]。
fn project_schedules(
    project: &YebanProjectV1,
    tempo: &TempoMap,
    max_notes_per_track: Option<usize>,
) -> (BTreeMap<EntityId, NoteSchedule>, u64) {
    let sample_rate = project.audio_config.sample_rate.hz();
    #[allow(clippy::cast_precision_loss)]
    let sample_rate_f32 = sample_rate as f32;
    let timebase = crate::synth::TickTimebase::new(tempo, sample_rate);
    let audible_map = crate::routing::resolve_project_solo_audibility(project);
    let project_end_tick = project_placement_end_tick(project);
    let mut schedules: BTreeMap<EntityId, NoteSchedule> = BTreeMap::new();
    let mut dropped = 0u64;

    for (id, track) in &project.tracks {
        // Keep unmuted tracks' scheduled notes at their fader level so switching
        // monitor solo mode (SIP <-> PFL <-> AFL) at runtime works without rebuild.
        // SIP gating is enforced per-block in `rt::render` via `is_track_audible`.
        let audible = !project.track_effective_mute(*id);
        let _ = audible_map.get(id);
        let (schedule, track_dropped) = project_single_track_schedule(
            project,
            track,
            &timebase,
            audible,
            sample_rate_f32,
            max_notes_per_track,
            project_end_tick,
        );
        dropped = dropped.saturating_add(track_dropped);
        schedules.insert(*id, schedule);
    }

    (schedules, dropped)
}

/// 投影单条音轨的 [`NoteSchedule`]（全量重建与域级增量更新共享同一份语义）。
fn project_single_track_schedule(
    project: &YebanProjectV1,
    track: &yeban_model::TrackV3,
    timebase: &crate::synth::TickTimebase<'_>,
    audible: bool,
    sample_rate_f32: f32,
    max_notes_per_track: Option<usize>,
    project_end_tick: u64,
) -> (NoteSchedule, u64) {
    let note_cap = max_notes_per_track.unwrap_or(usize::MAX);
    let mut dropped = 0u64;
    let gain = if audible {
        crate::synth::track_gain(track.volume_db)
    } else {
        0.0
    };
    static BASE_NOTE_HZ: std::sync::OnceLock<[f32; 128]> = std::sync::OnceLock::new();
    static BASE_VEL_GAIN: std::sync::OnceLock<[f32; 128]> = std::sync::OnceLock::new();
    let base_hz = BASE_NOTE_HZ.get_or_init(|| std::array::from_fn(|p| note_to_hz(p as f32)));
    let base_vel = BASE_VEL_GAIN
        .get_or_init(|| std::array::from_fn(|v| velocity_gain(u8::try_from(v).unwrap_or(127))));

    let tune_cents = track.tune_offset_cents.unwrap_or(0.0) as f32;
    let tune_ratio = tune_ratio_from_cents(tune_cents);
    let estimated_notes: usize = track
        .clips
        .values()
        .filter(|placement| project.placement_is_audible(placement))
        .filter_map(|placement| project.clip_pool.get(&placement.clip_id))
        .filter_map(|entry| entry.content.notes())
        .map(BTreeMap::len)
        .sum();
    let mut notes: Vec<ScheduledNote> = Vec::with_capacity(estimated_notes.min(note_cap));
    let mut pedal_extended: Vec<bool> = Vec::with_capacity(estimated_notes.min(note_cap));
    let mut pitch_shapes: Vec<PitchShape> = Vec::new();
    let pedal_lane = sustain_pedal_compiled(track);
    let track_end_tick = if pedal_lane.is_some() {
        track
            .clips
            .values()
            .filter(|placement| project.placement_is_audible(placement))
            .map(|placement| {
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks)
            })
            .max()
            .unwrap_or(0)
            .max(project_end_tick)
    } else {
        0
    };

    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            continue;
        };
        let ClipContent::Midi { notes: pool } = &entry.content else {
            continue;
        };
        let placement_start = i128::from(placement.start_tick);
        let placement_end = placement_start + i128::from(placement.duration_ticks);

        for note in pool.values() {
            if !note.triggers(project.rng_seed) {
                continue;
            }
            let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
            let micro = i128::from(note.micro_timing_ticks.unwrap_or(0));
            let anchor_tick =
                u64::try_from(placement_start + i128::from(note.start_tick)).unwrap_or(u64::MAX);
            let base_pitch_shape = project_pitch_shape(note, timebase, anchor_tick);
            let pitch_shape = match &base_pitch_shape {
                #[allow(clippy::cast_possible_truncation)]
                Some(shape) if pitch_shapes.len() < usize::from(NO_PITCH_SHAPE) => {
                    pitch_shapes.push(shape.clone());
                    (pitch_shapes.len() - 1) as u16
                }
                _ => NO_PITCH_SHAPE,
            };

            let remaining = note_cap.saturating_sub(notes.len());
            let detune_cents = note.detune_cents.filter(|c| c.is_finite()).unwrap_or(0.0);
            let detune_ratio = if detune_cents == 0.0 {
                1.0
            } else {
                tune_ratio_from_cents(detune_cents)
            };
            let note_hz = if note.pitch < 128 {
                base_hz[usize::from(note.pitch)] * tune_ratio * detune_ratio
            } else {
                note_to_hz(f32::from(note.pitch)) * tune_ratio * detune_ratio
            };
            let note_gain = if note.velocity < 128 {
                base_vel[usize::from(note.velocity)] * gain
            } else {
                velocity_gain(note.velocity) * gain
            };
            let placement_offset_samples = i64::from(placement.offset_samples.unwrap_or(0));
            let (_, omitted) = placement.for_each_note_copy_limited(
                note.start_tick,
                note.duration_ticks,
                remaining,
                |copy_start, copy_duration| {
                    let step = (copy_duration / ratchet).max(1);
                    let offset = i128::from(copy_start) + micro;
                    let mut first_pulse_start_sample: Option<u64> = None;

                    for pulse in 0..ratchet {
                        #[allow(clippy::cast_possible_wrap)]
                        let raw_start = placement_start + offset + (pulse * step) as i128;
                        if raw_start >= placement_end {
                            continue;
                        }
                        let start_tick = raw_start.max(0).min(i128::from(u64::MAX));
                        let end_tick = (start_tick + i128::from(step)).min(i128::from(u64::MAX));
                        if end_tick <= start_tick {
                            continue;
                        }
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let (start_tick, end_tick) = (start_tick as u64, end_tick as u64);
                        let extended_end_tick = if pulse + 1 == ratchet {
                            pedal_lane.as_ref().map_or(end_tick, |lane| {
                                lane.hold_end_tick(end_tick, track_end_tick)
                            })
                        } else {
                            end_tick
                        };
                        let pedal_held = extended_end_tick > end_tick;
                        let end_tick = extended_end_tick;
                        let (Some(start_sample), Some(end_sample)) =
                            (timebase.sample_at(start_tick), timebase.sample_at(end_tick))
                        else {
                            continue;
                        };
                        if end_sample <= start_sample {
                            continue;
                        }
                        let duration = end_sample.saturating_sub(start_sample);
                        let start_sample = u64::try_from(
                            (i128::from(start_sample) + i128::from(placement_offset_samples))
                                .max(0),
                        )
                        .unwrap_or(u64::MAX);
                        let end_sample = start_sample.saturating_add(duration);
                        if notes.len() >= note_cap {
                            dropped = dropped.saturating_add(1);
                            continue;
                        }
                        let base_sample = *first_pulse_start_sample.get_or_insert(start_sample);
                        let pulse_offset = start_sample.saturating_sub(base_sample);
                        let pulse_pitch_shape = if pulse_offset > 0
                            && let Some(shape) = &base_pitch_shape
                            && pitch_shapes.len() < usize::from(NO_PITCH_SHAPE)
                        {
                            pitch_shapes.push(shape.with_sample_offset(pulse_offset));
                            (pitch_shapes.len() - 1) as u16
                        } else {
                            pitch_shape
                        };
                        notes.push(
                            ScheduledNote::new(
                                start_sample,
                                end_sample,
                                note.pitch,
                                note.velocity,
                                note_hz,
                                note_gain,
                                sample_rate_f32,
                            )
                            .with_pitch_shape(pulse_pitch_shape)
                            .with_detune_cents(detune_cents),
                        );
                        pedal_extended.push(pedal_held);
                    }
                },
            );
            dropped = dropped.saturating_add(omitted.saturating_mul(ratchet));
        }
    }

    let mut tagged: Vec<(ScheduledNote, bool)> = notes.into_iter().zip(pedal_extended).collect();
    if tagged.len() > 1
        && !tagged.windows(2).all(|w| {
            (w[0].0.start_sample(), w[0].0.pitch(), w[0].0.end_sample())
                <= (w[1].0.start_sample(), w[1].0.pitch(), w[1].0.end_sample())
        })
    {
        tagged.sort_by_key(|(note, _)| (note.start_sample(), note.pitch(), note.end_sample()));
    }
    let mut notes: Vec<ScheduledNote> = tagged.iter().map(|&(note, _)| note).collect();
    let flags: Vec<bool> = tagged.iter().map(|&(_, flag)| flag).collect();
    damp_pedal_retriggers(&mut notes, &flags);
    let schedule = NoteSchedule::from_sorted(notes)
        .with_track_gain(gain)
        .with_tune_cents(tune_cents)
        .with_pitch_shapes(pitch_shapes);
    (schedule, dropped)
}

/// 延音踏板下同音重触发：制音旧的踏板延长声部，避免 N 次重触发叠声失控。
/// `notes` 必须已按 `(start_sample, pitch, end_sample)` 排序；`pedal_extended[i]`
/// 表示第 i 个音符的终点曾被 CC64 踏板延长（原始 note-off 早于新触发）。
fn damp_pedal_retriggers(notes: &mut [ScheduledNote], pedal_extended: &[bool]) {
    let mut active_by_pitch: Vec<Vec<usize>> = vec![Vec::new(); 128];
    for index in 0..notes.len() {
        let start = notes[index].start_sample();
        let pitch = usize::from(notes[index].pitch());
        let Some(active) = active_by_pitch.get_mut(pitch) else {
            continue;
        };
        active.retain(|&previous| notes[previous].end_sample() > start);
        for &previous in active.iter() {
            if pedal_extended.get(previous).copied().unwrap_or(false)
                && notes[previous].start_sample() < start
                && notes[previous].end_sample() > start
            {
                notes[previous].truncate_end_sample(start);
            }
        }
        active.push(index);
    }
}

/// ⭐ 把一个音符的**弯音曲线 ＋ 滑音**投影成 [`PitchShape`]（`#311b`，构造期一次）。
fn project_pitch_shape(
    note: &MidiNote,
    timebase: &crate::synth::TickTimebase<'_>,
    anchor_tick: u64,
) -> Option<PitchShape> {
    if note.pitch_bend_curve.is_empty() && note.slide.is_none() {
        return None;
    }
    let mut bend = Vec::with_capacity(note.pitch_bend_curve.len());
    for &(tick, cents) in &note.pitch_bend_curve {
        bend.push(BendPoint::new(
            timebase.local_sample(anchor_tick, tick)?,
            f32::from(cents),
        ));
    }
    let slide = match &note.slide {
        None => None,
        Some(slide) => Some(SlideSpan::new(
            timebase.local_sample(anchor_tick, slide.duration_ticks)?,
            (f32::from(slide.target_pitch) - f32::from(note.pitch)) * 100.0,
            slide.curve,
        )),
    };
    Some(PitchShape::new(bend, slide))
}

/// 饱和自增（**不回绕**）：到 `u64::MAX` 就停住，返回新值。
fn saturating_bump(counter: &AtomicU64, delta: u64) -> u64 {
    if delta == 0 {
        return counter.load(Ordering::Acquire);
    }
    let mut current = counter.load(Ordering::Acquire);
    loop {
        let next = current.saturating_add(delta);
        match counter.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(observed) => current = observed,
        }
    }
}

/// 退役队列的**跨线程记账**：控制线程写（`drain`），音频线程与任意读者只读。
#[derive(Debug)]
pub struct RetireAccounting {
    /// **释放归属线程**：创建退役队列的那个线程（控制线程 = 60Hz 排空循环所在线程）。
    owner_thread: ThreadId,
    /// 累计**成功入队**的条数（音频线程一次 `fetch_add`；只增不减）。
    pushed: AtomicU64,
    /// 累计**真正出队并 `Drop`** 的条数（控制线程饱和加法；只增不减）。
    drained: AtomicU64,
    drain_calls: AtomicU64,
    foreign_drains: AtomicU64,
    release_thread_is_owner: AtomicBool,
}

impl RetireAccounting {
    fn new(owner_thread: ThreadId) -> Self {
        Self {
            owner_thread,
            pushed: AtomicU64::new(0),
            drained: AtomicU64::new(0),
            drain_calls: AtomicU64::new(0),
            foreign_drains: AtomicU64::new(0),
            release_thread_is_owner: AtomicBool::new(true),
        }
    }

    /// 队列当前占用的跨线程镜像 = **成功入队数 − 已出队数**（控制线程上请用精确读
    #[must_use]
    pub fn pending(&self) -> u64 {
        self.pushed
            .load(Ordering::Acquire)
            .saturating_sub(self.drained.load(Ordering::Acquire))
    }

    /// 累计**成功入队**的旧快照条数（只增不减；[`pending`](Self::pending) 的被减数）。
    #[must_use]
    pub fn pushed(&self) -> u64 {
        self.pushed.load(Ordering::Acquire)
    }

    /// 累计真正出队并 `Drop` 的旧快照条数。
    #[must_use]
    pub fn drained(&self) -> u64 {
        self.drained.load(Ordering::Acquire)
    }

    /// 累计**非空** `drain` 调用次数（结构性判据：60Hz 排空循环真的在跑）。
    #[must_use]
    pub fn drain_calls(&self) -> u64 {
        self.drain_calls.load(Ordering::Acquire)
    }

    /// 在**释放归属线程之外**发生的非空 `drain` 次数（`> 0` = 释放没有集中在一个线程）。
    #[must_use]
    pub fn foreign_drains(&self) -> u64 {
        self.foreign_drains.load(Ordering::Acquire)
    }

    /// 首个执行释放的线程是否就是**释放归属线程**（[`Self::owner_thread`]）。
    #[must_use]
    pub fn release_thread_is_owner(&self) -> bool {
        self.release_thread_is_owner.load(Ordering::Acquire)
    }

    /// 释放归属线程（退役队列的创建线程）。
    #[must_use]
    pub fn owner_thread(&self) -> ThreadId {
        self.owner_thread
    }

    /// 音频线程侧：一次成功的 `push` ⇒ **成功入队数 +1**（单次原子 RMW，无锁无分配）。
    fn note_push(&self) {
        self.pushed.fetch_add(1, Ordering::Release);
    }

    /// 控制线程侧：一次非空 `drain` 的完整记账（**唯一写者**）。
    fn note_drain(&self, taken: usize) {
        saturating_bump(&self.drain_calls, 1);
        saturating_bump(&self.drained, taken as u64);
    }

    /// 控制线程侧：钉住**首个**释放线程的归属（只可能 `true → false`）。
    fn note_release_thread(&self, is_owner: bool) {
        if !is_owner {
            self.release_thread_is_owner.store(false, Ordering::Release);
        }
    }

    /// 控制线程侧：一次来自"非首个释放线程"的非空 `drain`。
    fn note_foreign_drain(&self) {
        saturating_bump(&self.foreign_drains, 1);
    }
}

/// 退役队列的**生产端**（音频线程持有）。
pub struct RetireProducer {
    inner: rtrb::Producer<Arc<EngineSnapshot>>,
    accounting: Arc<RetireAccounting>,
}

impl RetireProducer {
    /// 把旧快照推进退役队列；队列满时把值**原样退回**（调用方据此寄存到 `stash`）。
    pub fn push(
        &mut self,
        snapshot: Arc<EngineSnapshot>,
    ) -> Result<(), rtrb::PushError<Arc<EngineSnapshot>>> {
        let result = self.inner.push(snapshot);
        if result.is_ok() {
            self.accounting.note_push();
        }
        result
    }

    /// 与 [`RetireQueue`] 共享的跨线程记账（只读）。
    #[must_use]
    pub fn accounting(&self) -> &Arc<RetireAccounting> {
        &self.accounting
    }
}

impl core::fmt::Debug for RetireProducer {
    /// 手写 `Debug`：`rtrb::Producer` 的可调试性不构成本模块的契约，这里只暴露记账句柄。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("RetireProducer")
            .field("accounting", &self.accounting)
            .finish_non_exhaustive()
    }
}

/// 退役回收队列的消费端（**主线程**持有）。
#[derive(Debug)]
pub struct RetireQueue {
    consumer: rtrb::Consumer<Arc<EngineSnapshot>>,
    accounting: Arc<RetireAccounting>,
    /// **释放线程**：第一次真正出队（`take > 0`）的线程。`None` = 还没回收过。
    release_thread: Option<ThreadId>,
}

impl RetireQueue {
    /// 当前排队待回收的条数（**控制线程上的精确读**；跨线程镜像见
    #[must_use]
    pub fn pending(&self) -> usize {
        self.consumer.slots()
    }

    /// 累计已回收（Drop）的快照数。
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.accounting.drained()
    }

    /// 累计非空 `drain` 调用次数。
    #[must_use]
    pub fn drain_calls(&self) -> u64 {
        self.accounting.drain_calls()
    }

    /// 实际执行过释放的**线程**（首次非空 `drain` 的线程）。`None` = 从未真正回收。
    #[must_use]
    pub fn release_thread(&self) -> Option<ThreadId> {
        self.release_thread
    }

    /// 首个执行释放的线程是否就是**创建本队列的那个线程**（释放归属线程）。
    #[must_use]
    pub fn release_thread_is_main(&self) -> bool {
        self.accounting.release_thread_is_owner()
    }

    /// 在 [`release_thread`](Self::release_thread) 之外的线程上发生的非空 `drain` 次数。
    #[must_use]
    pub fn foreign_drains(&self) -> u64 {
        self.accounting.foreign_drains()
    }

    /// 与 [`RetireProducer`] 共享的跨线程记账（只读）。
    #[must_use]
    pub fn accounting(&self) -> &Arc<RetireAccounting> {
        &self.accounting
    }

    /// 一次性出队至多 `max` 条并 **Drop**，返回实际回收条数。
    pub fn drain(&mut self, max: usize) -> usize {
        let available = self.consumer.slots();
        let take = available.min(max);
        if take == 0 {
            return 0;
        }
        let here = std::thread::current().id();
        match self.release_thread {
            None => {
                self.release_thread = Some(here);
                self.accounting
                    .note_release_thread(here == self.accounting.owner_thread());
            }
            Some(owner) if owner != here => self.accounting.note_foreign_drain(),
            Some(_) => {}
        }
        let chunk = match self.consumer.read_chunk(take) {
            Ok(chunk) => chunk,
            Err(_) => return 0,
        };
        let mut count = 0usize;
        for snapshot in chunk {
            drop(snapshot);
            count += 1;
        }
        self.accounting.note_drain(count);
        count
    }
}

/// 建立退役队列：[`RetireProducer`] 给音频线程，[`RetireQueue`] 给主线程。
#[must_use]
pub fn retire_channel(capacity: usize) -> (RetireProducer, RetireQueue) {
    let (producer, consumer) = rtrb::RingBuffer::<Arc<EngineSnapshot>>::new(capacity.max(1));
    let accounting = Arc::new(RetireAccounting::new(std::thread::current().id()));
    (
        RetireProducer {
            inner: producer,
            accounting: Arc::clone(&accounting),
        },
        RetireQueue {
            consumer,
            accounting,
            release_thread: None,
        },
    )
}

/// 快照原子交换槽的写者侧（Model 线程持有）。
pub struct SnapshotSlot {
    /// 当前快照指针（Release 写 / Acquire 读）。
    ptr: AtomicPtr<EngineSnapshot>,
    /// 当前快照的**锚**：只要槽活着，`ptr` 就永不悬垂。
    anchor: Mutex<Arc<EngineSnapshot>>,
    /// 纪元：每次 publish 后 +1。读者用它证明"我不会再碰被淘汰的快照"。
    epoch: AtomicU64,
    /// 读者已完整结束的最大纪元。
    reader_done: AtomicU64,
    /// 是否存在在册读者。没有读者时待回收项可以立即释放。
    reader_attached: AtomicBool,
    /// 已被 `ptr` 淘汰、但在读者确认之前必须保持存活的强引用。
    pending: Mutex<Vec<(u64, Arc<EngineSnapshot>)>>,
    published: AtomicU64,
    /// 累计由 [`prune`](Self::prune) 释放的写者侧强引用条数（[MUST-GATE-012] 的观测面）。
    pruned: AtomicU64,
}

impl SnapshotSlot {
    /// 用初始快照建立交换槽。
    #[must_use]
    pub fn new(initial: EngineSnapshot) -> Arc<Self> {
        Self::from_arc(Arc::new(initial))
    }

    /// 用既有的快照 `Arc` 建立独立交换槽（避免额外的深拷贝或共享读写状态）。
    #[must_use]
    pub fn from_arc(anchor: Arc<EngineSnapshot>) -> Arc<Self> {
        let raw = Arc::as_ptr(&anchor).cast_mut();
        Arc::new(Self {
            ptr: AtomicPtr::new(raw),
            anchor: Mutex::new(anchor),
            epoch: AtomicU64::new(0),
            reader_done: AtomicU64::new(0),
            reader_attached: AtomicBool::new(false),
            pending: Mutex::new(Vec::new()),
            published: AtomicU64::new(1),
            pruned: AtomicU64::new(0),
        })
    }

    /// 发布一个新快照（**Model 线程**调用）。
    pub fn publish(&self, snapshot: EngineSnapshot) {
        self.publish_arc(Arc::new(snapshot));
    }

    /// 以 `Arc` 形式发布（避免调用方多余的一次 `Arc::new`）。
    pub fn publish_arc(&self, snapshot: Arc<EngineSnapshot>) {
        let new_raw = Arc::as_ptr(&snapshot).cast_mut();
        let mut anchor = lock(&self.anchor);
        let old = std::mem::replace(&mut *anchor, snapshot);
        self.ptr.store(new_raw, Ordering::Release);
        let retired_at = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        lock(&self.pending).push((retired_at, old));
        self.published.fetch_add(1, Ordering::Release);
    }

    /// 当前快照的指针（仅用于诊断/测试；正常读者走 [`SnapshotReader`]）。
    #[must_use]
    pub fn current_ptr(&self) -> *const EngineSnapshot {
        self.ptr.load(Ordering::Acquire)
    }

    /// 当前快照的 `Arc` 克隆（**非实时路径**：它会在写者锁上短暂等待）。
    #[must_use]
    pub fn current(&self) -> Arc<EngineSnapshot> {
        Arc::clone(&lock(&self.anchor))
    }

    /// 纪元计数（每次 publish +1）。
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// 累计 publish 次数。
    #[must_use]
    pub fn published(&self) -> u64 {
        self.published.load(Ordering::Acquire)
    }

    /// 写者侧待回收清单长度（诊断用；不是实时路径）。
    #[must_use]
    pub fn pending_len(&self) -> usize {
        lock(&self.pending).len()
    }

    /// 累计由 [`prune`](Self::prune) 释放的写者侧强引用条数（单调不减，饱和）。
    #[must_use]
    pub fn pruned(&self) -> u64 {
        self.pruned.load(Ordering::Acquire)
    }

    /// 释放所有已被读者确认淘汰的强引用，返回释放条数（**主线程 60Hz** 调用）。
    pub fn prune(&self) -> usize {
        let mut pending = lock(&self.pending);
        let before = pending.len();
        if !self.reader_attached.load(Ordering::Acquire) {
            pending.clear();
            saturating_bump(&self.pruned, before as u64);
            return before;
        }
        let done = self.reader_done.load(Ordering::Acquire);
        pending.retain(|(retired_at, _)| *retired_at > done);
        let released = before - pending.len();
        saturating_bump(&self.pruned, released as u64);
        released
    }
}

/// 快照原子交换槽的读者侧（**cpal 回调线程**持有）。
pub struct SnapshotReader {
    slot: Arc<SnapshotSlot>,
    retire: RetireProducer,
    held: Option<Arc<EngineSnapshot>>,
    /// 当前持有快照的**地址**（不保存裸指针：裸指针 `*const T` 是 `!Send`，
    held_addr: usize,
    /// 退役队列满时的临时寄存位（仍有强引用 ⇒ 不会在音频线程释放）。
    stash: Option<Arc<EngineSnapshot>>,
    local_epoch: u64,
    switches: u64,
    stash_events: u64,
}

/// 槽位已绑定另一个活跃 [`SnapshotReader`]（单读者契约拒绝并发双绑）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReaderAlreadyAttached;

impl std::fmt::Display for ReaderAlreadyAttached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("snapshot slot already has an attached reader")
    }
}

impl std::error::Error for ReaderAlreadyAttached {}

impl SnapshotReader {
    /// 尝试在册化一个读者；若槽位已有活跃读者则返回 `Err(ReaderAlreadyAttached)`。
    pub fn try_attach(
        slot: &Arc<SnapshotSlot>,
        retire: RetireProducer,
    ) -> Result<Self, ReaderAlreadyAttached> {
        slot.reader_attached
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ReaderAlreadyAttached)?;
        slot.reader_done.store(0, Ordering::Release);
        let held = Arc::clone(&lock(&slot.anchor));
        let held_addr = Arc::as_ptr(&held) as usize;
        Ok(Self {
            slot: Arc::clone(slot),
            retire,
            held: Some(held),
            held_addr,
            stash: None,
            local_epoch: 0,
            switches: 0,
            stash_events: 0,
        })
    }

    /// 在册化一个读者。**必须在音频线程启动前调用一次**。
    #[must_use]
    pub fn attach(slot: &Arc<SnapshotSlot>, retire: RetireProducer) -> Self {
        Self::try_attach(slot, retire).expect("snapshot slot already has an attached reader")
    }

    /// 本块开始时调用：必要时切换到最新快照；返回当前快照的只读引用。
    pub fn begin_block(&mut self) -> Option<&Arc<EngineSnapshot>> {
        self.local_epoch = self.slot.epoch.load(Ordering::Acquire);
        self.flush_stash();

        let current = self.slot.ptr.load(Ordering::Acquire);
        let unchanged = current as usize == self.held_addr;
        if !current.is_null() && !unchanged && self.stash.is_none() {
            // SAFETY: `current` 来自 `Arc::as_ptr`（写者 anchor 持有的那个 `Arc`），
            // 且模块文档证明了以下不变式：
            //   1. anchor 始终持有当前快照的强引用 ⇒ 在本次 `begin_block` 期间
            //      `current` 指向的分配一定活着（引用计数 >= 1）；
            //   2. 本块读到的纪元 `e` 之后，写者绝不会把 `current` 判定为"可淘汰"，
            //      因为 `prune` 要求 `reader_done >= retired_at`，而读者要到 `end_block`
            //      才会把 `reader_done` 推到 `e`；
            //   3. 因此 `increment_strong_count` + `from_raw` 是"把已存在的强引用
            //      再复制一份"，与 `Arc::increment_strong_count` 官方文档给出的
            //      `as_ptr` → `increment_strong_count` → `from_raw` 用法完全一致，
            //      不会产生悬垂或二次释放。
            unsafe {
                Arc::increment_strong_count(current);
                let new = Arc::from_raw(current);
                let old = self.held.replace(new);
                self.held_addr = current as usize;
                self.switches = self.switches.saturating_add(1);
                if let Some(old) = old {
                    self.retire_or_stash(old);
                }
            }
        }
        self.held.as_ref()
    }

    /// 本块结束时调用：向写者公布"我已完整结束纪元 `e` 的块"。
    pub fn end_block(&mut self) {
        self.slot
            .reader_done
            .fetch_max(self.local_epoch, Ordering::Release);
    }

    /// 当前持有的快照。
    #[must_use]
    pub fn held(&self) -> Option<&Arc<EngineSnapshot>> {
        self.held.as_ref()
    }

    /// 累计完成的快照切换次数。
    #[must_use]
    pub const fn switches(&self) -> u64 {
        self.switches
    }

    /// 因退役队列满而暂时寄存的次数（> 0 说明主线程 drain 不及时）。
    #[must_use]
    pub const fn stash_events(&self) -> u64 {
        self.stash_events
    }

    /// 与 [`RetireQueue`] 共享的退役队列记账（跨线程只读；[`crate::rt::EngineStats`] 读它）。
    #[must_use]
    pub fn retire_accounting(&self) -> &Arc<RetireAccounting> {
        self.retire.accounting()
    }

    /// 写者侧待回收清单**累计**释放条数（= [`SnapshotSlot::pruned`]）。
    #[must_use]
    pub fn pruned(&self) -> u64 {
        self.slot.pruned()
    }

    /// 把旧快照推进退役队列；队列满则寄存到 `stash`（下次块边界重试）。
    fn retire_or_stash(&mut self, old: Arc<EngineSnapshot>) {
        match self.retire.push(old) {
            Ok(()) => {}
            Err(rtrb::PushError::Full(arc)) => {
                self.stash = Some(arc);
                self.stash_events = self.stash_events.saturating_add(1);
                crate::rt_probe::note_suppressed(crate::rt_probe::RtDiagEvent::SnapshotRetireStash);
            }
        }
    }

    /// 冲刷寄存位（块边界调用，属于实时路径）。
    fn flush_stash(&mut self) {
        if let Some(pending) = self.stash.take() {
            match self.retire.push(pending) {
                Ok(()) => {}
                Err(rtrb::PushError::Full(arc)) => {
                    self.stash = Some(arc);
                }
            }
        }
    }
}

impl Drop for SnapshotReader {
    fn drop(&mut self) {
        self.slot.reader_done.store(u64::MAX, Ordering::Release);
        self.slot.reader_attached.store(false, Ordering::Release);
        self.stash = None;
    }
}

/// 取写者侧锁；中毒时取回内部数据（写者路径上宁可继续也不 panic [红线 7 的精神]）。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 将工程中各轨的 `MacroParameter` 映射（含宏→宏级联，防环上限 8 层）求值并应用到目标参数，
/// 使实时音频引擎（`EngineSnapshot`）与离线导出（`yeban-render`）保持一致的宏偏移语义。
///
/// 轻量级宏覆盖表：仅记录被宏调制修改的轨道音量/声相、发送增益、设备参数与 MIDI CC，
/// 彻底避免实时快照编译时克隆整棵 `YebanProjectV1`（含所有片段池与 MIDI 音符）。
#[derive(Default)]
struct MacroOverrides {
    track_volume_db: BTreeMap<EntityId, f32>,
    track_pan: BTreeMap<EntityId, f32>,
    send_gain_db: BTreeMap<EntityId, f32>,
    device_param: BTreeMap<(EntityId, usize, usize), f32>,
    midi_cc: BTreeMap<(EntityId, u8), f32>,
}

impl MacroOverrides {
    #[inline]
    fn has_device_override_for(&self, track_id: &EntityId) -> bool {
        self.device_param
            .range((*track_id, 0, 0)..=(*track_id, usize::MAX, usize::MAX))
            .next()
            .is_some()
    }
}

/// 宏映射覆盖增益类目标（音轨音量 / 发送增益）时的夹取域（dB）。
///
/// 离线快照（`compute_macro_overrides`）与实时宿主（`yeban-app`
/// `engine_host` 的 `SendGain` 分支）共用这一单一定定义，同一工程
/// 实时与离线不得出现两套区间。
pub const MACRO_GAIN_MIN_DB: f32 = -96.0;
/// 见 [`MACRO_GAIN_MIN_DB`]。
pub const MACRO_GAIN_MAX_DB: f32 = 12.0;

/// 把宏映射后的增益（dB）夹进 [`MACRO_GAIN_MIN_DB`]..=[`MACRO_GAIN_MAX_DB`]。
pub fn clamp_macro_gain_db(db: f32) -> f32 {
    db.clamp(MACRO_GAIN_MIN_DB, MACRO_GAIN_MAX_DB)
}

fn compute_macro_overrides(project: &YebanProjectV1) -> MacroOverrides {
    let mut out = MacroOverrides::default();
    let has_active_macro = project.tracks.values().any(|track| {
        track.macros.iter().any(|m| {
            m.value.is_finite()
                && m.value != 0.0
                && !m.mappings.is_empty()
                && m.mappings
                    .iter()
                    .any(|map| map.depth.is_finite() && map.depth != 0.0)
        })
    });
    if !has_active_macro {
        return out;
    }

    let mut automated_macros: std::collections::BTreeSet<(EntityId, usize)> =
        std::collections::BTreeSet::new();
    for track in project.tracks.values() {
        for (target, lane) in &track.automation_lanes {
            if lane.read_enabled
                && !lane.points.is_empty()
                && let yeban_model::AutomationTarget::Macro {
                    track_id,
                    macro_index,
                } = *target
            {
                automated_macros.insert((track_id, macro_index));
            }
        }
    }
    let mut macro_values: BTreeMap<(EntityId, usize), f32> = BTreeMap::new();
    for (&track_id, track) in &project.tracks {
        for (idx, m) in track.macros.iter().enumerate() {
            if m.value.is_finite() && !automated_macros.contains(&(track_id, idx)) {
                macro_values.insert((track_id, idx), m.value);
            }
        }
    }
    for _pass in 0..8 {
        let mut changed = false;
        let mut next_values = macro_values.clone();
        for (&src_track, track) in &project.tracks {
            for (src_idx, m) in track.macros.iter().enumerate() {
                let src_val = macro_values
                    .get(&(src_track, src_idx))
                    .copied()
                    .unwrap_or(0.0);
                if src_val == 0.0 || !src_val.is_finite() {
                    continue;
                }
                for mapping in &m.mappings {
                    if !mapping.depth.is_finite() || mapping.depth == 0.0 {
                        continue;
                    }
                    if let yeban_model::AutomationTarget::Macro {
                        track_id: dst_track,
                        macro_index: dst_idx,
                    } = mapping.target
                    {
                        if (dst_track, dst_idx) == (src_track, src_idx) {
                            continue;
                        }
                        if let Some(base) = project
                            .tracks
                            .get(&dst_track)
                            .and_then(|t| t.macros.get(dst_idx))
                            .map(|dm| dm.value)
                        {
                            let updated = (base + src_val * mapping.depth).clamp(0.0, 1.0);
                            let cur = next_values
                                .get(&(dst_track, dst_idx))
                                .copied()
                                .unwrap_or(base);
                            if (updated - cur).abs() > 1e-6 {
                                next_values.insert((dst_track, dst_idx), updated);
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
        macro_values = next_values;
        if !changed {
            break;
        }
    }

    for (&src_track, track) in &project.tracks {
        for (src_idx, m) in track.macros.iter().enumerate() {
            if automated_macros.contains(&(src_track, src_idx)) {
                continue;
            }
            let val = macro_values
                .get(&(src_track, src_idx))
                .copied()
                .unwrap_or(0.0);
            if val == 0.0 || !val.is_finite() {
                continue;
            }
            for mapping in &m.mappings {
                if !mapping.depth.is_finite() || mapping.depth == 0.0 {
                    continue;
                }
                let delta = val * mapping.depth;
                match mapping.target {
                    yeban_model::AutomationTarget::TrackVolume { track_id } => {
                        if let Some(t) = project.tracks.get(&track_id) {
                            let cur = out
                                .track_volume_db
                                .get(&track_id)
                                .copied()
                                .unwrap_or(t.volume_db);
                            out.track_volume_db
                                .insert(track_id, clamp_macro_gain_db(cur + delta));
                        }
                    }
                    yeban_model::AutomationTarget::TrackPan { track_id } => {
                        if let Some(t) = project.tracks.get(&track_id) {
                            let cur = out.track_pan.get(&track_id).copied().unwrap_or(t.pan);
                            out.track_pan
                                .insert(track_id, (cur + delta).clamp(-1.0, 1.0));
                        }
                    }
                    yeban_model::AutomationTarget::SendGain { edge_id, .. } => {
                        if let Some(edge) = project.routing_graph.edges.get(&edge_id) {
                            let cur = out
                                .send_gain_db
                                .get(&edge_id)
                                .copied()
                                .unwrap_or_else(|| edge.gain_db.unwrap_or(0.0));
                            out.send_gain_db
                                .insert(edge_id, clamp_macro_gain_db(cur + delta));
                        }
                    }
                    yeban_model::AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        param_index,
                    } => {
                        if let Some(base_param) = project
                            .tracks
                            .get(&track_id)
                            .and_then(|t| t.devices.get(slot_index))
                            .and_then(|d| d.params.get(param_index))
                        {
                            let key = (track_id, slot_index, param_index);
                            let cur = out
                                .device_param
                                .get(&key)
                                .copied()
                                .unwrap_or(base_param.value);
                            let updated = cur + delta;
                            if updated.is_finite() {
                                out.device_param.insert(key, updated);
                            }
                        }
                    }
                    yeban_model::AutomationTarget::MidiCc {
                        track_id,
                        controller,
                        ..
                    } => {
                        let cc = controller & 0x7F;
                        let key = (track_id, cc);
                        let cur = out.midi_cc.get(&key).copied().unwrap_or(0.0);
                        let updated = (cur + delta).clamp(0.0, 1.0);
                        if updated.is_finite() {
                            out.midi_cc.insert(key, updated);
                        }
                    }
                    yeban_model::AutomationTarget::Macro { .. } => {}
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod incremental_projection_tests {
    use super::*;
    use yeban_model::{ClipContent, ClipPlacement, ClipPoolEntry, MidiNote, TrackKind, TrackV3};

    #[test]
    fn incremental_midi_update_matches_full_projection_and_skips_clean_tracks() {
        let mut project = YebanProjectV1::default();
        let master_id = EntityId::new();
        project.master_bus_track_id = master_id;
        project.routing_graph.nodes.push(master_id);
        project.tracks.insert(
            master_id,
            TrackV3 {
                id: master_id,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        let t1 = EntityId::new();
        let t2 = EntityId::new();
        let c1 = EntityId::new();
        let c2 = EntityId::new();
        let n1 = EntityId::new();
        let n2 = EntityId::new();

        let mut notes1 = BTreeMap::new();
        notes1.insert(n1, MidiNote::new(n1, 0, 60, 480));
        let mut notes2 = BTreeMap::new();
        notes2.insert(n2, MidiNote::new(n2, 0, 64, 480));
        project.clip_pool.insert(
            c1,
            ClipPoolEntry {
                id: c1,
                name: "c1".to_owned(),
                content: ClipContent::Midi { notes: notes1 },
            },
        );
        project.clip_pool.insert(
            c2,
            ClipPoolEntry {
                id: c2,
                name: "c2".to_owned(),
                content: ClipContent::Midi { notes: notes2 },
            },
        );
        let mut track1 = TrackV3 {
            id: t1,
            name: "T1".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        let p1 = EntityId::new();
        track1.clips.insert(
            p1,
            ClipPlacement {
                id: p1,
                clip_id: c1,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        let mut track2 = TrackV3 {
            id: t2,
            name: "T2".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        let p2 = EntityId::new();
        track2.clips.insert(
            p2,
            ClipPlacement {
                id: p2,
                clip_id: c2,
                start_tick: 0,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        project.routing_graph.nodes.push(t1);
        project.routing_graph.nodes.push(t2);
        project.tracks.insert(t1, track1);
        project.tracks.insert(t2, track2);

        let base = EngineSnapshot::from_project(&project, 1).expect("base snapshot");

        // Edit only track 1's note pitch/start
        let mut next = project.clone();
        if let Some(entry) = next.clip_pool.get_mut(&c1)
            && let ClipContent::Midi { notes } = &mut entry.content
            && let Some(note) = notes.get_mut(&n1)
        {
            note.pitch = 67;
            note.start_tick = 240;
        }

        let inc = base
            .try_incremental_midi_update(&project, &next, 2)
            .expect("midi-only edit should use incremental path");
        let full = EngineSnapshot::from_project(&next, 2).expect("full snapshot");
        assert_eq!(inc.revision(), 2);
        assert_eq!(inc.scheduled_notes(), full.scheduled_notes());
        assert_eq!(
            inc.schedule(&t1).map(|s| s.notes().to_vec()),
            full.schedule(&t1).map(|s| s.notes().to_vec())
        );
        assert_eq!(
            inc.schedule(&t2).map(|s| s.notes().to_vec()),
            full.schedule(&t2).map(|s| s.notes().to_vec())
        );

        // Mixer scalar change now hits the incremental fast path and matches full rebuild exactly.
        let mut mixer_next = project.clone();
        mixer_next.tracks.get_mut(&t1).unwrap().volume_db = -6.0;
        let inc_mixer = base
            .try_incremental_midi_update(&project, &mixer_next, 3)
            .expect("mixer volume edit should use incremental path");
        let full_mixer = EngineSnapshot::from_project(&mixer_next, 3).expect("full mixer snapshot");
        assert_eq!(inc_mixer, full_mixer);

        // Structural/delay change must still fall back to full rebuild (returns None).
        let mut delay_next = project.clone();
        delay_next.tracks.get_mut(&t1).unwrap().delay_samples = Some(64);
        assert!(
            base.try_incremental_midi_update(&project, &delay_next, 3)
                .is_none()
        );

        // Seed / time-signature / time-signature-map changes must also use full rebuild.
        let mut seed_next = next.clone();
        seed_next.rng_seed = seed_next.rng_seed.wrapping_add(1);
        assert!(
            base.try_incremental_midi_update(&project, &seed_next, 4)
                .is_none(),
            "rng_seed 变化必须走全量重建"
        );

        let mut signature_next = next.clone();
        signature_next.time_signature.numerator =
            signature_next.time_signature.numerator.saturating_add(1);
        assert!(
            base.try_incremental_midi_update(&project, &signature_next, 5)
                .is_none(),
            "time_signature 变化必须走全量重建"
        );

        let mut map_next = next.clone();
        map_next.time_signature_map.insert(
            1920,
            yeban_model::project::TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        assert!(
            base.try_incremental_midi_update(&project, &map_next, 6)
                .is_none(),
            "time_signature_map 变化必须走全量重建"
        );
    }
}

#[cfg(test)]
mod sustain_pedal_tests {
    use super::*;
    use yeban_model::{AutomationPoint, AutomationWriteMode};

    fn pedal_lane(points: &[(u64, f32)]) -> AutomationLane {
        let mut map = BTreeMap::new();
        for &(tick, value) in points {
            let id = EntityId::new();
            map.insert(
                id,
                AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: CurveType::Linear,
                },
            );
        }
        AutomationLane {
            target: AutomationTarget::MidiCc {
                track_id: EntityId::new(),
                controller: SUSTAIN_PEDAL_CC,
                channel: None,
            },
            points: map,
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
            bound_device_id: None,
        }
    }

    /// CC64 泳道值 32（0..=63 档 = 抬起）：音符在松键处结束，
    /// 不得有半踏板深度缩放延音（与实时侧 `quantized >= 64` 同一条）。
    #[test]
    fn cc64_lane_value_below_threshold_ends_note_at_key_release() {
        let lane = pedal_lane(&[(0, 32.0), (960, 32.0), (1920, 0.0)]);
        assert_eq!(pedal_hold_end_tick(&lane, 960, 3840), 960);
    }

    /// CC64 泳道值 127（踩下）：延到跌破 64 的穿越点。
    #[test]
    fn cc64_lane_value_above_threshold_holds_until_release_crossing() {
        let lane = pedal_lane(&[(0, 127.0), (960, 127.0), (1920, 0.0)]);
        // 穿越点 = 960 + (127-64)/(127-0) * 960 ≈ 1436
        assert_eq!(pedal_hold_end_tick(&lane, 960, 3840), 1436);
    }

    /// 宏映射增益夹取域 -96..+12 dB：离线快照与实时宿主共用
    /// `clamp_macro_gain_db`，超界两侧都夹到端点，域内原样。
    #[test]
    fn macro_gain_clamps_to_minus_96_plus_12_db() {
        assert_eq!(clamp_macro_gain_db(30.0), 12.0);
        assert_eq!(clamp_macro_gain_db(12.0), 12.0);
        assert_eq!(clamp_macro_gain_db(-120.0), -96.0);
        assert_eq!(clamp_macro_gain_db(-96.0), -96.0);
        assert_eq!(clamp_macro_gain_db(-6.0), -6.0);
    }

    #[test]
    fn incremental_mixer_update_matches_full_snapshot_exactly() {
        let base = yeban_model::samples::filled_project();
        let snap0 = EngineSnapshot::from_project(&base, 1).expect("base snapshot");
        let track_ids: Vec<EntityId> = base
            .tracks
            .keys()
            .copied()
            .filter(|id| *id != base.master_bus_track_id)
            .collect();
        assert!(!track_ids.is_empty());

        // 1) Volume / pan / invert_polarity / mute / solo edit on track + master
        let mut edited = base.clone();
        let t0 = track_ids[0];
        {
            let trk = edited.tracks.get_mut(&t0).unwrap();
            trk.volume_db = -9.5;
            trk.pan = -0.65;
            trk.invert_polarity = Some(true);
            trk.mute = true;
        }
        {
            let master = edited.tracks.get_mut(&edited.master_bus_track_id).unwrap();
            master.volume_db = -3.0;
            master.pan = 0.25;
            master.invert_polarity = Some(true);
        }

        let inc = snap0
            .try_incremental_midi_update(&base, &edited, 2)
            .expect("mixer scalar edit must hit incremental fast path");
        let full = EngineSnapshot::from_project(&edited, 2).expect("full snapshot");
        assert_eq!(
            inc, full,
            "incremental mixer update must equal full snapshot"
        );

        // 2) Unmute + Solo toggle round-trip (must recover exact pre-mute gain)
        let mut soloed = edited.clone();
        {
            let trk = soloed.tracks.get_mut(&t0).unwrap();
            trk.mute = false;
            trk.solo = true;
        }
        let inc2 = inc
            .try_incremental_midi_update(&edited, &soloed, 3)
            .expect("solo/unmute edit must hit incremental fast path");
        let full2 = EngineSnapshot::from_project(&soloed, 3).expect("full snapshot 2");
        assert_eq!(
            inc2, full2,
            "unmute + solo round-trip must equal full snapshot"
        );
    }

    /// 延音踏板下同音重触发：旧踏板延长声部在新触发点被制音；正常重叠与非踏板重叠不受影响。
    #[test]
    fn pedal_same_pitch_retriggers_damp_previous_extended_voices() {
        let note =
            |start, end, pitch| ScheduledNote::new(start, end, pitch, 100, 440.0, 1.0, 48_000.0);
        let mut notes = vec![
            note(0, 4000, 60),
            note(1000, 5000, 60),
            note(1500, 2500, 64),
            note(2000, 6000, 60),
        ];
        damp_pedal_retriggers(&mut notes, &[true, true, true, true]);
        assert_eq!(notes[0].end_sample(), 1000);
        assert_eq!(notes[1].end_sample(), 2000);
        assert_eq!(notes[2].end_sample(), 2500);
        assert_eq!(notes[3].end_sample(), 6000);

        // 非踏板延长（真实重叠）不被裁剪。
        let mut overlapping = vec![note(0, 4000, 62), note(1000, 2000, 62)];
        damp_pedal_retriggers(&mut overlapping, &[false, false]);
        assert_eq!(overlapping[0].end_sample(), 4000);
        assert_eq!(overlapping[1].end_sample(), 2000);
    }

    #[test]
    fn folder_muted_midi_track_has_zero_schedule_gain() {
        let mut project = yeban_model::samples::default_project();
        let folder_id = EntityId::new();
        let child_id = EntityId::new();
        let clip_id = EntityId::new();
        let mut notes = BTreeMap::new();
        let note = yeban_model::MidiNote::new(EntityId::new(), 0, 60, 960);
        notes.insert(note.id, note);
        project.clip_pool.insert(
            clip_id,
            yeban_model::ClipPoolEntry {
                id: clip_id,
                name: "Folder Child".to_owned(),
                content: yeban_model::ClipContent::Midi { notes },
            },
        );
        project.tracks.insert(
            folder_id,
            yeban_model::TrackV3 {
                id: folder_id,
                name: "Folder".to_owned(),
                kind: TrackKind::AuxReturn,
                mute: true,
                ..yeban_model::TrackV3::default()
            },
        );
        let mut child = yeban_model::TrackV3 {
            id: child_id,
            name: "Child".to_owned(),
            kind: TrackKind::Midi,
            folder_id: Some(folder_id),
            ..yeban_model::TrackV3::default()
        };
        let p = yeban_model::ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: 960,
            ..yeban_model::ClipPlacement::default()
        };
        child.clips.insert(p.id, p);
        project.tracks.insert(child_id, child);

        let snapshot = EngineSnapshot::from_project(&project, 1).expect("snapshot");
        let schedule = snapshot.schedules().get(&child_id).expect("child schedule");
        assert!(
            schedule.notes().iter().all(|n| n.gain() == 0.0),
            "folder-muted MIDI track must have zero scheduled note gain"
        );
    }
}
