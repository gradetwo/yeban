//! 不可变引擎快照、原子交换槽与退役回收队列。
//! [ARCH-RT-002, ROAD-M2-002, ARCH-TOP-002]
//!
//! ## 规范要求
//!
//! [ARCH-RT-002] 原文（`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.2）：
//!
//! > 音频线程内使用原子指针读取最新的不可变 `Arc<EngineSnapshot>`；若检测到拓扑版本更新，
//! > 音频线程将持有的旧快照 **move** 进预先分配的无锁队列
//! > `rtrb::Producer<Arc<EngineSnapshot>>`；**主线程以 60Hz 轮询从回收队列出队并负责旧快照
//! > 的 Drop 析构**，彻底杜绝音频线程内发生任何内存释放（Zero Free）。
//!
//! 因此本模块把职责切成三块：
//!
//! | 角色 | 线程 | 做的事 |
//! | :--- | :--- | :--- |
//! | [`SnapshotSlot::publish`] | Model 线程（非实时） | 构造新快照、原子换指针、把旧 `Arc` 移入待回收清单 |
//! | [`SnapshotReader`] | cpal 回调线程 | 无锁读指针、`Arc` 克隆、把旧 `Arc` push 进退役队列（[`RetireProducer`]） |
//! | [`RetireQueue::drain`] + [`SnapshotSlot::prune`] | 主线程 60Hz | 出队并 **Drop**；释放写者侧待回收清单 |
//!
//! ## 控制面看得到的退役健康读数
//!
//! [`RetireQueue`] 的 `pending` / `drained` / `foreign_drains` / 释放线程归属现在记在一个
//! 与 [`RetireProducer`]（音频线程侧）**共享的** [`RetireAccounting`] 上（全是原子量，
//! 无锁、零分配）⇒ 渲染驱动可以把它们直接读进 [`crate::rt::EngineStats`]，
//! 控制面因此能看见"退役队列积压了多少 / 释放是不是集中在同一个线程"。
//! 语义、单调性与重置语义见 `docs/ledger/engine-stats-notes.md`。
//!
//! ## 无锁指针交换的**内存回收安全证明**（本模块唯一的 `unsafe` 依据）
//!
//! 裸指针方案的唯一危险是"读者 load 到指针、还没来得及把引用计数 +1，写者就把对象释放了"。
//! 本模块用一个**纪元握手**（epoch handshake）关掉这个窗口，只依赖 Acquire/Release：
//!
//! ```text
//! 写者 publish():                        读者 begin_block():
//!   anchor = new                            epoch = slot.epoch.load(Acquire)   (1)
//!   ptr.store(new, Release)                 ptr   = slot.ptr.load(Acquire)     (2)
//!   e = epoch.fetch_add(1, AcqRel) + 1      if ptr != held { increment_strong_count; from_raw }
//!   pending.push((e, old))                  读者 end_block():
//!                                             slot.reader_done.store(epoch, Release)  (3)
//! 写者侧 prune():
//!   done = reader_done.load(Acquire)
//!   drop 掉所有 e <= done 的待回收项
//! ```
//!
//! **论证**：
//!
//! 1. 写者先 `ptr.store` 再 `epoch.fetch_add`（程序序）。读者若在 (1) 读到纪元 `e`，
//!    则 `ptr.store(Release)` **happens-before** 这次 `fetch_add`（写者程序序），
//!    而读者以 `Acquire` 读到了 `fetch_add` 的结果，因此 `ptr.store` 也 happens-before
//!    读者的 (1)。由写读一致性，读者其后的 (2) 不可能读到比 `ptr.store` 更早的值：
//!    **读者在纪元 `e` 的块里绝不会解引用被 `e` 标记淘汰的那个快照**。
//! 2. `reader_done` 只写一次"我完成了纪元 `e` 的块"，且读者是**单线程顺序**
//!    执行块：一旦 `done >= e`，所有更早的块都已完整结束，其中对旧指针的
//!    `increment_strong_count` 也已完成。
//! 3. 读者以 `Release` 写 (3)、写者以 `Acquire` 读 `done` ⇒ 读者在 (3) 之前做的一切
//!    （包括引用计数 +1）happens-before 写者 `prune` 里的 `drop`。因此读者**自己的**
//!    `Arc` 与写者 anchor 的引用计数都已被抬升，`drop` 不会打断任何在途读者。
//! 4. 锚（`anchor`）始终持有当前快照的一个强引用 ⇒ `slot.ptr` 永不悬垂，
//!    任何时刻新建的读者都能安全地克隆它。
//!
//! 只要读者**每个块**都调用 [`SnapshotReader::end_block`]，`prune` 就总能在两个块周期内
//! 释放写者侧清单。读者线程若停止（关流），[`Drop`] 会把 `reader_done` 置为 `u64::MAX`
//! 并解除 attached 标记，`prune` 随即可以清空全部待回收项。
//!
//! ## 边界（本切片没有证明的）
//!
//! - **`unsafe` 未做形式化验证**：上面的论证是纸面推导 + 单线程顺序假设，
//!   `Miri`/`loom` 的机械化验证列入 notes 的 needs 清单。当前不引入 `loom`（新依赖）
//!   是为了不扩大依赖图。
//! - **只支持单个读者**：`SnapshotReader` 的"单线程顺序块"前提是安全证明的一部分。
//!   多读者需要换成真正的 hazard pointer 数组。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::ThreadId;

use thiserror::Error;
use yeban_dsp::math::{db_to_gain, note_to_hz};
use yeban_model::project::DEFAULT_BPM;
use yeban_model::time_math::TempoMap;
use yeban_model::{
    AssetHash, AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, BlockSize,
    ClipContent, CurveType, EntityId, LaneChainDef, MidiNote, ModelError, RoutingGraph, TrackKind,
    TrackV3, YebanProjectV1,
};
use yeban_sfz::modulation::tune_ratio_from_cents;

use crate::audio_clip::{
    AudioClipError, AudioClipSchedule, AudioPcm, project_audio_clips_with_tempo,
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
///
/// 规范要求（`docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` 的 `[MUST-GATE-012]`）：
/// 「高频交换压测下，音频线程**无任何堆释放**，所有旧快照均在**主线程 60Hz 循环**中安全释放」。
///
/// 这条门禁的核心是**释放发生在哪个线程**。而 [`RetireQueue::drained`] /
/// [`SnapshotSlot::prune`] 只能证明"谁**调用**了 drain/prune"，证不到"`Drop` 真的跑在哪个线程"
/// —— 一旦有人把旧 `Arc` 就地 `drop`（而不是推进队列），那两个计数都**不会**变红。
///
/// 因此引擎在 [`EngineSnapshot`] 的 `Drop` 里记两个数：
///
/// - [`total`](release_probe::total())：进程内**所有**快照析构的累计数（跨线程原子量）。
///   它让"零泄漏"成为一条**等式**（创建数 = 释放数 + 存活数），而不是"没崩就算过"；
/// - [`released_by_current_thread`](release_probe::released_by_current_thread())：
///   **本线程**跑过多少次快照析构（线程局部 `Cell<u64>`，无锁、零分配、无 TLS 析构）。
///   判据在实时线程窗口内打开 [`watch_current_thread`](release_probe::watch_current_thread())，
///   于是"音频线程释放了 0 个快照"是**直接测量**，而不是从代码形状推断出来的。
///
/// # 成本（为什么可以留在生产代码里）
///
/// 一次 [`Cell::get`] + 一次 `Relaxed` 原子加，只在**快照析构**时发生 ——
/// 而快照只在**拓扑变更**（用户改路由/参数）时才被淘汰，不是每个渲染量子。
/// 实时热路径（`process_quantum`）不受影响。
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
        // `try_with`（而不是 `with`）：线程 teardown 期间线程局部量可能不可用，
        // 而此时**不能**从析构里 panic 出去。观测不到就按"没在观测"处理。
        let _ = WATCHING.try_with(|watching| {
            if watching.get() {
                let _ = RELEASED_HERE.try_with(|count| count.set(count.get().saturating_add(1)));
            }
        });
    }

    /// 开始观测**本线程**上的快照析构（窗口之外调用）。
    ///
    /// 观测是**线程局部**的：多个线程可以各自开自己的窗口而不会互相污染计数。
    pub fn watch_current_thread() {
        let _ = WATCHING.try_with(|watching| watching.set(true));
    }

    /// 结束观测**本线程**上的快照析构（计数保留，供
    /// [`released_by_current_thread`](Self::released_by_current_thread()) 读回）。
    pub fn unwatch_current_thread() {
        let _ = WATCHING.try_with(|watching| watching.set(false));
    }

    /// 本线程在最近一次观测窗口里跑过的快照析构次数。
    ///
    /// 语义是"本线程释放了几个**快照分配**"（每个 `Arc<EngineSnapshot>` 的最后一个强引用
    /// 被丢掉时恰好记一次），与"`drain` 返回了几条"不同 —— 后者只是从队列里**取走**。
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
    ///
    /// 触发条件：`YebanProjectV1::master_bus_track_id` 是空 ULID，
    /// 或者它不在 `routing_graph.nodes` 里。
    #[error("engine snapshot: project has no usable master bus node")]
    NoMasterBus,
    /// 工程的拍号图无法投影为有效小节网格。
    #[error("engine snapshot: invalid time signature map")]
    InvalidMeterGrid,
}

/// 音频线程需要的单轨参数（`TrackV3` 的**只读投影**）。
///
/// 故意不搬运 `name`/`color`/`clips` 等界面或编辑期数据：音频线程只需混音参数，
/// 少复制一个 `String` 就少一处 `Drop` 出现在快照里 [ARCH-RT-001]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackParams {
    kind: TrackKind,
    volume_db: f32,
    pan: f32,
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
    /// 不是合成器/片段（见 [`EngineSnapshot::frozen_audio`]）。
    frozen: bool,
}

impl TrackParams {
    /// 从模型层音轨投影（**只读**，不改动模型）。
    ///
    /// `latency_samples` 由调用方提供：模型层的
    /// `DeviceDefinition::latency_samples` **已经存在**（且是**必需字段** [ADR-0001 D43]），
    /// [`crate::graph::LatencyTable`] 按设备链汇总它并把结果作为这里的入参传入
    /// ⇒ 本函数自身不需要（也不应该）再认识设备链，延迟的**唯一事实源**留在
    /// [`crate::graph`]。
    #[must_use]
    pub fn from_track(track: &TrackV3, latency_samples: u32) -> Self {
        Self {
            kind: track.kind,
            volume_db: track.volume_db,
            pan: track.pan,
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
    ///
    /// 最小值平移在实时侧武装期（`PhaseBank::rearm`）做，不在这里 ——
    /// 它要对**快照里的全部轨**取最小值，而本函数只看一条轨。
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
    ///
    /// 换算（音分 → 音高比乘子）在消费点做（[`tune_ratio_from_cents`]），
    /// 与 `delay_samples` 的"原始值在此、平移在武装期"同一条纪律。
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
    ///
    /// 为什么在这里算而不是在实时侧算：`cos`/`sin` 属 [ADR-0001 D32] 的
    /// **超越函数类**（4096 ulp 预算），实时侧只允许 IEEE 精确类乘法。
    /// 实时侧因此只读这两个已算好的 `f32`（见 [`crate::mixer::centered_pan_gains`]）。
    ///
    /// 口径（任务单 `#300`，与**离线导出同一条**）：
    ///
    /// - `pan == 0`（含非有限）⇒ **逐位** `(1.0, 1.0)`（中性声相一个样本都不衰减）；
    /// - 否则走等功率曲线 `cos θ` / `sin θ`、`θ = (pan+1)·π/4`（[`crate::mixer::pan_gains`]）。
    ///
    /// ⚠ 这条规则在 `pan = 0` 与 `pan = ±ε` 之间有一个 **3.01 dB** 的台阶 ——
    /// 那正是离线 `yeban_render::automation::centered_pan_gains` 的既有行为。
    /// 本单把监听**对齐到导出**（导出是成品、有钉死摘要），而不是反过来。
    /// `#299` 量到的"监听比导出低 `3.0103 dB`"就是修前源侧用裸 [`crate::mixer::pan_gains`] 的后果：
    /// 同一中性 fixture 监听 `0.548988640` / 导出 `0.776387155`；修后两侧都是
    /// `0.776387155`（判据 `monitoring_matches_export_at_neutral_pan`）。
    #[must_use]
    pub fn pan_gains(&self, law: PanLaw) -> (f32, f32) {
        centered_pan_gains(self.pan, law)
    }
}

/// ⭐ **一条总线节点的输出级**（任务单 `#299`）：`gate × pan`，全部在**构造期**算好。
///
/// ## 语义（与离线 `yeban-render` 的 `OutputStage` 同一条）
///
/// 离线把"有入边的非主轨"称作**总线节点**：它的 `mute`/`solo`/`solo_safe` 折成
/// **整条总线**的 0/1 门（`track_gain_of` → `track_is_audible`，见
/// `crates/yeban-app/src/render_core.rs` 的 1d 段），静态 `pan` 用
/// [`centered_pan_gains`]（`pan == 0 ⇒ (1,1)`）乘在**整条总线**上。本结构体是这些
/// 在实时侧的投影：**可闻门 × 推子 × 声相**（与离线 B2 的 `OutputStage`
/// `gain = track_gain_of(...)` 同一条）。`volume_db` 不只是自有源的属性 ——
/// 总线节点的推子必须乘在**汇入信号**上，否则 `lead → aux → master` 的
/// 组推子在监听里完全听不到（T-FIX-2003387）。
///
/// ## 为什么不是逐块重算
///
/// `track_is_audible` 需要 `any_solo`（扫全部非 master 轨），`pan` 需要 `cos`/`sin`
/// ⇒ 两者都属**构造期**（[MUST-GATE-001] / [ADR-0001 D32]）。实时侧只读这三个
/// `f32` 并做乘法；`is_identity()` 为真时**一个样本都不碰**。
///
/// ## 落点
///
/// [`crate::rt`] 的 3a⁗ 转发阶段：总线插入链**之后**、`route_panned` **之前**
/// （与离线"插入链之后、母线求和之前"同一个位置）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusOutputStage {
    /// 可闻门：可闻 `1.0`、不可闻 `0.0`（`track_is_audible` 的 0/1 投影）。
    gate: f32,
    /// 线性推子（构造期 [`crate::synth::track_gain`]，T-FIX-2003387）。
    ///
    /// 与离线 B2 同一条：总线节点的 `volume_db` 乘在**整条总线**上；不可闻时
    /// 折成 `0.0`（避免 `0 × ∞` 产生 NaN）。
    gain: f32,
    /// 左声道声相增益（构造期 [`centered_pan_gains`]）。
    pan_left: f32,
    /// 右声道声相增益（构造期 [`centered_pan_gains`]）。
    pan_right: f32,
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
        }
    }

    /// 从模型参数投影（**构造期**；`any_solo` 由调用方按全工程扫一次）。
    #[must_use]
    pub fn from_params(params: &TrackParams, any_solo: bool, law: PanLaw) -> Self {
        let gate = if crate::synth::track_is_audible(
            params.is_muted(),
            params.is_soloed(),
            params.is_solo_safe(),
            any_solo,
        ) {
            1.0
        } else {
            0.0
        };
        let gain = if gate == 0.0 {
            0.0
        } else {
            crate::synth::track_gain(params.volume_db())
        };
        let (pan_left, pan_right) = centered_pan_gains(params.pan(), law);
        Self {
            gate,
            gain,
            pan_left,
            pan_right,
        }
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
}

impl Default for BusOutputStage {
    /// 与 [`Self::identity`] 相同。
    fn default() -> Self {
        Self::identity()
    }
}

/// 全工程 `any_solo`（**构造期**一次）：与 [`project_schedules`] 和离线
/// `render_core.rs` 的扫描**同一条**（扫**全部非 master**轨；主控 solo 按 Logic 口径忽略）。
fn any_solo_in(tracks: &BTreeMap<EntityId, TrackParams>, master: EntityId) -> bool {
    tracks
        .iter()
        .any(|(id, params)| *id != master && params.is_soloed())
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

/// 与 `routing.slots()` **逐下标平行**的总线输出级表（**构造期**）。
///
/// 只有"有入边的非 master 节点"（`RoutingPlan::has_incoming_audio`）参与；
/// 其余槽位恒等 ⇒ 实时侧走 `copy_from_slice` 快路，逐位不变。
fn bus_output_stages(
    tracks: &BTreeMap<EntityId, TrackParams>,
    master: EntityId,
    routing: &RoutingPlan,
    law: PanLaw,
) -> Vec<BusOutputStage> {
    let any_solo = any_solo_in(tracks, master);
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
                    BusOutputStage::from_params(params, any_solo, law)
                })
        })
        .collect()
}

/// ⭐ 一条轨的一个 **lane 组**的实时投影（逐件处理，期 5）。
///
/// 与 [`Self::inserts`] 同族的**引擎侧临时形状**：由
/// [`InsertParams::from_devices`] 从 `TrackV3.lane_chains` 的一组
/// `LaneChainDef.devices` 在**构造期**投影。离线侧的同一投影是
/// `yeban-render` 的 `InsertChain::from_devices` —— 两份投影的拼写表共用、
/// 由镜像判据 `insert_chain.rs` 守零漂移（期 5 开工前已在基线上复跑全绿）。
#[derive(Clone, Debug, PartialEq)]
pub struct LaneGroupParams {
    /// 本组覆盖的键（模型校验保证严格升序、非空、组间不重叠）。
    keys: Vec<u8>,
    /// 本组的插入链投影（与轨链同一的四级实时子集在 rt 侧武装）。
    insert: InsertParams,
    /// 本组声相覆盖（`None` = 跟随命中声部的 SFZ 声像求值，与模型同口径）。
    pan: Option<f32>,
    /// 本组增益线性系数（`LaneChainDef::gain_db` 经 `db_to_gain` 在
    /// 构造期换算；`None` = 不覆盖、组信号原电平通过，与模型同口径）。
    gain: Option<f32>,
    /// 本组作侧链**目的**时是否静态武装（链投影的通道条 `compressor_enabled`）。
    ///
    /// ⚠ 与离线 `InsertChain::compresses_statically` 的一处已知口径差：离线版
    /// 还会把「全级中性」的透明通道条滤掉，本位不滤 ⇒ 本位是离线武装集的
    /// **超集**，多出的只有「压缩已启用但参数全中性」的病理手写链 —— 那类链
    /// 即使走键检波，增益也恒为 1.0，听感无差。
    key_armed: bool,
}

