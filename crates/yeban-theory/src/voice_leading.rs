//! 声部连接 (Voice Leading)。

use crate::error::TheoryError;
use crate::pitch::Pitch;
use crate::progression::ChordSpan;

/// 束搜索宽度。固定值，保证同输入同输出。
pub const SEARCH_BEAM: usize = 24;

/// 单个声部的音域（含端点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceRange {
    /// 下界（含）。
    pub lower: Pitch,
    /// 上界（含）。
    pub upper: Pitch,
}

impl VoiceRange {
    /// 构造音域。
    pub const fn new(lower: Pitch, upper: Pitch) -> Result<Self, TheoryError> {
        if lower.value() > upper.value() {
            return Err(TheoryError::VoiceRangeInvalid {
                lower: lower.value(),
                upper: upper.value(),
            });
        }
        Ok(Self { lower, upper })
    }

    /// 该音域内的音高个数。
    #[must_use]
    pub const fn width(&self) -> u8 {
        self.upper.value() - self.lower.value() + 1
    }
}

/// 声部连接的配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoicingConstraints {
    /// 每个声部的音域（长度即声部数）。
    pub ranges: &'static [VoiceRange],
    /// 相邻和弦之间任一单声部允许的最大跳进（半音）。
    pub max_voice_jump: i16,
    /// 允许的总移动量上界（软约束，用于报告"未达标"而不是直接失败）。
    pub max_total_movement: i16,
}

impl VoicingConstraints {
    /// 默认的 3 声部音域（低/中/高各两个八度），跳进上界一个八度。
    pub const THREE_VOICES: Self = Self {
        ranges: &DEFAULT_THREE_VOICES,
        max_voice_jump: 12,
        max_total_movement: 24,
    };

    /// 默认的 4 声部音域（SATB 近似的纯音高区间）。
    pub const FOUR_VOICES: Self = Self {
        ranges: &DEFAULT_FOUR_VOICES,
        max_voice_jump: 12,
        max_total_movement: 32,
    };

    /// 声部数。
    #[must_use]
    pub const fn voice_count(&self) -> usize {
        self.ranges.len()
    }
}

/// 默认 3 声部音域：低音 C3–C5、中音 C4–C6、高音 C5–C7。
const DEFAULT_THREE_VOICES: [VoiceRange; 3] = [
    VoiceRange {
        lower: Pitch::C3,
        upper: Pitch::C5,
    },
    VoiceRange {
        lower: Pitch::C4,
        upper: Pitch::C6,
    },
    VoiceRange {
        lower: Pitch::C5,
        upper: Pitch::C7,
    },
];

/// 默认 4 声部音域：C2–C4 / C3–C5 / C5–C7 / C6–C8。
const DEFAULT_FOUR_VOICES: [VoiceRange; 4] = [
    VoiceRange {
        lower: Pitch::C2,
        upper: Pitch::C4,
    },
    VoiceRange {
        lower: Pitch::C3,
        upper: Pitch::C5,
    },
    VoiceRange {
        lower: Pitch::C5,
        upper: Pitch::C7,
    },
    VoiceRange {
        lower: Pitch::C6,
        upper: Pitch::C8,
    },
];

/// 单个候选声位。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Voicing {
    voices: Vec<Pitch>,
}

impl Voicing {
    /// 声部总跨度，用于在总移动量相同时偏好紧凑排列。
    fn spread(&self) -> i32 {
        match (self.voices.first(), self.voices.last()) {
            (Some(low), Some(high)) => i32::from(high.value() - low.value()),
            _ => 0,
        }
    }
}

/// 枚举某个和弦在给定音域下的**全部**候选声位。
fn candidate_voicings(chord: &[Pitch], ranges: &[VoiceRange]) -> Result<Vec<Voicing>, TheoryError> {
    if ranges.is_empty() || ranges.len() < 2 {
        return Err(TheoryError::TooFewVoices {
            count: ranges.len(),
        });
    }
    let mut tones: Vec<u8> = chord.iter().map(|p| p.value()).collect();
    tones.sort_unstable();
    tones.dedup();
    if tones.len() < ranges.len() {
        return Err(TheoryError::TooManyVoices {
            count: ranges.len(),
        });
    }
    let mut results: Vec<Voicing> = Vec::new();
    let mut current = vec![0u8; ranges.len()];
    recurse(0, &mut current, &tones, ranges, &mut results);
    results.sort();
    results.dedup();
    if results.is_empty() {
        return Err(TheoryError::NoFeasibleVoicing);
    }
    Ok(results)
}

/// 逐声部枚举：第 `index` 个声部在自己的音域里取一个比前一个声部更高的和弦音。
fn recurse(
    index: usize,
    current: &mut [u8],
    tones: &[u8],
    ranges: &[VoiceRange],
    results: &mut Vec<Voicing>,
) {
    if index == ranges.len() {
        let voices = current
            .iter()
            .filter_map(|&value| Pitch::new(i32::from(value)).ok())
            .collect();
        results.push(Voicing { voices });
        return;
    }
    let range = ranges[index];
    let floor = if index == 0 {
        range.lower.value()
    } else {
        current[index - 1].saturating_add(1)
    };
    let start = floor.max(range.lower.value());
    let end = range.upper.value();
    if start > end {
        return;
    }
    for value in start..=end {
        if tones.binary_search(&value).is_ok() {
            current[index] = value;
            recurse(index + 1, current, tones, ranges, results);
        }
    }
}

