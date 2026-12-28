//! 音阶构造、级数映射、自然三和弦与五度圈邻接 [ROAD-M4-003]。

use crate::error::TheoryError;
use crate::pitch::{NoteName, Pitch, PitchClass};

/// 自然音级字母序号（C=0 … B=6）在七个教会调式上的旋转表。
const MAJOR_LETTERS: [u8; 7] = [0, 1, 2, 3, 4, 5, 6];

/// 音阶种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScaleKind {
    /// 自然大调 / 伊奥尼亚 (Ionian)。
    Major,
    /// 伊奥尼亚（`Major` 的别名，独立登记以免调用方猜测）。
    Ionian,
    /// 自然小调 / 爱奥利亚 (Aeolian)。
    NaturalMinor,
    /// 爱奥利亚（`NaturalMinor` 的别名）。
    Aeolian,
    /// 和声小调（第七级升高）。
    HarmonicMinor,
    /// 旋律小调（上行形式，第六、七级升高）。
    MelodicMinor,
    /// 多利亚 (Dorian)。
    Dorian,
    /// 弗里吉亚 (Phrygian)。
    Phrygian,
    /// 利底亚 (Lydian)。
    Lydian,
    /// 混合利底亚 (Mixolydian)。
    Mixolydian,
    /// 洛克里亚 (Locrian)。
    Locrian,
    /// 大调五声音阶（宫调式）。
    PentatonicMajor,
    /// 小调五声音阶（羽调式）。
    PentatonicMinor,
    /// 布鲁斯音阶（小调五声 + 降五级）。
    Blues,
    /// 全音音阶（六个全音）。
    WholeTone,
    /// 半音音阶（十二个半音）。
    Chromatic,
}

/// 大调音阶的半音偏移。
const MAJOR_INTERVALS: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
/// 自然小调。
const NATURAL_MINOR_INTERVALS: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];
/// 和声小调。
const HARMONIC_MINOR_INTERVALS: [u8; 7] = [0, 2, 3, 5, 7, 8, 11];
/// 旋律小调（上行）。
const MELODIC_MINOR_INTERVALS: [u8; 7] = [0, 2, 3, 5, 7, 9, 11];
/// 多利亚。
const DORIAN_INTERVALS: [u8; 7] = [0, 2, 3, 5, 7, 9, 10];
/// 弗里吉亚。
const PHRYGIAN_INTERVALS: [u8; 7] = [0, 1, 3, 5, 7, 8, 10];
/// 利底亚。
const LYDIAN_INTERVALS: [u8; 7] = [0, 2, 4, 6, 7, 9, 11];
/// 混合利底亚。
const MIXOLYDIAN_INTERVALS: [u8; 7] = [0, 2, 4, 5, 7, 9, 10];
/// 洛克里亚。
const LOCRIAN_INTERVALS: [u8; 7] = [0, 1, 3, 5, 6, 8, 10];
/// 大调五声：1 2 3 5 6。
const PENTATONIC_MAJOR_INTERVALS: [u8; 5] = [0, 2, 4, 7, 9];
/// 小调五声：1 ♭3 4 5 ♭7。
const PENTATONIC_MINOR_INTERVALS: [u8; 5] = [0, 3, 5, 7, 10];
/// 布鲁斯：1 ♭3 4 ♭5 5 ♭7。
const BLUES_INTERVALS: [u8; 6] = [0, 3, 5, 6, 7, 10];
/// 全音音阶。
const WHOLE_TONE_INTERVALS: [u8; 6] = [0, 2, 4, 6, 8, 10];
/// 半音音阶。
const CHROMATIC_INTERVALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

