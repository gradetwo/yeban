//! MusicXML（`.musicxml`）的**写出** MVP —— 与 [`crate::musicxml::parse_musicxml`] 同一份白名单口径。
//!
//! ## 为什么是"第一期"
//!
//! 导入侧（[`crate::musicxml`]）已存在且是只读；本模块只补**写出**，使工程音符轨能与
//! 记谱软件交换。⛔ 不声称完整 MusicXML 4.0：只覆盖 **音高、时值、小节、速度、拍号**，
//! 其余一律**计数上报**（[`MusicXmlExportReport::unsupported`]），绝不静默丢弃。
//!
//! ## 做什么
//!
//! 输入 [`MusicXmlExportScore`]（标题 / 作曲 / divisions / 初始拍号 / 速度与拍号记录 /
//! 部件与音符），输出 [`MusicXmlExport`]（XML 文本 + 报告）。
//!
//! | 输入 | 写出 |
//! | :--- | :--- |
//! | `title` / `composer` | `work/work-title`、`identification/creator@type=composer` |
//! | `divisions`（默认 960 = [`DEFAULT_PPQ`](crate::midi::DEFAULT_PPQ)） | 每部件第一小节 `attributes/divisions`；`<duration>` 与 tick 1:1 |
//! | 初始拍号 | 每部件第一小节 `attributes/time`；小节长度 = `4 × divisions ÷ denominator × numerator` |
//! | `tempos` 里的 `microseconds_per_quarter` | 第一个部件里 `<direction><direction-type><sound tempo="…"/>` |
//! | `tempos` 里的 `numerator` + `denominator_pow2`（tick > 0） | 第一个部件里 `attributes/time` |
//! | 音符 `key` | `note/pitch/step` + 可选 `alter` + `octave`（升号拼写，C4 = 60） |
//! | 音符 `duration_ticks` | `note/duration`（tick 单位） |
//! | 跨小节 / 跨速度事件的音符 | **按分界点切开**并写 `tie start/stop`；导入侧按"恰好相接"合并 ⇒ 往返时值不变 |
//! | 间隙 | `<rest>` 补齐，光标连续 |
//!
//! ## 明确不覆盖（都进报告计数）
//!
//! - `velocity` ≠ [`DEFAULT_VELOCITY`](crate::musicxml::DEFAULT_VELOCITY)：写成力度方向
//!   `<direction><direction-type><dynamics><记号/></dynamics></direction-type><sound dynamics="百分比"/>`
//!   （T-FIX-2012513；记号取最近标准记号，百分比取 6 位小数、导入侧按 f64 解析 ⇒ 往返精确；
//!   力度变化时才写，同一力度连续音符不重复写；`last_velocity` 跨部件传递，
//!   因导入侧力度状态是全局的；力度 0 仍会写出，百分比钳到 1 ⇒ 回读为 1，见
//!   [`velocity_to_dynamic_mark`]）。
//! - 零时值音符（`duration_ticks == 0`）：导入侧本来就不产生 ⇒ 记 `zero-duration-note` 并跳过。
//! - `key` > 127：MIDI 音高不可表达 ⇒ 记 `pitch-out-of-range` 并跳过。
//! - 部件内**重叠**（起点早于光标且不是"同一 tick 的和弦"）：单光标无法表达 ⇒ 记
//!   `overlapping-note` 并顺延到光标处（⛔ 不静默改起点，报告里有数）。
//! - `voice == 0` / `staff == 0`：规整为 1 并记 `voice-or-staff-normalized`。
//! - 拍号事件落在 tick 0 且与初始拍号不同：以初始拍号为准，记 `time-signature-at-zero-ignored`。
//! - 拍号记录的 `denominator_pow2` 解码后不是 1/2/4/8/16/32：记 `time-signature-record-invalid` 并跳过。
//!
//! ## 确定性 [ARCH-DET-001]
//!
//! 输出只依赖输入：音符按 [`MusicXmlNote::sort_key`] 稳定排序，事件按 `(tick, kind)` 稳定排序，
//! 报告用 `BTreeMap`。同一输入 ⇒ 逐字节相同的 XML。

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::midi::{DEFAULT_PPQ, MidiTempo};
use crate::musicxml::{DEFAULT_VELOCITY, MusicXmlNote, MusicXmlPart};

use yeban_model::{ClipContent, TrackKind, YebanProjectV1};

/// 默认 `divisions`：与内部时钟 [`DEFAULT_PPQ`](crate::midi::DEFAULT_PPQ) 相同，`<duration>` 与 tick 1:1。
pub const DEFAULT_DIVISIONS: u32 = DEFAULT_PPQ as u32;

/// 写出侧的初始拍号（`denominator` 是字面分母，不是 2 的幂）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportTimeSignature {
    /// 每小节拍数（1..=32）。
    pub numerator: u8,
    /// 拍长分母（1/2/4/8/16/32）。
    pub denominator: u8,
}

impl Default for ExportTimeSignature {
    fn default() -> Self {
        Self {
            numerator: 4,
            denominator: 4,
        }
    }
}

