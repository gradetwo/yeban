//! VU / 峰值电平计量的独立 SPSC 解耦与**实时侧电平状态机**。[ARCH-UI-002, ROAD-M2-008]
//!
//! 规范原文（[ARCH-UI-002]）：
//!
//! > UI 线程绝不直接读取音频实时上下文。实时线程以 60Hz 速度向无锁 Meter SPSC
//! > 压入真峰值与 RMS 电平，UI 线程定时器批量出队更新 Slint Properties。
//!
//! 工程含义：
//!
//! 1. **独立队列**：电平数据量远大于参数事件（每轨每量子一条），必须与参数队列分开，
//!    否则电平洪峰会挤掉参数/音符事件 [ROAD-M2-008]；
//! 2. **高容量**：UI 以 60Hz 抽干，音频线程以 `sample_rate / block_frames` Hz 生产
//!    （48kHz / 128 = 375Hz）⇒ 一个 UI 帧积压 ~6 条/轨。默认容量 8192 条足够 64 轨；
//! 3. **有损**：队列满时 `rtrb::Producer::push_partial_slice` 只写入装得下的**前缀**，
//!    被丢的是**最新**的那几条帧（不是最旧的）。丢一帧只是 UI 少跳一次，
//!    而阻塞音频线程会直接爆音 —— 所以宁可丢。**丢了多少必须可观测**：
//!    [`MeterPublisher::dropped`] > 0 就是"UI 已经落后到会丢最新帧"的健康告警；
//!    每帧都带 `quantum`，UI 因此能判断自己看到的是不是最新的
//!    （见 [`MeterBoard::latest_quantum`]）。
//!
//! 生产侧使用批量 API（一次 `push_partial_slice` 推送本量子的全部轨），
//! 消费侧有两条路：
//!
//! | 消费 API | 语义 | 契约 |
//! | :--- | :--- | :--- |
//! | [`MeterCollector::tick`] | FIFO：把当前可读的**前缀**搬到 scratch | 每 tick **恰好一次**批量读 |
//! | [`MeterCollector::drain_latest`] | 丢弃旧帧、只留**每节点最新**一帧 | 循环批量读直到抽干 |
//!
//! ## 真峰值 / 真 RMS 从哪来
//!
//! 电平口径全部在 [`crate::level`]（零依赖纯函数/纯状态机）：峰值、峰值保持（20 dB/s
//! 指数释放）、块 RMS、平滑 RMS（τ=300 ms 一阶低通）、dBFS 换算、`NaN`/`±∞` 钳位。
//! 本模块负责**把口径接到 SPSC 上**：
//!
//! - [`MeterBank`] 是音频线程私有的**每节点状态机**（定长数组 + 线性对齐，零分配）；
//! - [`MeterFrame`] 是过队列的 `Copy` 载荷（无 `Drop` ⇒ 音频线程出队不会释放内存 [红线 7]）。
//!
//! ## 结构性契约（判据钉住的）
//!
//! - 音频线程**每个量子恰好一次** `publish`，一次推 `轨道数 + 母线 1 条`；
//! - `publish` 绝不阻塞、绝不扩容（满则丢并计数）；
//! - `NaN`/`Inf` 输入不得让任何一帧变成 `NaN`（[`MeterFrame::is_sane`]）；
//! - **弹道系数属于池**：[`MeterBank::set_quanta_per_second`] 记下本池当前的每秒
//!   量子数，**惰性建立**的槽位与 [`MeterBank::reset`] 都按它建检测器 ⇒ 一条轨的
//!   弹道不取决于"它的槽位是在哪一次修订被建立的"。

use rtrb::{Consumer, Producer, RingBuffer};
use yeban_dsp::loudness::GatedLoudness;
use yeban_model::EntityId;

use crate::level::{
    self, DEFAULT_PEAK_DECAY_DB_PER_SEC, DEFAULT_QUANTA_PER_SECOND, DEFAULT_RMS_TIME_CONSTANT_SEC,
    LevelDetector, LevelReading, dbfs, dbfs_clamped,
};

/// 把每秒量子数钳到合法域：与 `LevelDetector::set_ballistics` 的回落口径**逐字相同**
/// （非有限或 ≤ 0 ⇒ [`DEFAULT_QUANTA_PER_SECOND`]）。
///
/// 池必须与器件用**同一个**口径判合法，否则"池记下的数"与"器件实际用的系数"会分叉。
#[must_use]
fn sanitise_quanta_per_second(quanta_per_second: f32) -> f32 {
    if quanta_per_second.is_finite() && quanta_per_second > 0.0 {
        quanta_per_second
    } else {
        DEFAULT_QUANTA_PER_SECOND
    }
}

