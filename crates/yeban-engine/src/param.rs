//! 实时侧**参数目标表**：`EngineEvent::SetParam` → 逐样本平滑增益。

use yeban_dsp::smoothing::{DEFAULT_TIME_CONSTANT_S, ParamSmoother};
use yeban_model::EntityId;

use crate::ring::ParamAddress;

/// 音轨**输出增益乘子**的槽位号。
pub const TRACK_GAIN_SLOT: u16 = 0;

/// **主总线输出增益乘子**的槽位号（本票新增，见模块文档 §2.3）。
pub const MASTER_GAIN_SLOT: u16 = 1;

/// **逐轨声相左增益**的槽位号（裁决 P4=(b)，自动化接线的最后一块）。
pub const TRACK_PAN_LEFT_SLOT: u16 = 2;

/// **逐轨声相右增益**的槽位号（与 [`TRACK_PAN_LEFT_SLOT`] 成对，语义相同）。
pub const TRACK_PAN_RIGHT_SLOT: u16 = 3;

/// ⭐ **逐边发送量**的槽位号（任务单 `#261`）。
pub const SEND_GAIN_SLOT: u16 = 4;

/// ⭐ **通道条输出增益**（设备参数 `output_gain_db`）的槽位号（S1 第一片）。
pub const STRIP_OUTPUT_GAIN_SLOT: u16 = 5;

/// ⭐ **主总线声相左增益**的槽位号（T-FIX-537）。
pub const MASTER_PAN_LEFT_SLOT: u16 = 6;

/// **主总线声相右增益**的槽位号（与 [`MASTER_PAN_LEFT_SLOT`] 成对，语义相同）。
pub const MASTER_PAN_RIGHT_SLOT: u16 = 7;

/// 发送量槽位表的容量（`#261` 裁决 1）。///
pub const SEND_SLOTS: usize = 64;

/// 参数目标表的**默认**槽位数：与声部池的默认轨道数**同一个事实源**。
pub const PARAM_SLOTS: usize = crate::synth::DEFAULT_TRACK_SLOTS;

/// 一条 `SetParam` 事件的裁决结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamOutcome {
    /// 被接受：该轨的增益乘子目标已更新（值可能在平滑中）。
    Accepted,
    /// 值非法（非有限 / 负数）⇒ 目标值保持不变。
    Rejected,
    /// 地址在本表里没有映射（槽位号不是 [`TRACK_GAIN_SLOT`]／实体是主总线）。
    Unmapped,
    /// 槽位表已满，没能为该实体分配槽位。
    Full,
}

/// 实时侧的**参数目标表**：实体 → 一个逐样本平滑的增益乘子。
pub struct ParamTable {
    /// 已分配的槽位：`(实体, 是否已收到过被接受的目标)`。
    slots: Box<[(EntityId, bool)]>,
    /// 每个槽位的平滑器。初值 `1.0`（恒等）。长度恒等于 [`Self::slots`]。
    gains: Box<[ParamSmoother]>,
    /// 已分配的槽位数（只增不减，见模块文档 §4）。
    len: usize,
    /// **主总线**增益乘子的平滑器（与逐轨槽位分开的一格，见模块文档 §2.3）。
    master: ParamSmoother,
    /// 主总线槽位是否收到过**被接受的**目标（假 = [`Self::apply_master`] 走恒等快路径）。
    master_armed: bool,
    /// 当前采样率（Hz），惰性分配槽位时用来建平滑器。
    sample_rate: f32,
    /// 累计被增益乘过的帧数（**见证**：参数真的改变了音频）。
    gain_frames: u64,
    /// 累计被**主总线**增益乘子乘过的帧数（与 [`Self::gain_frames`] 分开记账）。
    master_frames: u64,
    /// 累计被忽略的非法值事件数。
    rejections: u64,
    /// 累计未映射的地址事件数。
    unmapped: u64,
    /// 累计因槽位表满而未分配的事件数。
    capacity_drops: u64,
}

