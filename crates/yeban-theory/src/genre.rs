//! 流派规则库 [ROAD-M4-003]。

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::chord::Chord;
use crate::drum::DrumStyle;
use crate::error::TheoryError;
use crate::progression::{ChordSpan, Meter, Progression};
use crate::scale::{Scale, ScaleKind};

/// 来源标记：传统音乐理论（公有领域）。
pub const SOURCE_TRADITIONAL_THEORY: &str = "traditional-theory/public-domain";
/// 来源标记：该流派的通行实践（地区性公共形式，无个人著作权）。
pub const SOURCE_COMMON_PRACTICE: &str = "common-practice/public-domain";
/// 来源标记：20 世纪通行商业实践（形式本身不受版权保护；仅登记 BPM/拍号等事实）。
pub const SOURCE_20C_COMMERCIAL_PRACTICE: &str = "20c-commercial-practice-facts";
/// 来源标记：本 crate 依据传统乐理自行编码（夜半原创）。
pub const SOURCE_YEBAN_ORIGINAL: &str = "yeban-original-encoding";

/// 走向选择动作的领域分隔盐（ASCII `PROGRESS`）。
const GENRE_PROGRESSION_SALT: u64 = 0x5052_4F47_5245_5353;

/// 音阶选择动作的领域分隔盐（ASCII `SCALE___`）。
const GENRE_SCALE_SALT: u64 = 0x5343_414C_455F_5F5F;

/// FNV-1a 64 位哈希（公有领域算法），只用来把流派 ID 折成一个盐。
const fn genre_id_salt(id: &str) -> u64 {
    let bytes = id.as_bytes();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut index = 0usize;
    while index < bytes.len() {
        hash ^= bytes[index] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        index += 1;
    }
    hash
}

/// 一个流派的乐理规则。
#[derive(Debug, Clone, Copy)]
pub struct GenreRule {
    /// 稳定 ID（小写蛇形，`GenreLibrary::get` 的键，对应 MCP `stylePreset`）。
    pub id: &'static str,
    /// 中文名。
    pub name_zh: &'static str,
    /// 英文名。
    pub name_en: &'static str,
    /// 默认速度区间 `(下限, 上限)` BPM。
    pub default_bpm_range: (u16, u16),
    /// 典型拍号（分子, 分母）。
    pub meter: (u8, u8),
    /// 典型级数走向（罗马数字，可被 [`Progression::parse`] 解析）。
    pub typical_progressions: &'static [&'static str],
    /// 典型音阶（可被 [`ScaleKind::parse`] 解析）。
    pub typical_scales: &'static [&'static str],
    /// 摇摆比例：50 = 平直八分音符，>50 = 三连音摇摆。`None` = 该流派不适用。
    pub swing: Option<f32>,
    /// 音符密度提示：每小节的典型音符数区间，供编曲骨架选密度用。
    pub note_density_hint: (u8, u8),
    /// 底鼓落点口径（[`crate::drum::DrumStyle`]）：`pending 3` 里
    pub drum_style: crate::drum::DrumStyle,
    /// 来源标记（见本模块顶部的 `SOURCE_*` 常量）。
    pub source: &'static str,
}

/// 手写 `PartialEq` 而不是派生：`swing` 是 `f32`，`f32` 不满足 `Eq`，
impl PartialEq for GenreRule {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name_zh == other.name_zh
            && self.name_en == other.name_en
            && self.default_bpm_range == other.default_bpm_range
            && self.meter == other.meter
            && self.typical_progressions == other.typical_progressions
            && self.typical_scales == other.typical_scales
            && self.swing == other.swing
            && self.note_density_hint == other.note_density_hint
            && self.drum_style == other.drum_style
            && self.source == other.source
    }
}

impl Eq for GenreRule {}

impl GenreRule {
    /// 典型拍号。
    #[must_use]
    pub const fn meter_value(&self) -> Meter {
        Meter {
            numerator: self.meter.0,
            denominator: self.meter.1,
        }
    }

    /// 速度区间是否合法（非零且有序）。
    #[must_use]
    pub const fn has_valid_bpm_range(&self) -> bool {
        self.default_bpm_range.0 > 0 && self.default_bpm_range.0 <= self.default_bpm_range.1
    }

    /// 该流派的主调音阶（取第一个典型音阶）。
    pub fn primary_scale(&self, tonic: crate::pitch::PitchClass) -> Result<Scale, TheoryError> {
        let kind = self
            .typical_scales
            .first()
            .ok_or(TheoryError::ScaleNameUnknown)?;
        Ok(Scale::new(tonic, ScaleKind::parse(kind)?))
    }

    /// 用该流派的第一条典型走向生成小节骨架。
    pub fn sketch(
        &self,
        tonic: crate::pitch::PitchClass,
        bars: u32,
    ) -> Result<Vec<ChordSpan>, TheoryError> {
        let progression = self
            .typical_progressions
            .first()
            .ok_or(TheoryError::EmptyProgression)?;
        let scale = self.primary_scale(tonic)?;
        Progression::parse(progression)?
            .with_meter(self.meter_value())
            .with_bars(bars)?
            .expand(&scale)
    }

    /// 该流派第一条典型走向的和弦序列（不含时间信息）。
    pub fn chords(&self, tonic: crate::pitch::PitchClass) -> Result<Vec<Chord>, TheoryError> {
        let progression = self
            .typical_progressions
            .first()
            .ok_or(TheoryError::EmptyProgression)?;
        let scale = self.primary_scale(tonic)?;
        Progression::parse(progression)?
            .with_bars(4)
            .map(|p| p.chords(&scale))
    }

    /// 该流派登记的典型走向条数。
    #[must_use]
    pub const fn progression_count(&self) -> usize {
        self.typical_progressions.len()
    }

    /// 第 `index` 条登记走向的原文；越界返回 `None`。
    #[must_use]
    pub fn progression_at(&self, index: usize) -> Option<&'static str> {
        self.typical_progressions.get(index).copied()
    }

    /// 该流派登记的典型音阶条数。
    #[must_use]
    pub const fn scale_count(&self) -> usize {
        self.typical_scales.len()
    }

    /// 第 `index` 个登记音阶名的原文；越界返回 `None`。
    #[must_use]
    pub fn scale_name_at(&self, index: usize) -> Option<&'static str> {
        self.typical_scales.get(index).copied()
    }

    /// 第 `index` 个登记音阶（主音为 `tonic`）。
    pub fn scale_at(
        &self,
        tonic: crate::pitch::PitchClass,
        index: usize,
    ) -> Result<Scale, TheoryError> {
        let name = self
            .typical_scales
            .get(index)
            .ok_or(TheoryError::ScaleNameUnknown)?;
        Ok(Scale::new(tonic, ScaleKind::parse(name)?))
    }

    /// 按种子确定性地选一条登记走向。
    pub fn progression_for(&self, seed: u64) -> Result<&'static str, TheoryError> {
        if self.typical_progressions.is_empty() {
            return Err(TheoryError::EmptyProgression);
        }
        let index = crate::derive_index(
            seed,
            GENRE_PROGRESSION_SALT ^ genre_id_salt(self.id),
            self.typical_progressions.len(),
        );
        Ok(self.typical_progressions[index])
    }

    /// 按种子确定性地选一个登记音阶。
    pub fn scale_for(
        &self,
        tonic: crate::pitch::PitchClass,
        seed: u64,
    ) -> Result<Scale, TheoryError> {
        let index = crate::derive_index(
            seed,
            GENRE_SCALE_SALT ^ genre_id_salt(self.id),
            self.typical_scales.len(),
        );
        self.scale_at(tonic, index)
    }

    /// 用第 `index` 条登记走向生成小节骨架（[`GenreRule::sketch`] 的显式索引版）。
    pub fn sketch_at(
        &self,
        tonic: crate::pitch::PitchClass,
        bars: u32,
        index: usize,
    ) -> Result<Vec<ChordSpan>, TheoryError> {
        let progression = self
            .progression_at(index)
            .ok_or(TheoryError::EmptyProgression)?;
        let scale = self.primary_scale(tonic)?;
        Progression::parse(progression)?
            .with_meter(self.meter_value())
            .with_bars(bars)?
            .expand(&scale)
    }

    /// 用第 `index` 条登记走向的和弦序列（[`GenreRule::chords`] 的显式索引版）。
    pub fn chords_at(
        &self,
        tonic: crate::pitch::PitchClass,
        index: usize,
    ) -> Result<Vec<Chord>, TheoryError> {
        let progression = self
            .progression_at(index)
            .ok_or(TheoryError::EmptyProgression)?;
        let scale = self.primary_scale(tonic)?;
        Progression::parse(progression)?
            .with_bars(4)
            .map(|p| p.chords(&scale))
    }

    /// 按种子选走向**与音阶**，再生成小节骨架（一次调用拿到一版编排）。
    pub fn sketch_for(
        &self,
        tonic: crate::pitch::PitchClass,
        bars: u32,
        seed: u64,
    ) -> Result<Vec<ChordSpan>, TheoryError> {
        let progression = self.progression_for(seed)?;
        let scale = self.scale_for(tonic, seed)?;
        Progression::parse(progression)?
            .with_meter(self.meter_value())
            .with_bars(bars)?
            .expand(&scale)
    }

    /// 按种子选走向与音阶，返回和弦序列（[`GenreRule::chords`] 的种子版）。
    pub fn chords_for(
        &self,
        tonic: crate::pitch::PitchClass,
        seed: u64,
    ) -> Result<Vec<Chord>, TheoryError> {
        let progression = self.progression_for(seed)?;
        let scale = self.scale_for(tonic, seed)?;
        Progression::parse(progression)?
            .with_bars(4)
            .map(|p| p.chords(&scale))
    }

    /// 把 [`GenreRule::swing`]（百分数 `f32`）折成 [`crate::swing`] 的千分比整数。
    pub fn swing_permille(&self) -> Result<Option<u16>, TheoryError> {
        let Some(percent) = self.swing else {
            return Ok(None);
        };
        if percent.is_nan() {
            return Err(TheoryError::SwingOutOfRange { value: 0 });
        }
        let clamped = libm::roundf(percent * 10.0).clamp(
            f32::from(crate::swing::SWING_PERMILLE_STRAIGHT),
            f32::from(crate::swing::SWING_PERMILLE_MAX),
        );
        let permille = clamped as u16;
        crate::swing::validate_swing_permille(permille)?;
        Ok(Some(permille))
    }

    /// 用该流派**登记的**拍号与摇摆比例生成节奏网格（每小节 `onsets_per_bar` 个 onset）。
    pub fn rhythm_grid(
        &self,
        bars: u32,
        onsets_per_bar: u32,
    ) -> Result<crate::rhythm::MetricGrid, TheoryError> {
        crate::rhythm::swung_metric_grid(
            self.meter_value(),
            bars,
            onsets_per_bar,
            self.swing_permille()?,
        )
    }

    /// 用该流派**登记的**拍号、摇摆比例与底鼓口径生成鼓组型
    pub fn drum_pattern(
        &self,
        bars: u32,
        onsets_per_bar: u32,
    ) -> Result<Option<crate::drum::DrumPattern>, TheoryError> {
        crate::drum::swung_styled_drum_pattern(
            self.meter_value(),
            bars,
            onsets_per_bar,
            self.swing_permille()?,
            None,
            crate::drum::default_backbeat(self.meter_value()),
            self.drum_style,
        )
    }
}

