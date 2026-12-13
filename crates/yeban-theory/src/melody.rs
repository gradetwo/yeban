//! 旋律生成 (melody line)：把**和声骨架 + 节奏网格**落成一条确定性的单声部旋律。

use crate::derive_index;
use crate::error::TheoryError;
use crate::genre::GenreRule;
use crate::pitch::PitchClass;
use crate::progression::{ChordSpan, Meter};
use crate::rhythm::MetricGrid;
use crate::scale::Scale;

/// 默认音域下界：`C3`（MIDI 48）。
pub const MELODY_LOWER_BOUND: u8 = 48;

/// 默认音域上界：`C6`（MIDI 84）。
pub const MELODY_UPPER_BOUND: u8 = 84;

/// 默认跳进上界：12 个半音（与 [`crate::voice_leading`] 的单声部硬约束同值）。
pub const MELODY_MAX_LEAP: u8 = 12;

/// 强拍的度量重量门槛：重量 ≥ 本值的 onset 优先取和弦构成音。
pub const CHORD_TONE_WEIGHT_FLOOR: u8 = 1;

/// 音高选择动作的领域分隔盐（ASCII `MELODY`）。
const MELODY_PITCH_SALT: u64 = 0x4D45_4C4F_4459;

/// 旋律的音域与跳进约束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MelodyConstraints {
    /// 允许的最低 MIDI 音高（含）。
    pub lower: u8,
    /// 允许的最高 MIDI 音高（含）。
    pub upper: u8,
    /// 相邻两音允许的最大半音距离；`0` = 只允许同音反复。
    pub max_leap: u8,
}

impl MelodyConstraints {
    /// 默认约束：[`MELODY_LOWER_BOUND`]`..=`[`MELODY_UPPER_BOUND`]、
    pub const DEFAULT: Self = Self {
        lower: MELODY_LOWER_BOUND,
        upper: MELODY_UPPER_BOUND,
        max_leap: MELODY_MAX_LEAP,
    };

    /// 构造并校验一组约束。
    pub const fn new(lower: u8, upper: u8, max_leap: u8) -> Result<Self, TheoryError> {
        if lower > upper {
            return Err(TheoryError::VoiceRangeInvalid { lower, upper });
        }
        if upper > 127 {
            return Err(TheoryError::VoiceRangeOutOfMidi);
        }
        Ok(Self {
            lower,
            upper,
            max_leap,
        })
    }

    /// 校验音域区间：`lower > upper` ⇒ [`TheoryError::VoiceRangeInvalid`]；
    pub const fn validate(self) -> Result<(), TheoryError> {
        if self.lower > self.upper {
            return Err(TheoryError::VoiceRangeInvalid {
                lower: self.lower,
                upper: self.upper,
            });
        }
        if self.upper > 127 {
            return Err(TheoryError::VoiceRangeOutOfMidi);
        }
        Ok(())
    }
}

/// 旋律里的一个音。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MelodyNote {
    /// 起始 tick（等于对应网格 onset 的 tick）。
    pub start_tick: u64,
    /// 持续 tick 数（恒为正；= 下一个 onset 的 tick − 本 onset 的 tick）。
    pub duration_ticks: u64,
    /// MIDI 音高 (0..=127)。
    pub pitch: u8,
    /// 所在小节（0 基）。
    pub bar: u32,
    /// 小节内的格点下标（0 基，与 [`crate::rhythm::GridHit::cell`] 同值）。
    pub cell: u32,
    /// 该 onset 的度量重量（与 [`crate::rhythm::GridHit::weight`] 同值）。
    pub weight: u8,
    /// 该音是否同时是所在和声区段的构成音（且属于本音阶）。
    pub chord_tone: bool,
}

impl MelodyNote {
    /// 结束 tick（开区间）。
    #[must_use]
    pub const fn end_tick(&self) -> u64 {
        self.start_tick + self.duration_ticks
    }
}

/// 一条单声部旋律线。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Melody {
    key: Scale,
    meter: Meter,
    bars: u32,
    onsets_per_bar: u32,
    permille: Option<u16>,
    seed: u64,
    constraints: MelodyConstraints,
    notes: Vec<MelodyNote>,
}