/// 写出侧的一份分数。
#[derive(Clone, Debug, PartialEq)]
pub struct MusicXmlExportScore {
    /// 作品标题（空串 ⇒ 不写 `work-title`）。
    pub title: String,
    /// 作曲（None/空串 ⇒ 不写 `creator`）。
    pub composer: Option<String>,
    /// 每四分音符的 `<duration>` 单位数；必须 > 0，且 `4 × divisions` 能被拍号分母整除。
    pub divisions: u32,
    /// 初始拍号（第一小节 `attributes/time`）。
    pub time_signature: ExportTimeSignature,
    /// 速度/拍号记录（tick 以 `divisions` 为单位；960 PPQ 与导入侧一致）。
    pub tempos: Vec<MidiTempo>,
    /// 部件；按出现顺序写出。
    pub parts: Vec<MusicXmlPart>,
}

impl Default for MusicXmlExportScore {
    fn default() -> Self {
        Self {
            title: String::new(),
            composer: None,
            divisions: DEFAULT_DIVISIONS,
            time_signature: ExportTimeSignature::default(),
            tempos: Vec::new(),
            parts: Vec::new(),
        }
    }
}

/// 一次写出的计数报告。
///
/// `unsupported` 的键是**稳定的机器可读串**（不是给人看的句子），值为出现次数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MusicXmlExportReport {
    /// 写出的部件数。
    pub parts: u64,
    /// 写出的音符数（已剔除零时值与越界音高）。
    pub notes: u64,
    /// 写出的休止符数（补间隙用，不是源数据）。
    pub rests: u64,
    /// 拆出的音符段数（> 音符数时说明发生了跨小节/跨事件切分）。
    pub note_segments: u64,
    /// 写出的速度事件数。
    pub tempo_events: u64,
    /// 写出的拍号事件数（不含各部件第一小节的初始拍号）。
    pub time_signature_events: u64,
    /// 不支持 / 被降级的项 ⇒ 次数。
    pub unsupported: BTreeMap<String, u64>,
}

impl MusicXmlExportReport {
    /// 记一次不支持项。
    pub fn count_unsupported(&mut self, reason: &str) {
        *self.unsupported.entry(reason.to_owned()).or_insert(0) += 1;
    }

    /// 是否一切都能原样表达。
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.unsupported.is_empty()
    }

    /// 一行摘要（供日志 / 回执引用）。
    #[must_use]
    pub fn summary(&self) -> String {
        let mut text = format!(
            "parts={} notes={} rests={} segments={} tempo_events={} time_signature_events={} unsupported={:?}",
            self.parts,
            self.notes,
            self.rests,
            self.note_segments,
            self.tempo_events,
            self.time_signature_events,
            self.unsupported
        );
        if self.unsupported.is_empty() {
            text.push_str(" (clean)");
        }
        text
    }
}

/// 写出结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlExport {
    /// 完整 `.musicxml` 文本（UTF-8）。
    pub xml: String,
    /// 计数报告。
    pub report: MusicXmlExportReport,
}

/// 写出失败的原因（只有**结构性**错误；数据层问题进报告计数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicXmlExportError {
    /// `divisions == 0`。
    ZeroDivisions,
    /// `4 × divisions` 不能被拍号分母整除（小节长度不是整数 tick）。
    DivisionsNotDivisibleByBeat {
        /// 输入的 divisions。
        divisions: u32,
        /// 输入的拍号分母。
        denominator: u8,
    },
    /// 拍号分子为 0 或分母不是 1/2/4/8/16/32。
    InvalidTimeSignature {
        /// 分子。
        numerator: u8,
        /// 分母。
        denominator: u8,
    },
}

impl std::fmt::Display for MusicXmlExportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ZeroDivisions => write!(formatter, "divisions 必须 > 0"),
            Self::DivisionsNotDivisibleByBeat {
                divisions,
                denominator,
            } => write!(
                formatter,
                "divisions={divisions} × 4 不能被拍号分母 {denominator} 整除"
            ),
            Self::InvalidTimeSignature {
                numerator,
                denominator,
            } => write!(
                formatter,
                "拍号 {numerator}/{denominator} 非法（分子 1..=32，分母 1/2/4/8/16/32）"
            ),
        }
    }
}

