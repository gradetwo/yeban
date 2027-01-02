//! MusicXML (`.musicxml`) 的**只读**导入 MVP：手写极简 pull parser，**零新依赖**。

use std::collections::BTreeMap;

use crate::midi::{
    DEFAULT_PPQ, MidiAuxEventCounts, MidiAuxEventKind, MidiFormat, MidiTempo, ParsedLyric,
    ParsedMidi, ParsedNote, ParsedTrackName,
};

/// 解析时使用的**默认力度**（无任何 `<dynamics>` / `<sound dynamics>` 时的初值；
/// 与模型缺省力度 `yeban_model::music::DEFAULT_VELOCITY = 100` 是两回事，故带域前缀）。
pub const MUSICXML_DEFAULT_VELOCITY: u8 = 80;

/// 元素嵌套深度上限（超过 ⇒ [`MusicXmlError::DepthExceeded`]）。
pub const MAX_DEPTH: usize = 256;

/// 纯文本 MusicXML 输入的字节上限（32 MiB，ISS-MYBOSQ0J-C30580）：
/// 超过 ⇒ 解析前 [`MusicXmlError::InputTooLarge`] 响亮拒绝，不改工程。
/// 与 MCP `read_bounded` 及 `.mxl` 解压条目上限同口径，单一定义多处复用。
pub const MAX_MUSICXML_BYTES: usize = 32 * 1024 * 1024;

/// 单个文本元素（`part-name` / 标题 / 歌词 / 数字字段等）修剪后的字节上限：
/// 超过 ⇒ [`MusicXmlError::TextTooLong`]，不得生成千万字符轨名。
pub const MAX_MUSICXML_TEXT_BYTES: usize = 4096;

/// 一个导入的音符（960 PPQ）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MusicXmlNote {
    /// MIDI 音高 0..=127。
    pub key: u8,
    /// MIDI 力度：随最近的 `<dynamics>` / `<sound dynamics>` 变化；默认 [`MUSICXML_DEFAULT_VELOCITY`]。
    pub velocity: u8,
    /// 起始绝对 tick（960 PPQ）。
    pub start_tick: u64,
    /// 时值（tick，非零：零时值的音符不产生）。
    pub duration_ticks: u64,
    /// MusicXML 的 `<voice>` 文本（缺省 1）。
    pub voice: u16,
    /// MusicXML 的 `<staff>` 文本（缺省 1）。
    pub staff: u16,
}

impl MusicXmlNote {
    /// 结束 tick（`start_tick + duration_ticks`）。
    #[must_use]
    pub const fn end_tick(self) -> u64 {
        self.start_tick.saturating_add(self.duration_ticks)
    }

    /// 规范化排序键 `(start_tick, key, voice, staff, duration_ticks)`。
    #[must_use]
    pub const fn sort_key(self) -> (u64, u8, u16, u16, u64) {
        (
            self.start_tick,
            self.key,
            self.voice,
            self.staff,
            self.duration_ticks,
        )
    }
}

/// 一个 `<part>`（独立时间线）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlPart {
    /// `<part id="…">` 的属性值（缺失 ⇒ 空字符串）。
    pub id: String,
    /// `part-list/score-part[id]/part-name` 的文本（未登记 ⇒ 空字符串）。
    pub name: String,
    /// 该部件的音符，按 [`MusicXmlNote::sort_key`] 升序。
    pub notes: Vec<MusicXmlNote>,
}

/// 一次只读导入的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlScore {
    /// 文件声明的作品标题（`<work><work-title>`，缺省回退 `<movement-title>`；都空 ⇒ `None`）。
    pub work_title: Option<String>,
    /// 文件声明的 `divisions`（每四分音符的单位数）；文件未声明时为 **1**。
    pub divisions: u32,
    /// 输出 tick 的时间分度，恒为 [`DEFAULT_PPQ`]（960）。
    pub ppq: u16,
    /// 速度/拍号记录，按 `(tick, mpqn, numerator, denominator_pow2)` 升序。
    pub tempos: Vec<MidiTempo>,
    /// 部件，按文件里 `<part>` 的出现顺序。
    pub parts: Vec<MusicXmlPart>,
    /// `<lyric><text>` 收集到的歌词事件（按音符起点 tick；由导入管线归属到音节）。
    pub lyrics: Vec<ParsedLyric>,
    /// 白名单**之外**的元素名 ⇒ 出现次数（出现即容错跳过，只登记）。
    pub ignored_elements: BTreeMap<String, u64>,
    /// **已知但本 MVP 未实现**的元素名 ⇒ 出现次数
    pub unsupported_elements: BTreeMap<String, u64>,
}

impl MusicXmlScore {
    /// 全部部件的音符总数。
    #[must_use]
    pub fn note_count(&self) -> usize {
        self.parts.iter().map(|part| part.notes.len()).sum()
    }

    /// 全部音符的 `(最小 tick, 最大 tick)`；没有音符 ⇒ `None`。
    #[must_use]
    pub fn tick_range(&self) -> Option<(u64, u64)> {
        let mut range: Option<(u64, u64)> = None;
        for note in self.parts.iter().flat_map(|part| part.notes.iter()) {
            let start = note.start_tick;
            let end = note.end_tick();
            range = Some(match range {
                None => (start, end),
                Some((low, high)) => (low.min(start), high.max(end)),
            });
        }
        range
    }
}

/// T-FIX-2005996：把已解析的 [`MusicXmlScore`] 合成一份 [`ParsedMidi`]，
#[must_use]
pub fn score_to_parsed_midi(score: &MusicXmlScore) -> ParsedMidi {
    let mut notes: Vec<ParsedNote> = Vec::with_capacity(score.note_count());
    for (part_idx, part) in score.parts.iter().enumerate() {
        for note in &part.notes {
            notes.push(ParsedNote {
                track: part_idx,
                channel: 0,
                key: note.key,
                velocity: note.velocity,
                start_tick: note.start_tick,
                end_tick: note.end_tick(),
            });
        }
    }
    notes.sort_by_key(|note| {
        (
            note.track,
            note.start_tick,
            note.channel,
            note.key,
            note.velocity,
        )
    });
    let end_tick = notes.iter().map(|note| note.end_tick).max().unwrap_or(0);
    let mut aux_events = MidiAuxEventCounts::default();
    for record in &score.tempos {
        if record.microseconds_per_quarter.is_some() {
            aux_events.record(MidiAuxEventKind::Tempo);
        }
        if record.numerator.is_some() {
            aux_events.record(MidiAuxEventKind::TimeSignature);
        }
    }
    let mut texts = Vec::new();
    if let Some(title) = score
        .work_title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        texts.push(ParsedTrackName {
            track: 0,
            tick: 0,
            text: Some(title.to_owned()),
        });
        aux_events.record(MidiAuxEventKind::Text);
    }
    let mut track_names = Vec::new();
    for (part_idx, part) in score.parts.iter().enumerate() {
        let name = part.name.trim();
        if !name.is_empty() {
            track_names.push(ParsedTrackName {
                track: part_idx,
                tick: 0,
                text: Some(name.to_owned()),
            });
            aux_events.record(MidiAuxEventKind::TrackName);
        }
    }
    let part_count = score.parts.len().max(1);
    ParsedMidi {
        format: if part_count > 1 {
            MidiFormat::Parallel
        } else {
            MidiFormat::SingleTrack
        },
        ppq: score.ppq,
        tracks: part_count,
        aux_events,
        tempos: score.tempos.clone(),
        track_names,
        copyrights: Vec::new(),
        texts,
        instrument_names: Vec::new(),
        program_names: Vec::new(),
        markers: Vec::new(),
        end_tick,
        notes,
        lyrics: score.lyrics.clone(),
        non_utf8_lyrics: 0,
        empty_lyrics: 0,
        key_signatures: Vec::new(),
        invalid_key_signature_minor: Vec::new(),
        pitch_bends: Vec::new(),
        control_changes: Vec::new(),
        program_changes: Vec::new(),
        note_off_velocity_count: 0,
    }
}

/// 一条“被跳过元素”影响到的具体小节。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MusicXmlMeasureRef {
    /// `<part>` 的 `id` 属性（缺失 ⇒ 空字符串）。
    pub part_id: String,
    /// `part-list` 登记的名称（未登记 ⇒ 空字符串）。
    pub part_name: String,
    /// 小节号（`<measure number="…">`，缺省为 part 内序号）。
    pub number: String,
}

/// 一个被跳过的元素名、出现次数与影响小节。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlSkippedElement {
    /// 元素名（不含命名空间前缀）。
    pub name: String,
    /// 出现次数（与 [`MusicXmlScore::ignored_elements`] /
    pub count: u64,
    /// 影响小节；空表 = 该元素出现在任何 `<measure>` 之外（全局/谱头）。
    pub measures: Vec<MusicXmlMeasureRef>,
}

/// 一次只读导入的**可展示回执**：这份谱跳过了什么、分别影响哪些小节。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MusicXmlImportReport {
    /// 白名单之外、被容错跳过的元素。
    pub ignored: Vec<MusicXmlSkippedElement>,
    /// 已知但本 MVP 未实现的元素。
    pub unsupported: Vec<MusicXmlSkippedElement>,
}

