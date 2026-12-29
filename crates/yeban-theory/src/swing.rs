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

/// 16 步微时值与力度律动模板（Groove Pool，借鉴 HEMRecords《什么是律动？》与 MPC/UKG/Dilla 律动实践）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrooveTemplate {
    /// 稳定模板 ID（如 `"mpc_58"`、`"ukg_2step"`、`"dilla_drunk"`）。
    pub id: &'static str,
    /// 中文展示名。
    pub name_zh: &'static str,
    /// 16 步微时值偏移（千分比，相对 1 个 16 分音符长度）。
    pub timing_offset_permille: [i16; 16],
    /// 16 步力度缩放（千分比，1000 = 1.0×）。
    pub velocity_scale_permille: [u16; 16],
    /// 16 步门限缩放（千分比，1000 = 1.0×）。
    pub gate_scale_permille: [u16; 16],
}

impl GrooveTemplate {
    /// 把模板按强度 `amount`（`0.0..=1.0`）应用到某个 16 分步进上，返回 `(新起点tick, 新力度1..=127, 新时长tick)`。
    #[must_use]
    pub fn apply_to_step(
        &self,
        step_index: usize,
        onset_tick: u64,
        velocity: u8,
        duration_tick: u64,
        step_ticks: u64,
        amount: f32,
    ) -> (u64, u8, u64) {
        let amt = if amount.is_finite() {
            amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let s = step_index % 16;
        let offset_ticks = ((f64::from(self.timing_offset_permille[s]) / 1000.0)
            * (step_ticks as f64)
            * f64::from(amt))
        .round() as i64;
        let new_onset = if offset_ticks >= 0 {
            onset_tick.saturating_add(offset_ticks as u64)
        } else {
            onset_tick.saturating_sub(offset_ticks.unsigned_abs())
        };

        let vel_scale = 1.0 + (f32::from(self.velocity_scale_permille[s]) / 1000.0 - 1.0) * amt;
        let new_vel = (f32::from(velocity) * vel_scale).round().clamp(1.0, 127.0) as u8;

        let gate_scale = 1.0 + (f32::from(self.gate_scale_permille[s]) / 1000.0 - 1.0) * amt;
        let new_dur = ((duration_tick as f64) * f64::from(gate_scale))
            .round()
            .max(1.0) as u64;
        (new_onset, new_vel, new_dur)
    }

    /// 从一组真实演奏/采样的 `(onset_tick, velocity)` 中提取 16 步律动偏移（Groove Extract）。
    #[must_use]
    pub fn extract_from_onsets(onsets: &[(u64, u8)], step_ticks: u64) -> ([i16; 16], [u16; 16]) {
        let mut sum_off = [0i64; 16];
        let mut sum_vel = [0u64; 16];
        let mut counts = [0u32; 16];
        let st = step_ticks.max(1);
        for &(tick, vel) in onsets {
            let nearest_step = (tick + st / 2) / st;
            let grid_tick = nearest_step * st;
            let diff = tick as i128 - grid_tick as i128;
            let permille = ((diff * 1000) / i128::from(st)).clamp(-400, 400) as i64;
            let slot = (nearest_step % 16) as usize;
            sum_off[slot] += permille;
            sum_vel[slot] += u64::from(vel.max(1));
            counts[slot] += 1;
        }
        let mut timing = [0i16; 16];
        let mut vel_scale = [1000u16; 16];
        let total_hits: u32 = counts.iter().sum();
        let avg_vel = if total_hits > 0 {
            (sum_vel.iter().sum::<u64>() as f64 / f64::from(total_hits)).max(1.0)
        } else {
            100.0
        };
        for i in 0..16 {
            if counts[i] > 0 {
                timing[i] = (sum_off[i] / i64::from(counts[i])).clamp(-400, 400) as i16;
                let step_avg = sum_vel[i] as f64 / f64::from(counts[i]);
                vel_scale[i] = ((step_avg / avg_vel) * 1000.0).round().clamp(300.0, 1500.0) as u16;
            }
        }
        (timing, vel_scale)
    }
}

/// 内置经典律动池（Groove Pool）：覆盖 Hip-Hop / UKG / Lo-fi / New Jack Swing / Bossa / Phonk。
pub const BUILTIN_GROOVES: &[GrooveTemplate] = &[
    GrooveTemplate {
        id: "mpc_58",
        name_zh: "MPC 58% 经典摇摆",
        timing_offset_permille: [
            0, 160, 0, 160, 0, 160, 0, 160, 0, 160, 0, 160, 0, 160, 0, 160,
        ],
        velocity_scale_permille: [
            1080, 780, 950, 760, 1100, 780, 950, 800, 1060, 780, 940, 760, 1100, 780, 960, 820,
        ],
        gate_scale_permille: [
            1000, 850, 950, 850, 1000, 850, 950, 850, 1000, 850, 950, 850, 1000, 850, 950, 800,
        ],
    },
    GrooveTemplate {
        id: "ukg_2step",
        name_zh: "UK Garage 2-Step 切分摇摆",
        timing_offset_permille: [
            0, 220, 20, 240, -10, 210, 30, 250, 0, 220, 20, 240, -10, 210, 40, 260,
        ],
        velocity_scale_permille: [
            1120, 720, 860, 980, 1150, 680, 920, 840, 1040, 740, 1020, 700, 1150, 720, 900, 880,
        ],
        gate_scale_permille: [
            950, 700, 850, 750, 950, 650, 850, 700, 950, 700, 850, 700, 950, 650, 850, 700,
        ],
    },
    GrooveTemplate {
        id: "dilla_drunk",
        name_zh: "Lo-fi / Dilla 醉酒微拖拍",
        timing_offset_permille: [
            0, 140, 65, 210, 85, 160, 40, 240, 15, 180, 75, 220, 90, 150, 50, 260,
        ],
        velocity_scale_permille: [
            1050, 680, 880, 640, 1080, 660, 860, 720, 1020, 700, 880, 620, 1080, 660, 840, 740,
        ],
        gate_scale_permille: [
            1050, 800, 950, 750, 1000, 800, 950, 750, 1050, 800, 950, 750, 1000, 800, 950, 750,
        ],
    },
    GrooveTemplate {
        id: "new_jack_swing",
        name_zh: "New Jack Swing 16 分重摇摆",
        timing_offset_permille: [
            0, 260, 0, 260, 0, 260, 0, 260, 0, 260, 0, 260, 0, 260, 0, 260,
        ],
        velocity_scale_permille: [
            1150, 820, 960, 900, 1180, 800, 980, 920, 1120, 820, 980, 900, 1180, 800, 1000, 940,
        ],
        gate_scale_permille: [
            900, 750, 900, 750, 900, 750, 900, 750, 900, 750, 900, 750, 900, 750, 900, 750,
        ],
    },
    GrooveTemplate {
        id: "bossa_clave",
        name_zh: "Bossa Nova 切分律动",
        timing_offset_permille: [0, 35, 10, 50, 0, 30, 15, 45, 0, 35, 10, 55, 0, 30, 15, 40],
        velocity_scale_permille: [
            1050, 650, 800, 1020, 720, 680, 980, 700, 740, 660, 1000, 720, 760, 980, 720, 680,
        ],
        gate_scale_permille: [
            950, 850, 900, 1050, 850, 850, 1050, 850, 900, 850, 1050, 850, 900, 1050, 850, 850,
        ],
    },
    GrooveTemplate {
        id: "phonk_bounce",
        name_zh: "Phonk 暗黑弹性律动",
        timing_offset_permille: [
            0, 110, -15, 120, 0, 105, -10, 130, 0, 110, -15, 125, 0, 105, -10, 140,
        ],
        velocity_scale_permille: [
            1180, 700, 920, 840, 1150, 680, 960, 880, 1160, 700, 940, 860, 1150, 680, 980, 900,
        ],
        gate_scale_permille: [
            950, 750, 900, 800, 950, 750, 900, 800, 950, 750, 900, 800, 950, 750, 900, 800,
        ],
    },
];

impl GrooveTemplate {
    /// 批量就地把律动模板应用到 `(onset_tick, velocity, duration_tick)` 音符切片（零堆分配）。
    pub fn apply_to_notes_in_place(
        &self,
        notes: &mut [(u64, u8, u64)],
        step_ticks: u64,
        amount: f32,
    ) {
        let st = step_ticks.max(1);
        for (onset, vel, dur) in notes.iter_mut() {
            let step_index = ((*onset + st / 2) / st) as usize;
            let (new_onset, new_vel, new_dur) =
                self.apply_to_step(step_index, *onset, *vel, *dur, st, amount);
            *onset = new_onset;
            *vel = new_vel;
            *dur = new_dur;
        }
    }
}

/// 按 ID 查找内置律动模板（O(1) `OnceLock` 索引）。
#[must_use]
pub fn groove_template(id: &str) -> Option<&'static GrooveTemplate> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static INDEX: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    let map = INDEX.get_or_init(|| {
        BUILTIN_GROOVES
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id, i))
            .collect()
    });
    map.get(id).map(|&i| &BUILTIN_GROOVES[i])
}

