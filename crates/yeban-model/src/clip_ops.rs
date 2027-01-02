//! 片段级人性化 / 量化的**纯计算** —— MCP 与 GUI 的唯一实现。

use crate::EntityId;
use crate::music::{MICRO_TIMING_MAX_ABS, MIDI_VELOCITY_MAX, MidiNote};

/// 把 `start` 吸到最近的 `grid` 整数倍；`strength_permille` < 1000 时
#[must_use]
pub fn quantize_tick(start: u64, grid: u64, strength_permille: u16) -> u64 {
    let snapped = if grid <= 1 {
        start
    } else {
        let rounded = start.saturating_add(grid / 2);
        (rounded / grid) * grid
    };
    let distance = i128::from(snapped) - i128::from(start);
    let scaled = i128::from(start) + distance * i128::from(strength_permille) / 1000;
    scaled.max(0) as u64
}

/// 带摇摆的量化落点：奇数格线后移 `grid * swing_permille / 2000` tick
/// （`swing_permille` 0..=1000，0 = 直拍；与 GUI 量化摇摆同一口径，
/// ⛔ 鼓机摇摆的 500 = 直拍）。`strength_permille` 语义同 [`quantize_tick`]。
#[must_use]
pub fn quantize_tick_with_swing(
    start: u64,
    grid: u64,
    strength_permille: u16,
    swing_permille: u16,
) -> u64 {
    if swing_permille == 0 || grid <= 1 {
        return quantize_tick(start, grid, strength_permille);
    }
    let swing = u64::from(swing_permille.min(1000));
    let delay = grid.saturating_mul(swing) / 2000;
    let floor_index = start / grid;
    let line = |index: u64| {
        let base = index.saturating_mul(grid);
        if index % 2 == 1 {
            base.saturating_add(delay)
        } else {
            base
        }
    };
    let lower = line(floor_index);
    let upper = line(floor_index.saturating_add(1));
    let d_lower = i128::from(start) - i128::from(lower);
    let d_upper = i128::from(upper) - i128::from(start);
    let snapped = if d_upper <= d_lower { upper } else { lower };
    let distance = i128::from(snapped) - i128::from(start);
    let scaled = i128::from(start) + distance * i128::from(strength_permille) / 1000;
    scaled.max(0) as u64
}

/// 量化按强度把微时值拉回 0 —— 与 [`quantize_tick`] 同一条线性内插口径。
#[must_use]
pub fn quantize_micro_timing(micro: Option<i16>, strength_permille: u16) -> Option<i16> {
    let current = micro?;
    debug_assert!((-MICRO_TIMING_MAX_ABS..=MICRO_TIMING_MAX_ABS).contains(&current));
    let remaining = 1000i32 - i32::from(strength_permille.min(1000));
    let scaled = i32::from(current) * remaining / 1000;
    if scaled == 0 {
        None
    } else {
        Some(scaled as i16)
    }
}

/// 按轨派生有效种子（Wang 2026-11-11 13:01 定：每轨种子必须不一致）。
#[must_use]
pub fn derive_track_seed(base_seed: u64, track_id: &EntityId) -> u64 {
    let raw: u128 = track_id.as_ulid().0;
    #[allow(clippy::cast_possible_truncation)]
    let low = raw as u64;
    #[allow(clippy::cast_possible_truncation)]
    let high = (raw >> 64) as u64;
    crate::music::splitmix64(
        base_seed ^ crate::music::splitmix64(low ^ crate::music::splitmix64(high)),
    )
}