impl ParamTable {
    /// 构造：按给定采样率建满 [`PARAM_SLOTS`] 个逐轨平滑器 ＋ 一个主总线平滑器
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self::with_slots(sample_rate, PARAM_SLOTS)
    }

    /// 构造：按**指定**槽位数建满逐轨平滑器 ＋ 一个主总线平滑器（**构造期**）。
    #[must_use]
    pub fn with_slots(sample_rate: f32, slots: usize) -> Self {
        let slots = slots.max(1);
        let mut gains = vec![ParamSmoother::new(sample_rate, DEFAULT_TIME_CONSTANT_S); slots]
            .into_boxed_slice();
        for gain in &mut gains {
            gain.snap_to(1.0);
        }
        let mut master = ParamSmoother::new(sample_rate, DEFAULT_TIME_CONSTANT_S);
        master.snap_to(1.0);
        Self {
            slots: vec![(EntityId::default(), false); slots].into_boxed_slice(),
            gains,
            len: 0,
            master,
            master_armed: false,
            sample_rate,
            gain_frames: 0,
            master_frames: 0,
            rejections: 0,
            unmapped: 0,
            capacity_drops: 0,
        }
    }

    /// 快照边界：把采样率同步给**全部**平滑器（`α` 随之重算，含 `exp`）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if sample_rate == self.sample_rate {
            return;
        }
        self.sample_rate = sample_rate;
        for gain in &mut self.gains[..self.len] {
            gain.set_sample_rate(sample_rate);
        }
        self.master.set_sample_rate(sample_rate);
    }

    /// 事件边界：处理一条 `SetParam`（见模块文档 §2 的裁决表）。
    pub fn accept(&mut self, address: ParamAddress, value: f32, master: EntityId) -> ParamOutcome {
        let expected_slot = if address.entity == master {
            MASTER_GAIN_SLOT
        } else {
            TRACK_GAIN_SLOT
        };
        if address.slot != expected_slot {
            self.unmapped = self.unmapped.wrapping_add(1);
            return ParamOutcome::Unmapped;
        }
        if !value.is_finite() || value < 0.0 {
            self.rejections = self.rejections.wrapping_add(1);
            return ParamOutcome::Rejected;
        }
        if address.entity == master {
            self.master_armed = true;
            self.master.set_target(value);
            return ParamOutcome::Accepted;
        }
        let index = match self.index_of(address.entity) {
            Some(index) => index,
            None => {
                if self.len >= self.slots.len() {
                    self.capacity_drops = self.capacity_drops.wrapping_add(1);
                    return ParamOutcome::Full;
                }
                let index = self.len;
                self.slots[index] = (address.entity, true);
                self.gains[index] = ParamSmoother::new(self.sample_rate, DEFAULT_TIME_CONSTANT_S);
                self.gains[index].snap_to(1.0);
                self.len += 1;
                index
            }
        };
        self.slots[index].1 = true;
        self.gains[index].set_target(value);
        ParamOutcome::Accepted
    }

    /// 本实体当前是不是**恒等**（没有槽位，或增益已吸附在 `1.0`）。
    #[must_use]
    pub fn is_identity(&self, entity: EntityId) -> bool {
        match self.index_of(entity) {
            Some(index) => {
                let gain = &self.gains[index];
                gain.is_settled() && gain.value() == 1.0
            }
            None => true,
        }
    }

    /// ⭐ stage 7：**一对声道共用同一条增益曲线**（⛔ 不让平滑器推进两次）。
    pub fn apply_pair(&mut self, entity: EntityId, left: &mut [f32], right: &mut [f32]) -> u64 {
        let Some(index) = self.index_of(entity) else {
            return 0;
        };
        let gain = &mut self.gains[index];
        if gain.is_settled() && gain.value() == 1.0 {
            return 0;
        }
        let frames = left.len().min(right.len());
        for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
            let value = gain.process();
            *l *= value;
            *r *= value;
        }
        self.gain_frames = self.gain_frames.wrapping_add(frames as u64);
        frames as u64
    }

    /// 逐样本：把本实体的增益乘子乘进 `out`，返回**被乘过的帧数**。
    pub fn apply(&mut self, entity: EntityId, out: &mut [f32]) -> u64 {
        let Some(index) = self.index_of(entity) else {
            return 0;
        };
        let gain = &mut self.gains[index];
        if gain.is_settled() && gain.value() == 1.0 {
            return 0;
        }
        for sample in out.iter_mut() {
            *sample *= gain.process();
        }
        let frames = out.len() as u64;
        self.gain_frames = self.gain_frames.wrapping_add(frames);
        frames
    }

    /// 逐样本：把**主总线**增益乘子乘进左右两条声道，返回**被乘过的帧数**。
    pub fn apply_master(&mut self, left: &mut [f32], right: &mut [f32]) -> u64 {
        if !self.master_armed {
            return 0;
        }
        let gain = &mut self.master;
        if gain.is_settled() && gain.value() == 1.0 {
            return 0;
        }
        let frames = left.len().min(right.len());
        for (l, r) in left[..frames].iter_mut().zip(right[..frames].iter_mut()) {
            let value = gain.process();
            *l *= value;
            *r *= value;
        }
        self.master_frames = self.master_frames.wrapping_add(frames as u64);
        frames as u64
    }

    /// 线性搜索实体的槽位（至多 [`PARAM_SLOTS`] 项，无分配）。
    fn index_of(&self, entity: EntityId) -> Option<usize> {
        self.slots[..self.len]
            .iter()
            .position(|(id, _)| *id == entity)
    }

    /// 已分配的槽位数（判据读它来证明"事件真的建了槽位"）。
    #[must_use]
    pub const fn slot_count(&self) -> usize {
        self.len
    }

    /// 某实体当前的目标值（`None` = 本表里没有它的槽位）。
    #[must_use]
    pub fn target(&self, entity: EntityId) -> Option<f32> {
        self.index_of(entity)
            .map(|index| self.gains[index].target())
    }

    /// 某实体当前的平滑输出值（`None` = 本表里没有它的槽位）。
    #[must_use]
    pub fn gain(&self, entity: EntityId) -> Option<f32> {
        self.index_of(entity).map(|index| self.gains[index].value())
    }

    /// 累计被增益乘过的帧数（见模块文档 §3 的**见证**口径）。
    #[must_use]
    pub const fn gain_frames(&self) -> u64 {
        self.gain_frames
    }

    /// 累计被忽略的非法值事件数（非有限 / 负数）。
    #[must_use]
    pub const fn rejections(&self) -> u64 {
        self.rejections
    }

    /// 累计未映射的地址事件数（槽位号与实体不匹配，见模块文档 §2）。
    #[must_use]
    pub const fn unmapped(&self) -> u64 {
        self.unmapped
    }

    /// 累计因槽位表满而未分配的事件数。
    #[must_use]
    pub const fn capacity_drops(&self) -> u64 {
        self.capacity_drops
    }

    /// 主总线槽位是否收到过**被接受的**目标（见模块文档 §2.3）。
    #[must_use]
    pub const fn master_armed(&self) -> bool {
        self.master_armed
    }

    /// 主总线增益乘子的**目标值**（没收到过目标时是恒等值 `1.0`）。
    #[must_use]
    pub const fn master_target(&self) -> f32 {
        self.master.target()
    }

    /// 主总线增益乘子的**当前平滑输出值**（同上口径）。
    #[must_use]
    pub const fn master_gain(&self) -> f32 {
        self.master.value()
    }

    /// 累计被**主总线**增益乘子乘过的帧数（**见证**：主总线上的参数真的改变了音频）。
    #[must_use]
    pub const fn master_gain_frames(&self) -> u64 {
        self.master_frames
    }
}

impl Default for ParamTable {
    /// 缺省采样率 `48 kHz`（与引擎其它"还没有快照时"的初值同口径）。
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl core::fmt::Debug for ParamTable {
    /// 只打印**可读的读数**（不为 [`PARAM_SLOTS`] 个平滑器刷屏）。
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ParamTable")
            .field("slots", &self.len)
            .field("gain_frames", &self.gain_frames)
            .field("master_armed", &self.master_armed)
            .field("master_gain", &self.master.value())
            .field("master_gain_frames", &self.master_frames)
            .field("rejections", &self.rejections)
            .field("unmapped", &self.unmapped)
            .field("capacity_drops", &self.capacity_drops)
            .finish()
    }
}