impl std::error::Error for MusicXmlExportError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum EventKind {
    Tempo(u32),
    TimeSignature { numerator: u8, denominator: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Event {
    tick: u64,
    kind: EventKind,
}

/// 把一份分数写成 MusicXML 文本。
///
/// # Errors
///
/// 只在结构性参数非法时失败（见 [`MusicXmlExportError`]）；数据层的不支持项
/// 一律进 [`MusicXmlExportReport`]，⛔ 不静默吞掉。
/// BPM → 每四分音符微秒（与导入侧 `mpqn = round(60_000_000 / bpm)` 同一条口径）。
fn bpm_to_mpqn(bpm: f64) -> u32 {
    (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32
}

/// 力度 ⇒ 最近的标准 `<dynamics>` 记号（与导入侧
/// [`crate::musicxml`] 的 `dynamic_mark_velocity` 表同一口径：
/// `mf` = [`DEFAULT_VELOCITY`] = 80；平局取较低力度一侧的记号）。
/// 记号本身只是给人看的：精确值由 `<sound dynamics>` 的百分比承载。
#[must_use]
fn velocity_to_dynamic_mark(velocity: u8) -> &'static str {
    const MARKS: [(u8, &str); 10] = [
        (24, "pppp"),
        (32, "ppp"),
        (40, "pp"),
        (52, "p"),
        (64, "mp"),
        (80, "mf"),
        (96, "f"),
        (112, "ff"),
        (120, "fff"),
        (127, "ffff"),
    ];
    let mut best = MARKS[5];
    let mut best_diff = u8::MAX;
    for (value, mark) in MARKS {
        let diff = velocity.abs_diff(value);
        if diff < best_diff {
            best = (value, mark);
            best_diff = diff;
        }
    }
    best.1
}

/// 工程里**不能**进 MusicXML 的项 ⇒ 次数（与写出器报告合并后返回）。
fn count(counts: &mut BTreeMap<String, u64>, reason: &str) {
    *counts.entry(reason.to_owned()).or_insert(0) += 1;
}

/// T-FIX-2005996：把工程摊成写出侧分数；同时给出被跳过的项计数。
///
/// 口径（与 `yeban-app` 的 `--export-musicxml` / `yeban-mcp` 的
/// `yeban_export_musicxml` 共用，⛔ 不在各 crate 里各写一份）：
/// - 只导出**音符轨**：`TrackKind::Midi` 的 MIDI 摆放逐音符摊到同一部件；
///   音频轨 / 音频摆放在报告里计数跳过（⛔ 不静默）。
/// - 音符时间 = `摆放.start_tick + 音符.start_tick`（960 PPQ，与内部时钟一致）。
/// - 循环摆放**不展开**：只导出第一遍，按 `loop-not-unrolled` 计数。
/// - 静音摆放跳过并计数；主总线轨跳过并计数。
/// - 表现力字段（概率 / 连击 / 微时值 / 滑音 / 弯音 / 歌词）进报告计数
///   （MusicXML 第一期不表达这些）。
/// - 速度：`bpm` 落在 tick 0，`tempo_map` 逐 tick 输出；拍号：`time_signature` 落在 tick 0，
///   `time_signature_map` 逐 tick 输出。
#[must_use]
pub fn project_to_export_score(
    project: &YebanProjectV1,
) -> (MusicXmlExportScore, BTreeMap<String, u64>) {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();

    let signature = project.time_signature;
    let mut tempos = vec![MidiTempo {
        tick: 0,
        microseconds_per_quarter: Some(bpm_to_mpqn(project.bpm)),
        numerator: Some(signature.numerator),
        denominator_pow2: Some(signature.denominator.trailing_zeros() as u8),
    }];
    for (tick, bpm) in &project.tempo_map {
        if *tick == 0 {
            count(&mut counts, "tempo-map-at-zero-ignored");
            continue;
        }
        tempos.push(MidiTempo {
            tick: *tick,
            microseconds_per_quarter: Some(bpm_to_mpqn(*bpm)),
            numerator: None,
            denominator_pow2: None,
        });
    }
    for (tick, signature) in &project.time_signature_map {
        if *tick == 0 {
            count(&mut counts, "time-signature-map-at-zero-ignored");
            continue;
        }
        tempos.push(MidiTempo {
            tick: *tick,
            microseconds_per_quarter: None,
            numerator: Some(signature.numerator),
            denominator_pow2: Some(signature.denominator.trailing_zeros() as u8),
        });
    }

    let mut parts: Vec<MusicXmlPart> = Vec::new();
    for track_id in project.display_track_ids() {
        let Some(track) = project.tracks.get(&track_id) else {
            count(&mut counts, "track-missing");
            continue;
        };
        if track.kind == TrackKind::Master {
            if !track.clips.is_empty() {
                count(&mut counts, "master-track-clips-not-exported");
            }
            continue;
        }
        if track.kind == TrackKind::Audio {
            count(&mut counts, "audio-track-not-exported");
            continue;
        }

        let mut notes: Vec<MusicXmlNote> = Vec::new();
        for placement in track.clips.values() {
            if placement.muted {
                count(&mut counts, "muted-placement-skipped");
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                count(&mut counts, "missing-clip-pool-entry");
                continue;
            };
            match &entry.content {
                ClipContent::Midi {
                    notes: source_notes,
                } => {
                    if placement.loop_config.enabled {
                        count(&mut counts, "loop-not-unrolled");
                    }
                    for note in source_notes.values() {
                        if note.probability.is_some() {
                            count(&mut counts, "note-probability-not-exported");
                        }
                        if note.ratchet.is_some_and(|value| value > 1) {
                            count(&mut counts, "note-ratchet-not-exported");
                        }
                        if note.micro_timing_ticks.is_some_and(|value| value != 0) {
                            count(&mut counts, "note-micro-timing-not-exported");
                        }
                        if note.slide.is_some() {
                            count(&mut counts, "note-slide-not-exported");
                        }
                        if !note.pitch_bend_curve.is_empty() {
                            count(&mut counts, "note-pitch-bend-not-exported");
                        }
                        if note.syllable.is_some() || !note.phonemes.is_empty() {
                            count(&mut counts, "note-lyrics-not-exported");
                        }
                        notes.push(MusicXmlNote {
                            key: note.pitch,
                            velocity: note.velocity,
                            start_tick: placement.start_tick.saturating_add(note.start_tick),
                            duration_ticks: note.duration_ticks,
                            voice: 1,
                            staff: 1,
                        });
                    }
                }
                ClipContent::Audio { .. } => {
                    count(&mut counts, "audio-clip-not-exported");
                }
            }
        }
        if notes.is_empty() {
            continue;
        }
        parts.push(MusicXmlPart {
            id: format!("P{}", parts.len() + 1),
            name: track.name.clone(),
            notes,
        });
    }

    let score = MusicXmlExportScore {
        title: project.title.clone(),
        composer: (!project.author.trim().is_empty()).then(|| project.author.clone()),
        divisions: DEFAULT_DIVISIONS,
        time_signature: ExportTimeSignature {
            numerator: signature.numerator,
            denominator: signature.denominator,
        },
        tempos,
        parts,
    };
    (score, counts)
}

pub fn export_musicxml(score: &MusicXmlExportScore) -> Result<MusicXmlExport, MusicXmlExportError> {
    if score.divisions == 0 {
        return Err(MusicXmlExportError::ZeroDivisions);
    }
    let ts = score.time_signature;
    if ts.numerator == 0 || !matches!(ts.denominator, 1 | 2 | 4 | 8 | 16 | 32) {
        return Err(MusicXmlExportError::InvalidTimeSignature {
            numerator: ts.numerator,
            denominator: ts.denominator,
        });
    }
    let quarter_in_divisions = u64::from(score.divisions).saturating_mul(4);
    if quarter_in_divisions % u64::from(ts.denominator) != 0 {
        return Err(MusicXmlExportError::DivisionsNotDivisibleByBeat {
            divisions: score.divisions,
            denominator: ts.denominator,
        });
    }
    let measure_ticks = quarter_in_divisions / u64::from(ts.denominator) * u64::from(ts.numerator);

    let mut report = MusicXmlExportReport::default();

    // 1. 事件表：速度与拍号。tick 0 的拍号以 `time_signature` 为准。
    let mut events: Vec<Event> = Vec::new();
    for record in &score.tempos {
        if let Some(mpqn) = record.microseconds_per_quarter {
            events.push(Event {
                tick: record.tick,
                kind: EventKind::Tempo(mpqn),
            });
        }
        if let (Some(numerator), Some(pow2)) = (record.numerator, record.denominator_pow2) {
            let denominator = 1u8
                .checked_shl(u32::from(pow2))
                .filter(|&value| matches!(value, 1 | 2 | 4 | 8 | 16 | 32));
            let Some(denominator) = denominator.filter(|_| numerator > 0) else {
                report.count_unsupported("time-signature-record-invalid");
                continue;
            };
            if record.tick == 0 {
                if numerator != ts.numerator || denominator != ts.denominator {
                    report.count_unsupported("time-signature-at-zero-ignored");
                }
                continue;
            }
            events.push(Event {
                tick: record.tick,
                kind: EventKind::TimeSignature {
                    numerator,
                    denominator,
                },
            });
        }
    }
    events.sort_by_key(|event| (event.tick, event.kind));

    // 2. 部件 id 唯一化（空 id 补 `P{n}`；重复 id 追加后缀并计数）。
    let mut part_ids: Vec<String> = Vec::new();
    for (index, part) in score.parts.iter().enumerate() {
        let mut id = part.id.trim().to_owned();
        if id.is_empty() {
            id = format!("P{}", index + 1);
        }
        if part_ids.iter().any(|existing| existing == &id) {
            report.count_unsupported("duplicate-part-id");
            id = format!("{id}-{}", index + 1);
        }
        part_ids.push(id);
    }
    if part_ids.is_empty() {
        part_ids.push("P1".to_owned());
    }

    // 3. 骨架。
    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<score-partwise version=\"4.0\">\n");
    if !score.title.trim().is_empty() {
        let _ = writeln!(
            xml,
            "<work><work-title>{}</work-title></work>",
            escape(&score.title)
        );
    }
    if let Some(composer) = score
        .composer
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        let _ = writeln!(
            xml,
            "<identification><creator type=\"composer\">{}</creator></identification>",
            escape(composer)
        );
    }
    xml.push_str("<part-list>\n");
    for (index, id) in part_ids.iter().enumerate() {
        let name = score
            .parts
            .get(index)
            .map(|part| part.name.trim())
            .filter(|name| !name.is_empty())
            .map_or_else(
                || {
                    if index == 0 {
                        "Music".to_owned()
                    } else {
                        format!("Part {}", index + 1)
                    }
                },
                str::to_owned,
            );
        let _ = writeln!(
            xml,
            "<score-part id=\"{}\"><part-name>{}</part-name></score-part>",
            escape(id),
            escape(&name)
        );
    }
    xml.push_str("</part-list>\n");