impl ScaleKind {
    /// 半音偏移表（第一个元素恒为 0）。
    #[must_use]
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            Self::Major | Self::Ionian => &MAJOR_INTERVALS,
            Self::NaturalMinor | Self::Aeolian => &NATURAL_MINOR_INTERVALS,
            Self::HarmonicMinor => &HARMONIC_MINOR_INTERVALS,
            Self::MelodicMinor => &MELODIC_MINOR_INTERVALS,
            Self::Dorian => &DORIAN_INTERVALS,
            Self::Phrygian => &PHRYGIAN_INTERVALS,
            Self::Lydian => &LYDIAN_INTERVALS,
            Self::Mixolydian => &MIXOLYDIAN_INTERVALS,
            Self::Locrian => &LOCRIAN_INTERVALS,
            Self::PentatonicMajor => &PENTATONIC_MAJOR_INTERVALS,
            Self::PentatonicMinor => &PENTATONIC_MINOR_INTERVALS,
            Self::Blues => &BLUES_INTERVALS,
            Self::WholeTone => &WHOLE_TONE_INTERVALS,
            Self::Chromatic => &CHROMATIC_INTERVALS,
        }
    }

    /// 该音阶是七声的自然音阶时返回其教会调式下标（0 = 伊奥尼亚 … 6 = 洛克里亚）。
    #[must_use]
    pub const fn church_mode_index(self) -> Option<u8> {
        match self {
            Self::Major | Self::Ionian => Some(0),
            Self::Dorian => Some(1),
            Self::Phrygian => Some(2),
            Self::Lydian => Some(3),
            Self::Mixolydian => Some(4),
            Self::NaturalMinor | Self::Aeolian => Some(5),
            Self::Locrian => Some(6),
            Self::HarmonicMinor | Self::MelodicMinor => Some(0),
            _ => None,
        }
    }

    /// 该音阶是否使用降号拼写。
    #[must_use]
    pub fn prefer_flat(self, tonic: PitchClass) -> bool {
        let minor_like = matches!(
            self,
            Self::NaturalMinor
                | Self::Aeolian
                | Self::HarmonicMinor
                | Self::MelodicMinor
                | Self::Dorian
                | Self::Phrygian
                | Self::PentatonicMinor
                | Self::Blues
        );
        let tonic_flat = matches!(tonic.semitones(), 1 | 3 | 6 | 8 | 10) && minor_like;
        let flat_keys = matches!(tonic.semitones(), 5 | 10 | 3 | 8 | 1); // F Bb Eb Ab Db
        minor_like || tonic_flat || flat_keys
    }

    /// 音阶名（规范 ASCII 小写，供 `GenreRule.typical_scales` 与外部 API 使用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Ionian => "ionian",
            Self::NaturalMinor => "natural_minor",
            Self::Aeolian => "aeolian",
            Self::HarmonicMinor => "harmonic_minor",
            Self::MelodicMinor => "melodic_minor",
            Self::Dorian => "dorian",
            Self::Phrygian => "phrygian",
            Self::Lydian => "lydian",
            Self::Mixolydian => "mixolydian",
            Self::Locrian => "locrian",
            Self::PentatonicMajor => "pentatonic_major",
            Self::PentatonicMinor => "pentatonic_minor",
            Self::Blues => "blues",
            Self::WholeTone => "whole_tone",
            Self::Chromatic => "chromatic",
        }
    }

    /// 中文显示名。
    #[must_use]
    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Major | Self::Ionian => "自然大调",
            Self::NaturalMinor | Self::Aeolian => "自然小调",
            Self::HarmonicMinor => "和声小调",
            Self::MelodicMinor => "旋律小调",
            Self::Dorian => "多利亚",
            Self::Phrygian => "弗里吉亚",
            Self::Lydian => "利底亚",
            Self::Mixolydian => "混合利底亚",
            Self::Locrian => "洛克里亚",
            Self::PentatonicMajor => "大调五声",
            Self::PentatonicMinor => "小调五声",
            Self::Blues => "布鲁斯",
            Self::WholeTone => "全音音阶",
            Self::Chromatic => "半音音阶",
        }
    }

    /// 解析音阶名。
    pub fn parse(text: &str) -> Result<Self, TheoryError> {
        let mut buffer = [0u8; 32];
        let mut len = 0usize;
        for byte in text.bytes() {
            let byte = byte.to_ascii_lowercase();
            if matches!(byte, b' ' | b'-' | b'_') {
                continue;
            }
            if len < buffer.len() {
                buffer[len] = byte;
                len += 1;
            }
        }
        let normalized = &buffer[..len];
        let kind = match normalized {
            b"major"
            | b"maj"
            | b"ionian"
            | b"\xe8\x87\xaa\xe7\x84\xb6\xe5\xa4\xa7\xe8\xb0\x83"
            | b"\xe5\xa4\xa7\xe8\xb0\x83" => Self::Major,
            b"naturalminor"
            | b"natminor"
            | b"minor"
            | b"min"
            | b"aeolian"
            | b"\xe8\x87\xaa\xe7\x84\xb6\xe5\xb0\x8f\xe8\xb0\x83"
            | b"\xe5\xb0\x8f\xe8\xb0\x83" => Self::NaturalMinor,
            b"harmonicminor"
            | b"harmonic"
            | b"harmminor"
            | b"\xe5\x92\x8c\xe5\xa3\xb0\xe5\xb0\x8f\xe8\xb0\x83" => Self::HarmonicMinor,
            b"melodicminor"
            | b"melodic"
            | b"melminor"
            | b"\xe6\x97\x8b\xe5\xbe\x8b\xe5\xb0\x8f\xe8\xb0\x83" => Self::MelodicMinor,
            b"dorian" | b"\xe5\xa4\x9a\xe5\x88\xa9\xe4\xba\x9a" => Self::Dorian,
            b"phrygian" | b"\xe5\xbc\x97\xe9\x87\x8c\xe5\x90\x89\xe4\xba\x9a" => Self::Phrygian,
            b"lydian" | b"\xe5\x88\xa9\xe5\xba\x95\xe4\xba\x9a" => Self::Lydian,
            b"mixolydian" | b"\xe6\xb7\xb7\xe5\x90\x88\xe5\x88\xa9\xe5\xba\x95\xe4\xba\x9a" => {
                Self::Mixolydian
            }
            b"locrian" | b"\xe6\xb4\x9b\xe5\x85\x8b\xe9\x87\x8c\xe4\xba\x9a" => Self::Locrian,
            b"pentatonicmajor"
            | b"majorpentatonic"
            | b"penta"
            | b"\xe5\xa4\xa7\xe8\xb0\x83\xe4\xba\x94\xe5\xa3\xb0"
            | b"\xe5\xae\xab\xe8\xb0\x83\xe5\xbc\x8f" => Self::PentatonicMajor,
            b"pentatonicminor"
            | b"minorpentatonic"
            | b"\xe5\xb0\x8f\xe8\xb0\x83\xe4\xba\x94\xe5\xa3\xb0"
            | b"\xe7\xbe\xbd\xe8\xb0\x83\xe5\xbc\x8f" => Self::PentatonicMinor,
            b"blues" | b"bluesscale" | b"\xe5\xb8\x83\xe9\xb2\x81\xe6\x96\xaf" => Self::Blues,
            b"wholetone" | b"whole" | b"\xe5\x85\xa8\xe9\x9f\xb3\xe9\x9f\xb3\xe9\x98\xb6" => {
                Self::WholeTone
            }
            b"chromatic" | b"\xe5\x8d\x8a\xe9\x9f\xb3\xe9\x9f\xb3\xe9\x98\xb6" => Self::Chromatic,
            _ => return Err(TheoryError::ScaleNameUnknown),
        };
        Ok(kind)
    }
}

