//! 逐小节拍号网格 [MODEL-AST-001/002]。
//!
//! 顶层拍号只在 tick 0 生效；`time_signature_map` 的每个键是**一条新的小节线**
//! （tick > 0，模型校验已保证拍号合法）。本模块把两者合成为一条分段线性网格：
//!
//! ```text
//! 4/4 起、tick 3840 切 3/4：
//!   bar 0 = [0, 3840)        4/4, 3840 tick / bar, 960 tick / beat
//!   bar 1 = [3840, 6720)     3/4, 2880 tick / bar, 960 tick / beat
//!   bar 2 = [6720, 9600)     3/4 ...
//! ```
//!
//! 变化点按**小节线**解释（与 DAW 的拍号轨道一致）：变化点所在的那一拍起就是
//! 新小节的第 1 拍；变化点与前一节拍号小节不整除时，前一节被截短，不再补满。
//! 全部算术是整数；构造期一次分配，查询期零分配。
//!
//! 消费方（时间码、标尺网格、节拍器、场景量化、段落小节号）必须共用本模块，
//! ⛔ 不各写一套 `tick / 固定 bar_length` 的算法。

use std::collections::BTreeMap;

use crate::ids::PPQ;
use crate::project::TimeSignature;
use crate::session::SessionRuntimeState;

/// 网格里的一段：一种拍号连续覆盖的小节区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarSegment {
    /// 本段第一条小节线的 tick。
    pub start_tick: u64,
    /// 本段第一条小节线的**0 基**小节序号。
    pub start_bar: u64,
    /// 本段拍号。
    pub time_signature: TimeSignature,
    /// 一小节的 tick 数。
    pub ticks_per_bar: u64,
    /// 一拍的 tick 数（分母音符）。
    pub ticks_per_beat: u64,
}

/// 一个 tick 在逐小节网格里的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarPosition {
    /// 0 基小节序号。
    pub bar: u64,
    /// 小节内 offset（`0 .. ticks_per_bar`）。
    pub offset: u64,
    /// 本小节的一拍 tick 数。
    pub ticks_per_beat: u64,
    /// 本小节拍号。
    pub time_signature: TimeSignature,
}

/// 逐小节拍号网格（不可变；`Clone` 只给跨线程/跨模块搬运用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarGrid {
    segments: Vec<BarSegment>,
}

impl BarGrid {
    /// 从顶层拍号 + 拍号变化映射构造。
    ///
    /// 任一拍号非法（[`SessionRuntimeState::ticks_per_bar`] 返回 `None`）⇒ `None`；
    /// 调用方必须如实退回（时间码写 tick 文本、节拍器不发明栅格），⛔ 不按 4/4 编造。
    #[must_use]
    pub fn new(base: TimeSignature, changes: &BTreeMap<u64, TimeSignature>) -> Option<Self> {
        let mut segments = Vec::with_capacity(changes.len() + 1);
        let mut segment = segment_at(0, 0, base)?;
        for (&tick, &signature) in changes {
            // 模型只接受 tick > 0；这里仍防御非法输入，避免 `start_bar` 倒退。
            if tick <= segment.start_tick {
                return None;
            }
            let elapsed = tick - segment.start_tick;
            let bars = elapsed.div_ceil(segment.ticks_per_bar);
            let start_bar = segment.start_bar.checked_add(bars)?;
            segments.push(segment);
            segment = segment_at(tick, start_bar, signature)?;
        }
        segments.push(segment);
        Some(Self { segments })
    }

    /// 全部段（第一段恒从 tick 0 / bar 0 起）。
    #[must_use]
    pub fn segments(&self) -> &[BarSegment] {
        &self.segments
    }

    /// tick 所在小节（0 基）、小节内 offset 与本小节拍号。
    ///
    /// 网格由合法段构成 ⇒ 恒有结果；tick 超过最后一段的覆盖范围时按最后一段
    /// 继续外推（标尺可以画到工程长度之外）。
    #[must_use]
    pub fn position_at(&self, tick: u64) -> BarPosition {
        let segment = self.segment_at_tick(tick);
        let elapsed = tick.saturating_sub(segment.start_tick);
        BarPosition {
            bar: segment.start_bar + elapsed / segment.ticks_per_bar,
            offset: elapsed % segment.ticks_per_bar,
            ticks_per_beat: segment.ticks_per_beat,
            time_signature: segment.time_signature,
        }
    }

