//! 摇摆 (swing) 量化：把**平直的 tick 网格**折成**摇摆网格**。

use crate::error::TheoryError;

/// 平直比例（千分比）。`500` = 50.0%，此时摇摆不改变任何 tick。
pub const SWING_PERMILLE_STRAIGHT: u16 = 500;

/// 摇摆比例的合法上限（千分比）。`1000` = 100%，即附点八分。
pub const SWING_PERMILLE_MAX: u16 = 1000;

/// 一对网格单位内的两个半段长度（tick，整数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SwingPair {
    /// 该对**前半**的 tick 数（摇摆时变长）。
    pub first: u64,
    /// 该对**后半**的 tick 数（摇摆时变短）。`first + second` 恒等于整对长度。
    pub second: u64,
}

impl SwingPair {
    /// 该对的整段长度（tick）。
    #[must_use]
    pub const fn total(self) -> u64 {
        self.first + self.second
    }

    /// 后半段的起点相对该对起点的偏移（tick）。摇摆时这个值大于平直的 `pair / 2`。
    #[must_use]
    pub const fn offbeat_offset(self) -> u64 {
        self.first
    }
}

/// 检查摇摆比例的合法区间 `500..=1000`。
pub const fn validate_swing_permille(permille: u16) -> Result<(), TheoryError> {
    if permille < SWING_PERMILLE_STRAIGHT || permille > SWING_PERMILLE_MAX {
        return Err(TheoryError::SwingOutOfRange { value: permille });
    }
    Ok(())
}

/// 求一对网格单位内部的摇摆偏移（tick，带符号）。
pub fn swung_onset_offset(pair_ticks: u64, permille: u16) -> Result<i64, TheoryError> {
    validate_swing_permille(permille)?;
    if pair_ticks == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let half = pair_ticks / 2;
    let first = swung_first(pair_ticks, permille);
    let offset = i128::from(first) - i128::from(half);
    Ok(i64::try_from(offset).unwrap_or(i64::MAX))
}

/// 把一对网格单位按摇摆比例切成两段。
pub fn swung_pair_span(pair_ticks: u64, permille: u16) -> Result<SwingPair, TheoryError> {
    validate_swing_permille(permille)?;
    if pair_ticks == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let first = swung_first(pair_ticks, permille);
    Ok(SwingPair {
        first,
        second: pair_ticks - first,
    })
}

/// 把一个 onset 量化到**所在那一对**的摇摆网格上。
pub fn quantize_onset(
    onset_ticks: u64,
    pair_ticks: u64,
    permille: u16,
) -> Result<u64, TheoryError> {
    validate_swing_permille(permille)?;
    if pair_ticks == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let in_pair = onset_ticks % pair_ticks;
    let first = swung_first(pair_ticks, permille);
    let second_slot = first.min(pair_ticks - 1);
    let slot = if u128::from(in_pair) * 2 <= u128::from(first) {
        0
    } else {
        second_slot
    };
    Ok((onset_ticks - in_pair).saturating_add(slot))
}

/// 前半段长度（tick）。**唯一**的除法就在这一行。
fn swung_first(pair_ticks: u64, permille: u16) -> u64 {
    let scaled = u128::from(pair_ticks) * u128::from(permille) / 1000;
    u64::try_from(scaled).unwrap_or(pair_ticks)
}
