//! 和弦构造、符号解析与转位 [ROAD-M4-003]。

use core::fmt;
use core::str::FromStr;

use crate::error::TheoryError;
use crate::pitch::{NoteName, Pitch, PitchClass, parse_pitch_class};
use crate::scale::{Scale, ScaleKind};

/// 和弦种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChordKind {
    /// 大三和弦 (1 3 5)。
    Major,
    /// 小三和弦 (1 ♭3 5)。
    Minor,
    /// 减三和弦 (1 ♭3 ♭5)。
    Diminished,
    /// 增三和弦 (1 3 ♯5)。
    Augmented,
    /// 挂二 (1 2 5)。
    Sus2,
    /// 挂四 (1 4 5)。
    Sus4,
    /// 大六 (1 3 5 6)。
    Six,
    /// 属七 (1 3 5 ♭7)。
    Dominant7,
    /// 大七 (1 3 5 7)。
    Major7,
    /// 小七 (1 ♭3 5 ♭7)。
    Minor7,
    /// 半减七 / 小七降五 (1 ♭3 ♭5 ♭7)。
    HalfDiminished7,
    /// 减七 (1 ♭3 ♭5 ♭♭7)。
    Diminished7,
    /// 小大七 (1 ♭3 5 7)。
    MinorMajor7,
    /// 属九 (1 3 5 ♭7 9)。
    Dominant9,
    /// 大九 (1 3 5 7 9)。
    Major9,
    /// 小九 (1 ♭3 5 ♭7 9)。
    Minor9,
    /// 十一 (1 3 5 ♭7 9 11)，9 音在流行实践里通常省略。
    Dominant11,
    /// 十三 (1 3 5 ♭7 9 13)，11 音通常省略。
    Dominant13,
    /// 属七挂四 (1 4 5 ♭7)，记作 `G7sus4`。挂留和弦若不带七度则是 [`Self::Sus4`]。
    Dominant7Sus4,
    /// 加九 (1 3 5 9)。
    Add9,
    /// 六九 (1 3 5 6 9)。
    SixNine,
    /// 小十一 (1 ♭3 5 ♭7 9 11)，记作 `Cm11`。
    Minor11,
    /// 属七升九 (1 3 5 ♭7 ♯9)，记作 `G7#9`。
    Dominant7Sharp9,
}

/// 和弦叠置公式表；下标与 [`ChordKind`] 的声明顺序一一对应。
const CHORD_INTERVALS: [&[u8]; 23] = [
    &[0, 4, 7],
    &[0, 3, 7],
    &[0, 3, 6],
    &[0, 4, 8],
    &[0, 2, 7],
    &[0, 5, 7],
    &[0, 4, 7, 9],
    &[0, 4, 7, 10],
    &[0, 4, 7, 11],
    &[0, 3, 7, 10],
    &[0, 3, 6, 10],
    &[0, 3, 6, 9],
    &[0, 3, 7, 11],
    &[0, 4, 7, 10, 14],
    &[0, 4, 7, 11, 14],
    &[0, 3, 7, 10, 14],
    &[0, 4, 7, 10, 14, 17],
    &[0, 4, 7, 10, 14, 21],
    &[0, 5, 7, 10],    // Dominant7Sus4
    &[0, 4, 7, 14],    // Add9
    &[0, 4, 7, 9, 14], // SixNine
    &[0, 3, 7, 10, 14, 17],
    &[0, 4, 7, 10, 15],
];