    /// 小节 `bar`（0 基）的起始 tick。
    #[must_use]
    pub fn bar_start_tick(&self, bar: u64) -> Option<u64> {
        let segment = self.segment_at_bar(bar)?;
        let delta_bars = bar.checked_sub(segment.start_bar)?;
        segment
            .start_tick
            .checked_add(delta_bars.checked_mul(segment.ticks_per_bar)?)
    }

    /// `tick` 所在小节及其后第 `bars` 条小节线的 tick（`bars >= 1`）。
    #[must_use]
    pub fn next_bar_tick(&self, tick: u64, bars: u64) -> Option<u64> {
        if bars == 0 {
            return None;
        }
        let bar = self.position_at(tick).bar.checked_add(bars)?;
        self.bar_start_tick(bar)
    }

    /// 离 `tick` 最近的小节线（平局取更晚的一条）。
    #[must_use]
    pub fn nearest_bar_tick(&self, tick: u64) -> u64 {
        let position = self.position_at(tick);
        let Some(current) = self.bar_start_tick(position.bar) else {
            return tick;
        };
        let Some(next) = self.bar_start_tick(position.bar.saturating_add(1)) else {
            return current;
        };
        if tick - current < next - tick {
            current
        } else {
            next
        }
    }

    /// `tick` 之后（含）的第一拍。
    #[must_use]
    pub fn first_beat_at_or_after(&self, tick: u64) -> u64 {
        let position = self.position_at(tick);
        if position.offset.is_multiple_of(position.ticks_per_beat) {
            tick
        } else {
            self.next_beat_after(tick)
        }
    }

    /// `tick` 之后（严格）的第一拍；小节内的拍号切换截断旧拍。
    #[must_use]
    pub fn next_beat_after(&self, tick: u64) -> u64 {
        let position = self.position_at(tick);
        self.next_subdivision_after(tick, position.ticks_per_beat)
    }

    /// 小节内的下一格。拍号变化处提前开始新小节，也是一条格线。
    #[must_use]
    pub fn next_subdivision_after(&self, tick: u64, step: u64) -> u64 {
        let position = self.position_at(tick);
        let step = step.max(1);
        let until_step = step - position.offset % step;
        let next = tick.saturating_add(until_step);
        self.next_bar_tick(tick, 1)
            .map_or(next, |boundary| next.min(boundary))
    }

    /// 时间码（小节和拍从 1 开始，拍内 tick 从 0 开始）。
    #[must_use]
    pub fn timecode_at(&self, tick: u64) -> String {
        let position = self.position_at(tick);
        let beat = position.offset / position.ticks_per_beat + 1;
        let in_beat = position.offset % position.ticks_per_beat;
        format!(
            "{:03}.{beat:02}.{in_beat:03}",
            position.bar.saturating_add(1)
        )
    }

    /// 从逐小节时间码反推 tick；拒绝不存在的拍及截短小节之外的读数。
    #[must_use]
    pub fn tick_at(&self, bar: u64, beat: u64, in_beat: u64) -> Option<u64> {
        let bar = bar.checked_sub(1)?;
        let start = self.bar_start_tick(bar)?;
        let segment = self.segment_at_tick(start);
        if in_beat >= segment.ticks_per_beat || beat > u64::from(segment.time_signature.numerator) {
            return None;
        }
        let offset = beat.checked_sub(1)?.checked_mul(segment.ticks_per_beat)?;
        let tick = start.checked_add(offset)?.checked_add(in_beat)?;
        (self.position_at(tick).bar == bar).then_some(tick)
    }

    /// `tick` 是否小节第一拍（节拍器强拍）。
    #[must_use]
    pub fn is_bar_start(&self, tick: u64) -> bool {
        self.position_at(tick).offset == 0
    }

    /// 覆盖到 `tick`（不含）为止的小节条数。
    #[must_use]
    pub fn bar_count_through(&self, tick: u64) -> u64 {
        if tick == 0 {
            0
        } else {
            self.position_at(tick - 1).bar.saturating_add(1)
        }
    }