    // 4. 逐部件写出。事件只进第一个部件（导入侧的速度表是全局的）。
    let initial_attributes = format!(
        "<attributes><divisions>{}</divisions><time><beats>{}</beats><beat-type>{}</beat-type></time></attributes>",
        score.divisions, ts.numerator, ts.denominator
    );
    // T-FIX-2012513：力度状态跨部件传递（导入侧 `current_velocity` 是解析器全局，
    // 部件切换不重置；上一部件尾力度 ≠ 下一部件首音符力度时必须补一条方向）。
    let mut last_velocity = DEFAULT_VELOCITY;
    for (index, id) in part_ids.iter().enumerate() {
        let notes: &[MusicXmlNote] = score
            .parts
            .get(index)
            .map_or(&[], |part| part.notes.as_slice());
        let mut writer = PartWriter::new(
            measure_ticks,
            initial_attributes.clone(),
            &mut report,
            if index == 0 { &events } else { &[] },
            last_velocity,
        );
        let _ = writeln!(xml, "<part id=\"{}\">", escape(id));
        writer.write_part(&mut xml, notes);
        last_velocity = writer.last_velocity;
        xml.push_str("</part>\n");
        report.parts += 1;
    }
    xml.push_str("</score-partwise>\n");

    Ok(MusicXmlExport { xml, report })
}