impl ChordKind {
    /// 半音叠置公式（相对根音；9 音记作 14，13 音记作 21）。
    #[must_use]
    pub const fn intervals(self) -> &'static [u8] {
        CHORD_INTERVALS[self as usize]
    }

    /// 规范后缀（与 [`Chord::from_symbol`] 可往返）。
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Major => "",
            Self::Minor => "m",
            Self::Diminished => "dim",
            Self::Augmented => "aug",
            Self::Sus2 => "sus2",
            Self::Sus4 => "sus4",
            Self::Six => "6",
            Self::Dominant7 => "7",
            Self::Major7 => "maj7",
            Self::Minor7 => "m7",
            Self::HalfDiminished7 => "m7b5",
            Self::Diminished7 => "dim7",
            Self::MinorMajor7 => "mMaj7",
            Self::Dominant9 => "9",
            Self::Major9 => "maj9",
            Self::Minor9 => "m9",
            Self::Dominant11 => "11",
            Self::Dominant13 => "13",
            Self::Add9 => "add9",
            Self::SixNine => "6/9",
            Self::Dominant7Sus4 => "7sus4",
            Self::Minor11 => "m11",
            Self::Dominant7Sharp9 => "7#9",
        }
    }

    /// 英文名。
    #[must_use]
    pub const fn name_en(self) -> &'static str {
        match self {
            Self::Major => "major triad",
            Self::Minor => "minor triad",
            Self::Diminished => "diminished triad",
            Self::Augmented => "augmented triad",
            Self::Sus2 => "suspended second",
            Self::Sus4 => "suspended fourth",
            Self::Six => "major sixth",
            Self::Dominant7 => "dominant seventh",
            Self::Major7 => "major seventh",
            Self::Minor7 => "minor seventh",
            Self::HalfDiminished7 => "half-diminished seventh",
            Self::Diminished7 => "diminished seventh",
            Self::MinorMajor7 => "minor major seventh",
            Self::Dominant9 => "dominant ninth",
            Self::Major9 => "major ninth",
            Self::Minor9 => "minor ninth",
            Self::Dominant11 => "dominant eleventh",
            Self::Dominant13 => "dominant thirteenth",
            Self::Add9 => "added ninth",
            Self::SixNine => "six-nine",
            Self::Dominant7Sus4 => "dominant seventh suspended fourth",
            Self::Minor11 => "minor eleventh",
            Self::Dominant7Sharp9 => "dominant seventh sharp ninth",
        }
    }

    /// 中文名。
    #[must_use]
    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Major => "大三和弦",
            Self::Minor => "小三和弦",
            Self::Diminished => "减三和弦",
            Self::Augmented => "增三和弦",
            Self::Sus2 => "挂二和弦",
            Self::Sus4 => "挂四和弦",
            Self::Six => "大六和弦",
            Self::Dominant7 => "属七和弦",
            Self::Major7 => "大七和弦",
            Self::Minor7 => "小七和弦",
            Self::HalfDiminished7 => "半减七和弦",
            Self::Diminished7 => "减七和弦",
            Self::MinorMajor7 => "小大七和弦",
            Self::Dominant9 => "属九和弦",
            Self::Major9 => "大九和弦",
            Self::Minor9 => "小九和弦",
            Self::Dominant11 => "十一和弦",
            Self::Dominant13 => "十三和弦",
            Self::Add9 => "加九和弦",
            Self::SixNine => "六九和弦",
            Self::Dominant7Sus4 => "属七挂四和弦",
            Self::Minor11 => "小十一和弦",
            Self::Dominant7Sharp9 => "属七升九和弦",
        }
    }

    /// 全部可解析后缀（含爵士简写），供符号解析与文档使用。
    #[must_use]
    pub const fn accepted_suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Major => &["", "maj", "M", "Δ"],
            Self::Minor => &["m", "min", "-"],
            Self::Diminished => &["dim", "°", "o"],
            Self::Augmented => &["aug", "+"],
            Self::Sus2 => &["sus2"],
            Self::Sus4 => &["sus4", "sus"],
            Self::Six => &["6", "M6", "maj6"],
            Self::Dominant7 => &["7", "dom7"],
            Self::Major7 => &["maj7", "M7", "Maj7", "Δ7"],
            Self::Minor7 => &["m7", "min7", "-7"],
            Self::HalfDiminished7 => &["m7b5", "ø7", "ø", "min7b5"],
            Self::Diminished7 => &["dim7", "°7", "o7"],
            Self::MinorMajor7 => &["mMaj7", "mM7", "minmaj7"],
            Self::Dominant9 => &["9", "dom9"],
            Self::Major9 => &["maj9", "M9", "Δ9"],
            Self::Minor9 => &["m9", "min9", "-9"],
            Self::Dominant11 => &["11"],
            Self::Dominant13 => &["13"],
            Self::Add9 => &["add9", "add2"],
            Self::SixNine => &["6/9", "69"],
            Self::Dominant7Sus4 => &["7sus4", "7sus"],
            Self::Minor11 => &["m11", "min11"],
            Self::Dominant7Sharp9 => &["7#9", "7♯9"],
        }
    }

    /// 是否含七度音（用于判断"三和弦 / 七和弦 / 延伸和弦"）。
    #[must_use]
    pub const fn has_seventh(self) -> bool {
        matches!(
            self,
            Self::Dominant7
                | Self::Major7
                | Self::Minor7
                | Self::HalfDiminished7
                | Self::Diminished7
                | Self::MinorMajor7
                | Self::Dominant9
                | Self::Major9
                | Self::Minor9
                | Self::Dominant11
                | Self::Dominant13
                | Self::Dominant7Sus4
                | Self::Minor11
                | Self::Dominant7Sharp9
        )
    }

    /// 从后缀文本解析和弦种类。
    pub fn from_suffix(suffix: &str) -> Result<Self, TheoryError> {
        match suffix {
            "7#9" | "7♯9" => Ok(Self::Dominant7Sharp9),
            "m11" | "min11" => Ok(Self::Minor11),
            "6/9" | "69" => Ok(Self::SixNine),
            "7sus4" | "7sus" => Ok(Self::Dominant7Sus4),
            "m7b5" | "ø7" | "ø" | "min7b5" => Ok(Self::HalfDiminished7),
            "dim7" | "°7" | "o7" => Ok(Self::Diminished7),
            "mMaj7" | "mM7" | "minmaj7" => Ok(Self::MinorMajor7),
            "maj7" | "M7" | "Maj7" | "Δ7" => Ok(Self::Major7),
            "m7" | "min7" | "-7" => Ok(Self::Minor7),
            "dim" | "°" | "o" => Ok(Self::Diminished),
            "aug" | "+" => Ok(Self::Augmented),
            "sus2" => Ok(Self::Sus2),
            "sus4" | "sus" => Ok(Self::Sus4),
            "m9" | "min9" | "-9" => Ok(Self::Minor9),
            "maj9" | "M9" | "Δ9" => Ok(Self::Major9),
            "add9" | "add2" => Ok(Self::Add9),
            "9" | "dom9" => Ok(Self::Dominant9),
            "11" => Ok(Self::Dominant11),
            "13" => Ok(Self::Dominant13),
            "m" | "min" | "-" => Ok(Self::Minor),
            "6" | "M6" | "maj6" => Ok(Self::Six),
            "7" | "dom7" => Ok(Self::Dominant7),
            "" | "maj" | "M" | "Δ" => Ok(Self::Major),
            _ => Err(TheoryError::ChordQualityUnknown),
        }
    }
}

