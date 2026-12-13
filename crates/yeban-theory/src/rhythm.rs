//! 节奏网格 (rhythm grid)：把**流派登记的拍号与摇摆比例**落成具体的小节内 onset 网格。

use crate::error::TheoryError;
use crate::progression::{MIN_DURATION_TICKS, Meter, PPQ};

/// 网格单元的长度：一个 16 分音符 = 240 tick。
pub const GRID_CELL_TICKS: u64 = MIN_DURATION_TICKS;

/// 一个摇摆对的长度：一个八分音符 = 480 tick。
pub const SWING_PAIR_TICKS: u64 = PPQ / 2;

/// 度量重量的上界。小节起点（格点 0）取这个值。
pub const MAX_METRIC_WEIGHT: u8 = 8;

/// 一小节里的格点数。
#[must_use]
pub const fn cells_per_bar(meter: Meter) -> Option<u64> {
    if meter.numerator == 0 || meter.denominator == 0 || !meter.denominator.is_power_of_two() {
        return None;
    }
    Some(meter.ticks_per_bar() / GRID_CELL_TICKS)
}

/// 小节内第 `cell` 个格点的**度量重量**（越大越强），**只看格点下标**。
#[must_use]
pub const fn metric_weight(cell: u32) -> u8 {
    if cell == 0 {
        return MAX_METRIC_WEIGHT;
    }
    let trailing = cell.trailing_zeros();
    if trailing >= MAX_METRIC_WEIGHT as u32 {
        MAX_METRIC_WEIGHT
    } else {
        trailing as u8
    }
}

/// 非首拍的**强拍**重量：简单拍的半小节拍，以及复合拍的每一拍。
pub const STRONG_BEAT_WEIGHT: u8 = 3;

/// 非首拍、非强拍的**普通拍**重量（例如 4/4 的第 4、12 格）。取 2。
pub const BEAT_WEIGHT: u8 = 2;

/// **拍内细分**的重量（例如 4/4 的第 2、6、10、14 格，即八分反拍）。取 1。
pub const OFFBEAT_WEIGHT: u8 = 1;

/// 该拍号是否是**复合拍 (compound meter)**。
#[must_use]
pub const fn is_compound_meter(meter: Meter) -> bool {
    meter.denominator == 8 && meter.numerator > 3 && meter.numerator.is_multiple_of(3)
}

/// 每小节的**拍数**（felt beats）：简单拍取分子，复合拍取分子 / 3。
#[must_use]
pub const fn felt_beats_per_bar(meter: Meter) -> u8 {
    if is_compound_meter(meter) {
        meter.numerator / 3
    } else {
        meter.numerator
    }
}

/// 按**拍号**算出小节内第 `cell` 个格点的度量重量（越大越强）。
#[must_use]
pub const fn metric_weight_in(meter: Meter, cell: u32) -> u8 {
    let Some(cells) = cells_per_bar(meter) else {
        return metric_weight(cell);
    };
    if cell as u64 >= cells {
        return metric_weight(cell);
    }
    let beats = felt_beats_per_bar(meter) as u64;
    let cells_per_beat = cells / beats;
    if cells_per_beat == 0 {
        return metric_weight(cell);
    }
    let beat_index = cell as u64 / cells_per_beat;
    let offset = cell as u64 % cells_per_beat;
    if offset == 0 {
        if beat_index == 0 {
            return MAX_METRIC_WEIGHT;
        }
        if is_compound_meter(meter) {
            return STRONG_BEAT_WEIGHT;
        }
        if beats >= 4 && beats.is_multiple_of(2) && beat_index == beats / 2 {
            return STRONG_BEAT_WEIGHT;
        }
        BEAT_WEIGHT
    } else if offset.is_multiple_of(2) {
        OFFBEAT_WEIGHT
    } else {
        0
    }
}

/// **加性拍分组**：把一小节的**拍**切成若干**组**，每组若干拍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeatGrouping<'a> {
    groups: &'a [u8],
    beats: u8,
}

impl<'a> BeatGrouping<'a> {
    /// 为 `meter` 构造一条覆盖它全部拍的分组；不合法时返回 `None`（见类型文档）。
    #[must_use]
    pub fn new(meter: Meter, groups: &'a [u8]) -> Option<Self> {
        let beats = felt_beats_per_bar(meter);
        if beats == 0 || groups.is_empty() || groups.contains(&0) {
            return None;
        }
        let mut total: u32 = 0;
        for &count in groups {
            total += u32::from(count);
            if total > u32::from(beats) {
                return None;
            }
        }
        if total != u32::from(beats) {
            return None;
        }
        Some(Self { groups, beats })
    }