impl MusicXmlImportReport {
    /// 是否没有任何跳过项。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ignored.is_empty() && self.unsupported.is_empty()
    }

    /// 被跳过的**元素名类数**（`ignored` + `unsupported`）。
    #[must_use]
    pub fn skipped_element_count(&self) -> usize {
        self.ignored.len() + self.unsupported.len()
    }

    /// 被跳过的**出现次数**总和。
    #[must_use]
    pub fn skipped_occurrences(&self) -> u64 {
        self.ignored_occurrences() + self.unsupported_occurrences()
    }

    /// 容错忽略元素的出现次数总和（与 MCP `ignoredElements` 同源）。
    #[must_use]
    pub fn ignored_occurrences(&self) -> u64 {
        self.ignored.iter().map(|element| element.count).sum()
    }

    /// 未支持元素的出现次数总和（与 MCP `unsupportedElements` 同源）。
    #[must_use]
    pub fn unsupported_occurrences(&self) -> u64 {
        self.unsupported.iter().map(|element| element.count).sum()
    }

    /// 容错忽略元素的逐项明细（不含未支持项）。
    #[must_use]
    pub fn ignored_detail(&self) -> String {
        elements_detail(&self.ignored, "ignored")
    }

    /// 未支持元素的逐项明细（不含忽略项）。
    #[must_use]
    pub fn unsupported_detail(&self) -> String {
        elements_detail(&self.unsupported, "unsupported")
    }

    /// 面向用户的短句（GUI/CLI 回执用）：`跳过 2 类/3 次：print×1（P1 第2小节）；…`。
    #[must_use]
    pub fn summary(&self) -> String {
        if self.is_empty() {
            return "未跳过任何元素".to_owned();
        }
        let mut parts = Vec::new();
        for element in self.ignored.iter() {
            parts.push(format_skipped(element, "忽略"));
        }
        for element in self.unsupported.iter() {
            parts.push(format_skipped(element, "未支持"));
        }
        format!(
            "跳过 {} 类/{} 次：{}",
            self.skipped_element_count(),
            self.skipped_occurrences(),
            parts.join("；")
        )
    }

    /// 完整明细（CLI 日志/回执字段用），不截断影响位置。
    #[must_use]
    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        if !self.ignored.is_empty() {
            parts.push(self.ignored_detail());
        }
        if !self.unsupported.is_empty() {
            parts.push(self.unsupported_detail());
        }
        if parts.is_empty() {
            "skipped=none".to_owned()
        } else {
            parts.join("; ")
        }
    }
}

fn elements_detail(elements: &[MusicXmlSkippedElement], kind: &str) -> String {
    elements
        .iter()
        .map(|element| format_skipped_full(element, kind))
        .collect::<Vec<_>>()
        .join("; ")
}

/// MCP/GUI 共用的元素计数表合计（饱和到 usize，与既有 MCP 口径一致）。
#[must_use]
pub fn element_occurrences_total(elements: &BTreeMap<String, u64>) -> usize {
    usize::try_from(elements.values().copied().sum::<u64>()).unwrap_or(usize::MAX)
}

/// 把“元素名 ⇒ (次数, 小节下标)”一次性转为按名字排序的计数表与回执条目。
fn finalize_skipped(
    entries: BTreeMap<&str, (u64, Vec<usize>)>,
    all_measures: &[MusicXmlMeasureRef],
    collect_report: bool,
) -> (BTreeMap<String, u64>, Vec<MusicXmlSkippedElement>) {
    let mut counts = BTreeMap::new();
    let mut items = if collect_report {
        Vec::with_capacity(entries.len())
    } else {
        Vec::new()
    };
    for (name, (count, indices)) in entries {
        let owned_name = name.to_owned();
        if collect_report {
            let mut measures: Vec<MusicXmlMeasureRef> = indices
                .into_iter()
                .map(|idx| all_measures[idx].clone())
                .collect();
            measures.sort();
            measures.dedup();
            counts.insert(owned_name.clone(), count);
            items.push(MusicXmlSkippedElement {
                name: owned_name,
                count,
                measures,
            });
        } else {
            counts.insert(owned_name, count);
        }
    }
    (counts, items)
}

/// 一条跳过元素的短格式（最多 4 个位置）。
fn format_skipped(element: &MusicXmlSkippedElement, kind: &str) -> String {
    let mut places: Vec<String> = element.measures.iter().map(format_measure).collect();
    places.dedup();
    let total = places.len();
    let scope = if total == 0 {
        "全局".to_owned()
    } else if total > 4 {
        format!("{} 等 {total} 处", places[..4].join("、"))
    } else {
        places.join("、")
    };
    format!("{kind} {}×{}（{scope}）", element.name, element.count)
}

/// 一条跳过元素的完整格式。
fn format_skipped_full(element: &MusicXmlSkippedElement, kind: &str) -> String {
    let places = if element.measures.is_empty() {
        "全局".to_owned()
    } else {
        element
            .measures
            .iter()
            .map(format_measure)
            .collect::<Vec<_>>()
            .join("、")
    };
    format!("{kind} {}×{}（{places}）", element.name, element.count)
}

/// `P1/Piano 第2小节`；名称缺失时只写 id。
fn format_measure(measure: &MusicXmlMeasureRef) -> String {
    if measure.part_name.is_empty() {
        format!("{} 第{}小节", measure.part_id, measure.number)
    } else {
        format!(
            "{}/{} 第{}小节",
            measure.part_id, measure.part_name, measure.number
        )
    }
}

/// 只读导入失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicXmlError {
    /// 输入超过 [`MAX_MUSICXML_BYTES`] ⇒ 解析前拒绝。
    InputTooLarge {
        /// 输入字节数。
        len: usize,
        /// 允许的最大字节数。
        max: usize,
    },
    /// 某个文本元素超过 [`MAX_MUSICXML_TEXT_BYTES`]。
    TextTooLong {
        /// 元素名。
        element: &'static str,
        /// 修剪后的字节数。
        len: usize,
        /// 允许的最大字节数。
        max: usize,
    },
    /// 输入不是合法 UTF-8（`.mxl` 这类 ZIP 字节走这里）。
    InvalidUtf8 {
        /// 第一个非法字节的偏移。
        offset: usize,
    },
    /// 输入里没有任何元素。
    Empty,
    /// 根元素不是 `score-partwise`（本 MVP 只支持 partwise）。
    UnsupportedRoot {
        /// 实际看到的根元素名。
        root: String,
    },
    /// 结构非法（未闭合的注释/声明/标签、标签不配对等）。
    Malformed {
        /// 出问题的字节偏移。
        offset: usize,
        /// 一句话说明。
        detail: &'static str,
    },
    /// 元素嵌套超过 [`MAX_DEPTH`]。
    DepthExceeded {
        /// 出问题的字节偏移。
        offset: usize,
    },
    /// 文本里出现未知实体引用。
    UnknownEntity {
        /// 实体名（不含 `&` 与 `;`）。
        name: String,
    },
    /// 某个叶子元素的文本不是期望的数字。
    InvalidNumber {
        /// 元素名。
        element: &'static str,
        /// 原始文本。
        text: String,
    },
    /// `divisions` 为 0（XSD 的 `positive-divisions` 要求 > 0）。
    DivisionsNotPositive,
    /// `<alter>` 不是整数半音（本 MVP 不支持微分音）。
    UnsupportedAlter {
        /// 原始文本。
        text: String,
    },
    /// `<beat-type>` 不是 2 的幂（无法表达为 `denominator_pow2`）。
    UnsupportedBeatType {
        /// 原始值。
        value: u32,
    },
    /// `<sound tempo="…">` 不是正的有限数。
    InvalidTempo {
        /// 原始文本。
        text: String,
    },
    /// 音高不在 0..=127。
    PitchOutOfRange {
        /// 音级字母。
        step: char,
        /// 半音偏移。
        alter: i32,
        /// 八度。
        octave: i32,
    },
    /// `<note>` 出现在任何 `<part>` 之外。
    NoteOutsidePart,
    /// `backup` 回退超过当前位置。
    BackupUnderflow {
        /// 回退前的 tick。
        tick: u64,
        /// 回退量（tick）。
        amount: u64,
    },
    /// tick 加法溢出 `u64`。
    TickOverflow,
}

impl core::fmt::Display for MusicXmlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InputTooLarge { len, max } => {
                write!(
                    f,
                    "MusicXML 输入 {len} 字节超过上限 {max} 字节（32 MiB），拒绝解析"
                )
            }
            Self::TextTooLong { element, len, max } => {
                write!(
                    f,
                    "<{element}> 文本 {len} 字节超过上限 {max} 字节，拒绝解析"
                )
            }
            Self::InvalidUtf8 { offset } => write!(f, "偏移 {offset} 处不是合法 UTF-8"),
            Self::Empty => f.write_str("输入里没有任何元素"),
            Self::UnsupportedRoot { root } => {
                write!(f, "根元素不是 score-partwise: {root}")
            }
            Self::Malformed { offset, detail } => write!(f, "偏移 {offset} 处结构非法: {detail}"),
            Self::DepthExceeded { offset } => {
                write!(f, "偏移 {offset} 处的嵌套深度超过 {MAX_DEPTH}")
            }
            Self::UnknownEntity { name } => write!(f, "未知实体引用: &{name};"),
            Self::InvalidNumber { element, text } => {
                write!(f, "<{element}> 不是数字: {text}")
            }
            Self::DivisionsNotPositive => f.write_str("<divisions> 必须 > 0"),
            Self::UnsupportedAlter { text } => write!(f, "<alter> 不是整数半音: {text}"),
            Self::UnsupportedBeatType { value } => {
                write!(f, "<beat-type> 不是 2 的幂: {value}")
            }
            Self::InvalidTempo { text } => write!(f, "<sound tempo> 非法: {text}"),
            Self::PitchOutOfRange {
                step,
                alter,
                octave,
            } => write!(f, "音高越界: step={step} alter={alter} octave={octave}"),
            Self::NoteOutsidePart => f.write_str("<note> 出现在 <part> 之外"),
            Self::BackupUnderflow { tick, amount } => {
                write!(f, "<backup> 在 tick {tick} 回退 {amount}（越界）")
            }
            Self::TickOverflow => f.write_str("tick 加法溢出 u64"),
        }
    }
}

impl std::error::Error for MusicXmlError {}

/// 解析 `.musicxml` 字节（**只读**，见模块文档的白名单与未实现清单）。
pub fn parse_musicxml(bytes: &[u8]) -> Result<MusicXmlScore, MusicXmlError> {
    parse_musicxml_inner::<false>(bytes).map(|(score, _)| score)
}

