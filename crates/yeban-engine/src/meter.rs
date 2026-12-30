//! VU / 峰值电平计量的独立 SPSC 解耦与**实时侧电平状态机**。[ARCH-UI-002, ROAD-M2-008]

use rtrb::{Consumer, Producer, RingBuffer};
use yeban_dsp::loudness::GatedLoudness;
use yeban_model::EntityId;

use crate::level::{
    self, DEFAULT_PEAK_DECAY_DB_PER_SEC, DEFAULT_QUANTA_PER_SECOND, DEFAULT_RMS_TIME_CONSTANT_SEC,
    LevelDetector, LevelReading, dbfs, dbfs_clamped,
};

/// 把每秒量子数钳到合法域：与 `LevelDetector::set_ballistics` 的回落口径**逐字相同**
#[must_use]
fn sanitise_quanta_per_second(quanta_per_second: f32) -> f32 {
    if quanta_per_second.is_finite() && quanta_per_second > 0.0 {
        quanta_per_second
    } else {
        DEFAULT_QUANTA_PER_SECOND
    }
}

/// 按**给定的**每秒量子数建一台电平检测器（沿用默认的 20 dB/s 与 τ = 300 ms）。
#[must_use]
fn detector_at(quanta_per_second: f32) -> LevelDetector {
    LevelDetector::with_ballistics(
        quanta_per_second,
        DEFAULT_PEAK_DECAY_DB_PER_SEC,
        DEFAULT_RMS_TIME_CONSTANT_SEC,
    )
}

/// 电平队列默认容量（条）。
pub const DEFAULT_METER_CAPACITY: usize = 32768;

/// UI 侧建议的栈上临时缓冲长度。
pub const SCRATCH_METERS: usize = 256;

/// [`MeterCollector::drain_latest`] 的栈上搬运块长度（条）。
pub const DRAIN_CHUNK: usize = 128;

/// 一条电平计量帧（`Copy`，无 `Drop` ⇒ 音频线程出队不会释放内存 [红线 7]）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterFrame {
    /// 计量对象（音轨 / 总线身份）。
    pub node: EntityId,
    /// 量子序号（`sample_rate / block_frames` 递增），UI 用它判断数据新鲜度。
    pub quantum: u64,
    /// 本量子绝对值峰值（线性幅度；立体声时是两声道最大，即"联动"读数）。
    pub peak: f32,
    /// 左声道本量子峰值（线性幅度）。单声道节点与 `peak` 相同；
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
    pub momentary_lufs: f32,
    /// 短时响度 short-term（3 s 窗口，LUFS）。口径同 `momentary_lufs`。
    pub short_term_lufs: f32,
    /// 本量子真峰值（线性幅度，4x Catmull-Rom 样本间插值峰值；主总线由
    pub true_peak: f32,
    /// 本轨 `MultibandComp` 当前 `[低, 中, 高]` 三段增益衰减（dB，负值表示压缩；未武装时为 `[0.0; 3]`）。
    pub multiband_gr_db: [f32; 3],
}

impl Default for MeterFrame {
    /// 全零电平 + **没有响度读数**（负无穷）。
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
            multiband_gr_db: [0.0; 3],
        }
    }
}

