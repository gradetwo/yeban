//! 预分配声部池与确定性声部窃取 (Voice Stealing)。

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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StealFade {
    samples: u32,
    step: f64,
}

impl StealFade {
    /// 按采样率构造（非法采样率回退 48kHz；结果永远落在 `1..=MAX_FADE_SAMPLES`）。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let safe_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        let raw = (f64::from(safe_rate) * f64::from(STEAL_FADE_MILLIS) / 1000.0).ceil();
        let samples = if raw.is_finite() && raw >= 1.0 {
            (raw as u32).min(MAX_FADE_SAMPLES)
        } else {
            1
        };
        let step = f64::from(STEAL_FADE_FLOOR).powf(1.0 / f64::from(samples));
        Self { samples, step }
    }

    /// 淡出总采样数（恒 ≥ 1）。
    #[must_use]
    pub fn samples(self) -> u32 {
        self.samples
    }

    /// 单步衰减乘子（`STEAL_FADE_FLOOR^(1/samples)`），供顺序淡出循环直接乘法递推。
    #[inline]
    #[must_use]
    pub fn step_multiplier(self) -> f64 {
        self.step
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
        f64::from(STEAL_FADE_FLOOR).powf(f64::from(sample_index) / f64::from(self.samples)) as f32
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
    pub group: u32,
    /// 包络阶段。
    pub stage: VoiceStage,
    /// 注入的瞬时电平 (dBFS)。
    pub level_db: f32,
    /// 触发序号（越大越晚触发）。
    pub order: u64,
    /// 剩余淡出采样数。
    pub fade_remaining: u32,
    /// 剩余窃取淡入采样数。
    pub fade_in_remaining: u32,
}

/// `note_on` 的判决结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteOnOutcome {
    /// 有空闲槽位，新声部直接开始。
    Started(VoiceHandle),
    /// 池已满：按确定性规则窃取了 `victim`，新声部在同一槽位立即开始。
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