/// 人性化一个音符，返回 `(新微时值 tick, 新力度)`。
#[must_use]
pub fn humanize_note(
    note: &MidiNote,
    seed: u64,
    index: usize,
    time_jitter_ticks: u64,
    velocity_jitter: u8,
) -> (i16, u8) {
    let base_seed = seed;
    let jitter = |channel: u64| -> i64 {
        let mut x = base_seed
            .wrapping_add(0x9E37_79B9_7F4A_7C15)
            .wrapping_add((index as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
            .wrapping_add(channel.wrapping_mul(0x94D0_49BB_1331_11EB));
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        (x >> 33) as i64
    };
    let micro = if time_jitter_ticks == 0 {
        note.micro_timing_ticks.unwrap_or(0)
    } else {
        let span = time_jitter_ticks.min(u64::try_from(MICRO_TIMING_MAX_ABS).unwrap_or(240));
        let jitter = (jitter(0) % (2 * span as i64 + 1)) - span as i64;
        let base = i64::from(note.micro_timing_ticks.unwrap_or(0));
        (base + jitter).clamp(
            -i64::from(MICRO_TIMING_MAX_ABS),
            i64::from(MICRO_TIMING_MAX_ABS),
        ) as i16
    };
    let velocity = if velocity_jitter == 0 {
        note.velocity
    } else {
        let span = i64::from(velocity_jitter);
        let jitter = (jitter(1) % (2 * span + 1)) - span;
        (i64::from(note.velocity) + jitter).clamp(1, i64::from(MIDI_VELOCITY_MAX)) as u8
    };
    (micro, velocity)
}

/// 批量力度塑形的规范缺省带（缺口报告 §1a：舒适区 65–95、重音 >100、幽灵音 35–50）。
pub const DEFAULT_COMFORT_MIN: u8 = 65;
/// 舒适区上限（缺省 95）。
pub const DEFAULT_COMFORT_MAX: u8 = 95;
/// 重音下限（缺省 101：重音 >100）。
pub const DEFAULT_ACCENT_MIN: u8 = 101;
/// 幽灵音下限（缺省 35）。
pub const DEFAULT_GHOST_MIN: u8 = 35;
/// 幽灵音上限（缺省 50）。
pub const DEFAULT_GHOST_MAX: u8 = 50;
/// 拍点网格：960 PPQ 下四分音符 = 960 tick（重音判定：旋律音落在拍点上即重音）。
pub const BEAT_TICKS: u64 = crate::ids::PPQ;
/// 力度塑形抖动的缺省幅度（±3：带内微差，不是重塑）。
pub const DEFAULT_SHAPE_JITTER: u8 = 3;
/// 力度塑形抖动的上限（±20：再大就不是微调、而是重塑，带映射失去意义）。
pub const MAX_SHAPE_JITTER: u8 = 20;
/// 和弦错开步长的上限（tick；与模型 `micro_timing_ticks` 的 ±240 上界同口径）。
pub const MAX_STAGGER_TICKS: u64 = 240;

/// 批量力度塑形的参数（`velocityShapeClip` 的字段；缺省 = 规范带）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityShapeParams {
    /// 舒适区下限（缺省 65）。
    pub comfort_min: u8,
    /// 舒适区上限（缺省 95）。
    pub comfort_max: u8,
    /// 重音下限（缺省 101）。
    pub accent_min: u8,
    /// 幽灵音下限（缺省 35）。
    pub ghost_min: u8,
    /// 幽灵音上限（缺省 50）。
    pub ghost_max: u8,
    /// 施加强度千分比 0..=1000（缺省 1000 = 全额；0 = 不动，与 `quantizeClip` 同口径）。
    pub strength_permille: u16,
    /// 带内抖动幅度 ±n（缺省 3；seed 驱动、沿 tick 序阻尼）。
    pub jitter: u8,
}

impl Default for VelocityShapeParams {
    fn default() -> Self {
        Self {
            comfort_min: DEFAULT_COMFORT_MIN,
            comfort_max: DEFAULT_COMFORT_MAX,
            accent_min: DEFAULT_ACCENT_MIN,
            ghost_min: DEFAULT_GHOST_MIN,
            ghost_max: DEFAULT_GHOST_MAX,
            strength_permille: 1000,
            jitter: DEFAULT_SHAPE_JITTER,
        }
    }
}

impl VelocityShapeParams {
    /// 带顺序校验：`1 ≤ ghost_min ≤ ghost_max ≤ comfort_min ≤ comfort_max
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.ghost_min < 1
            || self.ghost_min > self.ghost_max
            || self.ghost_max > self.comfort_min
            || self.comfort_min > self.comfort_max
            || self.comfort_max >= self.accent_min
        {
            return Err(
                "力度带必须满足 1 <= ghostMin <= ghostMax <= comfortMin <= comfortMax < accentMin <= 127",
            );
        }
        if self.strength_permille > 1000 {
            return Err("strengthPermille 必须在 0..=1000");
        }
        if self.jitter > MAX_SHAPE_JITTER {
            return Err("jitter 必须在 0..=20");
        }
        Ok(())
    }
}

