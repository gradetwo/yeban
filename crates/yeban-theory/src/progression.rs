//! 罗马数字级数走向与 960 PPQ 整数展开 [ROAD-M4-003]。

use crate::chord::{Chord, ChordKind, Tonality};
use crate::error::TheoryError;
use crate::scale::{Scale, ScaleKind};

/// 展开结果的最小时间分辨率：一个 16 分音符 = 240 tick。
pub const MIN_DURATION_TICKS: u64 = PPQ / 4;

/// 每四分音符的 tick 数。与源头 `yeban_model::PPQ`（ids.rs，u64）同值；
/// 本 crate 是无 yeban 依赖的叶子 crate，不为一个常量引入依赖，故保留字面量并在此交叉引用。
pub const PPQ: u64 = 960;

/// 节拍（拍号）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Meter {
    /// 每小节拍数。
    pub numerator: u8,
    /// 以几分音符为一拍（4 = 四分音符）。
    pub denominator: u8,
}

impl Meter {
    /// 构造拍号。
    pub const fn new(numerator: u8, denominator: u8) -> Result<Self, TheoryError> {
        if numerator == 0 || denominator == 0 || !denominator.is_power_of_two() {
            return Err(TheoryError::ZeroBars);
        }
        Ok(Self {
            numerator,
            denominator,
        })
    }

    /// 每小节 tick 数（整数）。
    #[must_use]
    pub const fn ticks_per_bar(self) -> u64 {
        if self.denominator == 0 {
            return 0;
        }
        PPQ * 4 * self.numerator as u64 / self.denominator as u64
    }

    /// 常用 4/4。
    pub const COMMON: Self = Self {
        numerator: 4,
        denominator: 4,
    };
    /// 3/4。
    pub const WALTZ: Self = Self {
        numerator: 3,
        denominator: 4,
    };
    /// 6/8。
    pub const COMPOUND_DUPLE: Self = Self {
        numerator: 6,
        denominator: 8,
    };
    /// 2/4。
    pub const MARCH: Self = Self {
        numerator: 2,
        denominator: 4,
    };
    /// 5/4。
    pub const QUINTUPLE: Self = Self {
        numerator: 5,
        denominator: 4,
    };
    /// 7/8。
    pub const SEVEN_EIGHT: Self = Self {
        numerator: 7,
        denominator: 8,
    };
}

/// 罗马数字的三和弦性质。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RomanQuality {
    /// 大三和弦（大写数字）。
    Major,
    /// 小三和弦（小写数字）。
    Minor,
    /// 减三和弦（`°` / `o`）。
    Diminished,
    /// 增三和弦（`+`）。
    Augmented,
    /// 半减七（`ø`）。
    HalfDiminished,
}

impl RomanQuality {
    /// 对应的三和弦种类。
    #[must_use]
    pub const fn triad_kind(self) -> ChordKind {
        match self {
            Self::Major => ChordKind::Major,
            Self::Minor => ChordKind::Minor,
            Self::Diminished => ChordKind::Diminished,
            Self::Augmented => ChordKind::Augmented,
            Self::HalfDiminished => ChordKind::Diminished,
        }
    }

    /// 对应的七和弦种类（`7` 后缀时使用）。
    #[must_use]
    pub const fn seventh_kind(self) -> ChordKind {
        match self {
            Self::Major => ChordKind::Major7,
            Self::Minor => ChordKind::Minor7,
            Self::Diminished => ChordKind::Diminished7,
            Self::Augmented => ChordKind::Dominant7,
            Self::HalfDiminished => ChordKind::HalfDiminished7,
        }
    }
}

/// 一个级数和弦，例如 `V`、`ii7`、`bVII`、`#iv°`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Degree {
    /// 音阶级数 `1..=7`。
    pub degree: u8,
    /// 变音记号半音数（`-1` = `b`，`+1` = `#`）。
    pub accidental: i8,
    /// 罗马数字显式给出的性质。
    pub quality: RomanQuality,
    /// 显式后缀（`None` 表示按调内自然和弦推导）。
    pub suffix: Option<ChordKind>,
}

/// 罗马数字到级数序号的映射表，按级数升序（下标 0 对应 `I`）。
const ROMAN_TABLE: [&str; 7] = ["I", "II", "III", "IV", "V", "VI", "VII"];