/// 和弦的调性上下文：只影响音名拼写，不影响任何音高判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tonality {
    /// 升号侧（G/D/A/E/B/F# 及 C 大调）。
    SharpMajor,
    /// 降号侧（F/Bb/Eb/Ab/Db 大调）。
    FlatMajor,
    /// 小调（含多利亚、弗里吉亚等小调色彩调式）。
    Minor,
}

impl Tonality {
    /// 该调性对应的音阶种类。
    #[must_use]
    pub const fn scale_kind(self) -> ScaleKind {
        match self {
            Self::SharpMajor | Self::FlatMajor => ScaleKind::Major,
            Self::Minor => ScaleKind::NaturalMinor,
        }
    }

    /// 是否偏好降号拼写。
    #[must_use]
    pub const fn prefer_flat(self) -> bool {
        matches!(self, Self::FlatMajor | Self::Minor)
    }

    /// 依据根音文本的写法推断调性：`Bb…` → 降号侧，`F#…` → 升号侧。
    #[must_use]
    pub fn infer_from_root_text(text: &str) -> Self {
        let mut chars = text.chars();
        chars.next();
        let accidental = chars.as_str();
        if accidental
            .chars()
            .any(|ch| matches!(ch, 'b' | 'B' | '\u{266d}'))
        {
            Self::FlatMajor
        } else {
            Self::SharpMajor
        }
    }
}

/// 一个和弦：根音 + 种类 + 调性上下文 + 可选斜杠低音。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chord {
    /// 根音。
    pub root: PitchClass,
    /// 和弦种类。
    pub kind: ChordKind,
    /// 拼写上下文。
    pub tonality: Tonality,
    /// 斜杠低音（`C/E` 的 `E`）；`None` 表示原位。
    pub bass: Option<PitchClass>,
}

impl Chord {
    /// 构造一个原位和弦（拼写上下文用 [`Tonality::SharpMajor`]）。
    #[must_use]
    pub const fn new(root: PitchClass, kind: ChordKind) -> Self {
        Self {
            root,
            kind,
            tonality: Tonality::SharpMajor,
            bass: None,
        }
    }