/// 一个具体的音阶实例：主音 + 种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Scale {
    /// 主音音级。
    pub tonic: PitchClass,
    /// 音阶种类。
    pub kind: ScaleKind,
}

impl Scale {
    /// 构造音阶。
    #[must_use]
    pub const fn new(tonic: PitchClass, kind: ScaleKind) -> Self {
        Self { tonic, kind }
    }

    /// 解析 `"C major"` / `"F# harmonic_minor"` / `"Bb blues"` 这类文本。
    pub fn parse(text: &str) -> Result<Self, TheoryError> {
        let mut parts = text.split_whitespace();
        let root = parts.next().ok_or(TheoryError::ScaleNameUnknown)?;
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            return Err(TheoryError::ScaleNameUnknown);
        }
        let tonic = crate::pitch::parse_pitch_class(root)?;
        let kind = ScaleKind::parse(&rest.join(" "))?;
        Ok(Self { tonic, kind })
    }

    /// 半音偏移表。
    #[must_use]
    pub const fn intervals(&self) -> &'static [u8] {
        self.kind.intervals()
    }

    /// 一个八度内的音数（七声 = 7，五声 = 5，半音 = 12）。
    #[must_use]
    pub const fn degree_count(&self) -> u8 {
        self.intervals().len() as u8
    }

    /// 第 `degree` 个音级的音级，超出八度自动向上取模。
    pub fn degree_pitch_class(&self, degree: u16) -> Result<PitchClass, TheoryError> {
        let count = self.degree_count();
        if count == 0 {
            return Err(TheoryError::DegreeOutOfRange { degree: 0 });
        }
        let index = degree % u16::from(count);
        let octaves = degree / u16::from(count);
        let semitones = u32::from(self.tonic.semitones())
            + u32::from(self.intervals()[index as usize])
            + 12 * u32::from(octaves);
        PitchClass::new((semitones % 12) as u8)
    }

    /// 第 `degree` 个音级的 MIDI 音高：主音落在 `tonic_octave` 八度。
    pub fn degree_to_pitch(&self, tonic_octave: i8, degree: u16) -> Result<Pitch, TheoryError> {
        let count = self.degree_count();
        if count == 0 {
            return Err(TheoryError::DegreeOutOfRange { degree: 0 });
        }
        let index = degree % u16::from(count);
        let octaves = degree / u16::from(count);
        let base = (i32::from(tonic_octave) + 1) * 12 + i32::from(self.tonic.semitones());
        let value = base + i32::from(self.intervals()[index as usize]) + 12 * i32::from(octaves);
        Pitch::new(value)
    }

    /// 该音级是否属于本音阶（八度等价）。
    #[must_use]
    pub fn contains(&self, pc: PitchClass) -> bool {
        let relative = (pc.semitones() + 12 - self.tonic.semitones()) % 12;
        self.intervals().contains(&relative)
    }

    /// 有多少个音级落在给定音级上（半音音阶里可能是 1，正常音阶里 0 或 1）。
    #[must_use]
    pub fn degree_of(&self, pc: PitchClass) -> Option<u16> {
        let relative = (pc.semitones() + 12 - self.tonic.semitones()) % 12;
        self.intervals()
            .iter()
            .position(|&step| step == relative)
            .map(|index| index as u16)
    }

    /// 音阶内的全部音级（按度数升序，不含八度重复）。
    #[must_use]
    pub fn pitch_classes(&self) -> Vec<PitchClass> {
        self.intervals()
            .iter()
            .filter_map(|&step| PitchClass::new((self.tonic.semitones() + step) % 12).ok())
            .collect()
    }

    /// 给某个音级挑选音阶内的字母拼写。
    pub fn spell(&self, pc: PitchClass) -> Result<NoteName, TheoryError> {
        self.spell_with(pc, self.kind.prefer_flat(self.tonic))
    }

    /// 同上，但显式指定升降号偏好。
    pub fn spell_with(&self, pc: PitchClass, prefer_flat: bool) -> Result<NoteName, TheoryError> {
        let Some(mode) = self.kind.church_mode_index() else {
            return Ok(pc.default_name());
        };
        let tonic_letter = self.tonic.default_name().letter;
        let mut letters = [0u8; 7];
        for (index, letter) in letters.iter_mut().enumerate() {
            *letter = (tonic_letter + MAJOR_LETTERS[(index + usize::from(mode)) % 7]) % 7;
        }
        pc.spell_with_letters(&letters, prefer_flat)
    }

    /// 从主音起、第 `degree` 个音级上叠置三度的三和弦性质。
    #[must_use]
    pub fn triad_quality(&self, degree: u16) -> crate::chord::ChordKind {
        use crate::chord::ChordKind;
        let count = u16::from(self.degree_count());
        if count == 0 {
            return ChordKind::Major;
        }
        let span = |offset: u32| -> u32 {
            let target = u32::from(degree) + offset;
            let index = target % u32::from(count);
            let octaves = target / u32::from(count);
            12 * octaves + u32::from(self.intervals()[index as usize])
        };
        let third = (span(2) - span(0)) % 12;
        let fifth = (span(4) - span(0)) % 12;
        match (third, fifth) {
            (4, 7) => ChordKind::Major,
            (3, 7) => ChordKind::Minor,
            (3, 6) => ChordKind::Diminished,
            (4, 8) => ChordKind::Augmented,
            _ => ChordKind::Major,
        }
    }

    /// 自然三和弦（每级一个）：按音阶三度叠置。
    #[must_use]
    pub fn diatonic_triads(&self) -> Vec<(u16, [PitchClass; 3])> {
        let count = u16::from(self.degree_count());
        let mut triads = Vec::with_capacity(count as usize);
        for degree in 0..count {
            let mut chord = [self.tonic; 3];
            for (offset, slot) in chord.iter_mut().enumerate() {
                let target = degree + 2 * offset as u16;
                match self.degree_pitch_class(target) {
                    Ok(pc) => *slot = pc,
                    Err(_) => return triads,
                }
            }
            triads.push((degree, chord));
        }
        triads
    }

    /// 五度圈的邻接音级：`(上行五度, 下行五度)`。
    #[must_use]
    pub fn fifth_circle_neighbors(&self) -> (PitchClass, PitchClass) {
        (self.tonic.transpose(7), self.tonic.transpose(-7))
    }

    /// 五度圈上距主音最近、且仍在音阶内的调性：`(属方向, 下属方向)`。
    #[must_use]
    pub fn close_keys(&self) -> (Option<PitchClass>, Option<PitchClass>) {
        let mut dominant = None;
        let mut subdominant = None;
        for step in 1..=6i16 {
            if dominant.is_none() && self.contains(self.tonic.transpose(7 * step)) {
                dominant = Some(self.tonic.transpose(7 * step));
            }
            if subdominant.is_none() && self.contains(self.tonic.transpose(-7 * step)) {
                subdominant = Some(self.tonic.transpose(-7 * step));
            }
        }
        (dominant, subdominant)
    }

    /// 两音阶之间的五度圈距离（主音距离，0..=6）。
    #[must_use]
    pub fn fifth_circle_distance_to(&self, other: &Self) -> u8 {
        self.tonic.fifth_circle_distance(other.tonic)
    }
}

