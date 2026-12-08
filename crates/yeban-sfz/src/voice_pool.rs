//! 预分配声部池与确定性声部窃取 (Voice Stealing)。
//!
//! 规范来源 (Normative): `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.2
//! [ARCH-RT-001]（预分配声部池，默认 512 / 可配 1024）与 [ARCH-RT-004]：
//!
//! > 当多音轨音符并发超过声部池上限时，激活确定性声部窃取算法：优先窃取处于
//! > Release 阶段尾部、振幅能量最低（<-60dBFS）或最早被触发的声音；窃取瞬间对被终止
//! > 声部强制应用 3ms 快速指数衰减微淡出包络，彻底杜绝爆音。
//!
//! 路线图 `ROAD-M2-006` 还要求 5.0ms 升余弦自愈平滑 —— 那是**渲染器**的职责；
//! 本模块只负责「谁被窃取、何时、以什么包络」，因此**不依赖 `yeban-dsp`**（避免跨线耦合）。
//!
//! # 能量注入
//!
//! 「振幅能量」由调用方通过 [`VoicePool::set_level`] / [`VoicePool::refresh_levels`]
//! （闭包注入）写入瞬时电平（dBFS）。本模块不猜测电平，只看注入值。
//!
//! # 与规范的一处刻意偏离（需要人类裁决，见 notes）
//!
//! 固定容量池没有「额外 slack 槽位」同时容纳「正在淡出的旧声部」和「刚开始的新声部」。
//! 因此本实现采用**立即接管**：`note_on` 超限时窃取 victim 的槽位给新声部，并把
//! victim 句柄交还调用方，由渲染器对 victim 尚未播完的残余输出应用
//! [`StealFade`]（3ms 指数衰减）。池内另提供 [`VoicePool::retire`] 路径：
//! 声部结束/被窃取后进入 `retiring` 状态，`process` 走完 3ms 淡出即把槽位**归零**
//! 并标记可复用。

use crate::error::SfzError;
use crate::instrument::NotePolyphony;

/// 默认声部容量 (`ARCH-RT-001`)。
pub const DEFAULT_VOICE_CAPACITY: usize = 512;
/// 最大可配置声部容量 (`ARCH-RT-001`)。
pub const MAX_VOICE_CAPACITY: usize = 1024;
/// 窃取淡出时长 (ms)，`ARCH-RT-004` 规定的 3ms。
pub const STEAL_FADE_MILLIS: f32 = 3.0;
/// 指数淡出终点增益，对应约 -60 dBFS。
pub const STEAL_FADE_FLOOR: f32 = 1.0e-3;
/// 「能量过低」判定阈值 (dBFS)，`ARCH-RT-004` 的 `-60dBFS`。
pub const SILENT_DBFS: f32 = -60.0;
/// 淡出采样数上限（防止非法采样率制造天文数字）。
const MAX_FADE_SAMPLES: u32 = 1 << 20;

/// 3ms 指数淡出包络（`ARCH-RT-004`）。
///
/// `gain_at(0) == 1.0`，`gain_at(samples) == 0.0`，中间按 `FLOOR^(n/N)` 指数衰减。
/// 采样数按采样率计算：48kHz 下为 144 采样点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StealFade {
    samples: u32,
}

impl StealFade {
    /// 按采样率构造（非法采样率回退 48kHz；结果永远落在 `1..=MAX_FADE_SAMPLES`）。
    ///
    /// 淡出长度在 `f64` 里算。理由：`f32` 的 `rate * 3 / 1000` 在采样率大于约
    /// `1.13e38` 时先上溢成 `inf`，于是「极大采样率」落进 `else` 分支退化成 **1** 个采样
    /// —— 既与 `MAX_FADE_SAMPLES` 的钳制意图相反，也让长度对采样率**非单调**
    /// （`1e37` 给 1048576，`f32::MAX` 反而给 1）。`f64` 的中间乘积最大约 `1.02e36`，
    /// 恒为有限值，因此钳制重新成为唯一的收口。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let safe_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        let raw = (f64::from(safe_rate) * f64::from(STEAL_FADE_MILLIS) / 1000.0).ceil();
        let samples = if raw.is_finite() && raw >= 1.0 {
            // `f64 as u32` 在 Rust 里是饱和转换：超大 `raw` 收成 `u32::MAX` 再被钳住。
            (raw as u32).min(MAX_FADE_SAMPLES)
        } else {
            1
        };
        Self { samples }
    }

    /// 淡出总采样数（恒 ≥ 1）。
    #[must_use]
    pub fn samples(self) -> u32 {
        self.samples
    }

    /// 第 `sample_index` 个采样的包络增益。
    #[must_use]
    pub fn gain_at(self, sample_index: u32) -> f32 {
        if sample_index == 0 {
            return 1.0;
        }
        if sample_index >= self.samples {
            return 0.0;
        }
        let exponent = f64::from(sample_index) / f64::from(self.samples);
        f64::from(STEAL_FADE_FLOOR).powf(exponent) as f32
    }

    /// 给定已播放采样数，淡出是否已经结束。
    #[must_use]
    pub fn is_complete(self, elapsed: u32) -> bool {
        elapsed >= self.samples
    }
}