/// 两条解析入口共用的前置校验：先查体积上限，再查 UTF-8，最后才解析。
fn parse_musicxml_inner<const COLLECT_REPORT: bool>(
    bytes: &[u8],
) -> Result<(MusicXmlScore, MusicXmlImportReport), MusicXmlError> {
    if bytes.len() > MAX_MUSICXML_BYTES {
        return Err(MusicXmlError::InputTooLarge {
            len: bytes.len(),
            max: MAX_MUSICXML_BYTES,
        });
    }
    let text = core::str::from_utf8(bytes).map_err(|error| MusicXmlError::InvalidUtf8 {
        offset: error.valid_up_to(),
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    Parser::<COLLECT_REPORT>::new(text).run()
}

/// 解析 `.musicxml` 字节，并一并返回**导入回执**（跳过元素 + 影响小节）。
pub fn parse_musicxml_with_report(
    bytes: &[u8],
) -> Result<(MusicXmlScore, MusicXmlImportReport), MusicXmlError> {
    parse_musicxml_inner::<true>(bytes)
}

/// XML 的一次词法事件。
enum Event<'a> {
    /// 起始标签（`empty = true` 表示 `<x/>`）。
    Start {
        /// 元素名。
        name: &'a str,
        /// 名字之后的原始属性文本（用 [`attr_value`] 取值，不预先分配）。
        attrs: &'a str,
        /// 自闭合标签。
        empty: bool,
    },
    /// 结束标签。
    End {
        /// 元素名。
        name: &'a str,
    },
    /// 元素之间的文本。
    Text(&'a str),
    /// `<![CDATA[…]]>` 正文 —— **不得**做实体展开（CDATA 的本意就是原样文本；
    Cdata(&'a str),
}

/// 极简 pull tokenizer：一个游标 + 逐字符扫描，零正则、零依赖。
struct Tokenizer<'a> {
    /// 已核验为 UTF-8 的输入文本。
    text: &'a str,
    /// 下一个待扫描的字节偏移。
    pos: usize,
}

impl<'a> Tokenizer<'a> {
    const fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    /// 取下一个事件；EOF ⇒ `None`。
    fn next(&mut self) -> Result<Option<Event<'a>>, MusicXmlError> {
        let bytes = self.text.as_bytes();
        let len = bytes.len();
        while self.pos < len {
            if bytes[self.pos] != b'<' {
                let start = self.pos;
                let mut i = start;
                let mut all_ascii_ws = true;
                let mut has_non_ascii = false;
                while i < len {
                    let b = bytes[i];
                    if b == b'<' {
                        break;
                    }
                    if b >= 0x80 {
                        has_non_ascii = true;
                        all_ascii_ws = false;
                    } else if !b.is_ascii_whitespace() {
                        all_ascii_ws = false;
                    }
                    i += 1;
                }
                self.pos = i;
                if all_ascii_ws {
                    continue;
                }
                let chunk = &self.text[start..i];
                if !has_non_ascii || !chunk.trim().is_empty() {
                    return Ok(Some(Event::Text(chunk)));
                }
                continue;
            }
            let rest = &self.text[self.pos..];
            let raw = rest.as_bytes();
            match raw.get(1) {
                Some(b'/') => {
                    let end = raw[2..]
                        .iter()
                        .position(|&b| b == b'>')
                        .ok_or_else(|| self.malformed("结束标签未闭合"))?
                        + 2;
                    let name = rest[2..end].trim();
                    self.pos += end + 1;
                    return Ok(Some(Event::End { name }));
                }
                Some(b'!') => {
                    if raw.starts_with(b"<!--") {
                        let end = rest
                            .find("-->")
                            .ok_or_else(|| self.malformed("注释未闭合"))?;
                        self.pos += end + 3;
                        continue;
                    }
                    if raw.starts_with(b"<![CDATA[") {
                        let end = rest
                            .find("]]>")
                            .ok_or_else(|| self.malformed("CDATA 未闭合"))?;
                        let body = &rest[9..end];
                        self.pos += end + 3;
                        return Ok(Some(Event::Cdata(body)));
                    }
                    let mut depth = 0usize;
                    let mut index = 2usize;
                    let mut found = false;
                    while index < raw.len() {
                        match raw[index] {
                            b'[' => depth += 1,
                            b']' => depth = depth.saturating_sub(1),
                            b'>' if depth == 0 => {
                                found = true;
                                break;
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    if !found {
                        return Err(self.malformed("声明未闭合"));
                    }
                    self.pos += index + 1;
                    continue;
                }
                Some(b'?') => {
                    let end = rest
                        .find("?>")
                        .ok_or_else(|| self.malformed("处理指令未闭合"))?;
                    self.pos += end + 2;
                    continue;
                }
                _ => {
                    let mut index = 1usize;
                    let mut quote = 0u8;
                    let mut found = false;
                    while index < raw.len() {
                        let byte = raw[index];
                        if quote != 0 {
                            if byte == quote {
                                quote = 0;
                            }
                        } else if byte == b'"' || byte == b'\'' {
                            quote = byte;
                        } else if byte == b'>' {
                            found = true;
                            break;
                        }
                        index += 1;
                    }
                    if !found {
                        return Err(self.malformed("起始标签未闭合"));
                    }
                    let body = &rest[1..index];
                    let trimmed = body.trim_end();
                    let empty = trimmed.ends_with('/');
                    let body = if empty {
                        trimmed.trim_end_matches('/').trim_end()
                    } else {
                        body
                    };
                    let name_end = body
                        .as_bytes()
                        .iter()
                        .position(|&b| b.is_ascii_whitespace() || b == b'/')
                        .unwrap_or(body.len());
                    let name = &body[..name_end];
                    let attrs = &body[name_end..];
                    self.pos += index + 1;
                    return Ok(Some(Event::Start { name, attrs, empty }));
                }
            }
        }
        Ok(None)
    }

    /// 当前位置的错误。
    fn malformed(&self, detail: &'static str) -> MusicXmlError {
        MusicXmlError::Malformed {
            offset: self.pos,
            detail,
        }
    }
}

/// 从原始属性文本里取一个属性的值（`"` 或 `'` 引号都认）。
fn attr_value<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len() && !is_name_byte(bytes[index]) {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && is_name_byte(bytes[index]) {
            index += 1;
        }
        let name = &attrs[start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\'') {
                let quote = bytes[index];
                index += 1;
                let value_start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                let value = &attrs[value_start..index];
                if name == key {
                    return Some(value);
                }
                if index < bytes.len() {
                    index += 1;
                }
                continue;
            }
        }
        if name == key {
            return None;
        }
        if index == start {
            index += 1;
        }
    }
    None
}

/// XML 名字字符（ASCII 足够覆盖 MusicXML；`:` 留给命名空间前缀）。
const fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' || byte == b'.' || byte == b':'
}

/// 解析中的 `<note>` 累加器。
#[derive(Clone, Copy, Debug)]
struct NoteBuilder {
    start_tick: u64,
    chord: bool,
    grace: bool,
    cue: bool,
    duration: u64,
    voice: u16,
    staff: u16,
    step: Option<u8>,
    alter: i32,
    octave: Option<i32>,
    /// T-FIX-2021030：`<display-step>` / `<display-octave>` 只用于无音高音符的
    /// 记谱显示位置；`<rest>` 上的 display 定位不得被当作音高。
    display_step: Option<u8>,
    display_octave: Option<i32>,
    /// T-FIX-2020995：`<note dynamics="…">` 百分比力度（仅覆盖本音符，
    /// 不改变后续音符沿用的 `current_velocity`）。
    velocity_override: Option<u8>,
    /// T-FIX-2012513：`<unpitched>` 音符（display 音高走
    /// `display_step` / `display_octave`，仅在其上作为音高回退）。
    unpitched: bool,
    /// T-FIX-2021100：`<tie>` / `<tied>` 标记计数（start / stop / 非法
    /// type）。只记 stop 无法区分悬空 start 与合法链，畸形 tie 因此
    /// 曾被静默丢弃；现在每个未兑现标记计一次 `malformed-tie`。
    tie_seen: bool,
    tie_starts: u8,
    tie_stops: u8,
    tie_invalid: u8,
    tied_starts: u8,
    tied_stops: u8,
    tied_invalid: u8,
}

impl NoteBuilder {
    const fn new(start_tick: u64) -> Self {
        Self {
            start_tick,
            chord: false,
            grace: false,
            cue: false,
            duration: 0,
            voice: 1,
            staff: 1,
            step: None,
            alter: 0,
            octave: None,
            display_step: None,
            display_octave: None,
            velocity_override: None,
            unpitched: false,
            tie_seen: false,
            tie_starts: 0,
            tie_stops: 0,
            tie_invalid: 0,
            tied_starts: 0,
            tied_stops: 0,
            tied_invalid: 0,
        }
    }

    /// 音高（`step` 与 `octave` 都在才有；`<unpitched>` 可回退到 display 音高，
    /// 但 `<rest>` 的 display 定位只影响谱面位置、永不产生音高）。
    const fn pitch(&self) -> Option<(u8, i32, i32)> {
        match (self.step, self.octave) {
            (Some(step), Some(octave)) => Some((step, self.alter, octave)),
            _ if self.unpitched => match (self.display_step, self.display_octave) {
                (Some(step), Some(octave)) => Some((step, 0, octave)),
                _ => None,
            },
            _ => None,
        }
    }

    /// 生效的 tie 标记 `(start 数, stop 数, 非法 type 数)`（`<tie>`
    /// 优先；没有 `<tie>` 才看 `<notations><tied>`，与既有合并口径一致）。
    const fn tie_markers(&self) -> (u8, u8, u8) {
        if self.tie_seen {
            (self.tie_starts, self.tie_stops, self.tie_invalid)
        } else {
            (self.tied_starts, self.tied_stops, self.tied_invalid)
        }
    }

    /// `true` = 这个音符是延音的**收尾**。
    const fn is_tie_stop(&self) -> bool {
        self.tie_markers().1 > 0
    }
}

/// 解析器状态机。
struct Parser<'a, const COLLECT_REPORT: bool> {
    tokenizer: Tokenizer<'a>,
    stack: Vec<&'a str>,
    collect_text: bool,
    pending_slice: Option<&'a str>,
    pending_buf: String,
    divisions: u32,
    work_title: Option<String>,
    root_seen: bool,
    tempos: Vec<MidiTempo>,
    parts: Vec<MusicXmlPart>,
    part_names: BTreeMap<String, String>,
    current_score_part: Option<String>,
    in_score_part: bool,
    in_part: bool,
    cursor: u64,
    last_note_start: u64,
    note: Option<NoteBuilder>,
    in_backup: bool,
    backup_duration: u64,
    /// 当前 `<forward>` 内（`</forward>` 时把累积的时值推进 cursor）。
    in_forward: bool,
    /// 当前 `<forward>` 内累积的 `<duration>`（`divisions` 单位）。
    forward_duration: u64,
    /// 当前 `<transpose>` 内。
    in_transpose: bool,
    /// 当前 `<transpose>` 内的 `<chromatic>`（半音数）；缺失 ⇒ `None`。
    transpose_chromatic: Option<i32>,
    /// 当前 `<transpose>` 内的 `<octave-change>`（八度数）；缺失 ⇒ `None`。
    transpose_octave_change: Option<i32>,
    /// 当前 `<part>` 的移调量（半音数；`<transpose>` 每次出现都重算）。
    transpose_semitones: i32,
    beats: Option<u8>,
    beat_type: Option<u32>,
    /// T-FIX-2021110：当前 `<measure>` 起点与未被补齐前的拍号状态。
    /// `active_meter` 属于当前 part；`score_meter` 记录最近声明的拍号，
    /// 供未重复写出 `<time>` 的后续 part 沿用。
    measure_start: u64,
    measure_implicit: bool,
    active_meter: Option<(u8, u32)>,
    score_meter: Option<(u8, u32)>,
    /// 全谱无 `<time>` 时，从已解析的完整小节观测到的长度（tick），
    /// 供后续 part 的空/短小节对齐到同一小节边界。
    observed_measure_ticks: Option<u64>,
    /// `<interchangeable>` 备选拍号嵌套深度（>0 时其 beats/beat-type 不得覆盖主拍号）。
    interchangeable_depth: u32,
    in_dynamics: bool,
    in_lyric: bool,
    direction_offset_units: Option<i64>,
    lyrics: Vec<ParsedLyric>,
    current_velocity: u8,
    /// 跳过/未实现元素：直接借用源切片并记录惰性实例化后的小节下标，解析末尾统一转出。
    ignored: BTreeMap<&'a str, (u64, Vec<usize>)>,
    unsupported: BTreeMap<&'a str, (u64, Vec<usize>)>,
    /// 当前 `<part>` 的 id / 名称（用于把跳过位置记到具体小节）。
    current_part_id: String,
    current_part_name: String,
    /// 当前 part 内的小节序号（`<measure>` 缺 `number` 时用它）。
    measure_seq: u32,
    /// 是否处于 `<measure>` 内；小节引用仅在真的出现跳过元素时才惰性物化。
    in_measure: bool,
    current_measure_number: Option<&'a str>,
    current_measure_idx: Option<usize>,
    measures: Vec<MusicXmlMeasureRef>,
    /// 当前 part 的惰性连音索引：`(end_tick, key, voice, staff) -> 升序音符下标`。
    tie_end_index: BTreeMap<(u64, u8, u16, u16), TieIndexSlot>,
    tie_indexed_up_to: usize,
    /// T-FIX-2021100：当前 part 内尚未兑现的 tie start：
    /// `(key, voice, staff, 期望的 stop 起点 tick) -> start 所在小节下标`。
    /// stop 命中同键才算兑现；part 结束仍剩下的即悬空 start，逐个披露。
    pending_tie_starts: BTreeMap<(u8, u16, u16, u64), Vec<Option<usize>>>,
}