#[cfg(test)]
mod groove_pool_tests {
    use super::*;

    #[test]
    fn groove_pool_apply_and_extract_roundtrip() {
        let ukg = groove_template("ukg_2step").expect("ukg_2step exists");
        let (onset, vel, dur) = ukg.apply_to_step(1, 240, 100, 240, 240, 1.0);
        assert!(
            onset > 240,
            "offbeat step 1 should be pushed late, got {onset}"
        );
        assert!(
            vel < 100,
            "offbeat step 1 velocity should soften, got {vel}"
        );
        assert!(dur < 240, "offbeat step 1 gate should shorten, got {dur}");

        let sample_onsets = [(0u64, 110u8), (276, 80), (480, 100), (756, 80)];
        let (timing, vel_scale) = GrooveTemplate::extract_from_onsets(&sample_onsets, 240);
        assert!(
            timing[1] >= 140 && timing[1] <= 160,
            "expected ~150 permille swing, got {}",
            timing[1]
        );
        assert!(vel_scale[0] > vel_scale[1]);
    }
}

/// 奇数拍/复合拍律动骨架（对应 HEMRecords《搞数学摇滚的人，数学好吗？》）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OddMeterPattern {
    /// 拍号（分子, 分母）。
    pub meter: (u8, u8),
    /// 中文名称与常见分组。
    pub name_zh: &'static str,
    /// 子拍分组（如 `[2, 2, 3]` 表示 7/8 的 2+2+3 律动）。
    pub groupings: &'static [u8],
}