    /// 带调性上下文构造。
    #[must_use]
    pub const fn with_tonality(root: PitchClass, kind: ChordKind, tonality: Tonality) -> Self {
        Self {
            root,
            kind,
            tonality,
            bass: None,
        }
    }

    /// 解析和弦符号。
    pub fn from_symbol(text: &str) -> Result<Self, TheoryError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(TheoryError::ChordRootUnknown);
        }
        let mut split_at = 0usize;
        let mut seen_letter = false;
        for (index, ch) in trimmed.char_indices() {
            match ch {
                'A'..='G' | 'a'..='g' if !seen_letter => {
                    seen_letter = true;
                    split_at = index + 1;
                }
                '#' | '♯' | 'b' | 'B' | '♭' if seen_letter => {
                    split_at = index + ch.len_utf8();
                }
                _ => break,
            }
        }
        if !seen_letter || split_at == 0 {
            return Err(TheoryError::ChordRootUnknown);
        }
        let root_text = &trimmed[..split_at];
        let root = parse_pitch_class(root_text).map_err(|_| TheoryError::ChordRootUnknown)?;

        let rest = &trimmed[split_at..];
        let (suffix, bass_text) = if let Some(after) = rest.strip_prefix("6/9") {
            ("6/9", after.strip_prefix('/'))
        } else if let Some((head, bass)) = rest.split_once('/') {
            (head, Some(bass))
        } else {
            (rest, None)
        };
        let kind = ChordKind::from_suffix(suffix)?;
        let bass = match bass_text {
            Some(bass) => Some(parse_pitch_class(bass)?),
            None => None,
        };
        Ok(Self {
            root,
            kind,
            tonality: Tonality::infer_from_root_text(root_text),
            bass,
        })
    }

    /// 规范符号输出：`symbol()` → `from_symbol()` 恒等（含斜杠低音）。
    #[must_use]
    pub fn symbol(&self) -> String {
        use core::fmt::Write as _;
        let mut text = String::with_capacity(8);
        let _ = write!(text, "{}{}", self.root_name(), self.kind.suffix());
        if let Some(bass) = self.bass {
            let _ = write!(text, "/{}", self.pitch_class_name(bass));
        }
        text
    }

    /// 根音的规范音名（按调性拼写）。
    #[must_use]
    pub fn root_name(&self) -> NoteName {
        self.pitch_class_name(self.root)
    }

    /// 任意音级在本和弦调性下的规范音名。
    #[must_use]
    pub fn pitch_class_name(&self, pc: PitchClass) -> NoteName {
        let scale = Scale::new(
            match self.tonality {
                Tonality::Minor => PitchClass::A,
                _ => PitchClass::C,
            },
            self.tonality.scale_kind(),
        );
        scale
            .spell_with(pc, self.tonality.prefer_flat())
            .unwrap_or_else(|_| pc.default_name())
    }

    /// 构成音的音级（不含八度，按公式升序）。
    #[must_use]
    pub fn pitch_classes(&self) -> Vec<PitchClass> {
        self.kind
            .intervals()
            .iter()
            .filter_map(|&step| PitchClass::new((self.root.semitones() + step) % 12).ok())
            .collect()
    }

    /// 构成音的音名（按调性拼写，可区分 `Bb` 与 `A#`）。
    #[must_use]
    pub fn note_names(&self) -> Vec<NoteName> {
        self.pitch_classes()
            .into_iter()
            .map(|pc| self.pitch_class_name(pc))
            .collect()
    }

    /// 构成音的 MIDI 音高：根音落在 `root_octave` 八度，九/十三音自动上移八度。
    pub fn pitches(&self, root_octave: i8) -> Result<Vec<Pitch>, TheoryError> {
        let base = (i32::from(root_octave) + 1) * 12 + i32::from(self.root.semitones());
        self.kind
            .intervals()
            .iter()
            .map(|&step| Pitch::new(base + i32::from(step)))
            .collect()
    }

    /// 是否含斜杠低音（转位标记）。
    #[must_use]
    pub const fn is_inverted(&self) -> bool {
        self.bass.is_some()
    }

    /// 设置斜杠低音。低音必须属于和弦构成音。
    pub fn with_bass(self, bass: PitchClass) -> Result<Self, TheoryError> {
        let root = self.root.semitones();
        let target = bass.semitones();
        if self
            .kind
            .intervals()
            .iter()
            .any(|&step| (root + step) % 12 == target)
        {
            Ok(Self {
                bass: Some(bass),
                ..self
            })
        } else {
            Err(TheoryError::ChordQualityUnknown)
        }
    }

    /// 第 `inversion` 转位：0 = 原位，1 = 第一转位，以此类推（对构成音数取模）。
    #[must_use]
    pub fn inversion(&self, inversion: u8) -> Self {
        let intervals = self.kind.intervals();
        if intervals.is_empty() {
            return *self;
        }
        let index = usize::from(inversion) % intervals.len();
        if index == 0 {
            Self {
                bass: None,
                ..*self
            }
        } else {
            let semitones = (self.root.semitones() + intervals[index]) % 12;
            let bass = PitchClass::new(semitones).unwrap_or(self.root);
            Self {
                bass: Some(bass),
                ..*self
            }
        }
    }

    /// 声位：把构成音放到指定八度、并保持音高升序。
    pub fn voicing(&self, root_octave: i8) -> Result<Vec<Pitch>, TheoryError> {
        self.pitches(root_octave)
    }

    /// 从一组实际音高反查和弦。
    #[must_use]
    pub fn from_voicing(pitches: &[Pitch]) -> Option<Self> {
        const VOICING_KINDS: [ChordKind; 18] = [
            ChordKind::Major,
            ChordKind::Minor,
            ChordKind::Diminished,
            ChordKind::Augmented,
            ChordKind::Sus2,
            ChordKind::Sus4,
            ChordKind::Six,
            ChordKind::Dominant7,
            ChordKind::Major7,
            ChordKind::Minor7,
            ChordKind::HalfDiminished7,
            ChordKind::Diminished7,
            ChordKind::MinorMajor7,
            ChordKind::Dominant9,
            ChordKind::Major9,
            ChordKind::Minor9,
            ChordKind::Add9,
            ChordKind::SixNine,
        ];

        const VOICING_TABLE: [Option<(u8, u8)>; 4096] = {
            let mut table = [None; 4096];
            let mut kind_masks = [0u16; 18];
            let mut k = 0;
            while k < 18 {
                let intervals = VOICING_KINDS[k].intervals();
                let mut m = 0u16;
                let mut i = 0;
                while i < intervals.len() {
                    m |= 1u16 << (intervals[i] % 12);
                    i += 1;
                }
                kind_masks[k] = m;
                k += 1;
            }
            let mut mask = 0usize;
            while mask < 4096 {
                let bits = (mask as u16).count_ones();
                if bits >= 3 && bits <= 5 {
                    let mut root = 0u8;
                    let mut found: Option<(u8, u8)> = None;
                    while root < 12 && found.is_none() {
                        if (mask & (1usize << root)) != 0 {
                            let mut ki = 0usize;
                            while ki < 18 {
                                let base = kind_masks[ki];
                                let shifted = ((base << root) | (base >> (12 - root))) & 0x0FFF;
                                if shifted as usize == mask {
                                    found = Some((root, ki as u8));
                                    break;
                                }
                                ki += 1;
                            }
                        }
                        root += 1;
                    }
                    table[mask] = found;
                }
                mask += 1;
            }
            table
        };

        if pitches.len() < 3 {
            return None;
        }
        let mut mask = 0u16;
        let mut lowest = pitches[0];
        for &p in pitches {
            mask |= 1u16 << p.pitch_class().semitones();
            if p.value() < lowest.value() {
                lowest = p;
            }
        }
        let (root_pc, kind_idx) = VOICING_TABLE[usize::from(mask)]?;
        let root = PitchClass::new(root_pc).ok()?;
        let kind = VOICING_KINDS[usize::from(kind_idx)];
        let lowest_pc = lowest.pitch_class();
        let bass = (lowest_pc != root).then_some(lowest_pc);
        Some(Self {
            root,
            kind,
            tonality: Tonality::SharpMajor,
            bass,
        })
    }

    /// 该和弦作为某个调的级数时的功能名（主/属/下属），仅做启发式分类。
    #[must_use]
    pub fn is_dominant_function(&self, key: PitchClass) -> bool {
        matches!(
            self.kind,
            ChordKind::Dominant7
                | ChordKind::Dominant9
                | ChordKind::Dominant11
                | ChordKind::Dominant13
                | ChordKind::Dominant7Sharp9
        ) && self.root.semitones() == (key.semitones() + 7) % 12
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.symbol())
    }
}

impl FromStr for Chord {
    type Err = TheoryError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::from_symbol(text)
    }
}