struct PartWriter<'r, 'e> {
    measure_ticks: u64,
    initial_attributes: String,
    cursor: u64,
    measure_index: u64,
    measure_open: bool,
    last_note_start: Option<u64>,
    events: &'e [Event],
    event_index: usize,
    /// T-FIX-2012513：上次写出的力度（初值 [`DEFAULT_VELOCITY`]）；力度变化时才写
    /// 新的力度方向。跨部件由调用方传递（导入侧力度状态是全局的）。
    last_velocity: u8,
    report: &'r mut MusicXmlExportReport,
}

impl<'r, 'e> PartWriter<'r, 'e> {
    fn new(
        measure_ticks: u64,
        initial_attributes: String,
        report: &'r mut MusicXmlExportReport,
        events: &'e [Event],
        last_velocity: u8,
    ) -> Self {
        Self {
            measure_ticks,
            initial_attributes,
            cursor: 0,
            measure_index: 0,
            measure_open: false,
            last_note_start: None,
            events,
            event_index: 0,
            last_velocity,
            report,
        }
    }

    /// T-FIX-2012513：在当前光标处写一条力度方向，并把 `last_velocity` 记为新值。
    ///
    /// 百分比 = `velocity / 127 × 100`，6 位小数：导入侧按 f64 解析，
    /// 往返误差 < 1e-6 个力度单位，1..=127 全量精确（整数百分比会量化，
    /// 如 120 ⇒ 94% ⇒ 119，⛔ 不用）。力度 0 没有可写百分比，钳到 1 ⇒ 回读为 1。
    fn emit_dynamics_direction(&mut self, xml: &mut String, velocity: u8) {
        let mark = velocity_to_dynamic_mark(velocity);
        let percent = (f64::from(velocity) / 127.0 * 100.0).clamp(1.0, 100.0);
        self.ensure_measure(xml);
        let _ = writeln!(
            xml,
            "<direction><direction-type><dynamics><{mark}/></dynamics></direction-type><sound dynamics=\"{percent:.6}\"/></direction>"
        );
        self.last_velocity = velocity;
    }

    fn write_part(&mut self, xml: &mut String, notes: &[MusicXmlNote]) {
        let mut ordered: Vec<MusicXmlNote> = notes
            .iter()
            .filter(|note| {
                if note.duration_ticks == 0 {
                    self.report.count_unsupported("zero-duration-note");
                    return false;
                }
                if note.key > 127 {
                    self.report.count_unsupported("pitch-out-of-range");
                    return false;
                }
                // T-FIX-2012513：velocity 经力度方向写出（见 `emit_note`），不再计数。
                true
            })
            .copied()
            .collect();
        ordered.sort_by_key(|note| note.sort_key());

        self.ensure_measure(xml);
        self.fire_events(xml);

        for note in ordered {
            let mut voice = note.voice;
            let mut staff = note.staff;
            if voice == 0 || staff == 0 {
                self.report.count_unsupported("voice-or-staff-normalized");
                voice = voice.max(1);
                staff = staff.max(1);
            }
            self.emit_note(xml, note, voice, staff);
        }

        // 收尾：把最后一个音符之后的事件补齐。
        if let Some(last_tick) = self.events.last().map(|event| event.tick) {
            self.rest_to(xml, last_tick);
            self.fire_events(xml);
        }
        self.close_measure(xml);
    }

