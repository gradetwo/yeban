//! 罗马数字级数走向与 960 PPQ 整数展开 [ROAD-M4-003]。
//!
//! ## 记号
//!
//! [`Degree`] 表示一个级数和弦：
//!
//! ```text
//! [变音记号] <罗马数字> [七度/挂留/加音后缀]
//! ```
//!
//! - 大小写决定三和弦性质：`I` 大三、`ii` 小三、`vii°` 减三、`III+` 增三。
//! - 后缀 `7` / `maj7` / `ø` / `°` / `add9` / `sus4` / `6` / `9` 与
//!   [`crate::chord::ChordKind`] 的视频写法同源，走同一张后缀表。
//! - 前缀变音记号 `b` / `#`（也接受 `♭` / `♯`），例如 `bVII`、`#iv°`。
//! - 无后缀时按**调内自然三和弦**定性质：C 大调的 `vii` 自动成为 `B°`，
//!   A 和声小调的 `V` 自动成为 `E`（大三，而不是自然小调的 `Em`）。
//!
//! ## tick 纪律
//!
//! 展开结果全部是 **960 PPQ 整数 tick**，没有任何浮点拍号：
//! `ticks_per_bar = PPQ * 4 / denominator * numerator`（四分音符 = 960 tick）。

use crate::chord::{Chord, ChordKind, Tonality};
use crate::error::TheoryError;
use crate::scale::{Scale, ScaleKind};

/// 展开结果的最小时间分辨率：一个 16 分音符 = 240 tick。
///
/// 任何展开出来的和弦时值都是它的整数倍，因此所有 `start_tick` 都落在
/// 16 分音符网格上（960 PPQ ÷ 4）。这比"整数 tick 但落在 1/3 拍上"更可用：
/// 卷帘、量化与 MIDI 导出都以 16 分音符为基本格。
pub const MIN_DURATION_TICKS: u64 = PPQ / 4;

/// 每四分音符的 tick 数。
///
/// 与 `yeban-model` 的 `MODEL-AST-001` 同值。本 crate 不能依赖 `yeban-model`
/// （会形成多余的 crate 依赖方向），因此这里独立声明同一个常量，并在测试里
/// 断言两者相等由集成测试负责（见 `docs/ledger/theory-core-notes.md`）。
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
    ///
    /// # Errors
    ///
    /// 分子为 0、分母不是 2 的幂时返回 [`TheoryError::ZeroBars`]。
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
    ///
    /// 分母为 0 的拍号只能由公有字段绕过 [`Meter::new`] 得到，此时返回 `0`
    /// （"没有时长"）而不是 panic —— 除数是入参，而本 crate 的计算路径承诺
    /// 绝不 panic。其余输入（含非 2 的幂的分母）的读数与旧口径**逐位相同**。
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
///
/// **必须先匹配 `VII` 再匹配 `V`**，否则 `VII` 会被贪婪地切成 `V` + 未知后缀。
const ROMAN_MATCH_ORDER: [&str; 7] = ["VII", "III", "VI", "IV", "II", "V", "I"];