/// 一次声部连接的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceLeadingResult {
    /// 每个和弦对应的声位（外层按和弦顺序，内层按声部由低到高）。
    pub voicings: Vec<Vec<Pitch>>,
    /// 相邻和弦之间每个声部的移动量（绝对值，半音）；长度 = `voicings.len() - 1`。
    pub movements: Vec<Vec<u8>>,
    /// 全部移动量之和。
    pub total_movement: u32,
    /// 是否有相邻和弦的**总**移动量超过了
    pub exceeded_total_target: bool,
}

impl VoiceLeadingResult {
    /// 最大单声部跳进（半音）。无相邻和弦时返回 0。
    #[must_use]
    pub fn max_voice_jump(&self) -> u8 {
        self.movements
            .iter()
            .flat_map(|row| row.iter().copied())
            .max()
            .unwrap_or(0)
    }
}

/// 把和弦序列连接成声部。
pub fn realize(
    spans: &[ChordSpan],
    constraints: &VoicingConstraints,
) -> Result<VoiceLeadingResult, TheoryError> {
    if constraints.voice_count() < 2 {
        return Err(TheoryError::TooFewVoices {
            count: constraints.voice_count(),
        });
    }
    let mut layers: Vec<Vec<Voicing>> = Vec::with_capacity(spans.len());
    for span in spans {
        let mut wanted = [false; 12];
        for pitch_class in span.chord.pitch_classes() {
            wanted[usize::from(pitch_class.semitones())] = true;
        }
        let mut tones: Vec<Pitch> = Vec::new();
        for value in 0..=127u8 {
            if wanted[usize::from(value % 12)] {
                tones.push(Pitch::from_raw(value));
            }
        }
        layers.push(candidate_voicings(&tones, constraints.ranges)?);
    }
    if layers.is_empty() {
        return Ok(VoiceLeadingResult {
            voicings: Vec::new(),
            movements: Vec::new(),
            total_movement: 0,
            exceeded_total_target: false,
        });
    }

    let mut beam: Vec<(i64, Voicing, Vec<Voicing>)> = layers[0]
        .iter()
        .map(|voicing| {
            (
                i64::from(voicing.spread()),
                voicing.clone(),
                vec![voicing.clone()],
            )
        })
        .collect();
    beam.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    beam.truncate(SEARCH_BEAM);

    for layer in &layers[1..] {
        let mut next: Vec<(i64, Voicing, Vec<Voicing>)> = Vec::new();
        for (cost, previous, path) in &beam {
            for candidate in layer {
                let movements: Vec<u8> = previous
                    .voices
                    .iter()
                    .zip(candidate.voices.iter())
                    .map(|(from, to)| from.semitone_distance_to(*to).unsigned_abs() as u8)
                    .collect();
                if movements
                    .iter()
                    .any(|&step| i16::from(step) > constraints.max_voice_jump)
                {
                    continue;
                }
                let delta = movements.iter().map(|&step| i64::from(step)).sum::<i64>();
                let new_cost = cost + delta + i64::from(candidate.spread());
                let mut new_path = path.clone();
                new_path.push(candidate.clone());
                next.push((new_cost, candidate.clone(), new_path));
            }
        }
        if next.is_empty() {
            return Err(TheoryError::NoFeasibleVoicing);
        }
        next.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        next.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        next.truncate(SEARCH_BEAM);
        beam = next;
    }

    let (_, _, path) = beam
        .into_iter()
        .next()
        .ok_or(TheoryError::NoFeasibleVoicing)?;
    let voicings: Vec<Vec<Pitch>> = path.into_iter().map(|voicing| voicing.voices).collect();

    let mut movements: Vec<Vec<u8>> = Vec::with_capacity(voicings.len().saturating_sub(1));
    let mut total_movement = 0u32;
    let mut exceeded_total_target = false;
    for pair in voicings.windows(2) {
        let row: Vec<u8> = pair[0]
            .iter()
            .zip(pair[1].iter())
            .map(|(from, to)| from.semitone_distance_to(*to).unsigned_abs() as u8)
            .collect();
        let sum: u32 = row.iter().map(|&step| u32::from(step)).sum();
        if sum > u32::from(constraints.max_total_movement.unsigned_abs()) {
            exceeded_total_target = true;
        }
        total_movement += sum;
        movements.push(row);
    }

    Ok(VoiceLeadingResult {
        voicings,
        movements,
        total_movement,
        exceeded_total_target,
    })
}

/// 便捷入口：默认 3 声部。
pub fn realize_three_voices(spans: &[ChordSpan]) -> Result<VoiceLeadingResult, TheoryError> {
    realize(spans, &VoicingConstraints::THREE_VOICES)
}
