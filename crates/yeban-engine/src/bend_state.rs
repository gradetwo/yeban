//! MIDI **弯音轮（`0xE0`）的会话运行态**（任务单 `#136`）：事件面 → 实时发声的"喂值"一半。
//!
//! # 1. 它是什么 / 不是什么
//!
//! 它是 [`crate::ring::EngineEvent::PitchBend`] 的落点：**一个** `Option<u8>`（已归约到
//! `0..=127` 的弯音轮值，中位 64）。挥发性会话运行态 ⇒ ⛔ 不进 `EngineSnapshot`、
//! ⛔ 不进 `yeban-model`、⛔ 不进任何 schema（与 [`crate::cc_state`] 同一层）。
//!
//! ⛔ **不是**持久化弯音线：谱面里的 `MidiNote::pitch_bend_curve` 走离线调度那条路，
//! 本表只说"实时输入车道当下把轮子推到了哪"。
//!
//! # 2. 口径
//!
//! 1. **未收到过 ⇒ `None`**：没有一条 `0xE0` 的工程/会话与接线前**逐位相同**
//!    （SFZ 池与复音合成器都不加任何音分）。
//! 2. **14 位 → 7 位**：MIDI 的轮子是 14 位（`0..=16383`，中位 8192）；本表按
//!    `value >> 7` 归约（`16383 >> 7 = 127`、`8192 >> 7 = 64`）——与
//!    [`yeban_sfz::instrument::PITCH_BEND_CENTER`] 同一中位；⛔ 不保留 14 位精度
//!    （SFZ 的 `Region::bend_cents` 只收 7 位）。
//! 3. **越界按 `& 0x7F` 掩码**：与 `midi_live` 对数据字节的掩码同口径。
//! 4. **FIFO**：同一量子里的多条按到达顺序覆盖，最后一条赢。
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
        // 7 位归约：`>> 7` 落在 `0..=127`。中位 8192 ⇒ 64。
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
    ///
    /// `None` ⇒ `0.0`（与接线前逐位相同）；中位 64 ⇒ `0.0`。
    #[must_use]
    pub fn synth_cents(&self) -> f32 {
        let Some(wheel) = self.wheel else {
            return 0.0;
        };
        // (wheel - 64) / 64 * 200：127 ⇒ +196.875、0 ⇒ -200。
        (f32::from(wheel) - 64.0) / 64.0 * 200.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centre_is_zero_and_unarmed_is_none() {
        let mut wheel = PitchWheel::new();
        assert_eq!(wheel.wheel(), None);
        assert_eq!(wheel.synth_cents(), 0.0);
        wheel.set_from_14bit(8192);
        assert_eq!(wheel.wheel(), Some(64));
        assert_eq!(wheel.synth_cents(), 0.0);
    }

    #[test]
    fn fourteen_bit_maps_to_seven_bit_and_clamps() {
        let mut wheel = PitchWheel::new();
        wheel.set_from_14bit(16383);
        assert_eq!(wheel.wheel(), Some(127));
        wheel.set_from_14bit(0);
        assert_eq!(wheel.wheel(), Some(0));
        wheel.set_from_14bit(0xFFFF); // 越界 ⇒ 按 14 位掩码
        assert_eq!(wheel.wheel(), Some(127));
        wheel.set_wheel(200); // 越界 ⇒ & 0x7F
        assert_eq!(wheel.wheel(), Some(72));
    }
}