/// 内置数学摇滚/前卫摇滚常见奇数拍分组。
pub const ODD_METER_PATTERNS: &[OddMeterPattern] = &[
    OddMeterPattern {
        meter: (5, 4),
        name_zh: "5/4 拍（3+2 经典）",
        groupings: &[3, 2],
    },
    OddMeterPattern {
        meter: (7, 8),
        name_zh: "7/8 拍（2+2+3 推进）",
        groupings: &[2, 2, 3],
    },
    OddMeterPattern {
        meter: (7, 8),
        name_zh: "7/8 拍（3+2+2 急促）",
        groupings: &[3, 2, 2],
    },
    OddMeterPattern {
        meter: (11, 8),
        name_zh: "11/8 拍（3+3+3+2）",
        groupings: &[3, 3, 3, 2],
    },
    OddMeterPattern {
        meter: (13, 8),
        name_zh: "13/8 拍（3+3+3+4）",
        groupings: &[3, 3, 3, 4],
    },
];

impl OddMeterPattern {
    /// 校验子拍分组之和是否等于拍号分子。
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let sum: u8 = self.groupings.iter().copied().sum();
        sum == self.meter.0 && self.meter.1 > 0
    }
}

#[cfg(test)]
mod odd_meter_tests {
    use super::*;

    #[test]
    fn builtin_odd_meters_sum_to_numerator() {
        assert!(!ODD_METER_PATTERNS.is_empty());
        for p in ODD_METER_PATTERNS {
            assert!(p.is_valid(), "invalid odd meter pattern: {}", p.name_zh);
        }
    }
}