    /// 各组的拍数，与构造时的入参逐位相同。
    #[must_use]
    pub const fn groups(&self) -> &'a [u8] {
        self.groups
    }

    /// 分组覆盖的拍数（构造时恒等于 `felt_beats_per_bar(meter)`）。
    #[must_use]
    pub const fn beats(&self) -> u8 {
        self.beats
    }

    /// 组数。
    #[must_use]
    pub const fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// 第 `beat` 拍（0 基）是否落在某一组的**起点**上。
    #[must_use]
    pub const fn is_group_start(&self, beat: u8) -> bool {
        let mut boundary: u16 = 0;
        let mut index = 0usize;
        while index < self.groups.len() {
            if beat as u16 == boundary {
                return true;
            }
            boundary += self.groups[index] as u16;
            index += 1;
        }
        false
    }
}

/// 按**拍分组**算小节内第 `cell` 个格点的度量重量（越大越强）。
#[must_use]
pub const fn metric_weight_grouped(meter: Meter, cell: u32, grouping: BeatGrouping<'_>) -> u8 {
    if grouping.beats() != felt_beats_per_bar(meter) {
        return metric_weight_in(meter, cell);
    }
    let Some(cells) = cells_per_bar(meter) else {
        return metric_weight_in(meter, cell);
    };
    if cell as u64 >= cells {
        return metric_weight_in(meter, cell);
    }
    let beats = felt_beats_per_bar(meter) as u64;
    let cells_per_beat = cells / beats;
    if cells_per_beat == 0 {
        return metric_weight_in(meter, cell);
    }
    let beat_index = cell as u64 / cells_per_beat;
    let offset = cell as u64 % cells_per_beat;
    if offset == 0 {
        if beat_index == 0 {
            return MAX_METRIC_WEIGHT;
        }
        if grouping.is_group_start(beat_index as u8) {
            return STRONG_BEAT_WEIGHT;
        }
        return BEAT_WEIGHT;
    }
    if offset.is_multiple_of(2) {
        OFFBEAT_WEIGHT
    } else {
        0
    }
}

/// 网格里的一个 onset。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GridHit {
    /// 绝对 tick（已应用摇摆位移；平直时等于格点 tick）。
    pub tick: u64,
    /// 所在小节（0 基）。
    pub bar: u32,
    /// 小节内的格点下标（0 基）。
    pub cell: u32,
    /// 该格点的度量重量：拍号口径见 [`metric_weight_in`]，加性分组口径见
    pub weight: u8,
}

/// 一个拍号在若干小节上的 onset 网格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricGrid {
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    hits: Vec<GridHit>,
}

impl MetricGrid {
    /// 全部 onset，按 `tick` 严格升序。
    #[must_use]
    pub fn hits(&self) -> &[GridHit] {
        &self.hits
    }

    /// onset 总数（恒等于 `bars × onsets_per_bar`）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.hits.len()
    }

    /// onset 总数为 0（即调用方请求了 `onsets_per_bar == 0`）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    /// 拍号。
    #[must_use]
    pub const fn meter(&self) -> Meter {
        self.meter
    }

    /// 小节数。
    #[must_use]
    pub const fn bars(&self) -> u32 {
        self.bars
    }

    /// 每小节的 onset 数。
    #[must_use]
    pub const fn onsets_per_bar(&self) -> u32 {
        self.onsets_per_bar
    }

    /// 应用的摇摆千分比；`None` = 平直。
    #[must_use]
    pub const fn swing_permille(&self) -> Option<u16> {
        self.permille
    }

    /// 每小节 tick 数。
    #[must_use]
    pub const fn ticks_per_bar(&self) -> u64 {
        self.meter.ticks_per_bar()
    }

    /// 覆盖的总 tick 数（恒等于 `bars × ticks_per_bar`）。
    #[must_use]
    pub const fn total_ticks(&self) -> u64 {
        self.ticks_per_bar() * self.bars as u64
    }

    /// 第 `bar` 小节的 onset 切片；`bar >= bars` 时返回空切片。
    #[must_use]
    pub fn hits_in_bar(&self, bar: u32) -> &[GridHit] {
        if bar >= self.bars {
            return &[];
        }
        let width = self.onsets_per_bar as usize;
        let start = bar as usize * width;
        &self.hits[start..start + width]
    }
}

/// 平直网格：`onsets_per_bar` 个 onset/小节，不应用摇摆。
pub fn metric_grid(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
) -> Result<MetricGrid, TheoryError> {
    swung_metric_grid(meter, bars, onsets_per_bar, None)
}