impl Melody {
    /// 全部音，按 `start_tick` 严格升序。
    #[must_use]
    pub fn notes(&self) -> &[MelodyNote] {
        &self.notes
    }

    /// 音数（恒等于网格的 onset 数）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.notes.len()
    }

    /// 音数为 0（即调用方请求了 `onsets_per_bar == 0`）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// 旋律所用的音阶。
    #[must_use]
    pub const fn key(&self) -> Scale {
        self.key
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

    /// 每小节的音数（= 网格的 onset 数）。
    #[must_use]
    pub const fn onsets_per_bar(&self) -> u32 {
        self.onsets_per_bar
    }

    /// 应用在网格上的摇摆千分比；`None` = 平直。
    #[must_use]
    pub const fn swing_permille(&self) -> Option<u16> {
        self.permille
    }

    /// 生成时使用的种子。
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// 生成时使用的约束。
    #[must_use]
    pub const fn constraints(&self) -> MelodyConstraints {
        self.constraints
    }

    /// 覆盖的总 tick 数（恒等于 `bars × ticks_per_bar`）。
    #[must_use]
    pub const fn total_ticks(&self) -> u64 {
        self.meter.ticks_per_bar() * self.bars as u64
    }

    /// 第 `bar` 小节的音切片；`bar >= bars` 时返回空切片。
    #[must_use]
    pub fn notes_in_bar(&self, bar: u32) -> &[MelodyNote] {
        if bar >= self.bars {
            return &[];
        }
        let width = self.onsets_per_bar as usize;
        let start = bar as usize * width;
        &self.notes[start..start + width]
    }
}

/// 在既有和声骨架上、按既有网格生成一条确定性旋律。
pub fn melody_over_chords(
    key: &Scale,
    spans: &[ChordSpan],
    grid: &MetricGrid,
    constraints: MelodyConstraints,
    seed: u64,
) -> Result<Melody, TheoryError> {
    constraints.validate()?;
    if spans.is_empty() {
        return Err(TheoryError::EmptyProgression);
    }

    let mut scale_mask = [false; 12];
    for pc in key.pitch_classes() {
        scale_mask[pc.semitones() as usize] = true;
    }

    let mut scale_candidates = [0u8; 128];
    let mut scale_count = 0usize;
    for pitch in constraints.lower..=constraints.upper {
        if scale_mask[(pitch % 12) as usize] {
            scale_candidates[scale_count] = pitch;
            scale_count += 1;
        }
    }
    let scale_slice = &scale_candidates[..scale_count];

    let spans_monotonic = spans
        .windows(2)
        .all(|w| w[0].start_tick <= w[0].end_tick() && w[0].end_tick() <= w[1].start_tick);
    let mut span_cursor = 0usize;
    let mut cached_span: Option<usize> = None;
    let mut chord_mask = [false; 12];
    let mut chord_candidates = [0u8; 128];
    let mut chord_count = 0usize;

    let total_ticks = grid.total_ticks();
    let hits = grid.hits();
    let mut notes = Vec::with_capacity(hits.len());
    let mut previous: Option<u8> = None;

    for (index, hit) in hits.iter().enumerate() {
        let active_span = if spans_monotonic {
            while span_cursor < spans.len() && spans[span_cursor].end_tick() <= hit.tick {
                span_cursor += 1;
            }
            if span_cursor < spans.len()
                && spans[span_cursor].start_tick <= hit.tick
                && hit.tick < spans[span_cursor].end_tick()
            {
                Some(span_cursor)
            } else {
                None
            }
        } else {
            spans
                .iter()
                .position(|span| span.start_tick <= hit.tick && hit.tick < span.end_tick())
        };

        if active_span != cached_span {
            cached_span = active_span;
            chord_mask = [false; 12];
            chord_count = 0;
            if let Some(s_idx) = active_span {
                for pc in spans[s_idx].chord.pitch_classes() {
                    let slot = pc.semitones() as usize;
                    if scale_mask[slot] {
                        chord_mask[slot] = true;
                    }
                }
                for &pitch in scale_slice {
                    if chord_mask[(pitch % 12) as usize] {
                        chord_candidates[chord_count] = pitch;
                        chord_count += 1;
                    }
                }
            }
        }

        let salt = MELODY_PITCH_SALT.wrapping_add(index as u64);
        let preferred: &[u8] = if hit.weight >= CHORD_TONE_WEIGHT_FLOOR {
            &chord_candidates[..chord_count]
        } else {
            &[]
        };
        let pitch = pick_within_leap(preferred, previous, constraints.max_leap, seed, salt)
            .or_else(|| pick_within_leap(scale_slice, previous, constraints.max_leap, seed, salt))
            .ok_or(TheoryError::NoFeasibleVoicing)?;
        previous = Some(pitch);
        notes.push(MelodyNote {
            start_tick: hit.tick,
            duration_ticks: hits.get(index + 1).map_or(total_ticks, |next| next.tick) - hit.tick,
            pitch,
            bar: hit.bar,
            cell: hit.cell,
            weight: hit.weight,
            chord_tone: chord_mask[(pitch % 12) as usize],
        });
    }

    Ok(Melody {
        key: *key,
        meter: grid.meter(),
        bars: grid.bars(),
        onsets_per_bar: grid.onsets_per_bar(),
        permille: grid.swing_permille(),
        seed,
        constraints,
        notes,
    })
}

