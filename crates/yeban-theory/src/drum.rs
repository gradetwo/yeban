//! 鼓组型 (drum pattern)：把**已经存在的** [`MetricGrid`] 读成一份确定性的鼓点网格。

use crate::error::TheoryError;
use crate::progression::Meter;
use crate::rhythm::{
    BeatGrouping, GridHit, MetricGrid, STRONG_BEAT_WEIGHT, WeightedGrid, cells_per_bar,
    felt_beats_per_bar, metric_weight_grouped, metric_weight_in,
};

/// 本模块分派的鼓件种数。
pub const DRUM_VOICE_COUNT: usize = 4;

/// 一个鼓件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DrumVoice {
    /// 底鼓（大鼓）：组起点。
    Kick,
    /// 军鼓：反拍拍位。
    Snare,
    /// 踩镲：每一个 onset。
    HiHat,
    /// 吊镲：强位上的组起点（叠加在底鼓之上）。
    Ride,
}

impl DrumVoice {
    /// 全部鼓件，按"同一 tick 内的固定鼓件序"排列。
    pub const ALL: [Self; DRUM_VOICE_COUNT] = [Self::Kick, Self::Snare, Self::HiHat, Self::Ride];

    /// 该鼓件在 [`DrumVoice::ALL`] 里的下标（`0..DRUM_VOICE_COUNT`）。
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Kick => 0,
            Self::Snare => 1,
            Self::HiHat => 2,
            Self::Ride => 3,
        }
    }

    /// 稳定的英文名（ASCII 小写）；用于日志与错误文本，不参与判定。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Kick => "kick",
            Self::Snare => "snare",
            Self::HiHat => "hihat",
            Self::Ride => "ride",
        }
    }

    /// 逐帧可播的通用 MIDI 打击乐音高（GM 通道 10 的键号）。
    #[must_use]
    pub const fn gm_key(self) -> u8 {
        match self {
            Self::Kick => 36,
            Self::Snare => 38,
            Self::HiHat => 42,
            Self::Ride => 51,
        }
    }
}

/// 底鼓落点口径：**调用方声明的选择**，由 [`crate::genre::GenreRule`] 的
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DrumStyle {
    /// 度量口径（缺省，也是全部未登记流派的取值）：底鼓落在**组起点**上。
    Metric,
    /// 四踩底鼓：底鼓落在**每一个拍的起点**上（不要求该拍是组起点）。
    FourOnTheFloor,
}

impl DrumStyle {
    /// 全部口径，按声明顺序排列。
    pub const ALL: [Self; 2] = [Self::Metric, Self::FourOnTheFloor];

    /// 稳定的英文名（ASCII 小写）；用于审计直方图与错误文本，不参与判定。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Metric => "metric",
            Self::FourOnTheFloor => "four-on-the-floor",
        }
    }

    /// 这一格（已知落在**拍的起点**上）是否落底鼓。
    #[must_use]
    pub const fn strikes_kick(self, is_group_start: bool) -> bool {
        match self {
            Self::Metric => is_group_start,
            Self::FourOnTheFloor => true,
        }
    }
}

/// 鼓组型里的一个击点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DrumHit {
    /// 被击的鼓件。
    pub voice: DrumVoice,
    /// 绝对 tick（逐位取自网格 onset，含摇摆位移）。
    pub tick: u64,
    /// 所在小节（0 基）。
    pub bar: u32,
    /// 小节内的格点下标（0 基）。
    pub cell: u32,
    /// 拍序号（0 基，`felt_beats_per_bar` 口径）。
    pub beat: u8,
    /// 该格点的度量重量（逐位取自网格 onset）。
    pub weight: u8,
    /// 该格点是否在强位上（`weight >= STRONG_BEAT_WEIGHT`）。
    pub accent: bool,
}

/// 反拍（军鼓）位置：拍序号 `1..=拍数`，第 0 基。
pub type Backbeat = u8;

/// 缺省反拍位置：拍数为偶数取中点，为奇数取中间的拍。
#[must_use]
pub const fn default_backbeat(meter: Meter) -> Backbeat {
    let beats = felt_beats_per_bar(meter) as u32;
    if beats <= 1 {
        return 1;
    }
    if beats.is_multiple_of(2) {
        (beats / 2) as u8
    } else {
        (beats / 2 + 1) as u8
    }
}

/// 拍号**自身**的度量层级判定的"这一格是不是组的起点"。
#[must_use]
pub const fn is_meter_group_start(meter: Meter, cell: u32, cells_per_beat: u64) -> bool {
    if cells_per_beat == 0 {
        return false;
    }
    let Some(cells) = cells_per_bar(meter) else {
        return false;
    };
    if cell as u64 >= cells {
        return false;
    }
    if !(cell as u64).is_multiple_of(cells_per_beat) {
        return false;
    }
    metric_weight_in(meter, cell) >= STRONG_BEAT_WEIGHT
}