/// 按**给定的**每秒量子数建一台电平检测器（沿用默认的 20 dB/s 与 τ = 300 ms）。
///
/// 它与 `LevelDetector::set_quanta_per_second`（本池刷新在册槽位时用的那一个）
/// **是同一条算术**：两者都调用 `set_ballistics(qps, 默认 dB/s, 默认 τ)` ⇒
/// "刷新一个已有槽位"与"新建一个槽位"得到的系数**逐位相同**。
#[must_use]
fn detector_at(quanta_per_second: f32) -> LevelDetector {
    LevelDetector::with_ballistics(
        quanta_per_second,
        DEFAULT_PEAK_DECAY_DB_PER_SEC,
        DEFAULT_RMS_TIME_CONSTANT_SEC,
    )
}

/// 电平队列默认容量（条）。
pub const DEFAULT_METER_CAPACITY: usize = 8192;

/// UI 侧建议的栈上临时缓冲长度。
pub const SCRATCH_METERS: usize = 256;

/// [`MeterCollector::drain_latest`] 的栈上搬运块长度（条）。
///
/// 一次 `pop_partial_slice` 最多搬这么多条；抽干就是循环若干次。
/// 选 128：栈上 128 × `sizeof(MeterFrame)`，对 UI 线程完全无压力。
pub const DRAIN_CHUNK: usize = 128;

/// 一条电平计量帧（`Copy`，无 `Drop` ⇒ 音频线程出队不会释放内存 [红线 7]）。
///
/// 四个电平字段都是**线性幅度**（1.0 = 0 dBFS），并且保证有限
/// （[`is_sane`](Self::is_sane)）；dBFS 换算在 UI 侧按需做，见
/// [`peak_dbfs`](Self::peak_dbfs) / [`peak_hold_dbfs`](Self::peak_hold_dbfs) /
/// [`rms_dbfs`](Self::rms_dbfs)。
///
/// 两个响度字段是 **ITU-R BS.1770-4 的真实读数**（K 加权 + 400 ms / 3 s 窗口，
/// 由 [`GatedLoudness`] 在主总线计量时产出，见
/// [`MeterBank::measure_master_bus_stereo`]），**不是** `rms_dbfs − 0.691`：
/// 旧的 app 侧公式把平滑 RMS 减 0.691 冒充 LUFS，在 K 加权敏感的信号上
/// （例如 997 Hz 正弦）会错几个 dB。响度字段恒为有限值或负无穷
/// （`−∞` = 还没有完整窗口 / 静音 / 采样率不支持 ⇒ 没有读数，绝不是 0 LUFS）；
/// `NaN` 永远不合法（见 [`is_sane`](Self::is_sane)）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterFrame {
    /// 计量对象（音轨 / 总线身份）。
    pub node: EntityId,
    /// 量子序号（`sample_rate / block_frames` 递增），UI 用它判断数据新鲜度。
    pub quantum: u64,
    /// 本量子绝对值峰值（线性幅度；立体声时是两声道最大，即"联动"读数）。
    pub peak: f32,
    /// 左声道本量子峰值（线性幅度）。单声道节点与 `peak` 相同；
    /// 主总线由 `measure_bus_stereo` 填入**各自声道**的真实峰值。
    pub peak_l: f32,
    /// 右声道本量子峰值（同上）。
    pub peak_r: f32,
    /// 峰值保持：`max(peak, 上一量子保持 × 释放乘子)`，默认 20 dB/s。
    pub peak_hold: f32,
    /// 本量子 RMS（线性幅度）。
    pub rms: f32,
    /// 平滑 RMS：均方经一阶低通（τ=300 ms）后开方。
    pub rms_smoothed: f32,
    /// 瞬时响度 momentary（400 ms 窗口，LUFS）。
    ///
    /// 只有**主总线**的帧由 [`MeterBank::measure_master_bus_stereo`] 填入真实读数；
    /// 轨道 / 组总线帧一律是负无穷（它们不走响度计量）。
    pub momentary_lufs: f32,
    /// 短时响度 short-term（3 s 窗口，LUFS）。口径同 `momentary_lufs`。
    pub short_term_lufs: f32,
    /// 本量子真峰值（线性幅度，4x Catmull-Rom 样本间插值峰值；主总线由
    /// [`MeterBank::measure_master_bus_stereo`] 填入，其余节点等于 `peak`）。
    pub true_peak: f32,
}

impl Default for MeterFrame {
    /// 全零电平 + **没有响度读数**（负无穷）。
    ///
    /// 手写而不是派生：派生的 `Default` 会把响度字段填成 `0.0`，即谎称"0 LUFS"；
    /// 一条默认帧（例如 `drain_latest` 的栈上搬运块）绝不能冒充一个读数。
    fn default() -> Self {
        Self {
            node: EntityId::default(),
            quantum: 0,
            peak: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            peak_hold: 0.0,
            rms: 0.0,
            rms_smoothed: 0.0,
            momentary_lufs: f32::NEG_INFINITY,
            short_term_lufs: f32::NEG_INFINITY,
            true_peak: 0.0,
        }
    }
}