/// 解析时用于最长匹配的候选序列（按字符串长度降序）。
const ROMAN_MATCH_ORDER: [&str; 7] = ["VII", "III", "VI", "IV", "II", "V", "I"];

impl Degree {
    /// 构造一个级数（无变音记号、无显式后缀，性质由大小写符号给出）。
    pub const fn new(degree: u8, quality: RomanQuality) -> Result<Self, TheoryError> {
        if degree < 1 || degree > 7 {
            return Err(TheoryError::DegreeNumberOutOfRange);
        }
        Ok(Self {
            degree,
            accidental: 0,
            quality,
            suffix: None,
        })
    }

    /// 从罗马数字文本解析。
    pub fn parse(text: &str) -> Result<Self, TheoryError> {
        let trimmed = text.trim();
        let mut body = trimmed;
        let mut accidental: i32 = 0;
        while let Some(ch) = body.chars().next() {
            match ch {
                'b' | '\u{266d}' => {
                    accidental = accidental.saturating_sub(1);
                    body = &body[ch.len_utf8()..];
                }
                '#' | '\u{266f}' => {
                    accidental = accidental.saturating_add(1);
                    body = &body[ch.len_utf8()..];
                }
                _ => break,
            }
        }
        let accidental = i8::try_from(accidental).map_err(|_| TheoryError::DegreeSymbolUnknown)?;
        let rest: &str = body;
        let rest_upper = rest.to_ascii_uppercase();
        let mut matched: Option<(u8, usize, bool)> = None;
        for symbol in ROMAN_MATCH_ORDER {
            if rest_upper.starts_with(symbol) {
                let degree = match symbol {
                    "VII" => 7u8,
                    "III" => 3,
                    "VI" => 6,
                    "IV" => 4,
                    "II" => 2,
                    "V" => 5,
                    _ => 1,
                };
                let consumed = symbol.len();
                let uppercase = !rest[..consumed].chars().any(|ch| ch.is_ascii_lowercase());
                matched = Some((degree, consumed, uppercase));
                break;
            }
        }
        let Some((degree, consumed, uppercase)) = matched else {
            return Err(TheoryError::DegreeSymbolUnknown);
        };
        let mut quality = if uppercase {
            RomanQuality::Major
        } else {
            RomanQuality::Minor
        };
        let mut suffix_text = &rest[consumed..];
        if let Some(stripped) = suffix_text.strip_prefix('\u{00b0}') {
            quality = RomanQuality::Diminished;
            suffix_text = stripped;
        } else if let Some(stripped) = suffix_text.strip_prefix('o') {
            quality = RomanQuality::Diminished;
            suffix_text = stripped;
        } else if let Some(stripped) = suffix_text.strip_prefix('\u{00f8}') {
            quality = RomanQuality::HalfDiminished;
            suffix_text = stripped;
        } else if let Some(stripped) = suffix_text.strip_prefix('+') {
            quality = RomanQuality::Augmented;
            suffix_text = stripped;
        }
        let suffix = if suffix_text.is_empty() {
            None
        } else {
            Some(ChordKind::from_suffix(suffix_text)?)
        };
        Ok(Self {
            degree,
            accidental,
            quality,
            suffix,
        })
    }