/// 连音结束索引桶：单元素零堆分配，多元素保持升序以匹配逆序查找的最大下标。
enum TieIndexSlot {
    One(usize),
    Many(Vec<usize>),
}

impl TieIndexSlot {
    #[inline]
    fn insert_sorted(&mut self, idx: usize) {
        match self {
            Self::One(existing) => {
                let prev = *existing;
                let vec = if prev <= idx {
                    vec![prev, idx]
                } else {
                    vec![idx, prev]
                };
                *self = Self::Many(vec);
            }
            Self::Many(vec) => {
                if vec.last().is_none_or(|&last| idx >= last) {
                    vec.push(idx);
                } else if let Err(pos) = vec.binary_search(&idx) {
                    vec.insert(pos, idx);
                }
            }
        }
    }
}

fn insert_tie_index(
    index: &mut BTreeMap<(u64, u8, u16, u16), TieIndexSlot>,
    key: (u64, u8, u16, u16),
    idx: usize,
) {
    match index.entry(key) {
        std::collections::btree_map::Entry::Vacant(slot) => {
            slot.insert(TieIndexSlot::One(idx));
        }
        std::collections::btree_map::Entry::Occupied(mut slot) => {
            slot.get_mut().insert_sorted(idx);
        }
    }
}

fn pop_tie_index(
    index: &mut BTreeMap<(u64, u8, u16, u16), TieIndexSlot>,
    key: (u64, u8, u16, u16),
) -> Option<usize> {
    let std::collections::btree_map::Entry::Occupied(mut entry) = index.entry(key) else {
        return None;
    };
    match entry.get_mut() {
        TieIndexSlot::One(idx) => {
            let idx = *idx;
            entry.remove();
            Some(idx)
        }
        TieIndexSlot::Many(vec) => {
            let idx = vec.pop()?;
            if vec.is_empty() {
                entry.remove();
            } else if vec.len() == 1 {
                let remaining = vec[0];
                *entry.get_mut() = TieIndexSlot::One(remaining);
            }
            Some(idx)
        }
    }
}

impl<'a, const COLLECT_REPORT: bool> Parser<'a, COLLECT_REPORT> {
    fn new(text: &'a str) -> Self {
        Self {
            tokenizer: Tokenizer::new(text),
            stack: Vec::with_capacity(16),
            collect_text: false,
            pending_slice: None,
            pending_buf: String::new(),
            divisions: 1,
            work_title: None,
            root_seen: false,
            tempos: Vec::new(),
            parts: Vec::new(),
            part_names: BTreeMap::new(),
            current_score_part: None,
            in_score_part: false,
            in_part: false,
            cursor: 0,
            last_note_start: 0,
            note: None,
            in_backup: false,
            backup_duration: 0,
            in_forward: false,
            forward_duration: 0,
            in_transpose: false,
            transpose_chromatic: None,
            transpose_octave_change: None,
            transpose_semitones: 0,
            beats: None,
            beat_type: None,
            measure_start: 0,
            measure_implicit: false,
            active_meter: None,
            score_meter: None,
            observed_measure_ticks: None,
            interchangeable_depth: 0,
            in_dynamics: false,
            in_lyric: false,
            direction_offset_units: None,
            lyrics: Vec::new(),
            current_velocity: MUSICXML_DEFAULT_VELOCITY,
            ignored: BTreeMap::new(),
            unsupported: BTreeMap::new(),
            current_part_id: String::new(),
            current_part_name: String::new(),
            measure_seq: 0,
            in_measure: false,
            current_measure_number: None,
            current_measure_idx: None,
            measures: Vec::new(),
            tie_end_index: BTreeMap::new(),
            tie_indexed_up_to: 0,
            pending_tie_starts: BTreeMap::new(),
        }
    }

    #[inline]
    fn pending_str(&self) -> &str {
        self.pending_slice.unwrap_or(&self.pending_buf)
    }

    #[inline]
    fn clear_pending(&mut self) {
        self.pending_slice = None;
        self.pending_buf.clear();
    }

    fn run(mut self) -> Result<(MusicXmlScore, MusicXmlImportReport), MusicXmlError> {
        let mut saw_element = false;
        while let Some(event) = self.tokenizer.next()? {
            match event {
                Event::Text(raw) => {
                    if self.collect_text {
                        self.push_text(raw)?;
                    }
                }
                Event::Cdata(raw) => {
                    if self.collect_text {
                        if self.pending_slice.is_none() && self.pending_buf.is_empty() {
                            self.pending_slice = Some(raw);
                        } else {
                            if let Some(prev) = self.pending_slice.take() {
                                self.pending_buf.push_str(prev);
                            }
                            self.pending_buf.push_str(raw);
                        }
                    }
                }
                Event::Start { name, attrs, empty } => {
                    saw_element = true;
                    if !self.root_seen {
                        self.root_seen = true;
                        if name != "score-partwise" {
                            return Err(MusicXmlError::UnsupportedRoot {
                                root: name.to_owned(),
                            });
                        }
                    }
                    if !empty {
                        if self.stack.len() >= MAX_DEPTH {
                            return Err(MusicXmlError::DepthExceeded {
                                offset: self.tokenizer.pos,
                            });
                        }
                        self.stack.push(name);
                        self.collect_text = is_text_element(name);
                    }
                    self.clear_pending();
                    self.on_start(name, attrs)?;
                    if empty {
                        self.on_end(name)?;
                    }
                }
                Event::End { name } => {
                    match self.stack.pop() {
                        Some(open) if open == name => {}
                        _ => {
                            return Err(MusicXmlError::Malformed {
                                offset: self.tokenizer.pos,
                                detail: "结束标签与起始标签不配对",
                            });
                        }
                    }
                    self.collect_text = self.stack.last().is_some_and(|top| is_text_element(top));
                    self.on_end(name)?;
                    self.clear_pending();
                }
            }
        }
        if !self.stack.is_empty() {
            return Err(MusicXmlError::Malformed {
                offset: self.tokenizer.text.len(),
                detail: "标签未闭合",
            });
        }
        if !saw_element {
            return Err(MusicXmlError::Empty);
        }
        for part in &mut self.parts {
            part.notes.sort_by_key(|note| note.sort_key());
        }
        self.tempos.sort_by_key(|tempo| {
            (
                tempo.tick,
                tempo.microseconds_per_quarter,
                tempo.numerator,
                tempo.denominator_pow2,
            )
        });
        self.tempos.dedup();
        self.flush_pending_tie_starts();
        let (ignored_elements, ignored_items) =
            finalize_skipped(self.ignored, &self.measures, COLLECT_REPORT);
        let (unsupported_elements, unsupported_items) =
            finalize_skipped(self.unsupported, &self.measures, COLLECT_REPORT);
        let report = MusicXmlImportReport {
            ignored: ignored_items,
            unsupported: unsupported_items,
        };
        Ok((
            MusicXmlScore {
                work_title: self.work_title,
                divisions: self.divisions,
                ppq: DEFAULT_PPQ,
                tempos: self.tempos,
                parts: self.parts,
                lyrics: self.lyrics,
                ignored_elements,
                unsupported_elements,
            },
            report,
        ))
    }