/// 和弦错开的方向（`chordStaggerClip` 的 `direction` 字段；缺省 `Up`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StaggerDirection {
    /// 低音先、高音后（上行琶音；缺省）。
    #[default]
    Up,
    /// 高音先、低音后（下行琶音）。
    Down,
}

impl StaggerDirection {
    /// 解析 `direction` 字段值（小写；未知值返回 `None`，由调用方报
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }
}

/// 和弦错开的参数（`chordStaggerClip` 的字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChordStaggerParams {
    /// 每步标称错开量（tick，1..=240）。
    pub stagger_ticks: u64,
    /// 错开方向（缺省 `Up`）。
    pub direction: StaggerDirection,
    /// 每音附加抖动幅度 ±n tick（缺省 0；seed 驱动、组内阻尼、单调钳制）。
    pub jitter_ticks: u64,
}

impl ChordStaggerParams {
    /// 取值校验：步长 1..=240，抖动 0..=240。
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.stagger_ticks < 1 || self.stagger_ticks > MAX_STAGGER_TICKS {
            return Err("staggerTicks 必须在 1..=240");
        }
        if self.jitter_ticks > u64::try_from(MICRO_TIMING_MAX_ABS).unwrap_or(240) {
            return Err("jitterTicks 必须在 0..=240");
        }
        Ok(())
    }
}

/// 双参 splitmix64 混合（与 `yeban-mcp` 的 `humanize::splitmix64_mix` /
#[must_use]
fn splitmix64_mix(seed: u64, salt: u64) -> u64 {
    crate::music::splitmix64(
        seed.wrapping_add(salt.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .wrapping_add(0x9E37_79B9_7F4A_7C15),
    )
}

/// seed 驱动的单点偏差：`[-amplitude, +amplitude]` 内的确定性整数。
fn seeded_deviation(seed: u64, salt: u64, amplitude: u64) -> i64 {
    if amplitude == 0 {
        return 0;
    }
    let span = 2 * amplitude + 1;
    ((splitmix64_mix(seed, salt) >> 33) % span) as i64 - amplitude as i64
}

/// 阻尼抖动序列：逐点 seed 偏差，再按相邻步 `≤ max(1, 幅度 / 4)` 限摆
fn damped_deviations(seed: u64, salt_base: u64, count: usize, amplitude: u64) -> Vec<i64> {
    let slew = (amplitude / 4).max(1) as i64;
    let mut prev = 0i64;
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        #[allow(clippy::cast_possible_wrap)]
        let salt = salt_base.wrapping_add(index as u64);
        let raw = seeded_deviation(seed, salt, amplitude);
        let damped = raw.clamp(prev - slew, prev + slew);
        prev = damped;
        out.push(damped);
    }
    out
}

/// 线性映射：把 `value` 从 `[src_lo, src_hi]` 保序映到 `[dst_lo, dst_hi]`
fn linear_map(value: u8, src_lo: u8, src_hi: u8, dst_lo: u8, dst_hi: u8) -> u8 {
    if src_hi <= src_lo {
        return dst_lo;
    }
    let clamped = value.clamp(src_lo, src_hi);
    let numerator = u32::from(clamped - src_lo) * u32::from(dst_hi - dst_lo);
    let mapped = u32::from(dst_lo) + numerator / u32::from(src_hi - src_lo);
    u8::try_from(mapped).unwrap_or(dst_hi)
}

/// 和弦内的声部（按同 `start_tick` 分组内的音高排位定：最低 = bass、
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Voice {
    Melody,
    Bass,
    Accompaniment,
}