    /// 在给定调上求出具体和弦。
    /// 对布鲁斯六声音阶，`I/III/IV/V/VII` 映射到调内对应功能音级（避开 `b5` 蓝音），
    /// 使 C blues 的 `IV7` 落在 `F7` 而非 `Gb7`（`ISS-MXVLKHU6-2240F1`）；
    /// 其余非七声音阶维持 `degree_pitch_class` 索引以保持 `scale.contains(chord.root)` 契约。
    #[must_use]
    pub fn to_chord(self, key: &Scale) -> Chord {
        let base = self.degree - 1;
        let pc = if key.kind == ScaleKind::Blues {
            match self.degree {
                1 => key.tonic,
                3 => key.tonic.transpose(3),  // bIII (in blues scale)
                4 => key.tonic.transpose(5),  // IV (F in C blues, not Gb)
                5 => key.tonic.transpose(7),  // V
                7 => key.tonic.transpose(10), // bVII
                _ => key.degree_pitch_class(u16::from(base)).unwrap_or(key.tonic),
            }
        } else {
            key.degree_pitch_class(u16::from(base)).unwrap_or(key.tonic)
        };
        let root = if key.kind == ScaleKind::Blues
            && matches!(self.degree, 3 | 7)
            && self.accidental == -1
        {
            // In C blues, bIII / bVII already denote Eb / Bb.
            pc
        } else {
            pc.transpose(i16::from(self.accidental))
        };
        let tonality = if matches!(
            key.kind,
            ScaleKind::NaturalMinor
                | ScaleKind::HarmonicMinor
                | ScaleKind::MelodicMinor
                | ScaleKind::Aeolian
                | ScaleKind::Dorian
                | ScaleKind::Phrygian
        ) {
            Tonality::Minor
        } else if key.kind.prefer_flat(key.tonic) {
            Tonality::FlatMajor
        } else {
            Tonality::SharpMajor
        };
        let kind = if let Some(explicit) = self.suffix {
            explicit
        } else {
            // 罗马数字大小写就是显式性质（`i` = 小三和弦、`II` = 大三和弦）；
            // 不得再被调内自然三和弦性质覆盖，否则 C 大调里 `i` 被静默当成 I。
            self.quality.triad_kind()
        };
        Chord {
            root,
            kind,
            tonality,
            bass: None,
        }
    }

    /// 规范记号输出。
    #[must_use]
    pub fn symbol(&self) -> String {
        let mut text = String::with_capacity(8);
        match self.accidental {
            a if a < 0 => {
                for _ in 0..(-a) {
                    text.push('b');
                }
            }
            a if a > 0 => {
                for _ in 0..a {
                    text.push('#');
                }
            }
            _ => {}
        }
        let roman = ROMAN_TABLE[usize::from(self.degree) - 1];
        if self.quality == RomanQuality::Minor {
            text.push_str(&roman.to_ascii_lowercase());
        } else {
            text.push_str(roman);
        }
        match (self.suffix, self.quality) {
            (Some(kind), _) => text.push_str(kind.suffix()),
            (None, RomanQuality::Diminished) => text.push('\u{00b0}'),
            (None, RomanQuality::HalfDiminished) => text.push('\u{00f8}'),
            (None, RomanQuality::Augmented) => text.push('+'),
            (None, _) => {}
        }
        text
    }
}

impl core::fmt::Display for Degree {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.symbol())
    }
}

/// 一个和弦走向：有序的级数序列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progression {
    degrees: Vec<Degree>,
    meter: Meter,
    bars: u32,
}

impl Progression {
    /// 构造一个走向。
    pub fn new(degrees: Vec<Degree>, meter: Meter, bars: u32) -> Result<Self, TheoryError> {
        if degrees.is_empty() {
            return Err(TheoryError::EmptyProgression);
        }
        if bars == 0 {
            return Err(TheoryError::ZeroBars);
        }
        Meter::new(meter.numerator, meter.denominator)?;
        Ok(Self {
            degrees,
            meter,
            bars,
        })
    }

    /// 解析 `"I-V-vi-IV"` / `"ii V I"` / `"i, VI, III, VII"` / `"I|V|vi|IV"`。
    pub fn parse(text: &str) -> Result<Self, TheoryError> {
        let mut degrees = Vec::new();
        for token in progression_tokens(text)? {
            degrees.push(Degree::parse(&token)?);
        }
        Self::new(degrees, Meter::COMMON, 4)
    }