/// 摇摆网格：与 [`metric_grid`] 同语义，另外把每个摇摆对的后半格点推移。
pub fn swung_metric_grid(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
) -> Result<MetricGrid, TheoryError> {
    Ok(
        build_weighted_grid(meter, bars, onsets_per_bar, permille, |cell| {
            metric_weight_in(meter, cell)
        })?
        .grid,
    )
}

/// 平直的**加性分组**网格：`permille == None` 的 [`grouped_swung_metric_grid`]。
pub fn grouped_metric_grid(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    grouping: BeatGrouping<'_>,
) -> Result<MetricGrid, TheoryError> {
    grouped_swung_metric_grid(meter, bars, onsets_per_bar, None, grouping)
}

/// 加性分组网格：与 [`swung_metric_grid`] 同语义，但选点的重量读
pub fn grouped_swung_metric_grid(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    grouping: BeatGrouping<'_>,
) -> Result<MetricGrid, TheoryError> {
    Ok(
        build_weighted_grid(meter, bars, onsets_per_bar, permille, |cell| {
            metric_weight_grouped(meter, cell, grouping)
        })?
        .grid,
    )
}

/// 一份**带重量表**的网格：造好的 `MetricGrid` 加上逐 onset 的一手读数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WeightedGrid {
    grid: MetricGrid,
}

impl WeightedGrid {
    /// 造好的网格。
    pub(crate) fn grid(&self) -> &MetricGrid {
        &self.grid
    }

    /// 逐 onset 的重量表，与 [`MetricGrid::hits`] **逐位相同**。
    pub(crate) fn selected(&self) -> &[GridHit] {
        self.grid.hits()
    }
}

/// 网格构造的公共骨架：`weight_of` 给出每个格点的度量重量。
pub(crate) fn build_weighted_grid(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    weight_of: impl Fn(u32) -> u8,
) -> Result<WeightedGrid, TheoryError> {
    if bars == 0 {
        return Err(TheoryError::ZeroBars);
    }
    Meter::new(meter.numerator, meter.denominator)?;
    if let Some(p) = permille {
        crate::swing::validate_swing_permille(p)?;
    }
    let cells = cells_per_bar(meter).ok_or(TheoryError::ZeroBars)?;
    let slots = usize::try_from(cells).unwrap_or(usize::MAX);
    let wanted = onsets_per_bar as usize;
    if wanted > slots {
        return Err(TheoryError::ProgressionTooDense {
            degrees: wanted,
            slots,
        });
    }

    let mut scored: Vec<(u32, u8)> = (0..cells as u32)
        .map(|cell| (cell, weight_of(cell)))
        .collect();
    scored.sort_unstable_by_key(|&(cell, weight)| (core::cmp::Reverse(weight), cell));
    scored.truncate(wanted);
    scored.sort_unstable_by_key(|&(cell, _)| cell);

    let bar_ticks = meter.ticks_per_bar();

    let second_slot = match permille {
        None => None,
        Some(p) => Some(
            crate::swing::swung_pair_span(SWING_PAIR_TICKS, p)?
                .first
                .min(SWING_PAIR_TICKS - 1),
        ),
    };

    // 单小节模板仅计算一次，后续各小节直接平移 `bar_start`。
    let bar_pattern: Vec<(u64, u32, u8)> = scored
        .into_iter()
        .map(|(cell, weight)| {
            let local = u64::from(cell) * GRID_CELL_TICKS;
            let local_tick = match second_slot {
                None => local,
                Some(slot) => {
                    let pair_start = local - local % SWING_PAIR_TICKS;
                    if local == pair_start {
                        local
                    } else {
                        pair_start + slot
                    }
                }
            };
            (local_tick, cell, weight)
        })
        .collect();

    let mut hits = Vec::with_capacity(bars as usize * wanted);
    for bar in 0..bars {
        let bar_start = bar as u64 * bar_ticks;
        for &(local_tick, cell, weight) in &bar_pattern {
            hits.push(GridHit {
                tick: bar_start + local_tick,
                bar,
                cell,
                weight,
            });
        }
    }
    debug_assert!(
        hits.windows(2).all(|pair| pair[0].tick < pair[1].tick),
        "grid onsets must be strictly ascending: meter={meter:?} bars={bars} onsets={onsets_per_bar} permille={permille:?} offenders={:?}",
        hits.windows(2)
            .filter(|pair| pair[0].tick >= pair[1].tick)
            .collect::<Vec<_>>()
    );
    Ok(WeightedGrid {
        grid: MetricGrid {
            meter,
            bars,
            onsets_per_bar,
            permille,
            hits,
        },
    })
}