impl MeterFrame {
    /// 用"本量子块读数"直接构造一帧（`peak_hold = peak`、`rms_smoothed = rms`）。
    ///
    /// 这是给**无状态**场景（离线分析、测试夹具）用的；实时路径走 [`MeterBank`]，
    /// 它带跨量子的弹道状态。
    #[must_use]
    pub const fn new(node: EntityId, quantum: u64, peak: f32, rms: f32) -> Self {
        Self {
            node,
            quantum,
            peak,
            peak_l: peak,
            peak_r: peak,
            peak_hold: peak,
            rms,
            rms_smoothed: rms,
            momentary_lufs: f32::NEG_INFINITY,
            short_term_lufs: f32::NEG_INFINITY,
            true_peak: peak,
        }
    }

    /// 从 [`LevelReading`] 构造（实时路径用的那个）。
    #[must_use]
    pub const fn from_reading(node: EntityId, quantum: u64, reading: LevelReading) -> Self {
        Self {
            node,
            quantum,
            peak: reading.peak,
            peak_l: reading.peak_l,
            peak_r: reading.peak_r,
            peak_hold: reading.peak_hold,
            rms: reading.rms,
            rms_smoothed: reading.rms_smoothed,
            momentary_lufs: f32::NEG_INFINITY,
            short_term_lufs: f32::NEG_INFINITY,
            true_peak: reading.peak,
        }
    }

    /// 从一块样本算出一条**无状态**计量帧（**不做任何分配**）。
    ///
    /// 空切片返回全零帧（RMS 定义为 0，而不是 `0/0 = NaN` —— NaN 会污染 UI 曲线）。
    /// `NaN`/`±∞` 输入经 [`crate::level::sanitize_sample`] 钳位。
    #[must_use]
    pub fn measure(node: EntityId, quantum: u64, samples: &[f32]) -> Self {
        let mut detector = LevelDetector::new();
        Self::from_reading(node, quantum, detector.analyze(samples))
    }

    /// 帧内四个电平字段是否都是有限数（`NaN`/`±∞` 一律为假）。
    ///
    /// 响度字段另算：有限值**或负无穷**都合法（负无穷 = "还没有读数"，见字段文档），
    /// 只有 `NaN` / 正无穷才算不正常。
    #[must_use]
    pub fn is_sane(&self) -> bool {
        self.peak.is_finite()
            && self.peak_l.is_finite()
            && self.peak_r.is_finite()
            && self.peak_hold.is_finite()
            && self.rms.is_finite()
            && self.rms_smoothed.is_finite()
            && (self.momentary_lufs.is_finite() || self.momentary_lufs == f32::NEG_INFINITY)
            && (self.short_term_lufs.is_finite() || self.short_term_lufs == f32::NEG_INFINITY)
            && self.true_peak.is_finite()
            && self.true_peak >= 0.0
    }

    /// 真峰值的 dBTP（`true_peak <= 0` 时返回负无穷）。
    #[must_use]
    pub fn true_peak_dbtp(&self) -> f32 {
        dbfs(self.true_peak)
    }

    /// 峰值的 dBFS（`peak <= 0` 时返回负无穷）。
    #[must_use]
    pub fn peak_dbfs(&self) -> f32 {
        dbfs(self.peak)
    }

    /// 峰值保持的 dBFS。
    #[must_use]
    pub fn peak_hold_dbfs(&self) -> f32 {
        dbfs(self.peak_hold)
    }

    /// 平滑 RMS 的 dBFS。
    #[must_use]
    pub fn rms_dbfs(&self) -> f32 {
        dbfs(self.rms_smoothed)
    }

    /// 峰值 dBFS，按下限钳位（UI 柱高：静音时给有限值而不是 -∞）。
    #[must_use]
    pub fn peak_dbfs_clamped(&self, floor_dbfs: f32) -> f32 {
        dbfs_clamped(self.peak, floor_dbfs)
    }
}

/// 电平队列的生产端（**音频线程**持有）。
#[derive(Debug)]
pub struct MeterPublisher {
    producer: Producer<MeterFrame>,
    bulk_push_calls: u64,
    events_pushed: u64,
    dropped: u64,
}

