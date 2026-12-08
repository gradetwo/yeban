//! MIDI **弯音轮（`0xE0`）的会话运行态**（任务单 `#136`）：事件面 → 实时发声的"喂值"一半。
/// 弯音轮的会话运行态：`None` ＝ 一条 `0xE0` 都没收到过。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PitchWheel {
    wheel: Option<u8>,
}

impl PitchWheel {
    /// 从未收到过弯音事件的状态。
    #[must_use]
    pub const fn new() -> Self {
        Self { wheel: None }
    }

    /// 写入一条 14 位弯音值（`0..=16383`；越界按 14 位掩码）。
    pub fn set_from_14bit(&mut self, value: u16) {
        let value = value & 0x3FFF;
        self.wheel = Some(((value >> 7) & 0x7F) as u8);
    }

    /// 写入一条已归约的 7 位弯音值（越界按 `& 0x7F`）。
    pub fn set_wheel(&mut self, wheel: u8) {
        self.wheel = Some(wheel & 0x7F);
    }

    /// 当前轮值（`None` ＝ 一条事件都没收到过）。
    #[must_use]
    pub const fn wheel(&self) -> Option<u8> {
        self.wheel
    }

    /// 是否收到过弯音事件。
    #[must_use]
    pub const fn is_armed(&self) -> bool {
        self.wheel.is_some()
    }

    /// 7 位轮值 ⇒ 内部合成器音分（`±200` 音分的 GM 缺省范围；中位 64 ⇒ 0）。
    #[must_use]
    pub fn synth_cents_for(wheel: u8) -> f32 {
        (f32::from(wheel & 0x7F) - 64.0) / 64.0 * 200.0
    }

    /// ⭐ **内部合成器的音分偏移**：轮值按 `±200` 音分（GM 缺省 2 个半音）线性映射。
    #[must_use]
    pub fn synth_cents(&self) -> f32 {
        let Some(wheel) = self.wheel else {
            return 0.0;
        };
        (f32::from(wheel) - 64.0) / 64.0 * 200.0
    }
}