    /// 起始标签（或自闭合标签）的语义。
    fn on_start(&mut self, name: &'a str, attrs: &'a str) -> Result<(), MusicXmlError> {
        match name {
            "part" => {
                // 上一个 part 若未正常收尾，其悬空 tie start 先披露。
                self.flush_pending_tie_starts();
                self.in_part = true;
                let id = attr_value(attrs, "id").unwrap_or_default().to_owned();
                let part_name = self.part_names.get(&id).cloned().unwrap_or_default();
                self.parts.push(MusicXmlPart {
                    id: id.clone(),
                    name: part_name.clone(),
                    notes: Vec::new(),
                });
                self.current_part_id = id;
                self.current_part_name = part_name;
                self.measure_seq = 0;
                self.in_measure = false;
                self.current_measure_number = None;
                self.current_measure_idx = None;
                self.cursor = 0;
                self.last_note_start = 0;
                self.measure_start = 0;
                self.measure_implicit = false;
                self.active_meter = None;
                self.in_dynamics = false;
                self.current_velocity = MUSICXML_DEFAULT_VELOCITY;
                self.in_forward = false;
                self.forward_duration = 0;
                self.in_transpose = false;
                self.transpose_chromatic = None;
                self.transpose_octave_change = None;
                self.transpose_semitones = 0;
                self.tie_end_index.clear();
                self.tie_indexed_up_to = 0;
            }
            "measure" => {
                self.measure_seq = self.measure_seq.saturating_add(1);
                self.in_measure = true;
                self.measure_start = self.cursor;
                self.measure_implicit = attr_value(attrs, "implicit")
                    .is_some_and(|value| value.eq_ignore_ascii_case("yes"));
                self.current_measure_number = attr_value(attrs, "number");
                self.current_measure_idx = None;
            }
            "score-part" => {
                self.in_score_part = true;
                self.current_score_part = attr_value(attrs, "id").map(ToOwned::to_owned);
            }
            "note" => {
                let mut builder = NoteBuilder::new(self.cursor);
                if let Some(text) = attr_value(attrs, "dynamics") {
                    builder.velocity_override =
                        Some(parse_percent_dynamics(text, "note dynamics")?);
                }
                for (attribute, skipped) in [
                    ("end-dynamics", "note-end-dynamics"),
                    ("attack", "note-attack"),
                    ("release", "note-release"),
                ] {
                    if attr_value(attrs, attribute).is_some() {
                        self.count_unsupported(skipped);
                    }
                }
                self.note = Some(builder);
            }
            "chord" => {
                let head = self.last_note_start;
                if let Some(note) = self.note.as_mut() {
                    note.chord = true;
                    note.start_tick = head;
                }
            }
            "grace" => {
                if let Some(note) = self.note.as_mut() {
                    note.grace = true;
                }
            }
            "cue" => {
                if let Some(note) = self.note.as_mut() {
                    note.cue = true;
                }
            }
            "unpitched" => {
                if let Some(note) = self.note.as_mut() {
                    note.unpitched = true;
                }
            }
            "forward" => {
                self.in_forward = true;
                self.forward_duration = 0;
            }
            "transpose" => {
                self.in_transpose = true;
                self.transpose_chromatic = None;
                self.transpose_octave_change = None;
            }
            "backup" => {
                self.in_backup = true;
                self.backup_duration = 0;
            }
            "time" => {
                self.beats = None;
                self.beat_type = None;
                self.interchangeable_depth = 0;
            }
            // ISS-MYBNZZY8-D85B8B: alternate-meter annotation, counted
            // ignored; its beats/beat-type never replace the main meter.
            "interchangeable" => {
                self.interchangeable_depth = self.interchangeable_depth.saturating_add(1);
                self.count_ignored("interchangeable");
            }
            "tie" => match self.note.as_mut() {
                Some(note) => {
                    note.tie_seen = true;
                    match attr_value(attrs, "type") {
                        Some("start") => note.tie_starts = note.tie_starts.saturating_add(1),
                        Some("stop" | "continue") => {
                            note.tie_stops = note.tie_stops.saturating_add(1);
                        }
                        _ => note.tie_invalid = note.tie_invalid.saturating_add(1),
                    }
                }
                // `<note>` 之外的 tie 无从兑现，不得静默丢弃。
                None => self.count_unsupported("malformed-tie"),
            },
            "tied" => match self.note.as_mut() {
                Some(note) => match attr_value(attrs, "type") {
                    Some("start") => note.tied_starts = note.tied_starts.saturating_add(1),
                    Some("stop" | "continue") => {
                        note.tied_stops = note.tied_stops.saturating_add(1);
                    }
                    // `let-ring` 是合法记谱（非延音合并），不计畸形。
                    Some("let-ring") => {}
                    _ => note.tied_invalid = note.tied_invalid.saturating_add(1),
                },
                None => self.count_unsupported("malformed-tie"),
            },
            "dynamics" => {
                self.in_dynamics = true;
            }
            "direction" => {
                self.direction_offset_units = None;
            }
            "lyric" => {
                self.in_lyric = true;
            }
            "sound" => {
                for (attribute, skipped) in [
                    ("pan", "sound-pan"),
                    ("elevation", "sound-elevation"),
                    ("damper-pedal", "sound-damper-pedal"),
                    ("soft-pedal", "sound-soft-pedal"),
                    ("sostenuto-pedal", "sound-sostenuto-pedal"),
                    ("pizzicato", "sound-pizzicato"),
                ] {
                    if attr_value(attrs, attribute).is_some() {
                        self.count_unsupported(skipped);
                    }
                }
                if let Some(text) = attr_value(attrs, "tempo") {
                    let bpm =
                        text.trim()
                            .parse::<f64>()
                            .map_err(|_| MusicXmlError::InvalidTempo {
                                text: text.to_owned(),
                            })?;
                    if !bpm.is_finite() || bpm <= 0.0 {
                        return Err(MusicXmlError::InvalidTempo {
                            text: text.to_owned(),
                        });
                    }
                    // T-FIX-2020601: do not clamp to the SMF u24 range
                    // here. This record only feeds tempo adoption, and
                    // clamping rewrote low file values (0.5 BPM) as
                    // 3.58 BPM in the loss reason, hiding the file value.
                    let mpqn = (60_000_000.0 / bpm).round().clamp(1.0, f64::from(u32::MAX)) as u32;
                    let tick = match self.direction_offset_units {
                        Some(offset) if offset != 0 => {
                            let delta = ticks_from_units(offset.unsigned_abs(), self.divisions)?;
                            if offset > 0 {
                                self.cursor.saturating_add(delta)
                            } else {
                                self.cursor.saturating_sub(delta)
                            }
                        }
                        _ => self.cursor,
                    };
                    self.push_tempo(MidiTempo {
                        tick,
                        microseconds_per_quarter: Some(mpqn),
                        numerator: None,
                        denominator_pow2: None,
                    });
                }
                if let Some(text) = attr_value(attrs, "dynamics") {
                    self.current_velocity = parse_percent_dynamics(text, "sound dynamics")?;
                }
            }
            "pitch" | "step" | "octave" | "duration" | "voice" | "staff" | "alter" | "rest"
            | "attributes" | "divisions" | "beats" | "beat-type" | "notations" | "display-step"
            | "display-octave" | "chromatic" | "octave-change" | "score-partwise" | "part-list"
            | "part-name" | "work-title" | "movement-title" => {}
            "double" => {
                if self.in_transpose {
                    self.count_unsupported("transpose-double");
                } else {
                    self.count_ignored("double");
                }
            }
            "text" => {
                if !self.in_lyric {
                    self.count_ignored("text");
                }
            }
            "diatonic" => {
                if self.in_transpose {
                    self.count_unsupported("transpose-diatonic");
                } else {
                    self.count_ignored("diatonic");
                }
            }
            _ => {
                if let Some(velocity) = dynamic_mark_velocity(name) {
                    if self.in_dynamics {
                        self.current_velocity = velocity;
                    }
                } else if is_unsupported_element(name) {
                    self.count_unsupported(name);
                } else {
                    self.count_ignored(name);
                }
            }
        }
        Ok(())
    }