impl Degree {
    /// 构造一个级数（无变音记号、无显式后缀，性质由大小写符号给出）。
    ///
    /// # Errors
    ///
    /// `degree` 不在 `1..=7` 时返回 [`TheoryError::DegreeNumberOutOfRange`]。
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
    ///
    /// # Errors
    ///
    /// 语法不合法时返回 [`TheoryError::DegreeSymbolUnknown`]，数字越界时返回
    /// [`TheoryError::DegreeNumberOutOfRange`]，前缀变音记号的绝对值超过
    /// `i8` 能表达的范围时也返回 [`TheoryError::DegreeSymbolUnknown`]
    /// （**拒绝**，不回绕）。
    pub fn parse(text: &str) -> Result<Self, TheoryError> {
        let trimmed = text.trim();
        let mut body = trimmed;
        // 累加在 `i32` 上做：前缀变音记号的个数就是输入长度，`i8` 会在第 129 个
        // 降号（或第 128 个升号）上溢出（debug 与开启溢出检查的 release 档都
        // panic；Cargo 默认关闭检查的 release 档回绕成 `Ok(127)` 这种错值）。
        // `accidental` 是 `i8`，因此只在**装不下**时拒绝；装得下的输入与旧口径
        // 逐位相同（含 `b` ×128 ⇒ `-128` 这条旧码不 panic 的边界）。
        let mut accidental: i32 = 0;
        // 前缀变音记号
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
        // 罗马数字本体：取最长的前缀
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
        // 显式性质记号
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

    /// 调内叠置三度的三和弦性质。
    ///
    /// 交给 [`Scale::triad_quality`] 计算：那里用"八度累计音程"而不是
    /// 取模后的音级差，避免跨八度时算错三度/五度。
    fn diatonic_quality(key: &Scale, degree: u8) -> RomanQuality {
        match key.triad_quality(u16::from(degree - 1)) {
            ChordKind::Major => RomanQuality::Major,
            ChordKind::Minor => RomanQuality::Minor,
            ChordKind::Diminished => RomanQuality::Diminished,
            ChordKind::Augmented => RomanQuality::Augmented,
            ChordKind::HalfDiminished7 => RomanQuality::HalfDiminished,
            _ => RomanQuality::Major,
        }
    }

    /// 在给定调上求出具体和弦。
    ///
    /// 变音记号作用在音阶音级上；性质优先级为
    /// 显式后缀 > 调内自然三和弦 > 罗马数字大小写。
    #[must_use]
    pub fn to_chord(self, key: &Scale) -> Chord {
        let base = self.degree - 1;
        let pc = key.degree_pitch_class(u16::from(base)).unwrap_or(key.tonic);
        let root = pc.transpose(i16::from(self.accidental));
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
        } else if self.accidental == 0 {
            let quality = Self::diatonic_quality(key, self.degree);
            // 罗马数字大小写与调内性质冲突时，以调内性质为准（例如和声小调的 V）。
            match (quality, self.quality) {
                // 调内是大三，而作曲家写了大写字母：大三（最常见）。
                (RomanQuality::Major, _) => RomanQuality::Major,
                // 调内是减/增：以调内性质为准（例如和声小调的 vii° 与 III+）。
                (RomanQuality::Diminished, _) => RomanQuality::Diminished,
                (RomanQuality::Augmented, _) => RomanQuality::Augmented,
                // 调内是小三，而作曲家写了大写字母（例如和声小调的 V）：
                // 尊重显式大写，做成大三和弦。
                (RomanQuality::Minor, RomanQuality::Major | RomanQuality::Augmented) => {
                    RomanQuality::Major
                }
                (RomanQuality::Minor, _) => RomanQuality::Minor,
                // 调内半减七（例如和声小调的第二级七和弦）：三和弦按减三处理。
                (RomanQuality::HalfDiminished, _) => RomanQuality::Diminished,
            }
            .triad_kind()
        } else {
            // 变音后的级数用"大小写 + 半音数"定性质，与调内音阶无关。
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
    ///
    /// # Errors
    ///
    /// `degrees` 为空时返回 [`TheoryError::EmptyProgression`]；`bars` 为 0 或
    /// `meter` 不是合法拍号（见 [`Meter::new`]）时返回 [`TheoryError::ZeroBars`]。
    pub fn new(degrees: Vec<Degree>, meter: Meter, bars: u32) -> Result<Self, TheoryError> {
        if degrees.is_empty() {
            return Err(TheoryError::EmptyProgression);
        }
        if bars == 0 {
            return Err(TheoryError::ZeroBars);
        }
        // 借用 `Meter::new` 的校验：`Meter` 的字段是公有的，调用方可以绕过它的
        // 构造器；分母为 0 的拍号会让 `ticks_per_bar` 的整除无法定义。
        Meter::new(meter.numerator, meter.denominator)?;
        Ok(Self {
            degrees,
            meter,
            bars,
        })
    }

    /// 解析 `"I-V-vi-IV"` / `"ii V I"` / `"i, VI, III, VII"` / `"I|V|vi|IV"`。
    ///
    /// 分隔符接受 `-`、空格、`,`、`|`、`·`；首尾空白忽略。
    ///
    /// # Errors
    ///
    /// 任一级数不合法，或结果为空时返回对应错误。
    pub fn parse(text: &str) -> Result<Self, TheoryError> {
        let mut degrees = Vec::new();
        for token in progression_tokens(text) {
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
    ///
    /// # Errors
    ///
    /// `bars` 为 0 时返回 [`TheoryError::ZeroBars`]。
    pub fn with_bars(mut self, bars: u32) -> Result<Self, TheoryError> {
        if bars == 0 {
            return Err(TheoryError::ZeroBars);
        }
        self.bars = bars;
        Ok(self)
    }

    /// 设置拍号。
    ///
    /// 本函数是 `const fn` 且不返回 `Result`（`Progression` 的字段对外不可见，
    /// 日常入口是 [`Progression::parse`]），因此它**不**校验拍号：非法拍号由
    /// [`Progression::expand`] 以 [`TheoryError::ZeroBars`] 拒绝，
    /// [`Progression::ticks_per_bar`] 与 [`Progression::total_ticks`] 给 `0`。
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
    ///
    /// 展开规则（**确定性、无随机**，全部落在整数网格上，绝无浮点拍）：
    ///
    /// 1. **每小节一个和弦（级数循环）**：`degrees.len() <= bars` 时，级数按顺序
    ///    循环取用填满每一小节。例如 `ii-V-I` 铺 4 小节 → `ii` `V` `I` `ii`，
    ///    每个和弦恰好 1 小节。
    /// 2. **按四分音符拍均分**：级数比小节多、但仍放得下"每级至少一拍"时，
    ///    把整段时长按拍（960 tick）均分给各级，余数从前面的级数开始各多一拍。
    /// 3. **按 16 分音符均分**：连"每级一拍"都放不下时，退化到
    ///    [`MIN_DURATION_TICKS`]（240 tick）网格。
    /// 4. **放不下就报错**：级数多到连 16 分音符网格都不够（
    ///    `degrees.len() > total_ticks / MIN_DURATION_TICKS`）时返回
    ///    [`TheoryError::ProgressionTooDense`]，绝不静默丢弃级数或产出零长度区段。
    ///
    /// 任何情况下输出都满足：按 `start_tick` 严格升序、相邻区段无空隙无重叠、
    /// `duration_ticks` 恒为正且是 [`MIN_DURATION_TICKS`] 的整数倍，
    /// 总和恒等于 [`Progression::total_ticks`]。
    ///
    /// # Errors
    ///
    /// 走向为空时返回 [`TheoryError::EmptyProgression`]；拍号非法（分母为 0，
    /// 只能由 [`Progression::with_meter`] 灌进来）时返回 [`TheoryError::ZeroBars`]；
    /// 过密时返回 [`TheoryError::ProgressionTooDense`]。
    pub fn expand(&self, key: &Scale) -> Result<Vec<ChordSpan>, TheoryError> {
        if self.degrees.is_empty() {
            return Err(TheoryError::EmptyProgression);
        }
        // `with_meter` 不返回 `Result`，因此非法拍号在这里也要拒绝：否则
        // `ticks_per_bar` 的整除会退化（分母为 0 时旧码 panic），而"时值恒为正、
        // 首尾相接"这两条不变量在总时长为 0 时会同时失效。
        Meter::new(self.meter.numerator, self.meter.denominator)?;
        let ticks_per_bar = self.ticks_per_bar();
        let total = self.total_ticks();
        let bars = u64::from(self.bars);
        let degrees = self.degrees.len();
        let mut spans = Vec::new();
        let mut current_tick = 0u64;

        if u64::from(self.bars) >= degrees as u64 {
            // 规则 1：每小节一个级数，级数循环取用。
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
            // 规则 2/3：按拍，再退到 16 分音符。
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
///
/// 除不尽时，**前面的份**各多拿一个 `unit`（余数从头分配，而不是全塞给最后一份）。
/// `total` 不是 `unit` 的整数倍、或 `parts * unit > total` 时返回 `None`，
/// 由调用方决定退化到更细的网格还是报错。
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
    /// [`expand_chord_symbols`]）。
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
///
/// # Errors
///
/// 走向文本非法、`bars` 为 0 时返回错误。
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
/// 一份，⛔ 两处各写一份分隔符表）。
///
/// 分隔符：`-`、空格、`\t`、`,`、`|`、`·`（U+00B7）、`–`（U+2013）；连续分隔符
/// 折叠，首尾空白忽略；返回**保序**的非空词。
fn progression_tokens(text: &str) -> Vec<String> {
    text.split(['-', ' ', '\t', ',', '|', '\u{00b7}', '\u{2013}'])
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 把**绝对和弦符号**走向（`"Dm7-G7-Cmaj7"`、`"F#m7b5 B7 Em"` 一类文本）展开成
/// 整数 tick 的 [`ChordSpan`]。
///
/// 与 [`Progression::parse`] 同一份分词规则（[`progression_tokens`]），每个词交给
/// [`Chord::from_symbol`]（根音 = 字母音名 + 变音记号，后缀 = [`crate::chord::ChordKind`]
/// 的后缀表，斜杠低音照单全收）。
///
/// 时值分配与 [`Progression::expand`] 逐条同规则：和弦数 ≤ 小节数时每小节一个、
/// 循环取用；否则按四分音符拍均分，再退 [`MIN_DURATION_TICKS`] 网格；放不下时报
/// [`TheoryError::ProgressionTooDense`]。符号走向**不依赖调式**（每个符号自带根音与
/// 性质）⇒ 本函数不需要 `key`，区段的 `degree` 一律 `None`（没有"原始级数"可填，
/// ⛔ 不拿调内最近级数冒充）。
///
/// # Errors
///
/// 任一词不是合法和弦符号时原样透出 [`Chord::from_symbol`] 的错误；结果为空时
/// [`TheoryError::EmptyProgression`]；`bars == 0` 或拍号非法时
/// [`TheoryError::ZeroBars`]；过密时 [`TheoryError::ProgressionTooDense`]。
pub fn expand_chord_symbols(
    text: &str,
    meter: Meter,
    bars: u32,
) -> Result<Vec<ChordSpan>, TheoryError> {
    let tokens = progression_tokens(text);
    if tokens.is_empty() {
        return Err(TheoryError::EmptyProgression);
    }
    let chords = tokens
        .iter()
        .map(|token| Chord::from_symbol(token))
        .collect::<Result<Vec<_>, _>>()?;
    // 与 `Progression::expand` 同一个前置校验：`bars`/`meter` 不合法时先拒。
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
        // 规则 1：每小节一个和弦，循环取用（与 `expand` 逐条相同）。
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
        // 规则 2/3/4：按拍、退 16 分、放不下报错（与 `expand` 逐条相同）。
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