impl MeterFrame {
    /// 用"本量子块读数"直接构造一帧（`peak_hold = peak`、`rms_smoothed = rms`）。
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
            multiband_gr_db: [0.0; 3],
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
            multiband_gr_db: [0.0; 3],
        }
    }

    /// 附带三段多段压缩增益衰减读数（dB，`[低, 中, 高]`）。
    #[must_use]
    pub const fn with_multiband_gr_db(mut self, gr_db: [f32; 3]) -> Self {
        self.multiband_gr_db = gr_db;
        self
    }

    /// 从一块样本算出一条**无状态**计量帧（**不做任何分配**）。
    #[must_use]
    pub fn measure(node: EntityId, quantum: u64, samples: &[f32]) -> Self {
        let mut detector = LevelDetector::new();
        Self::from_reading(node, quantum, detector.analyze(samples))
    }

    /// 帧内四个电平字段是否都是有限数（`NaN`/`±∞` 一律为假）。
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
    pub fn drain_latest(&mut self, scratch: &mut [MeterFrame]) -> usize {
        self.ticks = self.ticks.saturating_add(1);
        if scratch.is_empty() {
            return 0;
        }
        let mut chunk = [MeterFrame::default(); DRAIN_CHUNK];
        let mut unique = 0usize;
        let mut hint = 0usize;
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
                let found = if hint < unique && scratch[hint].node == frame.node {
                    Some(hint)
                } else {
                    scratch[..unique]
                        .iter()
                        .position(|slot| slot.node == frame.node)
                };
                match found {
                    Some(index) => {
                        if level::supersedes(frame.quantum, scratch[index].quantum) {
                            scratch[index] = *frame;
                        }
                        discarded += 1;
                        hint = index + 1;
                        if hint == unique {
                            hint = 0;
                        }
                    }
                    None => {
                        if unique < scratch.len() {
                            scratch[unique] = *frame;
                            unique += 1;
                            hint = 0;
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
        use std::collections::btree_map::Entry;
        let mut updated = 0usize;
        for frame in frames {
            match self.latest.entry(frame.node) {
                Entry::Occupied(mut occupied) => {
                    if level::supersedes(frame.quantum, occupied.get().quantum) {
                        *occupied.get_mut() = *frame;
                        updated += 1;
                    }
                }
                Entry::Vacant(vacant) => {
                    vacant.insert(*frame);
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
#[derive(Clone, Copy, Debug)]
struct MeterSlot {
    node: Option<EntityId>,
    detector: LevelDetector,
    /// 最近一次被计量的量子序号（LRU 淘汰用；`0` = 从未）。
    touched: u64,
}

impl MeterSlot {
    /// 未激活槽。只作为定长数组的初值；被激活时一律经 [`MeterSlot::fresh`] 重建为
    const EMPTY: Self = Self {
        node: None,
        detector: LevelDetector::silent(),
        touched: 0,
    };

    /// 为一个节点新建激活槽（**按池当前的弹道**，不是按器件默认口径）。
    fn fresh(node: EntityId, quantum: u64, quanta_per_second: f32) -> Self {
        Self {
            node: Some(node),
            detector: detector_at(quanta_per_second),
            touched: quantum,
        }
    }
}

/// **实时侧**每节点电平状态机（定长数组，零分配）。
#[derive(Clone, Debug)]
pub struct MeterBank<const N: usize> {
    slots: [MeterSlot; N],
    /// 已分配槽位的上界（单调递增直至 `N`，之后走 LRU 淘汰）。
    used_len: usize,
    bus: LevelDetector,
    /// 主总线的 BS.1770 响度计量器（[`GatedLoudness`]，流式瞬时/短时窗口）。
    loudness: Option<GatedLoudness>,
    /// 主总线左/右声道 4x Catmull-Rom 真峰值插值的跨量子历史（3 个样本，零分配）。
    tp_prev_l: [f32; 3],
    tp_prev_r: [f32; 3],
    /// 本池**当前**的每秒量子数（弹道系数的唯一事实源）。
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
            used_len: 0,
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
    pub fn set_quanta_per_second(&mut self, quanta_per_second: f32) {
        let quanta_per_second = sanitise_quanta_per_second(quanta_per_second);
        self.quanta_per_second = quanta_per_second;
        self.bus.set_quanta_per_second(quanta_per_second);
        for slot in &mut self.slots[..self.used_len] {
            if slot.node.is_some() {
                slot.detector.set_quanta_per_second(quanta_per_second);
            }
        }
    }

    /// 按采样率武装主总线的响度计量器（与 [`set_quanta_per_second`] 同一个
    pub fn set_sample_rate(&mut self, sample_rate_hz: f32) {
        self.loudness = GatedLoudness::for_sample_rate(sample_rate_hz);
        self.tp_prev_l = [0.0; 3];
        self.tp_prev_r = [0.0; 3];
    }

    /// 全部清零（换流/关流时用）。
    pub fn reset(&mut self) {
        self.slots = [MeterSlot::EMPTY; N];
        self.used_len = 0;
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
    pub fn measure(&mut self, node: EntityId, quantum: u64, samples: &[f32]) -> Option<MeterFrame> {
        if N == 0 {
            self.capacity_drops = self.capacity_drops.saturating_add(1);
            return None;
        }
        let index = if self.measured < self.used_len && self.slots[self.measured].node == Some(node)
        {
            self.measured
        } else {
            match self.slots[..self.used_len]
                .iter()
                .position(|slot| slot.node == Some(node))
            {
                Some(found) => found,
                None => {
                    if self.used_len < N {
                        let free = self.used_len;
                        self.used_len += 1;
                        self.slots[free] = MeterSlot::fresh(node, quantum, self.quanta_per_second);
                        free
                    } else {
                        let mut victim = 0usize;
                        let mut oldest = u64::MAX;
                        for (candidate, slot) in self.slots.iter().enumerate() {
                            if slot.touched < oldest {
                                oldest = slot.touched;
                                victim = candidate;
                            }
                        }
                        self.capacity_drops = self.capacity_drops.saturating_add(1);
                        self.slots[victim] =
                            MeterSlot::fresh(node, quantum, self.quanta_per_second);
                        victim
                    }
                }
            }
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
        if samples.is_empty() {
            return 0.0;
        }
        let [mut y0, mut y1, mut y2] = *prev;
        if y0 == 0.0 && y1 == 0.0 && y2 == 0.0 && samples.iter().all(|&s| s == 0.0) {
            return 0.0;
        }
        let mut max_tp = y1.abs().max(y2.abs());
        for &raw in samples {
            let y3 = if raw.is_finite() { raw } else { 0.0 };
            max_tp = max_tp.max(y3.abs());
            let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
            let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c = -0.5 * y0 + 0.5 * y2;
            let d = y1;
            let i25 = ((a * 0.25_f32 + b) * 0.25_f32 + c) * 0.25_f32 + d;
            let i50 = ((a * 0.5_f32 + b) * 0.5_f32 + c) * 0.5_f32 + d;
            let i75 = ((a * 0.75_f32 + b) * 0.75_f32 + c) * 0.75_f32 + d;
            max_tp = max_tp.max(i25.abs()).max(i50.abs()).max(i75.abs());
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
