//! MIDI CC 的**会话运行态**表（任务单 `#107`）：事件面 → 实时 SFZ 通路的"喂值"一半。

/// 控制器个数（MIDI 1.0 的 CC 号域就是 `0..=127`）。
pub const CONTROL_CHANGE_COUNT: usize = 128;

/// "收到过"位图的字数（`128 / 64 = 2`）。
const CONTROL_CHANGE_WORDS: usize = CONTROL_CHANGE_COUNT / 64;

/// ⭐ **MIDI CC 的会话运行态表**（任务单 `#107`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlChangeState {
    /// 控制器号 → 当前值（`0..=127`）。初值全 `0`。
    values: [u8; CONTROL_CHANGE_COUNT],
    /// "这个控制器**收到过**事件"的位图（字 0 = `0..=63`，字 1 = `64..=127`）。
    received: [u64; CONTROL_CHANGE_WORDS],
}

impl ControlChangeState {
    /// 空表（全 `0`、一个控制器都没收到过）。`const` ⇒ 可在构造期/常量里用。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            values: [0; CONTROL_CHANGE_COUNT],
            received: [0; CONTROL_CHANGE_WORDS],
        }
    }

    /// 空表（与 [`Self::new`] 同值；常量形态便于判据与字段初值直接引用）。
    pub const EMPTY: Self = Self::new();

    /// ⭐ 写入一条 CC（**事件边界**；越界按 `& 0x7F` 掩码）。
    pub fn apply(&mut self, controller: u8, value: u8) -> u8 {
        let controller = usize::from(controller & 0x7F);
        let value = value & 0x7F;
        self.values[controller] = value;
        self.received[controller / 64] |= 1u64 << (controller % 64);
        value
    }

    /// ⭐ **播种**一条 `<control> set_ccN=` 的加载时初值（任务单 `#110`；**快照边界**）。
    pub fn seed(&mut self, controller: u8, value: u8) -> bool {
        let controller = usize::from(controller & 0x7F);
        let bit = 1u64 << (controller % 64);
        if self.received[controller / 64] & bit != 0 {
            return false;
        }
        self.values[controller] = value & 0x7F;
        self.received[controller / 64] |= bit;
        true
    }

    /// 某个控制器**此刻的值**（未收到过也返回表里的 `0`；越界按 `& 0x7F` 掩码）。
    #[must_use]
    pub const fn value(&self, controller: u8) -> u8 {
        self.values[(controller & 0x7F) as usize]
    }

    /// 某个控制器是否**收到过**至少一条事件。
    #[must_use]
    pub const fn is_received(&self, controller: u8) -> bool {
        let controller = (controller & 0x7F) as usize;
        self.received[controller / 64] & (1u64 << (controller % 64)) != 0
    }

    /// ⭐ **读数**：收到过 ⇒ `Some(值)`；**从未收到** ⇒ `None`。
    #[must_use]
    pub const fn received(&self, controller: u8) -> Option<u8> {
        if self.is_received(controller) {
            Some(self.value(controller))
        } else {
            None
        }
    }

    /// ⭐ **整张表是否已 armed**（＝ 至少收到过一条 CC 事件）。
    #[must_use]
    pub const fn is_armed(&self) -> bool {
        let mut index = 0;
        while index < CONTROL_CHANGE_WORDS {
            if self.received[index] != 0 {
                return true;
            }
            index += 1;
        }
        false
    }

    /// 收到过事件的**控制器个数**（读数：分母 128）。
    #[must_use]
    pub const fn received_count(&self) -> u32 {
        let mut total = 0;
        let mut index = 0;
        while index < CONTROL_CHANGE_WORDS {
            total += self.received[index].count_ones();
            index += 1;
        }
        total
    }
}

impl Default for ControlChangeState {
    fn default() -> Self {
        Self::new()
    }
}

/// 逐轨 CC 状态池容量上限（预分配于构造期，实时回调零堆分配；HD-65）。
pub const MAX_TRACK_CC_SLOTS: usize = 64;

/// 开放定址直接索引表大小（2x 容量确保负载因子 ≤ 0.5，实时 O(1) 查找零分配）。
const CC_INDEX_LEN: usize = MAX_TRACK_CC_SLOTS * 2;
const CC_INDEX_MASK: usize = CC_INDEX_LEN - 1;
const CC_INDEX_EMPTY: u8 = u8::MAX;