impl MeterPublisher {
    /// 队列容量（条）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.producer.buffer().capacity()
    }

    /// 批量推送本量子的全部电平帧，返回实际写入条数。
    ///
    /// 恰好一次 `push_partial_slice`（见 [`crate::ring`] 的批量契约）[ROAD-M2-007]。
    /// 队列满时多余的帧被丢弃（`rtrb` 丢的是**前缀之后**的部分，即最新帧）
    /// 并计入 [`dropped`](Self::dropped) —— **绝不阻塞** [红线 7]。
    pub fn publish(&mut self, frames: &[MeterFrame]) -> usize {
        self.bulk_push_calls = self.bulk_push_calls.saturating_add(1);
        let (written, _remainder) = self.producer.push_partial_slice(frames);
        let pushed = written.len();
        self.events_pushed = self.events_pushed.saturating_add(pushed as u64);
        self.dropped = self.dropped.saturating_add((frames.len() - pushed) as u64);
        pushed
    }

    /// 累计批量写次数（**结构性判据**：应等于"有快照的量子数"）。
    #[must_use]
    pub const fn bulk_push_calls(&self) -> u64 {
        self.bulk_push_calls
    }

    /// 累计写入帧数。
    #[must_use]
    pub const fn frames_pushed(&self) -> u64 {
        self.events_pushed
    }

    /// 累计因队列满而丢弃的帧数（UI 若持续不抽，这个数字会上升 —— 可观测的健康指标）。
    ///
    /// ⚠ 本句柄归**音频线程**所有（`EngineRuntime` 的私有字段）⇒ 设备腿下控制面读不到它。
    /// 引擎把**同一个**计数器转发进 [`crate::rt::EngineStats::meter_dropped_frames`]
    /// （以及跨线程只读镜像），控制面因此不必拿到本句柄。
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// 电平队列的消费端（**UI 线程**持有，60Hz 批量抽干）。
#[derive(Debug)]
pub struct MeterCollector {
    consumer: Consumer<MeterFrame>,
    bulk_pop_calls: u64,
    frames_drained: u64,
    frames_superseded: u64,
    ticks: u64,
}

impl MeterCollector {
    /// 当前积压帧数。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.consumer.slots()
    }

    /// 一次 60Hz 抽取：把当前可读的帧**按 FIFO 前缀**批量搬到 `scratch` 前台，返回条数。
    ///
    /// 恰好一次 `pop_partial_slice`。一次抽不完就留到下一帧（下一帧再抽），
    /// 因此 `scratch` 给大一点可以显著降低"UI 永远追不上"的风险。
    /// 只要"丢弃旧帧"比"取回全部"更重要，就应当改用 [`drain_latest`](Self::drain_latest)。
    pub fn tick(&mut self, scratch: &mut [MeterFrame]) -> usize {
        self.ticks = self.ticks.saturating_add(1);
        if scratch.is_empty() {
            return 0;
        }
        self.bulk_pop_calls = self.bulk_pop_calls.saturating_add(1);
        let (filled, _remainder) = self.consumer.pop_partial_slice(scratch);
        let drained = filled.len();
        self.frames_drained = self.frames_drained.saturating_add(drained as u64);
        drained
    }

    /// 一轮 UI 定时器里**抽干整个积压**，并只保留每个节点的最新一帧。
    ///
    /// 返回 `scratch` 中填好的条数（= 本轮见到的不同节点数，≤ `scratch.len()`）。
    /// 这就是"丢弃旧帧、只取最新"的直接实现：
    ///
    /// - 队列里的每一帧都会被**消费掉**（因此积压不会无限增长）；
    /// - 每节点只保留 `quantum` 最大的一帧（同量子重复投递取后者）；
    /// - 全过程中零分配（搬运块在栈上，去重用的就是调用方的 `scratch`）。
    ///
    /// `scratch` 装不下所有节点时：队列**仍然被抽干**（防止积压），装不下的节点帧被丢弃并
    /// 计入 [`frames_superseded`](Self::frames_superseded) —— 下一轮会重新拿到它们的最新帧。
    ///
    /// `frames_superseded` 统计的是**真正被丢弃的帧**：同一节点被更新的一帧覆盖掉的旧帧，
    /// 加上 `scratch` 装不下的帧（`quantum` 更旧的迟到帧也算在内）。
    ///
    /// 结构性契约：`bulk_pop_calls` 每轮增加 `⌈本轮积压 / DRAIN_CHUNK⌉` 次，
    /// 积压恰好是 `DRAIN_CHUNK` 的整数倍时多一次空读（与 [`tick`](Self::tick) 的
    /// "每 tick 恰好一次"不同，见模块文档的表）。
    pub fn drain_latest(&mut self, scratch: &mut [MeterFrame]) -> usize {
        self.ticks = self.ticks.saturating_add(1);
        if scratch.is_empty() {
            return 0;
        }
        let mut chunk = [MeterFrame::default(); DRAIN_CHUNK];
        let mut unique = 0usize;
        let mut consumed = 0usize;
        let mut discarded = 0usize;
        loop {
            self.bulk_pop_calls = self.bulk_pop_calls.saturating_add(1);
            let (filled, _remainder) = self.consumer.pop_partial_slice(&mut chunk);
            let taken = filled.len();
            if taken == 0 {
                break;
            }
            consumed += taken;
            for frame in filled.iter() {
                match scratch[..unique]
                    .iter()
                    .position(|slot| slot.node == frame.node)
                {
                    Some(index) => {
                        if level::supersedes(frame.quantum, scratch[index].quantum) {
                            // 覆盖掉的那一帧被丢弃。
                            scratch[index] = *frame;
                            discarded += 1;
                        } else {
                            // 迟到的旧帧: 直接丢弃。
                            discarded += 1;
                        }
                    }
                    None => {
                        if unique < scratch.len() {
                            scratch[unique] = *frame;
                            unique += 1;
                        } else {
                            discarded += 1;
                        }
                    }
                }
            }
            if taken < DRAIN_CHUNK {
                break;
            }
        }
        self.frames_drained = self.frames_drained.saturating_add(consumed as u64);
        self.frames_superseded = self.frames_superseded.saturating_add(discarded as u64);
        unique
    }

    /// 累计批量读次数（结构性判据用）。
    #[must_use]
    pub const fn bulk_pop_calls(&self) -> u64 {
        self.bulk_pop_calls
    }

    /// 累计抽干帧数（从队列真正取走的条数）。
    #[must_use]
    pub const fn frames_drained(&self) -> u64 {
        self.frames_drained
    }

    /// 累计被丢弃的帧数：同一节点被更新的一帧覆盖掉的旧帧，加上 `scratch` 容量装不下的帧。
    /// `drain_latest` 的去重成果（结构性判据用）。
    #[must_use]
    pub const fn frames_superseded(&self) -> u64 {
        self.frames_superseded
    }

    /// 累计 60Hz tick / drain 次数。
    #[must_use]
    pub const fn ticks(&self) -> u64 {
        self.ticks
    }
}