/// 固定容量的预分配声部池（`[u64; 16]` 位图实现 `O(1)` 最小下标分配与归还，零 memmove）。
#[derive(Debug, Clone)]
pub struct VoicePool {
    slots: Vec<Slot>,
    /// 1024 位空闲槽位位图：置位 `1` 表示空闲，`trailing_zeros` 以 `O(1)` 拿到最小下标。
    free_bits: [u64; MAX_VOICE_CAPACITY / 64],
    free_count: usize,
    /// 当前正在淡入或淡出的活跃槽位数（`process()` 稳态 O(1) 跳过用）。
    fading_count: usize,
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
        let mut free_bits = [0u64; MAX_VOICE_CAPACITY / 64];
        let full_words = capacity / 64;
        for word in &mut free_bits[..full_words] {
            *word = u64::MAX;
        }
        let rem = capacity % 64;
        if rem != 0 {
            free_bits[full_words] = (1u64 << rem) - 1;
        }
        Self {
            slots: (0..capacity).map(|_| Slot::free(1)).collect(),
            free_bits,
            free_count: capacity,
            fading_count: 0,
            order_counter: 0,
            steal_count: 0,
            last_stolen: None,
            fade: StealFade::new(sample_rate),
        }
    }

    #[inline]
    fn pop_free_slot(&mut self) -> Option<u32> {
        if self.free_count == 0 {
            return None;
        }
        for (word_idx, word) in self.free_bits.iter_mut().enumerate() {
            if *word != 0 {
                let bit = word.trailing_zeros();
                *word &= *word - 1;
                self.free_count -= 1;
                return Some((word_idx as u32) * 64 + bit);
            }
        }
        None
    }

    /// 容量（声部上限）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// 当前占用的槽位数（含正在淡出的）。
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.slots.len() - self.free_count
    }

    /// 当前空闲槽位数。
    #[must_use]
    pub fn free_count(&self) -> usize {
        self.free_count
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
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.fade = StealFade::new(sample_rate);
    }

    /// 触发一个音符。池满时按 [ARCH-RT-004] 的确定性规则窃取。
    pub fn note_on(&mut self, note: u8, velocity: u8, level_db: f32) -> NoteOnOutcome {
        self.note_on_in_group(note, velocity, level_db, 0)
    }

    /// 触发一个音符，并记下它的 polyphony group（`group` / `polyphony_group`）。
    pub fn note_on_in_group(
        &mut self,
        note: u8,
        velocity: u8,
        level_db: f32,
        group: u32,
    ) -> NoteOnOutcome {
        if let Some(index) = self.pop_free_slot() {
            debug_assert!(
                !self.slots[index as usize].active,
                "note_on: free_bits gave active slot {index}"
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
    pub fn apply_note_polyphony(
        &mut self,
        handle: VoiceHandle,
        policy: NotePolyphony,
    ) -> Result<usize, SfzError> {
        if policy.is_unlimited() && !policy.self_mask {
            return Ok(0);
        }
        let unlimited_selfmask = policy.is_unlimited();
        let (note, group, velocity, index) = {
            let slot = self.voice(handle).ok_or(SfzError::StaleVoiceHandle)?;
            (slot.note, slot.group, slot.velocity, handle.index as usize)
        };
        let limit = policy.limit as usize;
        let mut standing = 0usize;
        let mut first_victim: Option<(u8, u64, usize)> = None;
        for (other, slot) in self.slots.iter().enumerate() {
            if other == index
                || !slot.active
                || slot.retiring
                || slot.note != note
                || slot.group != group
            {
                continue;
            }
            standing += 1;
            if policy.masks(slot.velocity, velocity) {
                let key = (slot.velocity, slot.order, other);
                if first_victim.is_none_or(|current| key < current) {
                    first_victim = Some(key);
                }
            }
        }
        if !unlimited_selfmask && standing < limit {
            return Ok(0);
        }
        let Some(mut victim) = first_victim.map(|(_, _, victim)| victim) else {
            return Ok(0);
        };
        let mut ended = 0usize;
        let fade = self.fade;
        loop {
            if let Some(slot) = self.slots.get_mut(victim) {
                let was_fading = slot_is_fading(slot);
                slot.retiring = true;
                slot.stage = VoiceStage::Release;
                slot.fade_remaining = fade.samples();
                slot.fade_in_remaining = 0;
                if !was_fading {
                    self.fading_count += 1;
                }
            }
            standing -= 1;
            ended += 1;
            if (!unlimited_selfmask && standing < limit) || (unlimited_selfmask && standing == 0) {
                break;
            }
            let Some(next) = self.polyphony_victim(index, note, group, velocity, policy) else {
                break;
            };
            victim = next;
        }
        Ok(ended)
    }

    /// `note_polyphony` 的下一个让位对象：`(力度, 触发序号, 槽位下标)` 最小的**有资格**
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
    pub fn set_level(&mut self, handle: VoiceHandle, level_db: f32) -> Result<(), SfzError> {
        self.slot_mut(handle)?.level_db = sanitize_level(level_db);
        Ok(())
    }

    /// 用闭包批量刷新所有活跃声部的瞬时电平（能量注入，零分配）。
    pub fn refresh_levels(&mut self, mut level_of: impl FnMut(usize) -> f32) {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.active {
                slot.level_db = sanitize_level(level_of(index));
            }
        }
    }

    /// 设置包络阶段。
    pub fn set_stage(&mut self, handle: VoiceHandle, stage: VoiceStage) -> Result<(), SfzError> {
        let (was_fading, now_fading) = {
            let slot = self.slot_mut(handle)?;
            let was = slot_is_fading(slot);
            slot.stage = stage;
            slot.retiring = false;
            slot.fade_remaining = 0;
            (was, slot_is_fading(slot))
        };
        if was_fading && !now_fading {
            self.fading_count -= 1;
        }
        Ok(())
    }

    /// note-off：进入 Release 阶段（真正回收由渲染器调用 [`VoicePool::retire`] 或
    pub fn note_off(&mut self, handle: VoiceHandle) -> Result<(), SfzError> {
        self.set_stage(handle, VoiceStage::Release)
    }

    /// 开始 3ms 指数淡出。淡出走完后 `process` 会把槽位归零并标记可复用。
    pub fn retire(&mut self, handle: VoiceHandle) -> Result<StealFade, SfzError> {
        let fade = self.fade;
        let was_fading = {
            let slot = self.slot_mut(handle)?;
            let was = slot_is_fading(slot);
            slot.retiring = true;
            slot.stage = VoiceStage::Release;
            slot.fade_remaining = fade.samples();
            slot.fade_in_remaining = 0;
            was
        };
        if !was_fading {
            self.fading_count += 1;
        }
        Ok(fade)
    }

    /// 立即释放槽位（渲染器确认包络已结束时使用）。槽位状态归零、代数递增。
    pub fn finish(&mut self, handle: VoiceHandle) -> Result<(), SfzError> {
        let index = handle.index;
        let was_fading = {
            let slot = self.slot_mut(handle)?;
            let was = slot_is_fading(slot);
            let next = slot.generation.wrapping_add(1);
            *slot = Slot::free(next);
            was
        };
        if was_fading {
            self.fading_count -= 1;
        }
        self.release_slot(index);
        Ok(())
    }

    /// 把刚变回 idle 的槽位下标标记回空闲位图（`O(1)`，零 memmove）。
    fn release_slot(&mut self, index: u32) {
        let idx = index as usize;
        debug_assert!(
            idx < self.slots.len(),
            "release_slot: index {index} out of bounds"
        );
        debug_assert!(
            !self.slots[idx].active,
            "release_slot: slot {index} is still active"
        );
        let word = idx / 64;
        let mask = 1u64 << (idx % 64);
        debug_assert!(
            (self.free_bits[word] & mask) == 0,
            "release_slot: slot {index} pushed twice"
        );
        self.free_bits[word] |= mask;
        self.free_count += 1;
    }

    /// 推进 `frames` 个采样：推进窃取淡入，并回收淡出已完成的槽位。
    pub fn process(&mut self, frames: u32) {
        if self.fading_count == 0 {
            return;
        }
        let mut remaining_fading = self.fading_count;
        for index in 0..self.slots.len() {
            if remaining_fading == 0 {
                break;
            }
            let (reclaimed, stopped_fading) = {
                let slot = &mut self.slots[index];
                if !slot_is_fading(slot) {
                    continue;
                }
                remaining_fading -= 1;
                slot.fade_in_remaining = slot.fade_in_remaining.saturating_sub(frames);
                if slot.retiring {
                    slot.fade_remaining = slot.fade_remaining.saturating_sub(frames);
                    if slot.fade_remaining == 0 {
                        let next = slot.generation.wrapping_add(1);
                        *slot = Slot::free(next);
                        (true, true)
                    } else {
                        (false, false)
                    }
                } else {
                    (false, slot.fade_in_remaining == 0)
                }
            };
            if stopped_fading {
                self.fading_count -= 1;
            }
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
        let (was_fading, generation) = {
            let Some(slot) = self.slots.get_mut(index) else {
                return VoiceHandle {
                    index: 0,
                    generation: 0,
                };
            };
            let was = slot_is_fading(slot);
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
            (was, generation)
        };
        let now_fading = fade_in > 0;
        if !was_fading && now_fading {
            self.fading_count += 1;
        } else if was_fading && !now_fading {
            self.fading_count -= 1;
        }
        VoiceHandle {
            index: index as u32,
            generation,
        }
    }
}

#[inline]
const fn slot_is_fading(slot: &Slot) -> bool {
    slot.active && (slot.retiring || slot.fade_in_remaining > 0)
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