    fn ensure_measure(&mut self, xml: &mut String) {
        if self.measure_open {
            return;
        }
        self.measure_open = true;
        let number = self.measure_index + 1;
        if self.measure_index == 0 {
            let attrs = self.initial_attributes.clone();
            let _ = writeln!(xml, "<measure number=\"{number}\">{attrs}");
        } else {
            let _ = writeln!(xml, "<measure number=\"{number}\">");
        }
    }

    fn close_measure(&mut self, xml: &mut String) {
        if self.measure_open {
            xml.push_str("</measure>\n");
            self.measure_open = false;
            self.measure_index += 1;
        }
    }

    fn next_bar(&self) -> u64 {
        (self.measure_index + 1).saturating_mul(self.measure_ticks)
    }

    fn emit_rest(&mut self, xml: &mut String, duration: u64) {
        let _ = writeln!(
            xml,
            "<note><rest/><duration>{duration}</duration><voice>1</voice></note>"
        );
        self.report.rests += 1;
    }

    /// 用休止符把光标推进到 `target`，途中在小节线与事件 tick 处断开。
    fn rest_to(&mut self, xml: &mut String, target: u64) {
        while self.cursor < target {
            self.ensure_measure(xml);
            let mut stop = target.min(self.next_bar());
            if let Some(event) = self.events.get(self.event_index)
                && event.tick > self.cursor
                && event.tick <= stop
            {
                stop = event.tick;
            }
            if stop > self.cursor {
                let duration = stop - self.cursor;
                self.emit_rest(xml, duration);
                self.cursor = stop;
            }
            if self.cursor == self.next_bar() {
                self.close_measure(xml);
                continue;
            }
            self.fire_events(xml);
            if stop == self.cursor && self.event_index == self.events.len() {
                break;
            }
        }
    }

    fn fire_events(&mut self, xml: &mut String) {
        while let Some(event) = self.events.get(self.event_index) {
            if event.tick != self.cursor {
                break;
            }
            self.ensure_measure(xml);
            match event.kind {
                EventKind::Tempo(mpqn) => {
                    let bpm = 60_000_000.0 / f64::from(mpqn);
                    let _ = writeln!(
                        xml,
                        "<direction><direction-type><sound tempo=\"{bpm:.6}\"/></direction-type></direction>"
                    );
                    self.report.tempo_events += 1;
                }
                EventKind::TimeSignature {
                    numerator,
                    denominator,
                } => {
                    let _ = writeln!(
                        xml,
                        "<attributes><time><beats>{numerator}</beats><beat-type>{denominator}</beat-type></time></attributes>"
                    );
                    self.report.time_signature_events += 1;
                }
            }
            self.event_index += 1;
        }
    }

    fn emit_note(&mut self, xml: &mut String, note: MusicXmlNote, voice: u16, staff: u16) {
        let end = note.start_tick.saturating_add(note.duration_ticks);

        // 同一 tick 的和弦：紧跟上一个音符，不推进光标。
        if self.last_note_start == Some(note.start_tick) && note.start_tick <= self.cursor {
            self.ensure_measure(xml);
            // T-FIX-2012513：和弦内换力度同样要在该音符前写方向（导入侧按顺序读）。
            if note.velocity != self.last_velocity {
                self.emit_dynamics_direction(xml, note.velocity);
            }
            Self::write_note(
                xml,
                note,
                note.start_tick,
                end,
                false,
                false,
                true,
                voice,
                staff,
            );
            self.cursor = self.cursor.max(end);
            self.last_note_start = Some(note.start_tick);
            self.report.notes += 1;
            self.report.note_segments += 1;
            return;
        }

        let start = if note.start_tick < self.cursor {
            self.report.count_unsupported("overlapping-note");
            self.cursor
        } else {
            note.start_tick
        };
        let end = start.saturating_add(note.duration_ticks);
        self.rest_to(xml, start);
        self.fire_events(xml);
        // T-FIX-2012513：力度变化时在该音符第一段之前写方向。
        if note.velocity != self.last_velocity {
            self.emit_dynamics_direction(xml, note.velocity);
        }

        let mut segment_start = start;
        let mut first = true;
        loop {
            self.ensure_measure(xml);
            self.fire_events(xml);
            let mut segment_end = end.min(self.next_bar());
            if let Some(event) = self.events.get(self.event_index)
                && event.tick > segment_start
                && event.tick < segment_end
            {
                segment_end = event.tick;
            }
            if segment_end <= segment_start {
                segment_end = end;
            }
            let tie_start = segment_end < end;
            let tie_stop = !first;
            Self::write_note(
                xml,
                note,
                segment_start,
                segment_end,
                tie_start,
                tie_stop,
                false,
                voice,
                staff,
            );
            self.report.note_segments += 1;
            self.cursor = segment_end;
            segment_start = segment_end;
            first = false;
            if self.cursor == self.next_bar() {
                self.close_measure(xml);
            }
            if segment_start >= end {
                break;
            }
        }
        self.last_note_start = Some(start);
        self.report.notes += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn write_note(
        xml: &mut String,
        note: MusicXmlNote,
        start: u64,
        end: u64,
        tie_start: bool,
        tie_stop: bool,
        chord: bool,
        voice: u16,
        staff: u16,
    ) {
        let duration = end.saturating_sub(start).max(1);
        xml.push_str("<note>");
        if chord {
            xml.push_str("<chord/>");
        }
        let (step, alter, octave) = pitch_parts(note.key);
        let _ = write!(xml, "<pitch><step>{step}</step>");
        if alter != 0 {
            let _ = write!(xml, "<alter>{alter}</alter>");
        }
        let _ = write!(
            xml,
            "<octave>{octave}</octave></pitch><duration>{duration}</duration>"
        );
        if tie_start {
            xml.push_str("<tie type=\"start\"/>");
        }
        if tie_stop {
            xml.push_str("<tie type=\"stop\"/>");
        }
        let _ = write!(xml, "<voice>{voice}</voice><staff>{staff}</staff>");
        if tie_start || tie_stop {
            xml.push_str("<notations>");
            if tie_start {
                xml.push_str("<tied type=\"start\"/>");
            }
            if tie_stop {
                xml.push_str("<tied type=\"stop\"/>");
            }
            xml.push_str("</notations>");
        }
        xml.push_str("</note>\n");
    }
}

/// MIDI 音高 ⇒ (step 字母, alter 半音数, octave)。升号拼写；C4 = 60。
fn pitch_parts(key: u8) -> (char, i8, i32) {
    const STEPS: [(char, i8); 12] = [
        ('C', 0),
        ('C', 1),
        ('D', 0),
        ('D', 1),
        ('E', 0),
        ('F', 0),
        ('F', 1),
        ('G', 0),
        ('G', 1),
        ('A', 0),
        ('A', 1),
        ('B', 0),
    ];
    let (step, alter) = STEPS[(key % 12) as usize];
    (step, alter, (key / 12) as i32 - 1)
}

/// 最小 XML 文本转义（`& < > " '`）。
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musicxml::parse_musicxml;