#[inline]
fn hash_track_id(track: yeban_model::ids::EntityId) -> usize {
    let raw = track.as_ulid().0;
    let mixed = (raw as u64) ^ ((raw >> 64) as u64);
    ((mixed ^ (mixed >> 32) ^ (mixed >> 16)) as usize) & CC_INDEX_MASK
}

/// ⭐ **逐轨隔离的 MIDI CC 运行态池**（HD-65）：
/// - `global` 保留会话级全局 CC（兼容旧 [`crate::ring::EngineEvent::ControlChange`] 与外部 MIDI 输入）；
/// - `slots` 按 `EntityId` 为每条轨道保存独立 `ControlChangeState`（SFZ `<control> set_ccN=` 仅播种到本轨，
///   [`crate::ring::EngineEvent::TrackControlChange`] 仅推进目标轨，彻底消除跨轨 CC 串扰）；
/// - ⚠ 当前逐轨槽位只由 SFZ `<control> set_ccN=` 种子（`cc_seeds`）播种，实时输入走全局表
///   （`TrackControlChange` 生产代码零发布者）：被播种的控制器钉在种子值、实时 CC 推不动，
///   未播种的控制器经 [`TrackControlChangeBank::value_for`] 回退全局表、无逐轨隔离；
/// - `index` 为预分配 128 桶开放定址索引，消除每块每声部 O(64) 线性扫描。
#[derive(Clone, Debug)]
pub struct TrackControlChangeBank {
    global: ControlChangeState,
    slots: Box<[(Option<yeban_model::ids::EntityId>, ControlChangeState)]>,
    index: Box<[u8]>,
}