/// 声部包络阶段。由渲染器通过 [`VoicePool::set_stage`] 更新。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceStage {
    /// 起音阶段。
    Attack,
    /// 延音阶段（按住）。
    Sustain,
    /// 释音阶段（note-off 之后）。
    Release,
}

/// 声部句柄：`index` + `generation`，`generation` 让被回收过的槽位上的旧句柄失效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceHandle {
    /// 槽位下标（`0..capacity`）。
    pub index: u32,
    /// 槽位代数；每次分配 / 回收都会递增。
    pub generation: u32,
}

/// 一个槽位的只读快照（用于诊断与测试；`active == false` 时其余字段均为零值）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceInfo {
    /// 槽位下标。
    pub index: usize,
    /// 是否被占用。
    pub active: bool,
    /// 是否正在走 3ms 淡出（[`VoicePool::retire`] 之后）。
    pub retiring: bool,
    /// 触发音符。
    pub note: u8,
    /// 触发力度。
    pub velocity: u8,
    /// polyphony group（`group` / `polyphony_group`，缺省 0）。
    ///
    /// 只是 [`VoicePool::apply_note_polyphony`] 的键：同一 group 且同一音高的声部
    /// 才互相计入 `note_polyphony` 限制（<https://sfzformat.com/opcodes/note_polyphony/>）。
    pub group: u32,
    /// 包络阶段。
    pub stage: VoiceStage,
    /// 注入的瞬时电平 (dBFS)。
    pub level_db: f32,
    /// 触发序号（越大越晚触发）。
    pub order: u64,
    /// 剩余淡出采样数。
    ///
    /// 不变量：`retiring == false` 时恒为 `0`；`retiring == true` 时恒 `>= 1`
    /// （只有 [`VoicePool::retire`] / [`VoicePool::apply_note_polyphony`] 会把它设成正数，
    /// 只有 [`VoicePool::process`] 与 [`VoicePool::set_stage`] / [`VoicePool::finish`] 会清它）。
    pub fade_remaining: u32,
    /// 剩余窃取淡入采样数。
    ///
    /// 不变量：`active == false` 时恒为 `0`；否则它由 [`VoicePool::process`] **单调递减**
    /// 到 `0`，到 `0` 之后不再变化 —— 因此它**不需要**像 [`VoiceInfo::fade_remaining`]
    /// 那样由外部显式清零（后者只在 `retiring` 为真时被推进）。[`VoicePool::retire`] 与
    /// [`VoicePool::apply_note_polyphony`] 会把它归零（淡出胜过淡入），
    /// [`VoicePool::set_stage`] 刻意不碰它。
    pub fade_in_remaining: u32,
}

/// `note_on` 的判决结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteOnOutcome {
    /// 有空闲槽位，新声部直接开始。
    Started(VoiceHandle),
    /// 池已满：按确定性规则窃取了 `victim`，新声部在同一槽位立即开始。
    ///
    /// 渲染器应当用 [`StealFade`] 对 `victim` 的残余输出做 3ms 指数淡出。
    Stolen {
        /// 被窃取的旧声部句柄（已失效）。
        victim: VoiceHandle,
        /// 新声部句柄。
        started: VoiceHandle,
    },
}

impl NoteOnOutcome {
    /// 新声部的句柄。
    #[must_use]
    pub fn started(self) -> VoiceHandle {
        match self {
            Self::Started(handle) => handle,
            Self::Stolen { started, .. } => started,
        }
    }

