//! MIDI **弯音轮（`0xE0`）的会话运行态**（任务单 `#136`）：事件面 → 实时发声的"喂值"一半。
/// 弯音轮的会话运行态：`None` ＝ 一条 `0xE0` 都没收到过。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PitchWheel {
    raw_14bit: Option<u16>,
}

impl PitchWheel {
    /// 从未收到过弯音事件的状态。
    #[must_use]
    pub const fn new() -> Self {
        Self { raw_14bit: None }
    }

    /// 写入一条 14 位弯音值（`0..=16383`；越界按 14 位掩码，完整保留 14-bit 精度）。
    pub fn set_from_14bit(&mut self, value: u16) {
        self.raw_14bit = Some(value & 0x3FFF);
    }

    /// 写入一条已归约的 7 位弯音值（越界按 `& 0x7F`，中位 64 精确对应 8192）。
    pub fn set_wheel(&mut self, wheel: u8) {
        self.raw_14bit = Some(u16::from(wheel & 0x7F) << 7);
    }

    /// 当前高 7 位轮值（兼容旧接口；`None` ＝ 一条事件都没收到过）。
    #[must_use]
    pub const fn wheel(&self) -> Option<u8> {
        match self.raw_14bit {
            Some(v) => Some(((v >> 7) & 0x7F) as u8),
            None => None,
        }
    }

    /// 当前完整 14 位弯音值（`0..=16383`，中位 `8192`）。
    #[must_use]
    pub const fn raw_14bit(&self) -> Option<u16> {
        self.raw_14bit
    }

    /// 是否收到过弯音事件。
    #[must_use]
    pub const fn is_armed(&self) -> bool {
        self.raw_14bit.is_some()
    }

    /// 7 位轮值 ⇒ 内部合成器音分（`±200` 音分的 GM 缺省范围；中位 64 ⇒ 0）。
    #[must_use]
    pub fn synth_cents_for(wheel: u8) -> f32 {
        let w = wheel & 0x7F;
        if w >= 64 {
            (f32::from(w) - 64.0) / 63.0 * 200.0
        } else {
            (f32::from(w) - 64.0) / 64.0 * 200.0
        }
    }

    /// ⭐ **内部合成器的音分偏移**：完整 14-bit 精度对称映射到 `±200` 音分（`8192 ⇒ 0`，`16383 ⇒ +200`，`0 ⇒ -200`）。
    #[must_use]
    pub fn synth_cents(&self) -> f32 {
        let Some(raw) = self.raw_14bit else {
            return 0.0;
        };
        let delta = i32::from(raw) - 8192;
        if delta >= 0 {
            (delta as f32 / 8191.0) * 200.0
        } else {
            (delta as f32 / 8192.0) * 200.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitch_wheel_14bit_resolution_preserves_sub_7bit_steps() {
        let mut pw = PitchWheel::new();
        pw.set_from_14bit(8192);
        assert_eq!(pw.wheel(), Some(64));
        assert_eq!(pw.synth_cents(), 0.0);

        pw.set_from_14bit(8193);
        let c1 = pw.synth_cents();
        pw.set_from_14bit(8220);
        let c2 = pw.synth_cents();
        assert!(
            c1 > 0.0 && c2 > c1,
            "14-bit sub-steps must be distinct: c1={c1}, c2={c2}"
        );

        pw.set_from_14bit(16383);
        assert!((pw.synth_cents() - 200.0).abs() < 1e-4);
        pw.set_from_14bit(0);
        assert!((pw.synth_cents() + 200.0).abs() < 1e-4);
    }
}