impl TrackControlChangeBank {
    /// 构造预分配逐轨 CC 池（仅在非实时构造期分配一次）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            global: ControlChangeState::new(),
            slots: vec![(None, ControlChangeState::EMPTY); MAX_TRACK_CC_SLOTS].into_boxed_slice(),
            index: vec![CC_INDEX_EMPTY; CC_INDEX_LEN].into_boxed_slice(),
        }
    }

    fn rebuild_index(&mut self) {
        self.index.fill(CC_INDEX_EMPTY);
        for (slot_idx, (track_opt, _)) in self.slots.iter().enumerate() {
            let Some(track) = *track_opt else {
                continue;
            };
            let mut bucket = hash_track_id(track);
            for _ in 0..CC_INDEX_LEN {
                if self.index[bucket] == CC_INDEX_EMPTY {
                    self.index[bucket] = slot_idx as u8;
                    break;
                }
                bucket = (bucket + 1) & CC_INDEX_MASK;
            }
        }
    }

    /// 会话级全局 CC 只读视图（兼容现有探针）。
    #[must_use]
    pub const fn global(&self) -> &ControlChangeState {
        &self.global
    }

    /// 覆写会话级全局 CC（会话恢复用）。
    pub fn restore_global(&mut self, state: ControlChangeState) {
        self.global = state;
    }

    /// 写入一条会话级全局 CC。
    pub fn apply_global(&mut self, controller: u8, value: u8) -> u8 {
        self.global.apply(controller, value)
    }

    #[inline]
    fn slot_index(&self, track: yeban_model::ids::EntityId) -> Option<usize> {
        let mut bucket = hash_track_id(track);
        for _ in 0..CC_INDEX_LEN {
            let entry = self.index[bucket];
            if entry == CC_INDEX_EMPTY {
                return None;
            }
            let slot_idx = usize::from(entry);
            if self.slots[slot_idx].0 == Some(track) {
                return Some(slot_idx);
            }
            bucket = (bucket + 1) & CC_INDEX_MASK;
        }
        None
    }

    fn ensure_slot(&mut self, track: yeban_model::ids::EntityId) -> Option<usize> {
        if let Some(idx) = self.slot_index(track) {
            return Some(idx);
        }
        if let Some(empty) = self.slots.iter().position(|(id, _)| id.is_none()) {
            self.slots[empty] = (Some(track), ControlChangeState::EMPTY);
            let mut bucket = hash_track_id(track);
            for _ in 0..CC_INDEX_LEN {
                if self.index[bucket] == CC_INDEX_EMPTY {
                    self.index[bucket] = empty as u8;
                    break;
                }
                bucket = (bucket + 1) & CC_INDEX_MASK;
            }
            return Some(empty);
        }
        None
    }

    /// 写入一条目标轨专属 CC（绝不污染全局表或其它轨）。
    pub fn apply_track(
        &mut self,
        track: yeban_model::ids::EntityId,
        controller: u8,
        value: u8,
    ) -> u8 {
        if let Some(idx) = self.ensure_slot(track) {
            return self.slots[idx].1.apply(controller, value);
        }
        value & 0x7F
    }

    /// 为指定轨播种 `<control> set_ccN=` 初值（仅落本轨，不污染全局或其它轨）。
    pub fn seed_track(
        &mut self,
        track: yeban_model::ids::EntityId,
        controller: u8,
        value: u8,
    ) -> bool {
        if let Some(idx) = self.ensure_slot(track) {
            return self.slots[idx].1.seed(controller, value);
        }
        false
    }

    /// 快照边界回收已移除轨道的槽位，并同步重建直接索引表，避免跨工程残留或串轨。
    pub fn retain_tracks(&mut self, mut keep: impl FnMut(yeban_model::ids::EntityId) -> bool) {
        let mut removed = false;
        for slot in self.slots.iter_mut() {
            if let Some(id) = slot.0
                && !keep(id)
            {
                *slot = (None, ControlChangeState::EMPTY);
                removed = true;
            }
        }
        if removed {
            self.rebuild_index();
        }
    }

    /// 指定轨是否有有效 CC（本轨已 armed 或全局已 armed）。
    #[must_use]
    pub fn is_armed_for(&self, track: yeban_model::ids::EntityId) -> bool {
        if self.global.is_armed() {
            return true;
        }
        self.slot_index(track)
            .is_some_and(|idx| self.slots[idx].1.is_armed())
    }

    /// 读取指定轨此刻的控制器值：本轨显式收到/播种过优先，否则回退到全局表。
    #[must_use]
    pub fn value_for(&self, track: yeban_model::ids::EntityId, controller: u8) -> u8 {
        if let Some(idx) = self.slot_index(track)
            && let Some(val) = self.slots[idx].1.received(controller)
        {
            return val;
        }
        self.global.value(controller)
    }

    /// 读取指定轨是否收到过该控制器（本轨优先，否则回退到全局表）。
    #[must_use]
    pub fn received_for(&self, track: yeban_model::ids::EntityId, controller: u8) -> Option<u8> {
        if let Some(idx) = self.slot_index(track)
            && let Some(val) = self.slots[idx].1.received(controller)
        {
            return Some(val);
        }
        self.global.received(controller)
    }

    /// 读取指定轨的独立 CC 表（不含全局回退）。
    #[must_use]
    pub fn track_state(&self, track: yeban_model::ids::EntityId) -> Option<ControlChangeState> {
        self.slot_index(track).map(|idx| self.slots[idx].1)
    }
}

impl Default for TrackControlChangeBank {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod track_cc_index_tests {
    use super::{MAX_TRACK_CC_SLOTS, TrackControlChangeBank};
    use yeban_model::ids::EntityId;

    #[test]
    fn o1_index_tracks_full_capacity_and_invalidates_on_retain() {
        let mut bank = TrackControlChangeBank::new();
        let ids: Vec<EntityId> = (0..MAX_TRACK_CC_SLOTS).map(|_| EntityId::new()).collect();
        for (i, &id) in ids.iter().enumerate() {
            bank.apply_track(id, 1, (i as u8) & 0x7F);
        }
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(bank.value_for(id, 1), (i as u8) & 0x7F);
        }
        // Retain only even-indexed tracks and verify removed tracks no longer match
        let keep_set: std::collections::BTreeSet<EntityId> =
            ids.iter().step_by(2).copied().collect();
        bank.retain_tracks(|id| keep_set.contains(&id));
        for (i, &id) in ids.iter().enumerate() {
            if i % 2 == 0 {
                assert_eq!(bank.value_for(id, 1), (i as u8) & 0x7F);
            } else {
                assert_eq!(bank.received_for(id, 1), None);
            }
        }
        // Re-insert new tracks into freed slots
        let fresh = EntityId::new();
        bank.apply_track(fresh, 11, 99);
        assert_eq!(bank.value_for(fresh, 11), 99);
    }
}