    /// 结束标签的语义（文本已经攒在 `pending` 里）。
    fn on_end(&mut self, name: &str) -> Result<(), MusicXmlError> {
        if let Some(element) = text_element_name(name) {
            let len = self.pending_str().trim().len();
            if len > MAX_MUSICXML_TEXT_BYTES {
                return Err(MusicXmlError::TextTooLong {
                    element,
                    len,
                    max: MAX_MUSICXML_TEXT_BYTES,
                });
            }
        }
        match name {
            "measure" => {
                if !self.measure_implicit {
                    if let Some((beats, beat_type)) = self.active_meter.or(self.score_meter) {
                        let measure_ticks = ticks_from_units(u64::from(beats) * 4, beat_type)?;
                        let target = tick_add(self.measure_start, measure_ticks)?;
                        if self.cursor < target {
                            self.cursor = target;
                        }
                    } else if let Some(target_len) = self.observed_measure_ticks {
                        let target = tick_add(self.measure_start, target_len)?;
                        if self.cursor < target {
                            self.cursor = target;
                        }
                    }
                }
                let completed_span = self.cursor.saturating_sub(self.measure_start);
                if self.score_meter.is_none() && self.active_meter.is_none() && completed_span > 0 {
                    self.observed_measure_ticks = Some(
                        self.observed_measure_ticks
                            .map_or(completed_span, |previous| previous.max(completed_span)),
                    );
                }
                self.in_measure = false;
                self.current_measure_number = None;
                self.current_measure_idx = None;
            }
            "part" => {
                self.flush_pending_tie_starts();
                self.in_part = false;
                self.current_part_id.clear();
                self.current_part_name.clear();
                self.measure_seq = 0;
                self.in_measure = false;
                self.current_measure_number = None;
                self.current_measure_idx = None;
            }
            "divisions" => {
                let value = self.parse_u32("divisions")?;
                if value == 0 {
                    return Err(MusicXmlError::DivisionsNotPositive);
                }
                self.divisions = value;
            }
            "note" => self.finish_note()?,
            "dynamics" => self.in_dynamics = false,
            "backup" => {
                let amount = ticks_from_units(self.backup_duration, self.divisions)?;
                if self.cursor < amount {
                    return Err(MusicXmlError::BackupUnderflow {
                        tick: self.cursor,
                        amount,
                    });
                }
                self.cursor -= amount;
                self.in_backup = false;
                self.backup_duration = 0;
            }
            "forward" => {
                let amount = ticks_from_units(self.forward_duration, self.divisions)?;
                self.cursor = tick_add(self.cursor, amount)?;
                self.in_forward = false;
                self.forward_duration = 0;
            }
            "chromatic" => {
                if self.in_transpose {
                    let value = self.parse_i32("chromatic")?;
                    self.transpose_chromatic = Some(value);
                }
            }
            "octave-change" => {
                if self.in_transpose {
                    let value = self.parse_i32("octave-change")?;
                    self.transpose_octave_change = Some(value);
                }
            }
            "transpose" => {
                if let Some(chromatic) = self.transpose_chromatic {
                    let octave_change = self.transpose_octave_change.unwrap_or(0);
                    self.transpose_semitones =
                        chromatic.saturating_add(octave_change.saturating_mul(12));
                } else if let Some(octave_change) = self.transpose_octave_change {
                    self.transpose_semitones = octave_change.saturating_mul(12);
                }
                self.in_transpose = false;
                self.transpose_chromatic = None;
                self.transpose_octave_change = None;
            }
            "duration" => {
                let value = self.parse_u64("duration")?;
                if self.in_backup {
                    self.backup_duration = value;
                } else if self.in_forward {
                    self.forward_duration = value;
                } else if let Some(note) = self.note.as_mut() {
                    note.duration = value;
                }
            }
            "step" => {
                let text = self.pending_str().trim();
                let step = match text.chars().next() {
                    Some(character) => {
                        step_index(character).ok_or_else(|| MusicXmlError::InvalidNumber {
                            element: "step",
                            text: text.to_owned(),
                        })?
                    }
                    None => {
                        return Err(MusicXmlError::InvalidNumber {
                            element: "step",
                            text: String::new(),
                        });
                    }
                };
                if let Some(note) = self.note.as_mut() {
                    note.step = Some(step);
                }
            }
            "display-step" => {
                let text = self.pending_str().trim();
                let step = match text.chars().next() {
                    Some(character) => {
                        step_index(character).ok_or_else(|| MusicXmlError::InvalidNumber {
                            element: "display-step",
                            text: text.to_owned(),
                        })?
                    }
                    None => {
                        return Err(MusicXmlError::InvalidNumber {
                            element: "display-step",
                            text: String::new(),
                        });
                    }
                };
                if let Some(note) = self.note.as_mut() {
                    note.display_step = Some(step);
                }
            }
            "alter" => {
                let text = self.pending_str().trim();
                let alter = if let Ok(v) = text.parse::<i32>() {
                    v
                } else {
                    let parsed = text
                        .parse::<f64>()
                        .map_err(|_| MusicXmlError::InvalidNumber {
                            element: "alter",
                            text: text.to_owned(),
                        })?;
                    if !parsed.is_finite() || parsed.fract() != 0.0 {
                        return Err(MusicXmlError::UnsupportedAlter {
                            text: text.to_owned(),
                        });
                    }
                    parsed as i32
                };
                if let Some(note) = self.note.as_mut() {
                    note.alter = alter;
                }
            }
            "octave" => {
                let text = self.pending_str().trim();
                let octave = text
                    .parse::<i32>()
                    .map_err(|_| MusicXmlError::InvalidNumber {
                        element: "octave",
                        text: text.to_owned(),
                    })?;
                if let Some(note) = self.note.as_mut() {
                    note.octave = Some(octave);
                }
            }
            "display-octave" => {
                let text = self.pending_str().trim();
                let octave = text
                    .parse::<i32>()
                    .map_err(|_| MusicXmlError::InvalidNumber {
                        element: "display-octave",
                        text: text.to_owned(),
                    })?;
                if let Some(note) = self.note.as_mut() {
                    note.display_octave = Some(octave);
                }
            }
            "voice" => {
                let voice = self.parse_u16("voice")?;
                if let Some(note) = self.note.as_mut() {
                    note.voice = voice;
                }
            }
            "staff" => {
                let staff = self.parse_u16("staff")?;
                if let Some(note) = self.note.as_mut() {
                    note.staff = staff;
                }
            }
            "beats" => {
                if self.interchangeable_depth == 0 {
                    self.beats = Some(self.parse_u8("beats")?);
                }
            }
            "beat-type" => {
                if self.interchangeable_depth == 0 {
                    self.beat_type = Some(self.parse_u32("beat-type")?);
                }
            }
            "interchangeable" => {
                self.interchangeable_depth = self.interchangeable_depth.saturating_sub(1);
            }
            "time" => {
                if let (Some(beats), Some(beat_type)) = (self.beats, self.beat_type) {
                    if beat_type == 0 || !beat_type.is_power_of_two() {
                        return Err(MusicXmlError::UnsupportedBeatType { value: beat_type });
                    }
                    self.active_meter = Some((beats, beat_type));
                    self.score_meter = Some((beats, beat_type));
                    self.push_tempo(MidiTempo {
                        tick: self.cursor,
                        microseconds_per_quarter: None,
                        numerator: Some(beats),
                        denominator_pow2: Some(beat_type.trailing_zeros() as u8),
                    });
                }
                self.beats = None;
                self.beat_type = None;
            }
            "score-part" => {
                self.in_score_part = false;
                self.current_score_part = None;
            }
            "part-name" => {
                let text = self.pending_str().trim().to_owned();
                if self.in_score_part {
                    if let Some(id) = self.current_score_part.clone() {
                        self.part_names.insert(id, text);
                    }
                } else if self.in_part
                    && let Some(part) = self.parts.last_mut()
                {
                    self.current_part_name = text.clone();
                    part.name = text;
                }
            }
            "work-title" => {
                let text = self.pending_str().trim();
                if !text.is_empty() {
                    self.work_title = Some(text.to_owned());
                }
            }
            "text" => {
                if self.in_lyric
                    && let Some(note) = &self.note
                {
                    let text = self.pending_str().trim();
                    if !text.is_empty() {
                        self.lyrics.push(ParsedLyric {
                            tick: note.start_tick,
                            text: text.to_owned(),
                        });
                    }
                }
            }
            "offset" => {
                if let Ok(text) = self.pending_str().trim().parse::<i64>() {
                    self.direction_offset_units = Some(text);
                } else {
                    self.count_unsupported("direction-offset");
                }
            }
            "lyric" => {
                self.in_lyric = false;
            }
            "direction" => {
                self.direction_offset_units = None;
            }
            "movement-title" => {
                let text = self.pending_str().trim();
                if !text.is_empty() && self.work_title.is_none() {
                    self.work_title = Some(text.to_owned());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 收尾一个 `<note>`。
    fn finish_note(&mut self) -> Result<(), MusicXmlError> {
        let note = some_or_return!(self.note.take(), Ok(()));
        let scaled = if note.grace {
            1
        } else {
            ticks_from_units(note.duration, self.divisions)?
        };
        // 缩放后为 0 tick 的有音高音符（divisions 极大、duration=0 或缺
        // <duration>）不得静默丢弃：钳到最小 1 tick 保留，与 MIDI 导入及
        // grace 音符口径一致（ISS-MYA75FW4-EBC4F2）。cue/unpitched 随后走
        // 既有披露路径；休止符无音可留，游标不变直接返回。
        let duration = if scaled == 0 {
            if note.pitch().is_none() && !note.unpitched {
                // 休止符上的 tie 无从兑现，逐个披露。
                self.count_unhonored_tie_markers(&note);
                return Ok(());
            }
            1
        } else {
            scaled
        };
        // MusicXML cue 音符仅作提示、不参与实际演奏；跳过并披露，避免"计入 ignored
        // 却以全力度发声"的披露/行为矛盾（ISS-MXXB4KXF）。
        if note.cue {
            self.count_unsupported("cue-note");
            if !note.chord && !note.grace {
                self.cursor = tick_add(self.cursor, duration)?;
            }
            return Ok(());
        }
        let Some((step, alter, octave)) = note.pitch() else {
            if note.unpitched {
                self.count_unsupported("unpitched-without-display-pitch");
            } else {
                // 休止符上的 tie 无从兑现，逐个披露（cue 音符已整体
                // 计入 `cue-note`，其 tie 不重复计数）。
                self.count_unhonored_tie_markers(&note);
            }
            if !note.chord && !note.grace {
                self.cursor = tick_add(self.cursor, duration)?;
            }
            return Ok(());
        };
        let key = apply_transpose(step, alter, octave, self.transpose_semitones)?;
        let tie_stop = note.is_tie_stop();
        let end = tick_add(note.start_tick, duration)?;
        self.account_tie_markers(&note, key, end);
        let part = self
            .parts
            .last_mut()
            .ok_or(MusicXmlError::NoteOutsidePart)?;
        let mut merged = false;
        if tie_stop {
            if self.tie_indexed_up_to == 0 {
                let tail_start = part.notes.len().saturating_sub(16);
                if let Some(existing) = part.notes[tail_start..].iter_mut().rev().find(|existing| {
                    existing.key == key
                        && existing.voice == note.voice
                        && existing.staff == note.staff
                        && existing.end_tick() == note.start_tick
                }) {
                    existing.duration_ticks = end - existing.start_tick;
                    merged = true;
                } else if tail_start > 0 {
                    for (idx, existing) in part.notes.iter().enumerate() {
                        insert_tie_index(
                            &mut self.tie_end_index,
                            (
                                existing.end_tick(),
                                existing.key,
                                existing.voice,
                                existing.staff,
                            ),
                            idx,
                        );
                    }
                    self.tie_indexed_up_to = part.notes.len();
                    if let Some(idx) = pop_tie_index(
                        &mut self.tie_end_index,
                        (note.start_tick, key, note.voice, note.staff),
                    ) {
                        let existing = &mut part.notes[idx];
                        existing.duration_ticks = end - existing.start_tick;
                        insert_tie_index(
                            &mut self.tie_end_index,
                            (end, key, note.voice, note.staff),
                            idx,
                        );
                        merged = true;
                    }
                }
            } else {
                while self.tie_indexed_up_to < part.notes.len() {
                    let idx = self.tie_indexed_up_to;
                    let existing = &part.notes[idx];
                    insert_tie_index(
                        &mut self.tie_end_index,
                        (
                            existing.end_tick(),
                            existing.key,
                            existing.voice,
                            existing.staff,
                        ),
                        idx,
                    );
                    self.tie_indexed_up_to += 1;
                }
                if let Some(idx) = pop_tie_index(
                    &mut self.tie_end_index,
                    (note.start_tick, key, note.voice, note.staff),
                ) {
                    let existing = &mut part.notes[idx];
                    existing.duration_ticks = end - existing.start_tick;
                    insert_tie_index(
                        &mut self.tie_end_index,
                        (end, key, note.voice, note.staff),
                        idx,
                    );
                    merged = true;
                }
            }
        }
        if !merged {
            part.notes.push(MusicXmlNote {
                key,
                velocity: note.velocity_override.unwrap_or(self.current_velocity),
                start_tick: note.start_tick,
                duration_ticks: duration,
                voice: note.voice,
                staff: note.staff,
            });
        }
        self.last_note_start = note.start_tick;
        if note.chord {
            self.cursor = self.cursor.max(end);
        } else if !note.grace {
            self.cursor = end;
        }
        Ok(())
    }

    /// 文本段的实体展开（只对白名单叶子元素调用；无 `&` 且单段时零拷贝）。
    fn push_text(&mut self, raw: &'a str) -> Result<(), MusicXmlError> {
        let first_amp = raw.as_bytes().iter().position(|&b| b == b'&');
        if first_amp.is_none() && self.pending_slice.is_none() && self.pending_buf.is_empty() {
            self.pending_slice = Some(raw);
            return Ok(());
        }
        if let Some(prev) = self.pending_slice.take() {
            self.pending_buf.push_str(prev);
        }
        let Some(mut index) = first_amp else {
            self.pending_buf.push_str(raw);
            return Ok(());
        };
        let mut rest = raw;
        loop {
            self.pending_buf.push_str(&rest[..index]);
            let tail = &rest[index..];
            let semi = tail.as_bytes().iter().position(|&b| b == b';').ok_or(
                MusicXmlError::Malformed {
                    offset: self.tokenizer.pos,
                    detail: "实体引用未闭合",
                },
            )?;
            let entity = &tail[1..semi];
            match entity {
                "amp" => self.pending_buf.push('&'),
                "lt" => self.pending_buf.push('<'),
                "gt" => self.pending_buf.push('>'),
                "quot" => self.pending_buf.push('"'),
                "apos" => self.pending_buf.push('\''),
                _ => {
                    let code = entity.strip_prefix('#').and_then(|digits| {
                        match digits.strip_prefix(['x', 'X']) {
                            Some(hex) => u32::from_str_radix(hex, 16).ok(),
                            None => digits.parse::<u32>().ok(),
                        }
                    });
                    match code.and_then(char::from_u32) {
                        Some(character) => self.pending_buf.push(character),
                        None => {
                            return Err(MusicXmlError::UnknownEntity {
                                name: entity.to_owned(),
                            });
                        }
                    }
                }
            }
            rest = &tail[semi + 1..];
            match rest.as_bytes().iter().position(|&b| b == b'&') {
                Some(next_amp) => index = next_amp,
                None => {
                    self.pending_buf.push_str(rest);
                    return Ok(());
                }
            }
        }
    }

    /// 惰性物化当前 `<measure>` 的引用（仅在该小节确实出现跳过/未实现元素时分配）。
    fn ensure_measure_idx(&mut self) -> Option<usize> {
        if !self.in_measure {
            return None;
        }
        if let Some(idx) = self.current_measure_idx {
            return Some(idx);
        }
        let number = self
            .current_measure_number
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.measure_seq.to_string());
        let idx = self.measures.len();
        self.measures.push(MusicXmlMeasureRef {
            part_id: self.current_part_id.clone(),
            part_name: self.current_part_name.clone(),
            number,
        });
        self.current_measure_idx = Some(idx);
        Some(idx)
    }

    /// 登记一个白名单之外的元素，并记下它影响的小节。
    fn count_ignored(&mut self, name: &'a str) {
        let m_idx = if COLLECT_REPORT {
            self.ensure_measure_idx()
        } else {
            None
        };
        let entry = self.ignored.entry(name).or_insert((0, Vec::new()));
        entry.0 += 1;
        if COLLECT_REPORT
            && let Some(idx) = m_idx
            && entry.1.last() != Some(&idx)
        {
            entry.1.push(idx);
        }
    }

    /// 登记一个"已知但未实现"的元素，并记下它影响的小节。
    fn count_unsupported(&mut self, name: &'a str) {
        let m_idx = if COLLECT_REPORT {
            self.ensure_measure_idx()
        } else {
            None
        };
        self.count_unsupported_at(name, m_idx);
    }

    /// 同 [`Self::count_unsupported`]，但小节下标由调用方给出（悬空 tie
    /// start 在 part 结束时才确认未兑现，须回记到 start 所在小节）。
    fn count_unsupported_at(&mut self, name: &'a str, m_idx: Option<usize>) {
        let entry = self.unsupported.entry(name).or_insert((0, Vec::new()));
        entry.0 += 1;
        if COLLECT_REPORT
            && let Some(idx) = m_idx
            && entry.1.last() != Some(&idx)
        {
            entry.1.push(idx);
        }
    }

    /// T-FIX-2021100：休止符等无音高音符上的 tie 标记全部无从兑现，
    /// 逐个计入 `malformed-tie`。
    fn count_unhonored_tie_markers(&mut self, note: &NoteBuilder) {
        let (starts, stops, invalid) = note.tie_markers();
        for _ in 0..u32::from(starts) + u32::from(stops) + u32::from(invalid) {
            self.count_unsupported("malformed-tie");
        }
    }

    /// T-FIX-2021100：有音高音符的 tie 记账。stop 必须命中同
    /// `(key, voice, staff)` 且恰在本音符起点结束的待兑现 start，
    /// 否则该 stop 无依据（stop-only / pitch 不匹配 / 休止打断）；
    /// start 登记待兑现，part 结束未兑现的由
    /// [`Self::flush_pending_tie_starts`] 披露。重复标记与非法 type
    /// 逐个计数。合并行为本身不变：无 start 背书的 stop 若与前一
    /// 音符相接仍照旧合并，只是如实披露。
    fn account_tie_markers(&mut self, note: &NoteBuilder, key: u8, end: u64) {
        let (starts, stops, invalid) = note.tie_markers();
        let mut malformed = u32::from(invalid)
            + u32::from(starts.saturating_sub(1))
            + u32::from(stops.saturating_sub(1));
        if stops > 0 {
            let pending_key = (key, note.voice, note.staff, note.start_tick);
            match self.pending_tie_starts.get_mut(&pending_key) {
                Some(measures) => {
                    measures.pop();
                    if measures.is_empty() {
                        self.pending_tie_starts.remove(&pending_key);
                    }
                }
                None => malformed += 1,
            }
        }
        if starts > 0 {
            let m_idx = if COLLECT_REPORT {
                self.ensure_measure_idx()
            } else {
                None
            };
            self.pending_tie_starts
                .entry((key, note.voice, note.staff, end))
                .or_default()
                .push(m_idx);
        }
        for _ in 0..malformed {
            self.count_unsupported("malformed-tie");
        }
    }

    /// T-FIX-2021100：part 结束时仍未兑现的 tie start 逐个披露为
    /// `malformed-tie`（悬空 start / pitch 不匹配 / 休止打断的 start 侧）。
    fn flush_pending_tie_starts(&mut self) {
        let pending = std::mem::take(&mut self.pending_tie_starts);
        for measures in pending.into_values() {
            for m_idx in measures {
                self.count_unsupported_at("malformed-tie", m_idx);
            }
        }
    }

    /// 同一 tick 上内容相同的记录在 `run` 末尾排序后统一去重。
    fn push_tempo(&mut self, record: MidiTempo) {
        self.tempos.push(record);
    }

    fn parse_u64(&self, element: &'static str) -> Result<u64, MusicXmlError> {
        let text = self.pending_str().trim();
        text.parse::<u64>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: text.to_owned(),
            })
    }

    fn parse_i32(&self, element: &'static str) -> Result<i32, MusicXmlError> {
        let text = self.pending_str().trim();
        text.parse::<i32>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: text.to_owned(),
            })
    }

    fn parse_u32(&self, element: &'static str) -> Result<u32, MusicXmlError> {
        let text = self.pending_str().trim();
        text.parse::<u32>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: text.to_owned(),
            })
    }

    fn parse_u16(&self, element: &'static str) -> Result<u16, MusicXmlError> {
        let text = self.pending_str().trim();
        text.parse::<u16>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: text.to_owned(),
            })
    }

    fn parse_u8(&self, element: &'static str) -> Result<u8, MusicXmlError> {
        let text = self.pending_str().trim();
        text.parse::<u8>()
            .map_err(|_| MusicXmlError::InvalidNumber {
                element,
                text: text.to_owned(),
            })
    }
}