/// 在升序候选里按二分定位满足跳进上界的连续区间，再用 [`derive_index`] 确定性地取一个。
fn pick_within_leap(
    candidates: &[u8],
    previous: Option<u8>,
    max_leap: u8,
    seed: u64,
    salt: u64,
) -> Option<u8> {
    let slice = match previous {
        None => candidates,
        Some(last) => {
            let min_p = last.saturating_sub(max_leap);
            let max_p = last.saturating_add(max_leap);
            let lo = candidates.partition_point(|&p| p < min_p);
            let hi = lo + candidates[lo..].partition_point(|&p| p <= max_p);
            &candidates[lo..hi]
        }
    };
    if slice.is_empty() {
        return None;
    }
    Some(slice[derive_index(seed, salt, slice.len())])
}

/// 用该流派**登记的**音阶、走向、拍号与摇摆比例生成一条旋律。
pub fn genre_melody(
    genre: &GenreRule,
    tonic: PitchClass,
    bars: u32,
    onsets_per_bar: u32,
    seed: u64,
) -> Result<Melody, TheoryError> {
    genre_melody_with(
        genre,
        tonic,
        bars,
        onsets_per_bar,
        MelodyConstraints::DEFAULT,
        seed,
    )
}

/// 同 [`genre_melody`]，但由调用方给出音域与跳进约束。
pub fn genre_melody_with(
    genre: &GenreRule,
    tonic: PitchClass,
    bars: u32,
    onsets_per_bar: u32,
    constraints: MelodyConstraints,
    seed: u64,
) -> Result<Melody, TheoryError> {
    let key = genre.primary_scale(tonic)?;
    let spans = genre.sketch(tonic, bars)?;
    let grid = genre.rhythm_grid(bars, onsets_per_bar)?;
    melody_over_chords(&key, &spans, &grid, constraints, seed)
}

/// 同 [`genre_melody`]，但按种子在**该流派登记的音阶与走向**里选一版。
pub fn genre_melody_for(
    genre: &GenreRule,
    tonic: PitchClass,
    bars: u32,
    onsets_per_bar: u32,
    seed: u64,
) -> Result<Melody, TheoryError> {
    genre_melody_for_with(
        genre,
        tonic,
        bars,
        onsets_per_bar,
        MelodyConstraints::DEFAULT,
        seed,
    )
}

/// 同 [`genre_melody_with`]，但和声与音阶由 `seed` 从该流派**已登记的**数据里选。
pub fn genre_melody_for_with(
    genre: &GenreRule,
    tonic: PitchClass,
    bars: u32,
    onsets_per_bar: u32,
    constraints: MelodyConstraints,
    seed: u64,
) -> Result<Melody, TheoryError> {
    let key = genre.scale_for(tonic, seed)?;
    let spans = genre.sketch_for(tonic, bars, seed)?;
    let grid = genre.rhythm_grid(bars, onsets_per_bar)?;
    melody_over_chords(&key, &spans, &grid, constraints, seed)
}