    /// 被窃取的旧声部句柄（若有）。
    #[must_use]
    pub fn victim(self) -> Option<VoiceHandle> {
        match self {
            Self::Started(_) => None,
            Self::Stolen { victim, .. } => Some(victim),
        }
    }
}

/// 一个声部槽位。全部是 `Copy` 字段：回收 = 直接覆盖，**不触碰堆**。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    generation: u32,
    active: bool,
    retiring: bool,
    note: u8,
    velocity: u8,
    group: u32,
    stage: VoiceStage,
    level_db: f32,
    order: u64,
    fade_remaining: u32,
    fade_in_remaining: u32,
}

impl Slot {
    /// 归零的空闲槽位（`ARCH-RT-004`：「淡出后声部状态归零可复用」）。
    fn free(generation: u32) -> Self {
        Self {
            generation,
            active: false,
            retiring: false,
            note: 0,
            velocity: 0,
            group: 0,
            stage: VoiceStage::Attack,
            level_db: f32::NEG_INFINITY,
            order: 0,
            fade_remaining: 0,
            fade_in_remaining: 0,
        }
    }
}

/// 固定容量的预分配声部池。
///
/// 容量在构造时确定；`note_on` / `process` / `retire` / `finish` 全部**零堆分配**，
/// 可在实时音频回调里调用 [ARCH-RT-001]。
#[derive(Debug, Clone)]
pub struct VoicePool {
    slots: Vec<Slot>,
    /// 空闲槽位下标，**降序**排列：`pop()` 以 O(1) 拿到最小下标，
    /// 与原 `slots.iter().position(|slot| !slot.active)` 的「第一个空闲槽」语义
    /// 在**所有**分配 / 回收序列下完全一致（不只是初始填充阶段）。
    ///
    /// 不变量：
    /// - `free_list.len() + active_count() == capacity` 恒成立；
    /// - 元素互不重复，且每个元素对应的槽位必为 `!active`；
    /// - 容量在构造时 `with_capacity` 预留，`push` 永不重分配（实时安全），
    ///   `release_slot` 的有序插入只有 `memmove`、不触碰堆。
    ///
    /// 唯一的 `pop` 点是 [`VoicePool::note_on_in_group`]；`push` 只发生在
    /// slot 从 active → idle 的两条路径：[`VoicePool::finish`] 与
    /// [`VoicePool::process`] 的淡出回收。steal 路径复用的是 active 槽位，
    /// 不经过 free_list。
    free_list: Vec<u32>,
    order_counter: u64,
    steal_count: u64,
    last_stolen: Option<VoiceHandle>,
    fade: StealFade,
}

impl Default for VoicePool {
    fn default() -> Self {
        Self::build(DEFAULT_VOICE_CAPACITY, 48_000.0)
    }
}

impl VoicePool {
    /// 以指定容量与采样率构造；容量必须落在 `1..=MAX_VOICE_CAPACITY`。
    pub fn new(capacity: usize, sample_rate: f32) -> Result<Self, SfzError> {
        if capacity == 0 || capacity > MAX_VOICE_CAPACITY {
            return Err(SfzError::InvalidVoiceCapacity {
                requested: capacity,
                max: MAX_VOICE_CAPACITY,
            });
        }
        Ok(Self::build(capacity, sample_rate))
    }

    /// 内部构造：容量已经过校验 / 夹取，**不会失败**（因此 `Default` 不需要 `unwrap`）。
    fn build(capacity: usize, sample_rate: f32) -> Self {
        let capacity = capacity.clamp(1, MAX_VOICE_CAPACITY);
        // 降序：`pop()` 先拿到 0，再 1、2……，与原 `position(!active)` 的
        // "第一个空闲槽"顺序一致。`with_capacity` 保证此后 `push` 永不重分配。
        let mut free_list = Vec::with_capacity(capacity);
        free_list.extend((0..capacity as u32).rev());
        Self {
            slots: (0..capacity).map(|_| Slot::free(1)).collect(),
            free_list,
            order_counter: 0,
            steal_count: 0,
            last_stolen: None,
            fade: StealFade::new(sample_rate),
        }
    }