impl core::fmt::Display for Scale {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} {}", self.tonic, self.kind.name())
    }
}

/// 中国传统五声调式（宫、商、角、徵、羽），对应 HEMRecords《到底什么是「中国风」？》。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChinesePentatonicMode {
    /// 宫调式：1 2 3 5 6（明亮中正，同大调五声）。
    Gong,
    /// 商调式：1 2 4 5 ♭7（苍凉豪迈）。
    Shang,
    /// 角调式：1 ♭3 4 ♭6 ♭7（幽微委婉）。
    Jue,
    /// 徵调式：1 2 4 5 6（明朗跃动）。
    Zhi,
    /// 羽调式：1 ♭3 4 5 ♭7（柔美哀婉，同小调五声）。
    Yu,
}

impl ChinesePentatonicMode {
    /// 五声调式相对主音的半音偏移表。
    #[must_use]
    pub const fn intervals(self) -> &'static [u8; 5] {
        match self {
            Self::Gong => &[0, 2, 4, 7, 9],
            Self::Shang => &[0, 2, 5, 7, 10],
            Self::Jue => &[0, 3, 5, 8, 10],
            Self::Zhi => &[0, 2, 5, 7, 9],
            Self::Yu => &[0, 3, 5, 7, 10],
        }
    }

    /// 中文调式名。
    #[must_use]
    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Gong => "宫调式",
            Self::Shang => "商调式",
            Self::Jue => "角调式",
            Self::Zhi => "徵调式",
            Self::Yu => "羽调式",
        }
    }

    /// 返回给定主音下的五个音级。
    #[must_use]
    pub fn pitch_classes(self, tonic: PitchClass) -> [PitchClass; 5] {
        let iv = self.intervals();
        [
            tonic.transpose(i16::from(iv[0])),
            tonic.transpose(i16::from(iv[1])),
            tonic.transpose(i16::from(iv[2])),
            tonic.transpose(i16::from(iv[3])),
            tonic.transpose(i16::from(iv[4])),
        ]
    }

    /// 按中英文名称解析中国五声调式（支持 `"gong"`/`"宫"`/`"宫调式"` 等）。
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "gong" | "宫" | "宫调" | "宫调式" => Some(Self::Gong),
            "shang" | "商" | "商调" | "商调式" => Some(Self::Shang),
            "jue" | "角" | "角调" | "角调式" => Some(Self::Jue),
            "zhi" | "徵" | "徵调" | "徵调式" => Some(Self::Zhi),
            "yu" | "羽" | "羽调" | "羽调式" => Some(Self::Yu),
            _ => None,
        }
    }

    /// 展开给定主音在 MIDI 音域 `[lo_midi, hi_midi]` 内的全部五声调式音高（升序）。
    #[must_use]
    pub fn midi_pitches_in_range(self, tonic: PitchClass, lo_midi: u8, hi_midi: u8) -> Vec<u8> {
        if lo_midi > hi_midi {
            return Vec::new();
        }
        let mut mask = 0u16;
        for pc in self.pitch_classes(tonic) {
            mask |= 1u16 << pc.semitones();
        }
        (lo_midi..=hi_midi)
            .filter(|&m| (mask & (1u16 << (m % 12))) != 0)
            .collect()
    }
}

#[cfg(test)]
mod chinese_pentatonic_tests {
    use super::*;

    #[test]
    fn five_chinese_modes_are_valid_rotations() {
        let c = PitchClass::new(0).expect("valid pitch class");
        assert_eq!(
            ChinesePentatonicMode::Gong.intervals(),
            &PENTATONIC_MAJOR_INTERVALS
        );
        assert_eq!(
            ChinesePentatonicMode::Yu.intervals(),
            &PENTATONIC_MINOR_INTERVALS
        );
        for mode in [
            ChinesePentatonicMode::Gong,
            ChinesePentatonicMode::Shang,
            ChinesePentatonicMode::Jue,
            ChinesePentatonicMode::Zhi,
            ChinesePentatonicMode::Yu,
        ] {
            let pcs = mode.pitch_classes(c);
            assert_eq!(pcs.len(), 5);
            assert_eq!(pcs[0], c);
            assert!(mode.intervals().windows(2).all(|w| w[0] < w[1]));
            assert_eq!(ChinesePentatonicMode::parse(mode.name_zh()), Some(mode));
            let midi = mode.midi_pitches_in_range(c, 60, 72);
            assert_eq!(midi.len(), 6); // 5 notes + octave tonic
        }
    }
}