/// UI 侧"每节点最新电平"面板 [ARCH-UI-002]。
///
/// 电平是**观测量**：UI 只关心每节点最后一个值，中间的过渡帧可以直接覆盖。
/// 因此面板只需要"喂入本次抽到的帧 → 覆盖对应节点"，不需要保留历史。
///
/// 覆盖规则是 [`level::supersedes`]：候选帧量子**不早于**已持有值才被接受
/// ⇒ 迟到的旧帧（乱序、重放、跨 tick 交错）永远不会把新值顶回去。
///
/// 这个类型只活在 UI 线程上，所以允许 `BTreeMap` 插入（可能分配）。仍然用 `BTreeMap`
/// 而不是 `HashMap`，以保持与项目红线 4 一致的确定性迭代顺序（UI 元素顺序稳定）。
#[derive(Clone, Debug, Default)]
pub struct MeterBoard {
    latest: std::collections::BTreeMap<EntityId, MeterFrame>,
}

impl MeterBoard {
    /// 空面板。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一批帧；同节点的旧值被覆盖，返回被更新的节点数。
    pub fn ingest(&mut self, frames: &[MeterFrame]) -> usize {
        let mut updated = 0usize;
        for frame in frames {
            match self.latest.get(&frame.node) {
                Some(previous) if !level::supersedes(frame.quantum, previous.quantum) => {}
                _ => {
                    self.latest.insert(frame.node, *frame);
                    updated += 1;
                }
            }
        }
        updated
    }

    /// 某个节点的最新电平。
    #[must_use]
    pub fn latest(&self, node: &EntityId) -> Option<&MeterFrame> {
        self.latest.get(node)
    }

    /// 面板里最大的量子序号（UI 判断"我看到的是不是最新的"）。
    ///
    /// 与音频线程当前的量子序号比较：落后很多 ⇒ 要么 UI 没抽干，要么队列满丢了最新帧
    /// （此时 [`MeterPublisher::dropped`] > 0）。
    #[must_use]
    pub fn latest_quantum(&self) -> Option<u64> {
        self.latest.values().map(|frame| frame.quantum).max()
    }

    /// 已知节点数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.latest.len()
    }

    /// 是否还没有任何电平。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.latest.is_empty()
    }

    /// 按节点身份升序迭代（确定性）。
    pub fn iter(&self) -> impl Iterator<Item = (&EntityId, &MeterFrame)> {
        self.latest.iter()
    }
}

/// 音频线程私有的**每节点电平状态**槽。
///
/// `Copy` 且无 `Drop`：可以在定长数组里原位创建/淘汰（零分配、零锁）。
#[derive(Clone, Copy, Debug)]
struct MeterSlot {
    node: Option<EntityId>,
    detector: LevelDetector,
    /// 最近一次被计量的量子序号（LRU 淘汰用；`0` = 从未）。
    touched: u64,
}