/// 鼓组型：对某一份 [`MetricGrid`] 的鼓件分派结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrumPattern {
    grid: MetricGrid,
    hits: Vec<DrumHit>,
}

impl DrumPattern {
    /// 全部击点，按 `(tick, 鼓件序)` 严格升序。
    #[must_use]
    pub fn hits(&self) -> &[DrumHit] {
        &self.hits
    }

    /// 击点总数（`0` 表示网格一个 onset 都没有）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.hits.len()
    }

    /// 击点总数为 0。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    /// 该鼓件的击点个数（不分配、不加锁、不做 I/O）。
    #[must_use]
    pub fn hit_count(&self, voice: DrumVoice) -> usize {
        self.hits.iter().filter(|hit| hit.voice == voice).count()
    }

    /// 它读的那份网格（只读借用）。
    #[must_use]
    pub const fn grid(&self) -> &MetricGrid {
        &self.grid
    }

    /// 拍号（转发网格）。
    #[must_use]
    pub const fn meter(&self) -> Meter {
        self.grid.meter()
    }

    /// 小节数（转发网格）。
    #[must_use]
    pub const fn bars(&self) -> u32 {
        self.grid.bars()
    }

    /// 每小节的 onset 数（转发网格）。
    #[must_use]
    pub const fn onsets_per_bar(&self) -> u32 {
        self.grid.onsets_per_bar()
    }

    /// 每小节 tick 数（转发网格）。
    #[must_use]
    pub const fn ticks_per_bar(&self) -> u64 {
        self.grid.ticks_per_bar()
    }

    /// 覆盖的总 tick 数（恒等于网格的 `total_ticks`）。
    #[must_use]
    pub const fn total_ticks(&self) -> u64 {
        self.grid.total_ticks()
    }

    /// 第 `bar` 小节的击点切片；`bar >= bars` 时返回空切片。
    #[must_use]
    pub fn hits_in_bar(&self, bar: u32) -> &[DrumHit] {
        if bar >= self.grid.bars() {
            return &[];
        }
        let start = self.hits.partition_point(|hit| hit.bar < bar);
        let end = self.hits.partition_point(|hit| hit.bar <= bar);
        &self.hits[start..end]
    }
}

/// 平直鼓组型：`permille == None` 的 [`swung_drum_pattern`]。
pub fn drum_pattern(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    grouping: Option<BeatGrouping<'_>>,
    backbeat: Backbeat,
) -> Result<Option<DrumPattern>, TheoryError> {
    styled_drum_pattern(
        meter,
        bars,
        onsets_per_bar,
        grouping,
        backbeat,
        DrumStyle::Metric,
    )
}

/// 平直鼓组型，底鼓落点由调用方声明的 [`DrumStyle`] 给出。
pub fn styled_drum_pattern(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    grouping: Option<BeatGrouping<'_>>,
    backbeat: Backbeat,
    style: DrumStyle,
) -> Result<Option<DrumPattern>, TheoryError> {
    swung_styled_drum_pattern(meter, bars, onsets_per_bar, None, grouping, backbeat, style)
}

/// 摇摆鼓组型：先按 `grouping` 造网格（缺省走拍号口径），再把 onset 分派到鼓件。
pub fn swung_drum_pattern(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    grouping: Option<BeatGrouping<'_>>,
    backbeat: Backbeat,
) -> Result<Option<DrumPattern>, TheoryError> {
    swung_styled_drum_pattern(
        meter,
        bars,
        onsets_per_bar,
        permille,
        grouping,
        backbeat,
        DrumStyle::Metric,
    )
}

/// 摇摆鼓组型，底鼓落点由调用方声明的 [`DrumStyle`] 给出。
pub fn swung_styled_drum_pattern(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    grouping: Option<BeatGrouping<'_>>,
    backbeat: Backbeat,
    style: DrumStyle,
) -> Result<Option<DrumPattern>, TheoryError> {
    match grouping {
        None => {
            let cells_per_beat = cells_per_beat_of(&meter);
            place_voices(
                meter,
                bars,
                onsets_per_bar,
                permille,
                backbeat,
                style,
                |cell| GridReading {
                    weight: metric_weight_in(meter, cell),
                    group_start: is_meter_group_start(meter, cell, cells_per_beat),
                },
            )
        }
        Some(grouping) => place_grouped_voices(
            meter,
            bars,
            onsets_per_bar,
            permille,
            backbeat,
            style,
            grouping,
        ),
    }
}