/// 需要读取文本的元素（其余元素的文本被丢弃，零分配）；
/// 返回规范化的 `'static` 元素名（供 [`MusicXmlError::TextTooLong`] 点名）。
fn text_element_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "step" => "step",
        "alter" => "alter",
        "octave" => "octave",
        "display-step" => "display-step",
        "display-octave" => "display-octave",
        "duration" => "duration",
        "voice" => "voice",
        "staff" => "staff",
        "divisions" => "divisions",
        "beats" => "beats",
        "beat-type" => "beat-type",
        "part-name" => "part-name",
        "work-title" => "work-title",
        "movement-title" => "movement-title",
        "chromatic" => "chromatic",
        "octave-change" => "octave-change",
        "text" => "text",
        "offset" => "offset",
        _ => return None,
    })
}

fn is_text_element(name: &str) -> bool {
    text_element_name(name).is_some()
}

/// "已知但本 MVP 未实现"的元素（登记在 [`MusicXmlScore::unsupported_elements`](crate::musicxml::MusicXmlScore::unsupported_elements)）。
fn is_unsupported_element(name: &str) -> bool {
    matches!(
        name,
        "key"
            | "clef"
            | "midi-device"
            | "midi-instrument"
            | "midi-channel"
            | "midi-program"
            | "midi-unpitched"
            | "score-instrument"
            | "instrument"
            | "part-group"
    )
}