/// 批量力度塑形：把每个音符的力度映进它所属声部/角色的目标带。
#[must_use]
pub fn shape_velocities(notes: &[&MidiNote], seed: u64, params: &VelocityShapeParams) -> Vec<u8> {
    debug_assert!(params.validate().is_ok());
    let comfort_min = u16::from(params.comfort_min);
    let comfort_max = u16::from(params.comfort_max);
    let bands = |voice: Voice| -> (u8, u8) {
        match voice {
            Voice::Melody => (
                u8::try_from(comfort_min.saturating_add(10).min(comfort_max))
                    .unwrap_or(params.comfort_max),
                params.comfort_max,
            ),
            Voice::Bass => (
                params.comfort_min,
                u8::try_from(comfort_min.saturating_add(15).min(comfort_max))
                    .unwrap_or(params.comfort_max),
            ),
            Voice::Accompaniment => (
                params.comfort_min,
                u8::try_from(comfort_max.saturating_sub(10).max(comfort_min))
                    .unwrap_or(params.comfort_min),
            ),
        }
    };
    let jitter = damped_deviations(
        seed,
        0x7000_0000_0000_0000,
        notes.len(),
        u64::from(params.jitter),
    );
    let mut out = Vec::with_capacity(notes.len());
    let mut index = 0usize;
    while index < notes.len() {
        let start = notes[index].start_tick;
        let mut end = index + 1;
        while end < notes.len() && notes[end].start_tick == start {
            end += 1;
        }
        for position in index..end {
            let note = notes[position];
            let voice = if end - index == 1 {
                Voice::Melody
            } else if position == index {
                Voice::Bass
            } else if position + 1 == end {
                Voice::Melody
            } else {
                Voice::Accompaniment
            };
            let is_ghost = note.velocity <= params.ghost_max;
            let is_accent = !is_ghost
                && (note.velocity >= params.accent_min
                    || (voice == Voice::Melody && note.start_tick.is_multiple_of(BEAT_TICKS)));
            let (mapped, band_lo, band_hi) = if is_accent {
                (
                    linear_map(
                        note.velocity,
                        params.accent_min,
                        MIDI_VELOCITY_MAX,
                        params.accent_min,
                        MIDI_VELOCITY_MAX,
                    ),
                    params.accent_min,
                    MIDI_VELOCITY_MAX,
                )
            } else if is_ghost {
                (
                    linear_map(
                        note.velocity,
                        1,
                        params.ghost_max,
                        params.ghost_min,
                        params.ghost_max,
                    ),
                    params.ghost_min,
                    params.ghost_max,
                )
            } else {
                let (lo, hi) = bands(voice);
                (
                    linear_map(
                        note.velocity,
                        params.ghost_max.saturating_add(1),
                        MIDI_VELOCITY_MAX,
                        lo,
                        hi,
                    ),
                    lo,
                    hi,
                )
            };
            let blended = i32::from(note.velocity)
                + (i32::from(mapped) - i32::from(note.velocity))
                    * i32::from(params.strength_permille)
                    / 1000;
            // ISS-MXUR2J93-3F757D / ISS-MY67LU5K-9C7453: clamp jitter within the active band bounds
            // (preserving full blending range when strength_permille < 1000).
            let lo_bound = if params.strength_permille == 1000 {
                i32::from(band_lo)
            } else {
                1
            };
            let hi_bound = if params.strength_permille == 1000 {
                i32::from(band_hi)
            } else {
                i32::from(MIDI_VELOCITY_MAX)
            };
            let shaped =
                (blended + i32::try_from(jitter[position]).unwrap_or(0)).clamp(lo_bound, hi_bound);
            out.push(u8::try_from(shaped).unwrap_or(params.comfort_min));
        }
        index = end;
    }
    out
}