/// [`swung_styled_drum_pattern`] 的**显式分组**分支。
fn place_grouped_voices(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    backbeat: Backbeat,
    style: DrumStyle,
    grouping: BeatGrouping<'_>,
) -> Result<Option<DrumPattern>, TheoryError> {
    let cells_per_beat = cells_per_beat_of(&meter);
    let grouped_weight = |cell: u32| metric_weight_grouped(meter, cell, grouping);
    let rule = |cell: u32| metric_weight_in(meter, cell).max(grouped_weight(cell));
    place_voices(
        meter,
        bars,
        onsets_per_bar,
        permille,
        backbeat,
        style,
        |cell| GridReading {
            weight: rule(cell),
            group_start: {
                if cells_per_beat == 0 {
                    false
                } else {
                    let offset = u64::from(cell) % cells_per_beat;
                    let beat = u64::from(cell) / cells_per_beat;
                    offset == 0
                        && beat < u64::from(felt_beats_per_bar(meter))
                        && grouping.is_group_start(beat as u8)
                }
            },
        },
    )
}

/// 一格的两个读数：度量重量（[`crate::rhythm::build_weighted_grid`] 选点用）
#[derive(Debug, Clone, Copy)]
struct GridReading {
    /// 这一格的度量重量。
    weight: u8,
    /// 这一格是不是组起点（口径由调用方给出）。
    group_start: bool,
}

/// 每拍的格点数：`cells_per_bar / felt_beats_per_bar`（单位是格）。
fn cells_per_beat_of(meter: &Meter) -> u64 {
    let beats = felt_beats_per_bar(*meter);
    if beats == 0 {
        return 0;
    }
    match cells_per_bar(*meter) {
        Some(cells) => cells / u64::from(beats),
        None => 0,
    }
}

/// 单件鼓件的判定：`(底鼓, 军鼓, 踩镲, 吊镲)`，下标同 [`DrumVoice::ordinal`]。
fn voices_at(
    backbeat: Backbeat,
    beat: u8,
    offset_in_beat: u64,
    kick: bool,
    ride: bool,
) -> [bool; 4] {
    let on_beat_start = offset_in_beat == 0;
    let backbeat_hit = on_beat_start && backbeat != 0 && beat.is_multiple_of(backbeat);
    [kick, backbeat_hit, true, ride]
}

/// 把 `reading` 读出的重量灌进网格，再把 onset 分派到鼓件。
fn place_voices(
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    backbeat: Backbeat,
    style: DrumStyle,
    reading: impl Fn(u32) -> GridReading,
) -> Result<Option<DrumPattern>, TheoryError> {
    let beats = felt_beats_per_bar(meter);
    if backbeat == 0 || backbeat > beats {
        return Ok(None);
    }
    let Some(cells) = cells_per_bar(meter) else {
        return Ok(None);
    };
    let cells_per_beat = cells / u64::from(beats);
    if cells_per_beat == 0 {
        return Ok(None);
    }
    let weighted: WeightedGrid =
        crate::rhythm::build_weighted_grid(meter, bars, onsets_per_bar, permille, |cell| {
            reading(cell).weight
        })?;
    let hits = dispatch(
        weighted.grid(),
        weighted.selected(),
        backbeat,
        cells_per_beat,
        style,
        &reading,
    );
    debug_assert!(
        hits.iter().all(|hit| hit.beat < beats),
        "every hit must land on a felt beat"
    );
    Ok(Some(DrumPattern {
        grid: weighted.grid().clone(),
        hits,
    }))
}

/// 分派本身：`reading(cell).group_start` 给出"这一格是不是组的起点"。
fn dispatch(
    grid: &MetricGrid,
    selected: &[GridHit],
    backbeat: Backbeat,
    cells_per_beat: u64,
    style: DrumStyle,
    reading: impl Fn(u32) -> GridReading,
) -> Vec<DrumHit> {
    debug_assert_eq!(grid.hits(), selected);
    let mut hits = Vec::with_capacity(grid.len());
    for hit in grid.hits() {
        let offset_in_beat = u64::from(hit.cell) % cells_per_beat;
        let beat = (u64::from(hit.cell) / cells_per_beat) as u8;
        let accent = hit.weight >= STRONG_BEAT_WEIGHT;
        let on_beat_start = offset_in_beat == 0;
        let group_start = reading(hit.cell).group_start;
        let flags = voices_at(
            backbeat,
            beat,
            offset_in_beat,
            on_beat_start && style.strikes_kick(group_start),
            on_beat_start && group_start && accent,
        );
        for voice in DrumVoice::ALL {
            if flags[voice.ordinal()] {
                hits.push(DrumHit {
                    voice,
                    tick: hit.tick,
                    bar: hit.bar,
                    cell: hit.cell,
                    beat,
                    weight: hit.weight,
                    accent,
                });
            }
        }
    }
    debug_assert!(
        hits.windows(2)
            .all(|pair| (pair[0].tick, pair[0].voice) < (pair[1].tick, pair[1].voice)),
        "drum hits must be strictly ascending in (tick, voice)"
    );
    debug_assert!(
        hits.windows(2)
            .all(|pair| pair[0].tick != pair[1].tick || pair[0].voice != pair[1].voice),
        "one voice must not hit the same tick twice"
    );
    debug_assert!(
        hits.windows(2).all(|pair| pair[0].bar <= pair[1].bar),
        "hits must stay grouped by bar"
    );
    hits
}
