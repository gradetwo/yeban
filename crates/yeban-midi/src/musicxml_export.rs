//! MusicXML（`.musicxml`）的**写出** MVP —— 与 [`crate::musicxml::parse_musicxml`] 同一份白名单口径。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use crate::midi::{DEFAULT_PPQ, MidiTempo};
use crate::musicxml::{MUSICXML_DEFAULT_VELOCITY, MusicXmlNote, MusicXmlPart};

use yeban_model::{ClipContent, TrackKind, YebanProjectV1};

/// 默认 `divisions`：与内部时钟 [`DEFAULT_PPQ`](crate::midi::DEFAULT_PPQ) 相同，`<duration>` 与 tick 1:1。
pub const DEFAULT_DIVISIONS: u32 = DEFAULT_PPQ as u32;

/// MusicXML 导出唯一接受的扩展名（不含点）：导出恒写纯 XML 文本。
pub const MUSICXML_EXPORT_EXTENSION: &str = "musicxml";

/// T-FIX-2018801：导出落点后缀门禁（MCP 与 CLI 共用这一处定义）。
///
/// 只接受 `.musicxml`（大小写不敏感）；`.mxl` 是 ZIP 压缩容器（只进不出）、
/// `.xml`/`.pdf`/无后缀等其余形状一律返回点名实际后缀的拒绝文案，
/// 避免纯 XML 文本冒充容器或落进误导性后缀且无警告。
#[must_use]
pub fn musicxml_export_extension_rejection(path: &Path) -> Option<String> {
    let extension = path.extension().map(|ext| ext.to_string_lossy());
    if extension
        .as_deref()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(MUSICXML_EXPORT_EXTENSION))
    {
        return None;
    }
    let received = extension
        .map(|ext| format!(".{ext}"))
        .unwrap_or_else(|| "无后缀".to_owned());
    Some(format!(
        "拒绝导出到 `{}`：MusicXML 导出为纯 XML 文本，只接受 .musicxml 后缀（实际 {received}）；.mxl 压缩容器只进不出",
        path.display()
    ))
}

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
    /// 工程总尾端 tick（用于保留摆放延长出的尾部空小节；0 = 按音符与事件自然结束）。
    pub end_tick: u64,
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
            end_tick: 0,
        }
    }
}

/// 一次写出的计数报告。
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
    /// 写出的最大小节数（各部件小节数一致；回执 `measures` 同源）。
    pub measures: u64,
    /// 不支持 / 被降级的项 ⇒ 次数。
    pub unsupported: BTreeMap<String, u64>,
}

