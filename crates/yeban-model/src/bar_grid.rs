//! 拍号图（`time_signature_map`）的**逐小节边界唯一实现** [MODEL-AST-001/002]。
//!
//! ## 为什么住在模型层
//!
//! 「拍号在 tick 3840 从 4/4 变成 3/4 之后，小节线落在哪些 tick」是**模型时间基准的
//! 算术**，不是某个入口的私事：它只依赖 [`crate::ids::PPQ`]、顶层拍号与
//! `time_signature_map`，没有 I/O、没有会话状态、没有 Slint。放在这里可以被
//! `yeban-app`（工程投影、标尺、时间码、吸附）与 `yeban-engine`（走带量化）的
//! **任何**一侧调用，⛔ 不再各写一套"小节线在哪"。
//!
//! ## 唯一语义（决定，不是猜测）
//!
//! - **生效拍号**：tick `t` 处生效的拍号 = `time_signature_map` 中键 `≤ t` 的最大项；
//!   没有就用顶层 `time_signature`（变化点只能是 `tick > 0`，见
//!   [`crate::project::YebanProjectV1::validate`]）。
//! - **小节边界序列**：第 `i` 条小节线的 tick 由**该条线所在小节起点**的生效拍号决定长度
//!   （`4·PPQ·分子/分母`，与 [`crate::session::SessionRuntimeState::ticks_per_bar`] 同源）。
//!   无 `time_signature_map` 时退化成等距 `i × bar_length`，与改前逐位一致。
//! - 例：顶层 4/4、`{3840: 3/4}` ⇒ 边界 `[0, 3840, 6720, 9600, 12480, …]`
//!   （0 起 4/4 小节长 3840；3840 起 3/4 小节长 2880）。
//!
//! ## 纯整数、确定性
//!
//! 全程 `u64` 整数 `+ - * /`，无浮点、无 `HashMap`、无分配顺序依赖 ⇒ 跨进程逐位一致
//! （[ARCH-DET-001]）。溢出用 [`u64::saturating_add`] 饱和而⛔ 不回绕。

use std::collections::BTreeMap;

use crate::ids::PPQ;
use crate::project::TimeSignature;
use crate::session::SessionRuntimeState;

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

/// 生成 `count` 条小节边界 tick（含 0，严格递增或相等仅在非法拍号退化时）。
///
/// 第 `i` 条边界 = 前 `i` 条边界各自小节长度之和；每条边界处的拍号由
/// [`time_signature_at_tick`] 在该边界 tick 处求得 ⇒ "拍号切换点恰好落在小节线"时
/// 从该线起用新拍号。
///
/// 非法拍号（模型拒绝）回退到默认 4/4 的长度，⛔ 不 panic、不除零。
/// 溢出用饱和加法 ⇒ 长工程上多条边界可能相等（真实工程到不了 `u64::MAX` tick）。
#[must_use]
pub fn bar_boundaries(
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
    count: usize,
) -> Vec<u64> {
    let fallback = bar_length_ticks(TimeSignature::default()).unwrap_or(4 * PPQ);
    let mut boundaries = Vec::with_capacity(count);
    let mut tick = 0_u64;
    for _ in 0..count {
        boundaries.push(tick);
        let signature = time_signature_at_tick(default, map, tick);
        let length = bar_length_ticks(signature).unwrap_or(fallback).max(1);
        tick = tick.saturating_add(length);
    }
    boundaries
}

/// 给定边界序列，返回 tick 所在的小节（0 基序号）与该小节起点 tick。
///
/// `boundaries` 必须升序（由 [`bar_boundaries`] 保证）。空序列返回 `(0, 0)`；
/// tick 超出最后一条边界时返回最后一条边界（走带可越过标尺末端）。
#[must_use]
pub fn bar_index_and_start(boundaries: &[u64], tick: u64) -> (usize, u64) {
    if boundaries.is_empty() {
        return (0, 0);
    }
    let index = boundaries.partition_point(|&boundary| boundary <= tick);
    let bar = index.saturating_sub(1);
    (bar, boundaries[bar])
}

/// tick → 时间码文本（`BBB.BB.TTT` = 小节.拍.拍内 tick，1 起 / 0 起，与
/// `yeban-app::bridge::timecode_for_ticks` 一致）。
///
/// 小节序号与拍长都来自拍号图（`bar_index_and_start` ＋ 该小节起点的生效拍号），
/// ⛔ 不按写死的 4/4 外推。非法拍号（模型拒绝）如实退回 `tick N`。
#[must_use]
pub fn timecode_at(
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
    boundaries: &[u64],
    tick: u64,
) -> String {
    let (bar_index, bar_start) = bar_index_and_start(boundaries, tick);
    let signature = time_signature_at_tick(default, map, bar_start);
    let Some(ticks_per_bar) = bar_length_ticks(signature) else {
        return format!("tick {tick}");
    };
    let denominator = u64::from(signature.denominator.max(1));
    let ticks_per_beat = (4 * PPQ / denominator).max(1);
    debug_assert!(ticks_per_bar >= ticks_per_beat);
    let offset = tick.saturating_sub(bar_start);
    let beat = offset / ticks_per_beat + 1;
    let in_beat = offset % ticks_per_beat;
    format!("{:03}.{:02}.{:03}", bar_index + 1, beat, in_beat)
}

/// **严格大于** `position` 的下一个小节边界（单一拍号、无 `time_signature_map` 的 O(1) 版）。
///
/// 保留旧 `yeban-engine::transport::next_bar_tick` 的逐位语义（含退化输入回退到一拍）：
/// 唯一实现搬到这里，实时侧只做薄委托，⛔ 不留第二份公式。
#[must_use]
pub fn next_bar_tick_single(position: u64, time_signature: TimeSignature) -> u64 {
    let ticks_per_bar = bar_length_ticks(time_signature).unwrap_or(PPQ).max(PPQ);
    (position / ticks_per_bar + 1) * ticks_per_bar
}

/// **严格大于** `position` 的下一个小节边界（拍号图逐段解析版、零分配）。
///
/// 从 tick 0 逐小节推进，每小节用其起点的生效拍号定长度；拍号切换点若落在小节内，
/// 下一条边界按新拍号重算。`position` 恰在边界上时取**再下一条**（严格大于）。
/// 带上限防御：推进 `position/PPQ + 64` 个小节仍未越过时，回退为 `position + PPQ`
/// （真实工程到不了；⛔ 不静默死循环）。
#[must_use]
pub fn next_bar_tick_in_map(
    position: u64,
    default: TimeSignature,
    map: &BTreeMap<u64, TimeSignature>,
) -> u64 {
    let max_bars = position / PPQ + 64;
    let mut tick = 0_u64;
    for _ in 0..max_bars {
        let signature = time_signature_at_tick(default, map, tick);
        let ticks_per_bar = bar_length_ticks(signature).unwrap_or(PPQ).max(PPQ);
        let next = tick.saturating_add(ticks_per_bar);
        if next > position {
            return next;
        }
        tick = next;
    }
    position.saturating_add(PPQ)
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
}