impl LaneGroupParams {
    /// 从模型的一组逐件链投影（**构造期**；`sample_rate` / `bpm` 的用途与
    /// [`InsertParams::from_devices`] 相同）。
    #[must_use]
    pub fn from_chain(chain: &LaneChainDef, sample_rate: u32, bpm: f64) -> Self {
        let insert = InsertParams::from_devices(&chain.devices, sample_rate, bpm);
        let key_armed = insert
            .strip()
            .iter()
            .any(|params| params.compressor_enabled);
        Self {
            keys: chain.keys.clone(),
            insert,
            pan: chain.pan,
            gain: chain.gain_db.map(db_to_gain),
            key_armed,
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
}

/// 把一条轨的调度表按组键集切成「逐组 ＋ 余量」（**构造期**）。
///
/// 切分式与离线 `yeban-render` 的 `filter_schedule` **逐字同口径**：按
/// `note.pitch()` 命中第一组，未命中归余量（最后一张）；每张分表继承整轨的
/// `track_gain` / `tune_cents` 与**整张**音高形状旁表（下标是轨内共享的）。
fn split_lane_schedule(schedule: &NoteSchedule, groups: &[LaneGroupParams]) -> Vec<NoteSchedule> {
    let fallback = groups.len();
    let mut pitch_to_part = [fallback; 128];
    // 逆序写入以保持“命中第一组”语义，使每条音符的归组查找降为 O(1)。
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
/// [`EngineSnapshot::insert_capacity_drops`]）。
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
///
/// 平面立体声：`left` 与 `right` 各 `frames` 帧（等长，构造期校验）。
/// 绝对帧寻址：烘焙第 `n` 帧 = 工程第 `n` 帧（与音频片段的绝对帧口径相同），
/// 实时侧按走带的绝对帧切片（见 [`FrozenAudio::slice`]）。
/// 只读：快照内不可变（[MODEL-ISO-001]）；PCM 由控制侧烘焙后经
/// [`EngineSnapshot::with_frozen_audio`] 注入。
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
    ///
    /// # Errors
    ///
    /// - [`FrozenAudioError::ChannelLengthMismatch`]：左右声道不等长。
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
    /// （返回的片长可能小于 `frames`；调用方把余下部分填静音，⛔ 不越界读）。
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

/// 不可变引擎快照：音频线程在每个渲染量子边界读取的唯一权威运行态
/// [ARCH-RT-002, ROAD-M2-002]。
///
/// - **全部字段私有 + 只有 getter** ⇒ 构造后无法修改，可以安全地 `Arc` 共享给音频线程
///   而不需要任何锁；
/// - 由模型层数据**投影**而来（[`EngineSnapshot::from_project`]），不持有 `&mut` 模型引用；
/// - `Send + Sync`（字段都是 `Send + Sync`），因此 `Arc<EngineSnapshot>` 可以跨线程传递。
#[derive(Clone, Debug, PartialEq)]
pub struct EngineSnapshot {
    revision: u64,
    sample_rate: u32,
    /// 工程速度（BPM）——`YebanProjectV1::bpm` 的投影。
    ///
    /// 走带每帧的 tick 增量是 `bpm × 16 / sample_rate`（[`crate::transport`]），
    /// 而 `sample_rate` 也在这里 —— 两个量必须来自**同一份**快照，否则"换快照时
    /// 按新速度推进"会出现半更新（用了新的采样率配旧的速度）。
    /// 速度是**模型字段**（不是运行态），所以放进不可变快照不违反 [MODEL-ISO-001]
    /// （那条禁的是播放头位置）。
    bpm: f64,
    /// ⭐ `T-FIX-2012318`：工程 `tempo_map` 的**实时投影**（tick 0 基准段也含在内）。
    ///
    /// `None` = 空表 ⇒ 走带走旧的恒定 BPM 路径、逐位不变。非空时每个点都带
    /// 整数微 BPM 与该 tick 的绝对帧；`Arc<[TempoPoint]>` 由控制线程构造，
    /// 实时侧只克隆指针 ⇒ 回调内零分配 [MUST-GATE-001]。
    tempo_points: Option<Arc<[TempoPoint]>>,
    block_frames: usize,
    channels: u16,
    master: EntityId,
    tracks: BTreeMap<EntityId, TrackParams>,
    /// 每轨的音符调度表（`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    ///
    /// 实时侧只读它、不构造它：tick → 样本的换算、`probability` 触发判定、
    /// 力度/音量增益全部在**控制线程**算完（见 [`crate::synth`] 模块文档 §1）。
    schedules: BTreeMap<EntityId, NoteSchedule>,
    /// ⭐ T-FIX-2004761（返工 T-FIX-822）：每个场景的 **track×scene 槽位**
    /// （场景 id → 轨道 id → 摆放身份）。
    ///
    /// 场景启动到量化点时，实时侧按 `scene_id` 在这里查整行槽位；⛔ 不在回调里
    /// 分配 / 反查工程。空表 = 旧快照没有槽位来源（行为与接线前相同）。
    /// 槽位值是**摆放**身份（T-FIX-2004298 的口径；原 T-FIX-822 是片段池身份）。
    scene_slots: BTreeMap<EntityId, BTreeMap<EntityId, EntityId>>,
    /// 每轨的**音色参数**（四极低通的三个旋钮）[ARCH-DSP-001, ROAD-M2-006]。
    ///
    /// ⚠ **引擎侧临时形状**：`yeban-model` 还没有"乐器参数 → 音频线程"的投影，
    /// 因此这里由 [`ToneParams::from_devices`] 从 `TrackV3.devices` 的
    /// `InternalInstrument` 设备的 `params` 里抽取。
    /// 它**不是**模型的第二份定义，等模型线补齐后应整体删除
    /// （见 `docs/ledger/engine-mix-notes.md` 的 needs 与 [`crate::synth::ToneParams`]）。
    tones: BTreeMap<EntityId, ToneParams>,
    /// 每轨的**插入链**（三件器件：通道条（其动态级即压缩器）、混响与卷积混响）
    /// [ARCH-RT-001, ARCH-DET-001]。
    ///
    /// ⚠ **引擎侧临时形状**（与 [`Self::tones`] 同族）：`yeban-model` 还没有
    /// "效果器参数 → 音频线程"的投影（`docs/ledger/engine-mix-notes.md` §8.2 的 N5），
    /// 因此这里由 [`InsertParams::from_devices`] 从 `TrackV3.devices` 的
    /// `InternalEffect` 设备的 `params` 里按**约定参数名**抽取
    /// （三件器件各自的规则见 [`crate::insert`] 模块文档 §4、§8 与 §9）。
    /// 模型线补齐后本投影应整体删除（见 [`crate::insert`] 模块文档 §5）。
    ///
    /// ⚠ 卷积混响那一件**不只带参数**：模型层的 `ParameterValue` 只有 `name`/`value`/`unit`
    /// 三个字段，放不下器件的 IR（一段 `&[f32]`）⇒ 本表里的 [`crate::insert::ConvolutionPlan`]
    /// 带着一份**构造期合成好**的 IR。理由与出处见 [`crate::insert`] 模块文档 §9.1／§9.2。
    ///
    /// 只收录**非空**的链（[`InsertParams::is_empty`] 为假的那些）：
    /// "不在表里"与"表里是空链"在实时侧同解 ⇒ 这个容器的大小只与"真的挂了几台插入器件"有关，
    /// 与工程轨道数无关。**一台都没有时它是空表 ⇒ 实时侧整段跳过**。
    inserts: BTreeMap<EntityId, InsertParams>,
    /// ⭐ T-FIX-2005304：**GUI 外置插件（CLAP）实时执行槽**。
    ///
    /// 装载／激活在控制线程（`yeban-app` 的 CLAP 适配器）完成，快照只携带已激活的
    /// 实例；实时侧在插入链末尾按块调用 [`crate::external::ExternalEffectSlot::process`]。
    /// 空表 ⇒ 整段跳过 ⇒ 默认工程逐位不变。
    external_effects: Vec<std::sync::Arc<crate::external::ExternalEffectSlot>>,
    /// 每轨的**鼓机音源**（`yeban_dsp::drums`）[ARCH-RT-001, ARCH-RT-004, ARCH-DSP-001]。
    ///
    /// ⚠ **引擎侧临时形状**（与 [`Self::tones`] / [`Self::inserts`] 同族）：由
    /// [`crate::drums::DrumsParams::from_devices`] 从 `TrackV3.devices` 的
    /// `InternalInstrument` 设备里按**约定参数名**抽取，并要求五个键位名**写全**
    /// （规则与理由见 [`crate::drums`] 模块文档 §3.1）。模型线补齐"乐器参数"的
    /// 形状后本投影应整体删除（`docs/ledger/engine-mix-notes.md` §8.2 的 N5）。
    ///
    /// 只收录**识别出鼓机**的轨道：不在表里的轨 ⇒ 实时侧照旧走复音合成器
    /// ⇒ 输出与接线前**逐位相同**（实测见 [`crate::drums`] 模块文档 §6）。
    /// **一台都没有时它是空表 ⇒ 实时侧整段跳过**。
    drums: BTreeMap<EntityId, DrumsParams>,
    /// 每轨的 **SFZ 音源**（摊平后的区域表 ＋ PCM）[ARCH-RT-001, ROAD-M2-005]。
    ///
    /// ⚠ **重数据**（与 [`Self::inserts`] 里的 [`crate::insert::ConvolutionPlan`] 同族）：
    /// 模型层放不下样本数组（`ParameterValue` 只有 `name`/`value`/`unit`），因此
    /// "SFZ 文本 → 区域表 ＋ PCM"的摊平在**控制线程的构造期**完成，结果随快照共享给
    /// 音频线程（[`crate::sfz_instrument::SfzPlan`]）。
    ///
    /// ⛔ **模型层今天没有轨↔SFZ 的绑定**（`yeban-model` 里 SFZ 命中只有一行注释、
    /// `DeviceKind` 四档没有 sampler）⇒ 本表**只能**由引擎 API
    /// [`Self::with_sfz`] 显式注入；`from_project` **不**填它 ⇒ 产品路径默认是空表
    /// ⇒ 实时侧整段跳过 ⇒ 输出与接线前**逐位相同**（判据见
    /// `tests/sfz_instrument.rs` 的反向对照指纹）。
    ///
    /// **一条都没有时它是空表 ⇒ 实时侧整段跳过**。
    sfz: BTreeMap<EntityId, SfzPlan>,
    /// 每轨的 **SFZ 待摊平项**（⭐ 只带一个路径字符串；任务单 `#78` 的接线）。
    ///
    /// ⭐ **投影自 `TrackV3.sampler: Option<SamplerBinding>`**（`yeban-model`，
    /// 形状与裁决见台账 `R731`）：模型只给"这条轨用哪一份 SFZ 文件"这一个事实，
    /// 引擎把它原样抄进本表 ⇒ ⭐ 快照携带的事实到此为止。
    ///
    /// # 为什么引擎侧停在这里（⛔ 不读盘）
    ///
    /// 把路径变成 [`Self::sfz`] 里那张摊平表需要**读盘 ＋ 解析 ＋ 解码**，而本仓的
    /// 两条既有边界把它钉在控制侧：① 引擎⛔ 不读磁盘；② 引擎⛔ 不引
    /// `symphonia`／`rubato`。⇒ ⭐ 控制侧的次序是
    /// `sfz_pending()` →（读盘 / 解码）→ [`SfzPlan::prepare_with_samples`] →
    /// [`Self::with_sfz`]；后者会把本表里那条**移除**（摊平表**取代**待摊平项
    /// ⇒ 控制侧不会重复解码同一条轨）。
    ///
    /// ⛔ **实时侧一个字都不看它**：`SynthEngine` / `EngineRuntime` 只读 [`Self::sfz`]
    /// ⇒ `sampler: None` 与 `sampler: Some(…)` 的渲染输出**逐位相同**
    /// （判据见 `tests/sfz_instrument.rs` 的 S21／S22／S23）。
    ///
    /// **默认工程（`sampler = None`）⇒ 本表为空** ⇒ 与接线前逐位相同。
    sfz_pending: BTreeMap<EntityId, PendingSfz>,
    /// 声相衰减律（`audio_config.pan_law` 的投影）[MODEL-AST-002]。
    ///
    /// 模型层已有这个枚举，但**快照此前没有投影它**（`line/engine-sound` 的 needs N4）。
    /// 投影进来之后，"声相定律影响输出"才是端到端可判据的；曲线本身仍在构造期
    /// 展开成两个 `f32`（[`TrackParams::pan_gains`]），实时侧只做乘法。
    pan_law: PanLaw,
    /// 主总线**线性推子**（`master_bus_track_id` 那条轨的 `volume_db` 投影；
    /// `mute` 折成 `0.0`）—— 任务单 `#299` 起含静音。
    ///
    /// 为什么主总线需要**自己**的增益：[`TrackParams::volume_db`] 对普通轨在
    /// **合成期**生效（逐音符增益，调用点见 [`crate::synth::track_gain`]），
    /// 而母线**没有音源**（`rt::render_block` 的逐轨循环显式跳过母线）
    /// ⇒ 母线的 `volume_db` 不参与任何逐轨混音，主控推子改变不了输出。
    ///
    /// 口径（与 `yeban-app` 离线导出同源：`crates/yeban-app/src/render_core.rs`
    /// 的 3b 段 `master_gain = if master.mute { 0.0 } else { db_to_linear(..) }`）：
    ///
    /// - 取 `master` 那条 [`TrackParams::volume_db`]；`master` 不在 `tracks` 里
    ///   （例如只有母线的空工程）⇒ **单位增益** `1.0`；
    /// - **非有限** dB 按静音 `0.0`（与 [`crate::synth::track_gain`] 同口径）；
    /// - ⭐ **`mute == true` ⇒ `0.0`**（任务单 `#299`）：离线导出一直是这样
    ///   （`render_core.rs:920`），实时监听此前**没接线** ⇒ 主总线静音只在导出里生效。
    ///   现在两条腿同口径；
    /// - ⛔ **不看 `solo` / `solo_safe`**：离线主总线也不看（`render_core.rs:920`
    ///   只判 `mute`）。若看，任何一条轨 solo 都会把**整条母线**静音 —— 那不是 solo；
    /// - ⛔ **不看 `pan`**：声相是**另一级** [`Self::master_pan_left`]（离线也是
    ///   OutputStage 的独立一级，顺序为**先声相、后推子**；本引擎的落点见
    ///   `rt::render_block` 的 3a'⁰ → 3a''）。
    ///
    /// `dB → 线性` 含 `exp2`，属 [ADR-0001 D32] 的**超越函数类**，因此只在
    /// **构造期**算这一次；实时侧只读这个 `f32` 并做乘法（[MUST-GATE-001]）。
    master_gain: f32,
    /// 主总线**输出级声相**的左声道线性增益（任务单 `#299`）。
    ///
    /// 构造期用 [`centered_pan_gains`]（`pan == 0`（含非有限）⇒ **逐位** `1.0`，
    /// 否则与 [`crate::mixer::pan_gains`] 逐位相同）。离线同一条规则
    /// （`yeban_render::automation::centered_pan_gains`）。
    ///
    /// ⚠ 中性主总线 ⇒ `(1.0, 1.0)` ⇒ 实时侧整段跳过 ⇒ 输出逐位不变。
    /// ⭐ `#300` 起 [`TrackParams::pan_gains`] 也用**同一条**规则（源侧对齐导出），
    /// 因此"主总线 vs 逐轨源"不再是两条口径；两者只在**落点位置**上不同。
    master_pan_left: f32,
    /// 主总线**输出级声相**的右声道线性增益（见 [`Self::master_pan_left`]）。
    master_pan_right: f32,
    /// ⭐ **每条总线节点的输出级**（任务单 `#299`），与 [`Self::routing`] 的
    /// `slots()` **逐下标平行**；非总线节点（没有入边）恒为
    /// [`BusOutputStage::identity`]。
    ///
    /// 为什么进快照：`mute`/`solo`/`solo_safe` 的 0/1 门需要扫全部非 master 轨的
    /// `any_solo`，`pan` 需要 `cos`/`sin` ⇒ 都只能在**构造期**算（[MUST-GATE-001]）。
    /// 实时侧每量子每条总线只多一次 `is_identity` 判定；恒等时零样本操作。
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
    ///
    /// [ARCH-PDC-001] / [ADR-0001 D44(b)] 要求"链路上每一段延迟都可被 PDC 看见"。
    /// 本字段与控制流是**同一个事实**：
    ///
    /// - `true` ⇒ [`Self::from_project_with_limiter`] 已把
    ///   [`crate::mixer::BUS_LIMITER_LATENCY_FRAMES`] 回填到 `master` 的自身延迟，
    ///   `PdcPlan::output_latency()` 因此比 `total_latency()` 多 33 帧；实时侧
    ///   **真的**调用 `BusLimiter::process_stereo`（输出后移 33 帧）；
    /// - `false` ⇒ 不回填、实时侧**整段旁通**限制器（连 33 帧环一起）⇒
    ///   `output_latency() == total_latency()`，监听输出与导出在**样本层**对齐。
    ///
    /// ⚠ 默认是 `false`（任务单 `#302` 的裁决）：限制器进母线会让监听相对导出
    /// 后移 33 帧（0.688 ms @48 kHz），而导出/母带链路默认**没有**这个器件
    /// （`yeban-render` / `render_core` 无 `BusLimiter`）。"默认关"让两条路径
    /// 在样本层一致；需要限制器的调用方用 [`Self::from_project_with_limiter`]
    /// 显式打开。
    limiter_enabled: bool,
    /// ⭐ **实时路由计划**（任务单 `#154`）：`routing_graph` 的边在这里被编译成
    /// "每个可渲染节点送到哪里、乘多少线性增益"的纯数据。
    ///
    /// 为什么要进快照：图是**模型层**的事实（`RoutingGraph`），实时侧不能拿它
    /// （`BTreeMap` + `Vec` + `exp2` 换算）逐块遍历；编译一次、每量子线性扫描
    /// 至多 [`crate::synth::MAX_TRACK_SLOTS`] 项 ⇒ 零分配。
    ///
    /// ⚠ **默认口径**：没有任何音频出边的节点得到"直连 master、单位增益"一项
    /// ⇒ [`RoutingPlan::uses_buses`] 为假 ⇒ 逐轨循环走**接线前那条路径**。
    routing: RoutingPlan,
    /// **节拍器计划**（`transport.metronome_enabled` 的投影）。
    ///
    /// `None` = 关（`metronome_enabled = false`，**默认**）⇒ 实时侧整段咔哒声代码
    /// 不被执行 ⇒ 输出与接线前**逐字节相同**。
    /// `Some(plan)` = 开：点击波形（`sin` + 二次衰减包络，构造期算一次、峰值归一）
    /// 与拍栅格（`PPQ × 4 / 分母` tick、`分子` 拍一小节）随快照一起共享给音频线程。
    ///
    /// 为什么波形在快照里而不是实时侧：`sin` 属 [ADR-0001 D32] 的**超越函数类**，
    /// 只能在构造期算（与 [`TrackParams::pan_gains`] 的 `cos`/`sin`、
    /// [`Self::master_gain`] 的 `exp2` 同一条理由，见 `crate::metronome` 模块文档）。
    metronome: Option<MetronomePlan>,
    /// 逐小节拍号网格（顶层拍号 + `time_signature_map`）；`None` = 恒速 / 单拍号工程。
    ///
    /// 场景量化的"下一条小节线"由引擎在控制面/事件面**现算**，⛔ 不再只拿一个
    /// `TimeSignature` 除到底。本字段随快照不可变，实时侧只读。
    bar_grid: Option<Arc<yeban_model::BarGrid>>,
    /// ⭐ **每轨音频片段摆放表**（任务单 `#135`；`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    ///
    /// 形状与分工见 [`crate::audio_clip`] 的模块文档：
    ///
    /// - **轻数据**：每条摆放只是"绝对帧区间 ＋ 增益 ＋ 素材哈希 ＋ 一个 PCM 细指针"
    ///   （[`crate::audio_clip::AudioClipSpan`] 64 B，堆上；⛔ 不进 `size_of::<Self>()` 的
    ///   字段面，本字段本身只占一个 `BTreeMap` ＝ 24 B）；
    /// - **重数据**：PCM 是 `Arc<[f32]>`，由控制侧解码后经 [`Self::with_audio_asset`]
    ///   注入（⛔ 引擎不读盘、⛔ 回调里不解码）；
    /// - **只收录非空的轨**：一条音频摆放都没有的工程得到**空表** ⇒ 实时侧整段跳过
    ///   ⇒ 输出与接线前**逐位相同**（`#134` 之前的全部判据、三条承重指纹都不动）。
    ///
    /// ⚠ **不携带播放游标**：播放位置由走带的**绝对帧**导出（见 [`crate::audio_clip`]），
    /// 因此本表在快照生命周期内是不可变的、[MODEL-ISO-001] 也不被违反。
    audio_clips: BTreeMap<EntityId, AudioClipSchedule>,
    /// ⭐ **每轨冻结烘焙 PCM**（T-FIX-2005088，冻结 S2；`BTreeMap` ⇒ 迭代顺序确定）。
    ///
    /// 只收录**已冻结且已烘焙**的轨：不在表里的冻结轨 ⇒ 实时侧回退到**原声源**
    /// （合成器/片段照常渲染 —— 烘焙失败时宁可出声也不要整轨静默；烘焙失败
    /// 本身由宿主在武装期响亮报告）。
    /// PCM 由控制侧经 [`Self::with_frozen_audio`] 注入（⛔ 引擎不读盘、
    /// ⛔ 回调里不烘焙）；实时侧按绝对帧切片（见 [`FrozenAudio::slice`]）。
    frozen_audio: BTreeMap<EntityId, FrozenAudio>,
    /// ⭐ 每轨的 **lane 组表**（逐件处理，期 5）：组序 = 模型 `lane_chains` 原序。
    ///
    /// 只收录 `lane_chains` 非空的轨：不在表里的轨 ⇒ 实时侧整段走接线前的
    /// 单路渲染 ⇒ 逐位不变。由 [`Self::with_lane_chains`] 附上（生产路径是
    /// [`Self::from_project`]）；它同时把同轨的 lane 键布局交给
    /// [`RoutingPlan::compile_lane_routes`] 求值。
    lane_chains: BTreeMap<EntityId, Vec<LaneGroupParams>>,
    /// ⭐ 与 [`Self::lane_chains`] 同轨同序的**分调度表**：每轨
    /// `组数 + 1` 张（逐组在前、余量最后），由 [`Self::with_schedules`] 在
    /// 附上整轨调度表时用 [`split_lane_schedule`] 切出（与离线切分同式）。
    ///
    /// 只收录 [`Self::lane_chains`] 里的轨；没有整轨调度表的轨得到全空分表。
    lane_schedules: BTreeMap<EntityId, Vec<NoteSchedule>>,
}

impl EngineSnapshot {
    /// 从工程投影出一个快照 [ROAD-M2-002]。
    ///
    /// `revision` 是模型层的提交版本号（单调递增），用于让 UI/日志判断"音频线程是否
    /// 已经追上"。
    ///
    /// 节点延迟**自动**从**两处**读取 [ARCH-PDC-001]：
    ///
    /// 1. 模型字段 `DeviceDefinition::latency_samples` 的设备链之和
    ///    （[`LatencyTable::from_project`]）；
    /// 2. 母线总线限制器的固定 33 帧（[`crate::mixer::BUS_LIMITER_LATENCY_FRAMES`]），
    ///    **只在限制器开启时**加到 `master` 节点上 [ADR-0001 D44(b)]。
    ///
    /// ⚠ **默认关**（任务单 `#302`）：本入口**不**回填那 33 帧，实时侧也**不**跑
    /// 限制器 ⇒ `output_latency() == total_latency()`，监听与导出在样本层对齐。
    /// 需要限制器的调用方用 [`from_project_with_limiter`](Self::from_project_with_limiter)
    /// 显式打开。
    ///
    /// 需要注入测量值/构造合成场景时用
    /// [`from_project_with_latencies`](Self::from_project_with_latencies)
    /// —— 那条路径**不**做第 2 步（延迟表由调用方完全掌控）。
    ///
    /// # Errors
    ///
    /// - [`SnapshotError::NoMasterBus`]：工程没有可用的主总线节点；
    /// - [`SnapshotError::Pdc`]：路由图成环 / 边端点缺失；
    /// - [`SnapshotError::Model`]：`RoutingGraph::validate()` 失败。
    pub fn from_project(project: &YebanProjectV1, revision: u64) -> Result<Self, SnapshotError> {
        Self::from_project_with_limiter(project, revision, false)
    }

    /// 同 [`from_project`](Self::from_project)，但可显式打开/关闭**母线限制器**。
    ///
    /// 这是任务单 `#302` 的**唯一开关入口**：
    ///
    /// - `limiter_enabled == false`（默认）：**不**回填 33 帧、实时侧整段旁通
    ///   限制器 ⇒ `output_latency() == total_latency()`，监听与导出在样本层对齐；
    /// - `limiter_enabled == true`：把
    ///   [`crate::mixer::BUS_LIMITER_LATENCY_FRAMES`] 回填到 `master` 的自身延迟
    ///   （[ADR-0001 D44(b)]），实时侧真的跑限制器 ⇒ 输出后移 33 帧；
    ///   `output_latency() == total_latency() + 33`。
    ///
    /// ⚠ 开关**不是工程字段**：它是每次会话/每次渲染的选择，⛔ 不写进
    /// `project.schema.json`（任务单 `#302` 的边界）。
    ///
    /// # Errors
    ///
    /// 同 [`from_project`](Self::from_project)。
    pub fn from_project_with_limiter(
        project: &YebanProjectV1,
        revision: u64,
        limiter_enabled: bool,
    ) -> Result<Self, SnapshotError> {
        let mut latencies = LatencyTable::from_project(project);
        if limiter_enabled {
            // [ADR-0001 D44(b)]：限制器真的在链路上 ⇒ 33 帧必须对 PDC 可见。
            // 它接在总线求和之后，只进 `PdcPlan::output_latency()`，
            // **不**产生任何支路 `D(v)`（判据：`tests/pdc_mix_path.rs` 的 P3）。
            latencies.add(
                project.master_bus_track_id,
                crate::mixer::BUS_LIMITER_LATENCY_FRAMES,
            );
        }
        // T-FIX-2005088（冻结 S2）：冻结轨不走实时器件 ⇒ 自身延迟计 0。
        // 冻结轨的 `D` 因此是 `L_max`（只由其它 live 轨的最大延迟决定），
        // 它的烘焙在 PDC 线里恰好晚 `L_max` ⇒ 与 live 轨对齐。
        // ⚠ 只在**实时**生产路径（`from_project` → 本函数）做：离线入口
        // `from_project_with_tempo` 不走这里，离线仍按真实器件延迟做 PDC
        // （离线真的渲染器件，延迟必须被补偿）。
        for (id, track) in &project.tracks {
            if track.is_frozen() {
                latencies.set(*id, 0);
            }
        }
        let snapshot = Self::from_project_with_latencies(project, revision, &latencies)?;
        Ok(snapshot.with_limiter_enabled(limiter_enabled))
    }

    /// 同 [`from_project`](Self::from_project)，但延迟表由调用方显式提供。
    ///
    /// 用途：离线对账时注入实测延迟、测试时构造"只有一条支路有延迟"的合成场景。
    /// 生产路径应当用 [`from_project`](Self::from_project)，避免出现第二个延迟事实源。
    ///
    /// ⚠ 本函数**不**追加母线限制器的 33 帧：传进来的 `latencies` 原样使用
    /// （那正是"显式注入"的含义）。需要生产口径请用
    /// [`from_project`](Self::from_project)。
    ///
    /// # Errors
    ///
    /// 同 [`from_project`](Self::from_project)。
    pub fn from_project_with_latencies(
        project: &YebanProjectV1,
        revision: u64,
        latencies: &LatencyTable,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo(project, revision, latencies, &project.tempo())
    }

    /// **显式速度图**入口：同 [`from_project`](Self::from_project)，但音符/音频摆放的
    /// tick → 帧换算读传入的 `TempoMap`（分段常速，`#339`，[ADR-0021]）。
    ///
    /// - 空 `tempo_map` ⇒ 与 [`from_project`](Self::from_project) **逐位相同**
    ///   （内部走恒定 BPM 旧路径）。
    /// - 非空 ⇒ 每个音符起点/终点、采样器与 SFZ 的排程、音频片段区间都按
    ///   `TempoMap::frames_at_tick` 换算。
    ///
    /// ⚠ 本函数用于**显式注入**速度图（离线渲染、对账与测试）；实时生产路径
    /// [`from_project`](Self::from_project) 现在同样读 `project.tempo()`，
    /// 两者不再分叉（`T-FIX-2012318`）。
    ///
    /// # Errors
    ///
    /// 同 [`from_project`](Self::from_project)。
    pub fn from_project_with_tempo(
        project: &YebanProjectV1,
        revision: u64,
        tempo: &TempoMap,
    ) -> Result<Self, SnapshotError> {
        Self::from_project_with_latencies_and_tempo(
            project,
            revision,
            &LatencyTable::from_project(project),
            tempo,
        )
    }

    fn from_project_with_latencies_and_tempo(
        project: &YebanProjectV1,
        revision: u64,
        latencies: &LatencyTable,
        tempo: &TempoMap,
    ) -> Result<Self, SnapshotError> {
        let master = project.master_bus_track_id;
        if master.is_nil() || !project.routing_graph.nodes.contains(&master) {
            return Err(SnapshotError::NoMasterBus);
        }
        project.routing_graph.validate()?;

        let mut tracks: BTreeMap<EntityId, TrackParams> = BTreeMap::new();
        let mut tones: BTreeMap<EntityId, ToneParams> = BTreeMap::new();
        // 只收录非空的插入链（见 `EngineSnapshot::inserts` 的字段文档）。
        let mut inserts: BTreeMap<EntityId, InsertParams> = BTreeMap::new();
        // 只收录识别出鼓机的轨道（见 `EngineSnapshot::drums` 的字段文档）。
        let mut drums: BTreeMap<EntityId, DrumsParams> = BTreeMap::new();
        // 只收录 lane_chains 非空的轨道（见 `EngineSnapshot::lane_chains` 的字段文档）。
        let mut lane_chains: BTreeMap<EntityId, Vec<LaneGroupParams>> = BTreeMap::new();
        // ⭐ 模型→快照的**接线**（任务单 `#78`）：`TrackV3.sampler` 只给出一个路径，
        // 引擎⛔ 不读盘、⛔ 不摊平 ⇒ 这里只把"这条轨有一份 SFZ 待摊平"这一**事实**
        // 抄进快照（重数据 [`SfzPlan`] 仍由控制侧解码后经 [`EngineSnapshot::with_sfz`]
        // 注入）⇒ ⭐ 实时侧看不见本表 ⇒ 渲染逐位不变。
        let mut sfz_pending: BTreeMap<EntityId, PendingSfz> = BTreeMap::new();
        // 四件插入器件里卷积混响需要采样率（IR 帧数是 `采样率 ÷ 10` 的
        // 引擎常量，而 IR 本身在**这里**（控制线程的构造期）合成 —— 模型层没有承载
        // 样本数组的字段，理由与两处出处见 `crate::insert` 模块文档 §9.1／§9.2），
        // 延迟需要工程速度（音符同步换算，见设计 §3）。
        let sample_rate = project.audio_config.sample_rate.hz();
        for (id, track) in &project.tracks {
            tracks.insert(*id, TrackParams::from_track(track, latencies.get(id)));
            tones.insert(*id, ToneParams::from_devices(&track.devices));
            let insert = InsertParams::from_devices(&track.devices, sample_rate, project.bpm);
            if !insert.is_empty() {
                inserts.insert(*id, insert);
            }
            if let Some(params) = DrumsParams::from_devices(&track.devices) {
                drums.insert(*id, params);
            }
            if !track.lane_chains.is_empty() {
                lane_chains.insert(
                    *id,
                    track
                        .lane_chains
                        .iter()
                        .map(|chain| LaneGroupParams::from_chain(chain, sample_rate, project.bpm))
                        .collect(),
                );
            }
            // ⭐ 接线：有采样器绑定 ⇒ 记一条**待摊平**（路径原样；⛔ 不读盘、⛔ 不解析）。
            //    阶段 2：八度覆盖一并投影（`effective_octave_override` 已过滤非法值）。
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
        let (schedules, dropped) = project_schedules(project, tempo);
        // ⭐ 任务单 `#135`：`ClipContent::Audio` 的摆放**现在真的进快照**（绝对帧区间 ＋
        // 增益 ＋ 素材哈希）；PCM 仍由控制侧解码后经 [`Self::with_audio_asset`] 注入
        // ⇒ 引擎⛔ 不读盘、回调里⛔ 不解码（见 [`crate::audio_clip`]）。
        let audio_clips = project_audio_clips_with_tempo(project, tempo);
        let bar_grid = if project.time_signature_map.is_empty() {
            None
        } else {
            let grid =
                yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map)
                    .ok_or(SnapshotError::InvalidMeterGrid)?;
            Some(Arc::new(grid))
        };
        Self::from_parts(
            revision,
            project.audio_config.sample_rate.hz(),
            block,
            2,
            master,
            tracks,
            &project.routing_graph,
            latencies,
        )
        .map(|snapshot| {
            snapshot
                .with_lane_chains(lane_chains, &project.routing_graph)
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
    ///
    /// **不含**音符调度表（构造出的是静音快照）；需要发声时用
    /// [`with_schedules`](Self::with_schedules) 附上，或直接用
    /// [`from_project`](Self::from_project)（它会把工程的 MIDI 摆放投影成调度表）。
    ///
    /// # Errors
    ///
    /// 同 [`from_project`](Self::from_project)（不含 `NoMasterBus` 的 nil 判断，
    /// 但仍要求 `master` 在 `routing_graph.nodes` 里）。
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
        // ⭐ 任务单 `#154`：把边编译成实时可消费的计划（构造期允许分配）。
        let routing_plan = RoutingPlan::compile(routing, master, &tracks, pdc.order());
        // 主总线推子：**构造期**算一次（`dB → 线性` 含 `exp2`，属超越函数类，
        // 不进逐样本路径）。口径见 `EngineSnapshot::master_gain` 的字段文档。
        // ⭐ `#299`：`mute` 折成 `0.0`（与离线 `render_core.rs:920` 同口径）。
        let master_gain = tracks.get(&master).map_or(1.0, |params| {
            if params.is_muted() {
                0.0
            } else {
                crate::synth::track_gain(params.volume_db())
            }
        });
        // ⭐ `#299`：主总线声相与每条总线节点的输出级 —— 都只在**构造期**算
        //（`cos`/`sin` 属超越函数类；`any_solo` 扫全部非 master 轨）。
        // 低层构造默认律；生产路径由 `from_project` 随后的 `with_pan_law` 按
        // `audio_config.pan_law` 重算。
        let pan_law = PanLaw::default();
        let (master_pan_left, master_pan_right) = master_pan_of(&tracks, master, pan_law);
        let bus_outputs = bus_output_stages(&tracks, master, &routing_plan, pan_law);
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
            // ⛔ `from_parts` **不**填 SFZ：绑定只能由 [`Self::with_sfz`] 显式注入
            // （模型层没有轨↔SFZ 绑定，见字段文档）。
            sfz: BTreeMap::new(),
            // ⛔ 待摊平项同理：只有 [`Self::from_project`]（模型有 `sampler` 时）或
            // [`Self::with_sfz_pending`] 会填它（任务单 `#78`）。
            sfz_pending: BTreeMap::new(),
            pan_law,
            master_gain,
            master_pan_left,
            master_pan_right,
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
            // ⛔ `from_parts` **不**填音频片段：摆放只能由 [`Self::from_project`] 投影、
            // PCM 只能由 [`Self::with_audio_asset`] 注入（见 [`crate::audio_clip`]）。
            audio_clips: BTreeMap::new(),
            external_effects: Vec::new(),
            // ⛔ `from_parts` **不**填冻结烘焙：只能由 [`Self::with_frozen_audio`]
            // 注入（见 [`FrozenAudio`]）。
            frozen_audio: BTreeMap::new(),
            // ⛔ `from_parts` **不**填 lane 组表：只能由 [`Self::with_lane_chains`]
            // 附上（它同时求值 lane 键路由，两件事必须同源）。
            lane_chains: BTreeMap::new(),
            lane_schedules: BTreeMap::new(),
        })
    }

    /// 附上音符调度表（构造期**允许分配**：这一步在控制线程上）。
    ///
    /// `dropped` 是构造调度表时因容量上限丢弃的音符条数
    /// （见 [`crate::synth::MAX_NOTES_PER_TRACK`]）。
    #[must_use]
    pub fn with_schedules(
        mut self,
        schedules: BTreeMap<EntityId, NoteSchedule>,
        dropped: u64,
    ) -> Self {
        self.scheduled_notes = schedules.values().map(NoteSchedule::len).sum();
        self.note_schedule_drops = dropped;
        self.schedules = schedules;
        // ⭐ 期 5：lane 分调度表与整轨表**同源同刻**切出（切分式见
        // [`split_lane_schedule`]）；没有整轨表的 lane 轨得到全空分表。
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
    /// （构造期允许分配）。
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
    ///
    /// 形状照 [`Self::with_inserts`]：消费式构造器、整表替换。附带求值 lane
    /// 键路由：布局（组键集 ＋ 目的组武装位）与组表**同源**产出后交给
    /// [`RoutingPlan::compile_lane_routes`]（需要路由图，故多收一个 `graph`）。
    ///
    /// ⚠ 调用序：必须在 [`Self::with_schedules`] **之前**（分调度表在那一步
    /// 按本表切分）。生产路径 [`Self::from_project`] 已按此序接线。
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
    ///
    /// 不在表里的轨道在实时侧退回**旁通** ⇒ 逐位不变（这是默认口径）。
    /// ⭐ T-FIX-2005304：给一个节点附上**已激活的 CLAP 效果器**（GUI 实时执行）。
    ///
    /// 同一节点只保留**第一台**（与离线 `hosted_effect_index` 的首台胜出口径一致）；
    /// 后续同节点调用覆盖前一台（控制面重载时的确定性更新）。⛔ 不读盘、不加锁：
    /// 实例由调用方在控制线程装载后按值移入。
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
    /// 不重新装载插件，插件的延迟线／振荡器状态跨快照连续）。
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

    /// 同 [`Self::with_external_effect_slot`]，但把**实时通道额外延迟**（例如 VST3
    /// 子进程的一块传输）追加到该节点自身延迟，并按同一路由拓扑重算逐边 PDC。
    ///
    /// `extra_samples` 只应是"模型里还没有的那一段"；插件自报延迟已经在设备链的
    /// `latency_samples` 里，⛔ 不要重复加。重算失败 ⇒ 原快照不变、错误上传。
    ///
    /// # Errors
    ///
    /// 路由图/延迟表重算 PDC 失败（与 [`Self::from_parts`] 同一组错误）。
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

    /// 某个节点是否挂了外置效果器。
    #[must_use]
    pub fn has_external_effect(&self, track: EntityId) -> bool {
        self.external_effects
            .iter()
            .any(|slot| slot.track() == track)
    }

    /// 附上每轨的音色参数（**引擎侧临时形状**，见 [`crate::synth::ToneParams`]）。
    ///
    /// 不在表里的轨道在实时侧退回**旁通** ⇒ 逐位不变（这是默认口径）。
    #[must_use]
    pub fn with_tones(mut self, tones: BTreeMap<EntityId, ToneParams>) -> Self {
        self.tones = tones;
        self
    }

    /// 附上每轨的**插入链**（**引擎侧临时形状**，见 [`crate::insert::InsertParams`]）。
    ///
    /// 不在表里的轨道 ⇒ 插入链为空 ⇒ 实时侧整段跳过 ⇒ 逐位不变（这是默认口径）。
    #[must_use]
    pub fn with_inserts(mut self, inserts: BTreeMap<EntityId, InsertParams>) -> Self {
        self.inserts = inserts;
        self
    }

    /// 附上每轨的**鼓机音源**（**引擎侧临时形状**，见 [`crate::drums::DrumsParams`]）。
    ///
    /// 不在表里的轨道 ⇒ 音源是复音合成器（默认口径）⇒ 逐位不变。
    #[must_use]
    pub fn with_drums(mut self, drums: BTreeMap<EntityId, DrumsParams>) -> Self {
        self.drums = drums;
        self
    }

    /// ⭐ **附上"每轨有一份 SFZ 待摊平"这一事实**（任务单 `#78`；见 [`Self::sfz_pending`]
    /// 的字段文档）。
    ///
    /// 形状照 [`Self::with_tones`] / [`Self::with_drums`]：消费式构造器、整表替换。
    /// ⚠ 它**只搬路径字符串**：⛔ 不读盘、⛔ 不解析、⛔ 不摊平、⛔ 不产生运行期对象
    /// （分配只到 `String` 为止，且发生在控制线程的构造期）。
    #[must_use]
    pub fn with_sfz_pending(mut self, pending: BTreeMap<EntityId, PendingSfz>) -> Self {
        self.sfz_pending = pending;
        self
    }

    /// ⭐ **给一条轨注入 SFZ 音源**（摊平后的区域表 ＋ PCM）。
    ///
    /// ⚠ 本函数是 **API**、⛔ 不是模型语义：模型的 `TrackV3.sampler` 只给**路径**
    /// （登记在 `R731`），而"把路径摊平"要读盘 ＋ 解码 ⇒ 那是**控制侧**的活
    /// （见 [`PendingSfz`] 的分工说明与本函数的"取代"语义）。
    ///
    /// 形状照 [`Self::with_tones`] / [`Self::with_drums`]：**消费式**构造器、返回 `Self`。
    /// 多次调用**累加**（同一轨再调一次 ⇒ 覆盖该轨那一份）。
    ///
    /// ⛔ 本函数**不**摊平（那是 [`SfzPlan::prepare`]，控制线程的构造期）—— 它只把
    /// 已经建好的摊平表**按值移进**本快照（快照自身由 `Arc` 共享）⇒ **边界零分配**（红线 7）。
    ///
    /// ⭐ **摊平表取代待摊平项**：同一条轨若在 [`Self::sfz_pending`] 里有一条待摊平项，
    /// 本函数会把它**移除**（"已经有摊平表了" ⇒ 控制侧⛔ 不必也不会重复解码那条轨）。
    ///
    /// ⚠ 不在表里的轨道 ⇒ 音源照旧（鼓机优先，否则复音合成器）⇒ **逐位不变**。
    #[must_use]
    pub fn with_sfz(mut self, track: EntityId, plan: SfzPlan) -> Self {
        self.sfz_pending.remove(&track);
        self.sfz.insert(track, plan);
        self
    }

    /// 显式设置“母线限制器是否真的跑”（任务单 `#302`；见 [`Self::limiter_enabled`]）。
    ///
    /// ⚠ 只给 [`Self::from_project_with_limiter`] 与判据用：它**不**改 `PdcPlan`
    /// （33 帧回填是构造期在延迟表上做的）。单独调用本函数不会让输出后移 33 帧，
    /// 也不会让 `output_latency()` 多 33 帧 —— 两者必须由同一个构造入口保证一致。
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
    ///
    /// ⭐ `#299`：律变了 ⇒ **主总线声相**与**每条总线节点的输出级**都要重算
    /// （它们的 `(pan_l, pan_r)` 是构造期展开的 `cos/sin`）。重算在控制线程，
    /// 实时侧只读结果。
    #[must_use]
    pub fn with_pan_law(mut self, law: PanLaw) -> Self {
        self.pan_law = law;
        let (master_pan_left, master_pan_right) = master_pan_of(&self.tracks, self.master, law);
        self.master_pan_left = master_pan_left;
        self.master_pan_right = master_pan_right;
        let bus_outputs = bus_output_stages(&self.tracks, self.master, &self.routing, law);
        self.bus_outputs = bus_outputs;
        self
    }

    /// ⭐ **附上每轨音频片段摆放表**（任务单 `#135`；见 [`Self::audio_clips`] 的字段文档）。
    ///
    /// 形状照 [`Self::with_tones`] / [`Self::with_drums`]：消费式构造器、整表替换。
    /// ⚠ 生产路径应当用 [`Self::from_project`]（它把 `ClipContent::Audio` 投影成这张表）；
    /// 本函数是给"离线渲染器/判据显式构造"用的低层入口。
    ///
    /// 它只搬**轻数据**（绝对帧区间 ＋ 增益 ＋ 素材哈希）：⛔ 不读盘、⛔ 不解码。
    /// PCM 必须另经 [`Self::with_audio_asset`] 注入 —— 没有注入的摆放**静音**
    /// （与接线前逐位相同），这是默认口径。
    #[must_use]
    pub fn with_audio_clips(mut self, clips: BTreeMap<EntityId, AudioClipSchedule>) -> Self {
        self.audio_clips = clips;
        self
    }

    /// ⭐ **按素材哈希注入 PCM**（任务单 `#135`；控制线程，允许分配）。
    ///
    /// 把**所有**引用 `asset` 的摆放接上同一份 [`AudioPcm`]（`Arc` 克隆一次，之后
    /// 音频线程只解引用 ⇒ 回调内零分配）。返回 `Self` 供链式调用；"接上了几条"由
    /// [`Self::audio_pcm_spans`] 读出（⛔ 不静默）。
    ///
    /// 多次调用**累加**（不同素材各注各的；同一素材再注一次 ⇒ 覆盖该素材那一份）。
    ///
    /// # Errors
    ///
    /// - [`AudioClipError::SampleRateMismatch`]：素材采样率与本快照不一致 ——
    ///   引擎**不重采样**（那是 `yeban-decode` 的活），宁可拒绝也不改标签/丢帧。
    ///
    /// ⚠ 采样率不符时快照**原样返回**（没有任何摆放被接上）：调用方必须处理 `Err`，
    /// ⛔ 不要把它当成"注入成功但静音"。
    pub fn with_audio_asset(
        mut self,
        asset: &AssetHash,
        pcm: AudioPcm,
    ) -> Result<Self, AudioClipError> {
        if pcm.sample_rate() != self.sample_rate {
            return Err(AudioClipError::SampleRateMismatch {
                pcm_rate: pcm.sample_rate(),
                snapshot_rate: self.sample_rate,
            });
        }
        let pcm = Arc::new(pcm);
        for schedule in self.audio_clips.values_mut() {
            schedule.attach_pcm_transformed(asset, &pcm)?;
        }
        Ok(self)
    }

    /// 附上**冻结轨的烘焙 PCM**（T-FIX-2005088，冻结 S2；构造期，允许分配）。
    ///
    /// 多次调用**累加**（不同轨各注各的；同一轨再注一次 ⇒ 覆盖那一份）。
    /// 注入即**武装**：下一次渲染起该轨的实时源就是这份烘焙（插入链跳过，
    /// 见 `rt::render_branch` 的冻结分支）。
    ///
    /// # Errors
    ///
    /// - [`FrozenAudioError::SampleRateMismatch`]：烘焙采样率与本快照不一致 ——
    ///   引擎**不重采样**，宁可拒绝也不改标签/丢帧；
    /// - [`FrozenAudioError::TrackNotFrozen`]：目标轨在本快照里未冻结。
    ///
    /// ⚠ 任一失败时快照**原样返回**（不注入）：调用方必须处理 `Err`，
    /// ⛔ 不要把它当成"注入成功但静音"。
    pub fn with_frozen_audio(
        mut self,
        track: EntityId,
        audio: FrozenAudio,
    ) -> Result<Self, FrozenAudioError> {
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
        Ok(self)
    }

    /// 某轨的冻结烘焙 PCM（`None` = 未冻结或未烘焙 ⇒ 实时侧走原声源）。
    #[must_use]
    pub fn frozen_audio(&self, track: &EntityId) -> Option<&FrozenAudio> {
        self.frozen_audio.get(track)
    }

    /// 覆盖工程速度（**投影自 `YebanProjectV1::bpm`**；低层构造默认 120 BPM）。
    ///
    /// 非有限值 / 越界值在这里**不被**钳位：钳位是走带侧 [`crate::transport::Transport::arm`]
    /// 的兜底（它必须对任何输入都不 panic）。快照保留模型给的原值，这样"模型里写了什么"
    /// 与"引擎看到了什么"是同一份事实。
    #[must_use]
    pub const fn with_bpm(mut self, bpm: f64) -> Self {
        self.bpm = bpm;
        self
    }

    /// 附上工程的**速度图投影**（`TempoMap` ⇒ 实时可消费的整数速度点）。
    ///
    /// 空表 ⇒ `tempo_points = None`，走带与 [`Self::with_bpm`] 的恒定路径逐位相同。
    /// 非空 ⇒ tick 0 的基准段也作为一个点写进切片；`frame` 用模型层
    /// [`TempoMap::frames_at_tick`] 在控制线程算好（实时侧⛔ 不建前缀表、不加锁）。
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
    ///
    /// `None` = 关（低层构造 [`Self::from_parts`] 的默认值）⇒ 实时侧整段跳过
    /// ⇒ 输出逐位不变。构造期**允许分配/超越函数**：这一步在控制线程上。
    #[must_use]
    pub fn with_metronome(mut self, metronome: Option<MetronomePlan>) -> Self {
        self.metronome = metronome;
        self
    }

    /// 改写快照修订号（内容变了 ⇒ 修订号必须变）。
    ///
    /// 实时侧的武装段以 `revision` 为门（`armed_revision != Some(revision)` 才重武装）⇒
    /// 任何只改内容的快照衍生（例如 [`Self::with_metronome`] 的瞬态覆盖）都必须经这里
    /// 烙一个新修订号，否则实时侧永远看不到这次改动（T-FIX-748 实测：只换计划不换
    /// 修订号 ⇒ 读者切了快照、武装段却整段跳过、节拍器一声不响）。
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
    ///
    /// 判据用它断言"模型字段真的投影进了快照"，而不必从音频输出反推。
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
    ///
    /// 返回借用；实时侧把同一份切片交给
    /// [`crate::transport::Transport::advance_frames_with_tempo`] /
    /// [`crate::transport::Transport::seek_with_tempo`]。`Transport` **不保存**
    /// 指向它的指针 ⇒ 回调内不增删引用计数、也没有悬垂指针。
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
    /// 同序）；没有该轨时为 `None`。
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
    /// 组游标校正与判据对账用）。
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
    ///
    /// ⚠ **引擎侧临时形状**：见字段文档与 [`crate::synth::ToneParams`]。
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
    ///
    /// ⚠ **引擎侧临时形状**：见字段文档与 [`crate::insert::InsertParams`]。
    /// 判据用它断言"模型层的效果器设备真的投影进了快照"，而不必从音频输出反推
    /// （与 [`Self::tones`] / [`Self::metronome`] 同族）。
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
    /// 混响 / 卷积混响设备，**逐台指名**（轨身份 ＋ 级 ＋ 它本应占的 1 基槽号）。
    ///
    /// 实时侧 `armed_*` 是「前 `n` 项有效」的紧凑前缀，容量外的设备没有位置可放；
    /// 旧行为是 `continue` 静默跳过（效果不生效、`insert_*_frames` 也只是不增长）。
    /// 本方法是快照自带的装载回执：控制线程可在发布前/后读出**具体是哪条轨、
    /// 哪一级、第几号槽**被容量挡住；实时侧的同一条事实另见
    /// [`crate::rt::EngineStats::insert_reverb_capacity_drops`] /
    /// [`crate::rt::EngineStats::insert_convolution_capacity_drops`]（只计数，
    /// 因为音频线程不能分配回执）。
    ///
    /// 主总线**不在**丢弃集里：池多出来的第 `PDC_SLOTS + 1` 格专门留给它。
    /// 返回值按轨身份（`BTreeMap` 迭代顺序）稳定，混响/卷积各自独立计槽号。
    /// 控制线程调用；分配只发生在这一次查询里，⛔ 不在音频回调上。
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
    /// [MODEL-AST-003]）。
    ///
    /// ⚠ **引擎侧临时形状**：见字段文档与 [`crate::drums::DrumsParams`]。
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
    ///
    /// ⚠ **重数据**（带区域表与 PCM）：见 [`Self::sfz`] 的字段文档。
    #[must_use]
    pub const fn sfz(&self) -> &BTreeMap<EntityId, SfzPlan> {
        &self.sfz
    }

    /// ⭐ 单轨的 SFZ 音源（没有该轨时为 `None` ⇒ 实时侧照旧：鼓机优先，否则复音）。
    ///
    /// 实时侧的唯一用途是把它投影成 `render_track` 的 `sfz` 参数
    /// （[`SfzPlan::prepared`]），⛔ 不 clone 里面的 `Vec`。
    #[must_use]
    pub fn sfz_plan(&self, id: &EntityId) -> Option<&SfzPlan> {
        self.sfz.get(id)
    }

    /// ⭐ 全部轨道的**音频片段摆放表**（只含非空轨；`BTreeMap` ⇒ 顺序确定 [MODEL-AST-003]）。
    ///
    /// 形状与分工见 [`Self::audio_clips`] 的字段文档与 [`crate::audio_clip`]。
    #[must_use]
    pub const fn audio_clips(&self) -> &BTreeMap<EntityId, AudioClipSchedule> {
        &self.audio_clips
    }

    /// ⭐ 单轨的音频片段摆放表（没有该轨的音频摆放时为 `None` ⇒ 实时侧整段跳过）。
    ///
    /// 实时侧的唯一用途是把它交给 [`crate::audio_clip::mix_into`]（⛔ 不 clone 任何 PCM）。
    #[must_use]
    pub fn audio_clip_schedule(&self, id: &EntityId) -> Option<&AudioClipSchedule> {
        self.audio_clips.get(id)
    }

    /// ⭐ 全快照的音频 **span 条数**（诊断/判据用）。
    ///
    /// ⚠ `#249` 之后这是 **span 数**，⛔ 不是摆放数：一个循环摆放会展开成 N 个 span。
    /// 要读"工程里摆了几个音频片段"用 [`Self::audio_placements`]（两个口径分开报）。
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
    ///
    /// 与 [`Self::audio_spans`] 是两个口径：一个循环摆放 ⇒ `placements = 1`、
    /// `spans = N`（`#241` 在 MCP 的 `audioClips` 上踩过同一坑）。
    #[must_use]
    pub fn audio_placements(&self) -> usize {
        self.audio_clips
            .values()
            .map(AudioClipSchedule::placements)
            .sum()
    }

    /// ⭐ 全快照里**已注入 PCM** 的音频 span 条数。
    ///
    /// "有 span"与"span 能发声"是两件事：前者由 [`Self::audio_spans`] 读，后者由本函数读
    /// ⇒ 注入失败/漏注不会被读成"静音的 span"，而是读成 `0`（⛔ 不静默）。
    #[must_use]
    pub fn audio_pcm_spans(&self) -> usize {
        self.audio_clips
            .values()
            .map(AudioClipSchedule::pcm_spans)
            .sum()
    }

    /// ⭐ 全部音轨的 **SFZ 待摊平项**（只带路径；`BTreeMap` ⇒ 迭代顺序确定 [MODEL-AST-003]）。
    ///
    /// ⚠ **轻数据**（几个路径字符串，⛔ 无区域表、⛔ 无 PCM）：它的语义是"**控制侧还欠
    /// 这几条轨一次摊平**"。见 [`Self::sfz_pending`] 的字段文档与 [`PendingSfz`] 的分工图。
    #[must_use]
    pub const fn sfz_pending(&self) -> &BTreeMap<EntityId, PendingSfz> {
        &self.sfz_pending
    }

    /// ⭐ 单轨的 SFZ 待摊平项（`None` = 这条轨**没有** SFZ 绑定**或**它已经摊平了
    /// ⇒ 后者看 [`Self::sfz_plan`]）。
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
    /// `mute` 折成 `0.0`）。
    ///
    /// 口径（含"`mute` ⇒ 0 / 不看 `solo`、`solo_safe` / 不看 `pan`"以及 `master`
    /// 不在 `tracks` 里的退化情形）见字段文档。实时侧唯一的用途是**一次乘**
    /// （`rt::scale_bus`）。
    #[must_use]
    pub const fn master_gain(&self) -> f32 {
        self.master_gain
    }

    /// 主总线**输出级声相**的左声道线性增益（任务单 `#299`；构造期
    /// [`centered_pan_gains`]）。`pan == 0` ⇒ **逐位** `1.0`。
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
    /// 逐下标平行**）；越界 ⇒ `None`。
    ///
    /// 实时侧用 `Option<&BusOutputStage>` 的 `unwrap_or_default()`（恒等）兜底
    /// ⇒ 越界**不 panic**、也不改变任何样本。
    #[must_use]
    pub fn bus_output_stage(&self, slot: usize) -> Option<&BusOutputStage> {
        self.bus_outputs.get(slot)
    }

    /// 全部总线输出级（与 `routing().slots()` 同长；判据/诊断用）。
    #[must_use]
    pub fn bus_outputs(&self) -> &[BusOutputStage] {
        &self.bus_outputs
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
///
/// 为什么值得有一个手写 `Drop`（而不是只靠 `RetireQueue::dropped()`）：
/// 队列的 `dropped()` 记的是"主线程**出队**了几条"，而**释放**（`Arc` 强引用归零 ⇒
/// 真正的 `dealloc`）可能发生在任何人身上。把 `Drop` 变成可观测事件之后，
/// "音频线程释放 0 个"与"创建数 = 释放数 + 存活数"才是**测出来的**。
/// 详见 [`release_probe`] 模块文档。
impl Drop for EngineSnapshot {
    fn drop(&mut self) {
        release_probe::note_release();
    }
}

/// ⭐ **延音踏板控制器号**（MIDI 1.0：CC 64，`Damper Pedal / Sustain`）。
pub const SUSTAIN_PEDAL_CC: u8 = 64;

/// ⭐ **踏板通断阈值**（MIDI 1.0：`0..=63` = 抬起，`64..=127` = 踩下）。
///
/// 半踏板（`0 < v < 64`）不走这个阈值 —— 它的保持量由 [`pedal_hold_end_tick`] 里的
/// 深度比单独算；阈值只决定"全踏板何时算抬起"。
pub const SUSTAIN_PEDAL_ON_THRESHOLD: f32 = 64.0;

/// 取一条轨的延音踏板泳道（`MidiCc{64}`），**读通且有点的才算**。
///
/// `read_enabled == false` ⇒ 引擎求值入口返回"无自动化值"（与
/// `yeban-model` 的 `automation_value_at` 同一条口径）⇒ 踏板视为不存在；
/// 空泳道同理。`None` ⇒ 本轨音符行为与接线前逐位相同。
///
/// ⭐ **多通道合并规则（T-FIX-2014075，ADR-0071 D1）**：同一轨上所有 CC64 泳道
/// （`channel:None` 与各 `channel:Some(ch)`，含导入的通道泳道与画出/工具创建的
/// 无通道泳道）中，取读通且有点的，按 tick 逐点取最大值合并为一条等效踏板曲线
/// （并集 tick；每 tick 的值 = 各泳道在该 tick 的 `value_at` 插值之最大值；点间
/// 线性）。语义：任一通道踩下即踏板踩下，抬起以最后抬起的通道为准；不丢弃任何
/// 通道的数据。单条泳道时直接克隆返回（与修前逐位相同）。
fn sustain_pedal_lane(track: &TrackV3) -> Option<AutomationLane> {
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
        return Some(lanes[0].clone());
    }
    // 多通道合并：并集 tick 上逐点取最大值（各泳道的插值，不丢弃任一通道）。
    let mut ticks: BTreeSet<u64> = BTreeSet::new();
    for lane in &lanes {
        ticks.extend(lane.points.values().map(|point| point.tick));
    }
    let mut points: BTreeMap<EntityId, AutomationPoint> = BTreeMap::new();
    for tick in ticks {
        let value = lanes
            .iter()
            .filter_map(|lane| lane.value_at(tick))
            .fold(f32::NEG_INFINITY, f32::max);
        let id = EntityId::new();
        points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value,
                curve: CurveType::Linear,
            },
        );
    }
    Some(AutomationLane {
        target: AutomationTarget::MidiCc {
            track_id: track.id,
            controller: SUSTAIN_PEDAL_CC,
            channel: None,
        },
        points,
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    })
}

/// ⭐ **延音踏板保持终点**（ADR-0071）：音符在 `note_end_tick` 松键时，CC64 泳道
/// 把它的发声终点延到哪里。纯函数、确定性（同一泳道同一终点 ⇒ 同一输出）。
///
/// # 语义
///
/// 设 `v` = 泳道在 `note_end_tick` 处的值（`AutomationLane::value_at`：点间线性
/// 插值、区间外保持端点值，与渲染侧 `CcProbe` 同一个求值口径）：
///
/// - `v <= 0` ⇒ 踏板完全抬起，终点不动；
/// - `v >= 64` ⇒ **全踏板**：终点延到踏板抬起处 —— 曲线首次跌破 `64` 的 tick
///   （相邻点对之间的线性弦上求交点；`Linear` 段精确，缓动段为弦近似）；
///   踏板到数据末仍未抬起 ⇒ 延到 `track_end_tick`（本轨内容末 tick）；
/// - `0 < v < 64` ⇒ **半踏板**：终点延到曲线**回到 0** 的 tick，但保持区间按深度比
///   `v / 64` 线性缩放（`v → 0` 时延量 → 0，`v → 64` 时延量 → 全踏板量，
///   **连续无跳变**）；同样以 `track_end_tick` 为上限。
///
/// # 边界
///
/// - 终点**不短于**原终点（`track_end_tick < note_end_tick` 的退化情形也不回缩）；
/// - 摆放裁剪**不管**踏板延量：摆放裁的是**记谱时值**（`project_schedules` 第 1 条），
///   踏板延的是**发声终点**；上限只由踏板抬起 tick 与本轨内容末 tick 定。
#[must_use]
pub fn pedal_hold_end_tick(lane: &AutomationLane, note_end_tick: u64, track_end_tick: u64) -> u64 {
    let Some(value) = lane.value_at(note_end_tick) else {
        return note_end_tick;
    };
    if value <= 0.0 || value.is_nan() {
        return note_end_tick;
    }
    // 全踏板看"跌破 64"，半踏板看"回到 0"。
    let threshold = if value >= SUSTAIN_PEDAL_ON_THRESHOLD {
        SUSTAIN_PEDAL_ON_THRESHOLD
    } else {
        0.0
    };
    // 拐点表：（松键点，插值）＋ 之后全部点。首个"从阈值之上跨到阈值之下"的
    // 相邻点对即抬起处；松键点本身已在插值段上 ⇒ 弦与真实段共线（Linear 精确）。
    let mut knots: Vec<(u64, f32)> = vec![(note_end_tick, value)];
    knots.extend(
        lane.points_in_tick_order()
            .into_iter()
            .filter(|point| point.tick > note_end_tick)
            .map(|point| (point.tick, point.value)),
    );
    let mut release_tick: Option<u64> = None;
    for pair in knots.windows(2) {
        let [(tick0, value0), (tick1, value1)] = pair else {
            continue;
        };
        let crosses = if threshold > 0.0 {
            *value0 >= threshold && *value1 < threshold
        } else {
            *value0 > threshold && *value1 <= threshold
        };
        if !crosses {
            continue;
        }
        // 线性弦上的交点：`t0 + (v0 - thr) / (v0 - v1) * (t1 - t0)`（`f64`、
        // 四舍五入到 tick；分母恒 > 0：`v0 >= thr > v1` 或 `v0 > 0 >= v1`）。
        let span = tick1.saturating_sub(*tick0) as f64;
        let frac = f64::from(*value0 - threshold) / f64::from(*value0 - *value1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let crossing = (*tick0 as f64 + frac * span).round() as u64;
        release_tick = Some(crossing);
        break;
    }
    // 踏板到数据末仍未抬起 ⇒ 保持到本轨内容末（⛔ 不是无限延长）。
    let release_tick = release_tick.unwrap_or(track_end_tick);
    let held = release_tick.saturating_sub(note_end_tick) as f64;
    // 深度比：全踏板恒为 1；半踏板 `v/64`（`v = 64` 时恰为 1 ⇒ 在阈值处连续）。
    let depth = (value.min(SUSTAIN_PEDAL_ON_THRESHOLD) / SUSTAIN_PEDAL_ON_THRESHOLD) as f64;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let extended = note_end_tick.saturating_add((held * depth).round() as u64);
    extended.max(note_end_tick)
}

/// 把工程的 MIDI 摆放投影成"每轨一份已调度音符表"[ROAD-M2-005, ROAD-M2-006]。
///
/// 这是**控制线程**上的纯投影（允许分配、允许超越函数），实时侧只读结果：
///
/// ```text
/// TrackV3.clips ─► ClipPlacement ─► clip_pool[clip_id] 为 Midi ─► BTreeMap<EntityId, MidiNote>
///   │  起点 tick = placement.start_tick + note.start_tick + micro_timing_ticks
///   │  ratchet 把时值等分成 N 个脉冲（整数除法，余数不补）
///   │  probability 用 MidiNote::triggers(project.rng_seed) 做**确定性**判定
///   ▼  tick → sample（一次 f64 换算，IEEE 精确类）
/// ScheduledNote { start_sample, end_sample, phase_inc, freq_hz, gain }
/// ```
///
/// 语义裁决（本切片明确采取的口径，未在规范里定义的都登记在
/// `docs/ledger/engine-sound-notes.md` 的 needs）：
///
/// 1. **音符时值被裁剪到摆放区间** `[start_tick, start_tick + duration_ticks)`；
/// 2. **`loop_config` 不展开**（一个摆放只播一遍），坐标语义待裁决；
/// 3. **力度 0 仍然进调度表**，由 `velocity_gain(0) == 0.0` 让它静音 ——
///    这样"力度 0 不发声"是**增益路径**的判据，而不是"被调度器丢掉"的巧合；
/// 4. **静音/独奏**在构造期折算成增益门（`track_is_audible`）：
///    不可闻的轨道照常触发声部，但增益恒为 0 ⇒ 输出逐位为 0；
///    ⭐ 该门**同时**写进 [`NoteSchedule::track_gain`]（与逐音符那份**同源**）
///    ⇒ SFZ 声部与鼓机/复音**同径**吃到推子/静音/独奏（归属裁决见台账 R711）；
/// 5. **`ClipContent::Audio` 不产生声音**（采样播放/SFZ 尚未接入，见 notes）；
/// 6. 每轨超过 [`MAX_NOTES_PER_TRACK`] 的音符被丢弃并计数。
///
/// ⭐ ⭐ **追加修订段（任务单 `#135`，台账第 278 条：⛔ 不改上面第 5 条的原文）**：
/// 第 5 条描述的是**本单之前**的事实，现仍逐字保留。自 `#135` 起：
///
/// - 音频摆放**不再被 `project_schedules` 消费**——本函数仍然只投影 MIDI（`ClipContent::Midi`），
///   第 5 条对**本函数**依然成立；音频摆放改由 [`crate::audio_clip::project_audio_clips`]
///   投影成**另一张表**（[`EngineSnapshot::audio_clips`]：绝对帧区间 ＋ 增益 ＋ 素材哈希），
///   并在实时逐轨路径里经 [`crate::audio_clip::mix_into`] 累加进该轨的单声道暂存。
/// - ⚠ **仍不发声的情形**（默认口径，逐位不变）：① 控制侧还没注入 PCM
///   （[`EngineSnapshot::with_audio_asset`] 没被调用 ⇒ `audio_clips` 里 `pcm == None`）；
///   ② 走带停住（`running == false` ⇒ 整条音源路径跳过）；③ 声道数不是 1/2 或采样率不符
///   （注入期拒绝，见 [`crate::audio_clip::AudioClipError`]）。
/// - ⚠ 本段的落点**只**是"音频摆放有了一张自己的表"：⛔ 不碰音符调度、⛔ 不碰事件面、
///   ⛔ 不碰持久化 AST、⛔ 不给 [`EngineSnapshot`] 加游标。
///
/// ⭐ ⭐ **追加修订段（任务单 `#246`，台账第 278 条：⛔ 不改上面第 2 条的原文）**：
/// 第 2 条描述的是 `#246` 之前的事实，现仍逐字保留。自 `#246` 起 `loop_config` 由
/// `yeban-model` 的 `ClipPlacement::loop_repeat` / `note_copies` 按 [ADR-0010]
/// D1–D3 展开：区间 `[start, end)` 按 `L = end − start` 平铺
/// `N = ceil((D − start) / L)` 遍，每遍以 `end` 硬切，`start > 0` 时区间之前的内容
/// 播一遍（pickup）；`enabled == false`、`end <= start`、`end >= D`（含恰好覆盖）
/// 仍**逐位单遍**。每条副本逐遍走原来的 ratchet/pulse 路径，副本计入
/// [`MAX_NOTES_PER_TRACK`] 的丢弃计数（[`EngineSnapshot::note_schedule_drops`]）。
/// ⭐ ⭐ **追加修订段（ADR-0071：延音踏板 CC64）**：
/// 第 1 条描述的"摆放裁剪"管的是**记谱时值**，现仍逐字保留。自 ADR-0071 起：
///
/// - 每轨的 `MidiCc{64}` 泳道（读通且有点）在投影期把音符的**发声终点**延后
///   （[`pedal_hold_end_tick`]）：全踏板（`v >= 64`）延到踏板抬起 tick，
///   半踏板（`0 < v < 64`）按 `v/64` 缩放保持区间；无泳道 / 读通关闭 / 空泳道
///   ⇒ 本轨与接线前**逐位相同**；
/// - 只延每份拷贝的**最后一个** ratchet 脉冲（细分节奏不糊成一片）；
/// - 延后终点**不**受摆放区间裁剪（摆放裁的是记谱时值，踏板延的是发声终点），
///   上限只由踏板抬起 tick 与本轨内容末 tick 定；
/// - 终点在 tick 域延、再走 `sample_at` 换算 ⇒ 变速工程同样正确；
///   `held_before`（`trigger=first` / `legato` 的按住数）读的 `end_sample` 已含
///   踏板延量 ⇒ 踏板按住的音符在触发期也被算作"按住"。
fn project_schedules(
    project: &YebanProjectV1,
    tempo: &TempoMap,
) -> (BTreeMap<EntityId, NoteSchedule>, u64) {
    let sample_rate = project.audio_config.sample_rate.hz();
    #[allow(clippy::cast_precision_loss)]
    let sample_rate_f32 = sample_rate as f32;
    let timebase = crate::synth::TickTimebase::new(tempo, sample_rate);
    let any_solo = project.any_solo_excluding_master();
    let mut schedules: BTreeMap<EntityId, NoteSchedule> = BTreeMap::new();
    let mut dropped = 0u64;

    for (id, track) in &project.tracks {
        // ⭐ **单一来源**：⭐ 与声部槽（`SynthEngine::set_track_gain_scales`）调**同一个**
        // 函数 ⇒ ⭐ 两条路按构造一致（⛔ 不在这里各写一遍）。
        let gain = crate::synth::track_gain_scale(
            track.mute,
            track.solo,
            track.solo_safe,
            any_solo,
            track.volume_db,
        );
        // ⭐ B8：轨调律偏移（音分；`None` = 0.0）。与 `gain` 同一次投影、
        // **同一个**音分值 ⇒ 复音（`note.freq_hz`）与 SFZ（调度表 `tune_cents`）
        // 两条路听到的偏移一致；`0.0` ⇒ 乘子恰 `1.0` ⇒ 频率逐位不变。
        let tune_cents = track.tune_offset_cents.unwrap_or(0.0) as f32;
        let tune_ratio = tune_ratio_from_cents(tune_cents);
        let mut notes: Vec<ScheduledNote> = Vec::new();
        // ⭐ `#311b`：本轨的**音高形状旁表**（`ScheduledNote::pitch_shape` 是它的下标）。
        // 一个音符的曲线只在这里建**一次**，它的 `ratchet` 子脉冲与循环副本共享同一下标
        //（`D10`：局部时间各自从自己的起点算 ⇒ 每个副本从 0 重放）。
        let mut pitch_shapes: Vec<PitchShape> = Vec::new();
        // ⭐ ADR-0071：本轨的延音踏板泳道（无 / 读通关闭 / 空 ⇒ `None` ⇒ 本轨逐位不变）
        // 与踏板到数据末仍未抬起时的保持上限（本轨内容末 tick）。
        let pedal_lane = sustain_pedal_lane(track);
        let track_end_tick = track
            .clips
            .values()
            .filter(|placement| !placement.muted)
            .filter_map(|placement| {
                let entry = project.clip_pool.get(&placement.clip_id)?;
                let ClipContent::Midi { notes: pool } = &entry.content else {
                    return None;
                };
                let placement_start = placement.start_tick;
                let placement_end = placement_start.saturating_add(placement.duration_ticks);
                pool.values()
                    .map(|note| {
                        placement_start
                            .saturating_add(note.start_tick)
                            .saturating_add(note.duration_ticks)
                            .min(placement_end)
                    })
                    .max()
            })
            .max()
            .unwrap_or(0);

        for placement in track.clips.values() {
            if placement.muted {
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
                // 确定性概率触发：种子来自工程（`rng_seed`），与调用次数/顺序无关
                // [MODEL-AST-005, ARCH-DET-001]。
                if !note.triggers(project.rng_seed) {
                    continue;
                }
                let ratchet = u64::from(note.ratchet.unwrap_or(1).clamp(1, 16));
                let micro = i128::from(note.micro_timing_ticks.unwrap_or(0));
                // `#339`：弯音的局部时间按**这个音符首次出现的绝对起点**换算
                // （变速工程里同一 tick 偏移对应的帧数取决于它落在哪一段）。
                let anchor_tick = u64::try_from(placement_start + i128::from(note.start_tick))
                    .unwrap_or(u64::MAX);
                // ⭐ `#311b`：弯音/滑音的 `(tick, cents)` 在**构造期**换算成音符局部
                // **样本**偏移（实时侧因此不做 tick 数学）。空曲线 ＋ 无滑音
                // ⇒ `NO_PITCH_SHAPE` ⇒ 本音符与接线前**逐位相同**。
                let pitch_shape = match project_pitch_shape(note, &timebase, anchor_tick) {
                    #[allow(clippy::cast_possible_truncation)]
                    Some(shape) if pitch_shapes.len() < usize::from(NO_PITCH_SHAPE) => {
                        pitch_shapes.push(shape);
                        (pitch_shapes.len() - 1) as u16
                    }
                    _ => NO_PITCH_SHAPE,
                };

                // ⭐ `#246` / [ADR-0010 D5]：循环展开**只**由 `yeban-model` 决定
                // （`ClipPlacement::note_copies_limited`）。没有循环计划时它返回原样一遍
                // ⇒ 本段与展开之前**逐位相同**；副本同样逐遍走下面的 ratchet 与
                // 容量检查（副本计入 `note_schedule_drops`）。
                //
                // ⭐ T-FIX-247：先按**本轨剩余容量**截断物化，⛔ 不再让
                // `Vec::with_capacity(repeat.iterations)` 直接信任工程字段。
                // 被省略的副本只做整数计数，不生成、不遍历 ⇒ `D=10^7 / loop 0..1`
                // 也只在投影期分配 ≤ `MAX_NOTES_PER_TRACK` 份。
                let remaining = MAX_NOTES_PER_TRACK.saturating_sub(notes.len());
                let batch =
                    placement.note_copies_limited(note.start_tick, note.duration_ticks, remaining);
                dropped = dropped.saturating_add(batch.omitted.saturating_mul(ratchet));
                for (copy_start, copy_duration) in batch.copies {
                    let step = (copy_duration / ratchet).max(1);
                    let offset = i128::from(copy_start) + micro;

                    for pulse in 0..ratchet {
                        #[allow(clippy::cast_possible_wrap)]
                        let raw_start = placement_start + offset + (pulse * step) as i128;
                        let start_tick =
                            raw_start.clamp(0, placement_end).min(i128::from(u64::MAX));
                        let end_tick = (start_tick + i128::from(step))
                            .min(placement_end)
                            .min(i128::from(u64::MAX));
                        if end_tick <= start_tick {
                            continue;
                        }
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let (start_tick, end_tick) = (start_tick as u64, end_tick as u64);
                        // ⭐ ADR-0071：延音踏板只延每份拷贝的**最后一个**脉冲
                        // （`ratchet` 细分节奏不糊）；终点在 tick 域延、再换算成帧。
                        // 无踏板泳道时 `pedal_lane` 为 `None` ⇒ 这一行不执行。
                        let end_tick = if pulse + 1 == ratchet {
                            pedal_lane.as_ref().map_or(end_tick, |lane| {
                                pedal_hold_end_tick(lane, end_tick, track_end_tick)
                            })
                        } else {
                            end_tick
                        };
                        let (Some(start_sample), Some(end_sample)) =
                            (timebase.sample_at(start_tick), timebase.sample_at(end_tick))
                        else {
                            continue;
                        };
                        if end_sample <= start_sample {
                            continue;
                        }
                        // 手动相位对齐：片段采样偏移在 tick→帧换算**之后**加，起点夹到 0，
                        // 时值不变（与 `micro_timing_ticks` 的"夹起点、保时值"同一条口径；
                        // 与 app `export_wav::shift_note_span` 同解）。
                        let offset = i64::from(placement.offset_samples.unwrap_or(0));
                        let duration = end_sample.saturating_sub(start_sample);
                        let start_sample =
                            u64::try_from((i128::from(start_sample) + i128::from(offset)).max(0))
                                .unwrap_or(u64::MAX);
                        let end_sample = start_sample.saturating_add(duration);
                        if notes.len() >= MAX_NOTES_PER_TRACK {
                            dropped = dropped.saturating_add(1);
                            continue;
                        }
                        notes.push(
                            ScheduledNote::new(
                                start_sample,
                                end_sample,
                                note.pitch,
                                note.velocity,
                                note_to_hz(f32::from(note.pitch)) * tune_ratio,
                                velocity_gain(note.velocity) * gain,
                                sample_rate_f32,
                            )
                            .with_pitch_shape(pitch_shape),
                        );
                    }
                }
            }
        }

        // 排序 ⇒ 实时侧的单调游标成立（`BTreeMap` 顺序不等于时间顺序）。
        // 稳定排序 + 全序 key ⇒ 迭代顺序与平台无关 [MODEL-AST-003]。
        notes.sort_by_key(|note| (note.start_sample(), note.pitch(), note.end_sample()));
        // ⭐ 轨增益门**一并**写进调度表（与上面 `velocity_gain(v) * gain` 里那一份
        // **同一个来源**）：鼓机/复音读含轨门的 `note.gain`，SFZ 声部读这里的
        // `track_gain`（力度那一半由乐器层拥有 ⇒ ⛔ 不重复计）。
        schedules.insert(
            *id,
            NoteSchedule::from_sorted(notes)
                .with_track_gain(gain)
                .with_tune_cents(tune_cents)
                // ⭐ `#311b`：旁表随调度表一起进快照（空表 ⇒ 复音支路传 `None` 探针）。
                .with_pitch_shapes(pitch_shapes),
        );
    }

    (schedules, dropped)
}

/// ⭐ 把一个音符的**弯音曲线 ＋ 滑音**投影成 [`PitchShape`]（`#311b`，构造期一次）。
///
/// - 坐标：模型层的 `tick` 是**音符局部**的（`ADR-0012` D1），这里乘
///   `samples_per_tick` 并四舍五入（与 `tick_to_sample` 同一个算式）⇒ 播放侧的
///   局部时间从每个 `ScheduledNote` 自己的 `start_sample` 算起（`D10`：副本/子脉冲
///   各自从 0 重放）。
/// - 空（无弯音点且无滑音）⇒ `None`（投影**不建表项**，下标保持 `NO_PITCH_SHAPE`）。
/// - 任一 `tick → 样本` 换算失败（非法 BPM/采样率组合）⇒ 整个形状 `None`：
///   与投影对非法音符的既有处置（`tick_to_sample` 返回 `None` 就跳过）同口径，
///   ⛔ 不发明一个"半个形状"。
/// - 滑音的 `target_cents = (target_pitch − pitch) × 100`：十二平均律里一个半音
///   **恰好** 100 音分 ⇒ 端点精确（`D9`）。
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
///
/// 为什么不用 `fetch_add`：`AtomicU64` 没有饱和加法，而"计数溢出回绕"会把一条
/// "健康读数"变成一条**看似回到 0 的谎报**（`docs/ledger/engine-stats-notes.md` §判据⑥）。
/// CAS 循环无锁、无分配 —— 它只在**控制线程**的 `drain`/`prune` 路径上跑（不在渲染热路径）。
fn saturating_bump(counter: &AtomicU64, delta: u64) -> u64 {
    if delta == 0 {
        return counter.load(Ordering::Acquire);
    }
    // 手写 CAS 循环（而不是 `fetch_update`）：它是 stable 上恒久可用的形式，
    // 不受某一个工具链版本对 `fetch_update` 改名/弃用的影响（本仓库钉 1.99.0）。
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
///
/// 存在的理由（[MUST-GATE-012] 的观测面，`needs` N2/N5 的落地）：
/// [`RetireQueue`] 自己的计数只有**队列持有者**（控制线程）读得到，而"控制面必须能看见的
/// 引擎健康读数"要能从**渲染驱动**（[`crate::rt::EngineRuntime::stats`]）读到 ——
/// 而驱动只拿得到生产端。于是把计数放进一个与 [`RetireProducer`] 共享的 `Arc` 结构：
///
/// | 字段 | 谁写 | 语义 | 单调性 |
/// | :--- | :--- | :--- | :--- |
/// | `pushed` | 音频线程 `push` 成功（+1，一次 `fetch_add`） | 累计**成功入队**的条数 | 单调不减（占用以队列容量为界 ⇒ 不会回绕） |
/// | `drained` | 控制线程 `drain` | 累计真正出队并 `Drop` 的条数 | 单调不减（饱和） |
/// | `drain_calls` | 控制线程 `drain` | 累计**非空** `drain` 调用次数 | 单调不减（饱和） |
/// | `foreign_drains` | 控制线程 `drain` | 在释放归属线程之外发生的非空 `drain` 次数 | 单调不减（饱和） |
/// | `release_thread_is_owner` | 控制线程**首个**非空 `drain` | 首个执行释放的线程是否即归属线程 | 只可能 `true → false` |
///
/// # 为什么 `pending` 是**两个单调量之差**，而不是一个被 `drain` 覆写的量规
///
/// 第一版（`line/engine-stats`）把 `pending` 做成了一个量规：`push` 成功 `+1`，
/// `drain` 之后**覆写**为"出队后的真实剩余"。那个覆写与音频线程的 `+1` **不是原子的**：
///
/// ```text
///   控制线程                                    音频线程
///   ────────────────────────────────────────    ─────────────────────────
///   ① 求值实参 self.consumer.slots() = R
///      （此后还要跑两条饱和 CAS 才 store）
///                                              ② inner.push(X)   ← 环里有 X 了
///                                              ③ note_push()     ← 量规 +1
///   ④ pending.store(R)                        ← ② 的 +1 被**永久盖掉**
/// ```
///
/// ① 与 ④ 之间隔着 `drain_calls` / `drained` 两条 CAS 循环（[`saturating_bump`]），
/// 在两条线程抢同一条缓存行时这是一个**几百纳秒**的窗口 —— 于是镜像会**永久**少记一条，
/// 而"静止点上镜像 == 权威"的判据当场变红（CI 实测 `retire_pending 镜像=512 权威=513`）。
///
/// 修法：两个方向都做成**只增不减**的计数（`pushed` / `drained`），
/// [`pending`](Self::pending) 取 `pushed.saturating_sub(drained)` —— 没有任何
/// "读旧值再覆写"的步骤，于是**不存在**能丢掉一次 `+1` 的窗口；静止点上它与
/// `Consumer::slots()` 恒等。代价是失去"覆写自愈"：那个自愈只在**下一次** drain 生效，
/// 而"最后一轮 drain 之后到静止点之间"根本没有下一次 —— 所以它不是保险，是缺陷来源。
/// 现在改成"按构造不可能漂"，并由 `snapshot_retire_churn` 的静止点判据 + 本模块的
/// 并发见证单测（`pending_mirror_stays_exact_while_a_drain_races_a_push`）钉住。
///
/// **零锁、零分配**：全是原子 `load`/`store`/CAS。`pushed` 的 `+1` 用一次 `fetch_add`
/// （占用以队列容量为界 ⇒ 永不可能回绕），累计量用饱和 CAS（[`saturating_bump`]）。
#[derive(Debug)]
pub struct RetireAccounting {
    /// **释放归属线程**：创建退役队列的那个线程（控制线程 = 60Hz 排空循环所在线程）。
    ///
    /// 之后**不可变**（因此共享它不需要原子量）。它是
    /// [`release_thread_is_owner`](Self::release_thread_is_owner) 的比较基准，
    /// 与 `gate-snapshot-churn` 判据里的 `queue.release_thread() == Some(main_thread)` 同口径
    /// （那条工作线的 harness 正是在主线程上建队列 ⇒ 两者逐项一致）。
    owner_thread: ThreadId,
    /// 累计**成功入队**的条数（音频线程一次 `fetch_add`；只增不减）。
    pushed: AtomicU64,
    /// 累计**真正出队并 `Drop`** 的条数（控制线程饱和加法；只增不减）。
    ///
    /// `pending()` = `pushed - drained`：两者都是单调量 ⇒ 差值不会因为一次
    /// 并发 `push` + `drain` 的交错而**永久**偏掉（见结构体文档的窗口图）。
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
            // **vacuous 真**：还没有任何非空 `drain` ⇒ 没有观测到"外来释放"。
            // 这与"首个 drain 的线程不是归属线程 ⇒ 立刻置假"合起来给出完整语义。
            release_thread_is_owner: AtomicBool::new(true),
        }
    }

    /// 队列当前占用的跨线程镜像 = **成功入队数 − 已出队数**（控制线程上请用精确读
    /// [`RetireQueue::pending`]）。
    ///
    /// 两个操作数都只增不减 ⇒ 静止点上它与 `Consumer::slots()` **恒等**；
    /// 并发窗口里它可能瞬时差 1（环里已经放进去、`+1` 还没落地），那是**量规**的正常语义，
    /// 不是漂移（漂移的定义是"静止点上仍然不等"）。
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
    ///
    /// 尚无任何非空 `drain` 时为 `true`（vacuously：没有观测到外来释放）。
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
    ///
    /// ⚠ 严格发生在 `rtrb::Producer::push` **之后**（见 [`RetireProducer::push`]）：
    /// 于是"环里有这一条"永远**不晚于**"记账里有这一条"。反过来的顺序会让
    /// `drain` 在 `+1` 落地前就消费掉它，从而制造**永久**的多记（下面 `pending()`
    /// 的 `saturating_sub` 只能把瞬时负数夹成 0，夹不回那一笔）。
    fn note_push(&self) {
        // 占用以队列容量为界 ⇒ 这里**不可能**回绕；刻意不用 CAS 循环，
        // 让渲染路径上的这条记账保持"一条指令"。
        self.pushed.fetch_add(1, Ordering::Release);
    }

    /// 控制线程侧：一次非空 `drain` 的完整记账（**唯一写者**）。
    ///
    /// `taken` 是本次真正出队并 `Drop` 的条数。**没有**"覆写剩余量"这一步：
    /// 剩余量由 `pending()` 从两个单调量算出来（见结构体文档的窗口图）。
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
///
/// 它是 `rtrb::Producer<Arc<EngineSnapshot>>` 的薄包装，唯一多出来的是与
/// [`RetireQueue`] 共享的 [`RetireAccounting`] —— 于是
/// [`crate::rt::EngineRuntime`] 只要拿到生产端，就能把退役队列的
/// `pending` / `drained` / 释放线程归属读进 [`crate::rt::EngineStats`]，
/// **控制面不需要额外接线**（[`retire_channel`] 的每个调用点一个字都不用改）。
pub struct RetireProducer {
    inner: rtrb::Producer<Arc<EngineSnapshot>>,
    accounting: Arc<RetireAccounting>,
}

impl RetireProducer {
    /// 把旧快照推进退役队列；队列满时把值**原样退回**（调用方据此寄存到 `stash`）。
    ///
    /// 实时路径：一次 `rtrb` 的 `push` + 成功时一次 `Release` 原子加
    /// （**入队数** +1；顺序刻意是"先入环、后记账"，见 `RetireAccounting::note_push`）。
    ///
    /// # Errors
    ///
    /// 队列满时返回 [`rtrb::PushError::Full`]，其中带着**未被消费的值**。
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
///
/// 音频线程把旧快照 push 进来；主线程以 60Hz `drain` 并在这里真正 **Drop**
/// [ARCH-RT-002]。因此"释放快照"这件事永远不会发生在音频线程上。
///
/// 计数（`dropped` / `drain_calls` / `foreign_drains`）住在共享的
/// [`RetireAccounting`] 上（音频线程侧的 [`crate::rt::EngineStats`] 读得到）；
/// 只有"首个释放线程的**身份**"（[`Self::release_thread`]）留在这里 ——
/// `ThreadId` 在 stable 上无法放进原子量（`as_u64` 不稳定）。
#[derive(Debug)]
pub struct RetireQueue {
    consumer: rtrb::Consumer<Arc<EngineSnapshot>>,
    accounting: Arc<RetireAccounting>,
    /// **释放线程**：第一次真正出队（`take > 0`）的线程。`None` = 还没回收过。
    ///
    /// [MUST-GATE-012] 要求旧快照"在主线程 60Hz 循环中释放"；本字段把
    /// "哪个线程执行了 `Drop`"变成可读事实（配合 [`release_probe`] 的逐线程计数）。
    release_thread: Option<ThreadId>,
}

impl RetireQueue {
    /// 当前排队待回收的条数（**控制线程上的精确读**；跨线程镜像见
    /// [`RetireAccounting::pending`]）。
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
    ///
    /// 与 `gate-snapshot-churn` 判据的 `queue.release_thread() == Some(main_thread)`
    /// **同一口径**（那条 harness 在主线程上建队列）⇒ 两个读数逐项一致。
    #[must_use]
    pub fn release_thread_is_main(&self) -> bool {
        self.accounting.release_thread_is_owner()
    }

    /// 在 [`release_thread`](Self::release_thread) 之外的线程上发生的非空 `drain` 次数。
    ///
    /// [MUST-GATE-012] 判据要求它恒为 `0`（所有旧快照都在**同一个主线程**上释放）。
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
    ///
    /// 使用 `rtrb` 的**批量** API（`Consumer::read_chunk` + `IntoIterator`），
    /// 一次调用搬空整批 [ROAD-M2-007]。本函数在主线程调用，允许发生真正的 `dealloc`。
    pub fn drain(&mut self, max: usize) -> usize {
        let available = self.consumer.slots();
        let take = available.min(max);
        if take == 0 {
            return 0;
        }
        // [MUST-GATE-012] 记账**释放线程**：第一次真正出队时钉住，之后再从别的线程出队
        // 就记一次 `foreign_drains`（判据据此变红）。
        let here = std::thread::current().id();
        match self.release_thread {
            None => {
                self.release_thread = Some(here);
                // **首个**释放线程的归属：与 `foreign_drains` 是两个不同的判据 ——
                // 首个 drain 就跑在外线程时 `foreign_drains` 仍是 0，只有这条布尔量抓得住。
                self.accounting
                    .note_release_thread(here == self.accounting.owner_thread());
            }
            Some(owner) if owner != here => self.accounting.note_foreign_drain(),
            Some(_) => {}
        }
        let chunk = match self.consumer.read_chunk(take) {
            Ok(chunk) => chunk,
            // slots() 与 read_chunk 之间没有别的消费者，这里理论上不可达；
            // 真发生了也只是"这一轮少回收一点"，下一轮再来 —— 不 panic。
            //
            // 记账：**什么都不记**（一条都没出队）。这与 `take == 0` 的早退口径一致：
            // `drain_calls` 数的是"**非空** drain 调用"。旧实现在这里记一次 `drain_calls`，
            // 与它自己的字段语义矛盾（见 `RetireAccounting` 的字段表）。
            Err(_) => return 0,
        };
        let mut count = 0usize;
        for snapshot in chunk {
            // 主线程负责 Drop [ARCH-RT-002]：这是整个设计的目的所在。
            drop(snapshot);
            count += 1;
        }
        // 只记"取走了几条"；占用镜像由 `RetireAccounting::pending()` 从
        // 两个单调量算出来（**没有**覆写，见结构体文档里的窗口图）。
        self.accounting.note_drain(count);
        count
    }
}

/// 建立退役队列：[`RetireProducer`] 给音频线程，[`RetireQueue`] 给主线程。
///
/// 两者共享同一个 [`RetireAccounting`]（在**本调用所在的线程**上创建 ⇒ 该线程
/// 就是"释放归属线程"，见 [`RetireAccounting::owner_thread`]）。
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
///
/// 读者通过 [`SnapshotReader::attach`] 在册，并在回调线程内读 `ptr`。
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
    ///
    /// 它补上退役回收的另一半：退役队列回收的是"读者曾经持有的那一份"，`prune` 回收的是
    /// "写者 anchor 淘汰下来的那一份"；两者都是同一个快照的强引用。控制面需要看到
    /// **两条**回收路径都在动，否则"队列空了"可能只是"写者侧清单在涨"。
    pruned: AtomicU64,
}

// 线程安全说明：`SnapshotSlot` 的每个字段都是 `Send + Sync` —— `AtomicPtr`/`AtomicU64`/
// `AtomicBool` 是无条件 `Send + Sync` 的原子类型，`Mutex<T>` 在 `T: Send` 时是 `Send + Sync`。
// 因此**不需要**手写 `unsafe impl`；`mod tests` 里的 `assert_send_sync::<SnapshotSlot>()`
// 把这一点钉在编译期。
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
    ///
    /// 旧快照的强引用被移入待回收清单，由 [`prune`](Self::prune) 在读者确认之后释放。
    /// 写者路径允许 `Mutex`（它不是实时线程）[ARCH-TOP-002]。
    pub fn publish(&self, snapshot: EngineSnapshot) {
        self.publish_arc(Arc::new(snapshot));
    }

    /// 以 `Arc` 形式发布（避免调用方多余的一次 `Arc::new`）。
    pub fn publish_arc(&self, snapshot: Arc<EngineSnapshot>) {
        let new_raw = Arc::as_ptr(&snapshot).cast_mut();
        // 整条发布序列持住 `anchor`：防止并发写者在 `ptr.store` 与
        // `epoch.fetch_add` / `pending.push` 之间交错，导致 `retired_at` 错配。
        let mut anchor = lock(&self.anchor);
        let old = std::mem::replace(&mut *anchor, snapshot);
        // Release: 与读者的 Acquire load 配对；且必须早于 `epoch.fetch_add`。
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
    ///
    /// 这是"内存回收"发生的地方；音频线程只 `push`，从不 `drop` [ARCH-RT-002]。
    pub fn prune(&self) -> usize {
        let mut pending = lock(&self.pending);
        let before = pending.len();
        if !self.reader_attached.load(Ordering::Acquire) {
            // 没有在册读者 ⇒ 没有任何在途指针解引用 ⇒ 全部可以立即释放。
            pending.clear();
            // 释放条数在 `pending` 被清空**之前**取（`before`），且必须记进**饱和**累计量。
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
///
/// 使用方式（每个渲染量子一次，见 [`crate::rt`]）：
///
/// ```ignore
/// if let Some(snapshot) = reader.begin_block() {
///     let frames = snapshot.block_frames();
///     // … 只读访问, 零分配、零锁 …
/// }
/// reader.end_block();
/// ```
pub struct SnapshotReader {
    slot: Arc<SnapshotSlot>,
    retire: RetireProducer,
    held: Option<Arc<EngineSnapshot>>,
    /// 当前持有快照的**地址**（不保存裸指针：裸指针 `*const T` 是 `!Send`，
    /// 而整个读者必须能 move 进 cpal 的回调线程）。地址比较与指针比较语义相同，
    /// 且 `*const T as usize` 是安全转换。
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
    ///
    /// **必须在音频线程启动前调用一次**。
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
    ///
    /// 若同一 [`SnapshotSlot`] 上已有活跃读者则会 panic；需要非 panic 检查请用 [`Self::try_attach`]。
    #[must_use]
    pub fn attach(slot: &Arc<SnapshotSlot>, retire: RetireProducer) -> Self {
        Self::try_attach(slot, retire).expect("snapshot slot already has an attached reader")
    }

    /// 本块开始时调用：必要时切换到最新快照；返回当前快照的只读引用。
    ///
    /// 实时安全：一次 `Acquire` 载入 +（仅在换快照时）一次引用计数 +1 与一次 `push`。
    /// **没有分配、没有锁、没有阻塞** [红线 7]。
    ///
    /// 若退役队列满（`stash` 也被占用），本块**放弃切换**、继续用旧快照：
    /// 宁可晚一个块切拓扑，也绝不在音频线程释放内存 [ARCH-RT-002]。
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
    ///
    /// `fetch_max` 保证进度单调，即使块与块之间发生乱序重排也不会回退。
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
    ///
    /// 渲染驱动把这条读数并进 [`crate::rt::EngineStats::retire_pruned`]。
    #[must_use]
    pub fn pruned(&self) -> u64 {
        self.slot.pruned()
    }

    /// 把旧快照推进退役队列；队列满则寄存到 `stash`（下次块边界重试）。
    ///
    /// 队列满是一条真正的告警（主线程 60Hz 轮询没跟上）⇒ 走
    /// [`crate::rt_probe::note_suppressed`] 这个**纯计数**的实时诊断出口
    /// （`N6` 裁决 = 选项 A）：本函数在音频回调的调用树里
    /// （`begin_block` ← `render_block`），因此**不许**触到 [`crate::rt_probe::diag`]
    /// 那个 I/O 边界 —— 一旦有人给发布构建装了写文件的 sink，后者就是实时线程上的
    /// 真实阻塞 I/O（历史实测：容量不足时 `io_requests == io_ops == 400`）。
    ///
    /// 事实没有丢：`stash_events` 是本路径自己的计数器
    /// （[`SnapshotReader::stash_events`] → [`crate::rt::EngineStats::snapshot_stash_events`]，
    /// 控制面 60Hz 可读），`rt_probe` 一侧另有按种类的累计读数。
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
        // 读者退场: 之后不会再有指针解引用 ⇒ 允许写者释放全部待回收项。
        self.slot.reader_done.store(u64::MAX, Ordering::Release);
        self.slot.reader_attached.store(false, Ordering::Release);
        // 寄存位里的旧快照在这里释放 —— 此时已经不在音频线程上（读者已 Drop），
        // 因此不违反"音频线程零释放"。
        self.stash = None;
    }
}

/// 取写者侧锁；中毒时取回内部数据（写者路径上宁可继续也不 panic [红线 7 的精神]）。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use yeban_model::{
        AutomationPoint, AutomationWriteMode, ClipPlacement, ClipPoolEntry, CurveType, LoopConfig,
        RoutingEdge, RoutingKind,
    };

    fn simple_project() -> YebanProjectV1 {
        let master = EntityId::new();
        let track = EntityId::new();
        let mut routing = RoutingGraph {
            nodes: vec![track, master],
            ..RoutingGraph::default()
        };
        let id = EntityId::new();
        routing.edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: track,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let mut tracks = BTreeMap::new();
        tracks.insert(
            track,
            TrackV3 {
                id: track,
                volume_db: -6.0,
                ..TrackV3::default()
            },
        );
        YebanProjectV1 {
            master_bus_track_id: master,
            routing_graph: routing,
            tracks,
            ..YebanProjectV1::default()
        }
    }

    fn snapshot_with(frames: usize, revision: u64) -> EngineSnapshot {
        let master = EntityId::new();
        let mut routing = RoutingGraph::default();
        routing.nodes.push(master);
        EngineSnapshot::from_parts(
            revision,
            48_000,
            frames,
            2,
            master,
            BTreeMap::new(),
            &routing,
            &LatencyTable::new(),
        )
        .expect("单节点图合法")
    }

    #[test]
    fn project_projection_carries_track_params_and_pdc() {
        let project = simple_project();
        let snapshot = EngineSnapshot::from_project(&project, 7).expect("投影成功");
        assert_eq!(snapshot.revision(), 7);
        assert_eq!(snapshot.sample_rate(), 48_000);
        assert_eq!(snapshot.block_frames(), 256, "BlockSize 默认是 256");
        assert!(snapshot.block_size_matches_enum());
        assert_eq!(snapshot.master(), project.master_bus_track_id);
        assert_eq!(snapshot.tracks().len(), 1);
        let params = snapshot
            .track(&project.tracks.keys().next().copied().unwrap())
            .expect("轨道参数已投影");
        assert_eq!(params.volume_db(), -6.0);
        assert_eq!(params.pan(), 0.0);
        assert!(!params.is_muted());
        assert_eq!(params.device_count(), 0);
        assert_eq!(snapshot.pdc().total_latency(), 0);
        assert_eq!(snapshot.pdc().compensation(&snapshot.master()), Some(0));
    }

    /// 主总线推子：**构造期**把 `master` 那条轨的 `volume_db` 投影成线性增益。
    ///
    /// ⚠ 这条判据只钉住**投影口径**（含退化情形），**不**证明"声音变了" ——
    /// 后者由 `tests/mix_render.rs` 的端到端判据（真实渲染路径的逐样本比较）钉住。
    /// 两条必须成对读：只证明快照字段变了不构成"接线完成"。
    #[test]
    fn master_gain_is_projected_from_the_master_track_volume_db() {
        // 1) 0 dB ⇒ **恰好** 1.0（实时侧据此整段跳过缩放）。
        let mut project = simple_project();
        let master = project.master_bus_track_id;
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                kind: TrackKind::Master,
                volume_db: 0.0,
                ..TrackV3::default()
            },
        );
        let snapshot = EngineSnapshot::from_project(&project, 1).expect("投影成功");
        assert_eq!(
            snapshot.master_gain().to_bits(),
            1.0f32.to_bits(),
            "0 dB 必须逐位等于单位增益 1.0"
        );

        // 2) −6 dB ⇒ 与**音轨音量**同一个函数（`synth::track_gain`）同值。
        project
            .tracks
            .get_mut(&master)
            .expect("刚插入的母线参数")
            .volume_db = -6.0;
        let snapshot = EngineSnapshot::from_project(&project, 2).expect("投影成功");
        let expected = crate::synth::track_gain(-6.0);
        println!(
            "[engine-master] snapshot master_gain(-6 dB) = {:.9} (synth::track_gain = {:.9})",
            snapshot.master_gain(),
            expected
        );
        assert_eq!(
            snapshot.master_gain(),
            expected,
            "主总线增益必须与音轨音量走同一个 dB → 线性函数"
        );
        // `10^(-6/20) = 0.5011872…`：`db_to_gain` 用 `2^(db/6.0206)` 近似，偏差在 1e-6 内。
        assert!(
            (snapshot.master_gain() - 0.501_187_2).abs() < 1e-6,
            "−6 dB 的线性增益必须是 0.5011872, 实际 {}",
            snapshot.master_gain()
        );

        // 3) 母线**不在** `tracks` 里（`simple_project` 的原样）⇒ 单位增益。
        let bare = EngineSnapshot::from_project(&simple_project(), 3).expect("投影成功");
        assert_eq!(
            bare.master_gain().to_bits(),
            1.0f32.to_bits(),
            "母线不在 tracks 里时必须取单位增益（而不是 0）"
        );

        // 4) 非有限 dB ⇒ 静音 0.0（与 `synth::track_gain` 同口径）。
        project
            .tracks
            .get_mut(&master)
            .expect("母线参数还在")
            .volume_db = f32::NAN;
        let snapshot = EngineSnapshot::from_project(&project, 4).expect("投影成功");
        assert_eq!(snapshot.master_gain(), 0.0, "非有限 dB 必须按静音处理");

        // 5) ⭐ `#299`：`mute` 折成 `0.0`；`pan` **不改**这个增益（它是另一级
        //    `master_pan_*`），主总线 `solo`/`solo_safe` 不参与（与离线同口径）。
        let mut project = simple_project();
        let master = project.master_bus_track_id;
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                kind: TrackKind::Master,
                volume_db: 0.0,
                pan: 1.0,
                mute: true,
                ..TrackV3::default()
            },
        );
        let snapshot = EngineSnapshot::from_project(&project, 5).expect("投影成功");
        assert_eq!(
            snapshot.master_gain().to_bits(),
            0.0f32.to_bits(),
            "母线 mute 必须把推子折成 0.0"
        );
        // `pan = 1.0`（非恒等）只改声相那一级，⛔ 不改推子；1.0 是硬右。
        let expected_pan = crate::mixer::pan_gains(1.0, PanLaw::default());
        assert_eq!(
            (
                snapshot.master_pan_left().to_bits(),
                snapshot.master_pan_right().to_bits()
            ),
            (expected_pan.0.to_bits(), expected_pan.1.to_bits()),
            "主总线 pan 必须落在 mixer::pan_gains 曲线上"
        );
        // 主总线 solo 不参与：把 solo 打开，推子不变（仍是 mute 的 0）。
        project.tracks.get_mut(&master).expect("母线参数").solo = true;
        let snapshot = EngineSnapshot::from_project(&project, 6).expect("投影成功");
        assert_eq!(
            snapshot.master_gain().to_bits(),
            0.0f32.to_bits(),
            "主总线 solo 不得改变推子（离线也不看）"
        );
        // 不静音 + 非 0 dB：pan 仍只改声相，推子只看 volume_db。
        project.tracks.get_mut(&master).expect("母线参数").mute = false;
        project.tracks.get_mut(&master).expect("母线参数").volume_db = -6.0;
        let snapshot = EngineSnapshot::from_project(&project, 7).expect("投影成功");
        assert_eq!(snapshot.master_gain(), expected, "推子仍只看 volume_db");
    }