    /// 网格内容的确定性摘要（用于实时侧判断"网格是否换档"；⛔ 不用于加密）。
    #[must_use]
    pub fn digest(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for segment in &self.segments {
            for value in [
                segment.start_tick,
                segment.start_bar,
                segment.ticks_per_bar,
                segment.ticks_per_beat,
                u64::from(segment.time_signature.numerator),
                u64::from(segment.time_signature.denominator),
            ] {
                hash ^= value;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        hash
    }

    fn segment_at_tick(&self, tick: u64) -> &BarSegment {
        let index = self
            .segments
            .partition_point(|segment| segment.start_tick <= tick)
            .saturating_sub(1);
        &self.segments[index]
    }

    fn segment_at_bar(&self, bar: u64) -> Option<&BarSegment> {
        let index = self
            .segments
            .partition_point(|segment| segment.start_bar <= bar)
            .checked_sub(1)?;
        self.segments.get(index)
    }
}

fn segment_at(start_tick: u64, start_bar: u64, signature: TimeSignature) -> Option<BarSegment> {
    let ticks_per_bar = bar_length_ticks(signature)?;
    let ticks_per_beat = ticks_per_bar.checked_div(u64::from(signature.numerator))?;
    if ticks_per_beat == 0 {
        return None;
    }
    Some(BarSegment {
        start_tick,
        start_bar,
        time_signature: signature,
        ticks_per_bar,
        ticks_per_beat,
    })
}

/// 一小节的 tick 数（`4·PPQ·分子/分母`，模型层唯一权威）。
///
/// 直接复用 [`SessionRuntimeState::ticks_per_bar`]：`PPQ` 不能整除分母的畸形拍号返回
/// `None`（⛔ 不取整、不假定 4/4）。
#[must_use]
pub const fn bar_length_ticks(time_signature: TimeSignature) -> Option<u64> {
    SessionRuntimeState::ticks_per_bar(time_signature.numerator, time_signature.denominator)
}

/// tick `t` 处生效的拍号：`time_signature_map` 中键 `≤ t` 的最大项，否则用顶层拍号。
///
/// `map` 的键按定义都 `> 0`，因此 `t = 0` 恒返回 `default`。变化点落在小节中间时，
/// 从该 tick 起生效（边界序列的下一条线据此重算）。
#[must_use]
pub fn time_signature_at_tick(
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
    tick: u64,
) -> TimeSignature {
    map.range(..=tick)
        .next_back()
        .map_or(default, |(_, signature)| *signature)
}

/// 生成小节边界序列。畸形网格不产生伪造的小节线。
#[must_use]
pub fn bar_boundaries(
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
    count: usize,
) -> Vec<u64> {
    BarGrid::new(default, map).map_or_else(Vec::new, |grid| {
        (0..count)
            .map_while(|bar| grid.bar_start_tick(bar as u64))
            .collect()
    })
}

/// 在已投影的边界序列中找到包含该 tick 的小节。
#[must_use]
pub fn bar_index_and_start(boundaries: &[u64], tick: u64) -> (usize, u64) {
    let bar = boundaries
        .partition_point(|&boundary| boundary <= tick)
        .saturating_sub(1);
    (bar, boundaries.get(bar).copied().unwrap_or(0))
}

/// 格式化时间码，标尺范围之外仍按最后一段拍号外推。
#[must_use]
pub fn timecode_at(
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
    _boundaries: &[u64],
    tick: u64,
) -> String {
    BarGrid::new(default, map).map_or_else(|| format!("tick {tick}"), |grid| grid.timecode_at(tick))
}

/// 单一拍号的历史走带量化，保留最小步长为 PPQ 的约定。
#[must_use]
pub fn next_bar_tick_single(position: u64, time_signature: TimeSignature) -> u64 {
    let ticks_per_bar = bar_length_ticks(time_signature).unwrap_or(PPQ).max(PPQ);
    (position / ticks_per_bar)
        .saturating_add(1)
        .saturating_mul(ticks_per_bar)
}

/// 从顶层拍号和变化图查询严格下一小节线。无法表示下一边界时返回 `u64::MAX`。
#[must_use]
pub fn next_bar_tick_in_map(
    position: u64,
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
) -> u64 {
    if map.is_empty() {
        return next_bar_tick_single(position, default);
    }
    BarGrid::new(default, map)
        .and_then(|grid| grid.next_bar_tick(position, 1))
        .unwrap_or(u64::MAX)
}

/// 吸附到最近的小节边界（平局向更晚的一条，与 `bridge::snap_tick` 同口径）。
///
/// `boundaries` 升序（由 [`bar_boundaries`] 保证）；空序列原样返回。tick 在序列之外时
/// 夹到最近端（⛔ 不外推一个画面上没有的边界）。
#[must_use]
pub fn snap_to_bar(boundaries: &[u64], tick: u64) -> u64 {
    if boundaries.is_empty() {
        return tick;
    }
    let upper = boundaries.partition_point(|&boundary| boundary <= tick);
    if upper == 0 {
        return boundaries[0];
    }
    if upper >= boundaries.len() {
        return boundaries[boundaries.len() - 1];
    }
    let earlier = boundaries[upper - 1];
    let later = boundaries[upper];
    if tick.saturating_sub(earlier) < later.saturating_sub(tick) {
        earlier
    } else {
        later
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(numerator: u8, denominator: u8) -> TimeSignature {
        TimeSignature {
            numerator,
            denominator,
        }
    }

    fn four_four() -> TimeSignature {
        ts(4, 4)
    }

    #[test]
    fn time_signature_at_tick_uses_map_at_or_before_tick() {
        let map = BTreeMap::from([(3840, ts(3, 4)), (7680, ts(6, 8))]);
        assert_eq!(time_signature_at_tick(four_four(), &map, 0), four_four());
        assert_eq!(time_signature_at_tick(four_four(), &map, 3839), four_four());
        assert_eq!(time_signature_at_tick(four_four(), &map, 3840), ts(3, 4));
        assert_eq!(time_signature_at_tick(four_four(), &map, 7679), ts(3, 4));
        assert_eq!(time_signature_at_tick(four_four(), &map, 7680), ts(6, 8));
        assert_eq!(
            time_signature_at_tick(four_four(), &map, u64::MAX),
            ts(6, 8)
        );
    }

    #[test]
    fn bar_boundaries_with_three_four_change_match_acceptance() {
        // ⭐ 验收判据：`{3840: 3/4}` ⇒ 小节起点 [0, 3840, 6720, 9600, 12480]。
        let map = BTreeMap::from([(3840, ts(3, 4))]);
        let boundaries = bar_boundaries(four_four(), &map, 5);
        assert_eq!(boundaries, vec![0, 3840, 6720, 9600, 12480]);
    }

    #[test]
    fn bar_boundaries_without_map_are_bitwise_identical_to_old_formula() {
        // 无 map 工程逐位不变：第 i 条边界 = i × bar_length_ticks。
        for signature in [four_four(), ts(3, 4), ts(6, 8), ts(7, 8)] {
            let bar_ticks = bar_length_ticks(signature).unwrap();
            let boundaries = bar_boundaries(signature, &BTreeMap::new(), 12);
            for (index, tick) in boundaries.iter().enumerate() {
                assert_eq!(
                    *tick,
                    (index as u64) * bar_ticks,
                    "{signature:?} 第 {index} 条边界必须逐位等于旧公式"
                );
            }
        }
    }

    #[test]
    fn timecode_at_change_point_is_third_bar_start() {
        // ⭐ 验收判据：6720 是第 3 小节起点（003.01.000），旧代码 002.04.000（红）。
        let map = BTreeMap::from([(3840, ts(3, 4))]);
        let boundaries = bar_boundaries(four_four(), &map, 16);
        assert_eq!(
            timecode_at(four_four(), &map, &boundaries, 6720),
            "003.01.000"
        );
        assert_eq!(timecode_at(four_four(), &map, &boundaries, 0), "001.01.000");
        assert_eq!(
            timecode_at(four_four(), &map, &boundaries, 3840),
            "002.01.000"
        );
        // 3840 起 3/4 拍长 960；6720 + 960 = 第 3 小节第 2 拍。
        assert_eq!(
            timecode_at(four_four(), &map, &boundaries, 7680),
            "003.02.000"
        );
    }

    #[test]
    fn next_bar_tick_single_preserves_old_bitwise_behaviour() {
        assert_eq!(next_bar_tick_single(0, four_four()), 3840);
        assert_eq!(next_bar_tick_single(3840, four_four()), 7680);
        assert_eq!(next_bar_tick_single(3839, four_four()), 3840);
        assert_eq!(next_bar_tick_single(0, ts(6, 8)), 2880);
    }

    #[test]
    fn next_bar_tick_in_map_slices_before_and_after_change() {
        // ⭐ 验收判据：切换点前后各一例。
        let map = BTreeMap::from([(3840, ts(3, 4))]);
        // 切换前：4/4 小节长 3840 ⇒ 下一边界 3840（恰是切换点）。
        assert_eq!(next_bar_tick_in_map(3000, four_four(), &map), 3840);
        // 切换后：3/4 小节长 2880 ⇒ 从 3840 起下一边界 6720。
        assert_eq!(next_bar_tick_in_map(4000, four_four(), &map), 6720);
        // 恰在切换点：严格大于 ⇒ 6720。
        assert_eq!(next_bar_tick_in_map(3840, four_four(), &map), 6720);
        // 无 map 与单一拍号版逐位一致。
        assert_eq!(
            next_bar_tick_in_map(3000, four_four(), &BTreeMap::new()),
            next_bar_tick_single(3000, four_four())
        );
    }

    #[test]
    fn snap_to_bar_lands_on_nearest_boundary() {
        // ⭐ 验收判据：吸附到小节至少一例。
        let map = BTreeMap::from([(3840, ts(3, 4))]);
        let boundaries = bar_boundaries(four_four(), &map, 8);
        assert_eq!(snap_to_bar(&boundaries, 5000), 3840); // 5000-3840=1160 < 6720-5000=1720
        assert_eq!(snap_to_bar(&boundaries, 6000), 6720); // 2160 > 720
        assert_eq!(snap_to_bar(&boundaries, 5280), 6720); // 1440 vs 1440 ⇒ 平局向更晚
        assert_eq!(snap_to_bar(&boundaries, 3840), 3840); // 恰在边界
        assert_eq!(snap_to_bar(&[], 1234), 1234); // 空序列原样
    }

    fn signature(numerator: u8, denominator: u8) -> TimeSignature {
        TimeSignature {
            numerator,
            denominator,
        }
    }

    fn four_then_three() -> BarGrid {
        let mut changes = BTreeMap::new();
        changes.insert(3_840, signature(3, 4));
        BarGrid::new(signature(4, 4), &changes).expect("合法网格")
    }

    /// 判据：4/4 起、tick 3840 切 3/4 ⇒ 5760 是小节 2 第 3 拍；6720 是小节 3 第 1 拍。
    #[test]
    fn meter_change_starts_a_new_bar_and_shortens_the_previous_one() {
        let grid = four_then_three();
        let position = grid.position_at(5_760);
        assert_eq!(position.bar, 1, "5760 在第 2 小节（0 基 = 1）");
        assert_eq!(position.offset, 1_920);
        assert_eq!(position.ticks_per_beat, 960);
        assert_eq!(position.time_signature.numerator, 3);
        assert_eq!(grid.position_at(6_720).bar, 2);
        assert_eq!(grid.position_at(6_720).offset, 0);
        assert_eq!(grid.bar_start_tick(2), Some(6_720));
        assert_eq!(grid.next_bar_tick(5_760, 1), Some(6_720));
        assert!(grid.is_bar_start(6_720));
        assert!(!grid.is_bar_start(5_760));
    }

    #[test]
    fn off_beat_meter_change_truncates_ticks_beats_and_bars() {
        let grid = BarGrid::new(four_four(), &BTreeMap::from([(1200, ts(6, 8))])).unwrap();
        assert_eq!(grid.bar_start_tick(1), Some(1200));
        assert_eq!(grid.next_beat_after(960), 1200);
        assert_eq!(grid.first_beat_at_or_after(1199), 1200);
        assert_eq!(grid.next_beat_after(1200), 1680);
        assert_eq!(grid.timecode_at(1200), "002.01.000");
        assert_eq!(grid.tick_at(2, 2, 42), Some(1722));
        assert_eq!(grid.tick_at(1, 2, 240), None);
        assert_eq!(grid.tick_at(2, 2, 480), None);
    }

    /// 判据：恒速单拍号 ⇒ 与旧的 `bar × bar_length` 逐位相同（抽 0..5 小节）。
    #[test]
    fn single_meter_matches_the_constant_bar_length() {
        let grid = BarGrid::new(signature(4, 4), &BTreeMap::new()).expect("4/4");
        for bar in 0..5 {
            assert_eq!(grid.bar_start_tick(bar), Some(bar * 3_840));
            assert_eq!(grid.position_at(bar * 3_840).offset, 0);
        }
        assert_eq!(grid.position_at(5_760).bar, 1);
        assert_eq!(grid.position_at(5_760).offset, 1_920);
        assert_eq!(grid.next_bar_tick(5_760, 1), Some(7_680));
        assert_eq!(grid.nearest_bar_tick(6_000), 7_680);
    }

    /// 判据：非法拍号如实返回 `None`，⛔ 不按 4/4 编造。
    #[test]
    fn invalid_signature_is_rejected() {
        assert_eq!(BarGrid::new(signature(4, 0), &BTreeMap::new()), None);
        let mut changes = BTreeMap::new();
        changes.insert(3_840, signature(3, 0));
        assert_eq!(BarGrid::new(signature(4, 4), &changes), None);
    }
}