    /// 级数序列。
    #[must_use]
    pub fn degrees(&self) -> &[Degree] {
        &self.degrees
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

    /// 设置小节数。
    pub fn with_bars(mut self, bars: u32) -> Result<Self, TheoryError> {
        if bars == 0 {
            return Err(TheoryError::ZeroBars);
        }
        self.bars = bars;
        Ok(self)
    }

    /// 设置拍号。
    #[must_use]
    pub const fn with_meter(mut self, meter: Meter) -> Self {
        self.meter = meter;
        self
    }

    /// 每小节 tick 数。
    #[must_use]
    pub const fn ticks_per_bar(&self) -> u64 {
        self.meter.ticks_per_bar()
    }

    /// 走向总时长（tick）。恒等于 `bars * ticks_per_bar`。
    #[must_use]
    pub const fn total_ticks(&self) -> u64 {
        self.bars as u64 * self.ticks_per_bar()
    }

    /// 把走向展开为整数 tick 的和弦序列。
    pub fn expand(&self, key: &Scale) -> Result<Vec<ChordSpan>, TheoryError> {
        if self.degrees.is_empty() {
            return Err(TheoryError::EmptyProgression);
        }
        Meter::new(self.meter.numerator, self.meter.denominator)?;
        let ticks_per_bar = self.ticks_per_bar();
        let total = self.total_ticks();
        let bars = u64::from(self.bars);
        let degrees = self.degrees.len();
        let mut spans = Vec::new();
        let mut current_tick = 0u64;

        if u64::from(self.bars) >= degrees as u64 {
            for bar in 0..bars {
                let degree = self.degrees[(bar as usize) % degrees];
                spans.push(ChordSpan {
                    start_tick: current_tick,
                    duration_ticks: ticks_per_bar,
                    degree: Some(degree),
                    chord: degree.to_chord(key),
                });
                current_tick += ticks_per_bar;
            }
        } else {
            let durations = distribute(total, degrees, PPQ)
                .or_else(|| distribute(total, degrees, MIN_DURATION_TICKS))
                .ok_or(TheoryError::ProgressionTooDense {
                    degrees,
                    slots: (total / MIN_DURATION_TICKS) as usize,
                })?;
            for (index, degree) in self.degrees.iter().enumerate() {
                let duration = durations[index];
                spans.push(ChordSpan {
                    start_tick: current_tick,
                    duration_ticks: duration,
                    degree: Some(*degree),
                    chord: degree.to_chord(key),
                });
                current_tick += duration;
            }
        }
        debug_assert_eq!(current_tick, total);
        Ok(spans)
    }

    /// 只要和弦序列（丢掉时间信息）。
    #[must_use]
    pub fn chords(&self, key: &Scale) -> Vec<Chord> {
        self.degrees.iter().map(|d| d.to_chord(key)).collect()
    }
}

impl core::fmt::Display for Progression {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let parts: Vec<String> = self.degrees.iter().map(Degree::symbol).collect();
        f.write_str(&parts.join("-"))
    }
}

/// 把 `total` 个 tick 均分给 `parts` 份，每份至少 `unit` 个 tick。
fn distribute(total: u64, parts: usize, unit: u64) -> Option<Vec<u64>> {
    if parts == 0 || unit == 0 || !total.is_multiple_of(unit) {
        return None;
    }
    let units = total / unit;
    if units < parts as u64 {
        return None;
    }
    let base = units / parts as u64;
    let remainder = units % parts as u64;
    Some(
        (0..parts)
            .map(|index| {
                let extra = u64::from((index as u64) < remainder);
                (base + extra) * unit
            })
            .collect(),
    )
}

/// 走向展开后的一个区段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChordSpan {
    /// 起始 tick（960 PPQ）。
    pub start_tick: u64,
    /// 持续 tick 数（恒为正）。
    pub duration_ticks: u64,
    /// 原始级数；由**绝对和弦符号**展开的区段没有级数来源，为 `None`（见
    pub degree: Option<Degree>,
    /// 在该调上求出的具体和弦。
    pub chord: Chord,
}

impl ChordSpan {
    /// 结束 tick（开区间）。
    #[must_use]
    pub const fn end_tick(&self) -> u64 {
        self.start_tick + self.duration_ticks
    }
}

/// 便捷入口：`expand_progression(key, "I-V-vi-IV", 4)`。
pub fn expand_progression(
    key: &Scale,
    degree_sequence: &str,
    bars: u32,
) -> Result<Vec<ChordSpan>, TheoryError> {
    Progression::parse(degree_sequence)?
        .with_bars(bars)?
        .expand(key)
}

/// 走向文本的分词规则（[`Progression::parse`] 与 [`expand_chord_symbols`] 共用
fn progression_tokens(text: &str) -> Result<Vec<String>, TheoryError> {
    const WHITESPACE: [char; 2] = [' ', '\t'];
    const SEPARATORS: [char; 6] = ['-', ',', '|', '\u{00b7}', '\u{2013}', ' '];
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut saw_non_whitespace_separator = false;
    for ch in text.chars() {
        if WHITESPACE.contains(&ch) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
                saw_non_whitespace_separator = false;
            }
            continue;
        }
        if SEPARATORS.contains(&ch) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            } else if tokens.is_empty() || saw_non_whitespace_separator {
                return Err(TheoryError::EmptyProgressionToken);
            }
            saw_non_whitespace_separator = true;
            continue;
        }
        current.push(ch);
        saw_non_whitespace_separator = false;
    }
    if current.is_empty() {
        if saw_non_whitespace_separator {
            return Err(TheoryError::EmptyProgressionToken);
        }
    } else {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return Err(TheoryError::EmptyProgression);
    }
    Ok(tokens)
}