/// 常见 MusicXML `<dynamics>` 记号 ⇒ MIDI 力度。
#[must_use]
fn dynamic_mark_velocity(name: &str) -> Option<u8> {
    match name {
        "pppp" => Some(24),
        "ppp" => Some(32),
        "pp" => Some(40),
        "p" => Some(52),
        "mp" => Some(64),
        "mf" => Some(MUSICXML_DEFAULT_VELOCITY),
        "f" => Some(96),
        "ff" => Some(112),
        "fff" => Some(120),
        "ffff" => Some(127),
        "sf" | "sfp" | "fz" | "rf" | "rfz" | "sforzando" => Some(112),
        "fp" => Some(96),
        _ => None,
    }
}

/// `<sound dynamics>` / `<note dynamics>` 的百分比 ⇒ MIDI 力度。
/// 两处属性共用同一换算：100 => 127，10 => 13，200 钳到 127。
fn parse_percent_dynamics(text: &str, element: &'static str) -> Result<u8, MusicXmlError> {
    let percent = text
        .trim()
        .parse::<f64>()
        .map_err(|_| MusicXmlError::InvalidNumber {
            element,
            text: text.to_owned(),
        })?;
    if !percent.is_finite() || percent < 0.0 {
        return Err(MusicXmlError::InvalidNumber {
            element,
            text: text.to_owned(),
        });
    }
    let velocity = (percent / 100.0 * 127.0).round();
    Ok(velocity.clamp(1.0, 127.0) as u8)
}

/// 音级字母 ⇒ `C=0 .. B=6`。
const fn step_index(character: char) -> Option<u8> {
    match character {
        'C' => Some(0),
        'D' => Some(2),
        'E' => Some(4),
        'F' => Some(5),
        'G' => Some(7),
        'A' => Some(9),
        'B' => Some(11),
        _ => None,
    }
}

/// MusicXML 音高 ⇒ MIDI 音高（C4 = 60）。
fn pitch_to_key(step: u8, alter: i32, octave: i32) -> Result<u8, MusicXmlError> {
    let key = (i64::from(octave) + 1) * 12 + i64::from(step) + i64::from(alter);
    if (0..=127).contains(&key) {
        Ok(key as u8)
    } else {
        Err(MusicXmlError::PitchOutOfRange {
            step: step_letter(step),
            alter,
            octave,
        })
    }
}

/// 记谱音高 ⇒ 实际音高：先按 [`pitch_to_key`] 算记谱音高，再加当前移调半音数
fn apply_transpose(step: u8, alter: i32, octave: i32, semitones: i32) -> Result<u8, MusicXmlError> {
    let written = pitch_to_key(step, alter, octave)?;
    let shifted = i64::from(written) + i64::from(semitones);
    if (0..=127).contains(&shifted) {
        Ok(shifted as u8)
    } else {
        Err(MusicXmlError::PitchOutOfRange {
            step: step_letter(step),
            alter,
            octave,
        })
    }
}

/// 音级下标 ⇒ 字母（错误上报用）。
const fn step_letter(step: u8) -> char {
    match step {
        0 => 'C',
        2 => 'D',
        4 => 'E',
        5 => 'F',
        7 => 'G',
        9 => 'A',
        _ => 'B',
    }
}

/// `divisions` 单位 ⇒ 960 PPQ tick（四舍五入）。
fn ticks_from_units(units: u64, divisions: u32) -> Result<u64, MusicXmlError> {
    if divisions == u32::from(DEFAULT_PPQ) {
        return Ok(units);
    }
    let numerator = u128::from(units) * u128::from(DEFAULT_PPQ);
    let denominator = u128::from(divisions);
    let rounded = (numerator + denominator / 2) / denominator;
    u64::try_from(rounded).map_err(|_| MusicXmlError::TickOverflow)
}

/// 不会溢出的 tick 加法。
fn tick_add(left: u64, right: u64) -> Result<u64, MusicXmlError> {
    left.checked_add(right).ok_or(MusicXmlError::TickOverflow)
}

#[cfg(test)]
mod chord_ticks_tests {
    use super::*;

    #[test]
    fn chord_note_keeps_base_tick_and_lyrics_are_collected() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
      <note>
        <pitch><step>E</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice>
        <lyric><text>la</text></lyric>
      </note>
      <note><chord/><pitch><step>G</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#;
        let score = parse_musicxml(xml.as_bytes()).expect("parse");
        let notes: Vec<(u8, u64, u64)> = score.parts[0]
            .notes
            .iter()
            .map(|n| (n.key, n.start_tick, n.duration_ticks))
            .collect();
        assert_eq!(notes, vec![(60, 0, 960), (64, 960, 960), (67, 960, 960)]);
        assert_eq!(score.lyrics.len(), 1);
        assert_eq!(score.lyrics[0].tick, 960);
        assert_eq!(score.lyrics[0].text, "la");
    }

    #[test]
    fn zero_tick_scaled_note_is_kept_at_one_tick() {
        // ISS-MYA75FW4-EBC4F2: divisions 极大时 duration=1 缩放四舍五入为
        // 0 tick，旧行为静默丢弃且无 loss 披露；现钳到最小 1 tick。
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>999999999</divisions></attributes>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
      <note><rest/><duration>1</duration><voice>1</voice></note>
      <note><pitch><step>E</step><octave>4</octave></pitch><duration>0</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#;
        let score = parse_musicxml(xml.as_bytes()).expect("parse");
        let notes: Vec<(u8, u64, u64)> = score.parts[0]
            .notes
            .iter()
            .map(|n| (n.key, n.start_tick, n.duration_ticks))
            .collect();
        assert_eq!(notes, vec![(60, 0, 1), (64, 1, 1)]);
    }

    #[test]
    fn interchangeable_alternate_meter_never_replaces_main_meter() {
        // ISS-MYBNZZY8-D85B8B: <interchangeable> is an alternate-meter
        // annotation counted as ignored; its beats/beat-type must not
        // last-wins over the main <time> values, in either order, and
        // an interchangeable-only <time> yields no meter at all.
        let wrap = |time: &str| {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1"><measure number="1">
    <attributes><divisions>1</divisions><time>{time}</time></attributes>
    <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
  </measure></part>
</score-partwise>"#
            )
        };
        let meter = |time: &str| {
            let score = parse_musicxml(wrap(time).as_bytes()).expect("parse");
            let meters: Vec<(Option<u8>, Option<u8>)> = score
                .tempos
                .iter()
                .filter(|t| t.numerator.is_some())
                .map(|t| (t.numerator, t.denominator_pow2))
                .collect();
            (
                meters,
                score.ignored_elements.get("interchangeable").copied(),
            )
        };
        // Main 3/4 + alternate 6/8: main wins, alternate counted ignored.
        assert_eq!(
            meter(
                "<beats>3</beats><beat-type>4</beat-type><interchangeable><beats>6</beats><beat-type>8</beat-type></interchangeable>"
            ),
            (vec![(Some(3), Some(2))], Some(1))
        );
        // Swapped: main 6/8 + alternate 3/4.
        assert_eq!(
            meter(
                "<beats>6</beats><beat-type>8</beat-type><interchangeable><beats>3</beats><beat-type>4</beat-type></interchangeable>"
            ),
            (vec![(Some(6), Some(3))], Some(1))
        );
        // Interchangeable only: no meter adopted, still counted ignored.
        assert_eq!(
            meter("<interchangeable><beats>6</beats><beat-type>8</beat-type></interchangeable>"),
            (vec![], Some(1))
        );
        // Plain meter control: unchanged, nothing ignored.
        assert_eq!(
            meter("<beats>4</beats><beat-type>4</beat-type>"),
            (vec![(Some(4), Some(2))], None)
        );
    }
}