    #[test]
    fn project_without_master_node_is_rejected_explicitly() {
        // 默认空工程的 master_bus_track_id 是 nil ULID
        let project = YebanProjectV1::default();
        assert_eq!(
            EngineSnapshot::from_project(&project, 0),
            Err(SnapshotError::NoMasterBus)
        );

        // master id 存在但不在路由节点里 → 同样是 NoMasterBus
        let mut project = simple_project();
        let master = project.master_bus_track_id;
        project.routing_graph.nodes.retain(|node| *node != master);
        assert_eq!(
            EngineSnapshot::from_project(&project, 0),
            Err(SnapshotError::NoMasterBus)
        );
    }

    #[test]
    fn cyclic_routing_propagates_pdc_error() {
        let a = EntityId::new();
        let b = EntityId::new();
        let mut routing = RoutingGraph {
            nodes: vec![a, b],
            ..RoutingGraph::default()
        };
        for (source, destination) in [(a, b), (b, a)] {
            let id = EntityId::new();
            routing.edges.insert(
                id,
                RoutingEdge {
                    id,
                    source_node: source,
                    destination_node: destination,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }
        let project = YebanProjectV1 {
            master_bus_track_id: a,
            routing_graph: routing,
            ..YebanProjectV1::default()
        };
        match EngineSnapshot::from_project(&project, 0) {
            Err(SnapshotError::Model(ModelError::RoutingCycle { path })) => {
                // T-FIX-52 起，`routing_graph.validate()` 在进入 PDC 拓扑前就拒绝
                // 音频环，并给出首尾闭合的显式节点路径。原测试的意图是"环必须
                // 响亮传播、不得静默或 panic"，这里继续钉住这一点，同时钉住路径
                // 确实闭合、确实覆盖 a↔b，避免把错误类型换成任何泛化错误。
                assert_eq!(
                    path.first(),
                    path.last(),
                    "RoutingCycle.path 必须首尾闭合，实际 {path:?}"
                );
                assert_eq!(path.len(), 3, "两点环必须是 A→B→A，实际 {path:?}");
                let nodes: BTreeSet<EntityId> = path.into_iter().collect();
                let expected: BTreeSet<EntityId> = [a, b].into_iter().collect();
                assert_eq!(nodes, expected, "环路径必须覆盖两个参与节点");
            }
            other => panic!("预期带闭合路径的 RoutingCycle, 实际 {other:?}"),
        }
    }

    /// 判据 (a)：**退役队列不泄漏** —— 旧快照在 drain 之后引用计数归零。
    ///
    /// 用 `Weak::upgrade()` 而不是 `Arc::strong_count`，因为前者是"对象是否还活着"的
    /// 直接证据：`strong_count == 0` 也可能只是暂时读到了别的计数。
    #[test]
    fn retired_snapshots_are_dropped_after_drain_and_reference_count_hits_zero() {
        let (mut producer, mut queue) = retire_channel(8);
        let snapshot = Arc::new(snapshot_with(128, 1));
        let weak = Arc::downgrade(&snapshot);

        // 音频线程侧的动作：把旧快照 move 进队列（不清引用）
        producer.push(Arc::clone(&snapshot)).expect("队列有空间");
        assert_eq!(Arc::strong_count(&snapshot), 2);
        drop(snapshot); // 音频线程不再持有它
        assert!(weak.upgrade().is_some(), "队列还持有强引用");

        assert_eq!(queue.pending(), 1);
        assert_eq!(queue.dropped(), 0);
        assert_eq!(queue.drain(8), 1, "主线程抽取 1 条");
        assert!(
            weak.upgrade().is_none(),
            "drain 之后强引用必须归零 —— 否则就是泄漏"
        );
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.pending(), 0);
        assert_eq!(queue.drain(8), 0, "空队列 drain 返回 0");
    }

    /// 判据 (a) 的边界：队列满时音频线程**不释放**内存，而是寄存到 `stash`，
    /// 等主线程腾出空间后再推入 —— 并且最终仍会归零。
    #[test]
    fn full_retire_queue_never_frees_on_the_audio_thread() {
        let (producer, mut queue) = retire_channel(1);
        let slot = SnapshotSlot::new(snapshot_with(128, 0));
        // 初代快照的唯一强引用由 anchor 持有；这里只留一个 Weak 用于事后判断死活。
        let initial_weak = Arc::downgrade(&slot.current());
        let mut reader = SnapshotReader::attach(&slot, producer);

        let mut weaks = Vec::new();
        for revision in 1..=4u64 {
            slot.publish(snapshot_with(128, revision));
            let held = reader.begin_block().expect("块内总有快照");
            weaks.push(Arc::downgrade(held));
            reader.end_block();
        }
        assert!(reader.switches() >= 1, "至少完成一次快照切换");
        assert!(
            reader.stash_events() > 0,
            "容量 1 的退役队列必然触发寄存 —— 这正是「音频线程不 free」的直接证据"
        );
        // **关键断言**: 主线程 drain 之前, 所有音频线程曾经持有的快照都还活着
        // ⇒ 音频线程上没有发生任何 Drop [ARCH-RT-002]。
        assert!(
            initial_weak.upgrade().is_some(),
            "主线程抽取之前, 被替换的初代快照必须仍然存活"
        );
        for weak in &weaks {
            assert!(weak.upgrade().is_some(), "音频线程不得释放任何快照");
        }

        // 主线程以 60Hz 节奏抽干
        let mut drained = 0;
        for _ in 0..16 {
            drained += queue.drain(4);
            slot.prune();
        }
        assert!(drained >= 1, "主线程必须真的回收到了东西, 实际 {drained}");
        assert!(queue.dropped() >= 1);

        // 回收之后: 初代快照（既不在 anchor、也不再被读者持有）必须归零
        assert!(
            initial_weak.upgrade().is_none(),
            "drain + prune 之后初代快照的强引用必须归零 —— 否则就是泄漏"
        );
        // 读者当前持有的那个仍必须活着（它自己拿着强引用）
        assert!(reader.held().is_some());
    }

    /// 判据 (a) 的第二面：**写者侧**待回收清单也必须归零（否则 `publish` 会无限泄漏）。
    #[test]
    fn writer_pending_list_is_pruned_after_reader_progress() {
        let slot = SnapshotSlot::new(snapshot_with(128, 0));
        let (producer, mut queue) = retire_channel(64);
        let mut reader = SnapshotReader::attach(&slot, producer);

        for revision in 1..=5u64 {
            slot.publish(snapshot_with(128, revision));
        }
        assert_eq!(slot.pending_len(), 5, "5 次 publish 淘汰了 5 个快照");

        // 在读者推进之前, 一项都不许释放
        assert_eq!(slot.prune(), 0, "读者还没确认, 写者不能释放任何一项");

        // 读者跑两个块边界
        let _ = reader.begin_block();
        reader.end_block();
        let _ = reader.begin_block();
        reader.end_block();

        let freed = slot.prune();
        assert!(
            freed >= 4,
            "读者推进后写者应释放绝大多数待回收项, 实际 {freed}"
        );
        assert!(slot.pending_len() <= 1, "残余至多一项(最新的那次淘汰)");

        // 读者 push 进队列的那个旧快照也必须被主线程回收掉
        let mut reclaimed = 0;
        for _ in 0..8 {
            reclaimed += queue.drain(8);
            slot.prune();
        }
        assert!(reclaimed > 0, "退役队列里的条目必须被主线程取走并 Drop");
        assert_eq!(slot.pending_len(), 0, "写者侧清单最终必须清空");
    }

    /// 读者退场后，写者可以立即释放全部待回收项（否则关流时会泄漏）。
    #[test]
    fn dropping_the_reader_releases_writer_side_backlog() {
        let slot = SnapshotSlot::new(snapshot_with(128, 0));
        let (producer, _queue) = retire_channel(64);
        {
            let mut reader = SnapshotReader::attach(&slot, producer);
            for revision in 1..=3u64 {
                slot.publish(snapshot_with(128, revision));
            }
            // 读者还**没有**跑完任何块 ⇒ reader_done == 0 ⇒ 写者一项都不许释放。
            assert_eq!(slot.pending_len(), 3);
            assert_eq!(slot.prune(), 0, "读者在册且未完成任何块时不许释放");

            // 跑一个块：读者现在持有最新快照, 但这个测试关心的是"退场后清空"
            let _ = reader.begin_block();
            reader.end_block();
            assert!(slot.pending_len() >= 1);
        }
        // 读者 Drop ⇒ reader_attached = false ⇒ 所有待回收项立即可以释放
        let before = slot.pending_len();
        assert!(before >= 1, "退场时应当还有待回收项可释放, 实际 {before}");
        assert_eq!(slot.prune(), before);
        assert_eq!(slot.pending_len(), 0, "读者退场 ⇒ 全部待回收项可释放");
    }

    /// 快照是真正的"不可变 + 可共享"：多个 `Arc` 克隆看到同一份数据，
    /// 且跨线程发送是合法的（`Send + Sync` 编译期断言）。
    #[test]
    fn snapshot_is_immutable_shareable_and_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn assert_send<T: Send>() {}
        assert_send_sync::<EngineSnapshot>();
        assert_send_sync::<SnapshotSlot>();
        assert_send_sync::<Arc<EngineSnapshot>>();
        // 读者必须能 move 进 cpal 的回调闭包（`D: Send + 'static`）——
        // 这正是"裸指针字段会让它变成 !Send"那个坑的编译期判据。
        assert_send::<SnapshotReader>();

        let snapshot = Arc::new(snapshot_with(128, 3));
        let clone = Arc::clone(&snapshot);
        let handle = std::thread::spawn(move || clone.revision());
        assert_eq!(handle.join().expect("线程不 panic"), 3);
        assert_eq!(snapshot.revision(), 3);
        // 只有 getter、没有 setter：字段全私有，编译期即不可变。
        assert_eq!(snapshot.channels(), 2);
    }