impl MusicXmlExportReport {
    /// 记一次不支持项。
    pub fn count_unsupported(&mut self, reason: &str) {
        if let Some(slot) = self.unsupported.get_mut(reason) {
            *slot += 1;
        } else {
            self.unsupported.insert(reason.to_owned(), 1);
        }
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
fn bpm_to_mpqn(bpm: f64) -> u32 {
    (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32
}

/// 力度 ⇒ 最近的标准 `<dynamics>` 记号（与导入侧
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
#[inline]
fn count(counts: &mut BTreeMap<String, u64>, reason: &str) {
    if let Some(slot) = counts.get_mut(reason) {
        *slot += 1;
    } else {
        counts.insert(reason.to_owned(), 1);
    }
}

/// T-FIX-2005996：把工程摊成写出侧分数；同时给出被跳过的项计数。
#[must_use]
pub fn project_to_export_score(
    project: &YebanProjectV1,
) -> (MusicXmlExportScore, BTreeMap<String, u64>) {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    // ISS-MXVWSJ8H：映射层静默丢弃段落/场景、路由边（含发送）与设备链。
    for _ in project.sections.values() {
        count(&mut counts, "section-markers-not-exported");
    }
    for _ in project.scenes.values() {
        count(&mut counts, "scene-markers-not-exported");
    }
    for _ in project.routing_graph.edges.values() {
        count(&mut counts, "routing-edges-not-exported");
    }
    // T-FIX-2021078: MusicXML has no placement-cue carry; every cue is lost.
    for _ in project.placement_cues.values() {
        count(&mut counts, "placement-cues-not-exported");
    }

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

    let any_track_solo = project.any_solo_excluding_master();
    let any_clip_solo = project.any_clip_solo();
    let mut parts: Vec<MusicXmlPart> = Vec::new();
    let mut end_tick: u64 = 0;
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
        if track.kind == TrackKind::AuxReturn {
            count(&mut counts, "aux-track-not-exported");
            continue;
        }
        if !project.track_is_audible_with(track.id, any_track_solo) {
            count(&mut counts, "inaudible-track-skipped");
            continue;
        }
        for _ in &track.devices {
            count(&mut counts, "insert-devices-not-exported");
        }
        if track.delay_samples.is_some_and(|delay| delay != 0) {
            count(&mut counts, "track-delay-not-exported");
        }
        for lane in track.automation_lanes.values() {
            if lane.read_enabled && !lane.points.is_empty() {
                count(&mut counts, "automation-lanes-not-exported");
            }
        }

        let mut notes: Vec<MusicXmlNote> = Vec::new();
        for placement in track.clips.values() {
            if !YebanProjectV1::placement_is_audible_with(placement, any_clip_solo) {
                count(&mut counts, "muted-placement-skipped");
                continue;
            }
            if placement.offset_samples.is_some_and(|offset| offset != 0) {
                count(&mut counts, "placement-offset-not-exported");
            }
            if project.placement_cues.contains_key(&placement.id) {
                count(&mut counts, "placement-cues-not-exported");
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                count(&mut counts, "missing-clip-pool-entry");
                continue;
            };
            match &entry.content {
                ClipContent::Midi {
                    notes: source_notes,
                } => {
                    end_tick = end_tick.max(
                        placement
                            .start_tick
                            .saturating_add(placement.duration_ticks),
                    );
                    if placement.loop_config.enabled {
                        count(&mut counts, "loop-not-unrolled");
                    }
                    notes.reserve(source_notes.len());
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
                        if note
                            .detune_cents
                            .is_some_and(|c| c.is_finite() && c.abs() > 1e-4)
                        {
                            count(&mut counts, "note-detune-not-exported");
                        }
                        if note.syllable.is_some() || !note.phonemes.is_empty() {
                            count(&mut counts, "note-lyrics-not-exported");
                        }
                        let trimmed_duration = if placement.duration_ticks > 0 {
                            if note.start_tick >= placement.duration_ticks {
                                count(&mut counts, "note-trimmed-to-placement");
                                continue;
                            }
                            let remaining = placement.duration_ticks - note.start_tick;
                            if note.duration_ticks > remaining {
                                count(&mut counts, "note-trimmed-to-placement");
                            }
                            note.duration_ticks.min(remaining)
                        } else {
                            note.duration_ticks
                        };
                        notes.push(MusicXmlNote {
                            key: note.pitch,
                            velocity: note.velocity,
                            start_tick: placement.start_tick.saturating_add(note.start_tick),
                            duration_ticks: trimmed_duration,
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
            count(&mut counts, "empty-track-omitted");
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
        end_tick,
    };
    (score, counts)
}

/// 把已投影的乐谱写成 MusicXML 文本 + 计数报告；`divisions`/拍号不合法时
/// 精确报错（见 [`MusicXmlExportError`]），不产出半成品。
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
            if quarter_in_divisions % u64::from(denominator) != 0 {
                report.count_unsupported("time-signature-record-invalid");
                continue;
            }
            let event_measure_ticks =
                quarter_in_divisions / u64::from(denominator) * u64::from(numerator);
            if event_measure_ticks == 0 {
                report.count_unsupported("time-signature-record-invalid");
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

    let mut part_ids: Vec<String> = Vec::with_capacity(score.parts.len().max(1));
    let mut seen_part_ids: BTreeSet<String> = BTreeSet::new();
    for (index, part) in score.parts.iter().enumerate() {
        let mut id = part.id.trim().to_owned();
        if id.is_empty() {
            id = format!("P{}", index + 1);
        }
        if !seen_part_ids.insert(id.clone()) {
            report.count_unsupported("duplicate-part-id");
            id = format!("{id}-{}", index + 1);
            seen_part_ids.insert(id.clone());
        }
        part_ids.push(id);
    }
    if part_ids.is_empty() {
        part_ids.push("P1".to_owned());
    }

    let total_notes: usize = score.parts.iter().map(|part| part.notes.len()).sum();
    let mut xml = String::with_capacity(4096 + total_notes.saturating_mul(160));
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<score-partwise version=\"4.0\">\n");
    if !score.title.trim().is_empty() {
        xml.push_str("<work><work-title>");
        push_escaped(&mut xml, &score.title);
        xml.push_str("</work-title></work>\n");
    }
    if let Some(composer) = score
        .composer
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        xml.push_str("<identification><creator type=\"composer\">");
        push_escaped(&mut xml, composer);
        xml.push_str("</creator></identification>\n");
    }
    xml.push_str("<part-list>\n");
    for (index, id) in part_ids.iter().enumerate() {
        xml.push_str("<score-part id=\"");
        push_escaped(&mut xml, id);
        xml.push_str("\"><part-name>");
        match score
            .parts
            .get(index)
            .map(|part| part.name.trim())
            .filter(|name| !name.is_empty())
        {
            Some(name) => push_escaped(&mut xml, name),
            None if index == 0 => xml.push_str("Music"),
            None => {
                xml.push_str("Part ");
                push_u64(&mut xml, (index + 1) as u64);
            }
        }
        xml.push_str("</part-name></score-part>\n");
    }
    xml.push_str("</part-list>\n");

    let global_end_tick = score
        .parts
        .iter()
        .flat_map(|part| part.notes.iter())
        .filter(|note| note.duration_ticks > 0 && note.key <= 127)
        .map(|note| note.start_tick.saturating_add(note.duration_ticks))
        .chain(events.iter().map(|event| event.tick))
        .chain(core::iter::once(score.end_tick))
        .max()
        .unwrap_or(0);
    let initial_attributes = format!(
        "<attributes><divisions>{}</divisions><time><beats>{}</beats><beat-type>{}</beat-type></time></attributes>",
        score.divisions, ts.numerator, ts.denominator
    );
    let mut last_velocity = MUSICXML_DEFAULT_VELOCITY;
    for (index, id) in part_ids.iter().enumerate() {
        let notes: &[MusicXmlNote] = score
            .parts
            .get(index)
            .map_or(&[], |part| part.notes.as_slice());
        let mut writer = PartWriter::new(
            quarter_in_divisions,
            measure_ticks,
            &initial_attributes,
            &mut report,
            &events,
            index == 0,
            global_end_tick,
            last_velocity,
        );
        xml.push_str("<part id=\"");
        push_escaped(&mut xml, id);
        xml.push_str("\">\n");
        writer.write_part(&mut xml, notes);
        last_velocity = writer.last_velocity;
        xml.push_str("</part>\n");
        report.parts += 1;
    }
    xml.push_str("</score-partwise>\n");

    Ok(MusicXmlExport { xml, report })
}

struct PartWriter<'r, 'e, 'a> {
    quarter_in_divisions: u64,
    measure_ticks: u64,
    current_bar_start: u64,
    initial_attributes: &'a str,
    cursor: u64,
    measure_index: u64,
    measure_open: bool,
    last_note_start: Option<u64>,
    events: &'e [Event],
    event_index: usize,
    emit_tempo: bool,
    global_end_tick: u64,
    /// T-FIX-2012513：上次写出的力度（初值 [`MUSICXML_DEFAULT_VELOCITY`]）；力度变化时才写
    last_velocity: u8,
    report: &'r mut MusicXmlExportReport,
}

impl<'r, 'e, 'a> PartWriter<'r, 'e, 'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        quarter_in_divisions: u64,
        measure_ticks: u64,
        initial_attributes: &'a str,
        report: &'r mut MusicXmlExportReport,
        events: &'e [Event],
        emit_tempo: bool,
        global_end_tick: u64,
        last_velocity: u8,
    ) -> Self {
        Self {
            quarter_in_divisions,
            measure_ticks,
            current_bar_start: 0,
            initial_attributes,
            cursor: 0,
            measure_index: 0,
            measure_open: false,
            last_note_start: None,
            events,
            event_index: 0,
            emit_tempo,
            global_end_tick,
            last_velocity,
            report,
        }
    }

    /// T-FIX-2012513：在当前光标处写一条力度方向，并把 `last_velocity` 记为新值。
    fn emit_dynamics_direction(&mut self, xml: &mut String, velocity: u8) {
        static DYNAMICS_XML: OnceLock<[String; 256]> = OnceLock::new();
        let table = DYNAMICS_XML.get_or_init(|| {
            core::array::from_fn(|v| {
                let mark = velocity_to_dynamic_mark(v as u8);
                let percent = (f64::from(v as u8) / 127.0 * 100.0).clamp(1.0, 100.0);
                format!(
                    "<direction><direction-type><dynamics><{mark}/></dynamics></direction-type><sound dynamics=\"{percent:.6}\"/></direction>\n"
                )
            })
        });
        self.ensure_measure(xml);
        xml.push_str(&table[usize::from(velocity)]);
        self.last_velocity = velocity;
    }

    fn write_part(&mut self, xml: &mut String, notes: &[MusicXmlNote]) {
        let mut ordered: Vec<MusicXmlNote> = Vec::with_capacity(notes.len());
        for &note in notes {
            if note.duration_ticks == 0 {
                self.report.count_unsupported("zero-duration-note");
                continue;
            }
            if note.key > 127 {
                self.report.count_unsupported("pitch-out-of-range");
                continue;
            }
            if note.velocity == 0 {
                self.report.count_unsupported("zero-velocity-clamped");
            }
            ordered.push(note);
        }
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

        if self.global_end_tick > self.cursor {
            self.rest_to(xml, self.global_end_tick);
        }
        self.fire_events(xml);
        if self.measure_open && self.cursor < self.next_bar() {
            let pad = self.next_bar() - self.cursor;
            self.emit_rest(xml, pad);
            self.cursor = self.next_bar();
        }
        self.close_measure(xml);
    }

    #[inline]
    fn ensure_measure(&mut self, xml: &mut String) {
        if self.measure_open {
            return;
        }
        self.measure_open = true;
        xml.push_str("<measure number=\"");
        push_u64(xml, self.measure_index + 1);
        xml.push_str("\">");
        if self.measure_index == 0 {
            xml.push_str(self.initial_attributes);
        }
        xml.push('\n');
    }

    fn close_measure(&mut self, xml: &mut String) {
        if self.measure_open {
            xml.push_str("</measure>\n");
            self.measure_open = false;
            self.measure_index += 1;
            self.report.measures = self.report.measures.max(self.measure_index);
            self.current_bar_start = self.cursor;
        }
    }

    fn next_bar(&self) -> u64 {
        self.current_bar_start.saturating_add(self.measure_ticks)
    }

    #[inline]
    fn emit_rest(&mut self, xml: &mut String, duration: u64) {
        xml.push_str("<note><rest/><duration>");
        push_u64(xml, duration);
        xml.push_str("</duration><voice>1</voice></note>\n");
        self.report.rests += 1;
    }

    /// 用休止符把光标推进到 `target`，途中在小节线与事件 tick 处断开。
    fn rest_to(&mut self, xml: &mut String, target: u64) {
        while self.cursor < target {
            let prev = (self.cursor, self.current_bar_start, self.event_index);
            self.ensure_measure(xml);
            if self.cursor >= self.next_bar() {
                self.close_measure(xml);
                continue;
            }
            // T-FIX-2020839: events sitting exactly on the cursor (e.g. a
            // tempo/time-signature point on the barline just crossed) must
            // fire here, in the measure they belong to. Resting first would
            // jump over them and they would be emitted late, collapsing
            // onto a later tick on re-import.
            self.fire_events(xml);
            if self.measure_open && self.cursor >= self.next_bar() {
                self.close_measure(xml);
                continue;
            }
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
            if self.cursor >= self.next_bar() {
                self.close_measure(xml);
                continue;
            }
            self.fire_events(xml);
            if self.measure_open && self.cursor >= self.next_bar() {
                self.close_measure(xml);
                continue;
            }
            if (self.cursor, self.current_bar_start, self.event_index) == prev {
                break;
            }
        }
    }

    fn fire_events(&mut self, xml: &mut String) {
        while let Some(event) = self.events.get(self.event_index) {
            if event.tick > self.cursor {
                break;
            }
            self.ensure_measure(xml);
            match event.kind {
                EventKind::Tempo(mpqn) => {
                    if self.emit_tempo {
                        let bpm = 60_000_000.0 / f64::from(mpqn);
                        let _ = writeln!(
                            xml,
                            "<direction><direction-type><words>tempo</words></direction-type><sound tempo=\"{bpm:.9}\"/></direction>"
                        );
                        self.report.tempo_events += 1;
                    }
                }
                EventKind::TimeSignature {
                    numerator,
                    denominator,
                } => {
                    let _ = writeln!(
                        xml,
                        "<attributes><time><beats>{numerator}</beats><beat-type>{denominator}</beat-type></time></attributes>"
                    );
                    let next_measure_ticks =
                        self.quarter_in_divisions / u64::from(denominator) * u64::from(numerator);
                    if next_measure_ticks > 0 {
                        self.measure_ticks = next_measure_ticks;
                    }
                    self.report.time_signature_events += 1;
                    if self.measure_open && self.cursor >= self.next_bar() {
                        self.close_measure(xml);
                    }
                }
            }
            self.event_index += 1;
        }
    }

    fn emit_note(&mut self, xml: &mut String, note: MusicXmlNote, voice: u16, staff: u16) {
        let end = note.start_tick.saturating_add(note.duration_ticks);

        if self.last_note_start == Some(note.start_tick) && note.start_tick <= self.cursor {
            self.ensure_measure(xml);
            if note.velocity != self.last_velocity {
                self.emit_dynamics_direction(xml, note.velocity);
            }
            // T-FIX-2020839: segment a chord tone at barlines and event
            // ticks like a plain note. Writing it whole jumps the cursor
            // over tempo/time-signature points inside its span; they then
            // fire late and collapse onto the chord end tick on re-import.
            // Only the first segment carries <chord/>; later segments are
            // tied continuations starting at their segment tick.
            let mut segment_start = note.start_tick;
            let mut first = true;
            loop {
                self.ensure_measure(xml);
                if !first {
                    self.fire_events(xml);
                    if self.measure_open && self.cursor >= self.next_bar() {
                        self.close_measure(xml);
                        self.ensure_measure(xml);
                    }
                }
                // The bar grid may lag behind the chord start (a meter
                // change inside the first note shrank it); only cap at a
                // barline that is still ahead of this segment.
                let mut segment_end = end;
                if self.next_bar() > segment_start {
                    segment_end = segment_end.min(self.next_bar());
                }
                if let Some(event) = self.events.get(self.event_index)
                    && event.tick > segment_start
                    && event.tick < segment_end
                {
                    segment_end = event.tick;
                }
                if segment_end <= segment_start {
                    segment_end = end;
                }
                Self::write_note(
                    xml,
                    note,
                    segment_start,
                    segment_end,
                    segment_end < end,
                    !first,
                    first,
                    voice,
                    staff,
                );
                self.report.note_segments += 1;
                self.cursor = self.cursor.max(segment_end);
                segment_start = segment_end;
                first = false;
                if self.measure_open && self.cursor >= self.next_bar() {
                    self.close_measure(xml);
                }
                if segment_start >= end {
                    break;
                }
            }
            self.last_note_start = Some(note.start_tick);
            if self.measure_open && self.cursor >= self.next_bar() {
                self.close_measure(xml);
            }
            self.report.notes += 1;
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
        if note.velocity != self.last_velocity {
            self.emit_dynamics_direction(xml, note.velocity);
        }

        let mut segment_start = start;
        let mut first = true;
        loop {
            self.ensure_measure(xml);
            self.fire_events(xml);
            if self.measure_open && self.cursor >= self.next_bar() {
                self.close_measure(xml);
                self.ensure_measure(xml);
            }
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
            if self.cursor >= self.next_bar() {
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
        static PITCH_XML: OnceLock<[String; 128]> = OnceLock::new();
        let pitch_table = PITCH_XML.get_or_init(|| {
            core::array::from_fn(|k| {
                let (step, alter, octave) = pitch_parts(k as u8);
                let mut s = String::with_capacity(56);
                s.push_str("<pitch><step>");
                s.push(step);
                s.push_str("</step>");
                if alter != 0 {
                    s.push_str("<alter>1</alter>");
                }
                s.push_str("<octave>");
                push_i32(&mut s, octave);
                s.push_str("</octave></pitch><duration>");
                s
            })
        });
        let duration = end.saturating_sub(start).max(1);
        xml.push_str(if chord { "<note><chord/>" } else { "<note>" });
        xml.push_str(&pitch_table[usize::from(note.key)]);
        push_u64(xml, duration);
        xml.push_str("</duration>");
        if tie_start {
            xml.push_str("<tie type=\"start\"/>");
        }
        if tie_stop {
            xml.push_str("<tie type=\"stop\"/>");
        }
        if voice == 1 && staff == 1 {
            xml.push_str("<voice>1</voice><staff>1</staff>");
        } else {
            xml.push_str("<voice>");
            push_u64(xml, u64::from(voice));
            xml.push_str("</voice><staff>");
            push_u64(xml, u64::from(staff));
            xml.push_str("</staff>");
        }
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

/// 快速无格式化开销的无符号整数 ASCII 追加。
#[inline]
fn push_u64(out: &mut String, mut value: u64) {
    let mut buf = [0u8; 20];
    let mut idx = buf.len();
    loop {
        idx -= 1;
        buf[idx] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if let Ok(s) = core::str::from_utf8(&buf[idx..]) {
        out.push_str(s);
    }
}

/// 快速无格式化开销的有符号整数 ASCII 追加。
#[inline]
fn push_i32(out: &mut String, value: i32) {
    if value < 0 {
        out.push('-');
    }
    push_u64(out, u64::from(value.unsigned_abs()));
}

/// 最小 XML 文本转义（`& < > " '`），直接写入目标缓冲，无特殊字符时单次切片拷贝。
#[inline]
fn push_escaped(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    let mut last = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let repl = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&apos;",
            _ => continue,
        };
        out.push_str(&text[last..i]);
        out.push_str(repl);
        last = i + 1;
    }
    out.push_str(&text[last..]);
}

#[cfg(test)]
mod extension_gate_tests {
    use super::*;

    /// T-FIX-2018801 判据：只 `.musicxml`（大小写不敏感）放行；
    /// 其余后缀/无后缀拒绝且点名实际后缀。
    #[test]
    fn only_musicxml_extension_is_accepted() {
        for name in ["score.musicxml", "score.MUSICXML", "a.b.musicxml"] {
            assert!(
                musicxml_export_extension_rejection(Path::new(name)).is_none(),
                "{name} 应放行"
            );
        }
        for (name, named) in [
            ("score.mxl", ".mxl"),
            ("score.MXL", ".MXL"),
            ("score.xml", ".xml"),
            ("score.pdf", ".pdf"),
            ("score", "无后缀"),
        ] {
            let rejection = musicxml_export_extension_rejection(Path::new(name))
                .unwrap_or_else(|| panic!("{name} 应被拒"));
            assert!(
                rejection.contains(named) && rejection.contains(".musicxml"),
                "{name} 拒绝须点名实际与期望后缀：{rejection}"
            );
        }
    }

    #[test]
    fn export_handles_tempo_time_sig_trim_equal_measures_and_trailing_bars() {
        use yeban_model::music::MidiNote;
        use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, TimeSignature};
        use yeban_model::{EntityId, LoopConfig, TrackKind, TrackV3};

        let mut project = YebanProjectV1 {
            bpm: 120.0,
            time_signature: TimeSignature {
                numerator: 4,
                denominator: 4,
            },
            ..YebanProjectV1::default()
        };
        // Tempo change at bar 2 (tick 3840) and time sig change to 3/4 at bar 2 (tick 3840)
        project.tempo_map.insert(3840, 90.0);
        project.time_signature_map.insert(
            3840,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );

        let t1 = EntityId::new();
        let t2 = EntityId::new();
        let c1 = EntityId::new();
        let c2 = EntityId::new();

        // Track 1: note starts at 0, lasts 1920, plus note past placement trim (at tick 2000)
        let mut n1 = BTreeMap::new();
        let na = EntityId::new();
        let nb = EntityId::new();
        n1.insert(na, MidiNote::new(na, 0, 60, 4800)); // trimmed to 1920
        n1.insert(nb, MidiNote::new(nb, 2400, 64, 480)); // past placement end 1920 -> dropped
        project.clip_pool.insert(
            c1,
            ClipPoolEntry {
                id: c1,
                name: "P1".to_owned(),
                content: ClipContent::Midi { notes: n1 },
            },
        );
        let mut track1 = TrackV3 {
            id: t1,
            name: "Part 1".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track1.clips.insert(
            EntityId::new(),
            ClipPlacement {
                id: EntityId::new(),
                clip_id: c1,
                start_tick: 0,
                duration_ticks: 1920,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

        // Track 2: note spanning into bar 2 (starts 0, lasts 3840+2880), placement extends to bar 3
        let mut n2 = BTreeMap::new();
        let nc = EntityId::new();
        n2.insert(nc, MidiNote::new(nc, 0, 67, 4800));
        project.clip_pool.insert(
            c2,
            ClipPoolEntry {
                id: c2,
                name: "P2".to_owned(),
                content: ClipContent::Midi { notes: n2 },
            },
        );
        let mut track2 = TrackV3 {
            id: t2,
            name: "Part 2".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track2.clips.insert(
            EntityId::new(),
            ClipPlacement {
                id: EntityId::new(),
                clip_id: c2,
                start_tick: 0,
                duration_ticks: 9600, // extends past note end to preserve trailing empty measure
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );

        project.tracks.insert(t1, track1);
        project.tracks.insert(t2, track2);

        let (score, _skipped) = project_to_export_score(&project);
        assert_eq!(score.end_tick, 9600);
        // Track 1 trimmed to 1 note of duration 1920 (parts order follows EntityId sort)
        let part1 = score
            .parts
            .iter()
            .find(|p| p.name == "Part 1")
            .expect("Part 1 must exist");
        assert_eq!(part1.notes.len(), 1);
        assert_eq!(part1.notes[0].duration_ticks, 1920);

        let exported = export_musicxml(&score).expect("musicxml export should succeed");
        // Both tempo events (initial + ~90 BPM, mpqn-rounded) should be present
        assert!(exported.report.tempo_events >= 2);
        assert!(
            exported.xml.contains("tempo=\"89.9999") || exported.xml.contains("tempo=\"90.0000"),
            "expected ~90 BPM tempo event in XML:\n{}",
            exported.xml
        );
        // Time signature change at tick 3840 should be emitted on BOTH parts
        assert_eq!(exported.report.time_signature_events, 2);
        // Both parts must have equal measure counts
        let parts_xml: Vec<&str> = exported.xml.split("<part ").skip(1).collect();
        assert_eq!(parts_xml.len(), 2);
        let m1 = parts_xml[0].matches("<measure ").count();
        let m2 = parts_xml[1].matches("<measure ").count();
        assert_eq!(m1, m2, "both parts must have equal measure counts");
        // Placement end_tick=9600 -> bar 1 (4/4=3840), bar 2 (3/4=2880, ends 6720), bar 3 (3/4=2880, ends 9600)
        assert_eq!(m1, 3, "trailing empty bar must be preserved");
        assert_eq!(
            exported.report.measures, m1 as u64,
            "report.measures must equal written per-part measure count"
        );
    }

    /// Regression test for ISS-MXWODYT2-2C4F8C: mid-bar time signature shrink before barline
    /// combined with a later note in part 2 must terminate cleanly instead of hanging in `rest_to`.
    #[test]
    fn mid_bar_time_signature_shrink_with_second_part_terminates() {
        let score = MusicXmlExportScore {
            title: "MidBarHang".to_owned(),
            composer: None,
            divisions: 960,
            time_signature: ExportTimeSignature {
                numerator: 4,
                denominator: 4,
            },
            tempos: vec![
                MidiTempo {
                    tick: 2880,
                    microseconds_per_quarter: Some(600_000),
                    numerator: None,
                    denominator_pow2: None,
                },
                MidiTempo {
                    tick: 2880,
                    microseconds_per_quarter: None,
                    numerator: Some(2),
                    denominator_pow2: Some(2), // 2/4 = 1920 ticks < cursor 2880!
                },
            ],
            parts: vec![
                MusicXmlPart {
                    id: "P1".to_owned(),
                    name: "Lead".to_owned(),
                    notes: vec![MusicXmlNote {
                        start_tick: 0,
                        duration_ticks: 960,
                        key: 60,
                        velocity: 90,
                        voice: 1,
                        staff: 1,
                    }],
                },
                MusicXmlPart {
                    id: "P2".to_owned(),
                    name: "Bass".to_owned(),
                    notes: vec![MusicXmlNote {
                        start_tick: 4800,
                        duration_ticks: 960,
                        key: 48,
                        velocity: 90,
                        voice: 1,
                        staff: 1,
                    }],
                },
            ],
            end_tick: 5760,
        };
        let exported = export_musicxml(&score).expect("must terminate cleanly without hanging");
        let parts_xml: Vec<&str> = exported.xml.split("<part ").skip(1).collect();
        assert_eq!(parts_xml.len(), 2);
        let m1 = parts_xml[0].matches("<measure ").count();
        let m2 = parts_xml[1].matches("<measure ").count();
        assert_eq!(m1, m2, "both parts must have equal measure counts");
    }

    #[test]
    fn muted_soloed_tracks_and_solo_excluded_placements_are_skipped_and_counted() {
        use yeban_model::music::MidiNote;
        use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry};
        use yeban_model::{EntityId, LoopConfig, TrackKind, TrackV3};

        fn add_track(
            project: &mut YebanProjectV1,
            name: &str,
            pitch: u8,
            mute: bool,
            solo: bool,
            placement_solo: bool,
        ) -> EntityId {
            let track_id = EntityId::new();
            let clip_id = EntityId::new();
            let mut notes = BTreeMap::new();
            let note_id = EntityId::new();
            notes.insert(note_id, MidiNote::new(note_id, 0, pitch, 480));
            project.clip_pool.insert(
                clip_id,
                ClipPoolEntry {
                    id: clip_id,
                    name: format!("{name}-clip"),
                    content: ClipContent::Midi { notes },
                },
            );
            let mut track = TrackV3 {
                id: track_id,
                name: name.to_owned(),
                kind: TrackKind::Midi,
                mute,
                solo,
                ..TrackV3::default()
            };
            let placement_id = EntityId::new();
            track.clips.insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: 480,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    solo: placement_solo,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
            project.tracks.insert(track_id, track);
            track_id
        }

        let mut project = YebanProjectV1::default();
        add_track(&mut project, "Muted", 60, true, false, false);
        let excluded = add_track(&mut project, "Excluded", 62, false, false, false);
        let soloed = add_track(&mut project, "Soloed", 64, false, true, true);
        // 在独奏轨上再放一个非独奏摆放：任意摆放独奏存在时它不得发声。
        let clip_id = EntityId::new();
        let mut notes = BTreeMap::new();
        let note_id = EntityId::new();
        notes.insert(note_id, MidiNote::new(note_id, 0, 67, 480));
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "Soloed-extra-clip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        let extra_placement_id = EntityId::new();
        project
            .tracks
            .get_mut(&soloed)
            .expect("soloed track")
            .clips
            .insert(
                extra_placement_id,
                ClipPlacement {
                    id: extra_placement_id,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: 480,
                    loop_config: LoopConfig::default(),
                    muted: false,
                    solo: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
        let _ = excluded;

        let (score, skipped) = project_to_export_score(&project);
        let names: Vec<&str> = score.parts.iter().map(|part| part.name.as_str()).collect();
        assert_eq!(names, vec!["Soloed"], "只有可闻的独奏轨参与 MusicXML 导出");
        let part = &score.parts[0];
        assert_eq!(part.notes.len(), 1, "只保留独奏摆放的音符");
        assert_eq!(part.notes[0].key, 64);
        assert_eq!(
            skipped.get("inaudible-track-skipped").copied(),
            Some(2),
            "静音轨和被其它轨独奏排除的轨都必须计数: {skipped:?}"
        );
        assert_eq!(
            skipped.get("muted-placement-skipped").copied(),
            Some(1),
            "被独奏排除的非独奏摆放必须计数: {skipped:?}"
        );
    }
}