/// 把走向文本规范化为统一分隔（`-`）与规范记号的回显文本：
/// 罗马数字走向按 [`Degree::symbol`] 输出，绝对和弦符号按 [`Chord::symbol`] 输出。
/// 只做记号与分隔符规范化，不展开小节；非法输入返回与解析同源的错误。
pub fn canonical_progression_text(text: &str) -> Result<String, TheoryError> {
    if let Ok(progression) = Progression::parse(text) {
        return Ok(progression.to_string());
    }
    let tokens = progression_tokens(text)?;
    let mut canonical = Vec::with_capacity(tokens.len());
    for token in &tokens {
        canonical.push(Chord::from_symbol(token)?.symbol());
    }
    Ok(canonical.join("-"))
}

/// 把**绝对和弦符号**走向（`"Dm7-G7-Cmaj7"`、`"F#m7b5 B7 Em"` 一类文本）展开成
pub fn expand_chord_symbols(
    text: &str,
    meter: Meter,
    bars: u32,
) -> Result<Vec<ChordSpan>, TheoryError> {
    let tokens = progression_tokens(text)?;
    let chords = tokens
        .iter()
        .map(|token| Chord::from_symbol(token))
        .collect::<Result<Vec<_>, _>>()?;
    Meter::new(meter.numerator, meter.denominator)?;
    if bars == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let ticks_per_bar = meter.ticks_per_bar();
    let total = u64::from(bars) * ticks_per_bar;
    let count = chords.len();
    let mut spans = Vec::with_capacity(usize::try_from(bars).unwrap_or(count).max(count));
    let mut current_tick = 0u64;
    if u64::from(bars) >= count as u64 {
        for bar in 0..u64::from(bars) {
            spans.push(ChordSpan {
                start_tick: current_tick,
                duration_ticks: ticks_per_bar,
                degree: None,
                chord: chords[(bar as usize) % count],
            });
            current_tick += ticks_per_bar;
        }
    } else {
        let durations = distribute(total, count, PPQ)
            .or_else(|| distribute(total, count, MIN_DURATION_TICKS))
            .ok_or(TheoryError::ProgressionTooDense {
                degrees: count,
                slots: (total / MIN_DURATION_TICKS) as usize,
            })?;
        for (index, chord) in chords.iter().enumerate() {
            spans.push(ChordSpan {
                start_tick: current_tick,
                duration_ticks: durations[index],
                degree: None,
                chord: *chord,
            });
            current_tick += durations[index];
        }
    }
    debug_assert_eq!(current_tick, total);
    Ok(spans)
}

#[cfg(test)]
mod non_heptatonic_tests {
    use super::*;
    use crate::pitch::PitchClass;
    use crate::scale::ScaleKind;

    #[test]
    fn roman_degrees_in_non_heptatonic_scales_use_diatonic_roots() {
        let c_blues = Scale::new(PitchClass::C, ScaleKind::Blues);
        assert_eq!(
            Degree::parse("IV7").unwrap().to_chord(&c_blues).root,
            PitchClass::F
        );
        assert_eq!(
            Degree::parse("V7").unwrap().to_chord(&c_blues).root,
            PitchClass::G
        );
        assert_eq!(
            Degree::parse("bVII").unwrap().to_chord(&c_blues).root,
            PitchClass::AS
        );
        assert_eq!(
            Degree::parse("bIII").unwrap().to_chord(&c_blues).root,
            PitchClass::DS
        );

        let c_pent = Scale::new(PitchClass::C, ScaleKind::PentatonicMajor);
        assert!(c_pent.contains(Degree::parse("IV").unwrap().to_chord(&c_pent).root));
        assert!(c_pent.contains(Degree::parse("V").unwrap().to_chord(&c_pent).root));
    }
}