    /// 判据 (i)：**实时计划只认模型声明**——`DeviceDefinition::latency_samples`
    /// 是实时 PDC 的唯一事实源 [ARCH-PDC-001]；内置磁带/削波的延迟由离线
    /// `yeban-render::render::track_latencies` 在累加处推导（ADR-0078），实时
    /// 引擎不自造第二个事实源，也不会把离线推导漏进实时计划。
    ///
    /// 构造两条并联支路：`heavy` 的设备链有 32 采样延迟，`light` 没有；
    /// PDC 必须把 `light` 补 32 采样，`heavy` 补 0。
    #[test]
    fn pdc_reads_device_latency_samples_from_the_model() {
        use yeban_model::{DeviceDefinition, DeviceKind};

        let heavy = EntityId::new();
        let light = EntityId::new();
        let master = EntityId::new();
        let mut routing = RoutingGraph {
            nodes: vec![heavy, light, master],
            ..RoutingGraph::default()
        };
        for (source, destination) in [(heavy, master), (light, master)] {
            let id = EntityId::new();
            routing.edges.insert(
                id,
                RoutingEdge {
                    id,
                    source_node: source,
                    destination_node: destination,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }
        let mut tracks = BTreeMap::new();
        tracks.insert(
            heavy,
            TrackV3 {
                id: heavy,
                devices: vec![DeviceDefinition {
                    kind: DeviceKind::ExternalEffect,
                    latency_samples: 32,
                    ..DeviceDefinition::default()
                }],
                ..TrackV3::default()
            },
        );
        tracks.insert(
            light,
            TrackV3 {
                id: light,
                ..TrackV3::default()
            },
        );
        let project = YebanProjectV1 {
            master_bus_track_id: master,
            routing_graph: routing,
            tracks,
            ..YebanProjectV1::default()
        };

        let snapshot = EngineSnapshot::from_project(&project, 1).expect("投影成功");
        assert_eq!(
            snapshot.pdc().total_latency(),
            32,
            "L_max 由 32 采样的设备决定"
        );
        assert_eq!(snapshot.pdc().compensation(&heavy), Some(0));
        assert_eq!(snapshot.pdc().compensation(&light), Some(32));
        // 投影出来的轨道参数也带上该延迟（供实时侧做诊断/UI）
        assert_eq!(
            snapshot.track(&heavy).map(|p| p.latency_samples()),
            Some(32)
        );
        assert_eq!(snapshot.track(&light).map(|p| p.latency_samples()), Some(0));
    }

    /// 判据 (i-bis)：**离线推导的延迟绝不漏进实时计划**（ADR-0078 / T-DRUM-9）。
    ///
    /// 磁带饱和与软削波在离线链真执行、真延迟，其往返延迟由
    /// `yeban-render::render::track_latencies` 在离线累加处推导；但实时插入池
    /// 不执行这两族器件 ⇒ 实时快照只认声明：一轨挂着武装的磁带与 4 倍过采样
    /// 削波（声明都是 0），实时计划的 `total_latency` 必须仍是 0、补偿仍是 0。
    /// 任何把推导写回声明、或让快照侧也推导的改动都会让本判据变红。
    #[test]
    fn derived_offline_latencies_do_not_leak_into_the_realtime_plan() {
        use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};

        let drum = EntityId::new();
        let master = EntityId::new();
        let mut routing = RoutingGraph {
            nodes: vec![drum, master],
            ..RoutingGraph::default()
        };
        let id = EntityId::new();
        routing.edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: drum,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let generated = |params: &[(&str, f32)]| DeviceDefinition {
            kind: DeviceKind::InternalEffect,
            params: params
                .iter()
                .map(|(name, value)| ParameterValue {
                    name: (*name).to_owned(),
                    value: *value,
                    unit: None,
                })
                .collect(),
            latency_samples: 0,
            ..DeviceDefinition::default()
        };
        let mut tracks = BTreeMap::new();
        tracks.insert(
            drum,
            TrackV3 {
                id: drum,
                devices: vec![
                    generated(&[("tape_drive", 0.5), ("tape_mix", 1.0)]),
                    generated(&[("clipper_mix", 1.0), ("clipper_oversample", 4.0)]),
                ],
                ..TrackV3::default()
            },
        );
        let project = YebanProjectV1 {
            master_bus_track_id: master,
            routing_graph: routing,
            tracks,
            ..YebanProjectV1::default()
        };

        let snapshot = EngineSnapshot::from_project(&project, 1).expect("投影成功");
        assert_eq!(
            snapshot.pdc().total_latency(),
            0,
            "实时计划只认声明：磁带与削波的离线推导不得进实时账"
        );
        assert_eq!(snapshot.pdc().compensation(&drum), Some(0));
        assert_eq!(
            snapshot.track(&drum).map(|p| p.latency_samples()),
            Some(0),
            "实时侧轨道延迟读数仍是声明值 0"
        );
    }

    /// 判据 (ii)：**母线限制器的 33 帧只在 `limiter_enabled == true` 时回填到
    /// `master` 节点**，且它接在总线求和**之后** ⇒ 支路的 `D(v)` 一位不动
    /// [ADR-0001 D44(b)]（任务单 `#302` 起默认关）。
    ///
    /// 这里用纯数据把四件事钉死（样本级的形式见 `tests/pdc_mix_path.rs` 的 P3）：
    ///
    /// 1. 默认路径（[`EngineSnapshot::from_project`]）**不**回填：`output_latency()`
    ///    等于 `total_latency()`（32），且 `limiter_enabled() == false`；
    /// 2. 开启路径（[`EngineSnapshot::from_project_with_limiter`]）的
    ///    `output_latency()` 恰好比对齐基准多 33 帧；
    /// 3. 显式注入路径（[`EngineSnapshot::from_project_with_latencies`]）**不**追加，
    ///    它拿到什么就是什么；
    /// 4. 默认/开启两条路径的 `compensation` **逐节点相同** ⇒ 实时侧武装的延迟线
    ///    一模一样（回填只影响 `arrival(master)`）。
    ///
    /// 注入：删掉开启路径里的 `latencies.add(..)` ⇒ 第 2 组断言红；
    /// 把 `add` 挪到别的节点（例如 `heavy`）⇒ 第 4 组断言红。
    #[test]
    fn project_snapshot_backfills_the_bus_limiter_latency_only_when_enabled() {
        use yeban_model::{DeviceDefinition, DeviceKind};

        let heavy = EntityId::new();
        let light = EntityId::new();
        let master = EntityId::new();
        let mut routing = RoutingGraph {
            nodes: vec![heavy, light, master],
            ..RoutingGraph::default()
        };
        for source in [heavy, light] {
            let id = EntityId::new();
            routing.edges.insert(
                id,
                RoutingEdge {
                    id,
                    source_node: source,
                    destination_node: master,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }
        let mut tracks = BTreeMap::new();
        tracks.insert(
            heavy,
            TrackV3 {
                id: heavy,
                devices: vec![DeviceDefinition {
                    kind: DeviceKind::ExternalEffect,
                    latency_samples: 32,
                    ..DeviceDefinition::default()
                }],
                ..TrackV3::default()
            },
        );
        tracks.insert(
            light,
            TrackV3 {
                id: light,
                ..TrackV3::default()
            },
        );
        let project = YebanProjectV1 {
            master_bus_track_id: master,
            routing_graph: routing,
            tracks,
            ..YebanProjectV1::default()
        };

        let limiter = crate::mixer::BUS_LIMITER_LATENCY_FRAMES;
        assert_eq!(limiter, 33, "母线限制器的前瞻环长是 33 帧");

        // --- 1) 默认路径：限制器关 ⇒ 不回填、读数等于 L_max ---
        let default_off = EngineSnapshot::from_project(&project, 1).expect("投影成功");
        assert!(
            !default_off.limiter_enabled(),
            "默认快照的限制器必须是关的（任务单 #302）"
        );
        assert_eq!(
            default_off.pdc().total_latency(),
            32,
            "对齐基准仍是 32（母线限制器在求和之后，不进 L_max）"
        );
        assert_eq!(
            default_off.pdc().output_latency(),
            32,
            "默认关：引擎输出延迟 = L_max（没有 33 帧回填）"
        );

        // --- 2) 开启路径：master 带上这 33 帧 ---
        let backfilled =
            EngineSnapshot::from_project_with_limiter(&project, 1, true).expect("投影成功");
        assert!(
            backfilled.limiter_enabled(),
            "显式开启的快照必须报告 limiter_enabled = true"
        );
        assert_eq!(
            backfilled.pdc().total_latency(),
            32,
            "开启限制器也不改对齐基准（它仍在求和之后）"
        );
        assert_eq!(
            backfilled.pdc().output_latency(),
            32 + limiter,
            "开启限制器：引擎输出延迟 = L_max + 33"
        );

        // --- 3) 显式注入路径：拿到什么就是什么（不追加） ---
        let raw_table = LatencyTable::from_project(&project);
        let explicit =
            EngineSnapshot::from_project_with_latencies(&project, 1, &raw_table).expect("投影成功");
        assert!(!explicit.limiter_enabled(), "显式注入路径默认限制器关");
        assert_eq!(
            explicit.pdc().output_latency(),
            32,
            "显式注入路径不追加母线限制器延迟"
        );

        // --- 4) 支路对齐量逐节点相同（开启只改 arrival(master)） ---
        for node in [heavy, light] {
            assert_eq!(
                backfilled.pdc().compensation(&node),
                explicit.pdc().compensation(&node),
                "支路 {node:?} 的 D(v) 必须一位不动"
            );
            assert_eq!(
                backfilled.pdc().arrival(&node),
                explicit.pdc().arrival(&node),
                "支路 {node:?} 的 arrival 也必须一位不动"
            );
        }
        assert_eq!(
            backfilled.pdc().compensation(&master),
            explicit.pdc().compensation(&master),
            "求和节点自己的 D 恒为 0，回填前后相同"
        );
        assert_eq!(
            backfilled.pdc().latency(&master),
            explicit.pdc().latency(&master),
            "L(master) 是求和节点输入端的最长支路延迟，与 master 自身延迟无关"
        );
        // ⚠ 唯一变化的读数是 `arrival(master)`（= `output_latency()`）。
        assert_eq!(
            backfilled.pdc().arrival(&master),
            Some(32 + limiter),
            "master 的 arrival 含它自己的 33 帧"
        );
        assert_eq!(
            backfilled.pdc().arrival(&master),
            explicit.pdc().arrival(&master).map(|value| value + limiter)
        );
        assert_eq!(
            default_off.pdc().arrival(&master),
            explicit.pdc().arrival(&master),
            "默认关与显式注入的 arrival(master) 必须相同（都没有 33）"
        );
    }

    /// 旁通设备的延迟**不计入**（它不在信号路径上）。
    #[test]
    fn bypassed_devices_do_not_contribute_latency() {
        use yeban_model::{DeviceDefinition, DeviceKind};

        let track = EntityId::new();
        let master = EntityId::new();
        let mut routing = RoutingGraph {
            nodes: vec![track, master],
            ..RoutingGraph::default()
        };
        let id = EntityId::new();
        routing.edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: track,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let mut tracks = BTreeMap::new();
        tracks.insert(
            track,
            TrackV3 {
                id: track,
                devices: vec![
                    DeviceDefinition {
                        kind: DeviceKind::ExternalEffect,
                        latency_samples: 64,
                        bypassed: true,
                        ..DeviceDefinition::default()
                    },
                    DeviceDefinition {
                        kind: DeviceKind::InternalEffect,
                        latency_samples: 8,
                        ..DeviceDefinition::default()
                    },
                ],
                ..TrackV3::default()
            },
        );
        let project = YebanProjectV1 {
            master_bus_track_id: master,
            routing_graph: routing,
            tracks,
            ..YebanProjectV1::default()
        };
        let snapshot = EngineSnapshot::from_project(&project, 1).expect("投影成功");
        assert_eq!(
            snapshot.pdc().total_latency(),
            8,
            "只有未旁通的那个设备贡献延迟"
        );
    }

    #[test]
    fn block_frames_that_are_not_a_spec_enum_value_are_reported() {
        let snapshot = snapshot_with(200, 0);
        assert!(!snapshot.block_size_matches_enum());
        let ok = snapshot_with(64, 0);
        assert!(ok.block_size_matches_enum());
    }

    /// [MUST-GATE-012] 的**释放线程**记账：非空 `drain` 钉住释放线程，
    /// 换一个线程出队必须被记成 `foreign_drains`（判据据此变红）。
    #[test]
    fn drain_records_the_release_thread_and_flags_foreign_drains() {
        let (empty_producer, mut queue) = retire_channel(8);
        assert_eq!(queue.release_thread(), None, "还没回收过就没有释放线程");
        assert_eq!(queue.drain(8), 0, "空队列不算释放");
        assert_eq!(queue.release_thread(), None, "空 drain 不许钉住释放线程");
        drop(empty_producer);
        drop(queue);

        let (mut producer, mut queue) = retire_channel(8);
        producer
            .push(Arc::new(snapshot_with(128, 7)))
            .expect("有空间");
        drop(producer);

        let main_thread = std::thread::current().id();
        assert_eq!(queue.drain(8), 1);
        assert_eq!(queue.release_thread(), Some(main_thread));
        assert_eq!(queue.foreign_drains(), 0, "同一个线程出队不算 foreign");

        // 换一个线程出队: 它必须被记一次 foreign（而不是 panic / 静默）。
        let foreign = std::thread::spawn(move || {
            let (mut producer, mut queue) = retire_channel(8);
            producer
                .push(Arc::new(snapshot_with(128, 8)))
                .expect("有空间");
            drop(producer);
            assert_eq!(queue.release_thread(), None);
            let released = queue.drain(8);
            (released, queue.release_thread())
        })
        .join()
        .expect("线程不得 panic");
        assert_eq!(foreign.0, 1);
        assert_ne!(
            foreign.1,
            Some(main_thread),
            "释放线程必须是那个**真的**执行了 Drop 的线程"
        );

        // 同一队列上先主线程、后另一个线程 ⇒ foreign_drains 必须 +1。
        let (producer, mut queue) = retire_channel(8);
        let mut producer = producer;
        producer
            .push(Arc::new(snapshot_with(128, 9)))
            .expect("有空间");
        assert_eq!(queue.drain(8), 1);
        assert_eq!(queue.release_thread(), Some(main_thread));
        producer
            .push(Arc::new(snapshot_with(128, 10)))
            .expect("有空间");
        std::thread::scope(|scope| {
            let queue = &mut queue;
            scope.spawn(move || {
                assert_eq!(queue.drain(8), 1, "第二个线程真的回收了一条");
            });
        });
        assert_eq!(queue.foreign_drains(), 1, "换线程出队必须被记账");
        assert_eq!(queue.release_thread(), Some(main_thread), "释放线程不回退");
    }

    /// [MUST-GATE-012] 的**零泄漏对账**仪器自检：`release_probe::total()` 必须
    /// 与"快照分配被真正释放"一一对应，且**逐线程**计数只归属到跑 `drop` 的那个线程。
    #[test]
    fn release_probe_counts_every_snapshot_drop_on_the_dropping_thread() {
        release_probe::reset_current_thread();
        release_probe::watch_current_thread();
        let before_total = release_probe::total();
        let before_here = release_probe::released_by_current_thread();

        let snapshot = Arc::new(snapshot_with(128, 11));
        // 克隆不增加释放数（同一个分配），最后一个强引用归零才记账。
        drop(Arc::clone(&snapshot));
        assert_eq!(
            release_probe::released_by_current_thread(),
            before_here,
            "还有强引用时不得记账"
        );
        drop(snapshot);
        assert_eq!(
            release_probe::released_by_current_thread(),
            before_here + 1,
            "最后一个强引用归零 ⇒ 记账一次"
        );
        // `total()` 是**全局**量：libtest 会并行跑别的测试，它们也在丢快照
        // ⇒ 这里只能断言"至少涨了 1"。**精确对账**在 `harness = false` 的
        // `tests/snapshot_retire_churn.rs` 里做（那个进程只有本判据的线程）。
        assert!(
            release_probe::total() > before_total,
            "全局释放数必须跟着涨"
        );
        release_probe::unwatch_current_thread();

        // 窗口关掉之后不得再计错线程（本线程的计数不动）。
        drop(snapshot_with(128, 12));
        assert_eq!(
            release_probe::released_by_current_thread(),
            before_here + 1,
            "关掉窗口后本线程的计数不许继续涨"
        );

        // 别的线程上的释放必须记在**那个**线程的账上，而不是本线程。
        let (total_delta, there) = std::thread::spawn(|| {
            release_probe::watch_current_thread();
            let before = release_probe::total();
            drop(snapshot_with(128, 13));
            (
                release_probe::total() - before,
                release_probe::released_by_current_thread(),
            )
        })
        .join()
        .expect("线程不得 panic");
        assert!(total_delta >= 1, "全局释放数必须跟着涨");
        assert_eq!(there, 1, "释放记在了跑 drop 的那个线程上");
        assert_eq!(
            release_probe::released_by_current_thread(),
            before_here + 1,
            "别的线程的释放不许污染本线程的计数（否则判据会把音频线程的 0 读错）"
        );
    }

    // -----------------------------------------------------------------------
    // 跨线程退役记账（`needs` N2/N5）：判据⑥ 的"大数行为"在这里断言
    // -----------------------------------------------------------------------

    /// 判据⑥（计数不饱和/不溢出）：累计量在 `u64::MAX` 附近必须**饱和**，不得回绕。
    ///
    /// "回绕成 0"会把一条健康读数变成**谎报**（"从没释放过"）—— 这正是
    /// `saturating_bump` 存在的理由。两条断言：① 饱和加法本身；② 队列真的 drain 一次
    /// 之后累计量停在 `u64::MAX`（用私有字段预置大数，这是**测试专用**的注入点）。
    #[test]
    fn retire_counters_saturate_instead_of_wrapping() {
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(saturating_bump(&counter, 5), u64::MAX);
        assert_eq!(
            saturating_bump(&counter, 5),
            u64::MAX,
            "已饱和 ⇒ 仍然是 MAX"
        );
        assert_eq!(counter.load(Ordering::Acquire), u64::MAX);
        assert_eq!(saturating_bump(&counter, 0), u64::MAX, "0 增量是纯读");

        // 队列级：预置成 `u64::MAX - 1`，再真的回收 2 条 ⇒ 停在 `u64::MAX`（不是 1）。
        let (mut producer, mut queue) = retire_channel(4);
        producer
            .push(Arc::new(snapshot_with(128, 1)))
            .expect("容量 4 有空间");
        producer
            .push(Arc::new(snapshot_with(128, 2)))
            .expect("容量 4 有空间");
        queue
            .accounting
            .drained
            .store(u64::MAX - 1, Ordering::Release);
        queue
            .accounting
            .drain_calls
            .store(u64::MAX - 1, Ordering::Release);
        assert_eq!(queue.drain(4), 2);
        assert_eq!(queue.dropped(), u64::MAX, "饱和，而不是回绕成 1");
        assert_eq!(queue.drain_calls(), u64::MAX);
        assert_eq!(queue.foreign_drains(), 0);
        // 再排一次空队列 ⇒ 非空 drain 计数不动（结构性判据不受空转影响）。
        assert_eq!(queue.drain(4), 0);
        assert_eq!(queue.drain_calls(), u64::MAX);
    }

    /// 判据⑥ 的另一半：写者侧 `prune` 的累计量同样饱和（它走的是同一条饱和加法）。
    #[test]
    fn slot_pruned_counter_saturates_instead_of_wrapping() {
        let slot = SnapshotSlot::new(snapshot_with(128, 0));
        slot.publish(snapshot_with(128, 1));
        slot.publish(snapshot_with(128, 2));
        assert_eq!(slot.pending_len(), 2, "没有在册读者 ⇒ 两项都可回收");
        slot.pruned.store(u64::MAX - 1, Ordering::Release);
        assert_eq!(slot.prune(), 2);
        assert_eq!(slot.pruned(), u64::MAX, "饱和，而不是回绕成 1");
        assert_eq!(slot.prune(), 0);
        assert_eq!(slot.pruned(), u64::MAX);
    }

    /// 判据⑥ 的"量规不回绕"：`pending` 是跨线程镜像，但它是
    /// **两个单调量之差**（`pushed − drained`）而不是一个被覆写的量规
    /// ⇒ 它既不会回绕，也**没有**能丢掉一次 `+1` 的窗口（见 `RetireAccounting` 文档）。
    ///
    /// ⚠ 这条测试是**改口径**过的：第一版叫
    /// `retire_pending_mirror_is_overwritten_by_drain_and_self_heals`，断言
    /// "人工把镜像写成 999 ⇒ 下一次 drain 用真实剩余盖掉"。那个"自愈"正是 CI 变红的机制
    /// （覆写与音频线程的 `+1` 不原子 ⇒ 永久少记一条）；现在改成断言**按构造成立的不变量**。
    #[test]
    fn retire_pending_mirror_is_the_difference_of_two_monotonic_counters() {
        let (mut producer, mut queue) = retire_channel(8);
        producer
            .push(Arc::new(snapshot_with(128, 1)))
            .expect("容量 8 有空间");
        assert_eq!(queue.accounting().pending(), 1, "push 成功 ⇒ 入队数 +1");
        assert_eq!(queue.accounting().pushed(), 1);
        assert_eq!(queue.accounting().drained(), 0);
        assert_eq!(queue.drain(8), 1);
        assert_eq!(queue.accounting().pending(), 0, "出队 1 ⇒ 差值为 0");
        assert_eq!(queue.accounting().pushed(), 1);
        assert_eq!(queue.accounting().drained(), 1);
        assert_eq!(queue.pending(), 0);
        assert_eq!(queue.accounting().drain_calls(), 1);

        // 一个"入队数不动、出队数被人工抬高"的越界状态只会把量规夹到 0（饱和减法），
        // 绝不会**回绕成 u64::MAX** —— 控制面不会读到一个天文数字的积压。
        queue.accounting.drained.store(u64::MAX, Ordering::Release);
        assert_eq!(queue.accounting().pending(), 0, "饱和减法，不回绕");
    }

    /// **见证（判据 ③ 的库内版本）**：`drain` 与 `push` **真并发**之后，
    /// 每个**静止点**上 `RetireAccounting::pending()` 必须与精确读数
    /// （`Consumer::slots()`）**逐项相等**。
    ///
    /// # 为什么这条是"注入 ⇒ 变红"的宿主
    ///
    /// 它每个 epoch 取一个静止点样本（本机实跑 `EPOCHS` 个），所以"镜像少记/多记一次"
    /// 这类注入**必定**在某个样本上暴露。判据本身**不含任何容差**：静止点上必须是等号。
    ///
    /// # 静止点协议（每个 epoch）—— 用**代际回执**，不用"睡一会儿"
    ///
    /// ```text
    ///   主线程（drain 侧）                            生产者线程（push 侧）
    ///   ─────────────────────────────────────────     ────────────────────────────────
    ///   ① 清掉上一轮尾巴（此刻生产者已回执 ⇒ 静止）
    ///   ② base_pushed = pushed；base_ack = ack
    ///   ③ cmd = PUSH
    ///                                                 ④ 连续 push，直到 cmd != PUSH
    ///   ⑤ 等 pushed > base_pushed（本轮真推了）
    ///   ⑥ queue.drain(全部)        ← 与 ④ 真并发
    ///   ⑦ cmd = PARK
    ///                                                 ⑧ 退出 push 循环，ack += 1（Release）
    ///   ⑨ 等 ack > base_ack（Acquire）⇒ ⑧ 之后不可能再有 push
    ///   ⑩ 静止点：pending() == consumer.slots()
    /// ```
    ///
    /// 为什么必须是**代际**回执（`ack` 只增不减）而不是一个布尔"停/走"状态：
    /// 第一版把"停下"与"收工"写成**同一个**状态值 ⇒ 生产者在每个 epoch 结束时都可能
    /// 直接**退出线程**，下一轮的"等环里有货"就会空转到断言红（本机实测：
    /// 带负载连跑 14 次复现，`snapshot.rs:2139:17: 生产者没有开始 push`）。
    /// 那是**判据自己的状态机**缺陷，不是被测对象的漂移 —— 修法是**加回执世代**，
    /// 不是把断言放宽。
    ///
    /// ⑧→⑨ 的 Release/Acquire 把"生产者已经停下"变成**可判定**的事实：Acquire 载入
    /// `ack` 与生产者的 Release 存储同步 ⇒ 生产者在 ⑧ 之前的**全部** `+1` 都对本线程可见。
    #[test]
    fn pending_mirror_stays_exact_at_every_quiescent_point_while_drain_races_push() {
        use std::sync::atomic::{AtomicU8, AtomicU64};

        const EPOCHS: usize = 400;
        const PUSH: u8 = 1;
        const PARK: u8 = 2;
        const QUIT: u8 = 3;

        let payload = Arc::new(snapshot_with(128, 7));
        let (mut producer, mut queue) = retire_channel(1024);
        let accounting = Arc::clone(queue.accounting());
        let cmd = Arc::new(AtomicU8::new(PARK));
        let ack = Arc::new(AtomicU64::new(0));

        let producer_thread = {
            let cmd = Arc::clone(&cmd);
            let ack = Arc::clone(&ack);
            let payload = Arc::clone(&payload);
            std::thread::spawn(move || -> u64 {
                let mut pushed = 0u64;
                loop {
                    // 等命令：**只有 QUIT 才退出**；PARK 只是"回到等待位"（不是收工）。
                    loop {
                        match cmd.load(Ordering::Acquire) {
                            PUSH => break,
                            QUIT => {
                                ack.fetch_add(1, Ordering::Release);
                                return pushed;
                            }
                            _ => std::hint::spin_loop(),
                        }
                    }
                    // 连续 push，直到主线程把命令改成 PARK（或 QUIT）。
                    while cmd.load(Ordering::Acquire) == PUSH {
                        if producer.push(Arc::clone(&payload)).is_ok() {
                            pushed += 1;
                        }
                    }
                    // 回执：主线程据此判定"此刻没有在飞的 push"。
                    ack.fetch_add(1, Ordering::Release);
                }
            })
        };

        let mut samples = 0usize;
        let mut non_zero_samples = 0usize;
        let mut max_exact = 0usize;
        let mut base_ack = 0u64;
        for _ in 0..EPOCHS {
            // ① 上一轮已回执 ⇒ 生产者停在等待位；清掉上一轮的尾巴，
            //    让本轮的 push 一定推得进环（否则"等 pushed 增长"会假红）。
            queue.drain(usize::MAX);
            let base_pushed = accounting.pushed();
            // ②③ 发令：生产者开始连续 push。
            cmd.store(PUSH, Ordering::Release);
            // ⑤ 等**本代**真的发生了一次入队（否则这次 drain 没有并发可言，见证是空话）。
            let mut spins = 0u64;
            while accounting.pushed() == base_pushed {
                std::hint::spin_loop();
                spins += 1;
                assert!(spins < 1_000_000_000, "生产者没有开始 push");
            }
            // ⑥ 与生产者**真并发**的一次排空（判据的被测对象就是这个交错）。
            queue.drain(usize::MAX);
            // ⑦⑨ 令其停下，并等到**本代**的回执（`ack > base_ack`）。
            cmd.store(PARK, Ordering::Release);
            let mut spins = 0u64;
            while ack.load(Ordering::Acquire) <= base_ack {
                std::hint::spin_loop();
                spins += 1;
                assert!(spins < 1_000_000_000, "生产者没有回执静止");
            }
            base_ack = ack.load(Ordering::Acquire);
            // ⑩ 静止点。
            let exact = queue.pending();
            let mirrored = accounting.pending();
            samples += 1;
            if exact > 0 {
                non_zero_samples += 1;
            }
            max_exact = max_exact.max(exact);
            assert_eq!(
                mirrored, exact as u64,
                "静止点上镜像必须与精确读数相等（第 {samples} 个样本）"
            );
            // 结构等式：入队 − 出队 == 精确占用。
            assert_eq!(
                accounting.pushed() - accounting.drained(),
                exact as u64,
                "静止点上 pushed − drained 必须等于精确占用（第 {samples} 个样本）"
            );
        }
        // 收工：QUIT 是**唯一**能让生产者退出的命令；join 之后再验一次静止点。
        cmd.store(QUIT, Ordering::Release);
        let pushed_total = producer_thread.join().expect("生产者线程不该 panic");
        assert!(pushed_total > 0, "生产者一条都没推进去 ⇒ 见证是空的");
        assert_eq!(samples, EPOCHS, "样本数必须真的是 {EPOCHS} 个");
        assert!(
            non_zero_samples > 0,
            "所有样本的精确读数都是 0 ⇒ 比较的是两个 0（假绿）"
        );
        assert!(max_exact > 0, "精确读数从来没到过 0 以上");
        assert_eq!(accounting.pending(), queue.pending() as u64, "收尾静止点");
        assert!(accounting.pushed() >= pushed_total);
        assert!(accounting.drained() > 0, "一次都没出队 ⇒ 并发交错没被覆盖");
    }

    /// 判据：`RetireProducer` 的手写 `Debug` 必须是 **non_exhaustive** 形状，
    /// 且**不**暴露环的内部。
    ///
    /// 该 `Debug` 是手写的，理由写在实现旁：`rtrb::Producer` 的可调试性**不构成本模块的
    /// 契约**，这里只暴露记账句柄 ⇒ 输出的末尾必须是 `.. }`（`finish_non_exhaustive`），
    /// 而且不得出现环的类型名。
    ///
    /// **量什么**：`format!("{producer:?}")` 的文本（单位：字符）。
    /// 注入实测（第四批）：`.finish_non_exhaustive()` → `.finish()` ⇒ 本判据实测变红
    /// （末尾从 `.. }` 变成 `}`）。
    #[test]
    fn the_retire_producer_debug_is_non_exhaustive_and_hides_the_ring() {
        let (producer, _queue) = retire_channel(4);
        let text = format!("{producer:?}");
        assert!(
            text.starts_with("RetireProducer {"),
            "结构体名是契约（实得 {text}）"
        );
        assert!(text.contains("accounting:"), "字段名是契约（实得 {text}）");
        assert!(
            text.trim_end().ends_with(".. }"),
            "必须是 non_exhaustive 形状（末尾 `.. }}`，实得 {text}）"
        );
        assert!(
            !text.contains("rtrb"),
            "不得暴露环的内部类型（实得 {text}）"
        );
    }

    // -----------------------------------------------------------------------
    // ADR-0071：延音踏板 CC64（调度层、tick 域）
    // -----------------------------------------------------------------------

    /// CC64 泳道夹具（线性点；`read_enabled` 由调用方定）。
    fn pedal_lane_for(
        track_id: EntityId,
        points: &[(u64, f32)],
        read_enabled: bool,
    ) -> AutomationLane {
        pedal_lane_for_channel(track_id, points, read_enabled, None)
    }

    /// 同上，另指定泳道通道（`Some(ch)` = 导入的通道泳道）。
    fn pedal_lane_for_channel(
        track_id: EntityId,
        points: &[(u64, f32)],
        read_enabled: bool,
        channel: Option<u8>,
    ) -> AutomationLane {
        let mut lane_points = BTreeMap::new();
        for (tick, value) in points {
            let id = EntityId::new();
            lane_points.insert(
                id,
                AutomationPoint {
                    id,
                    tick: *tick,
                    value: *value,
                    curve: CurveType::Linear,
                },
            );
        }
        AutomationLane {
            target: AutomationTarget::MidiCc {
                track_id,
                controller: SUSTAIN_PEDAL_CC,
                channel,
            },
            points: lane_points,
            read_enabled,
            write_mode: AutomationWriteMode::Off,
            domain: None,
        }
    }

    /// 踏板泳道规约：(点位，`read_enabled`，通道)。
    /// 通道 `None` = 画出/工具创建的无通道泳道；`Some(ch)` = 导入的通道泳道。
    type PedalLaneSpec<'a> = (&'a [(u64, f32)], bool, Option<u8>);

    /// 一条 MIDI 轨 + 一个片段（起点 0、时值 = 最长音符末 tick）+ 可选的 CC64 泳道。
    ///
    /// 栅格：120 BPM / 48 kHz / 960 PPQ ⇒ **1 tick = 25 样本**。
    /// 音符元组 =（起点 tick，时值 tick，音高，ratchet）。
    /// 踏板参数 =（点位，`read_enabled`）；泳道在取到真实轨身份后才建。
    fn pedal_project(
        notes: &[(u64, u64, u8, Option<u8>)],
        pedal: Option<(&[(u64, f32)], bool)>,
    ) -> (YebanProjectV1, EntityId) {
        let lanes: Vec<PedalLaneSpec<'_>> = pedal
            .map(|(points, read_enabled)| vec![(points, read_enabled, None)])
            .unwrap_or_default();
        pedal_project_lanes(notes, &lanes)
    }

    /// `pedal_project` 的多泳道版：`lanes` 每项 =（点位，`read_enabled`，通道）。
    /// 通道 `None` = 画出/工具创建的无通道泳道；`Some(ch)` = 导入的通道泳道。
    fn pedal_project_lanes(
        notes: &[(u64, u64, u8, Option<u8>)],
        lanes: &[PedalLaneSpec<'_>],
    ) -> (YebanProjectV1, EntityId) {
        let mut project = simple_project();
        project.bpm = 120.0;
        // `validate()` 要求主总线以 `Master` 种轨在表里（`simple_project` 本身
        // 只放了一条 MIDI 轨；`from_project` 的判据不调 `validate`，故此前没暴露）。
        let master = project.master_bus_track_id;
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != master)
            .expect("simple_project 有一条 MIDI 轨");
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut note_map = BTreeMap::new();
        for (start, duration, pitch, ratchet) in notes {
            let id = EntityId::new();
            let mut note = MidiNote::new(id, *start, *pitch, *duration);
            note.velocity = 100;
            note.ratchet = *ratchet;
            note_map.insert(id, note);
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Clip".to_owned(),
                content: ClipContent::Midi { notes: note_map },
            },
        );
        let span = notes
            .iter()
            .map(|(start, duration, _, _)| start + duration)
            .max()
            .unwrap_or(960);
        let track = project.tracks.get_mut(&track_id).expect("轨");
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: span,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        for (points, read_enabled, channel) in lanes {
            let lane = pedal_lane_for_channel(track_id, points, *read_enabled, *channel);
            track.automation_lanes.insert(lane.target, lane);
        }
        project.validate().expect("夹具必须合法");
        (project, track_id)
    }

    /// 投影后本轨已调度音符的 `(起点样本, 终点样本)`（按调度序）。
    fn scheduled_spans(project: &YebanProjectV1, track_id: EntityId) -> Vec<(u64, u64)> {
        let (schedules, _) = project_schedules(project, &project.tempo());
        schedules[&track_id]
            .notes()
            .iter()
            .map(|note| (note.start_sample(), note.end_sample()))
            .collect()
    }

    /// ADR-0071 判据 P1（全踏板）：音符 0..960、踏板 0 踩下（127）1920 抬起（0）
    /// ⇒ 发声终点延到 1920 tick = 48000 样本。踏板曲线取**阶梯形**（真实踏板
    /// 数据的形状：踩下后值恒为 127，抬起时才跌到 0）；两点斜坡 `(0,127),(1920,0)`
    /// 在松键 tick 960 处值已降到 63.5（半踏板），不是全踏板 —— 那是判据 P5
    /// 斜坡的情形。抬起弦 `(1920,127)→(1921,0)` 交 64 于 1920.496 → 四舍五入 1920。
    #[test]
    fn pedal_holds_a_note_until_the_pedal_lifts() {
        let (project, track_id) = pedal_project(
            &[(0, 960, 69, None)],
            Some((&[(0, 127.0), (1920, 127.0), (1921, 0.0)], true)),
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 48_000)],
            "踏板抬起 tick 1920 ⇒ 48000 样本"
        );
    }

    /// ADR-0071 正对照：没有 CC64 泳道 ⇒ 终点不动（与接线前逐位相同）。
    #[test]
    fn without_a_pedal_lane_the_note_ends_on_time() {
        let (project, track_id) = pedal_project(&[(0, 960, 69, None)], None);
        assert_eq!(scheduled_spans(&project, track_id), vec![(0, 24_000)]);
    }

    /// ADR-0071 判据 P2：踏板在音符松键前已抬起（480 抬起、音符 960 结束）
    /// ⇒ 不保持。
    #[test]
    fn pedal_lifted_before_note_off_does_not_hold() {
        let (project, track_id) = pedal_project(
            &[(0, 960, 69, None)],
            Some((&[(0, 127.0), (480, 0.0)], true)),
        );
        assert_eq!(scheduled_spans(&project, track_id), vec![(0, 24_000)]);
    }

    /// ADR-0071 判据 P3（半踏板）：踏板深度 32（`32/64 = 0.5`）、1920 回到 0
    /// ⇒ 保持区间减半：960 + (1920 − 960) × 0.5 = 1440 tick = 36000 样本。
    /// 同样取阶梯形（松键处值恒为 32）；回 0 弦 `(1919,32)→(1920,0)` 交 0 于
    /// 1920 整点（`frac = 1.0`）。
    #[test]
    fn half_pedal_holds_a_fraction_of_the_down_interval() {
        let (project, track_id) = pedal_project(
            &[(0, 960, 69, None)],
            Some((&[(0, 32.0), (1919, 32.0), (1920, 0.0)], true)),
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 36_000)],
            "半踏板深度 32 ⇒ 保持一半"
        );
    }

    /// ADR-0071 判据 P4（踏板到数据末仍未抬起）：单点 (0, 127) 踏板 ⇒ 保持到
    /// 本轨内容末 tick（两音符中最长的 1920）⇒ 两音符终点都是 48000 样本。
    #[test]
    fn pedal_never_lifting_holds_to_the_end_of_track_content() {
        let (project, track_id) = pedal_project(
            &[(0, 960, 69, None), (0, 1920, 72, None)],
            Some((&[(0, 127.0)], true)),
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 48_000), (0, 48_000)],
            "A 被延到内容末 1920；B 本来就到 1920"
        );
    }

    /// ADR-0071 判据 P5（斜坡交点）：踏板 0→2880 从 127 线性降到 0，音符 960 松键
    /// ⇒ 跌破 64 的交点在 2880 × 63/127 ≈ 1428.66 → 1429 tick（四舍五入）。
    #[test]
    fn pedal_crossing_on_a_ramp_is_interpolated() {
        let lane = pedal_lane_for(EntityId::new(), &[(0, 127.0), (2880, 0.0)], true);
        assert_eq!(
            pedal_hold_end_tick(&lane, 960, 2880),
            1429,
            "2880 × 63/127 = 1428.66 ⇒ 1429"
        );
    }

    /// ADR-0071 判据 P6：`read_enabled = false` 的踏板泳道 ⇒ 视为不存在。
    #[test]
    fn read_disabled_pedal_lane_is_ignored() {
        let (project, track_id) = pedal_project(
            &[(0, 960, 69, None)],
            Some((&[(0, 127.0), (1920, 0.0)], false)),
        );
        assert_eq!(scheduled_spans(&project, track_id), vec![(0, 24_000)]);
    }

    /// ADR-0071 判据 P7（ratchet）：时值 960 的音符拆成两脉冲时，只有**最后**
    /// 一脉冲被踏板延（480..960 → 480..1920）；第一脉冲 0..480 不动。
    #[test]
    fn ratchet_only_the_last_pulse_is_held() {
        let (project, track_id) = pedal_project(
            &[(0, 960, 69, Some(2))],
            Some((&[(0, 127.0), (1920, 127.0), (1921, 0.0)], true)),
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 12_000), (12_000, 48_000)],
            "第一脉冲 0..480 tick 不动；第二脉冲延到踏板抬起"
        );
    }

    /// ADR-0071 判据 P8（T-FIX-2014075，导入半边）：通道 2 的 CC64 泳道
    /// （导入的 `channel:Some(2)`）同样延长音符 —— 投影不再只查 `channel:None`。
    #[test]
    fn channel_specific_pedal_lane_holds_the_note() {
        let (project, track_id) = pedal_project_lanes(
            &[(0, 960, 69, None)],
            &[(&[(0, 127.0), (1920, 127.0), (1921, 0.0)], true, Some(2))],
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 48_000)],
            "通道 2 踏板 1920 抬起 ⇒ 48000 样本"
        );
    }

    /// ADR-0071 判据 P9（T-FIX-2014075，多通道合并）：ch0 在 960 抬起、ch2
    /// 保持到 1920 ⇒ 合并后延到最后抬起的通道（1920），不丢弃任一通道。
    #[test]
    fn two_channel_pedal_lanes_merge_last_lift_wins() {
        let (project, track_id) = pedal_project_lanes(
            &[(0, 960, 69, None)],
            &[
                (&[(0, 127.0), (960, 127.0), (961, 0.0)], true, Some(0)),
                (&[(0, 127.0), (1920, 127.0), (1921, 0.0)], true, Some(2)),
            ],
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 48_000)],
            "ch0 960 抬起、ch2 1920 抬起 ⇒ 延到 1920"
        );
    }

    /// ADR-0071 判据 P10（T-FIX-2014075）：通道泳道 `read_enabled = false`
    /// ⇒ 不参与合并，视为不存在。
    #[test]
    fn read_disabled_channel_specific_pedal_lane_is_ignored() {
        let (project, track_id) = pedal_project_lanes(
            &[(0, 960, 69, None)],
            &[(&[(0, 127.0), (1920, 127.0), (1921, 0.0)], false, Some(2))],
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 24_000)],
            "读关的通道泳道不延长"
        );
    }

    /// ADR-0071 判据 P11（T-FIX-2014075）：`channel:None`（画出）与
    /// `channel:Some`（导入）共存时合并 —— None 在 960 抬起、Some(3) 保持
    /// 到 1920 ⇒ 延到 1920。
    #[test]
    fn channel_none_and_channel_specific_lanes_merge() {
        let (project, track_id) = pedal_project_lanes(
            &[(0, 960, 69, None)],
            &[
                (&[(0, 127.0), (960, 127.0), (961, 0.0)], true, None),
                (&[(0, 127.0), (1920, 127.0), (1921, 0.0)], true, Some(3)),
            ],
        );
        assert_eq!(
            scheduled_spans(&project, track_id),
            vec![(0, 48_000)],
            "None 960 抬起、ch3 1920 抬起 ⇒ 延到 1920"
        );
    }

    #[test]
    fn try_attach_rejects_second_reader_until_first_drops() {
        let initial = EngineSnapshot::from_project(&simple_project(), 0).expect("简单工程可编译");
        let slot = SnapshotSlot::new(initial);
        let (p1, _c1) = retire_channel(4);
        let (p2, _c2) = retire_channel(4);
        let first = SnapshotReader::try_attach(&slot, p1).expect("首个读者必须成功绑定");
        assert!(
            matches!(
                SnapshotReader::try_attach(&slot, p2),
                Err(ReaderAlreadyAttached)
            ),
            "同一 SnapshotSlot 不允许并发绑定第二个活跃读者"
        );
        drop(first);
        let (p3, _c3) = retire_channel(4);
        let second = SnapshotReader::try_attach(&slot, p3).expect("原读者释放后必须允许重新绑定");
        drop(second);
    }

    #[test]
    fn from_arc_creates_isolated_slot_sharing_snapshot_allocation() {
        let initial = EngineSnapshot::from_project(&simple_project(), 0).expect("简单工程可编译");
        let slot1 = SnapshotSlot::new(initial);
        let (p1, _c1) = retire_channel(4);
        let reader1 = SnapshotReader::try_attach(&slot1, p1).expect("slot1 读者必须成功绑定");

        let snap_arc = slot1.current();
        let slot2 = SnapshotSlot::from_arc(Arc::clone(&snap_arc));
        assert_eq!(slot1.current_ptr(), slot2.current_ptr());

        let (p2, _c2) = retire_channel(4);
        let reader2 =
            SnapshotReader::try_attach(&slot2, p2).expect("from_arc 新槽位应独立绑定读者");
        drop(reader2);
        drop(reader1);
    }

    #[test]
    fn concurrent_publish_arc_keeps_epoch_and_prune_consistent() {
        let base = simple_project();
        let initial = EngineSnapshot::from_project(&base, 0).expect("简单工程可编译");
        let slot = SnapshotSlot::new(initial);
        let (producer, mut consumer) = retire_channel(256);
        let mut reader = SnapshotReader::try_attach(&slot, producer).expect("读者绑定");

        const THREADS: u64 = 4;
        const ITERS: u64 = 50;
        std::thread::scope(|scope| {
            for t in 0..THREADS {
                let slot = Arc::clone(&slot);
                let base = &base;
                scope.spawn(move || {
                    for i in 1..=ITERS {
                        let rev = t * ITERS + i;
                        let snap = EngineSnapshot::from_project(base, rev).expect("简单工程可编译");
                        slot.publish_arc(Arc::new(snap));
                    }
                });
            }
            for _ in 0..(THREADS * ITERS) {
                if let Some(snap) = reader.begin_block() {
                    let _ = snap.revision();
                }
                reader.end_block();
                let _ = consumer.drain(256);
                let _ = slot.prune();
            }
        });

        drop(reader);
        let _ = consumer.drain(256);
        let _ = slot.prune();
        assert_eq!(slot.epoch(), THREADS * ITERS);
        assert_eq!(slot.published(), 1 + THREADS * ITERS);
        assert_eq!(slot.pending_len(), 0);
        assert_eq!(slot.pruned(), THREADS * ITERS);
    }
}