    fn note(key: u8, start: u64, duration: u64) -> MusicXmlNote {
        MusicXmlNote {
            key,
            velocity: DEFAULT_VELOCITY,
            start_tick: start,
            duration_ticks: duration,
            voice: 1,
            staff: 1,
        }
    }

    #[test]
    fn roundtrip_keeps_pitch_and_duration_across_barlines_and_events() {
        let score = MusicXmlExportScore {
            title: "Round Trip".to_owned(),
            composer: Some("Tester".to_owned()),
            divisions: 960,
            time_signature: ExportTimeSignature {
                numerator: 4,
                denominator: 4,
            },
            tempos: vec![
                MidiTempo {
                    tick: 0,
                    microseconds_per_quarter: Some(500_000),
                    numerator: Some(4),
                    denominator_pow2: Some(2),
                },
                MidiTempo {
                    tick: 1920,
                    microseconds_per_quarter: Some(400_000),
                    numerator: None,
                    denominator_pow2: None,
                },
                MidiTempo {
                    tick: 2880,
                    microseconds_per_quarter: None,
                    numerator: Some(3),
                    denominator_pow2: Some(2),
                },
            ],
            parts: vec![MusicXmlPart {
                id: "P1".to_owned(),
                name: "Lead".to_owned(),
                notes: vec![
                    note(60, 0, 960),
                    // 一条长音符：跨过第 1 小节线（3840），且体内含速度 1920 与拍号 2880 两个事件。
                    note(62, 960, 3360),
                    note(64, 4320, 480),
                    note(65, 4800, 960),
                ],
            }],
        };
        let export = export_musicxml(&score).expect("导出");
        assert_eq!(export.report.notes, 4);
        assert!(
            export.report.note_segments > export.report.notes,
            "跨小节音符必须被切段：{}",
            export.report.summary()
        );
        let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");
        assert_eq!(parsed.parts.len(), 1);
        let notes = &parsed.parts[0].notes;
        assert_eq!(notes.len(), 4, "切分后必须被 tie 合回 4 条");
        let mut expected = score.parts[0].notes.clone();
        expected.sort_by_key(|note| note.sort_key());
        for (parsed_note, source) in notes.iter().zip(expected.iter()) {
            assert_eq!(parsed_note.key, source.key, "音高必须一致");
            assert_eq!(
                parsed_note.duration_ticks, source.duration_ticks,
                "时值必须一致"
            );
            assert_eq!(parsed_note.start_tick, source.start_tick, "起点必须一致");
        }
        let tempos: Vec<_> = parsed
            .tempos
            .iter()
            .filter_map(|tempo| {
                tempo
                    .microseconds_per_quarter
                    .map(|mpqn| (tempo.tick, mpqn))
            })
            .collect();
        assert_eq!(tempos, vec![(0, 500_000), (1920, 400_000)]);
        assert!(parsed.tempos.iter().any(|tempo| {
            tempo.tick == 2880 && tempo.numerator == Some(3) && tempo.denominator_pow2 == Some(2)
        }));
    }