impl MeterSlot {
    /// 未激活槽。只作为定长数组的初值；被激活时一律经 [`MeterSlot::fresh`] 重建为
    /// 默认弹道。占位检测器是**无弹道**配置（合法的 `const` 值），不参与测量。
    const EMPTY: Self = Self {
        node: None,
        detector: LevelDetector::silent(),
        touched: 0,
    };

    /// 为一个节点新建激活槽（**按池当前的弹道**，不是按器件默认口径）。
    ///
    /// ⚠ 这里曾经写 `LevelDetector::new()`：那是硬编码的 375 量子/s（48 kHz）⇒
    /// 一个在**换采样率之后**才第一次被计量的节点会拿到旧采样率的系数，而它每个量子
    /// 仍被推进一次 ⇒ 峰值保持按 `20 dB/s × (本率 / 48 kHz)` 回落（96 kHz 下是
    /// **40 dB/s**），RMS 时间常数同比例失真。判据见
    /// `tests::a_slot_activated_after_the_rate_change_uses_the_armed_ballistics`。
    fn fresh(node: EntityId, quantum: u64, quanta_per_second: f32) -> Self {
        Self {
            node: Some(node),
            detector: detector_at(quanta_per_second),
            touched: quantum,
        }
    }
}

/// **实时侧**每节点电平状态机（定长数组，零分配）。
///
/// 用法（每个量子）：
///
/// ```ignore
/// bank.begin_quantum();
/// for id in snapshot.tracks().keys() {
///     // 把该轨本量子的渲染结果写进 track_scratch, 然后:
///     scratch_meters[n] = bank.measure(*id, quantum, &track_scratch[..frames])?;
///     n += 1;
/// }
/// scratch_meters[n] = bank.measure_bus_stereo(snapshot.master(), quantum, block.left(), block.right());
/// ```
///
/// ## 节点对齐规则（状态在快照切换后仍然连续）
///
/// 槽位**绑定节点身份**（不是下标）：`measure` 先在定长数组里线性查找该节点的旧槽，
/// 找不到才用空槽。于是：
///
/// - 快照里轨道增删/重排（`BTreeMap` 迭代顺序变化）**不会**丢掉峰值保持与平滑 RMS；
/// - 不同节点的状态**永远不混用**（一个槽只服务一个 `EntityId`）；
/// - 每量子成本是 O(节点数 × 槽数) 次整数比较（典型 64 × 256），无分配、无锁、上界确定。
///
/// ## 容量
///
/// `N` 个槽全被占用时，新节点**淘汰最久未被计量的那个槽**（它的状态本轮本来就没用上），
/// 计数进 [`capacity_drops`](Self::capacity_drops) —— **绝不 panic、绝不扩容**。
/// 调用方（[`crate::rt`]）另外给母线保留一个发布槽位，因此正常路径不会触发淘汰。
#[derive(Clone, Debug)]
pub struct MeterBank<const N: usize> {
    slots: [MeterSlot; N],
    bus: LevelDetector,
    /// 主总线的 BS.1770 响度计量器（[`GatedLoudness`]，流式瞬时/短时窗口）。
    ///
    /// `None` = 尚未按采样率武装，或采样率不在 K 加权支持的四档里（例如 192 kHz）
    /// ⇒ 主总线帧的响度字段保持负无穷（**没有读数**，绝不拿一个错误读数冒充）。
    /// 只有 [`measure_master_bus_stereo`](Self::measure_master_bus_stereo) 会喂它；
    /// 组总线走 [`measure_bus_stereo`](Self::measure_bus_stereo)，永远不碰它
    /// （否则组总线的信号会污染主总线的响度状态）。
    ///
    /// 实时安全：`GatedLoudness` 是 `Copy` 的定长环（30 个 `f64`），`add_stereo`
    /// 每样本只做双二阶滤波与加法，**零分配、零锁、零 I/O** [ARCH-RT-001]。
    loudness: Option<GatedLoudness>,
    /// 主总线左/右声道 4x Catmull-Rom 真峰值插值的跨量子历史（3 个样本，零分配）。
    tp_prev_l: [f32; 3],
    tp_prev_r: [f32; 3],
    /// 本池**当前**的每秒量子数（弹道系数的唯一事实源）。
    ///
    /// 它必须住在池里而不是只存在于"最近一次刷新"的调用里：槽位是**惰性**建立的
    /// （[`MeterSlot::fresh`]，在音频线程的 [`Self::measure`] 里），而
    /// [`Self::set_quanta_per_second`] 只刷新**已经在册**的槽位 ⇒ 没有这个字段，
    /// "换率之后才出现的节点"就会拿到器件默认口径（375 量子/s = 48 kHz）。
    ///
    /// 初值 [`DEFAULT_QUANTA_PER_SECOND`]：池在收到任何快照之前的行为与旧实现
    /// **逐位相同**（48 kHz 下那正是 `sample_rate / 128`）。
    quanta_per_second: f32,
    measured: usize,
    capacity_drops: u64,
}

