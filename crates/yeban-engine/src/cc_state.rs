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