    #[test]
    fn unsupported_items_are_counted_not_silently_dropped() {
        let mut out_of_range = note(60, 0, 480);
        out_of_range.key = 200;
        let mut loud = note(60, 480, 480);
        loud.velocity = 120;
        let score = MusicXmlExportScore {
            parts: vec![MusicXmlPart {
                id: "P1".to_owned(),
                name: "Lead".to_owned(),
                notes: vec![note(60, 0, 0), out_of_range, loud],
            }],
            ..MusicXmlExportScore::default()
        };
        let export = export_musicxml(&score).expect("导出");
        assert_eq!(
            export.report.unsupported.get("zero-duration-note"),
            Some(&1)
        );
        assert_eq!(
            export.report.unsupported.get("pitch-out-of-range"),
            Some(&1)
        );
        // T-FIX-2012513：velocity 现在经力度方向写出，不再计数；回读力度精确为 120。
        assert_eq!(export.report.unsupported.get("velocity-not-exported"), None);
        let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");
        assert_eq!(
            parsed.note_count(),
            1,
            "零时值与越界音高不得写出，只剩带力度的一条"
        );
        assert_eq!(
            parsed.parts[0].notes[0].velocity, 120,
            "力度 120 经小数百分比往返精确（整数百分比会量化成 119）"
        );
    }

    /// 判据 (T-FIX-2012513)：力度经 `<direction>` 往返精确；同一力度连续音符
    /// 不重复写方向；回到默认力度（80）同样写方向（导入侧状态须同步回 80）。
    #[test]
    fn velocity_round_trips_through_dynamics_directions() {
        let mut soft = note(60, 0, 480);
        soft.velocity = 64;
        let mut loud = note(62, 480, 480);
        loud.velocity = 96;
        let mut loudest = note(64, 960, 480);
        loudest.velocity = 127;
        let mut back_to_default = note(65, 1440, 480);
        back_to_default.velocity = DEFAULT_VELOCITY;
        let mut again_loud = note(67, 1920, 480);
        again_loud.velocity = 100;
        let score = MusicXmlExportScore {
            parts: vec![MusicXmlPart {
                id: "P1".to_owned(),
                name: "Lead".to_owned(),
                notes: vec![soft, loud, loudest, back_to_default, again_loud],
            }],
            ..MusicXmlExportScore::default()
        };
        let export = export_musicxml(&score).expect("导出");
        assert_eq!(export.report.unsupported.get("velocity-not-exported"), None);
        assert_eq!(
            export.xml.matches("<direction>").count(),
            5,
            "64/96/127/80/100 五次力度变化 ⇒ 五条力度方向"
        );
        let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");
        assert_eq!(
            parsed.parts[0]
                .notes
                .iter()
                .map(|note| (note.key, note.velocity))
                .collect::<Vec<_>>(),
            vec![(60, 64), (62, 96), (64, 127), (65, 80), (67, 100)],
            "五颗音符的力度逐颗往返精确"
        );
    }

    /// 判据 (T-FIX-2012513)：力度状态跨部件传递。P1 尾力度 112，P2 首音符为默认力度 80
    /// ⇒ 导出必须在 P2 首音符前补一条方向；否则导入侧读 P2 会沿用 112。
    #[test]
    fn velocity_state_carries_across_parts() {
        let mut loud = note(60, 0, 480);
        loud.velocity = 112;
        let soft = note(62, 0, 480);
        let score = MusicXmlExportScore {
            parts: vec![
                MusicXmlPart {
                    id: "P1".to_owned(),
                    name: "A".to_owned(),
                    notes: vec![loud],
                },
                MusicXmlPart {
                    id: "P2".to_owned(),
                    name: "B".to_owned(),
                    notes: vec![soft],
                },
            ],
            ..MusicXmlExportScore::default()
        };
        let export = export_musicxml(&score).expect("导出");
        let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");
        assert_eq!(
            parsed
                .parts
                .iter()
                .map(|part| part
                    .notes
                    .iter()
                    .map(|note| note.velocity)
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            vec![vec![112], vec![80]],
            "P1 尾力度 112 不得泄漏到 P2 的默认力度音符"
        );
    }

    #[test]
    fn empty_score_still_has_a_valid_skeleton() {
        let export = export_musicxml(&MusicXmlExportScore::default()).expect("导出");
        let parsed = parse_musicxml(export.xml.as_bytes()).expect("回读");
        assert_eq!(parsed.note_count(), 0);
        assert!(export.xml.contains("<score-partwise"));
        assert!(export.xml.contains("<part-list>"));
    }

    #[test]
    fn invalid_divisions_are_rejected() {
        let score = MusicXmlExportScore {
            divisions: 0,
            ..MusicXmlExportScore::default()
        };
        assert_eq!(
            export_musicxml(&score),
            Err(MusicXmlExportError::ZeroDivisions)
        );
        let score = MusicXmlExportScore {
            divisions: 100,
            time_signature: ExportTimeSignature {
                numerator: 4,
                denominator: 32,
            },
            ..MusicXmlExportScore::default()
        };
        assert!(matches!(
            export_musicxml(&score),
            Err(MusicXmlExportError::DivisionsNotDivisibleByBeat { .. })
        ));
    }
}