/// 流派规则表。
macro_rules! g {
    ($id:expr, $zh:expr, $en:expr, $bpm:expr, $m:expr, $p:expr, $s:expr, $sw:expr, $d:expr, $ds:ident, $src:expr) => {
        GenreRule {
            id: $id,
            name_zh: $zh,
            name_en: $en,
            default_bpm_range: $bpm,
            meter: $m,
            typical_progressions: $p,
            typical_scales: $s,
            swing: $sw,
            note_density_hint: $d,
            drum_style: DrumStyle::$ds,
            source: $src,
        }
    };
}

/// 全部流派规则。
#[rustfmt::skip]
pub static GENRES: &[GenreRule] = &[
    g!("gregorian_chant", "格里高利圣咏", "Gregorian chant", (50, 76), (4, 4), &["I-IV-I", "I-vi-IV-I"], &["dorian", "phrygian", "mixolydian", "ionian"], None, (4, 12), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("renaissance_polyphony", "文艺复兴复调", "Renaissance polyphony", (60, 88), (4, 4), &["I-IV-V-I", "I-vi-ii-V"], &["dorian", "ionian", "aeolian"], None, (16, 40), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("baroque_chorale", "巴洛克众赞歌", "Baroque chorale", (56, 84), (4, 4), &["I-IV-V-I", "I-ii-V-I", "I-vi-ii-V-I"], &["major", "natural_minor"], None, (12, 32), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("baroque_fugue", "巴洛克赋格", "Baroque fugue", (66, 104), (4, 4), &["I-V-I", "i-V-i", "I-IV-V-I"], &["major", "natural_minor", "dorian"], None, (24, 64), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("baroque_suite", "巴洛克组曲", "Baroque dance suite", (72, 132), (3, 4), &["I-V-I", "i-VII-VI-VII", "I-IV-V-I"], &["major", "natural_minor"], None, (16, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("classical_sonata", "古典奏鸣曲", "Classical sonata", (80, 132), (4, 4), &["I-V-I", "I-ii-V-I", "I-IV-V-I"], &["major", "natural_minor"], None, (16, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("classical_minuet", "小步舞曲", "Minuet", (108, 132), (3, 4), &["I-V-I", "I-IV-V-I"], &["major", "natural_minor"], None, (12, 32), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("waltz", "圆舞曲", "Waltz", (84, 180), (3, 4), &["I-V-I", "I-IV-V-I", "i-VI-III-VII"], &["major", "natural_minor"], None, (12, 36), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("march", "进行曲", "March", (100, 140), (2, 4), &["I-IV-V-I", "I-V-I"], &["major", "natural_minor"], None, (8, 24), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("romantic_lied", "浪漫主义艺术歌曲", "Romantic Lied", (56, 96), (4, 4), &["I-V-vi-IV", "i-VI-III-VII", "I-vi-ii-V"], &["major", "natural_minor", "harmonic_minor"], None, (12, 36), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("nocturne", "夜曲", "Nocturne", (52, 84), (4, 4), &["I-vi-ii-V", "i-VI-III-VII"], &["major", "natural_minor", "melodic_minor"], None, (16, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("etude", "练习曲", "Étude", (80, 176), (4, 4), &["I-IV-V-I", "i-VII-VI-VII"], &["major", "natural_minor", "chromatic"], None, (32, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("impressionism", "印象主义", "Impressionism", (54, 92), (4, 4), &["I-ii-I", "I-VI-II-V", "i-III-VI-III"], &["whole_tone", "pentatonic_major", "lydian", "dorian"], None, (16, 56), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("impressionist_piano", "印象派钢琴", "Impressionist piano", (50, 88), (4, 4), &["I-IV-I", "I-ii-V-I"], &["whole_tone", "pentatonic_major", "lydian"], None, (20, 64), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("orchestral_film_score", "管弦配乐", "Orchestral film score", (60, 140), (4, 4), &["i-VI-III-VII", "I-V-vi-IV", "i-iv-VII-III"], &["natural_minor", "harmonic_minor", "dorian", "aeolian"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("epic_trailer", "史诗预告片配乐", "Epic trailer music", (70, 130), (4, 4), &["i-VI-III-VII", "i-iv-VI-VII"], &["natural_minor", "harmonic_minor", "phrygian"], None, (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("minimalism", "极简主义", "Minimalism", (72, 160), (4, 4), &["I-IV-I", "i-VII-i"], &["major", "natural_minor", "pentatonic_major", "dorian"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("hymn", "赞美诗", "Hymn", (60, 92), (4, 4), &["I-IV-I-V-I", "I-vi-IV-V"], &["major", "ionian"], None, (8, 24), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("anthem", "颂歌", "Anthem", (64, 108), (4, 4), &["I-IV-V-I", "I-V-vi-IV"], &["major"], None, (8, 28), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("carol", "圣诞颂歌", "Carol", (76, 132), (3, 4), &["I-IV-V-I", "I-vi-ii-V"], &["major", "natural_minor"], None, (8, 24), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("lullaby", "摇篮曲", "Lullaby", (52, 80), (3, 4), &["I-IV-V-I", "I-V-I"], &["major", "pentatonic_major"], None, (4, 16), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("opera_aria", "歌剧咏叹调", "Opera aria", (60, 104), (4, 4), &["I-vi-ii-V", "I-IV-V-I", "i-VI-iv-V"], &["major", "natural_minor", "harmonic_minor"], None, (12, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("operetta", "轻歌剧", "Operetta", (88, 152), (3, 4), &["I-V-I", "I-IV-V-I"], &["major"], Some(56.0), (12, 36), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("ballet", "芭蕾配乐", "Ballet score", (64, 144), (4, 4), &["I-IV-V-I", "i-VI-III-VII"], &["major", "natural_minor", "harmonic_minor"], None, (16, 56), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("passacaglia", "帕萨卡利亚", "Passacaglia", (56, 88), (3, 4), &["i-VII-VI-V", "i-iv-VII-III"], &["natural_minor", "harmonic_minor", "dorian"], None, (16, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("chaconne", "恰空", "Chaconne", (60, 96), (3, 4), &["i-VII-VI-VII", "i-iv-V-i"], &["natural_minor", "harmonic_minor"], None, (16, 56), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("toccata", "托卡塔", "Toccata", (92, 152), (4, 4), &["i-V-i", "I-V-I"], &["natural_minor", "harmonic_minor", "major"], None, (32, 128), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("prelude", "前奏曲", "Prelude", (66, 120), (4, 4), &["I-vi-ii-V-I", "i-VII-VI-VII"], &["major", "natural_minor", "chromatic"], None, (24, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("sonatina", "小奏鸣曲", "Sonatina", (88, 132), (4, 4), &["I-V-I", "I-ii-V-I"], &["major", "natural_minor"], None, (16, 40), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("jazz_swing", "摇摆爵士", "Swing jazz", (120, 260), (4, 4), &["ii-V-I", "I-vi-ii-V"], &["major", "dorian", "mixolydian"], Some(66.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("big_band", "大乐队", "Big band", (110, 220), (4, 4), &["I-vi-ii-V", "ii-V-I"], &["major", "blues", "mixolydian"], Some(66.0), (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("bebop", "比博普", "Bebop", (180, 320), (4, 4), &["ii-V-I", "I-vi-ii-V"], &["major", "dorian", "mixolydian", "blues"], Some(58.0), (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("hard_bop", "硬博普", "Hard bop", (140, 260), (4, 4), &["ii-V-I", "i-iv-i", "I-vi-ii-V"], &["blues", "dorian", "mixolydian", "major"], Some(64.0), (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("cool_jazz", "冷爵士", "Cool jazz", (88, 180), (4, 4), &["ii-V-I", "I-vi-ii-V"], &["major", "dorian", "lydian"], Some(60.0), (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("modal_jazz", "调式爵士", "Modal jazz", (96, 200), (4, 4), &["i-VII", "i-iv", "I-IV"], &["dorian", "mixolydian", "lydian", "aeolian"], Some(60.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("free_jazz", "自由爵士", "Free jazz", (80, 240), (4, 4), &["i-VI", "I-ii"], &["chromatic", "whole_tone", "locrian", "blues"], None, (32, 160), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("bossa_nova", "巴萨诺瓦", "Bossa nova", (96, 140), (4, 4), &["I-vi-ii-V", "ii-V-I", "i-VII-VI-VII"], &["major", "dorian", "natural_minor"], Some(54.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("latin_jazz", "拉丁爵士", "Latin jazz", (120, 220), (4, 4), &["ii-V-I", "i-iv-V-i"], &["major", "dorian", "blues", "mixolydian"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("smooth_jazz", "顺畅爵士", "Smooth jazz", (80, 116), (4, 4), &["ii-V-I", "I-vi-ii-V"], &["major", "dorian"], Some(54.0), (8, 24), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("jazz_waltz", "爵士圆舞曲", "Jazz waltz", (120, 220), (3, 4), &["ii-V-I", "I-vi-ii-V"], &["major", "dorian", "melodic_minor"], Some(62.0), (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("gypsy_jazz", "吉普赛爵士", "Gypsy jazz", (140, 280), (4, 4), &["ii-V-I", "I-vi-ii-V", "i-VII-VI-VII"], &["harmonic_minor", "dorian", "major", "blues"], Some(66.0), (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("ragtime", "拉格泰姆", "Ragtime", (88, 140), (2, 4), &["I-V-I", "I-vi-ii-V"], &["major", "chromatic"], None, (24, 80), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("stride_piano", "跨步钢琴", "Stride piano", (110, 200), (4, 4), &["I-vi-ii-V", "ii-V-I"], &["major", "blues", "chromatic"], Some(62.0), (32, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("boogie_woogie", "布吉伍吉", "Boogie-woogie", (100, 180), (4, 4), &["I-IV-I-V-I", "I-V-IV-I"], &["blues", "major"], Some(62.0), (32, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("blues", "布鲁斯", "Blues", (60, 160), (4, 4), &["I-IV-I-V-I", "i-iv-i-V-i"], &["blues", "pentatonic_minor", "mixolydian"], Some(64.0), (8, 32), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("delta_blues", "三角洲布鲁斯", "Delta blues", (58, 104), (4, 4), &["I-IV-I-V-I", "i-iv-i-V-i"], &["blues", "pentatonic_minor"], Some(58.0), (4, 16), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("chicago_blues", "芝加哥布鲁斯", "Chicago blues", (80, 160), (4, 4), &["I-IV-I-V-I", "I-IV-V-I"], &["blues", "mixolydian", "pentatonic_minor"], Some(62.0), (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("jump_blues", "跳跃布鲁斯", "Jump blues", (130, 220), (4, 4), &["I-IV-I-V-I", "I-vi-ii-V"], &["blues", "major", "mixolydian"], Some(66.0), (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("blues_rock", "布鲁斯摇滚", "Blues rock", (90, 170), (4, 4), &["I-IV-V-I", "i-iv-i"], &["blues", "pentatonic_minor", "mixolydian"], Some(56.0), (12, 40), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("gospel", "福音音乐", "Gospel", (68, 140), (4, 4), &["I-IV-I-V-I", "I-vi-ii-V"], &["major", "pentatonic_major", "blues"], Some(58.0), (12, 48), Metric, SOURCE_COMMON_PRACTICE),
    g!("spiritual", "灵歌", "Spiritual", (60, 104), (4, 4), &["I-IV-I-V-I", "I-V-I"], &["major", "pentatonic_major", "blues"], None, (6, 20), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("work_song", "劳动号子", "Work song", (72, 132), (4, 4), &["I-IV-I", "i-iv-i"], &["pentatonic_minor", "blues", "major"], None, (4, 16), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("field_holler", "田野呼喊", "Field holler", (52, 92), (4, 4), &["I-IV-I", "i-iv-i"], &["blues", "pentatonic_minor"], None, (2, 10), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("soul", "灵魂乐", "Soul", (72, 140), (4, 4), &["I-IV-V-I", "i-VI-III-VII", "I-vi-ii-V"], &["major", "pentatonic_minor", "blues"], Some(56.0), (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("motown", "摩城", "Motown", (100, 148), (4, 4), &["I-vi-ii-V", "I-IV-V-I"], &["major", "pentatonic_major"], None, (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("funk", "放克", "Funk", (90, 130), (4, 4), &["i-VII", "I7-IV7", "i-iv"], &["dorian", "mixolydian", "blues", "pentatonic_minor"], None, (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("p_funk", "P 放克", "P-funk", (96, 128), (4, 4), &["i-VII", "i-iv-VII"], &["dorian", "mixolydian", "blues"], None, (24, 80), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("disco", "迪斯科", "Disco", (112, 132), (4, 4), &["i-VI-III-VII", "I-vi-ii-V", "i-iv-VII-III"], &["natural_minor", "dorian", "major"], None, (24, 64), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("boogie", "布吉舞曲", "Boogie", (108, 136), (4, 4), &["i-VII", "I-IV"], &["natural_minor", "blues"], None, (24, 64), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("contemporary_rnb", "当代 R&B", "Contemporary R&B", (64, 104), (4, 4), &["i-VII-VI-VII", "I-vi-ii-V", "ii-V-I"], &["natural_minor", "major", "dorian"], Some(54.0), (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("neo_soul", "新灵魂乐", "Neo soul", (68, 104), (4, 4), &["ii-V-I", "i-VII-VI-VII", "I-vi-ii-V"], &["dorian", "major", "melodic_minor", "blues"], Some(56.0), (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("quiet_storm", "静夜风暴", "Quiet storm", (60, 92), (4, 4), &["I-vi-ii-V", "ii-V-I"], &["major", "dorian", "natural_minor"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("doo_wop", "嘟喔普", "Doo-wop", (76, 128), (4, 4), &["I-vi-IV-V", "I-vi-ii-V"], &["major"], None, (8, 24), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("rock_and_roll", "摇滚乐", "Rock and roll", (120, 200), (4, 4), &["I-IV-V-I", "I-vi-ii-V", "I-V-vi-IV"], &["major", "blues", "pentatonic_major"], Some(56.0), (12, 40), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("rockabilly", "洛卡比里", "Rockabilly", (140, 220), (4, 4), &["I-IV-V-I", "I-V-I"], &["major", "blues", "pentatonic_major"], Some(58.0), (16, 56), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("surf_rock", "冲浪摇滚", "Surf rock", (120, 176), (4, 4), &["I-IV-V-I", "i-VII-VI-VII"], &["major", "pentatonic_major", "dorian"], None, (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("garage_rock", "车库摇滚", "Garage rock", (120, 180), (4, 4), &["I-IV-V", "i-VII"], &["major", "pentatonic_minor", "blues"], None, (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("psychedelic_rock", "迷幻摇滚", "Psychedelic rock", (76, 140), (4, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["dorian", "mixolydian", "pentatonic_minor"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("progressive_rock", "前卫摇滚", "Progressive rock", (70, 176), (7, 8), &["i-VI-III-VII", "I-vi-ii-V"], &["natural_minor", "dorian", "mixolydian", "whole_tone"], None, (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("hard_rock", "硬摇滚", "Hard rock", (100, 160), (4, 4), &["i-VII-VI-VII", "I-IV-V", "i-iv-VII"], &["pentatonic_minor", "natural_minor", "blues"], None, (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("heavy_metal", "重金属", "Heavy metal", (100, 180), (4, 4), &["i-VII-VI-VII", "i-iv-VII-III"], &["natural_minor", "phrygian", "pentatonic_minor"], None, (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("thrash_metal", "鞭击金属", "Thrash metal", (160, 260), (4, 4), &["i-VII-VI-V", "i-iv-VII-III"], &["natural_minor", "phrygian", "locrian"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("death_metal", "死亡金属", "Death metal", (140, 260), (4, 4), &["i-VI-VII", "i-iv-VII"], &["phrygian", "locrian", "harmonic_minor"], None, (48, 160), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("black_metal", "黑金属", "Black metal", (120, 240), (4, 4), &["i-VI-VII", "i-VII-VI"], &["natural_minor", "phrygian", "locrian"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("doom_metal", "末日金属", "Doom metal", (50, 90), (4, 4), &["i-VI-VII", "i-iv-i"], &["natural_minor", "phrygian", "blues"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("power_metal", "力量金属", "Power metal", (130, 200), (4, 4), &["i-VI-III-VII", "I-V-vi-IV"], &["natural_minor", "harmonic_minor", "major"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("progressive_metal", "前卫金属", "Progressive metal", (90, 200), (7, 8), &["i-VI-III-VII", "i-iv-VII-III"], &["natural_minor", "dorian", "whole_tone", "locrian"], None, (32, 160), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("metalcore", "金属核", "Metalcore", (130, 220), (4, 4), &["i-VI-VII", "i-iv-VII"], &["natural_minor", "phrygian", "blues"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("nu_metal", "新金属", "Nu metal", (80, 140), (4, 4), &["i-VII", "i-iv"], &["natural_minor", "phrygian", "blues"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("punk_rock", "朋克摇滚", "Punk rock", (140, 220), (4, 4), &["I-IV-V", "i-VII-VI-VII"], &["major", "pentatonic_minor", "blues"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("pop_punk", "流行朋克", "Pop punk", (140, 200), (4, 4), &["I-V-vi-IV", "I-IV-V-I"], &["major", "pentatonic_major"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("post_punk", "后朋克", "Post-punk", (110, 170), (4, 4), &["i-VII-VI-VII", "i-iv"], &["natural_minor", "dorian", "phrygian"], None, (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("new_wave", "新浪潮", "New wave", (110, 160), (4, 4), &["I-V-vi-IV", "i-VI-III-VII"], &["major", "natural_minor", "dorian"], None, (16, 56), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("shoegaze", "自赏", "Shoegaze", (76, 130), (4, 4), &["I-IV", "i-VI-III-VII"], &["major", "dorian", "lydian", "pentatonic_major"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("grunge", "垃圾摇滚", "Grunge", (80, 150), (4, 4), &["i-VII-VI-VII", "I-IV-V"], &["pentatonic_minor", "natural_minor", "blues"], None, (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("alternative_rock", "另类摇滚", "Alternative rock", (90, 150), (4, 4), &["i-VI-III-VII", "I-V-vi-IV"], &["natural_minor", "major", "dorian"], None, (16, 56), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("indie_rock", "独立摇滚", "Indie rock", (96, 150), (4, 4), &["I-V-vi-IV", "I-vi-ii-V"], &["major", "dorian", "major"], None, (16, 56), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("math_rock", "数学摇滚", "Math rock", (110, 190), (7, 8), &["I-IV", "i-VI"], &["major", "dorian", "lydian", "whole_tone"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("post_rock", "后摇滚", "Post-rock", (60, 130), (4, 4), &["I-IV-I", "i-VI-III"], &["major", "lydian", "natural_minor", "pentatonic_major"], None, (16, 80), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("emo", "情绪摇滚", "Emo", (110, 180), (4, 4), &["I-V-vi-IV", "i-VI-III-VII"], &["major", "natural_minor", "pentatonic_minor"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("house", "浩室", "House", (118, 130), (4, 4), &["i-VI-III-VII", "i-iv-VII", "I-vi-ii-V"], &["natural_minor", "dorian", "major"], None, (16, 48), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("deep_house", "深度浩室", "Deep house", (110, 125), (4, 4), &["i-iv-VII-III", "ii-V-I"], &["dorian", "natural_minor", "major"], None, (12, 40), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("tech_house", "科技浩室", "Tech house", (122, 130), (4, 4), &["i-VII", "i-iv"], &["natural_minor", "phrygian", "dorian"], None, (24, 64), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("progressive_house", "前卫浩室", "Progressive house", (124, 132), (4, 4), &["i-VI-III-VII", "i-VII-VI-VII"], &["natural_minor", "dorian", "aeolian"], None, (16, 56), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("garage_house", "车库浩室", "Garage house", (120, 132), (4, 4), &["i-VII-VI", "ii-V-I"], &["natural_minor", "dorian", "major"], Some(56.0), (16, 48), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("techno", "铁克诺", "Techno", (125, 150), (4, 4), &["i-VII", "i"], &["natural_minor", "phrygian", "chromatic"], None, (24, 96), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("minimal_techno", "极简铁克诺", "Minimal techno", (120, 132), (4, 4), &["i", "i-VII"], &["natural_minor", "phrygian", "chromatic"], None, (8, 32), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("trance", "迷幻舞曲", "Trance", (128, 145), (4, 4), &["i-VI-III-VII", "i-VII-VI-III"], &["natural_minor", "harmonic_minor", "dorian"], None, (32, 128), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("psytrance", "迷幻出神", "Psytrance", (138, 150), (4, 4), &["i-VII", "i-VI"], &["phrygian", "natural_minor", "harmonic_minor"], None, (48, 160), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("hardstyle", "硬派", "Hardstyle", (145, 160), (4, 4), &["i-VI-III-VII", "i-VII-VI"], &["natural_minor", "harmonic_minor"], None, (32, 96), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("dubstep", "回响贝斯", "Dubstep", (138, 145), (4, 4), &["i-VII", "i-VI"], &["natural_minor", "phrygian", "blues"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("drum_and_bass", "鼓打贝斯", "Drum and bass", (165, 180), (4, 4), &["i-VII-VI", "i-iv"], &["natural_minor", "dorian", "blues"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("jungle", "丛林", "Jungle", (155, 175), (4, 4), &["i-VII", "i-iv"], &["natural_minor", "dorian", "blues"], None, (32, 160), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("breakbeat", "碎拍", "Breakbeat", (120, 145), (4, 4), &["i-VII", "I-IV"], &["natural_minor", "mixolydian", "blues"], None, (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("big_beat", "大节拍", "Big beat", (120, 140), (4, 4), &["i-VII", "i-iv"], &["natural_minor", "mixolydian", "blues"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("trip_hop", "神游舞曲", "Trip hop", (75, 100), (4, 4), &["i-VI-III-VII", "i-iv-VII"], &["natural_minor", "dorian", "pentatonic_minor"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("downtempo", "缓拍", "Downtempo", (70, 110), (4, 4), &["i-VII-VI", "I-vi-ii-V"], &["dorian", "natural_minor", "major"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("ambient", "氛围", "Ambient", (50, 90), (4, 4), &["I", "i-VI"], &["lydian", "dorian", "pentatonic_major", "whole_tone"], None, (2, 16), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("drone", "持续音", "Drone", (40, 76), (4, 4), &["I", "i"], &["dorian", "phrygian", "lydian"], None, (1, 8), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("new_age", "新世纪", "New age", (56, 92), (4, 4), &["I-IV-I", "I-vi-IV"], &["major", "lydian", "pentatonic_major"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("synthwave", "合成器浪潮", "Synthwave", (80, 118), (4, 4), &["i-VI-III-VII", "i-VII-VI-VII"], &["natural_minor", "harmonic_minor", "aeolian"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("vaporwave", "蒸汽波", "Vaporwave", (60, 90), (4, 4), &["I-vi-ii-V", "ii-V-I"], &["major", "dorian", "lydian"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("lo_fi_hip_hop", "低保真嘻哈", "Lo-fi hip hop", (70, 95), (4, 4), &["ii-V-I", "i-VI-III-VII", "I-vi-ii-V"], &["dorian", "major", "natural_minor"], Some(56.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("boom_bap", "布姆巴普", "Boom bap", (85, 100), (4, 4), &["i-VII", "i-iv"], &["natural_minor", "dorian", "pentatonic_minor"], Some(58.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("trap", "陷阱音乐", "Trap", (130, 150), (4, 4), &["i-VI", "i-VII-VI"], &["natural_minor", "harmonic_minor", "phrygian"], None, (16, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("drill", "德里尔", "Drill", (138, 150), (4, 4), &["i-VI", "i-VII"], &["natural_minor", "harmonic_minor", "phrygian"], None, (16, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("grime", "格兰姆", "Grime", (138, 142), (4, 4), &["i-VII", "i-iv"], &["natural_minor", "phrygian", "chromatic"], None, (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("chiptune", "芯片音乐", "Chiptune", (110, 180), (4, 4), &["I-V-vi-IV", "I-IV-V-I"], &["major", "natural_minor", "pentatonic_major"], None, (32, 128), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("video_game_score", "电子游戏配乐", "Video game score", (90, 176), (4, 4), &["I-V-vi-IV", "i-VI-III-VII"], &["major", "natural_minor", "lydian", "dorian"], None, (24, 96), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("pop", "流行", "Pop", (90, 130), (4, 4), &["I-V-vi-IV", "I-vi-IV-V", "vi-IV-I-V"], &["major", "natural_minor"], None, (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("dance_pop", "舞曲流行", "Dance pop", (110, 128), (4, 4), &["I-V-vi-IV", "i-VI-III-VII"], &["major", "natural_minor"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("synth_pop", "合成器流行", "Synth-pop", (100, 140), (4, 4), &["I-V-vi-IV", "i-VI-III-VII"], &["major", "natural_minor", "dorian"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("ballad", "民谣抒情曲", "Ballad", (60, 88), (4, 4), &["I-vi-IV-V", "I-V-vi-IV", "ii-V-I"], &["major", "natural_minor"], None, (6, 24), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("power_ballad", "力量抒情曲", "Power ballad", (64, 92), (4, 4), &["I-V-vi-IV", "i-VI-III-VII"], &["major", "natural_minor"], None, (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("folk", "民谣", "Folk", (80, 140), (4, 4), &["I-IV-V-I", "I-V-I"], &["major", "mixolydian", "dorian", "pentatonic_major"], None, (6, 24), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("americana", "美式民谣", "Americana", (76, 132), (4, 4), &["I-IV-V-I", "I-vi-ii-V"], &["major", "mixolydian", "pentatonic_major"], None, (8, 32), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("country", "乡村", "Country", (80, 140), (4, 4), &["I-IV-V-I", "I-V-vi-IV", "I-vi-ii-V"], &["major", "pentatonic_major", "mixolydian"], Some(56.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("bluegrass", "蓝草", "Bluegrass", (110, 180), (4, 4), &["I-IV-V-I", "I-V-I"], &["major", "pentatonic_major", "blues"], None, (32, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("honky_tonk", "酒馆乡村", "Honky tonk", (100, 150), (4, 4), &["I-IV-V-I", "I-V-I"], &["major", "blues", "pentatonic_major"], Some(58.0), (16, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("outlaw_country", "亡命乡村", "Outlaw country", (84, 136), (4, 4), &["I-IV-V-I", "I-vi-ii-V"], &["major", "mixolydian"], Some(56.0), (8, 32), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("celtic", "凯尔特", "Celtic", (90, 160), (6, 8), &["i-VII-VI-VII", "I-IV-I-V"], &["dorian", "mixolydian", "aeolian", "pentatonic_minor"], None, (24, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("irish_trad", "爱尔兰传统", "Irish traditional", (100, 180), (6, 8), &["i-VII-VI-VII", "I-IV-V-I"], &["dorian", "mixolydian", "ionian", "aeolian"], None, (24, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("jig", "吉格舞曲", "Jig", (110, 160), (6, 8), &["i-VII-VI-VII", "I-IV-V-I"], &["dorian", "mixolydian", "aeolian"], None, (24, 72), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("reel", "里尔舞曲", "Reel", (130, 200), (4, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["dorian", "mixolydian", "ionian"], None, (32, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("scottish_trad", "苏格兰传统", "Scottish traditional", (90, 160), (4, 4), &["I-IV-I-V", "i-VII-VI-VII"], &["mixolydian", "dorian", "pentatonic_major"], None, (24, 72), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("klezmer", "克莱兹梅尔", "Klezmer", (90, 160), (4, 4), &["i-VII-VI-V", "i-iv-VII-III"], &["phrygian", "harmonic_minor", "dorian"], Some(56.0), (16, 64), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("balkan", "巴尔干", "Balkan", (110, 180), (7, 8), &["i-VII-VI-VII", "i-iv-VII"], &["phrygian", "harmonic_minor", "dorian"], None, (24, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("polka", "波尔卡", "Polka", (110, 150), (2, 4), &["I-IV-V-I", "I-V-I"], &["major"], None, (16, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("chanson", "法国香颂", "Chanson", (76, 140), (3, 4), &["i-VI-III-VII", "I-vi-ii-V"], &["major", "natural_minor", "harmonic_minor"], Some(56.0), (8, 32), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("fado", "法多", "Fado", (60, 100), (4, 4), &["i-VII-VI-VII", "i-iv-V-i"], &["natural_minor", "harmonic_minor", "phrygian"], None, (8, 32), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("cabaret", "卡巴莱", "Cabaret", (88, 150), (4, 4), &["I-vi-ii-V", "i-VI-III-VII"], &["major", "natural_minor"], Some(58.0), (12, 48), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("music_hall", "杂耍剧场", "Music hall", (100, 160), (4, 4), &["I-IV-V-I", "I-V-I"], &["major"], None, (12, 40), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("samba", "桑巴", "Samba", (90, 130), (2, 4), &["I-vi-ii-V", "i-VII-VI-VII"], &["major", "dorian", "natural_minor"], None, (32, 96), Metric, SOURCE_COMMON_PRACTICE),
    g!("bossa_nova_brazil", "巴西巴萨诺瓦", "Brazilian bossa nova", (100, 136), (4, 4), &["I-vi-ii-V", "i-VII-VI-VII"], &["major", "dorian", "melodic_minor"], Some(54.0), (16, 56), Metric, SOURCE_COMMON_PRACTICE),
    g!("choro", "肖罗", "Choro", (110, 160), (2, 4), &["I-vi-ii-V", "i-VII-VI-V"], &["major", "harmonic_minor", "dorian"], None, (32, 128), Metric, SOURCE_COMMON_PRACTICE),
    g!("tango", "探戈", "Tango", (60, 120), (4, 4), &["i-VII-VI-V", "i-iv-V-i"], &["natural_minor", "harmonic_minor", "phrygian"], None, (12, 48), Metric, SOURCE_COMMON_PRACTICE),
    g!("milonga", "米隆加", "Milonga", (90, 130), (2, 4), &["i-VII-VI-V", "i-iv-V-i"], &["natural_minor", "harmonic_minor", "dorian"], None, (16, 48), Metric, SOURCE_COMMON_PRACTICE),
    g!("bolero", "波莱罗情歌", "Bolero", (60, 96), (4, 4), &["i-VI-III-VII", "I-vi-ii-V"], &["natural_minor", "major"], None, (8, 32), Metric, SOURCE_COMMON_PRACTICE),
    g!("son_cubano", "古巴颂", "Son cubano", (90, 140), (4, 4), &["I-IV-V-I", "i-VII-VI-VII"], &["major", "dorian", "natural_minor"], None, (16, 64), Metric, SOURCE_COMMON_PRACTICE),
    g!("salsa", "萨尔萨", "Salsa", (150, 220), (4, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["natural_minor", "major", "dorian"], None, (24, 96), Metric, SOURCE_COMMON_PRACTICE),
    g!("merengue", "梅伦格", "Merengue", (120, 180), (2, 4), &["I-IV-V-I", "I-V-I"], &["major", "natural_minor"], None, (24, 80), Metric, SOURCE_COMMON_PRACTICE),
    g!("bachata", "巴恰塔", "Bachata", (110, 150), (4, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["natural_minor", "major"], None, (16, 64), Metric, SOURCE_COMMON_PRACTICE),
    g!("cumbia", "昆比亚", "Cumbia", (85, 120), (4, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["natural_minor", "major", "pentatonic_minor"], None, (16, 64), Metric, SOURCE_COMMON_PRACTICE),
    g!("reggaeton", "雷击顿", "Reggaeton", (88, 100), (4, 4), &["i-VI-III-VII", "i-VII-VI"], &["natural_minor", "harmonic_minor"], None, (16, 64), Metric, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("mariachi", "玛利亚奇", "Mariachi", (90, 150), (3, 4), &["I-IV-V-I", "I-V-I"], &["major", "natural_minor"], None, (12, 48), Metric, SOURCE_COMMON_PRACTICE),
    g!("ranchera", "兰切拉", "Ranchera", (70, 130), (3, 4), &["I-IV-V-I", "i-VII-VI-VII"], &["major", "natural_minor"], None, (8, 32), Metric, SOURCE_COMMON_PRACTICE),
    g!("norteno", "北方音乐", "Norteño", (100, 150), (2, 4), &["I-IV-V-I", "I-V-I"], &["major", "mixolydian"], None, (16, 56), Metric, SOURCE_COMMON_PRACTICE),
    g!("tejano", "特哈诺", "Tejano", (100, 150), (4, 4), &["I-IV-V-I", "i-VII-VI-VII"], &["major", "natural_minor"], None, (16, 56), Metric, SOURCE_COMMON_PRACTICE),
    g!("flamenco", "弗拉门戈", "Flamenco", (90, 220), (4, 4), &["i-VII-VI-V", "i-iv-V-i", "i-VI-VII-i"], &["phrygian", "harmonic_minor", "natural_minor"], None, (24, 128), Metric, SOURCE_COMMON_PRACTICE),
    g!("sevillanas", "塞维亚纳斯", "Sevillanas", (120, 180), (3, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["phrygian", "major", "natural_minor"], None, (16, 56), Metric, SOURCE_COMMON_PRACTICE),
    g!("rumba_flamenca", "弗拉门戈伦巴", "Rumba flamenca", (100, 160), (4, 4), &["i-VII-VI-VII", "i-iv-VII"], &["phrygian", "natural_minor", "harmonic_minor"], None, (24, 80), Metric, SOURCE_COMMON_PRACTICE),
    g!("ska", "斯卡", "Ska", (120, 180), (4, 4), &["I-IV-V-I", "I-vi-ii-V"], &["major", "natural_minor", "blues"], None, (24, 80), Metric, SOURCE_COMMON_PRACTICE),
    g!("rocksteady", "慢摇", "Rocksteady", (76, 110), (4, 4), &["I-vi-ii-V", "i-VII-VI-VII"], &["major", "natural_minor"], None, (12, 40), Metric, SOURCE_COMMON_PRACTICE),
    g!("reggae", "雷鬼", "Reggae", (60, 96), (4, 4), &["I-IV-V-I", "i-VII-VI-VII", "I-vi-ii-V"], &["major", "natural_minor", "pentatonic_minor"], None, (8, 32), Metric, SOURCE_COMMON_PRACTICE),
    g!("dub", "回响", "Dub", (60, 100), (4, 4), &["i-VII", "i-VI-III-VII"], &["natural_minor", "dorian", "pentatonic_minor"], None, (4, 24), Metric, SOURCE_COMMON_PRACTICE),
    g!("dancehall", "舞厅雷鬼", "Dancehall", (90, 120), (4, 4), &["i-VII-VI-VII", "i-VI"], &["natural_minor", "pentatonic_minor"], None, (16, 64), Metric, SOURCE_COMMON_PRACTICE),
    g!("afrobeat", "非洲节拍", "Afrobeat", (95, 130), (4, 4), &["i-VII", "i-iv-VII"], &["dorian", "natural_minor", "pentatonic_minor"], None, (32, 128), Metric, SOURCE_COMMON_PRACTICE),
    g!("highlife", "海莱夫", "Highlife", (100, 150), (4, 4), &["I-IV-V-I", "I-vi-ii-V"], &["major", "pentatonic_major"], None, (24, 80), Metric, SOURCE_COMMON_PRACTICE),
    g!("soukous", "苏库斯", "Soukous", (120, 180), (4, 4), &["I-IV-V-I", "i-VII-VI-VII"], &["major", "dorian", "pentatonic_major"], None, (32, 128), Metric, SOURCE_COMMON_PRACTICE),
    g!("amapiano", "阿玛皮亚诺", "Amapiano", (108, 118), (4, 4), &["i-VII-VI", "i-VI-III-VII"], &["natural_minor", "dorian"], None, (16, 64), FourOnTheFloor, SOURCE_20C_COMMERCIAL_PRACTICE),
    g!("afro_cuban", "非洲古巴", "Afro-Cuban", (100, 180), (4, 4), &["i-VII-VI-VII", "I-IV-V-I"], &["natural_minor", "dorian", "major"], None, (24, 96), Metric, SOURCE_COMMON_PRACTICE),
    g!("raita", "拉伊塔", "Gnawa", (90, 140), (4, 4), &["i-VII", "i-iv"], &["phrygian", "natural_minor", "pentatonic_minor"], None, (24, 96), Metric, SOURCE_COMMON_PRACTICE),
    g!("arabic_maqam", "阿拉伯木卡姆", "Arabic maqam", (70, 160), (4, 4), &["i-VII-VI-V", "i-iv-V-i"], &["phrygian", "harmonic_minor", "dorian"], None, (12, 64), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("turkish_makam", "土耳其马卡姆", "Turkish makam", (70, 160), (4, 4), &["i-VII-VI-V", "i-iv-V-i"], &["phrygian", "harmonic_minor", "dorian"], None, (12, 64), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("persian_dastgah", "波斯达斯特加赫", "Persian dastgah", (60, 140), (4, 4), &["i-VII-VI-V", "i-iv-i"], &["phrygian", "harmonic_minor", "dorian"], None, (8, 48), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("hindustani", "印度斯坦古典", "Hindustani classical", (50, 180), (4, 4), &["I", "i-VII-VI-VII"], &["dorian", "mixolydian", "aeolian", "phrygian"], None, (8, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("carnatic", "卡纳提克古典", "Carnatic classical", (60, 180), (4, 4), &["I", "i-VII-VI-VII"], &["dorian", "mixolydian", "aeolian"], None, (16, 96), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("bollywood", "宝莱坞", "Bollywood", (80, 150), (4, 4), &["i-VI-III-VII", "I-IV-V-I"], &["harmonic_minor", "dorian", "major", "pentatonic_major"], None, (24, 96), Metric, SOURCE_COMMON_PRACTICE),
    g!("bhangra", "邦格拉", "Bhangra", (100, 160), (4, 4), &["i-VII", "I-IV-V-I"], &["mixolydian", "dorian", "pentatonic_major"], None, (32, 128), Metric, SOURCE_COMMON_PRACTICE),
    g!("gamelan", "甘美兰", "Gamelan", (50, 100), (4, 4), &["I", "I-IV"], &["pentatonic_major", "pentatonic_minor"], None, (16, 64), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("pentatonic_east_asian", "东亚五声", "East Asian pentatonic", (56, 120), (4, 4), &["I-IV-I", "I-V-I"], &["pentatonic_major", "pentatonic_minor"], None, (8, 40), Metric, SOURCE_TRADITIONAL_THEORY),
    g!("andean", "安第斯", "Andean", (80, 140), (4, 4), &["i-VII-VI-VII", "i-iv-VII"], &["natural_minor", "pentatonic_minor", "dorian"], None, (16, 64), Metric, SOURCE_TRADITIONAL_THEORY),
];

/// 流派规则库（只读视图 + 确定性索引）。
#[derive(Debug, Clone, Copy, Default)]
pub struct GenreLibrary;

/// ID → `GENRES` 下标的只读索引（[`BTreeMap`]，因此 `ids()` 是字典序）。
fn library_index() -> &'static BTreeMap<&'static str, usize> {
    static INDEX: OnceLock<BTreeMap<&'static str, usize>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = BTreeMap::new();
        for (position, rule) in GENRES.iter().enumerate() {
            map.entry(rule.id).or_insert(position);
        }
        map
    })
}

/// 预先小写化并拼好的搜索文本，与 [`GENRES`] 同下标。
fn search_haystacks() -> &'static [String] {
    static HAYSTACKS: OnceLock<Vec<String>> = OnceLock::new();
    HAYSTACKS.get_or_init(|| {
        GENRES
            .iter()
            .map(|rule| {
                let mut haystack = String::with_capacity(160);
                haystack.push_str(&rule.id.to_ascii_lowercase());
                haystack.push(' ');
                haystack.push_str(&rule.name_en.to_ascii_lowercase());
                haystack.push(' ');
                haystack.push_str(&rule.name_zh.to_ascii_lowercase());
                haystack.push(' ');
                for scale in rule.typical_scales {
                    haystack.push_str(&scale.to_ascii_lowercase());
                    haystack.push(' ');
                }
                for progression in rule.typical_progressions {
                    haystack.push_str(&progression.to_ascii_lowercase());
                    haystack.push(' ');
                }
                haystack
            })
            .collect()
    })
}

impl GenreLibrary {
    /// 全部流派（按登记顺序）。
    #[must_use]
    pub const fn all() -> &'static [GenreRule] {
        GENRES
    }

    /// 当前登记的流派条数。
    #[must_use]
    pub const fn len() -> usize {
        GENRES.len()
    }

    /// 规则库是否为空。
    #[must_use]
    pub const fn is_empty() -> bool {
        GENRES.is_empty()
    }

    /// 按 ID 取流派。
    pub fn get(id: &str) -> Result<&'static GenreRule, TheoryError> {
        let index = library_index()
            .get(id)
            .copied()
            .ok_or(TheoryError::GenreNotFound)?;
        GENRES.get(index).ok_or(TheoryError::GenreNotFound)
    }

    /// 按 ID 取流派，`Option` 版本（不想处理 `Result` 时用）。
    #[must_use]
    pub fn try_get(id: &str) -> Option<&'static GenreRule> {
        library_index().get(id).and_then(|&index| GENRES.get(index))
    }

    /// 全部 ID，按字典序升序（确定性）。
    #[must_use]
    pub fn ids() -> Vec<&'static str> {
        library_index().keys().copied().collect()
    }

    /// 关键词搜索：匹配 ID、中英文名、典型音阶名与走向文本。
    #[must_use]
    pub fn search(keyword: &str) -> Vec<&'static GenreRule> {
        let needle = keyword.trim().to_ascii_lowercase();
        let haystacks = search_haystacks();
        library_index()
            .values()
            .filter_map(|&position| {
                let haystack = haystacks.get(position)?;
                haystack.contains(&needle).then(|| GENRES.get(position))?
            })
            .collect()
    }

    /// 按典型音阶筛选流派。
    #[must_use]
    pub fn by_scale(scale: &str) -> Vec<&'static GenreRule> {
        Self::all()
            .iter()
            .filter(|rule| rule.typical_scales.contains(&scale))
            .collect()
    }

    /// 按来源标记筛选流派（用于许可审计）。
    #[must_use]
    pub fn by_source(source: &str) -> Vec<&'static GenreRule> {
        Self::all()
            .iter()
            .filter(|rule| rule.source == source)
            .collect()
    }

    /// 全部来源标记及其条数（用于 notes 文档与审计）。
    #[must_use]
    pub fn source_histogram() -> BTreeMap<&'static str, usize> {
        let mut histogram = BTreeMap::new();
        for rule in Self::all() {
            *histogram.entry(rule.source).or_insert(0usize) += 1;
        }
        histogram
    }

    /// 按底鼓口径筛选流派（用于审计"哪些流派登记了四踩底鼓"）。
    #[must_use]
    pub fn by_drum_style(style: DrumStyle) -> Vec<&'static GenreRule> {
        Self::all()
            .iter()
            .filter(|rule| rule.drum_style == style)
            .collect()
    }

    /// 全部底鼓口径及其条数（用于 notes 文档与审计）。
    #[must_use]
    pub fn drum_style_histogram() -> BTreeMap<&'static str, usize> {
        let mut histogram = BTreeMap::new();
        for rule in Self::all() {
            *histogram.entry(rule.drum_style.name()).or_insert(0usize) += 1;
        }
        histogram
    }
}


/// 曲风制作配方（将乐理规则与律动模板、招牌音色预设及制作要点联动，借鉴 HEMRecords《装屄系列》）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenreSoundRecipe {
    /// 曲风配方 ID。
    pub genre_id: &'static str,
    /// 中文名。
    pub name_zh: &'static str,
    /// 推荐 BPM 区间。
    pub bpm_range: (u16, u16),
    /// 推荐律动模板 ID（对应 [`crate::swing::BUILTIN_GROOVES`]，为空表示直拍）。
    pub groove_id: Option<&'static str>,
    /// 推荐合成器预设 ID（对应 `yeban-dsp` PolySynth 招牌预设）。
    pub synth_preset: &'static str,
    /// 推荐 808 预设 ID（对应 `yeban-dsp` Bass808 招牌预设，为空表示非 808 导向）。
    pub bass808_preset: Option<&'static str>,
    /// 一句话核心制作要点（去土味与风格辨识度关键）。
    pub production_tip: &'static str,
}

/// 完整 53 种曲风制作配方（对应 HEMRecords 官网《装屄系列》EP 01–53 全目录）。
pub const GENRE_SOUND_RECIPES: &[GenreSoundRecipe] = &[
    GenreSoundRecipe {
        genre_id: "dubstep",
        name_zh: "Dubstep（半拍重低音）",
        bpm_range: (138, 145),
        groove_id: None,
        synth_preset: "reese_bass",
        bass808_preset: Some("trap_sub"),
        production_tip: "半拍军鼓落第 3 拍，120 Hz 以下纯单声道正弦 Sub 与中高频 Wobble/FM 分层处理。",
    },
    GenreSoundRecipe {
        genre_id: "phonk",
        name_zh: "Phonk（孟菲斯暗黑律动）",
        bpm_range: (125, 138),
        groove_id: Some("phonk_bounce"),
        synth_preset: "phonk_bell",
        bass808_preset: Some("phonk_distorted"),
        production_tip: "饱和削波 808 搭配标志性 808 Cowbell 旋律线，母线轻度磁带饱和与压限。",
    },
    GenreSoundRecipe {
        genre_id: "lofi_hiphop",
        name_zh: "Lo-fi Hip-Hop",
        bpm_range: (70, 90),
        groove_id: Some("dilla_drunk"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "用 Shell Voicing 七/九和弦配合微拖拍军鼓与 10 kHz 低通柔和滤波。",
    },
    GenreSoundRecipe {
        genre_id: "uk_garage",
        name_zh: "UK Garage / 2-Step",
        bpm_range: (128, 136),
        groove_id: Some("ukg_2step"),
        synth_preset: "reese_bass",
        bass808_preset: None,
        production_tip: "跳过第 3 拍底鼓制造 2-Step 悬空感，16 分踩镲施加 58–62% 切分摇摆。",
    },
    GenreSoundRecipe {
        genre_id: "techno",
        name_zh: "Acid / Peak-Time Techno",
        bpm_range: (128, 142),
        groove_id: None,
        synth_preset: "acid_303",
        bass808_preset: None,
        production_tip: "四四拍底鼓搭配低通混响 Rumble 低频铺底，303 阶梯滤波随 8 小节推进自动化。",
    },
    GenreSoundRecipe {
        genre_id: "house",
        name_zh: "House",
        bpm_range: (118, 128),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "反拍开镲与底鼓侧链呼吸感是灵魂，Pad/和弦用 Drop-2 排列避免中低频打架。",
    },
    GenreSoundRecipe {
        genre_id: "trap",
        name_zh: "Modern Trap",
        bpm_range: (130, 155),
        groove_id: None,
        synth_preset: "supersaw_lead",
        bass808_preset: Some("trap_sub"),
        production_tip: "32 分/三连音踩镲滚奏搭配长尾 808，确保 Kick 与 808 相位对齐并留出清晰人声频段。",
    },
    GenreSoundRecipe {
        genre_id: "drill",
        name_zh: "UK / NY Drill",
        bpm_range: (138, 146),
        groove_id: Some("ukg_2step"),
        synth_preset: "lofi_rhodes",
        bass808_preset: Some("drill_slide"),
        production_tip: "军鼓偏置落拍（第 3 拍与第 4 拍半）叠加高八度 Legato 滑音 808 与暗色调小调钢琴。",
    },
    GenreSoundRecipe {
        genre_id: "drum_and_bass",
        name_zh: "Drum & Bass",
        bpm_range: (168, 176),
        groove_id: None,
        synth_preset: "reese_bass",
        bass808_preset: None,
        production_tip: "高切分碎拍鼓组（200 Hz 附近军鼓打点）叠加宽广立体声 Reese Bass 与单声道 Sub。",
    },
    GenreSoundRecipe {
        genre_id: "rnb",
        name_zh: "Modern R&B",
        bpm_range: (75, 100),
        groove_id: Some("dilla_drunk"),
        synth_preset: "lofi_rhodes",
        bass808_preset: Some("trap_sub"),
        production_tip: "优先使用大九/小十一延伸和弦与细腻微时值，人声留出 2–4 kHz 呼吸空间。",
    },
    GenreSoundRecipe {
        genre_id: "progressive_house",
        name_zh: "Progressive House",
        bpm_range: (124, 130),
        groove_id: None,
        synth_preset: "supersaw_lead",
        bass808_preset: None,
        production_tip: "每 8/16 小节通过滤波开合与白噪声扫频推高张力，副歌与主歌拉开 ≥ 3 LU 动态反差。",
    },
    GenreSoundRecipe {
        genre_id: "bossa_nova",
        name_zh: "Bossa Nova",
        bpm_range: (110, 132),
        groove_id: Some("bossa_clave"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "用 Bossa Clave 切分与 Shell Voicing 保持轻盈通透，切忌过度母线压限。",
    },
    GenreSoundRecipe {
        genre_id: "disco",
        name_zh: "Disco",
        bpm_range: (114, 126),
        groove_id: Some("mpc_58"),
        synth_preset: "synthwave_bass",
        bass808_preset: None,
        production_tip: "四四拍底鼓搭配八分八度跳动贝斯与弦乐长音，反拍开镲保持明亮脆感。",
    },
    GenreSoundRecipe {
        genre_id: "ambient",
        name_zh: "Ambient（氛围音乐）",
        bpm_range: (60, 90),
        groove_id: None,
        synth_preset: "ambient_pad",
        bass808_preset: None,
        production_tip: "弱化固定节拍，用长尾混响、缓慢滤波漂移和微小颗粒织体塑造空间纵深。",
    },
    GenreSoundRecipe {
        genre_id: "minimal",
        name_zh: "Minimal Techno / House",
        bpm_range: (122, 130),
        groove_id: Some("mpc_58"),
        synth_preset: "acid_303",
        bass808_preset: None,
        production_tip: "做减法留出呼吸空隙，依靠极细微的打击乐声像、力度与滤波包络推动催眠感。",
    },
    GenreSoundRecipe {
        genre_id: "trance",
        name_zh: "Classic Trance",
        bpm_range: (134, 142),
        groove_id: None,
        synth_preset: "supersaw_lead",
        bass808_preset: None,
        production_tip: "16 分滚奏贝斯搭配宽广 Supersaw 琶音，段落过渡善用长 Breakdown 与情绪铺垫。",
    },
    GenreSoundRecipe {
        genre_id: "idm",
        name_zh: "IDM（智能舞曲）",
        bpm_range: (100, 150),
        groove_id: Some("dilla_drunk"),
        synth_preset: "acid_303",
        bass808_preset: None,
        production_tip: "打破 4/4 工整循环，结合 Glitch 切片、不规则节奏密度与非对称音色演进。",
    },
    GenreSoundRecipe {
        genre_id: "french_house",
        name_zh: "French House",
        bpm_range: (118, 126),
        groove_id: Some("mpc_58"),
        synth_preset: "synthwave_bass",
        bass808_preset: None,
        production_tip: "对复古采样循环施加强烈侧链抽吸与带通滤波扫频，高频保留轻微磁带颗粒。",
    },
    GenreSoundRecipe {
        genre_id: "synthwave",
        name_zh: "Synthwave（合成器波）",
        bpm_range: (90, 118),
        groove_id: None,
        synth_preset: "synthwave_bass",
        bass808_preset: None,
        production_tip: "门限混响军鼓搭配 80 年代锯齿波 Bassline 与暖色模拟失谐合唱 Pad。",
    },
    GenreSoundRecipe {
        genre_id: "vaporwave",
        name_zh: "Vaporwave（蒸汽波）",
        bpm_range: (60, 88),
        groove_id: Some("dilla_drunk"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "降速降调切片叠加长厅堂混响、轻微磁带抖动（Wow/Flutter）与低通朦胧感。",
    },
    GenreSoundRecipe {
        genre_id: "gabber",
        name_zh: "Gabber / Hardcore",
        bpm_range: (160, 195),
        groove_id: None,
        synth_preset: "acid_303",
        bass808_preset: Some("phonk_distorted"),
        production_tip: "核心在于过载失真 909 底鼓的谐波尾音（Tail），留出高频锯齿 Lead 穿透空间。",
    },
    GenreSoundRecipe {
        genre_id: "jersey_club",
        name_zh: "Jersey Club",
        bpm_range: (132, 142),
        groove_id: Some("mpc_58"),
        synth_preset: "phonk_bell",
        bass808_preset: Some("trap_sub"),
        production_tip: "标志性五连底鼓（三连拍+两反拍）配合人声切片、床垫吱呀采样与短促停顿。",
    },
    GenreSoundRecipe {
        genre_id: "new_age",
        name_zh: "New Age（新世纪）",
        bpm_range: (68, 96),
        groove_id: None,
        synth_preset: "ambient_pad",
        bass808_preset: None,
        production_tip: "以开阔五度/挂留和弦铺底，叠加自然环境采样与柔和泛音木管/拨弦音色。",
    },
    GenreSoundRecipe {
        genre_id: "future_bass",
        name_zh: "Future Bass",
        bpm_range: (140, 165),
        groove_id: Some("mpc_58"),
        synth_preset: "supersaw_lead",
        bass808_preset: Some("trap_sub"),
        production_tip: "高延伸七/九和弦锯齿波叠层配合 LFO 抖动滤波与人声切片主旋律，Sub 独立单声道。",
    },
    GenreSoundRecipe {
        genre_id: "hip_hop",
        name_zh: "Hip-Hop",
        bpm_range: (84, 102),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: Some("trap_sub"),
        production_tip: "重鼓组瞬态与采样切片之间的留白，贝斯线紧扣底鼓落点并避开人声基频。",
    },
    GenreSoundRecipe {
        genre_id: "trip_hop",
        name_zh: "Trip-Hop",
        bpm_range: (74, 96),
        groove_id: Some("dilla_drunk"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "拖沓沉重的慢拍碎鼓搭配黑胶噪点、深沉模拟贝斯与电影感暗色弦乐。",
    },
    GenreSoundRecipe {
        genre_id: "city_pop",
        name_zh: "City Pop（都市流行）",
        bpm_range: (106, 124),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "王道 4536/251 走向升级大七与附属属七和弦，搭配 Slap Bass 与明亮铜管点缀。",
    },
    GenreSoundRecipe {
        genre_id: "hyperpop",
        name_zh: "Hyperpop",
        bpm_range: (145, 178),
        groove_id: None,
        synth_preset: "supersaw_lead",
        bass808_preset: Some("phonk_distorted"),
        production_tip: "极端音高修正/共振峰上移人声配合超压缩过载 808、高频金属瞬态与跳跃转场。",
    },
    GenreSoundRecipe {
        genre_id: "happy_hardcore",
        name_zh: "Happy Hardcore",
        bpm_range: (165, 178),
        groove_id: None,
        synth_preset: "supersaw_lead",
        bass808_preset: None,
        production_tip: "高速四四拍重底鼓叠加升调钢琴切片、明快大调副歌旋律与高频白噪声冲击。",
    },
    GenreSoundRecipe {
        genre_id: "afrobeat",
        name_zh: "Afrobeat / Afropop",
        bpm_range: (98, 118),
        groove_id: Some("bossa_clave"),
        synth_preset: "lofi_rhodes",
        bass808_preset: Some("trap_sub"),
        production_tip: "用 3-3-2 / Clave 多重切分构建弹跳律动，搭配温暖木琴/吉他拨奏与沙锤铺底。",
    },
    GenreSoundRecipe {
        genre_id: "boom_bap",
        name_zh: "Boom Bap",
        bpm_range: (84, 96),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "MPC 58–62% 摇摆配合清脆有胸腔感的底鼓/军鼓，低通过滤的爵士切片奠定氛围。",
    },
    GenreSoundRecipe {
        genre_id: "g_funk",
        name_zh: "G-Funk",
        bpm_range: (88, 102),
        groove_id: Some("mpc_58"),
        synth_preset: "g_funk_lead",
        bass808_preset: Some("trap_sub"),
        production_tip: "高音区带滑音（Portamento）单音正弦/锯齿主奏搭配厚实弹性贝斯与电钢琴和弦。",
    },
    GenreSoundRecipe {
        genre_id: "baile_funk",
        name_zh: "Baile Funk（巴西放克）",
        bpm_range: (126, 138),
        groove_id: Some("bossa_clave"),
        synth_preset: "phonk_bell",
        bass808_preset: Some("phonk_distorted"),
        production_tip: "以经典 Tamborzão 三连切分鼓型为骨架，配合干脆低频冲击与短促口号人声采样。",
    },
    GenreSoundRecipe {
        genre_id: "miami_bass",
        name_zh: "Miami Bass",
        bpm_range: (124, 136),
        groove_id: None,
        synth_preset: "acid_303",
        bass808_preset: Some("trap_sub"),
        production_tip: "TR-808 超长衰减 Sub 底鼓配碎拍电子拍手，高能量派对律动保持干爽混音。",
    },
    GenreSoundRecipe {
        genre_id: "uplifting_trance",
        name_zh: "Uplifting Trance",
        bpm_range: (136, 142),
        groove_id: None,
        synth_preset: "supersaw_lead",
        bass808_preset: None,
        production_tip: "情绪大起大落，Breakdown 极度开阔，Drop 靠宽广立体声 Lead 与滚奏 Sub 释放。",
    },
    GenreSoundRecipe {
        genre_id: "psy_trance",
        name_zh: "Psy Trance（迷幻出神）",
        bpm_range: (136, 148),
        groove_id: None,
        synth_preset: "acid_303",
        bass808_preset: None,
        production_tip: "严丝合缝的十六分 K-B-B-B 滚奏贝斯，Kick 与 Bass 相位锁死，声场充满快速 FM 扫频。",
    },
    GenreSoundRecipe {
        genre_id: "funk",
        name_zh: "Funk（放克）",
        bpm_range: (98, 120),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "强调每一小节重拍 One，十六分切分吉他与 Slap Bass 严格留出打击乐空隙。",
    },
    GenreSoundRecipe {
        genre_id: "soul",
        name_zh: "Soul（灵魂乐）",
        bpm_range: (78, 108),
        groove_id: Some("dilla_drunk"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "温暖模拟饱和与真实动态起伏，和弦善用小七与挂留过渡，突出人声情感张力。",
    },
    GenreSoundRecipe {
        genre_id: "neo_soul",
        name_zh: "Neo-Soul",
        bpm_range: (74, 96),
        groove_id: Some("dilla_drunk"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "半醉微拖拍律动搭配非功能性大九/小十一和弦滑行，电钢琴多用轻柔颤音。",
    },
    GenreSoundRecipe {
        genre_id: "rage",
        name_zh: "Rage（狂暴电子说唱）",
        bpm_range: (136, 155),
        groove_id: None,
        synth_preset: "shoegaze_wall",
        bass808_preset: Some("phonk_distorted"),
        production_tip: "明亮厚重失谐 Supersaw 主导和声墙，底鼓/808 强力削波顶起能量，高频留白给人声。",
    },
    GenreSoundRecipe {
        genre_id: "tech_house",
        name_zh: "Tech House",
        bpm_range: (124, 130),
        groove_id: Some("mpc_58"),
        synth_preset: "acid_303",
        bass808_preset: None,
        production_tip: "紧实短促的低频鼓组与极简滚动贝斯是核心，每 8 小节用打击乐加减保持律动新鲜。",
    },
    GenreSoundRecipe {
        genre_id: "deep_house",
        name_zh: "Deep House",
        bpm_range: (118, 124),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "深沉柔和的 Sub Bass 与低通闷音小七和弦 Stab，混响尾音保持克制避免浑浊。",
    },
    GenreSoundRecipe {
        genre_id: "reggae",
        name_zh: "Reggae（雷鬼）",
        bpm_range: (68, 92),
        groove_id: Some("mpc_58"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "One-Drop 鼓型强调第 3 拍重音，反拍吉他/键盘 Skank 切奏，Dub 延迟制造空间。",
    },
    GenreSoundRecipe {
        genre_id: "reggaeton",
        name_zh: "Reggaeton（雷鬼顿）",
        bpm_range: (88, 102),
        groove_id: None,
        synth_preset: "phonk_bell",
        bass808_preset: Some("trap_sub"),
        production_tip: "标志性 Dembow 节奏（底鼓四四拍 + 切分军鼓），低音干净集中并突出人声节奏感。",
    },
    GenreSoundRecipe {
        genre_id: "neurofunk",
        name_zh: "Neurofunk",
        bpm_range: (170, 176),
        groove_id: None,
        synth_preset: "reese_bass",
        bass808_preset: None,
        production_tip: "高频精准瞬态碎拍搭配带通/陷波多段滤波动态扭曲的 Reese Bass 调制。",
    },
    GenreSoundRecipe {
        genre_id: "liquid_funk",
        name_zh: "Liquid Funk",
        bpm_range: (170, 176),
        groove_id: None,
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "高速流畅 Breakbeat 叠加温暖电钢琴、流畅女声切片与圆润饱满的正弦低频。",
    },
    GenreSoundRecipe {
        genre_id: "new_jack_swing",
        name_zh: "New Jack Swing",
        bpm_range: (98, 114),
        groove_id: Some("new_jack_swing"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "标志性重度 16 分摇摆鼓机（62–66%），搭配清亮 FM 铜管/键盘打击与弹性贝斯。",
    },
    GenreSoundRecipe {
        genre_id: "cloud_rap",
        name_zh: "Cloud Rap",
        bpm_range: (118, 142),
        groove_id: None,
        synth_preset: "ambient_pad",
        bass808_preset: Some("trap_sub"),
        production_tip: "空灵超长混响 Pad 与梦幻合唱人声漂浮在稀疏 Trap 鼓组与深沉 808 之上。",
    },
    GenreSoundRecipe {
        genre_id: "samba",
        name_zh: "Samba（桑巴）",
        bpm_range: (96, 116),
        groove_id: Some("bossa_clave"),
        synth_preset: "lofi_rhodes",
        bass808_preset: None,
        production_tip: "Surdo 低音鼓强调第 2 拍重拍，密集切分打击乐声像左右拉开营造狂欢层次。",
    },
    GenreSoundRecipe {
        genre_id: "post_rock",
        name_zh: "Post-Rock（后摇）",
        bpm_range: (72, 128),
        groove_id: None,
        synth_preset: "ambient_pad",
        bass808_preset: None,
        production_tip: "通过极慢的动态渐强（安静清音吉他分解到过载音墙爆发）制造情绪巅峰。",
    },
    GenreSoundRecipe {
        genre_id: "shoegaze",
        name_zh: "Shoegaze（自赏摇滚）",
        bpm_range: (88, 132),
        groove_id: None,
        synth_preset: "shoegaze_wall",
        bass808_preset: None,
        production_tip: "大量延迟、混响与法兹失真将吉他融为朦胧音墙，人声轻柔融入中频混音内部。",
    },
    GenreSoundRecipe {
        genre_id: "colour_bass",
        name_zh: "Colour Bass",
        bpm_range: (140, 152),
        groove_id: None,
        synth_preset: "reese_bass",
        bass808_preset: Some("trap_sub"),
        production_tip: "用 Vocoder / 共振滤波器把金属感重低音调制到目标调性和弦上，兼具凶猛与色彩。",
    },
    GenreSoundRecipe {
        genre_id: "post_punk",
        name_zh: "Post-Punk（后朋克）",
        bpm_range: (116, 146),
        groove_id: None,
        synth_preset: "synthwave_bass",
        bass808_preset: None,
        production_tip: "冰冷直线型高音区拨片贝斯驱动旋律，吉他叠加浓重合唱与锐利高频延迟。",
    },
];

/// 按曲风 ID 查询精选制作配方（O(1) `OnceLock` 索引）。
#[must_use]
pub fn genre_sound_recipe(genre_id: &str) -> Option<&'static GenreSoundRecipe> {
    use std::collections::HashMap;
    static RECIPE_INDEX: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    let map = RECIPE_INDEX.get_or_init(|| {
        GENRE_SOUND_RECIPES
            .iter()
            .enumerate()
            .map(|(i, r)| (r.genre_id, i))
            .collect()
    });
    map.get(genre_id).map(|&i| &GENRE_SOUND_RECIPES[i])
}

#[cfg(test)]
mod hem_genre_recipe_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_53_hem_genre_recipes_are_valid_and_unique() {
        assert_eq!(GENRE_SOUND_RECIPES.len(), 53);
        let mut seen = HashSet::new();
        for recipe in GENRE_SOUND_RECIPES {
            assert!(
                seen.insert(recipe.genre_id),
                "duplicate genre_id: {}",
                recipe.genre_id
            );
            assert!(recipe.bpm_range.0 > 0 && recipe.bpm_range.0 <= recipe.bpm_range.1);
            if let Some(gid) = recipe.groove_id {
                assert!(
                    crate::swing::groove_template(gid).is_some(),
                    "unknown groove_id `{gid}` for genre `{}`",
                    recipe.genre_id
                );
            }
            assert!(
                matches!(
                    recipe.synth_preset,
                    "acid_303"
                        | "reese_bass"
                        | "supersaw_lead"
                        | "lofi_rhodes"
                        | "phonk_bell"
                        | "g_funk_lead"
                        | "ambient_pad"
                        | "shoegaze_wall"
                        | "synthwave_bass"
                ),
                "unknown synth_preset `{}` for genre `{}`",
                recipe.synth_preset,
                recipe.genre_id
            );
            if let Some(b808) = recipe.bass808_preset {
                assert!(
                    matches!(
                        b808,
                        "trap_sub" | "drill_slide" | "phonk_distorted" | "amapiano_log_drum"
                    ),
                    "unknown bass808_preset `{b808}` for genre `{}`",
                    recipe.genre_id
                );
            }
            assert_eq!(genre_sound_recipe(recipe.genre_id), Some(recipe));
        }
    }
}