/// 和弦错开：同 `start_tick` 的和弦组内，各音按方向依次延迟，返回每音的新
#[must_use]
pub fn stagger_micro_offsets(
    notes: &[&MidiNote],
    seed: u64,
    params: &ChordStaggerParams,
) -> Vec<i16> {
    debug_assert!(params.validate().is_ok());
    let cap = i64::from(MICRO_TIMING_MAX_ABS);
    let mut out: Vec<i16> = notes
        .iter()
        .map(|note| note.micro_timing_ticks.unwrap_or(0))
        .collect();
    let mut index = 0usize;
    let mut chord_ordinal = 0u64;
    while index < notes.len() {
        let start = notes[index].start_tick;
        let mut end = index + 1;
        while end < notes.len() && notes[end].start_tick == start {
            end += 1;
        }
        if end - index >= 2 {
            // 组锚点固定为该和弦现有微时值的组内最小值：不随排序首音漂移，
            // 同一 seed/参数重复应用保持幂等（再次计算仍得到同一锚点与偏移）。
            let anchor = notes[index..end]
                .iter()
                .map(|note| i64::from(note.micro_timing_ticks.unwrap_or(0)))
                .min()
                .unwrap_or(0);
            let quarter = (params.stagger_ticks / 4) as i64;
            let step_delta = seeded_deviation(
                seed,
                0x5000_0000_0000_0000_u64.wrapping_add(chord_ordinal),
                quarter as u64,
            );
            let step = (params.stagger_ticks as i64 + step_delta).clamp(1, cap);
            let group_len = end - index;
            let jitter = damped_deviations(
                seed,
                0x6000_0000_0000_0000_u64.wrapping_add(chord_ordinal.wrapping_mul(1024)),
                group_len,
                params.jitter_ticks,
            );
            let mut order: Vec<usize> = (index..end).collect();
            if params.direction == StaggerDirection::Down {
                order.reverse();
            }
            let mut prev_total = 0i64;
            for (position, note_index) in order.iter().enumerate() {
                let total = if position == 0 {
                    anchor
                } else {
                    let raw = anchor + position as i64 * step + jitter[*note_index - index];
                    raw.max(prev_total + 1)
                };
                prev_total = total;
                out[*note_index] = total.clamp(-cap, cap) as i16;
            }
        }
        chord_ordinal += 1;
        index = end;
    }
    out
}

#[cfg(test)]
mod quantize_swing_tests {
    use super::{quantize_tick, quantize_tick_with_swing};

    #[test]
    fn swing_zero_matches_plain_quantize() {
        for start in [0_u64, 100, 239, 240, 479, 480, 1000] {
            assert_eq!(
                quantize_tick_with_swing(start, 240, 1000, 0),
                quantize_tick(start, 240, 1000),
                "start={start}"
            );
        }
    }

    #[test]
    fn swing_delays_odd_grid_lines() {
        // grid=240, swing=1000‰ ⇒ delay=120；奇数线 240→360、720→840，偶数线不动。
        assert_eq!(quantize_tick_with_swing(240, 240, 1000, 1000), 360);
        assert_eq!(quantize_tick_with_swing(720, 240, 1000, 1000), 840);
        assert_eq!(quantize_tick_with_swing(480, 240, 1000, 1000), 480);
        assert_eq!(quantize_tick_with_swing(0, 240, 1000, 1000), 0);
        // swing=500‰ ⇒ delay=60。
        assert_eq!(quantize_tick_with_swing(240, 240, 1000, 500), 300);
    }
}

#[cfg(test)]
mod chord_stagger_anchor_tests {
    use super::*;
    use crate::ids::EntityId;
    use crate::music::MidiNote;

    fn chord(micros: [i16; 3]) -> Vec<MidiNote> {
        [60u8, 64, 67]
            .into_iter()
            .zip(micros)
            .map(|(pitch, micro)| {
                let mut note = MidiNote::new(EntityId::new(), 480, pitch, 240);
                note.micro_timing_ticks = Some(micro);
                note
            })
            .collect()
    }

    #[test]
    fn chord_stagger_uses_group_min_anchor_and_is_idempotent() {
        for direction in [StaggerDirection::Up, StaggerDirection::Down] {
            let params = ChordStaggerParams {
                stagger_ticks: 12,
                direction,
                jitter_ticks: 2,
            };
            let notes = chord([100, 0, 50]);
            let refs: Vec<&MidiNote> = notes.iter().collect();
            let first = stagger_micro_offsets(&refs, 42, &params);
            assert_eq!(
                first.iter().copied().min(),
                Some(0),
                "组锚点固定为现有微时值最小值，不随排序首音漂移: {first:?}"
            );
            let notes2 = chord([first[0], first[1], first[2]]);
            let refs2: Vec<&MidiNote> = notes2.iter().collect();
            let second = stagger_micro_offsets(&refs2, 42, &params);
            assert_eq!(first, second, "同 seed/参数重复应用必须幂等: {direction:?}");
        }
    }
}