impl<const N: usize> Default for MeterBank<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> MeterBank<N> {
    /// 新建（全部槽未激活，总线检测器按默认口径）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: [MeterSlot::EMPTY; N],
            bus: LevelDetector::new(),
            loudness: None,
            tp_prev_l: [0.0; 3],
            tp_prev_r: [0.0; 3],
            quanta_per_second: DEFAULT_QUANTA_PER_SECOND,
            measured: 0,
            capacity_drops: 0,
        }
    }

    /// 开始一个量子：只重置本量子的计量计数，节点状态**跨量子保留**。
    pub fn begin_quantum(&mut self) {
        self.measured = 0;
    }

    /// 按 `sample_rate / block_frames` 重设全部节点与母线的弹道系数（保留电平状态）。
    ///
    /// 快照切换时调用一次。只做 `powf`/`exp` 与赋值：零分配、零锁。
    ///
    /// ⚠ 本方法只覆盖**已经在册**的槽位；**之后**才第一次被计量的节点由
    /// `MeterSlot::fresh` 按本方法刚刚记下的同一个数建检测器 ⇒
    /// "节点什么时候出现"不影响它的弹道。
    pub fn set_quanta_per_second(&mut self, quanta_per_second: f32) {
        let quanta_per_second = sanitise_quanta_per_second(quanta_per_second);
        self.quanta_per_second = quanta_per_second;
        self.bus.set_quanta_per_second(quanta_per_second);
        for slot in &mut self.slots {
            if slot.node.is_some() {
                slot.detector.set_quanta_per_second(quanta_per_second);
            }
        }
    }

    /// 按采样率武装主总线的响度计量器（与 [`set_quanta_per_second`] 同一个
    /// 调用点：快照修订变化时由 [`crate::rt`] 一并调用）。
    ///
    /// 换率即**重建**计量器（滤波器系数是采样率相关的，旧状态不能跨率复用）；
    /// 不支持的采样率 ⇒ 计量器保持 `None`，主总线帧的响度字段为负无穷。
    /// 只做一次 `Option` 赋值：零分配、零锁。
    pub fn set_sample_rate(&mut self, sample_rate_hz: f32) {
        self.loudness = GatedLoudness::for_sample_rate(sample_rate_hz);
        self.tp_prev_l = [0.0; 3];
        self.tp_prev_r = [0.0; 3];
    }

    /// 全部清零（换流/关流时用）。
    ///
    /// **弹道系数不清**：它是配置（由 [`Self::set_quanta_per_second`] 武装），
    /// 与"电平状态"不是一回事 —— 与 `LevelDetector::reset` 的"系数保留"同口径。
    /// 母线的检测器因此也按**本池当前**的每秒量子数重建，而不是回到器件默认口径。
    /// 响度计量器的**配置**（采样率）同样不清，只清它的窗口状态。
    pub fn reset(&mut self) {
        self.slots = [MeterSlot::EMPTY; N];
        self.bus = detector_at(self.quanta_per_second);
        if let Some(loudness) = self.loudness.as_mut() {
            loudness.reset();
        }
        self.tp_prev_l = [0.0; 3];
        self.tp_prev_r = [0.0; 3];
        self.measured = 0;
        self.capacity_drops = 0;
    }

    /// 本量子已计量的节点次数。
    #[must_use]
    pub const fn active_nodes(&self) -> usize {
        self.measured
    }

    /// 累计因容量耗尽而**淘汰**某个节点状态的次数。
    #[must_use]
    pub const fn capacity_drops(&self) -> u64 {
        self.capacity_drops
    }

    /// 测量一个节点的**单声道**量子电平。
    ///
    /// 每个量子对每个节点**恰好调用一次**（同一量子内重复调用会让弹道多走一步）。
    /// 只有 `N == 0` 时返回 `None`。
    pub fn measure(&mut self, node: EntityId, quantum: u64, samples: &[f32]) -> Option<MeterFrame> {
        if N == 0 {
            self.capacity_drops = self.capacity_drops.saturating_add(1);
            return None;
        }
        let index = match self.slots.iter().position(|slot| slot.node == Some(node)) {
            Some(found) => found,
            None => match self.slots.iter().position(|slot| slot.node.is_none()) {
                Some(free) => {
                    self.slots[free] = MeterSlot::fresh(node, quantum, self.quanta_per_second);
                    free
                }
                None => {
                    // 槽位全满: 淘汰最久未被计量的节点(它的状态本轮用不上)。
                    let mut victim = 0usize;
                    let mut oldest = u64::MAX;
                    for (candidate, slot) in self.slots.iter().enumerate() {
                        if slot.touched < oldest {
                            oldest = slot.touched;
                            victim = candidate;
                        }
                    }
                    self.capacity_drops = self.capacity_drops.saturating_add(1);
                    self.slots[victim] = MeterSlot::fresh(node, quantum, self.quanta_per_second);
                    victim
                }
            },
        };
        self.slots[index].touched = quantum;
        let reading = self.slots[index].detector.analyze(samples);
        self.measured = self.measured.saturating_add(1);
        Some(MeterFrame::from_reading(node, quantum, reading))
    }

    /// 测量**母线**（单声道视图）。
    pub fn measure_bus(&mut self, node: EntityId, quantum: u64, samples: &[f32]) -> MeterFrame {
        MeterFrame::from_reading(node, quantum, self.bus.analyze(samples))
    }

    /// 测量**母线**（立体声联动：峰值取两声道最大，均方按两声道平均）。
    pub fn measure_bus_stereo(
        &mut self,
        node: EntityId,
        quantum: u64,
        left: &[f32],
        right: &[f32],
    ) -> MeterFrame {
        MeterFrame::from_reading(node, quantum, self.bus.analyze_stereo(left, right))
    }

    /// 测量**主总线**（立体声联动电平 **+ BS.1770 真实响度**）。
    ///
    /// 与 [`measure_bus_stereo`](Self::measure_bus_stereo) 的唯一区别：本方法在量电平
    /// 的同时把本量子的立体声样本喂给主总线响度计量器，并把它的瞬时/短时读数写进帧
    /// 的响度字段。**只在主总线调用**（[`crate::rt`] 的母线电平点）；组总线一律走
    /// `measure_bus_stereo`，否则它们的信号会污染主总线的响度窗口。
    ///
    /// 响度计量器未武装（`set_sample_rate` 未调用或采样率不支持）⇒ 响度字段为
    /// 负无穷（没有读数）；窗口未满（前 400 ms）⇒ 瞬时为负无穷，前 3 s ⇒ 短时为负无穷。
    pub fn measure_master_bus_stereo(
        &mut self,
        node: EntityId,
        quantum: u64,
        left: &[f32],
        right: &[f32],
    ) -> MeterFrame {
        let tp_l = Self::measure_channel_true_peak(&mut self.tp_prev_l, left);
        let tp_r = Self::measure_channel_true_peak(&mut self.tp_prev_r, right);
        if let Some(loudness) = self.loudness.as_mut() {
            loudness.add_stereo(left, right);
        }
        let mut frame = self.measure_bus_stereo(node, quantum, left, right);
        frame.true_peak = tp_l.max(tp_r).max(frame.peak);
        if let Some(loudness) = self.loudness.as_ref() {
            frame.momentary_lufs = loudness.momentary_lufs();
            frame.short_term_lufs = loudness.short_term_lufs();
        }
        frame
    }

    /// 4x Catmull-Rom 样本间真峰值估计（零分配、实时安全 [ARCH-RT-001]）。
    fn measure_channel_true_peak(prev: &mut [f32; 3], samples: &[f32]) -> f32 {
        let mut max_tp = 0.0_f32;
        let [mut y0, mut y1, mut y2] = *prev;
        for &raw in samples {
            let y3 = if raw.is_finite() { raw } else { 0.0 };
            max_tp = max_tp.max(y3.abs()).max(y1.abs()).max(y2.abs());
            // Catmull-Rom cubic interpolation between y1 and y2 at t = 0.25, 0.50, 0.75.
            let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
            let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c = -0.5 * y0 + 0.5 * y2;
            let d = y1;
            for t in [0.25_f32, 0.5_f32, 0.75_f32] {
                let interp = ((a * t + b) * t + c) * t + d;
                max_tp = max_tp.max(interp.abs());
            }
            y0 = y1;
            y1 = y2;
            y2 = y3;
        }
        *prev = [y0, y1, y2];
        max_tp
    }
}

/// 建立电平队列：`Publisher` 给音频线程，`Collector` 给 UI 线程。
#[must_use]
pub fn meter_channel(capacity: usize) -> (MeterPublisher, MeterCollector) {
    let (producer, consumer) = RingBuffer::<MeterFrame>::new(capacity.max(1));
    (
        MeterPublisher {
            producer,
            bulk_push_calls: 0,
            events_pushed: 0,
            dropped: 0,
        },
        MeterCollector {
            consumer,
            bulk_pop_calls: 0,
            frames_drained: 0,
            frames_superseded: 0,
            ticks: 0,
        },
    )
}