    /// 容量（声部上限）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// 当前占用的槽位数（含正在淡出的）。
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.active).count()
    }

    /// 当前空闲槽位数。
    #[must_use]
    pub fn free_count(&self) -> usize {
        self.capacity() - self.active_count()
    }

    /// 累计发生过的窃取次数。
    #[must_use]
    pub fn steal_count(&self) -> u64 {
        self.steal_count
    }

    /// 最近一次被窃取的声部句柄。
    #[must_use]
    pub fn last_stolen(&self) -> Option<VoiceHandle> {
        self.last_stolen
    }

    /// 当前使用的 3ms 淡出包络。
    #[must_use]
    pub fn steal_fade(&self) -> StealFade {
        self.fade
    }

    /// 更新采样率（只影响此后开始的淡出）。
    ///
    /// **幂等**：同一个值重复设置与只设置一次状态完全相同。已经在飞的那条淡出
    /// （[`VoiceInfo::fade_remaining`]）**不**按新采样率重算，也不被清零 —— 它的长度是
    /// 窃取 / [`VoicePool::retire`] 那一刻由 [`StealFade`] 定下的。因此本方法只改
    /// [`VoicePool::steal_fade`] 的读数，不触碰任何槽位字段。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.fade = StealFade::new(sample_rate);
    }

    /// 触发一个音符。池满时按 [ARCH-RT-004] 的确定性规则窃取。
    ///
    /// **零分配**。窃取顺序见 [`VoicePool::select_victim`]。
    ///
    /// 等价于 [`VoicePool::note_on_in_group`] 取 `group = 0`（缺省 polyphony group）。
    pub fn note_on(&mut self, note: u8, velocity: u8, level_db: f32) -> NoteOnOutcome {
        self.note_on_in_group(note, velocity, level_db, 0)
    }

    /// 触发一个音符，并记下它的 polyphony group（`group` / `polyphony_group`）。
    ///
    /// `group` 只参与 [`VoicePool::apply_note_polyphony`] 的键；它**不**改变任何
    /// 窃取 / 淡出行为，也不改变返回值。**零分配**。
    pub fn note_on_in_group(
        &mut self,
        note: u8,
        velocity: u8,
        level_db: f32,
        group: u32,
    ) -> NoteOnOutcome {
        if let Some(index) = self.free_list.pop() {
            // 同步性哨兵（debug）：free_list 给出的槽位必须是 idle 的。
            // 若触发，说明某条回收路径漏了 push / 重复 push。
            debug_assert!(
                !self.slots[index as usize].active,
                "note_on: free_list gave active slot {index}"
            );
            return NoteOnOutcome::Started(self.activate(
                index as usize,
                note,
                velocity,
                level_db,
                group,
                0,
            ));
        }
        // 池已满：确定性窃取。（容量 ≥ 1 保证此处必然存在 active 槽位。）
        let index = self.select_victim();
        let victim = self.slots.get(index).map_or(
            VoiceHandle {
                index: 0,
                generation: 0,
            },
            |slot| VoiceHandle {
                index: index as u32,
                generation: slot.generation,
            },
        );
        let fade_in = self.fade.samples();
        let started = self.activate(index, note, velocity, level_db, group, fade_in);
        self.steal_count = self.steal_count.wrapping_add(1);
        self.last_stolen = Some(victim);
        NoteOnOutcome::Stolen { victim, started }
    }

    /// 施加 `note_polyphony` 限制：结束同一 polyphony group 内**同一音高**的超额在场声部。
    ///
    /// `handle` 是刚触发的新声部（它的 `note` / `group` / `velocity` 已由
    /// [`VoicePool::note_on_in_group`] 记下）。返回被结束的声部数（0 表示无需让位）。
    /// 被结束的声部留在自己的槽位上、状态转为 `retiring` 并带 3 ms 指数淡出
    /// （[`StealFade`]），由渲染器读 [`VoiceInfo::retiring`] 淡化、由
    /// [`VoicePool::process`] 在淡出走完后归零回收 —— 因此**不需要**返回句柄。
    ///
    /// # 规则（语义与裁决见 [`NotePolyphony`]）
    ///
    /// 只要「同键在场数 + 新声部」超过 `limit`，就结束一个**有资格**的在场声部；
    /// 已处于 `retiring` 的声部不计入在场数。资格由 [`NotePolyphony::masks`] 给出
    /// （`self_mask` 为真时只允许结束力度不高于新声部的声部）。没有有资格的声部时停止，
    /// 新声部照常发声。`limit == 0`（[`NotePolyphony::is_unlimited`]）时直接返回 0。
    ///
    /// 被选中的声部是排序键 `(力度, 触发序号, 槽位下标)` 的**最小者**：力度最低者优先，
    /// 同力度取触发最早者，再同则取槽位下标最小者 —— 全序，因此同一输入序列结果唯一
    /// （[ARCH-DET-001]）。
    ///
    /// **零分配**：全程线性扫描，只在已有槽位上写字段。
    pub fn apply_note_polyphony(
        &mut self,
        handle: VoiceHandle,
        policy: NotePolyphony,
    ) -> Result<usize, SfzError> {
        if policy.is_unlimited() {
            return Ok(0);
        }
        let (note, group, velocity, index) = {
            let slot = self.voice(handle).ok_or(SfzError::StaleVoiceHandle)?;
            (slot.note, slot.group, slot.velocity, handle.index as usize)
        };
        let limit = policy.limit as usize;
        let mut standing = self
            .slots
            .iter()
            .enumerate()
            .filter(|(other, slot)| {
                *other != index
                    && slot.active
                    && !slot.retiring
                    && slot.note == note
                    && slot.group == group
            })
            .count();
        let mut ended = 0usize;
        while standing >= limit {
            let Some(victim) = self.polyphony_victim(index, note, group, velocity, policy) else {
                break;
            };
            let fade = self.fade;
            if let Some(slot) = self.slots.get_mut(victim) {
                slot.retiring = true;
                slot.stage = VoiceStage::Release;
                slot.fade_remaining = fade.samples();
                slot.fade_in_remaining = 0;
            }
            standing -= 1;
            ended += 1;
        }
        Ok(ended)
    }

    /// `note_polyphony` 的下一个让位对象：`(力度, 触发序号, 槽位下标)` 最小的**有资格**
    /// 同键在场声部。没有则返回 `None`（新声部照常发声）。零分配。
    fn polyphony_victim(
        &self,
        exclude: usize,
        note: u8,
        group: u32,
        velocity: u8,
        policy: NotePolyphony,
    ) -> Option<usize> {
        let mut best: Option<(u8, u64, usize)> = None;
        for (other, slot) in self.slots.iter().enumerate() {
            if other == exclude
                || !slot.active
                || slot.retiring
                || slot.note != note
                || slot.group != group
                || !policy.masks(slot.velocity, velocity)
            {
                continue;
            }
            let key = (slot.velocity, slot.order, other);
            if best.is_none_or(|current| key < current) {
                best = Some(key);
            }
        }
        best.map(|(_, _, index)| index)
    }

    /// 确定性窃取目标（**同一输入序列永远同一结果** [ARCH-DET-001]）。
    ///
    /// 排序键（字典序，取最小者）：
    /// 1. 层级：`0` = 正在淡出或处于 Release，`1` = 注入电平 < [`SILENT_DBFS`]，`2` = 其它；
    /// 2. 注入电平最小者；
    /// 3. 触发序号最早者；
    /// 4. 槽位下标最小者（彻底打破平局，保证全序）。
    ///
    /// 全程线性扫描、零分配。
    #[must_use]
    pub fn select_victim(&self) -> usize {
        let mut best: Option<(u8, f32, u64, u32)> = None;
        let mut best_index = 0usize;
        for (index, slot) in self.slots.iter().enumerate() {
            if !slot.active {
                continue;
            }
            let key = victim_key(slot, index);
            let take = match best {
                None => true,
                Some(current) => key < current,
            };
            if take {
                best = Some(key);
                best_index = index;
            }
        }
        best_index
    }

    /// 立即设置某个活跃声部的瞬时电平 (dBFS)（能量注入）。
    ///
    /// **幂等**：这里是**赋值**而不是累加，同一个值重复写与只写一次得到相同的
    /// [`VoiceInfo::level_db`]（非有限取值同样先经 `sanitize_level` 归一）。
    pub fn set_level(&mut self, handle: VoiceHandle, level_db: f32) -> Result<(), SfzError> {
        self.slot_mut(handle)?.level_db = sanitize_level(level_db);
        Ok(())
    }

    /// 用闭包批量刷新所有活跃声部的瞬时电平（能量注入，零分配）。
    ///
    /// **幂等**（对**纯**闭包而言）：每个槽位都是赋值，同一个纯闭包重复调用得到相同的
    /// 快照。闭包自身若带内部状态（例如自增计数器），重复调用的结果由调用方负责 ——
    /// 本方法只保证「同一个读数 ⇒ 同一个写入」。
    pub fn refresh_levels(&mut self, mut level_of: impl FnMut(usize) -> f32) {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.active {
                slot.level_db = sanitize_level(level_of(index));
            }
        }
    }

    /// 设置包络阶段。
    ///
    /// 同时**取消**该声部尚未走完的 `retire` / `note_polyphony` 让位淡出：`retiring`
    /// 归 `false`，淡出计数 [`VoiceInfo::fade_remaining`] 一并清零。
    ///
    /// 两者必须一起复位。只清 `retiring` 会留下「不在淡出、却仍记着剩余淡出采样数」的
    /// 残值，而 [`VoicePool::process`] 只在 `retiring` 为真时推进该计数 —— 残值既不会被
    /// 推进，也不会被回收，快照读出来就是个没有意义的数。
    ///
    /// **幂等**：重复施加同一个 `stage` 是恒等 —— 第二次调用既不再次递增代数，也不复活
    /// 已被取消的淡出（取消之后只能由 [`VoicePool::retire`] 重新武装）。
    pub fn set_stage(&mut self, handle: VoiceHandle, stage: VoiceStage) -> Result<(), SfzError> {
        let slot = self.slot_mut(handle)?;
        slot.stage = stage;
        slot.retiring = false;
        slot.fade_remaining = 0;
        Ok(())
    }

    /// note-off：进入 Release 阶段（真正回收由渲染器调用 [`VoicePool::retire`] 或
    /// [`VoicePool::finish`] 触发）。
    pub fn note_off(&mut self, handle: VoiceHandle) -> Result<(), SfzError> {
        self.set_stage(handle, VoiceStage::Release)
    }

    /// 开始 3ms 指数淡出。淡出走完后 `process` 会把槽位归零并标记可复用。
    ///
    /// **幂等（同一步内）**：两次调用之间没有 [`VoicePool::process`] 时，第二次与第一次的
    /// 状态完全相同 —— 计数器是被**赋值**成完整长度，不是累加。两次调用之间推进过
    /// `process` 时，第二次把计数器重新武装回完整长度（槽位寿命至多延长一个 3ms）：
    /// 这是「重新开始一次淡出」的**动作**语义，与 [`VoicePool::note_on`] 是事件而非赋值
    /// 同一条口径。
    pub fn retire(&mut self, handle: VoiceHandle) -> Result<StealFade, SfzError> {
        let fade = self.fade;
        let slot = self.slot_mut(handle)?;
        slot.retiring = true;
        slot.stage = VoiceStage::Release;
        slot.fade_remaining = fade.samples();
        slot.fade_in_remaining = 0;
        Ok(fade)
    }

    /// 立即释放槽位（渲染器确认包络已结束时使用）。槽位状态归零、代数递增。
    ///
    /// 释放的同时把下标推回 [`VoicePool::free_list`]（见 [`VoicePool::release_slot`]）。
    /// [`VoicePool::slot_mut`] 要求槽位 active：已释放的句柄会拿到
    /// `StaleVoiceHandle` 而**不会**重复 push，因此同一槽位不可能被 push 两次。
    pub fn finish(&mut self, handle: VoiceHandle) -> Result<(), SfzError> {
        let index = handle.index;
        let slot = self.slot_mut(handle)?;
        let next = slot.generation.wrapping_add(1);
        *slot = Slot::free(next);
        self.release_slot(index);
        Ok(())
    }

    /// 把刚变回 idle 的槽位下标推回空闲链表。
    ///
    /// 保持 [`VoicePool::free_list`] 降序（`pop()` 拿到最小下标），
    /// 二分找插入点 + `memmove`：**无堆分配**（容量已在构造时预留）。
    ///
    /// 调用者必须保证：`index < capacity`、对应槽位已经是 `!active`、
    /// 且该下标当前不在链表里（重复 push 会让同一槽位被分配两次）。
    /// 前两条由调用点（`finish` / `process` 的回收分支）保证；
    /// 第三条在 debug 构建中断言。
    fn release_slot(&mut self, index: u32) {
        debug_assert!(
            (index as usize) < self.slots.len(),
            "release_slot: index {index} out of bounds"
        );
        debug_assert!(
            !self.slots[index as usize].active,
            "release_slot: slot {index} is still active"
        );
        debug_assert!(
            !self.free_list.contains(&index),
            "release_slot: slot {index} pushed twice"
        );
        let pos = self.free_list.partition_point(|&x| x > index);
        self.free_list.insert(pos, index);
    }

    /// 推进 `frames` 个采样：推进窃取淡入，并回收淡出已完成的槽位。
    ///
    /// **零分配**，实时安全。淡出走完的槽位在此归零，
    /// 其下标同步推回 [`VoicePool::free_list`]（见 [`VoicePool::release_slot`]）。
    /// 归零后槽位即为 `!active`，后续 `process` 不会再次回收它，
    /// 因此每个槽位每次 active 周期最多被 push 一次。
    pub fn process(&mut self, frames: u32) {
        // 下标循环而非 `iter_mut`：回收分支要调 `&mut self` 的 `release_slot`，
        // 每次迭代结束时当次借用即释放，无借用冲突。
        for index in 0..self.slots.len() {
            let reclaimed = {
                let slot = &mut self.slots[index];
                if !slot.active {
                    false
                } else {
                    slot.fade_in_remaining = slot.fade_in_remaining.saturating_sub(frames);
                    if slot.retiring {
                        slot.fade_remaining = slot.fade_remaining.saturating_sub(frames);
                        if slot.fade_remaining == 0 {
                            let next = slot.generation.wrapping_add(1);
                            *slot = Slot::free(next);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            };
            if reclaimed {
                self.release_slot(index as u32);
            }
        }
    }

    /// 查询句柄对应的活跃声部。
    #[must_use]
    pub fn voice(&self, handle: VoiceHandle) -> Option<VoiceInfo> {
        let slot = self.slots.get(handle.index as usize)?;
        if !slot.active || slot.generation != handle.generation {
            return None;
        }
        Some(voice_info(handle.index as usize, slot))
    }

    /// 按下标读取槽位快照（含空闲槽位，便于断言「归零可复用」）。
    #[must_use]
    pub fn voice_at(&self, index: usize) -> Option<VoiceInfo> {
        self.slots.get(index).map(|slot| voice_info(index, slot))
    }

    fn slot_mut(&mut self, handle: VoiceHandle) -> Result<&mut Slot, SfzError> {
        match self.slots.get_mut(handle.index as usize) {
            Some(slot) if slot.active && slot.generation == handle.generation => Ok(slot),
            _ => Err(SfzError::StaleVoiceHandle),
        }
    }

    /// 激活一个槽位（内部：容量不变量保证 `index` 有效）。
    fn activate(
        &mut self,
        index: usize,
        note: u8,
        velocity: u8,
        level_db: f32,
        group: u32,
        fade_in: u32,
    ) -> VoiceHandle {
        self.order_counter = self.order_counter.wrapping_add(1);
        let order = self.order_counter;
        let Some(slot) = self.slots.get_mut(index) else {
            // 不可达：容量 ≥ 1 且 index 来自空闲槽位 / select_victim。
            // 返回一个永远不会命中的 stale 句柄（代数 0 不会被分配）。
            return VoiceHandle {
                index: 0,
                generation: 0,
            };
        };
        let generation = slot.generation.wrapping_add(1);
        *slot = Slot {
            generation,
            active: true,
            retiring: false,
            note: note.min(127),
            velocity: velocity.min(127),
            group,
            stage: VoiceStage::Attack,
            level_db: sanitize_level(level_db),
            order,
            fade_remaining: 0,
            fade_in_remaining: fade_in,
        };
        VoiceHandle {
            index: index as u32,
            generation,
        }
    }
}

fn voice_info(index: usize, slot: &Slot) -> VoiceInfo {
    VoiceInfo {
        index,
        active: slot.active,
        retiring: slot.retiring,
        note: slot.note,
        velocity: slot.velocity,
        group: slot.group,
        stage: slot.stage,
        level_db: slot.level_db,
        order: slot.order,
        fade_remaining: slot.fade_remaining,
        fade_in_remaining: slot.fade_in_remaining,
    }
}

/// 窃取排序键：`(层级, 电平, 触发序号, 槽位下标)`。
fn victim_key(slot: &Slot, index: usize) -> (u8, f32, u64, u32) {
    let tier = if slot.retiring || slot.stage == VoiceStage::Release {
        0
    } else if slot.level_db < SILENT_DBFS {
        1
    } else {
        2
    };
    (tier, slot.level_db, slot.order, index as u32)
}

/// 把非有限电平压成 `-inf`，保证排序键是全序（确定性）。
fn sanitize_level(level_db: f32) -> f32 {
    if level_db.is_finite() {
        level_db
    } else {
        f32::NEG_INFINITY
    }
}
