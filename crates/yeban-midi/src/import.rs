//! Standard MIDI File (`.mid`) 的**导入映射**：把一段 SMF 里的音符与元数据映射成

use std::collections::{BTreeMap, BTreeSet};

use crate::midi::{
    MidiAuxEventKind, MidiFormat, ParsedMarker, ParsedMidi, ParsedNote, ParsedTrackName,
};
use yeban_model::project::{MAX_BPM, MAX_TIMELINE_TICK, MIN_BPM};
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, ClipContent,
    ClipPlacement, ClipPoolEntry, CurveType, EntityId, KeySignature, LoopConfig, MidiNote, Op,
    RoutingEdge, RoutingKind, SectionV3, TimeSignature, TrackKind, TrackV3, YebanProjectV1,
};

/// 模型的每四分音符 tick 数（960 PPQ）。导入时把文件的 PPQ 换算到它。
pub const MODEL_PPQ: u64 = yeban_model::PPQ;

/// 单次导入允许物化的音符数上限（T-FIX-2020261）。与 MCP 单批提交上限
/// `MAX_COMMIT_OPS`（250_000）同量级：拆轨导入把音符折进 `Op::AddClip`
/// 批量携带、绕过 op 计数，没有这道守卫时超大文件会静默膨胀落盘
/// （362_804 音符 ⇒ 104MB 工程）。超限响亮拒绝，绝不截断。
pub const MAX_IMPORT_NOTES: usize = crate::midi::MIDI_PARSE_NOTE_LIMIT;

/// 导入解析期超限拒绝文案（与 plan_midi_import 的超限拒绝同一口径）。
#[must_use]
pub fn note_limit_refusal(observed: usize) -> String {
    format!(
        "导入音符数 {observed} 超过单次上限 {MAX_IMPORT_NOTES}，解析在达到上限后提前中止，拒绝物化落盘（请拆分文件后分批导入）"
    )
}

/// 导入侧解析入口：把解析期音符上限错误映射为与既有导入上限相同的 Refused。
pub fn parse_smf_for_import(bytes: &[u8]) -> Result<ParsedMidi, MidiImportError> {
    match crate::midi::parse_smf(bytes) {
        Ok(parsed) => Ok(parsed),
        Err(crate::midi::MidiError::NoteLimitExceeded { observed, .. }) => {
            Err(MidiImportError::Refused(note_limit_refusal(observed)))
        }
        Err(error) => Err(MidiImportError::Parse(error.to_string())),
    }
}

/// ⭐ `#342` / `#350`：今天**有落点**的十类 aux 事件（弯音自 ADR-0014 D2 起有落点；
pub const STORABLE_KINDS: [MidiAuxEventKind; 11] = [
    MidiAuxEventKind::Tempo,
    MidiAuxEventKind::TimeSignature,
    MidiAuxEventKind::TrackName,
    MidiAuxEventKind::Marker,
    MidiAuxEventKind::KeySignature,
    MidiAuxEventKind::PitchBend,
    MidiAuxEventKind::ControlChange,
    MidiAuxEventKind::Copyright,
    MidiAuxEventKind::InstrumentName,
    MidiAuxEventKind::ProgramName,
    MidiAuxEventKind::ProgramChange,
];

/// 今天有落点的十一类 aux 事件的稳定键名（与 [`STORABLE_KINDS`] 对应）。
pub const STORABLE_KIND_KEYS: &[&str] = &[
    "tempo",
    "time-signature",
    "track-name",
    "marker",
    "key-signature",
    "pitch-bend",
    "control-change",
    "copyright",
    "instrument-name",
    "program-name",
    "program-change",
];

/// ⭐ ADR-0015 D2：通道音量控制器号 → `AutomationTarget::TrackVolume`。
pub const CC_CHANNEL_VOLUME: u8 = 7;

/// ⭐ ADR-0015 D2：声相控制器号 → `AutomationTarget::TrackPan`。
pub const CC_PAN: u8 = 10;

/// ⭐ ADR-0015 D2：CC 7（GM 音量）⇒ 分贝。
#[must_use]
pub fn cc7_to_decibels(value: u8) -> f32 {
    static LUT: std::sync::OnceLock<[f32; 128]> = std::sync::OnceLock::new();
    let lut = LUT.get_or_init(|| {
        core::array::from_fn(|v| {
            if v == 0 {
                -60.0
            } else {
                (40.0 * libm::log10f(v as f32 / 127.0)).clamp(-60.0, 12.0)
            }
        })
    });
    lut[usize::from(value.min(127))]
}

/// ⭐ ADR-0015 D2：CC 10（声相）⇒ 双极 `-1.0..=1.0`。
#[must_use]
pub fn cc10_to_pan(value: u8) -> f32 {
    let v = f32::from(value);
    if value <= 64 {
        (v - 64.0) / 64.0
    } else {
        (v - 64.0) / 63.0
    }
}

/// 拆轨分区：普通文件按 MTrk；单 MTrk 多通道文件按通道。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ImportPartition {
    track: usize,
    channel: Option<u8>,
}

/// 导入选项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiImportOptions {
    /// 目标音轨；`None` = 第一条**非 master** 的音轨。
    pub track_id: Option<EntityId>,
    /// 目标片段；`None` = 目标音轨的**第一个**摆放（`placement`）。
    pub clip_id: Option<EntityId>,
    /// 是否拆分（默认 true）。多 MTrk 文件按文件轨拆；单 MTrk 且音符跨多个
    pub split_tracks: bool,
    /// 是否把源文件首轨 `FF 03` 采纳为目标轨名（默认 false）。
    /// 只有目标轨是本次导入**新建**的占位轨时才应为 true；既有轨
    /// （尤其显式 `track_id` 指定的用户轨）不得被静默改名
    /// （ISS-MY9ZE9RF-018D65），未采纳的名字计入 losses 并说明原因。
    pub adopt_track_name: bool,
}

impl Default for MidiImportOptions {
    fn default() -> Self {
        Self {
            track_id: None,
            clip_id: None,
            split_tracks: true,
            adopt_track_name: false,
        }
    }
}

/// ⭐ `#317`：一次导入的歌词读数（**唯一**计算点在 [`plan_midi_import`]/[`attach_lyrics`])。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiLyricCounts {
    /// 可归属的候选条数（非空 + 严格 UTF-8）。
    pub read: usize,
    /// 唯一归属的条数。
    pub attached: usize,
    /// 未归属的候选条数。
    pub dropped: usize,
    /// 非 UTF-8 的 `FF 05` 条数。
    pub non_utf8: usize,
    /// 空 `FF 05` 条数。
    pub empty: usize,
}

impl MidiLyricCounts {
    /// 自检：`read == attached + dropped`（分桶既不重叠也不漏）。
    #[must_use]
    pub const fn is_consistent(self) -> bool {
        self.read == self.attached + self.dropped
    }

    /// ⭐ `#320`：可见行只列**非零的歌词丢失桶**（`dropped` / `non_utf8` / `empty`）。
    #[must_use]
    pub fn loss_fragment(self) -> String {
        if self.dropped == 0 && self.non_utf8 == 0 && self.empty == 0 {
            return String::new();
        }
        if self.non_utf8 == 0 && self.empty == 0 {
            return format!("歌词未归属 {}", self.dropped);
        }
        let mut parts: Vec<String> = Vec::new();
        if self.dropped > 0 {
            parts.push(format!("未归属{}", self.dropped));
        }
        if self.non_utf8 > 0 {
            parts.push(format!("非UTF8 {}", self.non_utf8));
        }
        if self.empty > 0 {
            parts.push(format!("空{}", self.empty));
        }
        format!("歌词{}", parts.join("/"))
    }
}

impl core::fmt::Display for MidiLyricCounts {
    /// ⭐ `#320`：`lyrics= attached= dropped= non-utf8= empty=` 五字段的唯一格式化。
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "lyrics={} attached={} dropped={} non-utf8={} empty={}",
            self.read, self.attached, self.dropped, self.non_utf8, self.empty
        )
    }
}

/// ⭐ `#318`：一类丢失的**两列读数**。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiLossCount {
    /// 文件里读到的条数。
    pub read: usize,
    /// 导入路径没有落进工程的条数。
    pub dropped: usize,
}

impl MidiLossCount {
    /// 两列的自然约束：`dropped <= read`。
    #[must_use]
    pub const fn is_consistent(self) -> bool {
        self.dropped <= self.read
    }

    /// 读到多少就丢多少（某一类**完全没有**落点时的读数）。
    #[must_use]
    pub const fn is_total_loss(self) -> bool {
        self.dropped == self.read
    }
}

/// ⭐ `#318`：一次导入的**其余丢失读数**（音符 / 歌词以外）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiImportLosses {
    /// 文件格式（读数；`format 2` / SMPTE 在解析层已**响亮拒绝**）。
    pub format: MidiFormat,
    /// 文件里的 `MTrk` 条数。
    pub file_tracks: usize,
    /// 被合并进单目标的轨分区条数 = `file_tracks - 1`。
    pub track_partitions_dropped: usize,
    /// 音符里出现过的**不同**通道值个数（读数，⛔ 不是损失）。
    /// ⚠ 口径仅统计音符通道；仅含 CC 而从未出现音符的通道不计入这里。
    /// 若该 CC-only 轨/通道在 `split_tracks=true` 下无音符归属轨可落、
    /// 因而被丢弃，会在 `aux_events[control-change]` 与 `aux_reasons[control-change]`
    /// 明确披露 read/dropped 与原因，绝不静默改写其他轨的 TrackVolume。
    pub distinct_channels: usize,
    /// 没有音符且没有任何控制/元事件的空 `MTrk` 数（导入时跳过，必须披露）。
    pub empty_tracks_skipped: usize,
    /// 没有音符、只携带控制事件（CC/弯音/Program Change 或 conductor 元事件）
    /// 的 `MTrk` 数（导入时跳过，必须披露）。
    pub control_tracks_skipped: usize,
    /// 原始文件里 NoteOn/NoteOff 同 tick 的 0 tick 音符数：不再静默丢弃，
    /// 按模型中可表示的最短时长 1 tick 保留，并在 losses/回执逐类披露调整。
    pub zero_duration_notes_clamped: usize,
    /// 已写入 `TrackV3::midi_program` 但未映射到具体乐器音色的 Program Change
    /// 条数（播放时按默认内置合成器音色，必须披露）。
    pub unmapped_program_changes: usize,
    /// 每颗音符的通道值（read = 音符数）。
    pub note_channel_values: MidiLossCount,
    /// 每颗被关闭音符的释放力度（read = 音符数）。
    pub note_off_velocity_values: MidiLossCount,
    /// 25 类 aux 事件，逐类 read/dropped。
    pub aux_events: BTreeMap<MidiAuxEventKind, MidiLossCount>,
    /// ⭐ `#342`：`dropped > 0` 的类别的**精确原因**（键 = 与报告字段同一个稳定键
    pub aux_reasons: BTreeMap<MidiAuxEventKind, String>,
}

impl MidiImportLosses {
    /// 自检：每条 `dropped <= read`；`track_partitions_dropped <= file_tracks - 1`；
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.file_tracks >= 1
            && self.track_partitions_dropped <= self.file_tracks.saturating_sub(1)
            && self
                .empty_tracks_skipped
                .saturating_add(self.control_tracks_skipped)
                <= self.file_tracks
            && self.unmapped_program_changes
                <= self
                    .aux_events
                    .get(&MidiAuxEventKind::ProgramChange)
                    .map_or(0, |count| count.read)
            && self.zero_duration_notes_clamped <= self.note_channel_values.read
            && self.note_channel_values.is_consistent()
            && self.note_off_velocity_values.is_consistent()
            && self.aux_events.values().all(|count| count.is_consistent())
            && self.aux_reasons.iter().all(|(kind, reason)| {
                !reason.is_empty()
                    && self
                        .aux_events
                        .get(kind)
                        .is_some_and(|count| count.dropped > 0)
            })
    }

    /// ⭐ `#342`：**仍然没有落点**的类别一律全损 ⇒ 这条判据为真。
    #[must_use]
    pub fn is_total_loss(&self) -> bool {
        (channel_is_stored_on_note() || self.note_channel_values.is_total_loss())
            && self.note_off_velocity_values.is_total_loss()
            && self
                .aux_events
                .iter()
                .filter(|(kind, _)| !STORABLE_KINDS.contains(kind))
                .all(|(_, count)| count.is_total_loss())
    }

    /// 25 类 aux 事件的 read 条数之和（⛔ 不含音符通道 / 释放力度）。
    #[must_use]
    pub fn read_events(&self) -> usize {
        self.aux_events.values().map(|count| count.read).sum()
    }

    /// 25 类 aux 事件的 dropped 条数之和（⛔ 不含音符通道 / 释放力度）。
    #[must_use]
    pub fn dropped_events(&self) -> usize {
        self.aux_events.values().map(|count| count.dropped).sum()
    }

    /// 是否没有发生任何损失（全部事件与通道/力度都完整保留）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.loss_total() == 0
    }

    /// 损失的事件总条数（含轨分区合并、通道值丢弃、释放力度丢弃、未落地 aux 事件）。
    #[must_use]
    pub fn loss_total(&self) -> usize {
        self.track_partitions_dropped
            + self.note_channel_values.dropped
            + self.note_off_velocity_values.dropped
            + self.dropped_events()
            + self.empty_tracks_skipped
            + self.control_tracks_skipped
            + self.unmapped_program_changes
            + self.zero_duration_notes_clamped
    }

    /// MusicXML `lossTotal` 的唯一口径（MCP 与 GUI 共用）：导入损失 +
    /// 未归属歌词 + 容错忽略元素出现次数 + 未支持元素出现次数。
    #[must_use]
    pub fn musicxml_loss_total(
        &self,
        lyrics: MidiLyricCounts,
        ignored_occurrences: usize,
        unsupported_occurrences: usize,
    ) -> usize {
        self.loss_total()
            .saturating_add(lyrics.dropped)
            .saturating_add(ignored_occurrences)
            .saturating_add(unsupported_occurrences)
    }

    /// 损失读数的 JSON 字符串表示（供 MCP / 诊断使用）。
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut aux = Vec::new();
        for (kind, count) in &self.aux_events {
            let reason = self.aux_reasons.get(kind).map_or("", String::as_str);
            let safe_reason = reason.replace('\\', "\\\\").replace('"', "\\\"");
            aux.push(format!(
                r#""{}":{{"read":{},"dropped":{},"reason":"{}"}}"#,
                kind.key(),
                count.read,
                count.dropped,
                safe_reason
            ));
        }
        format!(
            r#"{{"format":{},"file_tracks":{},"track_partitions_dropped":{},"distinct_channels":{},"empty_tracks_skipped":{},"control_tracks_skipped":{},"zero_duration_notes_clamped":{},"unmapped_program_changes":{},"note_channel_values":{{"read":{},"dropped":{}}},"note_off_velocity_values":{{"read":{},"dropped":{}}},"aux_events":{{{}}},"loss_total":{}}}"#,
            self.format.number(),
            self.file_tracks,
            self.track_partitions_dropped,
            self.distinct_channels,
            self.empty_tracks_skipped,
            self.control_tracks_skipped,
            self.zero_duration_notes_clamped,
            self.unmapped_program_changes,
            self.note_channel_values.read,
            self.note_channel_values.dropped,
            self.note_off_velocity_values.read,
            self.note_off_velocity_values.dropped,
            aux.join(","),
            self.loss_total()
        )
    }

    /// 25 类 aux 事件的逐类字段串（`<kind>-read=N <kind>-dropped=N …`）。
    #[must_use]
    pub fn aux_fields(&self) -> String {
        let mut out = String::new();
        for (kind, count) in &self.aux_events {
            if count.read == 0 {
                continue;
            }
            out.push_str(&format!(
                " {}-read={} {}-dropped={}",
                kind.key(),
                count.read,
                kind.key(),
                count.dropped
            ));
            if let Some(reason) = self.aux_reasons.get(kind) {
                out.push_str(&format!(" {}-reason={}", kind.key(), receipt_safe(reason)));
            }
        }
        out
    }

    /// 明细字段的完整值（GUI 回执的 `loss_detail="…"`）：4 项上下文 ＋ 按音符 4 项
    #[must_use]
    pub fn loss_detail(&self) -> String {
        format!(
            "format={} file-tracks={} track-partitions-dropped={} channels={} \
             empty-tracks-skipped={} control-tracks-skipped={} \
             zero-duration-notes-clamped={} unmapped-program-changes={} \
             note-channel-read={} note-channel-dropped={} note-off-velocity-read={} \
             note-off-velocity-dropped={}{}",
            self.format.number(),
            self.file_tracks,
            self.track_partitions_dropped,
            self.distinct_channels,
            self.empty_tracks_skipped,
            self.control_tracks_skipped,
            self.zero_duration_notes_clamped,
            self.unmapped_program_changes,
            self.note_channel_values.read,
            self.note_channel_values.dropped,
            self.note_off_velocity_values.read,
            self.note_off_velocity_values.dropped,
            self.aux_fields(),
        )
    }

    /// 损失摘要的**可见短句**（GUI 专用行的文本；唯一写者是
    #[must_use]
    pub fn loss_summary(&self, lyrics: MidiLyricCounts) -> String {
        let lyric_loss = lyrics.loss_fragment();
        if self.loss_total() == 0 && lyric_loss.is_empty() {
            // 零丢失不制造「导入丢失」的假告警（ISS-MXY4GJD8）。
            return String::new();
        }
        let dropped_kinds: Vec<String> = self
            .aux_events
            .iter()
            .filter(|(_, count)| count.dropped > 0)
            .map(|(kind, count)| format!("{}×{}", kind.key(), count.dropped))
            .collect();
        let classes = dropped_kinds.len();
        let events = self.dropped_events();
        // 少量类别时直接点名丢失项，便于定位；类别过多保持原有短句。
        let detail = if classes > 0 && classes <= 4 {
            format!("（{}）", dropped_kinds.join("、"))
        } else {
            String::new()
        };
        let channels = self.note_channel_values.dropped;
        let velocities = self.note_off_velocity_values.dropped;
        let channel_suffix = match (channels, velocities) {
            (0, 0) => String::new(),
            (0, v) => format!("；释放力度 {v}"),
            (c, 0) => format!("；通道值 {c}"),
            (c, v) => format!("；通道值 {c}、释放力度 {v}"),
        };
        let channel_slash = match (channels, velocities) {
            (0, 0) => String::new(),
            (c, v) => format!("；通道/力度{c}/{v}"),
        };
        let partitions = if self.track_partitions_dropped > 0 {
            format!("轨分区×{}", self.track_partitions_dropped)
        } else {
            String::new()
        };
        let base = if lyric_loss.is_empty() {
            if events == 0 {
                let mut pieces = Vec::new();
                if !partitions.is_empty() {
                    pieces.push(partitions);
                }
                if channels > 0 || velocities > 0 {
                    pieces.push(channel_suffix.trim_start_matches('；').to_owned());
                }
                pieces.join("；")
            } else {
                format!("{classes} 类 / {events} 条{detail}{channel_suffix}")
            }
        } else if lyrics.non_utf8 > 0 || lyrics.empty > 0 {
            if events == 0 {
                lyric_loss
            } else {
                format!("{classes} 类/{events} 条{detail}；{lyric_loss}")
            }
        } else if events == 0 {
            format!("{lyric_loss}{channel_slash}")
        } else {
            format!("{classes} 类/{events} 条{detail}；{lyric_loss}{channel_slash}")
        };
        let mut pieces = Vec::new();
        if !base.is_empty() {
            pieces.push(base);
        }
        if self.zero_duration_notes_clamped > 0 {
            pieces.push(format!(
                "零时长音符×{}（已钳为 1 tick）",
                self.zero_duration_notes_clamped
            ));
        }
        if self.empty_tracks_skipped > 0 {
            pieces.push(format!("空轨×{}", self.empty_tracks_skipped));
        }
        if self.control_tracks_skipped > 0 {
            pieces.push(format!("控制轨×{}", self.control_tracks_skipped));
        }
        if self.unmapped_program_changes > 0 {
            pieces.push(format!(
                "未映射 program-change×{}（默认音色）",
                self.unmapped_program_changes
            ));
        }
        format!("⚠ 导入丢失：{}", pieces.join("；"))
    }
}

/// 导入计划（**纯函数产物**：提交之前的一切）。
#[derive(Clone, Debug, PartialEq)]
pub struct MidiImportPlan {
    /// 待提交的操作（每个音符一个 `Op::AddNote` ＋ 元数据操作）。
    pub ops: Vec<Op>,
    /// 音符条数。
    pub notes: usize,
    /// 目标音轨。
    pub track_id: EntityId,
    /// 目标片段。
    pub clip_id: EntityId,
    /// 文件的时间分度（PPQ）。
    pub ppq: u16,
    /// ⭐ `#317`：歌词的读取／归属／丢弃读数。
    pub lyrics: MidiLyricCounts,
    /// ⭐ `#318`：音符/歌词以外的**逐类丢失读数**（⛔ 不沉默地少做）。
    pub losses: MidiImportLosses,
    /// ⭐ T-FIX-354：目标摆放导入**前**的时长（tick）。
    pub target_duration_ticks: u64,
    /// ⭐ T-FIX-354：目标摆放容纳全部内容所需的**最小**时长（tick）
    pub required_duration_ticks: u64,
    /// ⭐ T-FIX-354：导入后**实际可听**的音符条数（`notes` 的子集；按导入后
    pub audible_notes: usize,
    /// ⭐ T-FIX-354：导入后**一遍都排不出来**的音符条数（`notes - audible_notes`）。
    pub clipped_notes: usize,
}

/// 导入失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MidiImportError {
    /// 文件读取失败（不存在 / 无权限 / I/O 错误）；⛔ 不是 SMF 解析失败。
    Read(String),
    /// SMF 解析失败（非法字节 / 截断 / 不支持的特性）。
    Parse(String),
    /// 工程里没有可落音符的目标（没有非 master 的音轨，或该音轨没有摆放）。
    NoDestination(String),
    /// 文件里没有音符（拒绝空导入，⛔ 不静默提交一个空批次）。
    Empty(String),
    /// marker 派生段落的起止 tick（换算到模型 PPQ 后）超出
    /// [`MAX_TIMELINE_TICK`]，⛔ 不落一个越界段落。
    SectionTickOutOfRange {
        /// 越界字段（`section.start_tick` / `section.end_tick`）。
        field: &'static str,
        /// 换算后的模型 tick。
        value: u64,
        /// 允许的时间轴上限。
        max: u64,
    },
    /// 会话/权威拒绝提交。
    Refused(String),
}

impl core::fmt::Display for MidiImportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Read(reason) => write!(formatter, "无法读取 MIDI 文件 {reason}"),
            Self::Parse(reason) => write!(formatter, "解析 MIDI 失败: {reason}"),
            Self::NoDestination(reason) => write!(formatter, "没有可导入的目标: {reason}"),
            Self::Empty(reason) => write!(formatter, "文件里没有音符: {reason}"),
            Self::SectionTickOutOfRange { field, value, max } => {
                write!(
                    formatter,
                    "MIDI marker 派生段落超出时间轴上限: {field}={value} > max={max}"
                )
            }
            Self::Refused(reason) => write!(formatter, "工程拒绝导入: {reason}"),
        }
    }
}

impl MidiImportError {
    /// 面向用户/Agent 的可执行下一步；与原因分开，供 CLI/GUI/TUI 统一追加。
    #[must_use]
    pub const fn next_action(&self) -> &'static str {
        match self {
            Self::Read(_) => "检查文件路径是否正确、文件是否存在以及是否有读取权限，然后重试",
            Self::Parse(_) => "确认文件是标准 .mid/.midi；如仍失败，请从源软件重新导出后再试",
            Self::NoDestination(_) => "先新建或选择一条可放置 MIDI 的音轨或片段，再重新导入",
            Self::Empty(_) => "换一个包含音符的 MIDI 文件后再试",
            Self::SectionTickOutOfRange { .. } => {
                "将 MIDI 的 marker 移到时间轴上限内（段落起止 tick 不超过 max）后重试"
            }
            Self::Refused(_) => "先处理工程状态冲突（例如完成未结束的编辑），再重试导入",
        }
    }
}

impl core::error::Error for MidiImportError {}

/// 把文件的 PPQ 换算到模型的 960 PPQ（整数运算，⛔ 不引入浮点漂移）。
#[must_use]
pub fn scale_ticks(tick: u64, ppq: u16) -> u64 {
    let ppq = u64::from(ppq.max(1));
    tick.saturating_mul(MODEL_PPQ) / ppq
}

/// 一颗解析音符在模型时钟里的 `[start, end)`（⭐ 与下面 `Op::AddNote` 的构造
#[must_use]
fn model_note_span(note: &ParsedNote, ppq: u16) -> (u64, u64) {
    let start = scale_ticks(note.start_tick, ppq);
    let end = if note.end_tick <= note.start_tick {
        start.saturating_add(1)
    } else {
        scale_ticks(note.end_tick, ppq)
    };
    (
        start,
        start.saturating_add(end.saturating_sub(start).max(1)),
    )
}

/// ⭐ T-FIX-354：目标摆放的扩展需求（纯函数）。
#[must_use]
pub fn placement_extension(
    project: &YebanProjectV1,
    dest_track_id: EntityId,
    dest_clip_id: EntityId,
    dest_imported_end: u64,
) -> (u64, u64, Option<Op>) {
    let existing_end = project
        .clip_pool
        .get(&dest_clip_id)
        .and_then(|entry| entry.content.notes())
        .map(|notes| {
            notes
                .values()
                .map(|note| note.start_tick.saturating_add(note.duration_ticks))
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let required = existing_end.max(dest_imported_end);
    let placement = some_or_return!(
        project
            .tracks
            .get(&dest_track_id)
            .and_then(|track| track.clips.values().find(|p| p.clip_id == dest_clip_id)),
        (0, required, None)
    );
    let target = placement.duration_ticks;
    let op = (required > target).then_some(Op::SetClipPlacementDuration {
        track_id: dest_track_id,
        placement_id: placement.id,
        old_duration_ticks: target,
        new_duration_ticks: required,
    });
    (target, required, op)
}

/// 循环窗右端随导入内容一起延长。
fn loop_window_extension(
    project: &YebanProjectV1,
    dest_track_id: EntityId,
    dest_clip_id: EntityId,
    required_duration_ticks: u64,
) -> Option<Op> {
    let placement = project
        .tracks
        .get(&dest_track_id)?
        .clips
        .values()
        .find(|p| p.clip_id == dest_clip_id)?;
    let old_loop_config = placement.loop_config;
    let new_loop_config = extended_loop_config(old_loop_config, required_duration_ticks)?;
    Some(Op::SetClipPlacementLoop {
        track_id: dest_track_id,
        placement_id: placement.id,
        old_loop_config,
        new_loop_config,
    })
}

/// 循环窗右端的**纯计算**：只在循环启用且右端短于内容末端时给出延长后的配置。
fn extended_loop_config(old: LoopConfig, required_duration_ticks: u64) -> Option<LoopConfig> {
    if !old.enabled || old.end_tick >= required_duration_ticks {
        return None;
    }
    let end_tick = required_duration_ticks.max(old.start_tick.saturating_add(1));
    let new = LoopConfig { end_tick, ..old };
    (new != old).then_some(new)
}

/// 回执里**安全**的一串。
fn receipt_safe(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '"' => '\'',
            '\n' | '\r' | '\t' => ' ',
            other => other,
        })
        .collect()
}

/// `FF 51` 的 `mpqn` ⇒ BPM。`0` 没有定义（除零）⇒ `None`。
fn bpm_from_microseconds(microseconds_per_quarter: u32) -> Option<f64> {
    if microseconds_per_quarter == 0 {
        None
    } else {
        Some(60_000_000.0 / f64::from(microseconds_per_quarter))
    }
}

/// `mpqn` ⇒ 可采纳的模型 BPM；未定义或真越界 ⇒ `None`。
///
/// T-FIX-2020601：模型边界值导出时先量化成整数 `mpqn`（999 BPM ⇒
/// 60060），回读换算得 999.001，略超上限——那正是自家导出编码，不得
/// 按量化值拒收。故 `mpqn` 恰为边界值的导出编码时钳回边界；其余
/// 越界值（如 1200 BPM）照常拒绝。
fn adopted_bpm(microseconds_per_quarter: u32) -> Option<f64> {
    let bpm = bpm_from_microseconds(microseconds_per_quarter)?;
    if (MIN_BPM..=MAX_BPM).contains(&bpm) {
        Some(bpm)
    } else if bpm > MAX_BPM && microseconds_per_quarter == (60_000_000.0 / MAX_BPM).round() as u32 {
        Some(MAX_BPM)
    } else if bpm < MIN_BPM && microseconds_per_quarter == (60_000_000.0 / MIN_BPM).round() as u32 {
        Some(MIN_BPM)
    } else {
        None
    }
}

/// 单个标量（或同类标量序列）的采纳结果：要追加的 ops + `dropped` 条数 + 原因。
pub struct ScalarAdoption {
    /// 需要写进工程的操作（`None` = 现值已经等于文件值，或落不下去）。
    pub op: Option<Op>,
    /// 多点操作（例如 SetTempoPoint / SetTimeSignaturePoint，或当有多条操作需要发射时）。
    pub ops: Vec<Op>,
    /// 没有落进工程的**事件条数**（⛔ 不是"不同值个数"）。
    pub dropped: usize,
    /// `dropped > 0` 时的精确原因（含具体值；⛔ 空串）。
    pub reason: Option<String>,
}

impl ScalarAdoption {
    /// 取走全部待发射操作（单点 `op` 在前、多点 `ops` 在后）；
    /// 副作用：`op` 被 `take`、`ops` 被清空，再调返回空列。
    pub fn all_ops(&mut self) -> Vec<Op> {
        let mut list = Vec::new();
        if let Some(op) = self.op.take() {
            list.push(op);
        }
        list.append(&mut self.ops);
        list
    }
}

/// 导入目标是否**没有内容**（`#342` 修订：决定 bpm / 拍号能不能被采纳）。
#[must_use]
pub fn import_target_is_empty(project: &YebanProjectV1) -> bool {
    project.sections.is_empty()
        && !project
            .clip_pool
            .values()
            .any(|entry| match &entry.content {
                // T-FIX-2020521: a freshly created project carries only the
                // default seed Motif clip; that placeholder is not user
                // content and must not gate meter/key/title adoption off.
                ClipContent::Midi { notes } => {
                    !notes.is_empty() && !is_default_seed_motif(entry, notes)
                }
                ClipContent::Audio { .. } => true,
            })
        && project.tracks.values().all(|track| {
            track
                .automation_lanes
                .values()
                .all(|lane| lane.points.is_empty())
        })
}

/// 是否为新建工程的默认种子 Motif 片段（`Motif` + C4 D4 E4 G4 各 1 拍，
/// 与 MCP `project_create::DEFAULT_SEED_NOTES` 同形；T-FIX-2020521）。
fn is_default_seed_motif(
    entry: &yeban_model::ClipPoolEntry,
    notes: &std::collections::BTreeMap<EntityId, yeban_model::MidiNote>,
) -> bool {
    if entry.name != "Motif" || notes.len() != 4 {
        return false;
    }
    let mut sorted: Vec<&yeban_model::MidiNote> = notes.values().collect();
    sorted.sort_by_key(|note| note.start_tick);
    sorted.iter().enumerate().all(|(index, note)| {
        note.start_tick == index as u64 * MODEL_PPQ
            && note.duration_ticks == MODEL_PPQ
            && note.pitch == [60, 62, 64, 67][index]
            && note.channel.is_none()
            && note.syllable.is_none()
            && note.pitch_bend_curve.is_empty()
    })
}

/// 测试夹具与基线：一个**没有内容**的工程（演示工程去掉段落 / 音符 / 音频片段 /
#[must_use]
pub fn content_free_project() -> YebanProjectV1 {
    let mut project = yeban_model::samples::demo_project();
    project.sections.clear();
    for entry in project.clip_pool.values_mut() {
        if let ClipContent::Midi { notes } = &mut entry.content {
            notes.clear();
        }
    }
    let audio_clips: BTreeSet<EntityId> = project
        .clip_pool
        .iter()
        .filter(|(_, entry)| matches!(&entry.content, ClipContent::Audio { .. }))
        .map(|(id, _)| *id)
        .collect();
    for track in project.tracks.values_mut() {
        track
            .clips
            .retain(|_, placement| !audio_clips.contains(&placement.clip_id));
        for lane in track.automation_lanes.values_mut() {
            lane.points.clear();
        }
    }
    project.clip_pool.retain(|id, _| !audio_clips.contains(id));
    project.validate().expect("content-free 夹具必须整体合法");
    debug_assert!(import_target_is_empty(&project));
    project
}

/// 音符实体是否存储 MIDI 通道号。
#[inline]
const fn channel_is_stored_on_note() -> bool {
    true
}

/// 批量派生唯一单调递增的实体 ID（单次 `EntityId::new()` 播种后 O(1) 递增，溢出回退重新播种）。
struct BatchIdGen {
    current: EntityId,
    seeded: bool,
}

impl BatchIdGen {
    #[inline]
    fn new() -> Self {
        Self {
            current: EntityId::default(),
            seeded: false,
        }
    }

    #[inline]
    fn next_id(&mut self) -> EntityId {
        if !self.seeded {
            self.current = EntityId::new();
            self.seeded = true;
            return self.current;
        }
        if let Ok(next) = self.current.0.increment() {
            self.current = EntityId(next);
        } else {
            self.current = EntityId::new();
        }
        self.current
    }
}

/// `FF 51` tempo 采纳计算（同 [`adopt_tempo`]）。
#[inline]
fn tempo_adoption_op(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    adopt_tempo(parsed, project, target_empty)
}

/// `FF 51` tempo → `project.bpm` 与 `project.tempo_map`。
pub fn adopt_tempo(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    _target_empty: bool,
) -> ScalarAdoption {
    let read = parsed.aux_events.count(MidiAuxEventKind::Tempo);
    debug_assert_eq!(
        read,
        parsed
            .tempos
            .iter()
            .filter(|record| record.microseconds_per_quarter.is_some())
            .count(),
        "每条 `FF 51` 必须恰产生一条带 mpqn 的记录"
    );
    if read == 0 {
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: 0,
            reason: None,
        };
    }
    let mut effective: BTreeMap<u64, u32> = BTreeMap::new();
    for record in &parsed.tempos {
        if let Some(microseconds_per_quarter) = record.microseconds_per_quarter {
            let tick = scale_ticks(record.tick, parsed.ppq);
            effective.insert(tick, microseconds_per_quarter);
        }
    }

    // T-FIX-2020601: adopt point by point. One undefined or
    // out-of-range point drops only itself (counted, named below);
    // it must not poison the rest of the tempo map.
    let single_at_zero = effective.len() == 1 && effective.contains_key(&0);
    let mut adopted: BTreeMap<u64, f64> = BTreeMap::new();
    let mut drop_reasons: Vec<String> = Vec::new();
    for (tick, mpqn) in &effective {
        match adopted_bpm(*mpqn) {
            Some(bpm) => {
                adopted.insert(*tick, bpm);
            }
            None if *mpqn == 0 => drop_reasons.push(if single_at_zero {
                "tempo-undefined: the file's single tempo event has \
                 microseconds-per-quarter = 0 (no BPM is defined); project.bpm untouched"
                    .to_owned()
            } else {
                format!(
                    "tempo-undefined: a tempo event @{tick} has \
                     microseconds-per-quarter = 0 (no BPM is defined)"
                )
            }),
            None => {
                let bpm = bpm_from_microseconds(*mpqn).expect("mpqn == 0 handled by the arm above");
                drop_reasons.push(if single_at_zero {
                    format!(
                        "tempo-out-of-model-range: the file's single tempo is {bpm:.2} BPM, \
                         outside the model's {MIN_BPM:.0}..={MAX_BPM:.0} BPM; \
                         project.bpm untouched"
                    )
                } else {
                    format!(
                        "tempo-out-of-model-range: tempo {bpm:.2} BPM @{tick} is outside \
                         the model's {MIN_BPM:.0}..={MAX_BPM:.0} BPM"
                    )
                });
            }
        }
    }
    let dropped = drop_reasons.len();
    let reason = if drop_reasons.is_empty() {
        None
    } else {
        let mut reason = drop_reasons.join("; ");
        if !adopted.is_empty() {
            reason.push_str("; remaining tempo points adopted");
        } else if !single_at_zero {
            reason.push_str("; project tempo untouched");
        }
        Some(reason)
    };
    if adopted.is_empty() {
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped,
            reason,
        };
    }

    let mut op = None;
    let mut ops = Vec::new();

    // T-FIX-2020899: a first tempo point after tick 0 says nothing
    // about the base tempo before it. Keep the project's prevailing
    // bpm there instead of fabricating the SMF default 120 BPM as an
    // adopted SetTempo op (which silently reset e.g. 90 -> 120).
    for (tick, bpm) in &adopted {
        if *tick == 0 {
            if (project.bpm - bpm).abs() > f64::EPSILON {
                op = Some(Op::SetTempo {
                    old_bpm: project.bpm,
                    new_bpm: *bpm,
                });
            }
        } else {
            ops.push(Op::SetTempoPoint {
                tick: *tick,
                old_bpm: project.tempo_map.get(tick).copied(),
                new_bpm: Some(*bpm),
            });
        }
    }
    for (&tick, &old_bpm) in &project.tempo_map {
        if tick > 0 && !adopted.contains_key(&tick) {
            ops.push(Op::SetTempoPoint {
                tick,
                old_bpm: Some(old_bpm),
                new_bpm: None,
            });
        }
    }

    ScalarAdoption {
        op,
        ops,
        dropped,
        reason,
    }
}

/// 拍号的文本形态（分母是 SMF 的以 2 为底的幂）。
fn meter_label(numerator: u8, denominator_pow2: u8) -> String {
    if denominator_pow2 <= 5 {
        format!("{numerator}/{}", 1u8 << denominator_pow2)
    } else {
        format!("{numerator}/(2^{denominator_pow2})")
    }
}

/// `FF 58` 拍号采纳计算（同 [`adopt_time_signature`]）。
#[inline]
fn time_signature_adoption_op(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    adopt_time_signature(parsed, project, target_empty)
}

/// `FF 58` 拍号 → `project.time_signature` 与 `project.time_signature_map`。
pub fn adopt_time_signature(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    let read = parsed.aux_events.count(MidiAuxEventKind::TimeSignature);
    debug_assert_eq!(
        read,
        parsed
            .tempos
            .iter()
            .filter(|record| record.numerator.is_some() && record.denominator_pow2.is_some())
            .count(),
        "每条 `FF 58` 必须恰产生一条带分子的记录"
    );
    if read == 0 {
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: 0,
            reason: None,
        };
    }
    let mut effective: BTreeMap<u64, (u8, u8)> = BTreeMap::new();
    for record in &parsed.tempos {
        if let (Some(numerator), Some(denominator_pow2)) =
            (record.numerator, record.denominator_pow2)
        {
            let tick = scale_ticks(record.tick, parsed.ppq);
            effective.insert(tick, (numerator, denominator_pow2));
        }
    }

    // T-FIX-2021118: adopt point by point (same rule as tempo,
    // T-FIX-2020601). One out-of-model-range point drops only itself
    // (counted, named below); it must not poison the rest of the
    // meter map and discard the legal points with it.
    let single_at_zero = effective.len() == 1 && effective.contains_key(&0);
    let mut adopted: BTreeMap<u64, TimeSignature> = BTreeMap::new();
    let mut drop_reasons: Vec<String> = Vec::new();
    for (tick, &(numerator, denominator_pow2)) in &effective {
        let denominator = if denominator_pow2 <= 5 {
            1u8 << denominator_pow2
        } else {
            0
        };
        let candidate = TimeSignature {
            numerator,
            denominator,
        };
        if candidate.validate().is_ok() {
            adopted.insert(*tick, candidate);
        } else if single_at_zero {
            drop_reasons.push(format!(
                "time-signature-out-of-model-range: the file's single meter is {}, outside \
                 the model's numerator 1..=32 / denominator 1,2,4,8,16,32; \
                 project.time_signature untouched",
                meter_label(numerator, denominator_pow2)
            ));
        } else {
            drop_reasons.push(format!(
                "time-signature-out-of-model-range: meter {} @{tick} is outside \
                 the model's numerator 1..=32 / denominator 1,2,4,8,16,32",
                meter_label(numerator, denominator_pow2)
            ));
        }
    }
    if adopted.is_empty() {
        let mut reason = drop_reasons.join("; ");
        if !single_at_zero {
            reason.push_str("; project time_signature untouched");
        }
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: drop_reasons.len(),
            reason: Some(reason),
        };
    }

    if !target_empty {
        let mut reason = if single_at_zero {
            let (numerator, denominator_pow2) = *effective
                .values()
                .next()
                .expect("effective.len() == 1 in this branch");
            format!(
                "time-signature-not-adopted-non-empty-project: the file's single \
                 meter ({} @0) was NOT written to project.time_signature — the \
                 project already has content (sections / MIDI notes / audio clips / \
                 automation points) and rewriting the global meter would re-bar it",
                meter_label(numerator, denominator_pow2)
            )
        } else {
            let mut values = Vec::with_capacity(adopted.len() + 1);
            if effective.keys().next().is_some_and(|tick| *tick > 0) {
                values.push("4/4 @0 (SMF default: no time-signature event)".to_owned());
            }
            for (tick, ts) in &adopted {
                values.push(format!("{}/{} @{tick}", ts.numerator, ts.denominator));
            }
            format!(
                "time-signature-not-adopted-non-empty-project: the file's meter map \
                 ({}) was NOT written to project — the project already has \
                 content (sections / MIDI notes / audio clips / automation \
                 points) and rewriting the meter would re-bar it",
                values.join("; ")
            )
        };
        if !drop_reasons.is_empty() {
            reason.push_str("; ");
            reason.push_str(&drop_reasons.join("; "));
        }
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: read,
            reason: Some(reason),
        };
    }

    let mut op = None;
    let mut ops = Vec::new();

    if adopted.keys().next().is_some_and(|tick| *tick > 0) {
        let smf_default = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        if project.time_signature != smf_default {
            op = Some(Op::SetTimeSignature {
                old_time_signature: project.time_signature,
                new_time_signature: smf_default,
            });
        }
    }

    for (tick, &candidate) in &adopted {
        if *tick == 0 {
            if project.time_signature != candidate {
                op = Some(Op::SetTimeSignature {
                    old_time_signature: project.time_signature,
                    new_time_signature: candidate,
                });
            }
        } else {
            ops.push(Op::SetTimeSignaturePoint {
                tick: *tick,
                old_time_signature: project.time_signature_map.get(tick).copied(),
                new_time_signature: Some(candidate),
            });
        }
    }
    for (&tick, &old) in &project.time_signature_map {
        if tick > 0 && !adopted.contains_key(&tick) {
            ops.push(Op::SetTimeSignaturePoint {
                tick,
                old_time_signature: Some(old),
                new_time_signature: None,
            });
        }
    }

    let reason = if drop_reasons.is_empty() {
        None
    } else {
        let mut reason = drop_reasons.join("; ");
        reason.push_str("; remaining time-signature points adopted");
        Some(reason)
    };
    ScalarAdoption {
        op,
        ops,
        dropped: drop_reasons.len(),
        reason,
    }
}

/// `FF 59` 调号采纳计算（同 [`adopt_key_signature`]）。
#[inline]
fn key_signature_adoption_op(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    adopt_key_signature(parsed, project, target_empty)
}

/// `FF 59` 调号 → `project.key_signature`（**单标量**）。
pub fn adopt_key_signature(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    let read = parsed.aux_events.count(MidiAuxEventKind::KeySignature);
    let mut effective: BTreeSet<(u64, i8, bool)> = BTreeSet::new();
    for record in &parsed.key_signatures {
        effective.insert((
            scale_ticks(record.tick, parsed.ppq),
            record.sharps_flats,
            record.is_minor,
        ));
    }
    if read == 0 {
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: 0,
            reason: None,
        };
    }
    if !parsed.invalid_key_signature_minor.is_empty() {
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: read,
            reason: Some(format!(
                "key-signature-invalid-minor-byte: FF 59 minor byte must be 0 (major) or 1 (minor); found invalid byte(s) {:?}; project.key_signature untouched (ISS-MXWLILJK-396C5E)",
                parsed.invalid_key_signature_minor
            )),
        };
    }
    if let (1, Some(&(0, sharps_flats, is_minor))) = (effective.len(), effective.iter().next()) {
        let candidate = KeySignature {
            sharps_flats,
            is_minor,
        };
        if candidate.validate().is_ok() {
            if !target_empty {
                return ScalarAdoption {
                    op: None,
                    ops: Vec::new(),
                    dropped: read,
                    reason: Some(format!(
                        "key-signature-not-adopted-non-empty-project: the file's single key signature ({sharps_flats} sf, minor={is_minor} @0) was NOT written to project.key_signature — the project already has content (sections / MIDI notes / audio clips / automation points)",
                    )),
                };
            }
            let op = if project.key_signature == Some(candidate) {
                None
            } else {
                Some(Op::SetKeySignature {
                    old_key_signature: project.key_signature,
                    new_key_signature: Some(candidate),
                })
            };
            return ScalarAdoption {
                op,
                ops: Vec::new(),
                dropped: 0,
                reason: None,
            };
        }
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: read,
            reason: Some(format!(
                "key-signature-out-of-model-range: the file's single key signature is sharps_flats={sharps_flats}, outside -7..=7; project.key_signature untouched"
            )),
        };
    }
    let mut values = Vec::new();
    for (tick, sharps_flats, is_minor) in &effective {
        values.push(format!("{sharps_flats} sf (minor={is_minor}) @{tick}"));
    }
    ScalarAdoption {
        op: None,
        ops: Vec::new(),
        dropped: read,
        reason: Some(format!(
            "key-signature-map-not-representable: {}; project.key_signature is a single scalar ⇒ a key-signature map has no home",
            values.join("; ")
        )),
    }
}

/// `FF 03` 轨名采纳计算（同 [`adopt_track_name`]）。
#[inline]
fn track_name_adoption_op(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    track_id: EntityId,
    source_track: usize,
    landed_elsewhere: &[(usize, String)],
    title_name: Option<&str>,
    adopt: bool,
) -> ScalarAdoption {
    if !adopt {
        // ISS-MY9ZE9RF-018D65: an existing destination track keeps its
        // name. Events that landed on split-created tracks or as the
        // project title are stored, not lost (T-FIX-2020594 accounting).
        let is_landed = |event: &ParsedTrackName| {
            event.text.as_deref().is_some_and(|text| {
                !text.is_empty()
                    && (landed_elsewhere
                        .iter()
                        .any(|(track, name)| *track == event.track && name == text)
                        || (event.track == 0 && title_name == Some(text)))
            })
        };
        let dropped = parsed
            .track_names
            .iter()
            .filter(|event| !is_landed(event))
            .count();
        let candidate = parsed
            .track_names
            .iter()
            .filter(|event| event.track == source_track && !is_landed(event))
            .filter_map(|event| event.text.as_deref())
            .find(|text| !text.is_empty());
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped,
            reason: candidate.map(|name| {
                format!(
                    "track-name-not-adopted: source track name `{name}` was not written to the \
                     existing destination track (import never renames an existing track)"
                )
            }),
        };
    }
    adopt_track_name_for_track(
        parsed,
        project,
        track_id,
        source_track,
        landed_elsewhere,
        title_name,
    )
}

/// `FF 03` 轨名 → `TrackV3::name`（导入的**唯一**落点音轨）。
pub fn adopt_track_name(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    track_id: EntityId,
) -> ScalarAdoption {
    let source_track = parsed
        .track_names
        .iter()
        .map(|event| event.track)
        .min()
        .unwrap_or(0);
    adopt_track_name_for_track(parsed, project, track_id, source_track, &[], None)
}

/// ⭐ T-FIX-2005325：只采纳**首轨**（`source_track`）的 `FF 03`。
///
/// T-FIX-2020594 (ISS-MYA1CBTD-64D32B): `landed_elsewhere` lists
/// `(source track, adopted name)` pairs that split-mode import already
/// landed on newly created tracks, and `title_name` is the name adopted
/// as `project.title` (the conductor name). Those events are stored, not
/// lost: the dropped count and the reason must only cover name events
/// that truly landed nowhere, and must not claim a single project track
/// when split created the other tracks.
pub fn adopt_track_name_for_track(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    track_id: EntityId,
    source_track: usize,
    landed_elsewhere: &[(usize, String)],
    title_name: Option<&str>,
) -> ScalarAdoption {
    let all_events: &[ParsedTrackName] = &parsed.track_names;
    // An event landed when its text became a split track's name, the
    // adopted project title (conductor track only), or — handled by the
    // caller-visible target name below — the target track's name.
    let landed_elsewhere = |event: &ParsedTrackName| {
        event.text.as_deref().is_some_and(|text| {
            !text.is_empty()
                && (landed_elsewhere
                    .iter()
                    .any(|(track, name)| *track == event.track && name == text)
                    || (event.track == 0 && title_name == Some(text)))
        })
    };
    let events: Vec<&ParsedTrackName> = all_events
        .iter()
        .filter(|event| event.track == source_track)
        .collect();
    let empty = all_events
        .iter()
        .filter(|event| event.text.as_deref() == Some(""))
        .count();
    let non_utf8 = all_events
        .iter()
        .filter(|event| event.text.is_none())
        .count();
    // Reason fragment naming the truly-dropped other-track names.
    let dropped_other_part = |is_landed: &dyn Fn(&ParsedTrackName) -> bool| -> Option<String> {
        let dropped_other: Vec<&ParsedTrackName> = all_events
            .iter()
            .filter(|event| event.track != source_track && !is_landed(event))
            .collect();
        if dropped_other.is_empty() {
            return None;
        }
        let names: BTreeSet<&str> = dropped_other
            .iter()
            .filter_map(|event| event.text.as_deref())
            .filter(|text| !text.is_empty())
            .collect();
        let names = if names.is_empty() {
            String::new()
        } else {
            format!(
                " [{}]",
                names
                    .iter()
                    .map(|other| format!("`{other}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        Some(format!(
            "{} name event(s) on other tracks{names} (not the target track)",
            dropped_other.len()
        ))
    };
    if events.is_empty() {
        let dropped = all_events
            .iter()
            .filter(|event| !landed_elsewhere(event))
            .count();
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped,
            reason: (dropped > 0).then(|| {
                format!(
                    "track-name-not-adopted: source track {source_track} has no FF 03; \
                     {dropped} name event(s) landed on no created or target track"
                )
            }),
        };
    }
    let distinct: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| event.text.as_deref())
        .filter(|text| !text.is_empty())
        .collect();
    if let (1, Some(name)) = (distinct.len(), distinct.iter().next()) {
        let name = *name;
        let is_landed = |event: &ParsedTrackName| {
            event.text.as_deref() == Some(name) || landed_elsewhere(event)
        };
        let dropped = all_events.iter().filter(|event| !is_landed(event)).count();
        let reason = if dropped == 0 {
            None
        } else {
            let mut parts = Vec::new();
            if empty > 0 {
                parts.push(format!("{empty} empty track-name event(s)"));
            }
            if non_utf8 > 0 {
                parts.push(format!("{non_utf8} non-UTF-8 track-name event(s)"));
            }
            if let Some(part) = dropped_other_part(&is_landed) {
                parts.push(part);
            }
            Some(format!(
                "track-name-not-representable: {}; the target track keeps the name \
                 `{name}` (empty / non-UTF-8 names are never adopted)",
                parts.join(" + ")
            ))
        };
        let current = project
            .tracks
            .get(&track_id)
            .map(|track| track.name.clone())
            .unwrap_or_default();
        let op = if current == name {
            None
        } else {
            Some(Op::SetTrackName {
                track_id,
                old_name: current,
                new_name: name.to_owned(),
            })
        };
        return ScalarAdoption {
            op,
            ops: Vec::new(),
            dropped,
            reason,
        };
    }
    let dropped = all_events
        .iter()
        .filter(|event| !landed_elsewhere(event))
        .count();
    let mut parts = Vec::new();
    if !distinct.is_empty() {
        parts.push(format!(
            "{} distinct names [{}]",
            distinct.len(),
            distinct
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if empty > 0 {
        parts.push(format!("{empty} empty name(s)"));
    }
    if non_utf8 > 0 {
        parts.push(format!("{non_utf8} non-UTF-8 name(s)"));
    }
    ScalarAdoption {
        op: None,
        ops: Vec::new(),
        dropped,
        reason: (dropped > 0).then(|| {
            format!(
                "track-name-not-representable: source track {source_track}: {}; one TrackV3::name cannot carry them all",
                parts.join(" + ")
            )
        }),
    }
}

/// ⭐ [ARCH-EXT-002]：导出器给 conductor 轨的**默认名**（`MidiExport::title` 未给时
pub const DEFAULT_CONDUCTOR_NAME: &str = "Yeban Conductor";

/// 第 0 轨（conductor）上"去重后恰一个非空、严格 UTF-8、且不等于 `reject`"的文本；
fn unique_conductor_text(events: &[ParsedTrackName], reject: Option<&str>) -> Option<String> {
    let on_conductor: Vec<&ParsedTrackName> =
        events.iter().filter(|event| event.track == 0).collect();
    let pool: Vec<&ParsedTrackName> = if on_conductor.is_empty() {
        events.iter().collect()
    } else {
        on_conductor
    };
    let distinct: BTreeSet<&str> = pool
        .into_iter()
        .filter_map(|event| event.text.as_deref())
        .filter(|text| !text.is_empty())
        .filter(|text| Some(*text) != reject)
        .collect();
    if distinct.len() == 1 {
        distinct.into_iter().next().map(str::to_owned)
    } else {
        None
    }
}

/// `FF 03` / `FF 01` → `project.title`（⭐ [ARCH-EXT-002]，**单标量**）。
pub fn adopt_title(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    // MusicXML `work-title` 走 texts（FF 01 同形）；它与 part-name 同时存在时必须优先，
    // 否则单一 part-name 会被误当 conductor 轨名顶掉真正的作品标题。
    let candidate = unique_conductor_text(&parsed.texts, None)
        .or_else(|| unique_conductor_text(&parsed.track_names, Some(DEFAULT_CONDUCTOR_NAME)));
    if let Some(new_title) = candidate {
        // T-FIX-2020521: the model default title "Untitled" is a
        // placeholder, not a user title; it must not block adoption.
        if target_empty && (project.title.is_empty() || project.title == "Untitled") {
            return ScalarAdoption {
                op: Some(Op::SetTitle {
                    old_title: project.title.clone(),
                    new_title,
                }),
                ops: Vec::new(),
                dropped: 0,
                reason: None,
            };
        }
        let blocker = if !target_empty {
            "the project already has content"
        } else {
            "project.title is not empty"
        };
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: 1,
            reason: Some(format!(
                "title-not-adopted: candidate title {new_title:?} was not written to project.title because {blocker}"
            )),
        };
    }
    ScalarAdoption {
        op: None,
        ops: Vec::new(),
        dropped: 0,
        reason: None,
    }
}

/// `FF 02` → `project.author`（⭐ [ARCH-EXT-002]：版权声明携带**署名**）。
pub fn adopt_copyright(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    target_empty: bool,
) -> ScalarAdoption {
    let read = parsed.aux_events.count(MidiAuxEventKind::Copyright);
    if read == 0 {
        return ScalarAdoption {
            op: None,
            ops: Vec::new(),
            dropped: 0,
            reason: None,
        };
    }
    let text = if target_empty && project.author.is_empty() {
        unique_conductor_text(&parsed.copyrights, None)
    } else {
        None
    };
    if let Some(new_author) = text {
        let dropped = read - 1;
        let reason = (dropped > 0).then(|| {
            format!(
                "copyright-partially-adopted: the conductor copyright `{new_author}` was \
                 written to project.author; {dropped} other copyright event(s) of the file \
                 (duplicates / empty / non-UTF-8) have no second carrier"
            )
        });
        return ScalarAdoption {
            op: Some(Op::SetAuthor {
                old_author: project.author.clone(),
                new_author,
            }),
            ops: Vec::new(),
            dropped,
            reason,
        };
    }
    let blocker = if !target_empty {
        "the project already has content (sections / MIDI notes / audio clips / automation points)"
    } else if !project.author.is_empty() {
        "project.author is already set (never overwritten)"
    } else {
        "the file has zero or several distinct valid copyright texts (empty / non-UTF-8 / ambiguous are never guessed)"
    };
    ScalarAdoption {
        op: None,
        ops: Vec::new(),
        dropped: read,
        reason: Some(format!(
            "copyright-not-adopted: {blocker}; project.author untouched"
        )),
    }
}

/// 由 marker 派生的一个段落（tick 已换算到模型的 960 PPQ）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannedSection {
    /// marker 文本（⛔ 不发明名字；空文本就是空名字，模型与 schema 都允许）。
    name: String,
    /// 起始 tick（模型 PPQ）。
    start_tick: u64,
    /// 结束 tick（模型 PPQ；恒 `> start_tick`）。
    end_tick: u64,
}

/// `FF 06` marker → `SectionV3` 区间（**纯函数**）。
///
/// T-FIX-2020633: a planned section overlapping an existing project
/// section is skipped as a named not-adopted loss (same caliber as
/// tempo/key/cue) instead of emitting a `SetSection` op whose
/// `SectionOverlap` precondition aborts the whole import batch —
/// notes included — so an own export re-imports into a project that
/// already has sections.
fn plan_sections(
    markers: &[ParsedMarker],
    end_tick: u64,
    ppq: u16,
    existing: &BTreeMap<EntityId, SectionV3>,
) -> Result<(Vec<PlannedSection>, usize, Option<String>), MidiImportError> {
    if markers.is_empty() {
        return Ok((Vec::new(), 0, None));
    }
    let mut sorted: Vec<&ParsedMarker> = markers.iter().collect();
    sorted.sort_by_key(|marker| marker.tick);
    let mut groups: Vec<(u64, Vec<&ParsedMarker>)> = Vec::new();
    for marker in &sorted {
        match groups.last_mut() {
            Some((tick, events)) if *tick == marker.tick => events.push(marker),
            _ => groups.push((marker.tick, vec![marker])),
        }
    }

    let mut sections = Vec::new();
    let mut dropped = 0usize;
    let mut details = Vec::new();
    for (index, (tick, events)) in groups.iter().enumerate() {
        let winner = events.last().expect("分组非空");
        // ISS-MY9ZEBHA-066F0C: a final marker at/after the file end (e.g.
        // the only marker, Late@1920 with notes ending at 1920) used to
        // collapse to a zero-length section and vanish. Extend it by one
        // 4/4 bar so the section survives, like a last section in a DAW.
        let next_tick = match groups.get(index + 1) {
            Some((next, _)) => *next,
            None if end_tick <= *tick => tick.saturating_add(u64::from(ppq) * 4),
            None => end_tick,
        };
        let start = scale_ticks(*tick, ppq);
        let end = scale_ticks(next_tick, ppq);
        if events.len() > 1 {
            dropped += events.len() - 1;
            let superseded = events[..events.len() - 1]
                .iter()
                .map(|event| match event.text.as_deref() {
                    Some(name) => format!("`{name}`"),
                    None => "<non-UTF-8>".to_owned(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            details.push(format!(
                "{} marker(s) @{} superseded by a later marker at the same tick: {}",
                events.len() - 1,
                tick,
                superseded
            ));
        }
        match (&winner.text, end > start) {
            (Some(name), true) => {
                // Deterministic pick when several existing sections
                // overlap: earliest start, then earliest end, then name.
                let overlap = existing
                    .values()
                    .filter(|section| section.start_tick < end && start < section.end_tick)
                    .min_by(|a, b| {
                        (a.start_tick, a.end_tick, &a.name).cmp(&(
                            b.start_tick,
                            b.end_tick,
                            &b.name,
                        ))
                    });
                match overlap {
                    Some(section) => {
                        dropped += 1;
                        details.push(format!(
                            "marker-not-adopted-overlapping-section: marker `{name}` @{tick} \
                             (model ticks {start}..{end}) overlaps existing section \
                             `{}` {}..{}; skipped so the rest of the import still lands",
                            section.name, section.start_tick, section.end_tick
                        ));
                    }
                    None => {
                        let (field, value) = if start > MAX_TIMELINE_TICK {
                            ("section.start_tick", start)
                        } else if end > MAX_TIMELINE_TICK {
                            ("section.end_tick", end)
                        } else {
                            sections.push(PlannedSection {
                                name: name.clone(),
                                start_tick: start,
                                end_tick: end,
                            });
                            continue;
                        };
                        return Err(MidiImportError::SectionTickOutOfRange {
                            field,
                            value,
                            max: MAX_TIMELINE_TICK,
                        });
                    }
                }
            }
            (Some(name), false) => {
                dropped += 1;
                details.push(format!(
                    "zero-length section @{} (`{name}`): file ticks {}..{} collapse to model \
                     ticks {start}..{end}",
                    tick, tick, next_tick
                ));
            }
            (None, _) => {
                dropped += 1;
                details.push(format!(
                    "marker @{} is not valid UTF-8: its tick still ends the previous section, \
                     but no SectionV3::name can be written",
                    tick
                ));
            }
        }
    }
    debug_assert_eq!(
        dropped,
        markers.len() - sections.len(),
        "每个 marker 要么落成一个段落、要么恰计入一次 dropped"
    );
    let reason = if dropped == 0 {
        None
    } else {
        Some(format!("marker-not-representable: {}", details.join("; ")))
    };
    Ok((sections, dropped, reason))
}

/// ⭐ ADR-0015 D2/D4：CC ⇒ 音轨自动化泳道（`Op::SetAutomationLane`）。
fn plan_cc_lanes(
    parsed: &ParsedMidi,
    project: &YebanProjectV1,
    track_destinations: &BTreeMap<ImportPartition, (EntityId, EntityId)>,
    dest_track_id: EntityId,
    split_by_channel: bool,
    split_tracks: bool,
    id_gen: &mut BatchIdGen,
) -> (Vec<Op>, usize, Option<String>) {
    if parsed.control_changes.is_empty() {
        return (Vec::new(), 0, None);
    }
    // 每个 target 记录首见通道、(tick, value) 列表，以及是否已按 tick 严格递增。
    struct CcCurveAccumulator {
        channel: u8,
        points: Vec<(u64, f32)>,
        sorted: bool,
    }
    // 每台目标轨实际拥有的音符通道：用于防止 split 模式下把 ch2 的 CC7/CC10
    // 静默挂到属于其他通道轨的 TrackVolume/TrackPan 上。
    let mut note_channels_by_dest: BTreeMap<EntityId, BTreeSet<u8>> = BTreeMap::new();
    for note in &parsed.notes {
        let part = ImportPartition {
            track: note.track,
            channel: split_by_channel.then_some(note.channel),
        };
        if let Some(&(track_id, _)) = track_destinations.get(&part) {
            note_channels_by_dest
                .entry(track_id)
                .or_default()
                .insert(note.channel);
        }
    }
    let mut curves: BTreeMap<AutomationTarget, CcCurveAccumulator> = BTreeMap::new();
    let mut attached = 0usize;
    // 三类被丢弃 CC 的明细，用于生成精确且稳定的 losses 原因。
    let mut unowned: BTreeMap<(usize, u8), BTreeSet<u8>> = BTreeMap::new();
    let mut mismatched: BTreeMap<(usize, u8), BTreeSet<u8>> = BTreeMap::new();
    let mut conflicting: BTreeMap<(usize, u8, u8), BTreeSet<u8>> = BTreeMap::new();
    let mut cached_part: Option<(ImportPartition, Option<EntityId>)> = None;
    for cc in &parsed.control_changes {
        let partition = ImportPartition {
            track: cc.track,
            channel: split_by_channel.then_some(cc.channel),
        };
        let track_id = if let Some((prev_part, prev_resolved)) = cached_part
            && prev_part == partition
        {
            match prev_resolved {
                Some(id) => id,
                None => {
                    unowned
                        .entry((cc.track, cc.channel))
                        .or_default()
                        .insert(cc.controller);
                    continue;
                }
            }
        } else {
            let resolved = if split_tracks {
                // 拆分模式必须尊重通道/文件轨归属；无音符目标轨的 CC-only
                // 通道/轨不得回退到 dest_track_id（会跨通道污染首轨）。
                track_destinations.get(&partition).map(|(id, _)| *id)
            } else {
                Some(
                    track_destinations
                        .get(&partition)
                        .or_else(|| {
                            track_destinations.get(&ImportPartition {
                                track: cc.track,
                                channel: None,
                            })
                        })
                        .map_or(dest_track_id, |(id, _)| *id),
                )
            };
            cached_part = Some((partition, resolved));
            match resolved {
                Some(id) => id,
                None => {
                    unowned
                        .entry((cc.track, cc.channel))
                        .or_default()
                        .insert(cc.controller);
                    continue;
                }
            }
        };
        // CC7/CC10 映射到没有 channel 字段的 TrackVolume/TrackPan；拆分模式下
        // 若该目标轨的音符通道不含此 CC 的通道，只能丢弃并披露，不得跨通道改写。
        if split_tracks
            && matches!(cc.controller, CC_CHANNEL_VOLUME | CC_PAN)
            && note_channels_by_dest
                .get(&track_id)
                .is_some_and(|channels| !channels.is_empty() && !channels.contains(&cc.channel))
        {
            mismatched
                .entry((cc.track, cc.channel))
                .or_default()
                .insert(cc.controller);
            continue;
        }
        let (target, value) = match cc.controller {
            CC_CHANNEL_VOLUME => (
                AutomationTarget::TrackVolume { track_id },
                cc7_to_decibels(cc.value),
            ),
            CC_PAN => (
                AutomationTarget::TrackPan { track_id },
                cc10_to_pan(cc.value),
            ),
            controller => (
                AutomationTarget::MidiCc {
                    track_id,
                    controller,
                    channel: Some(cc.channel),
                },
                f32::from(cc.value),
            ),
        };
        let tick = scale_ticks(cc.tick, parsed.ppq);
        match curves.get_mut(&target) {
            Some(acc) => {
                if acc.channel != cc.channel {
                    conflicting
                        .entry((cc.track, cc.channel, acc.channel))
                        .or_default()
                        .insert(cc.controller);
                    continue;
                }
                if let Some(last) = acc.points.last_mut() {
                    if last.0 == tick {
                        last.1 = value;
                    } else {
                        if tick < last.0 {
                            acc.sorted = false;
                        }
                        acc.points.push((tick, value));
                    }
                } else {
                    acc.points.push((tick, value));
                }
            }
            None => {
                curves.insert(
                    target,
                    CcCurveAccumulator {
                        channel: cc.channel,
                        points: vec![(tick, value)],
                        sorted: true,
                    },
                );
            }
        }
        attached += 1;
    }

    let mut ops = Vec::with_capacity(curves.len());
    for (
        target,
        CcCurveAccumulator {
            mut points, sorted, ..
        },
    ) in curves
    {
        if !sorted {
            // 稳定排序后折叠同 tick，保留后者（与 `BTreeMap::insert` 同语义）。
            points.sort_by_key(|&(tick, _)| tick);
            let mut write = 0usize;
            for read in 0..points.len() {
                if write > 0 && points[write - 1].0 == points[read].0 {
                    points[write - 1].1 = points[read].1;
                } else {
                    points[write] = points[read];
                    write += 1;
                }
            }
            points.truncate(write);
        }
        let existing = project
            .tracks
            .get(&target.track_id())
            .and_then(|track| track.automation_lanes.get(&target));
        let mut lane = existing.cloned().unwrap_or_else(|| AutomationLane {
            target,
            points: BTreeMap::new(),
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
            bound_device_id: None,
        });
        if !lane.points.is_empty() {
            lane.points.retain(|_, point| {
                points
                    .binary_search_by_key(&point.tick, |&(t, _)| t)
                    .is_err()
            });
        }
        for (tick, value) in points {
            let id = id_gen.next_id();
            lane.points.insert(
                id,
                AutomationPoint {
                    id,
                    tick,
                    value,
                    curve: CurveType::Linear,
                },
            );
        }
        ops.push(Op::SetAutomationLane {
            target,
            old_lane: existing.cloned(),
            new_lane: lane,
        });
    }
    (
        ops,
        attached,
        cc_drop_reason(&unowned, &mismatched, &conflicting),
    )
}

/// 把拆分模式下被丢弃的 CC 明细折成一条可审计的 `losses.aux_reasons[control-change]`。
fn cc_drop_reason(
    unowned: &BTreeMap<(usize, u8), BTreeSet<u8>>,
    mismatched: &BTreeMap<(usize, u8), BTreeSet<u8>>,
    conflicting: &BTreeMap<(usize, u8, u8), BTreeSet<u8>>,
) -> Option<String> {
    let join_controllers = |controllers: &BTreeSet<u8>| {
        controllers
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut parts: Vec<String> = Vec::new();
    if !unowned.is_empty() {
        let detail = unowned
            .iter()
            .map(|(&(track, channel), controllers)| {
                format!(
                    "file track {track} channel {channel} (CC {})",
                    join_controllers(controllers)
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        parts.push(format!(
            "splitTracks=true has no note destination for CC-only {detail}; dropped instead of rewriting another track's lanes (add notes to that channel/track or disable splitTracks)"
        ));
    }
    if !mismatched.is_empty() {
        let detail = mismatched
            .iter()
            .map(|(&(track, channel), controllers)| {
                format!(
                    "file track {track} channel {channel} (CC {})",
                    join_controllers(controllers)
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        parts.push(format!(
            "splitTracks=true destination track has no note on {detail}; dropped to avoid cross-channel TrackVolume/TrackPan pollution"
        ));
    }
    if !conflicting.is_empty() {
        let detail = conflicting
            .iter()
            .map(|(&(track, channel, existing), controllers)| {
                format!(
                    "file track {track} channel {channel} (CC {}) already targets a lane owned by channel {existing}",
                    join_controllers(controllers)
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        parts.push(format!(
            "splitTracks=true multiple MIDI channels map to the same channel-less automation target: {detail}; dropped to keep channel attribution"
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// 无落点的类别**为什么**落不下去（稳定的一句话；MCP 可逐字引用）。
fn static_loss_reason(kind: MidiAuxEventKind) -> &'static str {
    match kind {
        MidiAuxEventKind::Tempo => "tempo not adopted into project",
        MidiAuxEventKind::TimeSignature => "time signature not adopted into project",
        MidiAuxEventKind::TrackName => "track names cannot all land in one TrackV3::name",
        MidiAuxEventKind::Marker => {
            "marker cannot become a SectionV3 (zero-length / non-UTF-8 / \
             overlapping an existing section)"
        }
        MidiAuxEventKind::KeySignature => {
            "key-signature map has no home: project.key_signature is a single scalar"
        }
        MidiAuxEventKind::ControlChange => {
            "a control change has no automation target to map onto (ADR-0015 D4: every \
             controller lands in a lane — CC 7 / CC 10 in volume/pan lanes, the rest in \
             MidiCc lanes)"
        }
        MidiAuxEventKind::ProgramChange => {
            "TrackV3::midi_program preserves one program change per track/channel; \
             extra or unattributed program changes are dropped"
        }
        MidiAuxEventKind::PitchBend => {
            "a pitch bend whose track and channel have zero or several sounding notes at its \
             tick cannot be honestly attributed to one note (ADR-0014 D2: only a unique \
             sounding note adopts it)"
        }
        MidiAuxEventKind::PolyAftertouch => "the model has no poly-aftertouch field",
        MidiAuxEventKind::ChannelAftertouch => "the model has no channel-aftertouch field",
        MidiAuxEventKind::SysEx => "the model has no SysEx payload carrier",
        MidiAuxEventKind::Escape => "the model has no escape payload carrier",
        MidiAuxEventKind::Text => "the model has no text-meta field",
        // ⭐ [ARCH-EXT-002]：Copyright 是有落点的十类之一，`dropped > 0` 时的动态原因
        // 恒由 adopt_copyright 点名（未采纳 / 部分采纳都给出）⇒ 这条兜底文本不可达，
        // 措辞与其余有落点类同族。
        MidiAuxEventKind::Copyright => "copyright not adopted into project.author",
        MidiAuxEventKind::InstrumentName => {
            "instrument name not adopted as a split track's name (ADR-0013 D3: only a new \
             track's unique valid FF 04 name lands in TrackV3::name)"
        }
        MidiAuxEventKind::TrackNumber => "the model has no track-number field",
        MidiAuxEventKind::CuePoint => {
            "the model has no cue-point entity (cue points are not SectionV3 ranges)"
        }
        MidiAuxEventKind::ProgramName => {
            "program name not adopted as a split track's name (ADR-0013 D3: only a new \
             track's unique valid FF 08 name lands in TrackV3::name, after FF 03 / FF 04)"
        }
        MidiAuxEventKind::DeviceName => "the model has no device-name field",
        MidiAuxEventKind::MidiChannelPrefix => "MidiNote has no channel field",
        MidiAuxEventKind::MidiPort => "the model has no MIDI-port field",
        MidiAuxEventKind::SmpteOffset => "the model has no SMPTE-offset field",
        MidiAuxEventKind::SequencerSpecific => "the model has no sequencer-specific carrier",
        MidiAuxEventKind::UnknownMeta => {
            "unrecognized meta id: the model has no carrier and the parser does not guess \
             its meaning"
        }
        MidiAuxEventKind::SystemRealtime => {
            "system-common/realtime status bytes (F1-F6, F8-FE) are not valid in an SMF \
             track and have no model carrier; they were stripped so the rest of the track \
             imports intact"
        }
    }
}

/// ⭐ `#317`：歌词归属计算 —— **唯一才归属**。
fn attach_lyrics(parsed: &ParsedMidi) -> (BTreeMap<u64, &str>, MidiLyricCounts) {
    if parsed.lyrics.is_empty() {
        return (
            BTreeMap::new(),
            MidiLyricCounts {
                read: 0,
                attached: 0,
                dropped: 0,
                non_utf8: parsed.non_utf8_lyrics,
                empty: parsed.empty_lyrics,
            },
        );
    }
    let mut slots: BTreeMap<u64, (Option<&str>, usize)> = BTreeMap::new();
    for lyric in &parsed.lyrics {
        slots
            .entry(lyric.tick)
            .and_modify(|entry| entry.0 = None)
            .or_insert((Some(lyric.text.as_str()), 0));
    }
    for note in &parsed.notes {
        if let Some(entry) = slots.get_mut(&note.start_tick)
            && entry.0.is_some()
        {
            entry.1 += 1;
        }
    }
    let attachable: BTreeMap<u64, &str> = slots
        .into_iter()
        .filter_map(|(tick, (text, count))| (count == 1).then_some(text?).map(|t| (tick, t)))
        .collect();
    let lyrics = MidiLyricCounts {
        read: parsed.lyrics.len(),
        attached: attachable.len(),
        dropped: parsed.lyrics.len() - attachable.len(),
        non_utf8: parsed.non_utf8_lyrics,
        empty: parsed.empty_lyrics,
    };
    (attachable, lyrics)
}

/// ⭐ ADR-0014 D2：弯音归属计算 —— 与歌词（`#317`）同一条**唯一才归属**原则。
/// 仅对实际存在弯音的 `(track, channel)` 收集并排序音符，结果稀疏存储于 `BTreeMap`。
fn attach_pitch_bends(parsed: &ParsedMidi) -> (BTreeMap<usize, Vec<(u64, i16)>>, usize) {
    if parsed.pitch_bends.is_empty() || parsed.notes.is_empty() {
        return (BTreeMap::new(), 0);
    }
    let mut bend_ch_mask = 0u16;
    let mut bend_keys: BTreeSet<(usize, u8)> = BTreeSet::new();
    for bend in &parsed.pitch_bends {
        if bend.channel < 16 {
            bend_ch_mask |= 1u16 << bend.channel;
        }
        bend_keys.insert((bend.track, bend.channel));
    }
    let mut note_order: Vec<usize> = Vec::new();
    for (idx, note) in parsed.notes.iter().enumerate() {
        if note.channel < 16 && (bend_ch_mask & (1u16 << note.channel)) == 0 {
            continue;
        }
        if bend_keys.contains(&(note.track, note.channel)) {
            note_order.push(idx);
        }
    }
    if note_order.is_empty() {
        return (BTreeMap::new(), 0);
    }
    note_order.sort_unstable_by_key(|&idx| {
        let note = &parsed.notes[idx];
        (note.track, note.channel, note.start_tick)
    });
    let mut bend_order: Vec<usize> = (0..parsed.pitch_bends.len()).collect();
    // 稳定排序：同 `(track, channel, tick)` 保持原事件顺序，使后到弯音覆盖先到弯音。
    bend_order.sort_by_key(|&idx| {
        let bend = &parsed.pitch_bends[idx];
        (bend.track, bend.channel, bend.tick)
    });

    let mut curves: BTreeMap<usize, Vec<(u64, i16)>> = BTreeMap::new();
    let mut attached = 0usize;
    let mut note_cursor = 0usize;
    let mut active: Vec<usize> = Vec::new();
    let mut min_end_tick = u64::MAX;
    let mut current_key: Option<(usize, u8)> = None;
    let mut last_note_start: Option<(usize, u64)> = None;

    for bend_idx in bend_order {
        let bend = &parsed.pitch_bends[bend_idx];
        let key = (bend.track, bend.channel);
        if current_key != Some(key) {
            active.clear();
            min_end_tick = u64::MAX;
            while note_cursor < note_order.len() {
                let n = &parsed.notes[note_order[note_cursor]];
                if (n.track, n.channel) < key {
                    note_cursor += 1;
                } else {
                    break;
                }
            }
            current_key = Some(key);
        }
        while note_cursor < note_order.len() {
            let ni = note_order[note_cursor];
            let n = &parsed.notes[ni];
            if (n.track, n.channel) != key || n.start_tick > bend.tick {
                break;
            }
            if n.end_tick > bend.tick {
                active.push(ni);
                min_end_tick = min_end_tick.min(n.end_tick);
            }
            note_cursor += 1;
        }
        if bend.tick >= min_end_tick {
            active.retain(|&ni| parsed.notes[ni].end_tick > bend.tick);
            min_end_tick = active
                .iter()
                .map(|&ni| parsed.notes[ni].end_tick)
                .min()
                .unwrap_or(u64::MAX);
        }
        if active.len() != 1 {
            continue;
        }
        let index = active[0];
        let note_start_scaled = match last_note_start {
            Some((cached_idx, scaled)) if cached_idx == index => scaled,
            _ => {
                let scaled = scale_ticks(parsed.notes[index].start_tick, parsed.ppq);
                last_note_start = Some((index, scaled));
                scaled
            }
        };
        let rel_tick = scale_ticks(bend.tick, parsed.ppq).saturating_sub(note_start_scaled);
        let curve = curves.entry(index).or_default();
        if let Some(last) = curve.last_mut()
            && last.0 == rel_tick
        {
            last.1 = bend.cents;
        } else {
            curve.push((rel_tick, bend.cents));
        }
        attached += 1;
    }
    (curves, attached)
}

/// 统计没有音符而被跳过的文件轨：空轨（只有 EOT/名字，没有任何控制或元事件）
/// 与控制轨（只有 CC/弯音/Program Change 或 conductor 元事件）。有音符的文件轨
/// 必然落成目标轨或拆分新轨，不计入跳过。
fn skipped_non_note_tracks(parsed: &ParsedMidi) -> (usize, usize) {
    let mut has_notes = vec![false; parsed.tracks];
    let mut has_control = vec![false; parsed.tracks];
    let mark = |flags: &mut [bool], track: usize| {
        if let Some(slot) = flags.get_mut(track) {
            *slot = true;
        }
    };
    for note in &parsed.notes {
        mark(&mut has_notes, note.track);
    }
    for change in &parsed.control_changes {
        mark(&mut has_control, change.track);
    }
    for bend in &parsed.pitch_bends {
        mark(&mut has_control, bend.track);
    }
    for program in &parsed.program_changes {
        mark(&mut has_control, program.track);
    }
    let conductor_meta = parsed.aux_events.count(MidiAuxEventKind::Tempo) > 0
        || parsed.aux_events.count(MidiAuxEventKind::TimeSignature) > 0
        || parsed.aux_events.count(MidiAuxEventKind::KeySignature) > 0
        || parsed.aux_events.count(MidiAuxEventKind::Marker) > 0
        || !parsed.lyrics.is_empty()
        || parsed.non_utf8_lyrics > 0
        || parsed.empty_lyrics > 0;
    if conductor_meta && !has_notes.first().copied().unwrap_or(true) {
        mark(&mut has_control, 0);
    }
    let mut empty = 0usize;
    let mut control = 0usize;
    for track in 0..parsed.tracks {
        if has_notes[track] {
            continue;
        }
        if has_control[track] {
            control += 1;
        } else {
            empty += 1;
        }
    }
    (empty, control)
}

/// 丢失统计计算（按类汇总 `aux_events` 及通道/力度损失）。
#[allow(clippy::too_many_arguments)]
fn count_losses(
    parsed: &ParsedMidi,
    notes: usize,
    tempo: &ScalarAdoption,
    time_signature: &ScalarAdoption,
    track_name: &ScalarAdoption,
    key_signature: &ScalarAdoption,
    copyright: &ScalarAdoption,
    title: &ScalarAdoption,
    marker: (usize, Option<String>),
    track_partitions_dropped: usize,
    pitch_bends_attached: usize,
    cc_attached: usize,
    cc_drop_reason: Option<&str>,
    instrument_names_attached: usize,
    program_names_attached: usize,
    program_changes_attached: usize,
    distinct_channels: usize,
    zero_duration_notes_clamped: usize,
) -> MidiImportLosses {
    let (marker_dropped, marker_reason) = marker;
    let mut aux_events: BTreeMap<MidiAuxEventKind, MidiLossCount> = BTreeMap::new();
    let mut aux_reasons: BTreeMap<MidiAuxEventKind, String> = BTreeMap::new();
    let stored = [
        (MidiAuxEventKind::Tempo, tempo),
        (MidiAuxEventKind::TimeSignature, time_signature),
        (MidiAuxEventKind::KeySignature, key_signature),
        (MidiAuxEventKind::Copyright, copyright),
    ];
    for kind in MidiAuxEventKind::ALL {
        let read = parsed.aux_events.count(kind);
        let (dropped, reason) = if kind == MidiAuxEventKind::Marker {
            (marker_dropped, marker_reason.clone())
        } else if kind == MidiAuxEventKind::PitchBend {
            (read.saturating_sub(pitch_bends_attached), None)
        } else if kind == MidiAuxEventKind::ControlChange {
            (
                read.saturating_sub(cc_attached),
                cc_drop_reason.map(str::to_owned),
            )
        } else if kind == MidiAuxEventKind::InstrumentName {
            (read.saturating_sub(instrument_names_attached), None)
        } else if kind == MidiAuxEventKind::ProgramName {
            (read.saturating_sub(program_names_attached), None)
        } else if kind == MidiAuxEventKind::ProgramChange {
            (read.saturating_sub(program_changes_attached), None)
        } else if kind == MidiAuxEventKind::Text {
            // T-FIX-2020521: an FF 01 adopted as project.title is stored,
            // not lost; only the remaining text events count as dropped.
            (
                read.saturating_sub(usize::from(title.op.is_some())),
                title.reason.clone(),
            )
        } else if kind == MidiAuxEventKind::TrackName {
            // track_name.dropped already excludes names split mode landed
            // on created tracks and the conductor name adopted as title.
            (track_name.dropped, track_name.reason.clone())
        } else if let Some((_, adoption)) = stored.iter().find(|(stored, _)| *stored == kind) {
            (adoption.dropped, adoption.reason.clone())
        } else {
            (read, None)
        };
        debug_assert!(
            dropped <= read,
            "{}: dropped={dropped} > read={read}（⛔ 丢掉的事件数不可能超过读到的）",
            kind.key()
        );
        aux_events.insert(kind, MidiLossCount { read, dropped });
        if dropped > 0 {
            aux_reasons.insert(
                kind,
                reason.unwrap_or_else(|| static_loss_reason(kind).to_owned()),
            );
        }
    }

    let (empty_tracks_skipped, control_tracks_skipped) = skipped_non_note_tracks(parsed);
    MidiImportLosses {
        format: parsed.format,
        file_tracks: parsed.tracks,
        track_partitions_dropped,
        distinct_channels,
        empty_tracks_skipped,
        control_tracks_skipped,
        zero_duration_notes_clamped,
        unmapped_program_changes: program_changes_attached,
        note_channel_values: MidiLossCount {
            read: notes,
            dropped: if channel_is_stored_on_note() {
                0
            } else {
                notes
            },
        },
        note_off_velocity_values: MidiLossCount {
            read: parsed.note_off_velocity_count,
            dropped: parsed.note_off_velocity_count,
        },
        aux_events,
        aux_reasons,
    }
}

/// ADR-0013 D1/D2：多轨拆分新建音轨的命名回退链。
fn split_track_name(parsed: &ParsedMidi, track_index: usize) -> (String, Option<MidiAuxEventKind>) {
    for (kind, events) in [
        (MidiAuxEventKind::TrackName, &parsed.track_names),
        (MidiAuxEventKind::InstrumentName, &parsed.instrument_names),
        (MidiAuxEventKind::ProgramName, &parsed.program_names),
    ] {
        let mut candidates: BTreeSet<&str> = BTreeSet::new();
        for event in events {
            if event.track != track_index {
                continue;
            }
            if let Some(text) = event.text.as_deref().filter(|s| !s.is_empty()) {
                candidates.insert(text);
            }
        }
        if candidates.len() == 1 {
            let name = candidates
                .into_iter()
                .next()
                .expect("非空集合必有唯一元素")
                .to_owned();
            return (name, Some(kind));
        }
    }
    (format!("Track {}", track_index + 1), None)
}

/// 通道拆轨的轨名：保留 MTrk 名/乐器名/程序名回退结果，再补 1 基通道号。
fn channel_labeled_name(base: &str, channel: u8) -> String {
    format!("{base} · Channel {}", u16::from(channel) + 1)
}

/// 某个导入分区携带的 Program Change 音色号（同轨同通道取最早一条）。
fn partition_program(parsed: &ParsedMidi, partition: ImportPartition) -> Option<u8> {
    parsed
        .program_changes
        .iter()
        .filter(|change| {
            change.track == partition.track
                && match partition.channel {
                    Some(channel) => change.channel == channel,
                    None => true,
                }
        })
        .min_by_key(|change| change.tick)
        .map(|change| change.program)
}

/// ADR-0013 D3：某个 `MTrk` 上文本等于已采纳名字的事件条数（这些条目已落地）。
fn adopted_name_events(events: &[ParsedTrackName], track_index: usize, name: &str) -> usize {
    events
        .iter()
        .filter(|event| event.track == track_index && event.text.as_deref() == Some(name))
        .count()
}

/// 一批导入操作真正创建的模型轨/片段数（`Op::AddTrack` / `Op::AddClip`）。
/// GUI 回执与 MCP 摘要共用同一口径，避免把复用既有空轨/目标片段误报成新建。
#[must_use]
pub fn created_tracks_and_clips(ops: &[Op]) -> (usize, usize) {
    let mut tracks = 0usize;
    let mut clips = 0usize;
    for op in ops {
        match op {
            Op::AddTrack { .. } => tracks += 1,
            Op::AddClip { .. } => clips += 1,
            _ => {}
        }
    }
    (tracks, clips)
}

/// **纯映射**：`ParsedMidi` ⇒ 一批 `Op`（⛔ 不改工程、⛔ 不提交、⛔ 不碰文件系统）。
pub fn plan_midi_import(
    project: &YebanProjectV1,
    parsed: &ParsedMidi,
    options: &MidiImportOptions,
) -> Result<MidiImportPlan, MidiImportError> {
    if parsed.notes.len() > MAX_IMPORT_NOTES {
        return Err(MidiImportError::Refused(format!(
            "导入音符数 {} 超过单次上限 {MAX_IMPORT_NOTES}，拒绝物化落盘（请拆分文件后分批导入）",
            parsed.notes.len()
        )));
    }
    let has_metadata_only_content = parsed.aux_events.total() > 0
        || !parsed.lyrics.is_empty()
        || !parsed.key_signatures.is_empty()
        || !parsed.pitch_bends.is_empty();
    if parsed.notes.is_empty() && parsed.control_changes.is_empty() && !has_metadata_only_content {
        return Err(MidiImportError::Empty(
            "解析出的音符与 CC 事件数均为 0".to_owned(),
        ));
    }
    let (dest_track_id, dest_clip_id) = destination(project, options)?;

    let (attachable, lyrics) = attach_lyrics(parsed);
    let (bend_curves, bends_attached) = attach_pitch_bends(parsed);

    let mut seen_channels = [false; 256];
    let mut distinct_channels = 0usize;
    let mut max_note_track = 0usize;
    for note in &parsed.notes {
        let slot = &mut seen_channels[usize::from(note.channel)];
        if !*slot {
            *slot = true;
            distinct_channels += 1;
        }
        max_note_track = max_note_track.max(note.track);
    }
    let split_by_channel = options.split_tracks && parsed.tracks == 1 && distinct_channels > 1;
    let partition_of = |note: &ParsedNote| ImportPartition {
        track: note.track,
        channel: split_by_channel.then_some(note.channel),
    };
    // 单遍统计每个分区的 `(max_model_end, max_raw_scaled_end)`：常见路径用扁平数组 O(1) 索引。
    let mut partition_ends: BTreeMap<ImportPartition, (u64, u64)> = BTreeMap::new();
    let mut all_max_model_end = 0u64;
    if !split_by_channel && max_note_track < 4096 {
        let mut flat: Vec<Option<(u64, u64)>> = vec![None; max_note_track + 1];
        for note in &parsed.notes {
            let raw_end = scale_ticks(
                note.end_tick.max(note.start_tick.saturating_add(1)),
                parsed.ppq,
            );
            let start = scale_ticks(note.start_tick, parsed.ppq);
            let model_end = start.saturating_add(raw_end.saturating_sub(start).max(1));
            all_max_model_end = all_max_model_end.max(model_end);
            let slot = &mut flat[note.track];
            match slot {
                Some((m, r)) => {
                    *m = (*m).max(model_end);
                    *r = (*r).max(raw_end);
                }
                None => *slot = Some((model_end, raw_end)),
            }
        }
        for (track, ends) in flat.into_iter().enumerate() {
            if let Some(ends) = ends {
                partition_ends.insert(
                    ImportPartition {
                        track,
                        channel: None,
                    },
                    ends,
                );
            }
        }
    } else if split_by_channel && max_note_track == 0 {
        let mut flat: [Option<(u64, u64)>; 256] = [None; 256];
        for note in &parsed.notes {
            let raw_end = scale_ticks(
                note.end_tick.max(note.start_tick.saturating_add(1)),
                parsed.ppq,
            );
            let start = scale_ticks(note.start_tick, parsed.ppq);
            let model_end = start.saturating_add(raw_end.saturating_sub(start).max(1));
            all_max_model_end = all_max_model_end.max(model_end);
            let slot = &mut flat[usize::from(note.channel)];
            match slot {
                Some((m, r)) => {
                    *m = (*m).max(model_end);
                    *r = (*r).max(raw_end);
                }
                None => *slot = Some((model_end, raw_end)),
            }
        }
        for (channel, ends) in flat.into_iter().enumerate() {
            if let Some(ends) = ends {
                partition_ends.insert(
                    ImportPartition {
                        track: 0,
                        channel: Some(channel as u8),
                    },
                    ends,
                );
            }
        }
    } else {
        for note in &parsed.notes {
            let part = partition_of(note);
            let raw_end = scale_ticks(
                note.end_tick.max(note.start_tick.saturating_add(1)),
                parsed.ppq,
            );
            let start = scale_ticks(note.start_tick, parsed.ppq);
            let model_end = start.saturating_add(raw_end.saturating_sub(start).max(1));
            all_max_model_end = all_max_model_end.max(model_end);
            let entry = partition_ends.entry(part).or_insert((0, 0));
            entry.0 = entry.0.max(model_end);
            entry.1 = entry.1.max(raw_end);
        }
    }
    let note_partitions: Vec<ImportPartition> = partition_ends.keys().copied().collect();
    let mut id_gen = BatchIdGen::new();

    let mut ops: Vec<Op> = Vec::with_capacity(parsed.notes.len() + note_partitions.len() * 5);

    let mut track_destinations: BTreeMap<ImportPartition, (EntityId, EntityId)> = BTreeMap::new();
    let first_partition = note_partitions
        .first()
        .copied()
        .unwrap_or_else(|| ImportPartition {
            track: parsed
                .control_changes
                .iter()
                .map(|cc| cc.track)
                .min()
                .unwrap_or(0),
            channel: None,
        });
    let first_track = first_partition.track;
    track_destinations.insert(first_partition, (dest_track_id, dest_clip_id));
    let first_partition_program = partition_program(parsed, first_partition);
    let mut program_changes_attached = usize::from(first_partition_program.is_some());
    if let Some(program) = first_partition_program {
        let old_program = project
            .tracks
            .get(&dest_track_id)
            .and_then(|track| track.midi_program);
        if old_program != Some(program) {
            ops.push(Op::SetTrackMidiProgram {
                track_id: dest_track_id,
                old_program,
                new_program: Some(program),
            });
        }
    }

    let dest_imported_end = if options.split_tracks {
        partition_ends
            .get(&first_partition)
            .map_or(0, |&(model_end, _)| model_end)
    } else {
        all_max_model_end
    };
    let (target_duration_ticks, required_duration_ticks, extension_op) =
        placement_extension(project, dest_track_id, dest_clip_id, dest_imported_end);
    if let Some(op) = extension_op {
        ops.push(op);
    }
    if let Some(op) = loop_window_extension(
        project,
        dest_track_id,
        dest_clip_id,
        required_duration_ticks,
    ) {
        ops.push(op);
    }
    let mut split_placement_durations: BTreeMap<EntityId, u64> = BTreeMap::new();
    let mut new_clip_op_indices: BTreeMap<EntityId, usize> = BTreeMap::new();

    let mut instrument_names_attached = 0usize;
    let mut program_names_attached = 0usize;
    // T-FIX-2020594: (source track, adopted name) pairs split mode landed
    // on created tracks, for truthful track-name loss accounting.
    let mut split_track_names_landed: Vec<(usize, String)> = Vec::new();

    if options.split_tracks {
        if note_partitions.len() > 1
            && !project
                .routing_graph
                .nodes
                .contains(&project.master_bus_track_id)
        {
            ops.push(Op::AddRoutingNode {
                node: project.master_bus_track_id,
            });
        }
        // ISS-MXY1XW4G：新拆出的轨必须按出现顺序追加到现有显示顺序末尾；
        // 旧实现 index: None 让显示的 BTreeMap 身份序决定位置（新 ULID 可能
        // 排在既有轨之前），拆分导入后原首轨被轮转到末尾。
        let base_display_len = project.display_track_ids().len();
        for (split_added, &partition) in note_partitions.iter().skip(1).enumerate() {
            let track_index = partition.track;
            let new_track_id = id_gen.next_id();
            let new_clip_id = id_gen.next_id();
            let placement_id = id_gen.next_id();
            let edge_id = id_gen.next_id();

            let (base_name, adopted_kind) = split_track_name(parsed, track_index);
            let track_name = partition.channel.map_or_else(
                || base_name.clone(),
                |channel| channel_labeled_name(&base_name, channel),
            );
            match adopted_kind {
                Some(MidiAuxEventKind::TrackName) => {
                    split_track_names_landed.push((track_index, base_name.clone()));
                }
                Some(MidiAuxEventKind::InstrumentName) => {
                    instrument_names_attached +=
                        adopted_name_events(&parsed.instrument_names, track_index, &base_name);
                }
                Some(MidiAuxEventKind::ProgramName) => {
                    program_names_attached +=
                        adopted_name_events(&parsed.program_names, track_index, &base_name);
                }
                _ => {}
            }

            let track_duration = partition_ends
                .get(&partition)
                .map_or(MODEL_PPQ, |&(_, raw_end)| raw_end)
                .max(1);
            split_placement_durations.insert(new_clip_id, track_duration);

            let clip_name = track_name.clone();
            let imported_program = partition_program(parsed, partition);
            if imported_program.is_some() {
                program_changes_attached += 1;
            }

            ops.push(Op::AddTrack {
                track: TrackV3 {
                    id: new_track_id,
                    name: track_name,
                    kind: TrackKind::Midi,
                    solo_safe: true,
                    midi_program: imported_program,
                    ..TrackV3::default()
                },
                index: Some(base_display_len + split_added),
            });
            ops.push(Op::AddRoutingNode { node: new_track_id });
            // 新增的拆分 MIDI 轨必须自带可发声的内置合成器，否则导入后整轨静音。
            let new_device_id = id_gen.next_id();
            ops.push(Op::InsertDevice {
                track_id: new_track_id,
                slot_index: 0,
                device: yeban_model::builtin_instrument::builtin_instrument_device(new_device_id),
            });
            new_clip_op_indices.insert(new_clip_id, ops.len());
            ops.push(Op::AddClip {
                clip: ClipPoolEntry {
                    id: new_clip_id,
                    name: clip_name,
                    content: ClipContent::Midi {
                        notes: BTreeMap::new(),
                    },
                },
            });
            ops.push(Op::AddClipPlacement {
                track_id: new_track_id,
                placement: ClipPlacement {
                    id: placement_id,
                    clip_id: new_clip_id,
                    start_tick: 0,
                    duration_ticks: track_duration,
                    ..ClipPlacement::default()
                },
            });
            ops.push(Op::ConnectRouting {
                edge: RoutingEdge {
                    id: edge_id,
                    source_node: new_track_id,
                    destination_node: project.master_bus_track_id,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            });

            track_destinations.insert(partition, (new_track_id, new_clip_id));
        }
    }

    let effective_dest_placement = project
        .tracks
        .get(&dest_track_id)
        .and_then(|track| track.clips.values().find(|p| p.clip_id == dest_clip_id))
        .map(|placement| ClipPlacement {
            duration_ticks: target_duration_ticks.max(required_duration_ticks),
            loop_config: extended_loop_config(placement.loop_config, required_duration_ticks)
                .unwrap_or(placement.loop_config),
            ..*placement
        });
    let has_lyrics = !attachable.is_empty();
    let store_channel = channel_is_stored_on_note();
    let mut audible_notes = 0usize;
    let flat_track_dest: Option<Vec<(EntityId, EntityId, Option<u64>)>> =
        if !split_by_channel && max_note_track < 4096 {
            let mut table = vec![(dest_track_id, dest_clip_id, None); max_note_track + 1];
            for (&part, &(trk, clp)) in &track_destinations {
                if part.channel.is_none() && part.track < table.len() {
                    let dur = if clp == dest_clip_id {
                        None
                    } else {
                        split_placement_durations.get(&clp).copied()
                    };
                    table[part.track] = (trk, clp, dur);
                }
            }
            Some(table)
        } else {
            None
        };
    let flat_channel_dest: Option<[(EntityId, EntityId, Option<u64>); 256]> =
        if split_by_channel && max_note_track == 0 {
            let mut table = [(dest_track_id, dest_clip_id, None); 256];
            for (&part, &(trk, clp)) in &track_destinations {
                if part.track == 0
                    && let Some(ch) = part.channel
                {
                    let dur = if clp == dest_clip_id {
                        None
                    } else {
                        split_placement_durations.get(&clp).copied()
                    };
                    table[usize::from(ch)] = (trk, clp, dur);
                }
            }
            Some(table)
        } else {
            None
        };
    let mut cached_dest: Option<(ImportPartition, EntityId, EntityId, Option<u64>)> = None;
    let mut bend_iter = bend_curves.into_iter().peekable();
    let mut zero_duration_notes_clamped = 0usize;
    for (note_index, note) in parsed.notes.iter().enumerate() {
        let (target_track_id, target_clip_id, split_duration) =
            if let Some(table) = flat_track_dest.as_deref() {
                table[note.track]
            } else if let Some(table) = flat_channel_dest.as_ref() {
                table[usize::from(note.channel)]
            } else {
                let part = partition_of(note);
                if let Some((prev_part, trk, clp, dur)) = cached_dest
                    && prev_part == part
                {
                    (trk, clp, dur)
                } else {
                    let (trk, clp) = track_destinations
                        .get(&part)
                        .copied()
                        .unwrap_or((dest_track_id, dest_clip_id));
                    let dur = if clp == dest_clip_id {
                        None
                    } else {
                        split_placement_durations.get(&clp).copied()
                    };
                    cached_dest = Some((part, trk, clp, dur));
                    (trk, clp, dur)
                }
            };

        // NoteOn 与 NoteOff 同 tick 的 0 tick 音符：模型容不下 0 tick 音符，
        // 按最短可表示时长 1 model tick 保留并在 losses/回执逐类披露调整，绝不静默丢弃。
        if note.end_tick <= note.start_tick {
            zero_duration_notes_clamped += 1;
        }
        let (start, end) = model_note_span(note, parsed.ppq);
        let duration = end.saturating_sub(start).max(1);
        let audible = if target_clip_id == dest_clip_id {
            effective_dest_placement.as_ref().is_some_and(|placement| {
                let mut hit = false;
                placement.for_each_note_copy_limited(start, duration, 1, |copy_start, _| {
                    if copy_start < placement.duration_ticks {
                        hit = true;
                    }
                });
                hit
            })
        } else {
            split_duration.is_some_and(|placement_duration| start < placement_duration)
        };
        audible_notes += usize::from(audible);

        let mut model_note = MidiNote::new(id_gen.next_id(), start, note.key, duration);
        model_note.velocity = note.velocity;
        if store_channel {
            model_note.channel = Some(note.channel);
        }
        if has_lyrics && let Some(text) = attachable.get(&note.start_tick) {
            model_note.syllable = Some((*text).to_owned());
        }
        if let Some(&(idx, _)) = bend_iter.peek()
            && idx == note_index
        {
            model_note.pitch_bend_curve = bend_iter
                .next()
                .expect("peek() just matched Some for this note")
                .1;
        }
        if let Some(&clip_op_idx) = new_clip_op_indices.get(&target_clip_id)
            && let Op::AddClip { clip } = &mut ops[clip_op_idx]
            && let ClipContent::Midi { notes } = &mut clip.content
        {
            notes.insert(model_note.id, model_note);
        } else {
            ops.push(Op::AddNote {
                track_id: target_track_id,
                clip_id: target_clip_id,
                note: model_note,
            });
        }
    }
    let notes = parsed.notes.len();

    let (lane_ops, cc_attached, cc_drop_reason) = plan_cc_lanes(
        parsed,
        project,
        &track_destinations,
        dest_track_id,
        split_by_channel,
        options.split_tracks,
        &mut id_gen,
    );
    ops.extend(lane_ops);

    debug_assert!(
        lyrics.is_consistent(),
        "歌词分桶必须满足 read == attached + dropped: {lyrics:?}"
    );

    let target_empty = import_target_is_empty(project);
    let mut tempo = tempo_adoption_op(parsed, project, target_empty);
    let mut time_signature = time_signature_adoption_op(parsed, project, target_empty);
    let mut title = adopt_title(parsed, project, target_empty);
    // T-FIX-2020594: names split mode landed on created tracks and the
    // conductor name adopted as title are stored, not track-name losses.
    let adopted_title_name = match title.op.as_ref() {
        Some(Op::SetTitle { new_title, .. }) => Some(new_title.as_str()),
        _ => None,
    };
    let mut track_name = track_name_adoption_op(
        parsed,
        project,
        dest_track_id,
        first_track,
        &split_track_names_landed,
        adopted_title_name,
        options.adopt_track_name,
    );
    if split_by_channel && options.adopt_track_name {
        let channel = first_partition
            .channel
            .expect("按通道拆分时首分区必有通道号");
        let current_name = project
            .tracks
            .get(&dest_track_id)
            .map(|track| track.name.clone())
            .unwrap_or_default();
        let base_name = match track_name.op.as_ref() {
            Some(Op::SetTrackName { new_name, .. }) => new_name.clone(),
            _ => current_name.clone(),
        };
        let final_name = channel_labeled_name(&base_name, channel);
        track_name.op = (current_name != final_name).then_some(Op::SetTrackName {
            track_id: dest_track_id,
            old_name: current_name,
            new_name: final_name,
        });
    }
    let mut key_signature = key_signature_adoption_op(parsed, project, target_empty);
    let mut copyright = adopt_copyright(parsed, project, target_empty);
    let (sections, marker_dropped, marker_reason) = plan_sections(
        &parsed.markers,
        parsed.end_tick,
        parsed.ppq,
        &project.sections,
    )?;
    for adoption in [
        &mut track_name,
        &mut tempo,
        &mut time_signature,
        &mut key_signature,
        &mut title,
        &mut copyright,
    ] {
        ops.extend(adoption.all_ops());
    }
    for section in &sections {
        let section_id = id_gen.next_id();
        ops.push(Op::SetSection {
            section_id,
            old_section: None,
            new_section: SectionV3 {
                id: section_id,
                name: section.name.clone(),
                start_tick: section.start_tick,
                end_tick: section.end_tick,
                color: None,
            },
        });
    }

    let track_partitions_dropped = if options.split_tracks {
        0
    } else {
        parsed.tracks.saturating_sub(1)
    };

    let losses = count_losses(
        parsed,
        notes,
        &tempo,
        &time_signature,
        &track_name,
        &key_signature,
        &copyright,
        &title,
        (marker_dropped, marker_reason),
        track_partitions_dropped,
        bends_attached,
        cc_attached,
        cc_drop_reason.as_deref(),
        instrument_names_attached,
        program_names_attached,
        program_changes_attached,
        distinct_channels,
        zero_duration_notes_clamped,
    );
    debug_assert!(
        losses.is_consistent(),
        "丢失读数必须满足 dropped <= read 且轨分区 <= file_tracks - 1: {losses:?}"
    );
    debug_assert!(
        losses.is_total_loss(),
        "无落点的类别必须仍全损（有落点的十类不受这条约束；⛔ 别删判据）: {losses:?}"
    );

    let clipped_notes = notes.saturating_sub(audible_notes);
    Ok(MidiImportPlan {
        ops,
        notes,
        track_id: dest_track_id,
        clip_id: dest_clip_id,
        ppq: parsed.ppq,
        lyrics,
        losses,
        target_duration_ticks,
        required_duration_ticks,
        audible_notes,
        clipped_notes,
    })
}

/// 选目标：第一条非 master 的音轨 ＋ 它的第一个摆放。
pub fn destination(
    project: &YebanProjectV1,
    options: &MidiImportOptions,
) -> Result<(EntityId, EntityId), MidiImportError> {
    let track_id = match options.track_id {
        Some(explicit) => explicit,
        None => project
            .tracks
            .iter()
            .filter(|(id, _)| **id != project.master_bus_track_id)
            .find(|(_, track)| first_midi_placement(project, track).is_some())
            .map(|(id, _)| *id)
            .ok_or_else(|| {
                MidiImportError::NoDestination(
                    "工程里没有带 MIDI 片段的音轨（音频轨不能作为 MIDI 导入目标）".to_owned(),
                )
            })?,
    };
    let track = project.tracks.get(&track_id).ok_or_else(|| {
        MidiImportError::NoDestination(format!(
            "音轨 `{}` 不在工程里",
            track_id.to_canonical_string()
        ))
    })?;
    if track_id == project.master_bus_track_id || track.kind != yeban_model::TrackKind::Midi {
        return Err(MidiImportError::NoDestination(format!(
            "track '{}' cannot be a MIDI import destination (must be a non-master MIDI track)",
            track_id.to_canonical_string()
        )));
    }
    let clip_id = match options.clip_id {
        Some(explicit) => {
            if let Some(placement) = track
                .clips
                .values()
                .find(|placement| placement.clip_id == explicit)
            {
                if !is_midi_clip(project, placement.clip_id) {
                    return Err(MidiImportError::NoDestination(format!(
                        "片段 `{}` 不是 MIDI 片段（音频片段不能承载 MIDI 音符）",
                        explicit.to_canonical_string()
                    )));
                }
                explicit
            } else if is_midi_clip(project, explicit) && !is_placed_on_any_track(project, explicit)
            {
                explicit
            } else if project.clip_pool.contains_key(&explicit) {
                if is_midi_clip(project, explicit) {
                    return Err(MidiImportError::NoDestination(format!(
                        "片段 `{}` 不是音轨 `{}` 上的摆放（它摆放在别的音轨上）",
                        explicit.to_canonical_string(),
                        track_id.to_canonical_string()
                    )));
                }
                return Err(MidiImportError::NoDestination(format!(
                    "片段 `{}` 不是 MIDI 片段（音频片段不能承载 MIDI 音符）",
                    explicit.to_canonical_string()
                )));
            } else {
                return Err(MidiImportError::NoDestination(format!(
                    "片段 `{}` 不是音轨 `{}` 上的摆放",
                    explicit.to_canonical_string(),
                    track_id.to_canonical_string()
                )));
            }
        }
        None => first_midi_placement(project, track)
            .map(|placement| placement.clip_id)
            .ok_or_else(|| {
                MidiImportError::NoDestination(format!(
                    "音轨 `{}` 没有 MIDI 片段（可导入的目标只接受 MIDI 片段）",
                    track_id.to_canonical_string()
                ))
            })?,
    };
    Ok((track_id, clip_id))
}

/// 默认落点片段里已有的音符数（落点不存在 / 非 MIDI 片段为 `None`）。
/// 调用方用它拒绝把导入静默混入既有非空 clip（ISS-MY9ZE8AY-0A20F0）。
#[must_use]
pub fn destination_existing_notes(
    project: &YebanProjectV1,
    options: &MidiImportOptions,
) -> Option<usize> {
    let (_, clip_id) = destination(project, options).ok()?;
    match project.clip_pool.get(&clip_id).map(|entry| &entry.content) {
        Some(yeban_model::ClipContent::Midi { notes }) => Some(notes.len()),
        _ => None,
    }
}

/// 片段池里的这一条是不是 MIDI 内容（音频 / 未知类型一律不是）。
#[must_use]
pub fn is_midi_clip(project: &YebanProjectV1, clip_id: EntityId) -> bool {
    matches!(
        project.clip_pool.get(&clip_id).map(|entry| &entry.content),
        Some(yeban_model::ClipContent::Midi { .. })
    )
}

/// 该音轨上**第一个 MIDI 片段**的摆放（按 `BTreeMap` 的确定序，跳过音频摆放）。
#[must_use]
fn first_midi_placement<'a>(
    project: &'a YebanProjectV1,
    track: &'a yeban_model::TrackV3,
) -> Option<&'a yeban_model::ClipPlacement> {
    track
        .clips
        .values()
        .find(|placement| is_midi_clip(project, placement.clip_id))
}

/// 该片段是否已摆放在**任意**音轨上（T-FIX-405：区分"未摆放的新片段"与"摆在别轨的片段"）。
#[must_use]
fn is_placed_on_any_track(project: &YebanProjectV1, clip_id: EntityId) -> bool {
    project.tracks.values().any(|track| {
        track
            .clips
            .values()
            .any(|placement| placement.clip_id == clip_id)
    })
}

/// 导入采纳判据。
#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::midi::{
        MidiAuxEventCounts, MidiAuxEventKind, MidiFormat, MidiTempo, ParsedControlChange,
        ParsedLyric, ParsedNote,
    };

    /// 一段**最小合法 SMF**（格式 0、960 PPQ、一个 C4 音符）。
    pub fn minimal_smf() -> Vec<u8> {
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes()); // 格式 0
        bytes.extend_from_slice(&1u16.to_be_bytes()); // 1 条轨
        bytes.extend_from_slice(&960u16.to_be_bytes()); // 960 PPQ
        let mut track: Vec<u8> = Vec::new();
        track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]); // tempo 500000
        track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]); // note on C4 vel 100
        track.extend_from_slice(&[0x87, 0x40, 0x80, 0x3C, 0x40]); // delta 960: note off
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]); // end of track
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(&track);
        bytes
    }

    /// 造一份**只差 tempo** 的最小 SMF：1 条轨、960 PPQ、一个 C4 音符、⭐ 指定的
    pub fn smf_with_tempos(tempos: &[(u32, u32)]) -> Vec<u8> {
        fn vlq(mut value: u32) -> Vec<u8> {
            let mut out = vec![u8::try_from(value & 0x7F).expect("7 bit")];
            value >>= 7;
            while value > 0 {
                out.push(0x80 | u8::try_from(value & 0x7F).expect("7 bit"));
                value >>= 7;
            }
            out.reverse();
            out
        }
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes()); // 格式 0
        bytes.extend_from_slice(&1u16.to_be_bytes()); // 1 条轨
        bytes.extend_from_slice(&960u16.to_be_bytes()); // 960 PPQ
        let mut track: Vec<u8> = Vec::new();
        let mut cursor = 0u32;
        for &(tick, micros) in tempos {
            track.extend(vlq(tick - cursor));
            cursor = tick;
            track.extend_from_slice(&[0xFF, 0x51, 0x03]);
            track.extend_from_slice(&micros.to_be_bytes()[1..]);
        }
        let note_tick = 960u32.max(cursor);
        track.extend(vlq(note_tick - cursor));
        track.extend_from_slice(&[0x90, 0x3C, 0x64]); // note on C4 vel 100
        track.extend_from_slice(&[0x87, 0x40, 0x80, 0x3C, 0x40]); // delta 960: note off
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]); // end of track
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(&track);
        bytes
    }

    /// 造一份**每个音符力度不同**的最小 SMF（格式 0、960 PPQ）：`(key, velocity)` 依次
    pub fn smf_with_velocities(notes: &[(u8, u8)]) -> Vec<u8> {
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes()); // 格式 0
        bytes.extend_from_slice(&1u16.to_be_bytes()); // 1 条轨
        bytes.extend_from_slice(&960u16.to_be_bytes()); // 960 PPQ
        let mut track: Vec<u8> = Vec::new();
        for &(key, velocity) in notes {
            track.extend_from_slice(&[0x00, 0x90, key, velocity]); // delta 0: note on
            track.extend_from_slice(&[0x83, 0x60, 0x80, key, 0x40]); // delta 480: note off
        }
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]); // end of track
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(&track);
        bytes
    }

    /// 造一份**直接可用的** `ParsedMidi`（⛔ 不需要真的编码 SMF：本判据测的是**映射**）。
    fn parsed(ppq: u16, notes: Vec<ParsedNote>) -> ParsedMidi {
        parsed_with_lyrics(ppq, notes, Vec::new(), 0, 0)
    }

    /// 同上，另带歌词读数（⛔ 不经 `parse_smf`，本判据只测归属）。
    fn parsed_with_lyrics(
        ppq: u16,
        notes: Vec<ParsedNote>,
        lyrics: Vec<ParsedLyric>,
        non_utf8_lyrics: usize,
        empty_lyrics: usize,
    ) -> ParsedMidi {
        ParsedMidi {
            format: MidiFormat::SingleTrack,
            ppq,
            tracks: 1,
            aux_events: MidiAuxEventCounts::default(),
            tempos: Vec::<MidiTempo>::new(),
            key_signatures: Vec::new(),
            invalid_key_signature_minor: Vec::new(),
            pitch_bends: Vec::new(),
            control_changes: Vec::new(),
            program_changes: Vec::new(),
            note_off_velocity_count: 0,
            track_names: Vec::new(),
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: Vec::new(),
            program_names: Vec::new(),
            markers: Vec::new(),
            end_tick: 0,
            notes,
            lyrics,
            non_utf8_lyrics,
            empty_lyrics,
        }
    }

    /// 往夹具的 aux 计数里记 `count` 条 `kind`（测试只关心"读到了几条"）。
    fn recording(mut parsed: ParsedMidi, kind: MidiAuxEventKind, count: usize) -> ParsedMidi {
        for _ in 0..count {
            parsed.aux_events.record(kind);
        }
        parsed
    }

    fn marker(tick: u64, text: Option<&str>) -> ParsedMarker {
        ParsedMarker {
            tick,
            text: text.map(str::to_owned),
        }
    }

    fn track_name(track: usize, tick: u64, text: Option<&str>) -> ParsedTrackName {
        ParsedTrackName {
            track,
            tick,
            text: text.map(str::to_owned),
        }
    }

    fn lyric(tick: u64, text: &str) -> ParsedLyric {
        ParsedLyric {
            tick,
            text: text.to_owned(),
        }
    }

    fn syllables(plan: &MidiImportPlan) -> Vec<(u64, Option<String>)> {
        let mut rows: Vec<(u64, Option<String>)> = plan
            .ops
            .iter()
            .map(|op| match op {
                Op::AddNote { note, .. } => (note.start_tick, note.syllable.clone()),
                other => panic!("必须是 AddNote: {other:?}"),
            })
            .collect();
        rows.sort_by_key(|row| row.0);
        rows
    }

    fn note(key: u8, velocity: u8, start: u64, end: u64) -> ParsedNote {
        ParsedNote {
            track: 0,
            channel: 0,
            key,
            velocity,
            start_tick: start,
            end_tick: end,
        }
    }

    /// 判据 a（映射）：`ParsedNote ⇒ Op::AddNote`，PPQ 换算、音高/力度/时值逐项一致，
    #[test]
    fn the_mapping_scales_ticks_and_keeps_pitch_velocity_and_duration() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed(480, vec![note(60, 100, 480, 960), note(64, 64, 0, 240)]),
            &MidiImportOptions::default(),
        )
        .expect("必须有目标");
        assert_eq!(plan.ppq, 480);
        assert_eq!(plan.notes, 2);
        assert_eq!(
            plan.track_id,
            *project
                .tracks
                .keys()
                .find(|id| **id != project.master_bus_track_id)
                .expect("有一条非 master 音轨")
        );
        let mut mapped: Vec<(u8, u8, u64, u64)> = plan
            .ops
            .iter()
            .map(|op| match op {
                Op::AddNote { note, .. } => (
                    note.pitch,
                    note.velocity,
                    note.start_tick,
                    note.duration_ticks,
                ),
                other => panic!("必须是 AddNote: {other:?}"),
            })
            .collect();
        mapped.sort_unstable();
        assert_eq!(
            mapped,
            vec![(60, 100, 960, 960), (64, 64, 0, 480)],
            "tick 乘 2、音高与力度原样、时值取 end-start（同乘 2）"
        );
    }

    /// 判据（T-FIX-2003924）：**导入逐值保留力度**，含两端 **1** 与 **127**。
    #[test]
    fn import_preserves_boundary_velocities_one_and_one_hundred_twenty_seven() {
        let project = yeban_model::samples::filled_project();
        let bytes = smf_with_velocities(&[(60, 1), (64, 127), (67, 64)]);
        let parsed = crate::midi::parse_smf(&bytes).expect("手写 SMF 必须合法");
        assert_eq!(
            parsed
                .notes
                .iter()
                .map(|note| (note.key, note.velocity))
                .collect::<Vec<_>>(),
            vec![(60, 1), (64, 127), (67, 64)],
            "解析层必须逐值读出力度（不得钳位到 1..=127 之外或补默认值）"
        );

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("必须有导入目标");
        let mut velocities: Vec<u8> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some(note.velocity),
                _ => None,
            })
            .collect();
        velocities.sort_unstable();
        assert_eq!(
            velocities,
            vec![1, 64, 127],
            "导入落到模型层的力度必须与文件逐值相同"
        );
    }

    /// `scale_ticks` 的整数比例换算与截断特性。
    #[test]
    fn scale_ticks_proportional_and_truncates() {
        assert_eq!(scale_ticks(0, 480), 0);
        assert_eq!(scale_ticks(480, 480), 960);
        assert_eq!(scale_ticks(240, 480), 480);
        assert_eq!(scale_ticks(960, 960), 960);
        assert_eq!(scale_ticks(1920, 1920), 960);
        assert_eq!(scale_ticks(100, 300), 320); // 100 * 960 / 300 = 320
        assert_eq!(scale_ticks(100, 0), 96_000); // ppq.max(1)
    }

    /// `STORABLE_KINDS` 与 `STORABLE_KIND_KEYS` 的一致性契约。
    #[test]
    fn storable_kinds_consistency() {
        // ⭐ ADR-0015 D2：`ControlChange` 自 6 项起加入可落点集合；
        // ⭐ [ARCH-EXT-002]：`Copyright` 自 7 项起加入（采纳进 `project.author`）；
        // ⭐ ADR-0013 D3：`InstrumentName` / `ProgramName` 自第 9、10 项起加入
        // （拆分新轨可采纳为 `TrackV3::name`）⇒ 共 10 项。
        assert_eq!(STORABLE_KINDS.len(), 11);
        assert_eq!(STORABLE_KIND_KEYS.len(), 11);
        for (kind, &key) in STORABLE_KINDS.iter().zip(STORABLE_KIND_KEYS) {
            assert_eq!(kind.key(), key);
        }
    }

    /// `MidiImportLosses` 的 `is_empty`、`loss_total` 与 `to_json`。
    #[test]
    fn losses_methods_is_empty_loss_total_and_to_json() {
        let empty_losses = MidiImportLosses {
            format: MidiFormat::SingleTrack,
            file_tracks: 1,
            track_partitions_dropped: 0,
            distinct_channels: 1,
            empty_tracks_skipped: 0,
            control_tracks_skipped: 0,
            zero_duration_notes_clamped: 0,
            unmapped_program_changes: 0,
            note_channel_values: MidiLossCount {
                read: 0,
                dropped: 0,
            },
            note_off_velocity_values: MidiLossCount {
                read: 0,
                dropped: 0,
            },
            aux_events: BTreeMap::new(),
            aux_reasons: BTreeMap::new(),
        };
        assert!(empty_losses.is_empty());
        assert_eq!(empty_losses.loss_total(), 0);

        let json = empty_losses.to_json();
        assert!(json.contains(r#""loss_total":0"#));
        assert!(json.contains(r#""format":0"#));
        assert!(json.contains(r#""file_tracks":1"#));

        let non_empty = all_kinds_losses();
        assert!(!non_empty.is_empty());
        assert!(non_empty.loss_total() > 0);
        let json2 = non_empty.to_json();
        assert!(json2.contains(r#""loss_total":"#));
    }

    /// ⭐ `#317` 判据 a（`filled` 形状）：一 tick 一颗音符、一条词 ⇒ **4/4 全部归属**，
    #[test]
    fn lyrics_attach_when_each_tick_has_exactly_one_note_and_one_lyric() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed_with_lyrics(
                960,
                vec![
                    note(60, 100, 0, 480),
                    note(64, 100, 960, 1440),
                    note(67, 100, 1920, 2400),
                    note(72, 100, 2880, 3360),
                ],
                vec![
                    lyric(0, "do"),
                    lyric(960, "re"),
                    lyric(1920, "mi"),
                    lyric(2880, "fa"),
                ],
                0,
                0,
            ),
            &MidiImportOptions::default(),
        )
        .expect("必须有目标");
        assert_eq!(
            plan.lyrics,
            MidiLyricCounts {
                read: 4,
                attached: 4,
                dropped: 0,
                non_utf8: 0,
                empty: 0,
            },
            "4 条候选、4 条唯一归属"
        );
        assert!(plan.lyrics.is_consistent(), "read == attached + dropped");
        assert_eq!(
            syllables(&plan),
            vec![
                (0, Some("do".to_owned())),
                (960, Some("re".to_owned())),
                (1920, Some("mi".to_owned())),
                (2880, Some("fa".to_owned())),
            ],
            "音节必须落到同一 tick 的那颗音符上"
        );
    }

    /// ⭐ `#317` 判据 b（和弦正对照，`#316` 实测的形状）：**同一 tick 4 颗起点音符 ＋
    #[test]
    fn a_chord_with_four_lyrics_attaches_none_and_reports_all_four_as_dropped() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed_with_lyrics(
                960,
                vec![
                    note(64, 100, 960, 1440),
                    note(67, 100, 960, 1440),
                    note(72, 100, 960, 1440),
                    note(76, 100, 960, 1440),
                ],
                vec![
                    lyric(960, "laa"),
                    lyric(960, "re"),
                    lyric(960, "si"),
                    lyric(960, "sol"),
                ],
                0,
                0,
            ),
            &MidiImportOptions::default(),
        )
        .expect("必须有目标");
        assert_eq!(
            plan.lyrics,
            MidiLyricCounts {
                read: 4,
                attached: 0,
                dropped: 4,
                non_utf8: 0,
                empty: 0,
            },
            "和弦 ⇒ 0 归属、4 条 dropped"
        );
        assert!(plan.lyrics.is_consistent(), "read == attached + dropped");
        assert_eq!(
            syllables(&plan)
                .iter()
                .filter(|row| row.1.is_some())
                .count(),
            0,
            "⛔ 猜：4 颗音符一条都不许拿到音节"
        );
    }

    /// ⭐ `#317` 判据 c（单颗带词的和弦）：4 颗起点音符只有 1 条词 ⇒ **也不归属**
    #[test]
    fn one_lyric_on_a_four_note_chord_is_dropped_instead_of_copied() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed_with_lyrics(
                960,
                vec![
                    note(64, 100, 960, 1440),
                    note(67, 100, 960, 1440),
                    note(72, 100, 960, 1440),
                    note(76, 100, 960, 1440),
                ],
                vec![lyric(960, "laa")],
                0,
                0,
            ),
            &MidiImportOptions::default(),
        )
        .expect("必须有目标");
        assert_eq!(
            plan.lyrics,
            MidiLyricCounts {
                read: 1,
                attached: 0,
                dropped: 1,
                non_utf8: 0,
                empty: 0,
            },
            "1 条词 + 4 颗音符 ⇒ 不归属、dropped=1"
        );
        assert_eq!(
            syllables(&plan)
                .iter()
                .filter(|row| row.1.is_some())
                .count(),
            0,
            "⛔ 不许把一颗词复制给四颗音符（零膨胀）"
        );
    }

    /// ⭐ `#317` 语义边界（`#316`）：**只认起点 == tick 的音符、⛔ 不认正在发声的音符**。
    #[test]
    fn a_note_that_only_spans_the_lyric_tick_is_not_its_owner() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed_with_lyrics(
                960,
                vec![note(60, 100, 0, 960)],
                vec![lyric(480, "mid")],
                0,
                0,
            ),
            &MidiImportOptions::default(),
        )
        .expect("必须有目标");
        assert_eq!(plan.lyrics.read, 1);
        assert_eq!(plan.lyrics.attached, 0, "⛔ 正在发声 ≠ 起点");
        assert_eq!(plan.lyrics.dropped, 1);
        assert_eq!(
            syllables(&plan).len(),
            1,
            "夹具 1 个音符 ⇒ 1 条音节行（少于 1 条时下面的断言恒真）"
        );
        assert!(syllables(&plan).iter().all(|row| row.1.is_none()));
    }

    /// ⭐ `#317` 分桶自检：`read == attached + dropped` 恒成立；空／非 UTF-8 的计数
    #[test]
    fn the_lyric_buckets_are_disjoint_and_read_equals_attached_plus_dropped() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed_with_lyrics(
                960,
                vec![note(60, 100, 0, 480), note(64, 100, 960, 1440)],
                vec![lyric(0, "do"), lyric(960, "re"), lyric(960, "sol")],
                2,
                1,
            ),
            &MidiImportOptions::default(),
        )
        .expect("必须有目标");
        assert_eq!(
            plan.lyrics,
            MidiLyricCounts {
                read: 3,
                attached: 1,
                dropped: 2,
                non_utf8: 2,
                empty: 1,
            }
        );
        assert!(plan.lyrics.is_consistent(), "read == attached + dropped");
        assert_eq!(
            plan.lyrics.read,
            plan.lyrics.attached + plan.lyrics.dropped,
            "恒等式必须逐字成立"
        );
    }

    /// CC 事件夹具（`track` / `channel` 恒 0：ADR-0015 D2 的归属只看**轨道**）。
    fn cc(tick: u64, controller: u8, value: u8) -> crate::midi::ParsedControlChange {
        cc_on(0, tick, controller, value)
    }

    /// 指定通道的 CC 事件（T-FIX-2003178：通道必须参与泳道身份）。
    fn cc_in_channel(
        channel: u8,
        tick: u64,
        controller: u8,
        value: u8,
    ) -> crate::midi::ParsedControlChange {
        crate::midi::ParsedControlChange {
            track: 0,
            channel,
            tick,
            controller,
            value,
        }
    }

    /// 同上，另指定 `MTrk` 序号。
    fn cc_on(
        track: usize,
        tick: u64,
        controller: u8,
        value: u8,
    ) -> crate::midi::ParsedControlChange {
        crate::midi::ParsedControlChange {
            track,
            channel: 0,
            tick,
            controller,
            value,
        }
    }

    /// plan 里的泳道 op 摘成 `(目标, 新泳道, 改动前的泳道)`，保持发出顺序。
    fn lane_ops(
        plan: &MidiImportPlan,
    ) -> Vec<(AutomationTarget, AutomationLane, Option<AutomationLane>)> {
        plan.ops
            .iter()
            .filter_map(|op| match op {
                Op::SetAutomationLane {
                    target,
                    old_lane,
                    new_lane,
                } => Some((*target, new_lane.clone(), old_lane.clone())),
                _ => None,
            })
            .collect()
    }

    /// 泳道点位折成按 tick 升序的 `(tick, value)`（`points` 以身份为键 ⇒ 必须自己排序）。
    fn lane_points(lane: &AutomationLane) -> Vec<(u64, f32)> {
        let mut rows: Vec<(u64, f32)> = lane
            .points
            .values()
            .map(|point| (point.tick, point.value))
            .collect();
        rows.sort_by_key(|row| row.0);
        rows
    }

    /// ⭐ ADR-0015 D2 换算表：期望值是**字面读数**（⛔ 不与公式自比）。
    #[test]
    fn cc7_and_cc10_conversions_match_the_adr_literals() {
        assert_eq!(
            cc7_to_decibels(0),
            -60.0,
            "v = 0 走专用下限（log10(0) 是 -inf）"
        );
        assert_eq!(cc7_to_decibels(127), 0.0, "满格 ⇒ 0 dB");
        assert!(
            (cc7_to_decibels(100) - (-4.152_148_7)).abs() < 1e-3,
            "GM 默认音量 CC 7 = 100 ⇒ 约 -4.152 dB，实得 {}",
            cc7_to_decibels(100)
        );
        assert_eq!(
            cc7_to_decibels(1),
            -60.0,
            "40·log10(1/127) = -84.15 ⇒ 必须被钳到值域下限 -60"
        );
        assert_eq!(cc10_to_pan(0), -1.0, "极左");
        assert_eq!(cc10_to_pan(64), 0.0, "居中不偏");
        assert_eq!(cc10_to_pan(127), 1.0, "极右（右半段宽 63 ⇒ 恰好 1.0）");
        assert_eq!(CC_CHANNEL_VOLUME, 7);
        assert_eq!(CC_PAN, 10);
    }

    /// ⭐ ADR-0015 D2 判据 a（CC 10 ⇒ **新建**声相泳道）：目标轨原本没有 `TrackPan`
    #[test]
    fn a_cc10_event_becomes_a_new_track_pan_lane() {
        let project = yeban_model::samples::filled_project();
        let (dest_track_id, _) =
            destination(&project, &MidiImportOptions::default()).expect("目标轨");
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![cc(0, CC_PAN, 0), cc(480, CC_PAN, 64), cc(960, CC_PAN, 127)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 1, "三个 CC 10 同目标 ⇒ 一条泳道 op");
        let (target, lane, old) = &rows[0];
        assert_eq!(
            *target,
            AutomationTarget::TrackPan {
                track_id: dest_track_id
            },
            "声相必须挂在**导入目标轨**上"
        );
        assert_eq!(*old, None, "目标轨原本没有声相泳道");
        assert_eq!(
            lane_points(lane),
            vec![(0, -1.0), (480, 0.0), (960, 1.0)],
            "960 PPQ ⇒ tick 一比一"
        );
        assert!(
            !lane.is_implicit(),
            "带点的泳道必须不是隐式形状 ⇒ `SetAutomationLane` 的前置条件"
        );
        assert!(lane.read_enabled, "新建泳道默认开启读通");
        assert_eq!(lane.write_mode, AutomationWriteMode::Off);
        assert_eq!(lane.domain, None);
        assert_eq!(
            lane.points
                .values()
                .map(|point| point.curve)
                .collect::<Vec<CurveType>>(),
            vec![CurveType::Linear; 3],
            "导入点一律线性（ADR-0015 D2 不猜曲线形状）"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 3,
                dropped: 0
            },
            "CC 10 有落点 ⇒ 一条不丢"
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::ControlChange),
            "没丢的类别不许编原因"
        );
    }

    /// ⭐ ADR-0015 D2 判据 b（CC 7 ⇒ **并入**作者已有的音量泳道）：`filled_project` 的
    #[test]
    fn a_cc7_event_merges_into_the_authored_volume_lane() {
        let project = yeban_model::samples::filled_project();
        let (dest_track_id, _) =
            destination(&project, &MidiImportOptions::default()).expect("目标轨");
        let target = AutomationTarget::TrackVolume {
            track_id: dest_track_id,
        };
        let authored = project.tracks[&dest_track_id]
            .automation_lanes
            .get(&target)
            .expect("夹具的音量泳道")
            .clone();
        assert_eq!(lane_points(&authored), vec![(0, -6.0), (3840, 0.0)]);

        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![
            cc(0, CC_CHANNEL_VOLUME, 127),
            cc(960, CC_CHANNEL_VOLUME, 100),
        ];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 1);
        let (got_target, lane, old) = &rows[0];
        assert_eq!(*got_target, target);
        assert_eq!(
            old.as_ref(),
            Some(&authored),
            "撤销信息必须是改动前的整条泳道"
        );
        let points = lane_points(lane);
        assert_eq!(
            points.iter().map(|row| row.0).collect::<Vec<u64>>(),
            vec![0, 960, 3840],
            "tick 0 被覆盖、tick 960 新增、作者的 tick 3840 保留"
        );
        assert_eq!(points[0].1, 0.0, "CC 7 = 127 ⇒ 0 dB（顶掉作者的 -6.0）");
        assert!(
            (points[1].1 - (-4.152_148_7)).abs() < 1e-3,
            "CC 7 = 100 ⇒ 约 -4.152 dB，实得 {}",
            points[1].1
        );
        assert_eq!(points[2].1, 0.0, "作者原点一个字没动");
        assert_eq!(
            lane.points
                .values()
                .filter(|point| point.tick == 3840)
                .map(|point| point.curve)
                .collect::<Vec<CurveType>>(),
            vec![CurveType::SCurve],
            "未被覆盖的作者点连曲线形状一起留下"
        );
        assert_eq!(lane.write_mode, authored.write_mode, "泳道级字段沿用作者的");
        assert_eq!(lane.domain, authored.domain);
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 0
            }
        );

        let mut doc = project.clone();
        for op in plan
            .ops
            .iter()
            .filter(|op| matches!(op, Op::SetAutomationLane { .. }))
        {
            op.apply(&mut doc).expect("模型必须接受本次导入的泳道 op");
        }
        assert_eq!(
            lane_points(
                doc.tracks[&dest_track_id]
                    .automation_lanes
                    .get(&target)
                    .expect("落地后的泳道")
            )
            .iter()
            .map(|row| row.0)
            .collect::<Vec<u64>>(),
            vec![0, 960, 3840],
            "落进文档的点位与规划一致"
        );
    }

    /// ⭐ ADR-0015 D2 判据 c（同 tick 后到者覆盖）：同一 tick 两条 CC 10 ⇒ 只留**文件序**
    #[test]
    fn a_later_control_change_on_the_same_tick_overrides_the_earlier_one() {
        let project = yeban_model::samples::filled_project();
        let (dest_track_id, _) =
            destination(&project, &MidiImportOptions::default()).expect("目标轨");
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![cc(0, CC_PAN, 0), cc(0, CC_PAN, 127)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 1, "同目标同 tick ⇒ 一条泳道里的一个点");
        assert_eq!(
            rows[0].0,
            AutomationTarget::TrackPan {
                track_id: dest_track_id
            },
            "覆盖发生在同一条目标轨声相泳道上"
        );
        assert_eq!(lane_points(&rows[0].1), vec![(0, 1.0)], "后到的 127 生效");
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 0
            },
            "被覆盖的那条也算**落点了**（守恒式数的是事件，不是点）"
        );
    }

    /// T-FIX-2003178：同一控制器号在两个通道上必须是**两条**泳道。
    #[test]
    fn the_same_controller_on_distinct_channels_gets_distinct_lanes() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![cc_in_channel(0, 0, 1, 50), cc_in_channel(1, 480, 1, 90)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(
            rows.len(),
            2,
            "同号 CC 在两个通道上不能被折成一条泳道: {rows:?}"
        );
        for (target, lane, _) in &rows {
            let AutomationTarget::MidiCc { channel, .. } = *target else {
                panic!("CC 1 必须落在 MidiCc 目标上，实得 {target:?}");
            };
            let channel = channel.expect("新导入的 CC 必须带通道");
            assert!(channel <= 1);
            assert_eq!(
                lane.points.len(),
                1,
                "每个通道的泳道只应保留本通道的那一个点"
            );
        }
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 0
            }
        );
    }

    /// ⭐ ADR-0015 D4 判据 d（其余控制器进 `MidiCc` 泳道）：CC 1（调制）与 CC 64
    #[test]
    fn other_control_changes_land_in_midi_cc_lanes() {
        let project = yeban_model::samples::filled_project();
        let (dest_track_id, _) =
            destination(&project, &MidiImportOptions::default()).expect("目标轨");
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![cc(0, 1, 50), cc(480, 64, 127)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 2, "两个控制器号 ⇒ 两条泳道 op");
        let mut by_controller: Vec<(u8, Vec<(u64, f32)>)> = rows
            .iter()
            .map(|(target, lane, _)| {
                let AutomationTarget::MidiCc {
                    track_id,
                    controller,
                    channel,
                } = *target
                else {
                    panic!("CC 1 / CC 64 必须落在 MidiCc 目标上，实得 {target:?}");
                };
                assert_eq!(track_id, dest_track_id, "泳道挂在导入目标轨上");
                assert_eq!(channel, Some(0), "夹具的 CC 都在 0 通道");
                (controller, lane_points(lane))
            })
            .collect();
        by_controller.sort_by_key(|row| row.0);
        assert_eq!(
            by_controller,
            vec![(1, vec![(0, 50.0)]), (64, vec![(480, 127.0)])],
            "原始 7 位值原样进泳道（⛔ 不换算、不归一化）"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 0
            },
            "read == attached + dropped（attached = 2）"
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::ControlChange),
            "没丢的类别不许编原因"
        );

        let mut doc = project.clone();
        for op in plan
            .ops
            .iter()
            .filter(|op| matches!(op, Op::SetAutomationLane { .. }))
        {
            op.apply(&mut doc).expect("模型必须接受本次导入的泳道 op");
        }
        for controller in [1u8, 64u8] {
            assert!(
                doc.tracks[&dest_track_id].automation_lanes.contains_key(
                    &AutomationTarget::MidiCc {
                        track_id: dest_track_id,
                        controller,
                        channel: Some(0),
                    }
                ),
                "CC {controller} 泳道落进文档"
            );
        }
    }

    /// ⭐ ADR-0015 D4 判据 d2（混合）：CC 7、CC 1、CC 64 同批导入 ⇒ 三条泳道 op
    #[test]
    fn mixed_control_changes_land_in_their_own_lanes() {
        let project = yeban_model::samples::filled_project();
        let (dest_track_id, _) =
            destination(&project, &MidiImportOptions::default()).expect("目标轨");
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![cc(0, CC_CHANNEL_VOLUME, 127), cc(0, 1, 50), cc(0, 64, 127)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 3, "三个控制器号 ⇒ 三条泳道 op");
        let targets: Vec<AutomationTarget> = rows.iter().map(|row| row.0).collect();
        assert!(
            targets.contains(&AutomationTarget::TrackVolume {
                track_id: dest_track_id
            }),
            "CC 7 仍走音量泳道：{targets:?}"
        );
        assert!(
            targets.contains(&AutomationTarget::MidiCc {
                track_id: dest_track_id,
                controller: 1,
                channel: Some(0),
            }),
            "CC 1 走 MidiCc 泳道：{targets:?}"
        );
        assert!(
            targets.contains(&AutomationTarget::MidiCc {
                track_id: dest_track_id,
                controller: 64,
                channel: Some(0),
            }),
            "CC 64 走 MidiCc 泳道：{targets:?}"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 3,
                dropped: 0
            }
        );
    }

    /// ⭐ ADR-0015 D4 判据 d3（拆分归属）：`split_tracks = true` 时第二条 `MTrk` 的
    #[test]
    fn a_cc64_on_a_split_track_lands_on_the_new_tracks_midi_cc_lane() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(
            960,
            vec![
                note(60, 100, 0, 960),
                ParsedNote {
                    track: 1,
                    ..note(64, 100, 0, 960)
                },
            ],
        );
        parsed.control_changes = vec![cc_on(1, 0, 64, 127), cc_on(1, 960, 64, 0)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 1);
        let (target, lane, old) = &rows[0];
        assert_eq!(*old, None, "新建出来的音轨不可能带泳道");
        let AutomationTarget::MidiCc {
            track_id,
            controller,
            channel,
        } = *target
        else {
            panic!("CC 64 必须落在 MidiCc 目标上，实得 {target:?}");
        };
        assert_eq!(controller, 64);
        assert_eq!(channel, Some(0), "夹具的 CC 在 0 通道");
        assert_ne!(
            track_id,
            destination(&project, &MidiImportOptions::default())
                .expect("目标轨")
                .0,
            "第二条 `MTrk` 的 CC 64 不许并进首轨的泳道"
        );
        assert_eq!(
            lane_points(lane),
            vec![(0, 127.0), (960, 0.0)],
            "踏板按下/抬起原样进泳道"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 0
            }
        );
    }

    /// CC 64 在通道 2 上导入 ⇒ 落进 `MidiCc{64, channel:Some(2)}` 泳道
    #[test]
    fn a_cc64_on_channel_two_lands_on_a_channel_specific_midi_cc_lane() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960)]);
        parsed.control_changes = vec![cc_in_channel(2, 0, 64, 127), cc_in_channel(2, 960, 64, 0)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 1);
        let (target, lane, _) = &rows[0];
        let AutomationTarget::MidiCc {
            controller,
            channel,
            ..
        } = *target
        else {
            panic!("CC 64 必须落在 MidiCc 目标上，实得 {target:?}");
        };
        assert_eq!(controller, 64);
        assert_eq!(channel, Some(2), "夹具的 CC 在 2 通道");
        assert_eq!(
            lane_points(lane),
            vec![(0, 127.0), (960, 0.0)],
            "踏板按下/抬起原样进泳道"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 0
            }
        );
    }

    /// ⭐ ADR-0015 D2 判据 e（拆分归属）：`split_tracks = true` 时第二条 `MTrk` 的 CC
    #[test]
    fn a_cc_on_a_split_track_lands_on_the_new_tracks_lane() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(
            960,
            vec![
                note(60, 100, 0, 960),
                ParsedNote {
                    track: 1,
                    ..note(64, 100, 0, 960)
                },
            ],
        );
        parsed.control_changes = vec![cc_on(1, 0, CC_PAN, 0)];
        let read = parsed.control_changes.len();
        let parsed = recording(parsed, MidiAuxEventKind::ControlChange, read);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");

        let rows = lane_ops(&plan);
        assert_eq!(rows.len(), 1);
        let (target, _, old) = &rows[0];
        assert_eq!(*old, None, "新建出来的音轨不可能带泳道");
        let AutomationTarget::TrackPan { track_id } = *target else {
            panic!("CC 10 必须落在声相目标上，实得 {target:?}");
        };
        assert_ne!(
            track_id,
            destination(&project, &MidiImportOptions::default())
                .expect("目标轨")
                .0,
            "第二条 `MTrk` 的 CC 不许并进首轨的泳道"
        );

        let add_index = plan
            .ops
            .iter()
            .rposition(|op| matches!(op, Op::AddTrack { track , .. } if track.id == track_id))
            .expect("拆分必须先建轨");
        let lane_index = plan
            .ops
            .iter()
            .rposition(|op| matches!(op, Op::SetAutomationLane { .. }))
            .expect("必须有泳道 op");
        assert!(lane_index > add_index, "泳道 op 必须排在 `AddTrack` 之后");

        let mut doc = project.clone();
        for op in plan.ops.iter().take(lane_index + 1) {
            op.apply(&mut doc)
                .expect("建轨 → 落泳道 的整条前缀必须可应用");
        }
        assert!(
            doc.tracks[&track_id].automation_lanes.contains_key(target),
            "新建音轨在文档里确实拿到了这条泳道"
        );
    }

    /// 一条首轨首通道的弯音事件夹具（ADR-0014 D2 判据专用）。
    fn bend(tick: u64, cents: i16) -> crate::midi::ParsedPitchBend {
        crate::midi::ParsedPitchBend {
            track: 0,
            channel: 0,
            tick,
            cents,
        }
    }

    /// 把 `AddNote` 折成 `(起始 tick, 弯音曲线)` 并按起点排序。
    fn bend_curves(plan: &MidiImportPlan) -> Vec<(u64, Vec<(u64, i16)>)> {
        let mut rows: Vec<(u64, Vec<(u64, i16)>)> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some((note.start_tick, note.pitch_bend_curve.clone())),
                _ => None,
            })
            .collect();
        rows.sort_by_key(|row| row.0);
        rows
    }

    /// ⭐ ADR-0014 D2 判据 a（单音归属）：同轨同通道**不重叠**的音符序列，每条弯音
    #[test]
    fn a_pitch_bend_over_a_unique_sounding_note_attaches_with_note_local_ticks() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(480, vec![note(60, 100, 0, 480), note(64, 100, 480, 960)]);
        parsed.pitch_bends = vec![
            bend(0, 120),    // 第一颗：rel 0*2 = 0
            bend(120, 200),  // 第一颗：rel (240-0) = 240
            bend(480, 800),  // 第二颗起点（第一颗 end=480 **不含**）：rel 0
            bend(720, -400), // 第二颗：rel (1440-960) = 480
        ];
        let bends = parsed.pitch_bends.len();
        let parsed = recording(parsed, MidiAuxEventKind::PitchBend, bends);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("必须有目标");
        assert_eq!(
            bend_curves(&plan),
            vec![
                (0, vec![(0, 120), (240, 200)]),
                (960, vec![(0, 800), (480, -400)]),
            ],
            "弯音必须挂到唯一发声的那颗音符上，坐标是音符局部 tick"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::PitchBend],
            MidiLossCount {
                read: 4,
                dropped: 0,
            },
            "全部归属 ⇒ 一条不丢"
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::PitchBend),
            "没丢的类别不许编原因"
        );
    }

    /// ⭐ ADR-0014 D2 判据 b（空档不归属）：弯音 tick 不在任何发声区间 ⇒ 不归属，
    #[test]
    fn a_pitch_bend_in_a_gap_between_notes_is_dropped() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(960, vec![note(60, 100, 0, 480)]);
        parsed.pitch_bends = vec![bend(600, 50)]; // 600 在第一颗 end=480 之后
        let bends = parsed.pitch_bends.len();
        let parsed = recording(parsed, MidiAuxEventKind::PitchBend, bends);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("必须有目标");
        assert_eq!(
            bend_curves(&plan),
            vec![(0, Vec::new())],
            "空档弯音不许挂到任何音符上"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::PitchBend],
            MidiLossCount {
                read: 1,
                dropped: 1,
            },
            "read == attached + dropped（attached = 0）"
        );
        assert_eq!(
            plan.losses.aux_reasons[&MidiAuxEventKind::PitchBend],
            static_loss_reason(MidiAuxEventKind::PitchBend),
        );
    }

    /// ⭐ ADR-0014 D2 判据 c（复音不归属）：同通道同时发声 **2** 颗 ⇒ 弯音命中多颗
    #[test]
    fn a_pitch_bend_over_several_sounding_notes_is_dropped_not_copied() {
        let project = yeban_model::samples::filled_project();
        let mut parsed = parsed(960, vec![note(60, 100, 0, 960), note(64, 100, 240, 720)]);
        parsed.pitch_bends = vec![bend(480, 100)]; // 两颗音符都在发声
        let bends = parsed.pitch_bends.len();
        let parsed = recording(parsed, MidiAuxEventKind::PitchBend, bends);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("必须有目标");
        assert_eq!(
            bend_curves(&plan),
            vec![(0, Vec::new()), (240, Vec::new())],
            "复音弯音一条都不许挂"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::PitchBend],
            MidiLossCount {
                read: 1,
                dropped: 1,
            },
            "read == attached + dropped（attached = 0）"
        );
    }

    /// ⭐ `#342`：报告把**每一类** aux 事件成对报出（read/dropped），有落点的四类
    #[test]
    fn the_loss_report_pairs_read_and_dropped_for_every_aux_kind() {
        let project = content_free_project();
        let mut parsed = parsed(
            960,
            vec![
                ParsedNote {
                    track: 0,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 480,
                },
                ParsedNote {
                    track: 0,
                    channel: 1,
                    key: 48,
                    velocity: 110,
                    start_tick: 0,
                    end_tick: 960,
                },
            ],
        );
        parsed.format = MidiFormat::Parallel;
        parsed.tracks = 3;
        for (kind, count) in [
            (MidiAuxEventKind::Tempo, 2),
            (MidiAuxEventKind::TimeSignature, 1),
            (MidiAuxEventKind::TrackName, 2),
            (MidiAuxEventKind::Marker, 2),
            (MidiAuxEventKind::ControlChange, 1),
            (MidiAuxEventKind::PitchBend, 1),
            (MidiAuxEventKind::UnknownMeta, 1),
        ] {
            parsed = recording(parsed, kind, count);
        }
        parsed.tempos = vec![
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: Some(500_000),
                numerator: Some(3),
                denominator_pow2: Some(2),
            },
            MidiTempo {
                tick: 480,
                microseconds_per_quarter: Some(400_000),
                numerator: None,
                denominator_pow2: None,
            },
        ];
        parsed.track_names = vec![
            track_name(0, 0, Some("Lead")),
            track_name(1, 0, Some("Bass")),
        ];
        parsed.markers = vec![marker(0, Some("Intro")), marker(960, None)];
        parsed.end_tick = 1440;

        // adopt_track_name: 本用例核的是采纳路径的 losses 配对（新建轨语义）。
        let plan = plan_midi_import(
            &project,
            &parsed,
            &MidiImportOptions {
                adopt_track_name: true,
                ..Default::default()
            },
        )
        .expect("必须有目标");
        let losses = &plan.losses;
        assert_eq!(losses.format, MidiFormat::Parallel);
        assert_eq!(losses.file_tracks, 3);
        assert_eq!(
            losses.track_partitions_dropped, 0,
            "多轨拆分开启时，没有未拆分的音轨分区 ⇒ 0 个分区丢失"
        );
        let plan_no_split = plan_midi_import(
            &project,
            &parsed,
            &MidiImportOptions {
                split_tracks: false,
                ..Default::default()
            },
        )
        .expect("必须有目标");
        assert_eq!(
            plan_no_split.losses.track_partitions_dropped, 2,
            "多轨拆分关闭时，3 条 MTrk 进 1 个目标 ⇒ 2 个分区丢失"
        );
        assert_eq!(losses.distinct_channels, 2, "音符里出现过 {{0,1}} 两个通道");
        assert_eq!(
            losses.note_channel_values,
            MidiLossCount {
                read: 2,
                dropped: 0,
            },
            "每颗音符一个通道值，已保存在 MidiNote.channel ⇒ dropped 为 0"
        );
        assert_eq!(
            losses.note_off_velocity_values,
            MidiLossCount {
                read: 0,
                dropped: 0,
            },
            "合成 fixture 的释放力度为 0，不再凭空捏造全丢"
        );
        assert_eq!(
            losses.aux_events.len(),
            MidiAuxEventKind::COUNT,
            "25 类一个不缺（即使 read=0 也在表里）"
        );

        assert_eq!(
            losses.aux_events[&MidiAuxEventKind::Tempo],
            MidiLossCount {
                read: 2,
                dropped: 0,
            },
            "tempo map（120→150）如实落地"
        );
        assert!(
            !losses.aux_reasons.contains_key(&MidiAuxEventKind::Tempo),
            "落地的类别不许编一条丢失原因"
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint {
                    tick: 480,
                    new_bpm: Some(bpm),
                    ..
                } if (*bpm - 150.0).abs() < 1e-4
            )),
            "tick 480 的 150 BPM 发射了 SetTempoPoint: {:?}",
            plan.ops
        );
        assert_eq!(
            losses.aux_events[&MidiAuxEventKind::TimeSignature],
            MidiLossCount {
                read: 1,
                dropped: 0,
            },
            "唯一条 3/4 @0 ⇒ 落进 project.time_signature"
        );
        assert!(
            !losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::TimeSignature),
            "落地的类别不许编一条丢失原因"
        );
        assert_eq!(
            losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 2,
                dropped: 1,
            },
            "首轨 Lead 落地；第二轨 Bass 不能同时落进一个 TrackV3::name"
        );
        assert!(
            losses.aux_reasons[&MidiAuxEventKind::TrackName].contains("Bass")
                && losses.aux_reasons[&MidiAuxEventKind::TrackName].contains("other tracks"),
            "轨名原因必须点名被丢的第二轨名"
        );
        assert_eq!(
            losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 2,
                dropped: 1,
            },
            "1 条 marker 落成段落，非 UTF-8 那条落不下"
        );
        assert!(
            losses.aux_reasons[&MidiAuxEventKind::Marker].contains("not valid UTF-8"),
            "marker 原因必须精确到「非 UTF-8」: {:?}",
            losses.aux_reasons[&MidiAuxEventKind::Marker]
        );

        for kind in [
            MidiAuxEventKind::ControlChange,
            MidiAuxEventKind::PitchBend,
            MidiAuxEventKind::UnknownMeta,
        ] {
            assert_eq!(
                losses.aux_events[&kind],
                MidiLossCount {
                    read: 1,
                    dropped: 1,
                },
                "{} 今天全损",
                kind.key()
            );
            assert_eq!(
                losses.aux_reasons[&kind],
                static_loss_reason(kind),
                "无落点的类别必须有原因（键 = {}）",
                kind.key()
            );
        }
        assert!(losses.is_consistent());
        assert!(
            losses.is_total_loss(),
            "无落点的类别必须仍全损（有落点的四类不参与这条判据）"
        );
        assert_eq!(losses.read_events(), 10, "夹具里真的 10 条 aux 事件");
        assert_eq!(
            losses.dropped_events(),
            1 + 1 + 3,
            "落地的是首轨名 (1)、tempo map (2) 与 3/4 (1)；丢的是第二轨名 (1)、marker (1) 与无落点三类 (3)"
        );

        let sections: Vec<(&str, u64, u64)> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::SetSection { new_section, .. } => Some((
                    new_section.name.as_str(),
                    new_section.start_tick,
                    new_section.end_tick,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            sections,
            vec![("Intro", 0_u64, 960_u64)],
            "只有 Intro 落成段落；非 UTF-8 的 marker 在 960 结束前一段"
        );
        assert!(plan.ops.iter().any(|op| matches!(
            op,
            Op::SetTimeSignature {
                new_time_signature: TimeSignature {
                    numerator: 3,
                    denominator: 4
                },
                ..
            }
        )));
        assert_eq!(plan.notes, 2);
        let note_channels: Vec<Option<u8>> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some(note.channel),
                _ => None,
            })
            .collect();
        assert_eq!(note_channels, vec![Some(0), Some(1)], "音符通道被如实保留");
        assert_eq!(plan.lyrics, MidiLyricCounts::default());
    }

    /// ⭐ `#320`：歌词五字段只有一个 `Display`（CLI 与 GUI 回执共用）。
    #[test]
    fn lyric_counts_print_the_five_fields_once() {
        let counts = MidiLyricCounts {
            read: 2,
            attached: 1,
            dropped: 1,
            non_utf8: 0,
            empty: 0,
        };
        assert_eq!(
            counts.to_string(),
            "lyrics=2 attached=1 dropped=1 non-utf8=0 empty=0"
        );
        assert_eq!(
            MidiLyricCounts::default().to_string(),
            "lyrics=0 attached=0 dropped=0 non-utf8=0 empty=0"
        );
    }

    /// 造一份"25 类 / 30 条"的损失表（与 316 B 夹具同形），只测可见摘要文本。
    pub fn all_kinds_losses() -> MidiImportLosses {
        let mut aux_events = BTreeMap::new();
        for (index, kind) in MidiAuxEventKind::ALL.iter().copied().enumerate() {
            let read = if index == 0 { 6 } else { 1 };
            aux_events.insert(
                kind,
                MidiLossCount {
                    read,
                    dropped: read,
                },
            );
        }
        MidiImportLosses {
            format: MidiFormat::Parallel,
            file_tracks: 3,
            track_partitions_dropped: 2,
            distinct_channels: 2,
            empty_tracks_skipped: 0,
            control_tracks_skipped: 0,
            zero_duration_notes_clamped: 0,
            unmapped_program_changes: 0,
            note_channel_values: MidiLossCount {
                read: 5,
                dropped: 5,
            },
            note_off_velocity_values: MidiLossCount {
                read: 5,
                dropped: 5,
            },
            aux_events,
            aux_reasons: BTreeMap::new(),
        }
    }

    /// ⭐ `#320`：可见摘要保**既有六项语义**（导入丢失 / 类数 / 事件数 / 歌词未归属 /
    #[test]
    fn the_visible_loss_summary_keeps_the_six_items_and_adds_nonzero_lyric_losses() {
        let losses = all_kinds_losses();
        assert_eq!(
            losses.loss_summary(MidiLyricCounts {
                read: 2,
                attached: 1,
                dropped: 1,
                non_utf8: 0,
                empty: 0,
            }),
            "⚠ 导入丢失：25 类/30 条；歌词未归属 1；通道/力度5/5",
            "316 B 夹具的可见摘要（`spare=7` 那一版）"
        );
        assert_eq!(
            losses.loss_summary(MidiLyricCounts {
                read: 3,
                attached: 2,
                dropped: 1,
                non_utf8: 1,
                empty: 2,
            }),
            "⚠ 导入丢失：25 类/30 条；歌词未归属1/非UTF8 1/空2",
            "非 UTF-8 / 空桶 > 0 时必须逐桶说出来（通道/力度留在 loss_detail）"
        );
        assert_eq!(
            losses.loss_summary(MidiLyricCounts {
                read: 2,
                attached: 2,
                dropped: 0,
                non_utf8: 0,
                empty: 0,
            }),
            "⚠ 导入丢失：25 类 / 30 条；通道值 5、释放力度 5",
            "无歌词丢失 ⇒ 旧文本逐字不变"
        );

        let no_aux = MidiImportLosses {
            format: MidiFormat::SingleTrack,
            file_tracks: 1,
            track_partitions_dropped: 0,
            distinct_channels: 1,
            empty_tracks_skipped: 0,
            control_tracks_skipped: 0,
            zero_duration_notes_clamped: 0,
            unmapped_program_changes: 0,
            note_channel_values: MidiLossCount {
                read: 5,
                dropped: 5,
            },
            note_off_velocity_values: MidiLossCount {
                read: 5,
                dropped: 5,
            },
            aux_events: BTreeMap::new(),
            aux_reasons: BTreeMap::new(),
        };
        assert_eq!(
            no_aux.loss_summary(MidiLyricCounts {
                read: 2,
                attached: 1,
                dropped: 1,
                non_utf8: 0,
                empty: 0,
            }),
            "⚠ 导入丢失：歌词未归属 1；通道/力度5/5"
        );
        assert_eq!(
            no_aux.loss_summary(MidiLyricCounts {
                read: 2,
                attached: 2,
                dropped: 0,
                non_utf8: 0,
                empty: 0,
            }),
            "⚠ 导入丢失：通道值 5、释放力度 5"
        );
    }

    #[test]
    fn loss_summary_is_empty_on_zero_loss_and_names_small_class_sets() {
        let empty_lyrics = MidiLyricCounts {
            read: 0,
            attached: 0,
            dropped: 0,
            non_utf8: 0,
            empty: 0,
        };
        let mut clean = MidiImportLosses {
            format: MidiFormat::Parallel,
            file_tracks: 2,
            track_partitions_dropped: 0,
            distinct_channels: 1,
            empty_tracks_skipped: 0,
            control_tracks_skipped: 0,
            zero_duration_notes_clamped: 0,
            unmapped_program_changes: 0,
            note_channel_values: MidiLossCount {
                read: 2,
                dropped: 0,
            },
            note_off_velocity_values: MidiLossCount {
                read: 0,
                dropped: 0,
            },
            aux_events: BTreeMap::new(),
            aux_reasons: BTreeMap::new(),
        };
        assert_eq!(
            clean.loss_summary(empty_lyrics),
            "",
            "零丢失不应显示任何「导入丢失」告警"
        );
        clean.aux_events.insert(
            MidiAuxEventKind::ProgramChange,
            MidiLossCount {
                read: 2,
                dropped: 2,
            },
        );
        clean.aux_events.insert(
            MidiAuxEventKind::Text,
            MidiLossCount {
                read: 1,
                dropped: 1,
            },
        );
        assert_eq!(
            clean.loss_summary(empty_lyrics),
            "⚠ 导入丢失：2 类 / 3 条（program-change×2、text×1）",
            "少量类别必须点名丢失项，且不夹带零损失的通道/力度"
        );
    }

    /// 判据 b（拒绝空导入）：文件里没有音符 ⇒ `Empty`，⛔ 不发出空提交。
    #[test]
    fn an_empty_file_is_refused_instead_of_committing_nothing() {
        let project = yeban_model::samples::filled_project();
        let error = plan_midi_import(
            &project,
            &parsed(960, Vec::new()),
            &MidiImportOptions::default(),
        )
        .expect_err("空文件必须被拒绝");
        assert!(
            matches!(error, MidiImportError::Empty(_)),
            "实际: {error:?}"
        );
    }

    /// 判据（T-FIX-355 改写）：缺省目标是**第一条带 MIDI 片段的非 master 音轨**上
    #[test]
    fn destination_skips_audio_placements_and_never_targets_them() {
        let project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;
        let first_track = *project
            .tracks
            .keys()
            .find(|id| **id != master)
            .expect("演示工程有非 master 音轨");
        let first_midi = project.tracks[&first_track]
            .clips
            .values()
            .find(|placement| is_midi_clip(&project, placement.clip_id))
            .map(|placement| placement.clip_id)
            .expect("演示工程首轨有 MIDI 摆放");
        assert_eq!(
            destination(&project, &MidiImportOptions::default()).expect("缺省目标"),
            (first_track, first_midi)
        );

        let audio_clip = project
            .clip_pool
            .values()
            .find_map(|entry| {
                matches!(&entry.content, ClipContent::Audio { .. }).then_some(entry.id)
            })
            .expect("演示工程有音频片段");
        let mut swapped = project.clone();
        let first = swapped.tracks.get_mut(&first_track).expect("首轨");
        first.clips.clear();
        let placement_id = EntityId::new();
        first.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id: audio_clip,
                ..ClipPlacement::default()
            },
        );
        let resolved = destination(&swapped, &MidiImportOptions::default());
        match resolved {
            Ok((track, clip)) => {
                assert_ne!(track, first_track, "首轨只剩音频摆放，不能仍被选为目标");
                assert!(
                    is_midi_clip(&swapped, clip),
                    "缺省目标必须是 MIDI 片段，实际拿到 {clip:?}"
                );
            }
            Err(MidiImportError::NoDestination(_)) => {}
            Err(other) => panic!("不应出现的错误变体: {other:?}"),
        }

        let explicit_audio = MidiImportOptions {
            track_id: Some(first_track),
            clip_id: Some(audio_clip),
            ..Default::default()
        };
        match destination(&swapped, &explicit_audio) {
            Err(MidiImportError::NoDestination(message)) => {
                assert!(
                    message.contains("不是 MIDI 片段"),
                    "拒绝文案须点名「不是 MIDI 片段」，实际: {message}"
                );
            }
            other => panic!("显式音频片段必须被拒绝，实际: {other:?}"),
        }
    }

    /// 判据 (`[ARCH-EXT-002]`)：显式 `trackId` / `clipId` 优先；缺少目标时错误**点名**缺什么。
    #[test]
    fn destination_honours_explicit_ids_and_names_what_is_missing() {
        let project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;

        let (second_track, second_clip) = project
            .tracks
            .iter()
            .filter(|(id, _)| **id != master)
            .find_map(|(id, track)| {
                track
                    .clips
                    .values()
                    .find(|placement| is_midi_clip(&project, placement.clip_id))
                    .map(|placement| (*id, placement.clip_id))
            })
            .expect("演示工程有带 MIDI 摆放的非 master 音轨");
        assert_eq!(
            destination(
                &project,
                &MidiImportOptions {
                    track_id: Some(second_track),
                    clip_id: Some(second_clip),
                    ..MidiImportOptions::default()
                },
            )
            .expect("显式目标"),
            (second_track, second_clip)
        );

        let mut master_only = project.clone();
        master_only.tracks.retain(|id, _| *id == master);
        let error = destination(&master_only, &MidiImportOptions::default())
            .expect_err("只有 master 必须报错");
        assert!(
            matches!(&error, MidiImportError::NoDestination(reason) if reason.contains("没有带 MIDI 片段的音轨")),
            "实际: {error:?}"
        );

        let mut without_placements = project.clone();
        for track in without_placements.tracks.values_mut() {
            track.clips.clear();
        }
        let error = destination(&without_placements, &MidiImportOptions::default())
            .expect_err("没有摆放必须报错");
        assert!(
            matches!(&error, MidiImportError::NoDestination(reason) if reason.contains("没有 MIDI 片段") || reason.contains("没有带 MIDI 片段的音轨")),
            "实际: {error:?}"
        );

        let missing = EntityId::new();
        let error = destination(
            &project,
            &MidiImportOptions {
                track_id: Some(missing),
                ..MidiImportOptions::default()
            },
        )
        .expect_err("不存在的音轨必须报错");
        assert!(
            matches!(&error, MidiImportError::NoDestination(reason) if reason.contains("不在工程里")),
            "实际: {error:?}"
        );
    }

    /// 判据（T-FIX-405）：显式点名池里已有、但全工程尚未摆放的 **MIDI** 片段 ⇒ 接受。
    #[test]
    fn destination_accepts_unplaced_midi_clip_but_rejects_others() {
        let project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != master)
            .expect("演示工程有非 master 音轨");

        let fresh = EntityId::new();
        let mut with_fresh = project.clone();
        with_fresh.clip_pool.insert(
            fresh,
            ClipPoolEntry {
                id: fresh,
                name: "fresh".to_owned(),
                content: ClipContent::Midi {
                    notes: BTreeMap::new(),
                },
            },
        );
        assert_eq!(
            destination(
                &with_fresh,
                &MidiImportOptions {
                    track_id: Some(track_id),
                    clip_id: Some(fresh),
                    ..MidiImportOptions::default()
                },
            )
            .expect("未摆放的新 MIDI 片段必须被接受"),
            (track_id, fresh)
        );

        let other_track = *project
            .tracks
            .keys()
            .find(|id| **id != master && **id != track_id)
            .expect("演示工程至少两条非 master 音轨");
        let mut cross = with_fresh.clone();
        let placement_id = EntityId::new();
        cross
            .tracks
            .get_mut(&other_track)
            .expect("别轨")
            .clips
            .insert(
                placement_id,
                ClipPlacement {
                    id: placement_id,
                    clip_id: fresh,
                    ..ClipPlacement::default()
                },
            );
        let error = destination(
            &cross,
            &MidiImportOptions {
                track_id: Some(track_id),
                clip_id: Some(fresh),
                ..MidiImportOptions::default()
            },
        )
        .expect_err("摆在别轨的片段必须被拒绝");
        assert!(
            matches!(&error, MidiImportError::NoDestination(reason) if reason.contains("不是音轨")),
            "实际: {error:?}"
        );

        let missing = EntityId::new();
        let error = destination(
            &project,
            &MidiImportOptions {
                track_id: Some(track_id),
                clip_id: Some(missing),
                ..MidiImportOptions::default()
            },
        )
        .expect_err("不在池里的片段必须被拒绝");
        assert!(
            matches!(&error, MidiImportError::NoDestination(reason) if reason.contains("不是音轨")),
            "实际: {error:?}"
        );

        let audio_clip = project
            .clip_pool
            .values()
            .find_map(|entry| {
                matches!(&entry.content, ClipContent::Audio { .. }).then_some(entry.id)
            })
            .expect("演示工程有音频片段");
        let mut audio_unplaced = project.clone();
        for track in audio_unplaced.tracks.values_mut() {
            track
                .clips
                .retain(|_, placement| placement.clip_id != audio_clip);
        }
        let error = destination(
            &audio_unplaced,
            &MidiImportOptions {
                track_id: Some(track_id),
                clip_id: Some(audio_clip),
                ..MidiImportOptions::default()
            },
        )
        .expect_err("未摆放的音频片段必须被拒绝");
        assert!(
            matches!(&error, MidiImportError::NoDestination(reason) if reason.contains("不是 MIDI 片段")),
            "实际: {error:?}"
        );
    }

    /// T-FIX-924：同一轨同一控制器出现多个 MIDI 通道时，内部泳道没有通道字段；
    #[test]
    fn same_controller_on_two_channels_is_reported_as_channel_loss() {
        let mut parsed = parsed(
            960,
            vec![ParsedNote {
                track: 0,
                channel: 9,
                key: 60,
                velocity: 100,
                start_tick: 0,
                end_tick: 960,
            }],
        );
        parsed.control_changes = vec![
            ParsedControlChange {
                track: 0,
                channel: 9,
                tick: 0,
                controller: 7,
                value: 100,
            },
            ParsedControlChange {
                track: 0,
                channel: 10,
                tick: 480,
                controller: 7,
                value: 64,
            },
        ];
        parsed = recording(parsed, MidiAuxEventKind::ControlChange, 2);
        let project = yeban_model::samples::filled_project();
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("计划");
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ControlChange],
            MidiLossCount {
                read: 2,
                dropped: 1
            },
            "ch10 的 CC7 被首通道 ch9 顶掉 ⇒ 必须计 1 条通道丢失"
        );
        let lanes = lane_ops(&plan);
        let volume = lanes
            .iter()
            .find(|(target, ..)| matches!(target, AutomationTarget::TrackVolume { .. }))
            .expect("CC7 进音量泳道");
        let old_count = volume.2.as_ref().map_or(0, |lane| lane.points.len());
        assert_eq!(
            volume.1.points.len(),
            old_count,
            "ch9 的 CC7 落在已有 tick 0 上 ⇒ 只覆盖不增点；ch10 的点不写入"
        );
        let at_zero = volume
            .1
            .points
            .values()
            .find(|point| point.tick == 0)
            .expect("tick 0 必须存在");
        assert!(
            (at_zero.value - cc7_to_decibels(100)).abs() < 1e-4,
            "tick 0 必须是首通道 ch9 的 CC7 值，实际 {}",
            at_zero.value
        );
        assert!(
            !volume.1.points.values().any(|point| point.tick == 480),
            "ch10 的 tick 480 点不得落进泳道"
        );
    }
    /// T-FIX-2005387 主判据：单 MTrk、两个通道 ⇒ 按通道拆成两条模型轨；
    #[test]
    fn a_single_mtrk_with_multiple_channels_splits_by_channel() {
        let mut ch0_a = note(60, 100, 0, 480);
        ch0_a.channel = 0;
        let mut ch1 = note(62, 90, 240, 720);
        ch1.channel = 1;
        let mut ch0_b = note(64, 80, 480, 960);
        ch0_b.channel = 0;
        let project = yeban_model::samples::filled_project();
        // adopt_track_name: 首通道改名是新建轨语义，显式 opt-in。
        let plan = plan_midi_import(
            &project,
            &parsed(960, vec![ch0_a, ch1, ch0_b]),
            &MidiImportOptions {
                adopt_track_name: true,
                ..Default::default()
            },
        )
        .expect("单 MTrk 多通道必须能导入");

        let mut added_tracks = plan.ops.iter().filter_map(|op| match op {
            Op::AddTrack { track, .. } => Some(track.name.as_str()),
            _ => None,
        });
        let new_name = added_tracks.next().expect("第二通道必须新建一条轨");
        assert!(
            new_name.contains("Channel 2"),
            "新轨名必须带通道信息: {new_name}"
        );
        assert!(added_tracks.next().is_none(), "两个通道只许多一条轨");

        let dest_rename = plan.ops.iter().find_map(|op| match op {
            Op::SetTrackName { new_name, .. } => Some(new_name.as_str()),
            _ => None,
        });
        assert!(
            dest_rename.is_some_and(|name| name.contains("Channel 1")),
            "首通道目标轨名必须带通道信息: {dest_rename:?}"
        );

        let mut by_channel: BTreeMap<Option<u8>, BTreeSet<EntityId>> = BTreeMap::new();
        let mut clip_owner: BTreeMap<EntityId, EntityId> = BTreeMap::new();
        for op in &plan.ops {
            if let Op::AddClipPlacement {
                track_id,
                placement,
            } = op
            {
                clip_owner.insert(placement.clip_id, *track_id);
            }
        }
        for op in &plan.ops {
            match op {
                Op::AddNote { track_id, note, .. } => {
                    by_channel
                        .entry(note.channel)
                        .or_default()
                        .insert(*track_id);
                }
                Op::AddClip { clip } => {
                    if let ClipContent::Midi { notes } = &clip.content
                        && let Some(&track_id) = clip_owner.get(&clip.id)
                    {
                        for note in notes.values() {
                            by_channel.entry(note.channel).or_default().insert(track_id);
                        }
                    }
                }
                _ => {}
            }
        }
        assert_eq!(
            by_channel[&Some(0)],
            BTreeSet::from([dest_rename_target(&plan)]),
            "通道 0 的两颗音符必须都进目标轨"
        );
        assert_eq!(by_channel[&Some(1)].len(), 1, "通道 1 必须恰进一条新轨");
        assert_ne!(
            by_channel[&Some(1)].first().copied(),
            Some(dest_rename_target(&plan)),
            "通道 0/1 不能落同一条轨"
        );
    }

    fn dest_rename_target(plan: &MidiImportPlan) -> EntityId {
        plan.ops
            .iter()
            .find_map(|op| match op {
                Op::SetTrackName { track_id, .. } => Some(*track_id),
                _ => None,
            })
            .expect("主判据必须有首轨重命名")
    }

    /// T-FIX-2005387 负对照：同一个单 MTrk 只有通道 0 ⇒ 不拆轨、不重命名，
    #[test]
    fn a_single_channel_mtrk_keeps_the_existing_single_track_behavior() {
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(
            &project,
            &parsed(960, vec![note(60, 100, 0, 480), note(62, 90, 240, 720)]),
            &MidiImportOptions::default(),
        )
        .expect("单通道必须能导入");
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::AddTrack { .. })),
            "单通道不得新建轨"
        );
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetTrackName { .. })),
            "单通道不得改写目标轨名"
        );
        for op in &plan.ops {
            if let Op::AddNote { clip_id, .. } = op {
                assert_eq!(*clip_id, plan.clip_id, "单通道音符必须全进目标片段");
            }
        }
    }

    /// T-FIX-2005387 回归：多 MTrk 文件仍按文件轨拆，不因通道逻辑改道。
    #[test]
    fn multiple_mtrks_still_split_by_file_track_not_channel() {
        let mut track0 = note(60, 100, 0, 480);
        track0.track = 0;
        let mut track1 = note(62, 90, 240, 720);
        track1.track = 1;
        let mut source = parsed(960, vec![track0, track1]);
        source.tracks = 2;
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(&project, &source, &MidiImportOptions::default())
            .expect("多轨必须能导入");
        let names: Vec<&str> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddTrack { track, .. } => Some(track.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["Track 2"], "多轨仍按 MTrk 命名且不带通道后缀");
    }
}

/// 元数据（轨名/速度/拍号）采纳判据。
#[cfg(test)]
pub mod metadata_adoption_tests {
    use super::*;
    use crate::midi::{MidiAuxEventKind, MidiTempo, ParsedKeySignature, ParsedNote};

    /// 一个最小 `ParsedMidi`：2 颗音符、指定 ppq（元数据由调用方填）。
    fn two_notes(ppq: u16) -> ParsedMidi {
        let mut parsed = ParsedMidi {
            format: MidiFormat::SingleTrack,
            ppq,
            tracks: 1,
            aux_events: crate::midi::MidiAuxEventCounts::default(),
            tempos: Vec::<MidiTempo>::new(),
            key_signatures: Vec::new(),
            invalid_key_signature_minor: Vec::new(),
            pitch_bends: Vec::new(),
            control_changes: Vec::new(),
            program_changes: Vec::new(),
            note_off_velocity_count: 0,
            track_names: Vec::new(),
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: Vec::new(),
            program_names: Vec::new(),
            markers: Vec::new(),
            end_tick: 0,
            notes: vec![
                ParsedNote {
                    track: 0,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 480,
                },
                ParsedNote {
                    track: 0,
                    channel: 0,
                    key: 64,
                    velocity: 90,
                    start_tick: 480,
                    end_tick: 960,
                },
            ],
            lyrics: Vec::new(),
            non_utf8_lyrics: 0,
            empty_lyrics: 0,
        };
        parsed.end_tick = 960;
        parsed
    }

    /// 从 ops 里读段落区间 `(name, start, end)`（模型 PPQ）。
    fn section_rows(plan: &MidiImportPlan) -> Vec<(String, u64, u64)> {
        plan.ops
            .iter()
            .filter_map(|op| match op {
                Op::SetSection { new_section, .. } => Some((
                    new_section.name.clone(),
                    new_section.start_tick,
                    new_section.end_tick,
                )),
                _ => None,
            })
            .collect()
    }

    fn marker(tick: u64, text: Option<&str>) -> ParsedMarker {
        ParsedMarker {
            tick,
            text: text.map(str::to_owned),
        }
    }

    fn track_name(track: usize, tick: u64, text: Option<&str>) -> ParsedTrackName {
        ParsedTrackName {
            track,
            tick,
            text: text.map(str::to_owned),
        }
    }

    fn text_meta(track: usize, tick: u64, text: Option<&str>) -> ParsedTrackName {
        track_name(track, tick, text)
    }

    fn recording(mut parsed: ParsedMidi, kind: MidiAuxEventKind, count: usize) -> ParsedMidi {
        for _ in 0..count {
            parsed.aux_events.record(kind);
        }
        parsed
    }

    /// 判据：**唯一条 tick 0** tempo 与拍号真的落进两个单标量；等值时**不**发空操作。
    #[test]
    fn a_single_tick_zero_tempo_and_meter_are_adopted() {
        let mut project = content_free_project();
        project.bpm = 120.0;
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Tempo, 1);
        parsed = recording(parsed, MidiAuxEventKind::TimeSignature, 1);
        parsed.tempos = vec![MidiTempo {
            tick: 0,
            microseconds_per_quarter: Some(600_000), // 100 BPM
            numerator: Some(7),
            denominator_pow2: Some(3), // 7/8
        }];

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempo { old_bpm, new_bpm } if *old_bpm == 120.0 && *new_bpm == 100.0
            )),
            "唯一 tick 0 tempo ⇒ SetTempo 120 ⇒ 100: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignature { new_time_signature, .. }
                    if new_time_signature.numerator == 7 && new_time_signature.denominator == 8
            )),
            "唯一 tick 0 拍号 ⇒ SetTimeSignature 7/8: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped,
            0,
            "落地的 tempo 不是损失"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature].dropped,
            0
        );
        assert!(plan.losses.aux_reasons.is_empty(), "没有损失就没有原因");

        let mut same = project.clone();
        same.bpm = 100.0;
        same.time_signature = TimeSignature {
            numerator: 7,
            denominator: 8,
        };
        let plan = plan_midi_import(&same, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetTempo { .. } | Op::SetTimeSignature { .. })),
            "现值已等于文件值 ⇒ 不发空操作: {:?}",
            plan.ops
        );
    }

    /// 判据（T-FIX-2020601）：模型上限 999 BPM 的导出编码 mpqn=60060
    /// （量化回读 999.001）必须采纳为 999；地图里单个越界点只丢自己
    /// 并计数点名，其余点照常采纳，⛔ 不许毒死整张 tempo map。
    #[test]
    fn tempo_999_encoding_roundtrips_and_one_bad_map_point_drops_alone() {
        let mut project = content_free_project();
        project.bpm = 120.0;
        let plan_with = |points: &[(u64, u32)]| {
            let mut parsed = two_notes(960);
            parsed = recording(parsed, MidiAuxEventKind::Tempo, points.len());
            parsed.tempos = points
                .iter()
                .map(|&(tick, mpqn)| MidiTempo {
                    tick,
                    microseconds_per_quarter: Some(mpqn),
                    numerator: None,
                    denominator_pow2: None,
                })
                .collect();
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标")
        };

        // 单点 999：导出 mpqn=60060 回读采纳为恰好 999。
        let plan = plan_with(&[(0, 60_060)]);
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempo { new_bpm, .. } if *new_bpm == 999.0
            )),
            "mpqn 60060 必须采纳为 999 BPM: {:?}",
            plan.ops
        );
        assert_eq!(plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped, 0);

        // 地图含 999 点：三点全采纳。
        let plan = plan_with(&[(0, 500_000), (3840, 60_060), (7680, 3_000_000)]);
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 3840, new_bpm: Some(bpm), .. } if *bpm == 999.0
            )),
            "地图 999 点必须采纳: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 7680, new_bpm: Some(bpm), .. } if *bpm == 20.0
            )),
            "地图 20 点必须采纳: {:?}",
            plan.ops
        );
        assert_eq!(plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped, 0);

        // 地图单个越界点（1200 BPM @3840）：只丢它自己，计数 1 并点名文件值。
        let plan = plan_with(&[(0, 500_000), (3840, 50_000), (7680, 3_000_000)]);
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 7680, new_bpm: Some(bpm), .. } if *bpm == 20.0
            )),
            "越界点不得毒死其余地图点: {:?}",
            plan.ops
        );
        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint {
                    tick: 3840,
                    new_bpm: Some(_),
                    ..
                }
            )),
            "越界点本身不得采纳: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Tempo],
            MidiLossCount {
                read: 3,
                dropped: 1
            },
            "只丢越界点一个"
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Tempo];
        assert!(
            reason.contains("1200.00") && reason.contains("@3840"),
            "原因必须点名文件值与 tick: {reason}"
        );

        // 单点真越界仍整单拒绝并点名。
        let plan = plan_with(&[(0, 50_000)]);
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::SetTempo { .. })),
            "单点 1200 BPM 不得采纳: {:?}",
            plan.ops
        );
        assert_eq!(plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped, 1);
        assert!(
            plan.losses.aux_reasons[&MidiAuxEventKind::Tempo].contains("1200.00"),
            "单点越界原因必须点名文件值"
        );
    }

    /// 判据（T-FIX-2021118）：多点拍号 map 里单个非法点（分子越界或
    /// 分母幂越界）只丢它自己并计数点名，其余合法点照常采纳，
    /// ⛔ 不许整图丢弃合法点（同 tempo T-FIX-2020601 口径）。
    #[test]
    fn t20270101_meter_map_one_bad_point_drops_alone() {
        let mut project = content_free_project();
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        let plan_with = |points: &[(u64, u8, u8)]| {
            let mut parsed = two_notes(960);
            parsed = recording(parsed, MidiAuxEventKind::TimeSignature, points.len());
            parsed.tempos = points
                .iter()
                .map(|&(tick, numerator, denominator_pow2)| MidiTempo {
                    tick,
                    microseconds_per_quarter: None,
                    numerator: Some(numerator),
                    denominator_pow2: Some(denominator_pow2),
                })
                .collect();
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标")
        };

        // 分子越界点（33/4 @3840）夹在合法点之间：合法点全采纳。
        let plan = plan_with(&[(0, 3, 2), (3840, 33, 2), (7680, 6, 3)]);
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignature { new_time_signature, .. }
                    if new_time_signature.numerator == 3 && new_time_signature.denominator == 4
            )),
            "合法 3/4 @0 必须采纳: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint { tick: 7680, new_time_signature: Some(ts), .. }
                    if ts.numerator == 6 && ts.denominator == 8
            )),
            "合法 6/8 @7680 必须采纳: {:?}",
            plan.ops
        );
        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint {
                    tick: 3840,
                    new_time_signature: Some(_),
                    ..
                }
            )),
            "非法点本身不得采纳: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature],
            MidiLossCount {
                read: 3,
                dropped: 1
            },
            "只丢非法点一个"
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TimeSignature];
        assert!(
            reason.contains("33/4") && reason.contains("@3840"),
            "原因必须点名文件值与 tick: {reason}"
        );

        // 分母幂越界点（4/(2^6) @3840）同样只丢自己。
        let plan = plan_with(&[(0, 4, 2), (3840, 4, 6), (7680, 2, 2)]);
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint { tick: 7680, new_time_signature: Some(ts), .. }
                    if ts.numerator == 2 && ts.denominator == 4
            )),
            "分母幂越界点不得毒死其余地图点: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature].dropped,
            1
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TimeSignature];
        assert!(
            reason.contains("4/(2^6)") && reason.contains("@3840"),
            "原因必须点名文件值与 tick: {reason}"
        );

        // 非法点在 tick 0、合法点在后：合法点采纳，非法点计数。
        let plan = plan_with(&[(0, 33, 2), (3840, 3, 2)]);
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint { tick: 3840, new_time_signature: Some(ts), .. }
                    if ts.numerator == 3 && ts.denominator == 4
            )),
            "tick 0 非法点不得毒死后续合法点: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature].dropped,
            1
        );

        // 单点真非法仍整单拒绝并点名。
        let plan = plan_with(&[(0, 33, 2)]);
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetTimeSignature { .. })),
            "单点 33/4 不得采纳: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature].dropped,
            1
        );
        assert!(
            plan.losses.aux_reasons[&MidiAuxEventKind::TimeSignature].contains("33/4"),
            "单点非法原因必须点名文件值"
        );
    }

    /// 判据（T-FIX-2020601）：MusicXML `<sound tempo="999">` 与自家导出
    /// 的 999.000999001 都回读采纳为 999；低端 sound tempo=0.5 的丢失
    /// 原因必须点名文件值 0.50，⛔ 不许报 u24 钳制后的 3.58。
    #[test]
    fn musicxml_sound_tempo_999_roundtrips_and_low_value_is_named() {
        let mut project = content_free_project();
        project.bpm = 120.0;
        let plan_with_sound_tempo = |tempo: &str| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1">
    <measure number="1">
      <attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time></attributes>
      <direction><direction-type><words>tempo</words></direction-type><sound tempo="{tempo}"/></direction>
      <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
    </measure>
  </part>
</score-partwise>"#
            );
            let score = crate::musicxml::parse_musicxml(xml.as_bytes()).expect("parse");
            let parsed = crate::musicxml::score_to_parsed_midi(&score);
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标")
        };

        for tempo in ["999", "999.000999001"] {
            let plan = plan_with_sound_tempo(tempo);
            assert!(
                plan.ops.iter().any(|op| matches!(
                    op,
                    Op::SetTempo { new_bpm, .. } if *new_bpm == 999.0
                )),
                "sound tempo={tempo} 必须采纳为 999: {:?}",
                plan.ops
            );
            assert_eq!(
                plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped,
                0,
                "sound tempo={tempo} 不是损失"
            );
        }

        let plan = plan_with_sound_tempo("0.5");
        assert_eq!(plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped, 1);
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Tempo];
        assert!(
            reason.contains("0.50") && !reason.contains("3.58"),
            "低端原因必须点名文件值 0.50 而非钳制值: {reason}"
        );
    }

    /// 判据（T-FIX-2005325 修订）：**非空工程**也采纳文件里的 tempo（含 tick 0
    #[test]
    fn a_non_empty_project_adopts_tempo_but_keeps_meter_and_names_the_meter_it_did_not_adopt() {
        let mut project = yeban_model::samples::filled_project();
        project.bpm = 90.0;
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        assert!(!import_target_is_empty(&project), "filled 工程必须有内容");
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Tempo, 1);
        parsed = recording(parsed, MidiAuxEventKind::TimeSignature, 1);
        parsed.tempos = vec![MidiTempo {
            tick: 0,
            microseconds_per_quarter: Some(250_000), // 240 BPM
            numerator: Some(6),
            denominator_pow2: Some(3), // 6/8
        }];

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("非空工程也能导入音符");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempo { old_bpm, new_bpm } if (*old_bpm - 90.0).abs() < 1e-9 && (*new_bpm - 240.0).abs() < 1e-9
            )),
            "非空工程必须采纳 tempo 240 BPM: {:?}",
            plan.ops
        );
        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignature { .. } | Op::SetTimeSignaturePoint { .. }
            )),
            "拍号仍守内容门槛，⛔ 不许改: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Tempo],
            MidiLossCount {
                read: 1,
                dropped: 0
            },
            "tempo 已落地，不再报丢"
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::Tempo),
            "落地的 tempo 不许再编一条丢失原因"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature],
            MidiLossCount {
                read: 1,
                dropped: 1
            }
        );
        let meter_reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TimeSignature];
        assert!(
            meter_reason.contains("6/8 @0")
                && meter_reason.contains("already has content")
                && meter_reason.contains("NOT written"),
            "拍号原因必须点名值与 tick，并说明工程已有内容: {meter_reason}"
        );
    }

    /// 判据（⭐ [ARCH-EXT-002] 导入侧）：空工程 + `author`/`title` 都为空时，
    #[test]
    fn a_unique_conductor_copyright_and_name_fill_an_empty_author_and_title() {
        let mut project = content_free_project();
        project.title = String::new();
        project.author = String::new();

        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Copyright, 1);
        parsed = recording(parsed, MidiAuxEventKind::TrackName, 1);
        parsed.copyrights = vec![track_name(0, 0, Some("(c) 2026 Nobody"))];
        parsed.track_names = vec![track_name(0, 0, Some("Midnight Sonata"))];

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert_eq!(plan.notes, 2, "控制臂：音符必须真的进来");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetAuthor { old_author, new_author }
                    if old_author.is_empty() && new_author == "(c) 2026 Nobody"
            )),
            "唯一版权文本 ⇒ SetAuthor: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTitle { old_title, new_title }
                    if old_title.is_empty() && new_title == "Midnight Sonata"
            )),
            "唯一 conductor 轨名 ⇒ SetTitle: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Copyright].dropped,
            0,
            "采纳的那条版权不是损失"
        );
    }

    /// 判据（**往返可逆性**）：工程 ⇒ 导出字节 ⇒ 解析 ⇒ 导入规划 ⇒ 逐音符回到工程。
    #[test]
    fn a_project_survives_export_and_reimport_with_every_note_intact() {
        let project = yeban_model::samples::demo_project();
        let bytes = crate::export::export_from_project(&project)
            .expect("演示夹具必须可投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = crate::midi::parse_smf(&bytes).expect("回读");

        let mut expected: Vec<(u64, u8, u64, u8)> = Vec::new();
        for track in project.tracks.values() {
            if track.id == project.master_bus_track_id {
                continue;
            }
            for placement in track.clips.values() {
                if placement.muted {
                    continue;
                }
                let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
                let pool = some_or_continue!(entry.content.notes());
                for n in pool.values() {
                    expected.push((
                        placement.start_tick.saturating_add(n.start_tick),
                        n.pitch,
                        n.duration_ticks,
                        n.velocity,
                    ));
                }
            }
        }
        expected.sort_unstable();
        assert!(!expected.is_empty(), "夹具必须有音符，否则本判据恒真");

        let mut target = content_free_project();
        target.title = String::new();
        target.author = String::new();
        let plan = plan_midi_import(&target, &parsed, &MidiImportOptions::default())
            .expect("空工程必须可导入");
        let mut actual: Vec<(u64, u8, u64, u8)> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some((
                    note.start_tick,
                    note.pitch,
                    note.duration_ticks,
                    note.velocity,
                )),
                _ => None,
            })
            .collect();
        actual.sort_unstable();
        assert_eq!(
            actual, expected,
            "往返后逐音符（起始 tick／音高／时值／力度）必须与工程完全一致"
        );

        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTitle { new_title, .. } if *new_title == project.title
            )),
            "标题必须经 conductor 轨名往返: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetAuthor { new_author, .. } if *new_author == project.author
            )),
            "署名必须经 FF 02 往返: {:?}",
            plan.ops
        );
    }

    /// 判据（T-FIX-2020261）：多轨同名 + 多 clip 同轨 + 共享 clip 的短窗口摆放，
    /// 导出只写摆放窗口内可闻的音符，往返后总数与每轨数与原工程可闻数相等，
    /// 不得把窗口外音符按摆放数复制膨胀。
    #[test]
    fn roundtrip_multi_track_multi_clip_windowed_placements_do_not_duplicate_notes() {
        let mut source = content_free_project();
        let master = source.master_bus_track_id;
        source.tracks.retain(|id, _| *id == master);
        source.clip_pool.clear();
        source.routing_graph.nodes.retain(|id| *id == master);
        source.routing_graph.edges.clear();

        // 共享 clip：4 颗音符铺在 0..3840，短窗口摆放只听得到窗口内那颗。
        let shared_clip = EntityId::new();
        let mut shared_notes = BTreeMap::new();
        for (start, pitch) in [(0u64, 60u8), (960, 62), (1920, 64), (2880, 65)] {
            let id = EntityId::new();
            shared_notes.insert(id, MidiNote::new(id, start, pitch, 480));
        }
        source.clip_pool.insert(
            shared_clip,
            ClipPoolEntry {
                id: shared_clip,
                name: "shared".to_owned(),
                content: ClipContent::Midi {
                    notes: shared_notes,
                },
            },
        );

        let placement = |start_tick: u64, duration_ticks: u64| ClipPlacement {
            id: EntityId::new(),
            clip_id: shared_clip,
            start_tick,
            duration_ticks,
            ..ClipPlacement::default()
        };
        // A 轨（同名）：两个 960 窗口摆放，各只听得到 clip 首音 ⇒ 2 颗。
        // B 轨（同名）：一个 1920 窗口摆放，听得到前两颗 ⇒ 2 颗。
        for placements in [
            vec![placement(0, 960), placement(1920, 960)],
            vec![placement(0, 1920)],
        ] {
            let track_id = EntityId::new();
            let mut track = TrackV3 {
                id: track_id,
                name: "Same".to_owned(),
                kind: TrackKind::Midi,
                solo_safe: true,
                ..TrackV3::default()
            };
            for placement in placements {
                track.clips.insert(placement.id, placement);
            }
            source.tracks.insert(track_id, track);
            source.routing_graph.nodes.push(track_id);
        }

        let export = crate::export::export_from_project(&source).expect("投影");
        let exported_notes: usize = export.tracks.iter().map(|t| t.notes.len()).sum();
        assert_eq!(
            exported_notes, 4,
            "导出只写摆放窗口内可闻音符（A 轨 2 + B 轨 2），窗口外不得复制"
        );
        let bytes = export.to_smf_bytes().expect("编码");
        let parsed = crate::midi::parse_smf(&bytes).expect("回读");
        assert_eq!(parsed.notes.len(), 4, "SMF 里也只有 4 颗");

        let mut target = content_free_project();
        let plan = plan_midi_import(&target, &parsed, &MidiImportOptions::default())
            .expect("空工程必须可导入");
        assert_eq!(plan.notes, 4, "导入计划音符数与原工程可闻数相等");
        for op in &plan.ops {
            op.apply(&mut target).expect("计划内的 op 必须可应用");
        }
        let mut per_track: Vec<usize> = target
            .tracks
            .values()
            .filter(|track| track.id != target.master_bus_track_id)
            .map(|track| {
                track
                    .clips
                    .values()
                    .filter_map(|placement| target.clip_pool.get(&placement.clip_id))
                    .filter_map(|entry| entry.content.notes())
                    .map(|notes| notes.len())
                    .sum()
            })
            .filter(|count| *count > 0)
            .collect();
        per_track.sort_unstable();
        assert_eq!(per_track, vec![2, 2], "往返后每轨音符数与原工程相等");
    }

    /// 判据（T-FIX-2020261）：导入音符数超过上限 ⇒ 响亮拒绝，不物化落盘。
    #[test]
    fn import_over_note_cap_is_refused_loudly() {
        let project = content_free_project();
        let mut parsed = two_notes(960);
        let template = parsed.notes[0];
        parsed.notes.resize(MAX_IMPORT_NOTES + 1, template);
        let err = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect_err("超限导入必须被拒绝");
        assert!(
            matches!(&err, MidiImportError::Refused(reason) if reason.contains("250000")),
            "拒绝原因必须点名上限: {err:?}"
        );
    }

    /// 判据（T-FIX-2021042）：4 音符（3 个 0 tick + 1 个正常）不许 4→1 静默丢失；
    /// 0 tick 音符按最短 1 model tick 保留，并在 losses/摘要/明细逐类披露 3 个调整。
    #[test]
    fn zero_tick_notes_are_clamped_to_one_tick_and_disclosed() {
        let mut parsed = two_notes(480);
        parsed.end_tick = 1920;
        parsed.notes = vec![
            ParsedNote {
                track: 0,
                channel: 0,
                key: 70,
                velocity: 100,
                start_tick: 0,
                end_tick: 0,
            },
            ParsedNote {
                track: 0,
                channel: 0,
                key: 60,
                velocity: 100,
                start_tick: 480,
                end_tick: 480,
            },
            ParsedNote {
                track: 0,
                channel: 0,
                key: 71,
                velocity: 100,
                start_tick: 960,
                end_tick: 960,
            },
            ParsedNote {
                track: 0,
                channel: 0,
                key: 62,
                velocity: 100,
                start_tick: 1440,
                end_tick: 1920,
            },
        ];
        let project = content_free_project();
        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("合法 SMF 导入计划");
        assert_eq!(plan.notes, 4, "4 音符必须全部保留，不得静默 4→1");
        assert_eq!(plan.losses.zero_duration_notes_clamped, 3);
        assert_eq!(plan.losses.loss_total(), 3, "调整计数进入可见 loss 总计");
        assert_eq!(plan.audible_notes, 4);
        assert_eq!(plan.clipped_notes, 0);
        let mut spans: Vec<(u64, u64)> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some((note.start_tick, note.duration_ticks)),
                _ => None,
            })
            .collect();
        spans.sort_unstable();
        assert_eq!(spans, vec![(0, 1), (960, 1), (1920, 1), (2880, 960)]);
        let summary = plan.losses.loss_summary(plan.lyrics);
        assert!(
            summary.contains("零时长音符×3") && summary.contains("1 tick"),
            "GUI/MCP 共用 loss 摘要在场并披露 3 个调整: {summary}"
        );
        assert!(
            plan.losses
                .loss_detail()
                .contains("zero-duration-notes-clamped=3")
        );
        assert!(
            plan.losses
                .to_json()
                .contains(r#""zero_duration_notes_clamped":3"#)
        );
        let mut applied = project;
        for op in &plan.ops {
            op.apply(&mut applied).expect("计划 op 可应用");
        }
        let landed: usize = applied
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(|notes| notes.len())
            .sum();
        assert_eq!(landed, 4, "落盘后确有 4 个音符，不是假成功");
    }

    /// 判据（T-FIX-2021042）：纯 0 tick 文件也必须真正导入最短时长音符，
    /// loss 摘要非空（不假报「完成」且无披露），undo 步有真实内容改动支撑。
    #[test]
    fn pure_zero_tick_file_imports_minimum_notes_with_disclosure() {
        let mut parsed = two_notes(480);
        parsed.notes.truncate(3.min(parsed.notes.len()));
        while parsed.notes.len() < 3 {
            let mut extra = parsed.notes[0];
            extra.key = extra.key.saturating_add(1);
            parsed.notes.push(extra);
        }
        for (i, note) in parsed.notes.iter_mut().enumerate() {
            note.start_tick = 480 * i as u64;
            note.end_tick = note.start_tick;
        }
        parsed.end_tick = 1440;
        let project = content_free_project();
        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("纯 0 tick 文件仍按最短时长导入");
        assert_eq!(plan.notes, 3);
        assert_eq!(plan.losses.zero_duration_notes_clamped, 3);
        assert_eq!(plan.audible_notes, 3);
        let added: Vec<u64> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddNote { note, .. } => Some(note.duration_ticks),
                _ => None,
            })
            .collect();
        assert_eq!(added, vec![1, 1, 1]);
        assert!(
            !plan.losses.loss_summary(plan.lyrics).is_empty(),
            "纯 0 tick 导入回执必须带 loss/调整披露"
        );
    }

    /// 判据（**往返可逆性，逐字节**）：工程 ⇒ 导出 ⇒ 导入 ⇒ 再导出 ⇒ 字节**完全相同**。
    #[test]
    fn export_import_export_is_byte_identical_with_notes_and_metadata() {
        let mut source = content_free_project();
        source.title = "Round Trip".to_owned();
        source.author = "(c) 2026 Nobody".to_owned();
        source.key_signature = Some(KeySignature {
            sharps_flats: 2,
            is_minor: false,
        });
        source.tempo_map.insert(960, 140.0);
        source.time_signature_map.insert(
            1920,
            TimeSignature {
                numerator: 6,
                denominator: 8,
            },
        );
        let clip_id = source
            .clip_pool
            .iter()
            .find(|(_, entry)| entry.content.notes().is_some())
            .map(|(id, _)| *id)
            .expect("有 MIDI 片段");
        if let ClipContent::Midi { notes } =
            &mut source.clip_pool.get_mut(&clip_id).unwrap().content
        {
            let a = EntityId::new();
            notes.insert(a, MidiNote::new(a, 0, 60, 480));
            let b = EntityId::new();
            let mut second = MidiNote::new(b, 960, 67, 240);
            second.velocity = 64;
            notes.insert(b, second);
        }

        let first = crate::export::export_from_project(&source)
            .expect("投影")
            .to_smf_bytes()
            .expect("编码");
        let parsed = crate::midi::parse_smf(&first).expect("回读");
        assert_eq!(parsed.notes.len(), 2, "控制臂：两颗音符都进了字节");

        let mut target = content_free_project();
        target.title = String::new();
        target.author = String::new();
        let plan = plan_midi_import(&target, &parsed, &MidiImportOptions::default())
            .expect("空工程必须可导入");
        for op in &plan.ops {
            op.apply(&mut target).expect("计划内的 op 必须可应用");
        }

        let second = crate::export::export_from_project(&target)
            .expect("再投影")
            .to_smf_bytes()
            .expect("再编码");
        assert_eq!(
            first,
            second,
            "同一条内容走完 导出 → 导入 → 再导出 必须逐字节相同（长度 {} vs {}）",
            first.len(),
            second.len()
        );
    }

    /// 判据：`project.title` 的采纳**只认真正的名字** —— 导出默认名被排除、两个不同名
    #[test]
    fn title_never_takes_the_export_default_and_never_guesses_between_names() {
        let mut project = content_free_project();
        project.title = String::new();

        let mut default_name = two_notes(960);
        default_name = recording(default_name, MidiAuxEventKind::TrackName, 1);
        default_name.track_names = vec![track_name(0, 0, Some(DEFAULT_CONDUCTOR_NAME))];
        let plan = plan_midi_import(&project, &default_name, &MidiImportOptions::default())
            .expect("有目标");
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::SetTitle { .. })),
            "导出默认名 ⛔ 不是作者起过的标题: {:?}",
            plan.ops
        );

        let mut ambiguous = two_notes(960);
        ambiguous = recording(ambiguous, MidiAuxEventKind::TrackName, 2);
        ambiguous.track_names = vec![
            track_name(0, 0, Some("Alpha")),
            track_name(0, 0, Some("Beta")),
        ];
        let plan =
            plan_midi_import(&project, &ambiguous, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::SetTitle { .. })),
            "多个不同名字 ⇒ 歧义，⛔ 不挑第一条: {:?}",
            plan.ops
        );

        let mut duplicate = two_notes(960);
        duplicate = recording(duplicate, MidiAuxEventKind::TrackName, 2);
        duplicate.track_names = vec![
            track_name(0, 0, Some("Alpha")),
            track_name(0, 0, Some("Alpha")),
        ];
        let plan =
            plan_midi_import(&project, &duplicate, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTitle { new_title, .. } if new_title == "Alpha"
            )),
            "同名重复去重后恰一个 ⇒ 采纳: {:?}",
            plan.ops
        );

        let mut fallback = two_notes(960);
        fallback = recording(fallback, MidiAuxEventKind::Text, 1);
        fallback.texts = vec![track_name(0, 0, Some("From a text event"))];
        let plan =
            plan_midi_import(&project, &fallback, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTitle { new_title, .. } if new_title == "From a text event"
            )),
            "conductor 轨无轨名 ⇒ `FF 01` 文本回退: {:?}",
            plan.ops
        );
    }

    /// 判据：`project.author` 的采纳门槛**逐条有牙** —— 非空工程 / 已有作者 / 多条歧义
    #[test]
    fn copyright_is_never_written_over_content_or_an_existing_author_and_never_guessed() {
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Copyright, 1);
        parsed.copyrights = vec![track_name(0, 0, Some("(c) 2026 A"))];

        let mut filled = yeban_model::samples::filled_project();
        filled.author = String::new();
        let plan =
            plan_midi_import(&filled, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::SetAuthor { .. })),
            "非空工程 ⛔ 写 author: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Copyright],
            MidiLossCount {
                read: 1,
                dropped: 1,
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Copyright];
        assert!(
            reason.contains("already has content") && reason.contains("project.author untouched"),
            "原因必须点名内容门槛: {reason}"
        );

        let mut existing = content_free_project();
        existing.author = "Existing Author".to_owned();
        let plan =
            plan_midi_import(&existing, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::SetAuthor { .. })),
            "已有作者 ⛔ 覆盖: {:?}",
            plan.ops
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Copyright];
        assert!(
            reason.contains("already set"),
            "原因必须点名\"已有作者\": {reason}"
        );

        let mut empty = content_free_project();
        empty.title = String::new();
        empty.author = String::new();
        let plan =
            plan_midi_import(&empty, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetAuthor { new_author, .. } if new_author == "(c) 2026 A"
            )),
            "对照组必须真的采纳（否则上面两条可能是恒真）: {:?}",
            plan.ops
        );

        let mut ambiguous = recording(two_notes(960), MidiAuxEventKind::Copyright, 2);
        ambiguous.copyrights = vec![
            track_name(0, 0, Some("(c) 2026 A")),
            track_name(0, 0, Some("(c) 2026 B")),
        ];
        let plan =
            plan_midi_import(&empty, &ambiguous, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan.ops.iter().any(|op| matches!(op, Op::SetAuthor { .. })),
            "歧义 ⛔ 挑第一条: {:?}",
            plan.ops
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Copyright];
        assert!(reason.contains("ambiguous"), "原因必须点名歧义: {reason}");

        let mut duplicate = recording(two_notes(960), MidiAuxEventKind::Copyright, 2);
        duplicate.copyrights = vec![
            track_name(0, 0, Some("(c) 2026 A")),
            track_name(0, 0, Some("(c) 2026 A")),
        ];
        let plan =
            plan_midi_import(&empty, &duplicate, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(op, Op::SetAuthor { .. })),
            "重复的同一条文本仍可采纳: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Copyright],
            MidiLossCount {
                read: 2,
                dropped: 1,
            },
            "采纳一条；另一条没有第二个载体"
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Copyright];
        assert!(
            reason.contains("partially-adopted") && reason.contains("(c) 2026 A"),
            "部分采纳原因必须点名采纳值与条数: {reason}"
        );

        let mut mixed = recording(two_notes(960), MidiAuxEventKind::Copyright, 2);
        mixed.copyrights = vec![
            track_name(0, 0, Some("(c) Conductor")),
            track_name(1, 0, Some("(c) Other Track")),
        ];
        let plan = plan_midi_import(&empty, &mixed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetAuthor { new_author, .. } if new_author == "(c) Conductor"
            )),
            "第 0 轨优先: {:?}",
            plan.ops
        );
    }

    /// 判据：`import_target_is_empty` 的**定义有牙** —— 四个维度各自都能把
    #[test]
    fn the_content_free_definition_has_teeth() {
        assert!(
            import_target_is_empty(&content_free_project()),
            "夹具必须是'没有内容'"
        );
        assert!(
            !import_target_is_empty(&yeban_model::samples::filled_project()),
            "filled 工程有音符 ⇒ 不是'没有内容'"
        );

        let mut notes = content_free_project();
        let clip_id = *notes.clip_pool.keys().next().expect("有一个片段");
        if let ClipContent::Midi { notes: map } =
            &mut notes.clip_pool.get_mut(&clip_id).unwrap().content
        {
            let note_id = EntityId::new();
            map.insert(note_id, MidiNote::new(note_id, 0, 60, 960));
        }
        assert!(!import_target_is_empty(&notes), "一条音符就算内容");

        let mut audio = content_free_project();
        let audio_id = EntityId::new();
        audio.clip_pool.insert(
            audio_id,
            yeban_model::ClipPoolEntry {
                id: audio_id,
                name: "Audio".to_owned(),
                content: ClipContent::Audio {
                    asset: yeban_model::ids::AssetHash::of_bytes(b"content-free-test"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        assert!(!import_target_is_empty(&audio), "音频片段就算内容");

        let mut sections = content_free_project();
        let section_id = EntityId::new();
        sections.sections.insert(
            section_id,
            SectionV3 {
                id: section_id,
                name: "Intro".to_owned(),
                start_tick: 0,
                end_tick: 960,
                color: None,
            },
        );
        assert!(!import_target_is_empty(&sections), "段落就算内容");

        let mut automation = content_free_project();
        let track_id = *automation
            .tracks
            .keys()
            .find(|id| **id != automation.master_bus_track_id)
            .expect("有一条非 master 音轨");
        let track = automation.tracks.get_mut(&track_id).expect("目标音轨");
        let target = *track
            .automation_lanes
            .keys()
            .next()
            .expect("演示夹具有一条自动化泳道");
        let point_id = EntityId::new();
        track
            .automation_lanes
            .get_mut(&target)
            .expect("泳道存在")
            .points
            .insert(
                point_id,
                yeban_model::AutomationPoint {
                    id: point_id,
                    tick: 0,
                    value: -6.0,
                    curve: yeban_model::CurveType::Linear,
                },
            );
        assert!(!import_target_is_empty(&automation), "自动化点就算内容");
    }

    /// 判据（T-FIX-2005325 修订）：**非空工程**也要把两条 tempo 变化全部采纳进
    #[test]
    fn two_tempo_changes_are_adopted_on_a_non_empty_project_but_meter_stays_a_loud_loss() {
        let mut project = yeban_model::samples::filled_project();
        project.bpm = 120.0;
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Tempo, 2);
        parsed = recording(parsed, MidiAuxEventKind::TimeSignature, 2);
        parsed.tempos = vec![
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: Some(600_000), // 100 BPM
                numerator: Some(5),
                denominator_pow2: Some(3), // 5/8
            },
            MidiTempo {
                tick: 960,
                microseconds_per_quarter: Some(400_000), // 150 BPM
                numerator: Some(3),
                denominator_pow2: Some(2), // 3/4
            },
        ];

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempo { old_bpm, new_bpm }
                    if (*old_bpm - 120.0).abs() < 1e-9 && (*new_bpm - 100.0).abs() < 1e-9
            )),
            "tick 0 的 100 BPM 必须落地: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 960, new_bpm: Some(bpm), .. }
                    if (*bpm - 150.0).abs() < 1e-4
            )),
            "tick 960 的 150 BPM 必须落地: {:?}",
            plan.ops
        );
        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignature { .. } | Op::SetTimeSignaturePoint { .. }
            )),
            "非空工程 ⛔ 发拍号操作: {:?}",
            plan.ops
        );
        let tempo = &plan.losses.aux_events[&MidiAuxEventKind::Tempo];
        assert_eq!((tempo.read, tempo.dropped), (2, 0), "两条 tempo 都落地");
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::Tempo),
            "落地的 tempo 不许编一条丢失原因"
        );
        let meter = &plan.losses.aux_events[&MidiAuxEventKind::TimeSignature];
        assert_eq!((meter.read, meter.dropped), (2, 2), "两条拍号都丢");
        let meter_reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TimeSignature];
        assert!(
            meter_reason.contains("5/8 @0")
                && meter_reason.contains("3/4 @960")
                && meter_reason.contains("already has content"),
            "拍号原因必须同时点名两个值与 tick，并说明工程已有内容: {meter_reason}"
        );

        let mut late = two_notes(960);
        late = recording(late, MidiAuxEventKind::Tempo, 1);
        late = recording(late, MidiAuxEventKind::TimeSignature, 1);
        late.tempos = vec![MidiTempo {
            tick: 960,
            microseconds_per_quarter: Some(400_000),
            numerator: Some(3),
            denominator_pow2: Some(2),
        }];
        let plan =
            plan_midi_import(&project, &late, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempo { new_bpm, .. } if (*new_bpm - 120.0).abs() < 1e-9
            )),
            "工程现值已是 120 BPM ⇒ 隐含值不重复发空操作: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 960, new_bpm: Some(bpm), .. }
                    if (*bpm - 150.0).abs() < 1e-4
            )),
            "150 BPM @960 必须落地: {:?}",
            plan.ops
        );
        let meter_reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TimeSignature];
        assert!(
            meter_reason.contains("4/4 @0 (SMF default") && meter_reason.contains("3/4 @960"),
            "首条拍号在 tick > 0 ⇒ 隐含 4/4 + 3/4: {meter_reason}"
        );
    }

    /// 判据：在没有内容的工程中，多条 tempo 与多条拍号如实落地进
    #[test]
    fn multi_tempo_and_meter_changes_are_adopted_into_maps_with_zero_loss() {
        let mut project = content_free_project();
        project.bpm = 120.0;
        project.time_signature = TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Tempo, 2);
        parsed = recording(parsed, MidiAuxEventKind::TimeSignature, 2);
        parsed.tempos = vec![
            MidiTempo {
                tick: 0,
                microseconds_per_quarter: Some(600_000), // 100 BPM
                numerator: Some(5),
                denominator_pow2: Some(3), // 5/8
            },
            MidiTempo {
                tick: 960,
                microseconds_per_quarter: Some(400_000), // 150 BPM
                numerator: Some(3),
                denominator_pow2: Some(2), // 3/4
            },
        ];

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempo { old_bpm, new_bpm } if *old_bpm == 120.0 && *new_bpm == 100.0
            )),
            "tick 0 tempo 发射 SetTempo 120 => 100: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 960, new_bpm: Some(bpm), .. } if (*bpm - 150.0).abs() < 1e-4
            )),
            "tick 960 tempo 发射 SetTempoPoint: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignature { new_time_signature, .. }
                    if new_time_signature.numerator == 5 && new_time_signature.denominator == 8
            )),
            "tick 0 拍号发射 SetTimeSignature 5/8: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint { tick: 960, new_time_signature: Some(ts), .. }
                    if ts.numerator == 3 && ts.denominator == 4
            )),
            "tick 960 拍号发射 SetTimeSignaturePoint 3/4: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped,
            0,
            "tempo map 如实采纳，0 丢失"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature].dropped,
            0,
            "time signature map 如实采纳，0 丢失"
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::Tempo)
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::TimeSignature)
        );

        let mut late = two_notes(960);
        late = recording(late, MidiAuxEventKind::Tempo, 1);
        late = recording(late, MidiAuxEventKind::TimeSignature, 1);
        late.tempos = vec![MidiTempo {
            tick: 960,
            microseconds_per_quarter: Some(400_000), // 150 BPM
            numerator: Some(3),
            denominator_pow2: Some(2), // 3/4
        }];
        let plan =
            plan_midi_import(&project, &late, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 960, new_bpm: Some(bpm), .. } if (*bpm - 150.0).abs() < 1e-4
            )),
            "late tempo 发射 SetTempoPoint 150 @960: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint { tick: 960, new_time_signature: Some(ts), .. }
                    if ts.numerator == 3 && ts.denominator == 4
            )),
            "late meter 发射 SetTimeSignaturePoint 3/4 @960: {:?}",
            plan.ops
        );
        assert_eq!(plan.losses.aux_events[&MidiAuxEventKind::Tempo].dropped, 0);
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TimeSignature].dropped,
            0
        );
    }

    /// 判据：marker → `SectionV3` 区间，**逐 tick 逐名字**；区间两两不重叠
    #[test]
    fn markers_become_sections_with_exact_ticks_names_and_no_overlap() {
        let mut project = yeban_model::samples::filled_project();
        // T-FIX-2020633: this test pins marker->section mapping; the
        // fixture's own sections would now skip overlapping markers.
        project.sections.clear();
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Marker, 3);
        parsed.markers = vec![
            marker(0, Some("Intro")),
            marker(960, Some("Sec \"1\"\n—")),
            marker(1920, Some("Outro")),
        ];
        parsed.end_tick = 2880;

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        let rows = section_rows(&plan);
        assert_eq!(
            rows,
            vec![
                ("Intro".to_owned(), 0, 960),
                ("Sec \"1\"\n—".to_owned(), 960, 1920),
                ("Outro".to_owned(), 1920, 2880),
            ],
            "一个 marker 一个段落；名字逐字节保留、区间到下一个 marker / end_tick"
        );
        for pair in rows.windows(2) {
            assert!(
                pair[0].2 <= pair[1].1,
                "相邻段落不许重叠: {:?} 与 {:?}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 3,
                dropped: 0,
            }
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::Marker)
        );
    }

    /// 判据：零长度（末尾 marker 与 `end_tick` 重合）与同 tick 顶替都必须**响亮**
    #[test]
    fn zero_length_and_superseded_markers_are_loud_losses() {
        let mut project = yeban_model::samples::filled_project();
        // T-FIX-2020633: this test pins marker->section mapping; the
        // fixture's own sections would now skip overlapping markers.
        project.sections.clear();

        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Marker, 2);
        parsed.markers = vec![marker(0, Some("A")), marker(960, Some("B"))];
        parsed.end_tick = 960;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        // ISS-MY9ZEBHA-066F0C: final marker at the file end extends by
        // one 4/4 bar (960 + 4*960) instead of vanishing zero-length.
        assert_eq!(
            section_rows(&plan),
            vec![("A".to_owned(), 0, 960), ("B".to_owned(), 960, 4800)]
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 2,
                dropped: 0,
            }
        );

        // The reported repro: the only marker is not at tick 0 and sits
        // exactly at the content end; its section must still be created.
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Marker, 1);
        parsed.markers = vec![marker(1920, Some("Late"))];
        parsed.end_tick = 1920;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert_eq!(
            section_rows(&plan),
            vec![("Late".to_owned(), 1920, 5760)],
            "首 marker 非 tick0 且在曲尾时仍须生成 section"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 1,
                dropped: 0,
            }
        );

        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Marker, 3);
        parsed.markers = vec![
            marker(0, Some("A")),
            marker(0, Some("B")),
            marker(960, Some("C")),
        ];
        parsed.end_tick = 1920;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert_eq!(
            section_rows(&plan),
            vec![("B".to_owned(), 0, 960), ("C".to_owned(), 960, 1920)],
            "同一 tick 后一条胜出（MIDI 生效语义）"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 3,
                dropped: 1,
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Marker];
        assert!(
            reason.contains("superseded") && reason.contains("A"),
            "顶替必须点名: {reason}"
        );

        let mut parsed = two_notes(1920);
        parsed = recording(parsed, MidiAuxEventKind::Marker, 2);
        parsed.markers = vec![marker(0, Some("A")), marker(1, Some("B"))];
        parsed.end_tick = 2;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert_eq!(
            section_rows(&plan),
            vec![("B".to_owned(), 0, 1)],
            "0..1 缩放后塌成 0..0 ⇒ 只有 B 落成 0..1"
        );
        assert_eq!(plan.losses.aux_events[&MidiAuxEventKind::Marker].dropped, 1);
        assert!(
            plan.losses.aux_reasons[&MidiAuxEventKind::Marker].contains("zero-length"),
            "缩放塌陷也必须报零长度"
        );
    }

    /// T-FIX-2020850: marker-derived sections share the timeline tick cap
    /// with notes/tempo. An end exactly at `MAX_TIMELINE_TICK` is accepted;
    /// raw over-cap and PPQ-scaling-over-cap markers must be rejected loudly
    /// instead of emitting an out-of-cap `Op::SetSection`.
    #[test]
    fn marker_sections_obey_timeline_tick_cap_before_and_after_ppq_scaling() {
        let project = yeban_model::samples::filled_project();
        let mut project = project;
        project.sections.clear();
        let max = yeban_model::project::MAX_TIMELINE_TICK;

        // Exactly at cap (960 PPQ: no scaling) is accepted and reaches the plan.
        let mut parsed = two_notes(960);
        parsed.markers = vec![marker(0, Some("Intro"))];
        parsed.end_tick = max;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("at cap");
        assert_eq!(
            section_rows(&plan),
            vec![("Intro".to_owned(), 0, max)],
            "section ending exactly at cap must stay accepted"
        );

        // Raw over-cap at 960 PPQ (no scaling).
        let mut parsed = two_notes(960);
        parsed.markers = vec![marker(0, Some("Intro"))];
        parsed.end_tick = max + 1;
        let err = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect_err("raw over-cap section must be rejected at plan time");
        let message = err.to_string();
        assert!(
            message.contains("section.end_tick")
                && message.contains(&(max + 1).to_string())
                && message.contains(&max.to_string()),
            "raw over-cap error must name field/value/max: {message}"
        );

        // PPQ 480 doubles model ticks: 100_000_000 file ticks -> 200_000_000.
        let mut parsed = two_notes(480);
        parsed.markers = vec![marker(0, Some("Intro"))];
        parsed.end_tick = max;
        let err = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect_err("scaled over-cap section must be rejected at plan time");
        let message = err.to_string();
        assert!(
            message.contains("section.end_tick")
                && message.contains(&(max.saturating_mul(2)).to_string())
                && message.contains(&max.to_string()),
            "scaled over-cap error must name scaled value/max: {message}"
        );

        // Just over cap after scaling: 50_000_001 file ticks -> 100_000_002.
        let mut parsed = two_notes(480);
        parsed.markers = vec![marker(0, Some("Intro"))];
        parsed.end_tick = 50_000_001;
        let err = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect_err("scaled-over-by-two section must be rejected at plan time");
        let message = err.to_string();
        assert!(
            message.contains("section.end_tick")
                && message.contains("100000002")
                && message.contains(&max.to_string()),
            "scaled over-by-two error must name scaled value/max: {message}"
        );
    }

    /// 判据：没有 marker 的文件**不新增**段落（也**不**编一条损失）。
    #[test]
    fn a_file_without_markers_adds_no_sections() {
        let project = yeban_model::samples::filled_project();
        let parsed = two_notes(960);
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(section_rows(&plan).is_empty(), "没有 marker ⇒ 没有新段落");
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 0,
                dropped: 0,
            }
        );
        assert!(
            !plan
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::Marker)
        );
    }

    /// T-FIX-2020633: a marker section overlapping an existing section is
    /// skipped with a named loss (marker, tick, existing section) instead
    /// of aborting the whole import; notes and non-overlapping markers
    /// still land, so an own export re-imports into a sectioned project.
    #[test]
    fn overlapping_marker_section_is_skipped_loudly_and_notes_still_import() {
        // filled_project already has Intro 0..7680 and Drop 7680..15360.
        let project = yeban_model::samples::filled_project();
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Marker, 2);
        parsed.markers = vec![marker(0, Some("Verse")), marker(19200, Some("Far"))];
        parsed.end_tick = 20160;

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert_eq!(
            section_rows(&plan),
            vec![("Far".to_owned(), 19200, 20160)],
            "only the non-overlapping marker becomes a section"
        );
        assert_eq!(plan.notes, 2, "notes are planned despite the overlap");
        assert!(
            plan.ops.iter().any(|op| matches!(op, Op::AddNote { .. })),
            "note ops survive the skipped marker"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::Marker],
            MidiLossCount {
                read: 2,
                dropped: 1,
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::Marker];
        assert!(
            reason.contains("marker-not-adopted-overlapping-section")
                && reason.contains("Verse")
                && reason.contains("@0")
                && reason.contains("Intro")
                && reason.contains("0..7680"),
            "loss names marker, tick and existing section: {reason}"
        );
        // The whole batch must apply atomically onto the sectioned project.
        let mut applied = project.clone();
        for op in &plan.ops {
            op.apply(&mut applied)
                .unwrap_or_else(|err| panic!("planned op must apply: {op:?} -> {err:?}"));
        }
        assert_eq!(applied.sections.len(), project.sections.len() + 1);
    }

    /// 判据（T-FIX-2005325 修订）：**首轨**的 `FF 03` 优先采纳；同名的其它轨
    #[test]
    fn the_first_track_name_is_adopted_and_other_names_are_loud_losses() {
        let mut project = yeban_model::samples::filled_project();
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("有一条非 master 音轨");
        project.tracks.get_mut(&track_id).expect("目标音轨").name = "Original".to_owned();
        let options = MidiImportOptions {
            track_id: Some(track_id),
            clip_id: None,
            adopt_track_name: true,
            ..Default::default()
        };

        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::TrackName, 2);
        parsed.track_names = vec![
            track_name(0, 0, Some("Piano")),
            track_name(1, 0, Some("Piano")),
        ];
        let plan = plan_midi_import(&project, &parsed, &options).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTrackName { new_name, old_name, .. }
                    if new_name == "Piano" && old_name == "Original"
            )),
            "同名去重后恰一个名字 ⇒ 采用: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 2,
                dropped: 0,
            },
            "同名去重 = 两条都落地"
        );

        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::TrackName, 2);
        parsed.track_names = vec![
            track_name(0, 0, Some("Lead")),
            track_name(1, 0, Some("Bass")),
        ];
        let plan = plan_midi_import(&project, &parsed, &options).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTrackName { new_name, .. } if new_name == "Lead"
            )),
            "首轨名 Lead 必须落地: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 2,
                dropped: 1
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TrackName];
        assert!(
            reason.contains("Bass") && reason.contains("other tracks"),
            "原因必须点名被丢的第二轨名: {reason}"
        );

        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::TrackName, 3);
        parsed.track_names = vec![
            track_name(0, 0, Some("Piano")),
            track_name(1, 0, Some("")),
            track_name(2, 0, None),
        ];
        let plan = plan_midi_import(&project, &parsed, &options).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTrackName { new_name, .. } if new_name == "Piano"
            )),
            "唯一非空合法名字 ⇒ 采用"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 3,
                dropped: 2,
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TrackName];
        assert!(
            reason.contains("1 empty")
                && reason.contains("1 non-UTF-8")
                && reason.contains("other tracks"),
            "原因必须分别点名空名、非 UTF-8 与其它轨: {reason}"
        );
    }

    /// ISS-MY9ZE9RF-018D65: without `adopt_track_name` (the default), an
    /// existing destination track keeps its name; the source FF 03 is a
    /// loud loss, not a silent rename.
    #[test]
    fn existing_track_is_not_renamed_by_default() {
        let mut project = yeban_model::samples::filled_project();
        let track_id = *project
            .tracks
            .keys()
            .find(|id| **id != project.master_bus_track_id)
            .expect("有一条非 master 音轨");
        project.tracks.get_mut(&track_id).expect("目标音轨").name = "主音".to_owned();
        let options = MidiImportOptions {
            track_id: Some(track_id),
            clip_id: None,
            ..Default::default()
        };
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::TrackName, 1);
        parsed.track_names = vec![track_name(0, 0, Some("F0"))];
        let plan = plan_midi_import(&project, &parsed, &options).expect("有目标");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetTrackName { .. })),
            "既有轨不得被静默改名: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 1,
                dropped: 1
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::TrackName];
        assert!(
            reason.contains("F0") && reason.contains("not-adopted"),
            "{reason}"
        );
        assert!(plan.losses.is_consistent());
    }

    #[test]
    fn multi_track_midi_import_splits_subsequent_tracks_with_notes() {
        let project = yeban_model::samples::filled_project();
        let (dest_track, dest_clip) = destination(&project, &MidiImportOptions::default()).unwrap();

        let mut aux_events = crate::midi::MidiAuxEventCounts::default();
        aux_events.record(MidiAuxEventKind::TrackName);
        aux_events.record(MidiAuxEventKind::TrackName);

        let parsed = ParsedMidi {
            format: MidiFormat::Parallel,
            ppq: 960,
            tracks: 3,
            aux_events,
            tempos: Vec::new(),
            key_signatures: Vec::new(),
            invalid_key_signature_minor: Vec::new(),
            pitch_bends: Vec::new(),
            control_changes: Vec::new(),
            program_changes: Vec::new(),
            note_off_velocity_count: 0,
            track_names: vec![
                track_name(1, 0, Some("Lead Synth")),
                track_name(2, 0, Some("Sub Bass")),
            ],
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: Vec::new(),
            program_names: Vec::new(),
            markers: Vec::new(),
            end_tick: 960,
            notes: vec![
                ParsedNote {
                    track: 1,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 480,
                },
                ParsedNote {
                    track: 2,
                    channel: 1,
                    key: 36,
                    velocity: 90,
                    start_tick: 480,
                    end_tick: 960,
                },
            ],
            lyrics: Vec::new(),
            non_utf8_lyrics: 0,
            empty_lyrics: 0,
        };

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("多轨导入规划成功");

        let mut new_track_id = None;
        let mut new_clip_id = None;
        let mut has_routing = false;

        for op in &plan.ops {
            match op {
                Op::AddTrack { track, .. } => {
                    assert_eq!(track.name, "Sub Bass");
                    assert_eq!(track.kind, TrackKind::Midi);
                    assert!(
                        track.solo_safe,
                        "T-FIX-750：导入拆分出的新轨必须 solo_safe，否则 solo 工程里整条不可闻"
                    );
                    new_track_id = Some(track.id);
                }
                Op::AddClip { clip } => {
                    assert_eq!(clip.name, "Sub Bass");
                    new_clip_id = Some(clip.id);
                }
                Op::AddClipPlacement {
                    track_id,
                    placement,
                } => {
                    assert_eq!(Some(*track_id), new_track_id);
                    assert_eq!(Some(placement.clip_id), new_clip_id);
                    assert_eq!(placement.start_tick, 0);
                    assert_eq!(placement.duration_ticks, 960);
                }
                Op::ConnectRouting { edge } => {
                    assert_eq!(Some(edge.source_node), new_track_id);
                    assert_eq!(edge.destination_node, project.master_bus_track_id);
                    assert_eq!(edge.kind, RoutingKind::TrackToBus);
                    has_routing = true;
                }
                _ => {}
            }
        }

        assert!(new_track_id.is_some(), "必须发射 Op::AddTrack");
        assert!(new_clip_id.is_some(), "必须发射 Op::AddClip");
        assert!(has_routing, "必须发射 Op::ConnectRouting");

        let lead_note_op = plan
            .ops
            .iter()
            .find(|op| matches!(op, Op::AddNote { note, .. } if note.pitch == 60))
            .expect("Lead 音符操作必须存在");
        if let Op::AddNote {
            track_id, clip_id, ..
        } = lead_note_op
        {
            assert_eq!(*track_id, dest_track);
            assert_eq!(*clip_id, dest_clip);
        }

        let bass_in_add_note = plan.ops.iter().find_map(|op| match op {
            Op::AddNote {
                track_id,
                clip_id,
                note,
            } if note.pitch == 36 => Some((*track_id, *clip_id)),
            _ => None,
        });
        let bass_in_add_clip = plan.ops.iter().find_map(|op| match op {
            Op::AddClip { clip } => {
                if let ClipContent::Midi { notes } = &clip.content
                    && notes.values().any(|n| n.pitch == 36)
                {
                    new_track_id.map(|tid| (tid, clip.id))
                } else {
                    None
                }
            }
            _ => None,
        });
        let (bass_track, bass_clip) = bass_in_add_note
            .or(bass_in_add_clip)
            .expect("Bass note must exist in Op::AddNote or embedded in Op::AddClip");
        assert_eq!(Some(bass_track), new_track_id);
        assert_eq!(Some(bass_clip), new_clip_id);

        assert_eq!(plan.notes, 2);
        assert_eq!(plan.losses.track_partitions_dropped, 0);
        assert!(plan.losses.is_consistent());
    }

    #[test]
    fn multi_track_midi_import_when_split_disabled() {
        let project = yeban_model::samples::filled_project();
        let (dest_track, dest_clip) = destination(&project, &MidiImportOptions::default()).unwrap();

        let mut aux_events = crate::midi::MidiAuxEventCounts::default();
        aux_events.record(MidiAuxEventKind::TrackName);
        aux_events.record(MidiAuxEventKind::TrackName);

        let parsed = ParsedMidi {
            format: MidiFormat::Parallel,
            ppq: 960,
            tracks: 3,
            aux_events,
            tempos: Vec::new(),
            key_signatures: Vec::new(),
            invalid_key_signature_minor: Vec::new(),
            pitch_bends: Vec::new(),
            control_changes: Vec::new(),
            program_changes: Vec::new(),
            note_off_velocity_count: 0,
            track_names: vec![
                track_name(1, 0, Some("Lead Synth")),
                track_name(2, 0, Some("Sub Bass")),
            ],
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: Vec::new(),
            program_names: Vec::new(),
            markers: Vec::new(),
            end_tick: 960,
            notes: vec![
                ParsedNote {
                    track: 1,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 480,
                },
                ParsedNote {
                    track: 2,
                    channel: 1,
                    key: 36,
                    velocity: 90,
                    start_tick: 480,
                    end_tick: 960,
                },
            ],
            lyrics: Vec::new(),
            non_utf8_lyrics: 0,
            empty_lyrics: 0,
        };

        let options = MidiImportOptions {
            split_tracks: false,
            ..Default::default()
        };
        let plan = plan_midi_import(&project, &parsed, &options).expect("多轨导入规划成功");

        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::AddTrack { .. }
                    | Op::AddClip { .. }
                    | Op::AddClipPlacement { .. }
                    | Op::ConnectRouting { .. }
            )),
            "split_tracks = false 时不得发射新建轨操作"
        );

        for op in &plan.ops {
            if let Op::AddNote {
                track_id, clip_id, ..
            } = op
            {
                assert_eq!(*track_id, dest_track);
                assert_eq!(*clip_id, dest_clip);
            }
        }

        assert_eq!(plan.notes, 2);
        assert_eq!(plan.losses.track_partitions_dropped, 2);
        assert!(plan.losses.is_consistent());
    }

    #[test]
    fn multi_track_midi_import_fallback_track_name_when_no_meta() {
        let project = yeban_model::samples::filled_project();
        let parsed = ParsedMidi {
            format: MidiFormat::Parallel,
            ppq: 960,
            tracks: 2,
            aux_events: crate::midi::MidiAuxEventCounts::default(),
            tempos: Vec::new(),
            key_signatures: Vec::new(),
            invalid_key_signature_minor: Vec::new(),
            pitch_bends: Vec::new(),
            control_changes: Vec::new(),
            program_changes: Vec::new(),
            note_off_velocity_count: 0,
            track_names: Vec::new(), // 无轨名元事件
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: Vec::new(),
            program_names: Vec::new(),
            markers: Vec::new(),
            end_tick: 480,
            notes: vec![
                ParsedNote {
                    track: 0,
                    channel: 0,
                    key: 60,
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 480,
                },
                ParsedNote {
                    track: 1,
                    channel: 1,
                    key: 64,
                    velocity: 90,
                    start_tick: 0,
                    end_tick: 480,
                },
            ],
            lyrics: Vec::new(),
            non_utf8_lyrics: 0,
            empty_lyrics: 0,
        };

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default()).unwrap();
        let add_track_op = plan
            .ops
            .iter()
            .find(|op| matches!(op, Op::AddTrack { .. }))
            .expect("第二轨必须创建新音轨");
        if let Op::AddTrack { track, .. } = add_track_op {
            assert_eq!(track.name, "Track 2");
        }
    }

    /// ⭐ ADR-0013 D1/D2：拆分新建音轨的命名回退链
    #[test]
    fn split_track_naming_follows_the_adr_0013_fallback_chain() {
        let project = yeban_model::samples::filled_project();
        let note = |track: usize| ParsedNote {
            track,
            channel: 0,
            key: 60,
            velocity: 100,
            start_tick: 0,
            end_tick: 480,
        };
        let mut aux_events = crate::midi::MidiAuxEventCounts::default();
        for (kind, count) in [
            (MidiAuxEventKind::TrackName, 3),
            (MidiAuxEventKind::InstrumentName, 7),
            (MidiAuxEventKind::ProgramName, 4),
        ] {
            for _ in 0..count {
                aux_events.record(kind);
            }
        }
        let parsed = ParsedMidi {
            format: MidiFormat::Parallel,
            ppq: 960,
            tracks: 7,
            aux_events,
            tempos: Vec::new(),
            key_signatures: Vec::new(),
            invalid_key_signature_minor: Vec::new(),
            pitch_bends: Vec::new(),
            control_changes: Vec::new(),
            program_changes: Vec::new(),
            note_off_velocity_count: 0,
            track_names: vec![
                text_meta(3, 0, Some("Lead")),
                text_meta(5, 0, Some("")), // 空名 ⇒ 无效（D2）
                text_meta(5, 48, None),    // 非 UTF-8 ⇒ 无效（D2）
            ],
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: vec![
                text_meta(1, 0, Some("Violin I")),
                text_meta(3, 0, Some("Saw")),
                text_meta(4, 0, Some("A")),
                text_meta(4, 24, Some("B")), // 同类两个不同名字 ⇒ 歧义（D2）
                text_meta(5, 0, Some("Cello")),
                text_meta(6, 0, Some("A")),
                text_meta(6, 24, Some("B")), // 歧义
            ],
            program_names: vec![
                text_meta(2, 0, Some("Grand Piano")),
                text_meta(4, 0, Some("Brass")),
                text_meta(6, 0, Some("P1")),
                text_meta(6, 24, Some("P2")), // 歧义 ⇒ 机器兜底名
            ],
            markers: Vec::new(),
            end_tick: 480,
            notes: (0..7).map(note).collect(),
            lyrics: Vec::new(),
            non_utf8_lyrics: 0,
            empty_lyrics: 0,
        };

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default()).unwrap();
        let names: Vec<String> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddTrack { track, .. } => Some(track.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "Violin I".to_owned(),    // D1：无 FF 03，FF 04 次选生效
                "Grand Piano".to_owned(), // D1：无 FF 03/04，FF 08 末选生效
                "Lead".to_owned(),        // D1：FF 03 优先于 FF 04
                "Brass".to_owned(),       // D2：FF 04 歧义 ⇒ 降到 FF 08
                "Cello".to_owned(),       // D2：空 / 非 UTF-8 的 FF 03 不参与匹配
                "Track 7".to_owned(),     // 三级全歧义 ⇒ 机器兜底名（track_index + 1）
            ],
            "拆分新轨命名必须按 D1/D2 逐 MTrk 下标 1..6 发射"
        );

        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::InstrumentName],
            MidiLossCount {
                read: 7,
                dropped: 5,
            },
            "track 1（Violin I）与 track 5（Cello）各采纳 1 条 FF 04；其余 5 条（含歧义）全报丢"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::ProgramName],
            MidiLossCount {
                read: 4,
                dropped: 2,
            },
            "track 2（Grand Piano）与 track 4（Brass）各采纳 1 条 FF 08；track 6 的歧义两条报丢"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 3,
                dropped: 2,
            },
            "首轨沿用既有落点名：只有 `Lead` 落地，空名 / 非 UTF-8 报丢"
        );
        assert_eq!(
            plan.losses.aux_reasons[&MidiAuxEventKind::InstrumentName],
            static_loss_reason(MidiAuxEventKind::InstrumentName),
            "未被采纳的乐器名必须给出稳定原因"
        );
        assert_eq!(
            plan.losses.aux_reasons[&MidiAuxEventKind::ProgramName],
            static_loss_reason(MidiAuxEventKind::ProgramName),
            "未被采纳的程序名必须给出稳定原因"
        );
        assert!(plan.losses.is_consistent());
    }

    /// 判据（`#350`）：**唯一条 tick 0** 调号在空工程中落进 `project.key_signature`；等值时不发空操作。
    #[test]
    fn a_single_tick_zero_key_signature_is_adopted_in_empty_project() {
        let mut project = content_free_project();
        project.key_signature = None;
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::KeySignature, 1);
        parsed.key_signatures = vec![ParsedKeySignature {
            tick: 0,
            sharps_flats: 2, // D Major (2 升)
            is_minor: false,
        }];

        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetKeySignature {
                    old_key_signature: None,
                    new_key_signature: Some(KeySignature {
                        sharps_flats: 2,
                        is_minor: false,
                    }),
                }
            )),
            "唯一 tick 0 调号 ⇒ SetKeySignature None -> Some(2, false): {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::KeySignature].dropped,
            0,
            "落地的 key_signature 不是损失"
        );
        assert!(plan.losses.aux_reasons.is_empty(), "没有损失就没有原因");

        let mut same = project.clone();
        same.key_signature = Some(KeySignature {
            sharps_flats: 2,
            is_minor: false,
        });
        let plan = plan_midi_import(&same, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetKeySignature { .. })),
            "现值已等于文件值 ⇒ 不发空操作: {:?}",
            plan.ops
        );
    }

    /// M1-D11①（之二）：调号去重按**模型 tick**算，不是 SMF 原始 tick —— PPQ 1920 的
    #[test]
    fn key_signatures_collapsing_to_the_same_model_tick_are_adopted() {
        let mut project = content_free_project();
        project.key_signature = None;
        let mut parsed = two_notes(1920);
        parsed = recording(parsed, MidiAuxEventKind::KeySignature, 2);
        parsed.key_signatures = vec![
            ParsedKeySignature {
                tick: 0,
                sharps_flats: 2,
                is_minor: false,
            },
            ParsedKeySignature {
                tick: 1,
                sharps_flats: 2,
                is_minor: false,
            },
        ];
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetKeySignature {
                    new_key_signature: Some(KeySignature {
                        sharps_flats: 2,
                        is_minor: false,
                    }),
                    ..
                }
            )),
            "PPQ 1920 下 tick 0/1 同值调号都落模型 tick 0 ⇒ 应采纳：{:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::KeySignature].dropped,
            0,
            "合并采纳的调号不是损失"
        );
    }

    /// M1-D11①（之二的反面）：同一模型 tick 上两个**不同值**的调号仍是冲突，
    #[test]
    fn conflicting_key_signatures_at_the_same_model_tick_are_still_refused() {
        let mut project = content_free_project();
        project.key_signature = None;
        let mut parsed = two_notes(1920);
        parsed = recording(parsed, MidiAuxEventKind::KeySignature, 2);
        parsed.key_signatures = vec![
            ParsedKeySignature {
                tick: 0,
                sharps_flats: 2,
                is_minor: false,
            },
            ParsedKeySignature {
                tick: 1,
                sharps_flats: -3,
                is_minor: true,
            },
        ];
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("有目标");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetKeySignature { .. })),
            "同一模型 tick 上值冲突 ⇒ 不发 SetKeySignature：{:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::KeySignature].dropped,
            2,
            "冲突的两条都丢"
        );
    }

    /// 判据（`#350`）：非空工程保留原调号，文件里的调号作为响亮损失报出。
    #[test]
    fn a_non_empty_project_keeps_key_signature_and_reports_loss() {
        let mut project = yeban_model::samples::filled_project();
        project.key_signature = Some(KeySignature {
            sharps_flats: -1,
            is_minor: false,
        });
        assert!(!import_target_is_empty(&project), "filled 工程必须有内容");
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::KeySignature, 1);
        parsed.key_signatures = vec![ParsedKeySignature {
            tick: 0,
            sharps_flats: 3,
            is_minor: true, // F# minor
        }];

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("非空工程也能导入音符");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetKeySignature { .. })),
            "非空工程不得改全局调号: {:?}",
            plan.ops
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::KeySignature],
            MidiLossCount {
                read: 1,
                dropped: 1,
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::KeySignature];
        assert!(
            reason.contains("3 sf, minor=true @0")
                && reason.contains("already has content")
                && reason.contains("NOT written"),
            "调号原因必须点名值与 tick，并说明工程已有内容: {reason}"
        );
    }

    /// 判据（`#350`）：调号 map（多条调号或 tick > 0）与超界调号作为响亮损失报出。
    #[test]
    fn key_signature_map_and_out_of_range_are_loud_losses() {
        let project = content_free_project();

        let mut parsed_map = two_notes(960);
        parsed_map = recording(parsed_map, MidiAuxEventKind::KeySignature, 2);
        parsed_map.key_signatures = vec![
            ParsedKeySignature {
                tick: 0,
                sharps_flats: 0,
                is_minor: false,
            },
            ParsedKeySignature {
                tick: 960,
                sharps_flats: 1,
                is_minor: false,
            },
        ];
        let plan = plan_midi_import(&project, &parsed_map, &MidiImportOptions::default()).unwrap();
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetKeySignature { .. })),
            "调号 map 不得采纳"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::KeySignature],
            MidiLossCount {
                read: 2,
                dropped: 2,
            }
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::KeySignature];
        assert!(
            reason.contains("key-signature-map-not-representable")
                && reason.contains("0 sf (minor=false) @0")
                && reason.contains("1 sf (minor=false) @960"),
            "map 原因必须列出全部调号事件: {reason}"
        );

        let mut parsed_oor = two_notes(960);
        parsed_oor = recording(parsed_oor, MidiAuxEventKind::KeySignature, 1);
        parsed_oor.key_signatures = vec![ParsedKeySignature {
            tick: 0,
            sharps_flats: 8,
            is_minor: false,
        }];
        let plan = plan_midi_import(&project, &parsed_oor, &MidiImportOptions::default()).unwrap();
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetKeySignature { .. })),
            "超界调号不得采纳"
        );
        let reason = &plan.losses.aux_reasons[&MidiAuxEventKind::KeySignature];
        assert!(
            reason.contains("key-signature-out-of-model-range")
                && reason.contains("sharps_flats=8"),
            "超界原因必须点名: {reason}"
        );
    }

    /// ⭐ T-FIX-354 验收（主判据）：8 小节摆放 ＋ 16 小节 MIDI ⇒ 目标摆放必须
    #[test]
    fn a_sixteen_bar_midi_extends_an_eight_bar_placement() {
        const EIGHT_BARS: u64 = 8 * 3840;
        const SIXTEEN_BARS: u64 = 16 * 3840;
        let mut project = yeban_model::samples::filled_project();
        let (track_id, clip_id) =
            destination(&project, &MidiImportOptions::default()).expect("必须有目标");
        let placement = project
            .tracks
            .get_mut(&track_id)
            .expect("目标轨")
            .clips
            .values_mut()
            .find(|placement| placement.clip_id == clip_id)
            .expect("目标摆放");
        placement.duration_ticks = EIGHT_BARS;
        placement.loop_config = yeban_model::LoopConfig::default();

        let mut parsed = two_notes(960);
        parsed.notes = vec![ParsedNote {
            track: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            start_tick: 0,
            end_tick: SIXTEEN_BARS,
        }];
        parsed.end_tick = SIXTEEN_BARS;

        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("16 小节 MIDI 必须能计划");
        assert_eq!(
            plan.target_duration_ticks, EIGHT_BARS,
            "导入前摆放是 8 小节"
        );
        assert_eq!(
            plan.required_duration_ticks, SIXTEEN_BARS,
            "需要 16 小节才装得下"
        );
        assert_eq!(plan.notes, 1);
        assert_eq!(plan.audible_notes, 1, "扩展后这颗音符必须可听");
        assert_eq!(plan.clipped_notes, 0);
        let extension = plan
            .ops
            .iter()
            .find(|op| matches!(op, Op::SetClipPlacementDuration { .. }))
            .expect("摆放不够长 ⇒ 必须补扩展 op");
        assert!(
            matches!(
                extension,
                Op::SetClipPlacementDuration {
                    old_duration_ticks: EIGHT_BARS,
                    new_duration_ticks: SIXTEEN_BARS,
                    ..
                }
            ),
            "扩展 op 必须是 30720 → 61440: {extension:?}"
        );
        let ext_pos = plan
            .ops
            .iter()
            .position(|op| matches!(op, Op::SetClipPlacementDuration { .. }))
            .expect("扩展 op 位置");
        let note_pos = plan
            .ops
            .iter()
            .position(|op| matches!(op, Op::AddNote { .. }))
            .expect("AddNote 位置");
        assert!(
            ext_pos < note_pos,
            "扩展 op 必须在 AddNote 之前（先撑长再落音符）"
        );
    }

    /// ⭐ T-FIX-354：短 MIDI 不改变原摆放时长（`required` 以现有内容末端为准，
    #[test]
    fn a_short_midi_leaves_the_placement_duration_untouched() {
        let project = yeban_model::samples::filled_project();
        let parsed = two_notes(960);
        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("短 MIDI 必须能计划");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetClipPlacementDuration { .. })),
            "摆放本来就够长 ⇒ ⛔ 不发扩展 op"
        );
        assert_eq!(plan.target_duration_ticks, 3840, "filled 目标摆放是 4 小节");
        assert_eq!(
            plan.required_duration_ticks, 3360,
            "现有内容末端 3360 比导入的 960 更长 ⇒ 以现有为准"
        );
        assert_eq!((plan.audible_notes, plan.clipped_notes), (2, 0));
    }

    /// ⭐ T-FIX-354：拆分路径不受影响 —— 第 0 轨短音落目标片段，第 1 轨 16 小节
    #[test]
    fn split_tracks_are_sized_by_their_own_notes_not_by_the_destination() {
        let mut parsed = two_notes(960);
        parsed.tracks = 2;
        parsed.notes = vec![
            ParsedNote {
                track: 0,
                channel: 0,
                key: 60,
                velocity: 100,
                start_tick: 0,
                end_tick: 960,
            },
            ParsedNote {
                track: 1,
                channel: 0,
                key: 64,
                velocity: 100,
                start_tick: 0,
                end_tick: 16 * 3840,
            },
        ];
        parsed.end_tick = 16 * 3840;
        let project = yeban_model::samples::filled_project();
        let plan = plan_midi_import(&project, &parsed, &MidiImportOptions::default())
            .expect("双轨 MIDI 必须能计划");
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetClipPlacementDuration { .. })),
            "目标片段只收短音、拆分新摆放已按该轨音符末端取 ⇒ 谁都不用扩展"
        );
        assert_eq!(plan.target_duration_ticks, 3840);
        assert_eq!(plan.required_duration_ticks, 3360);
        assert_eq!(
            (plan.audible_notes, plan.clipped_notes),
            (2, 0),
            "拆分新摆放 61440 tick ⇒ 长音也可听"
        );
        let split_duration = plan
            .ops
            .iter()
            .find_map(|op| match op {
                Op::AddClipPlacement { placement, .. } => Some(placement.duration_ticks),
                _ => None,
            })
            .expect("拆分必须新建摆放");
        assert_eq!(
            split_duration,
            16 * 3840,
            "拆分新摆放的时值就是该轨音符末端"
        );
    }

    /// ⭐ T-FIX-2005325：导入时循环窗右端必须随 `requiredDurationTicks` 一起延长。
    #[test]
    fn importing_past_the_loop_end_extends_the_loop_window_to_the_required_duration() {
        let mut project = yeban_model::samples::filled_project();
        let (track_id, clip_id) =
            destination(&project, &MidiImportOptions::default()).expect("必须有目标");
        let placement = project
            .tracks
            .get_mut(&track_id)
            .expect("目标轨")
            .clips
            .values_mut()
            .find(|placement| placement.clip_id == clip_id)
            .expect("目标摆放");
        placement.duration_ticks = 3840;
        placement.loop_config = yeban_model::LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 1920,
        };
        let mut parsed = two_notes(960);
        parsed.notes = vec![ParsedNote {
            track: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            start_tick: 2000,
            end_tick: 2960,
        }];
        parsed.end_tick = 2960;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("计划");
        assert_eq!(plan.required_duration_ticks, 3360, "现有内容末端是 3360");
        assert_eq!(
            (plan.audible_notes, plan.clipped_notes),
            (1, 0),
            "循环窗延到 3360 后，起于 2000 的音符必须可听"
        );
        assert!(
            !plan
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetClipPlacementDuration { .. })),
            "摆放本就够长（3840 > 3360）⇒ 不发时长扩展"
        );
        let loop_op = plan
            .ops
            .iter()
            .find(|op| matches!(op, Op::SetClipPlacementLoop { .. }))
            .expect("循环窗不够长 ⇒ 必须发循环扩展 op");
        assert!(
            matches!(
                loop_op,
                Op::SetClipPlacementLoop {
                    old_loop_config,
                    new_loop_config,
                    ..
                } if old_loop_config.end_tick == 1920
                    && new_loop_config.enabled
                    && new_loop_config.start_tick == 0
                    && new_loop_config.end_tick == 3360
            ),
            "循环扩展必须是 0..1920 → 0..3360: {loop_op:?}"
        );
    }

    /// ⭐ T-FIX-2005325（Windows 实机复现的精确形状）：循环窗 `0..2880`、音符起于
    #[test]
    fn a_note_starting_at_the_old_loop_end_is_audible_after_import() {
        let mut project = yeban_model::samples::filled_project();
        let (track_id, clip_id) =
            destination(&project, &MidiImportOptions::default()).expect("必须有目标");
        let placement = project
            .tracks
            .get_mut(&track_id)
            .expect("目标轨")
            .clips
            .values_mut()
            .find(|placement| placement.clip_id == clip_id)
            .expect("目标摆放");
        placement.duration_ticks = 2880;
        placement.loop_config = yeban_model::LoopConfig {
            enabled: true,
            start_tick: 0,
            end_tick: 2880,
        };
        let mut parsed = two_notes(960);
        parsed.notes = vec![ParsedNote {
            track: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            start_tick: 2880,
            end_tick: 3360,
        }];
        parsed.end_tick = 3360;
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("计划");
        assert_eq!(
            (plan.audible_notes, plan.clipped_notes),
            (1, 0),
            "起于 2880 的音符必须在循环窗扩展后可听"
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetClipPlacementDuration {
                    old_duration_ticks: 2880,
                    new_duration_ticks: 3360,
                    ..
                }
            )),
            "摆放时值必须 2880 → 3360: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetClipPlacementLoop { new_loop_config, .. }
                    if new_loop_config.enabled
                        && new_loop_config.start_tick == 0
                        && new_loop_config.end_tick == 3360
            )),
            "循环窗必须 0..2880 → 0..3360: {:?}",
            plan.ops
        );
    }

    /// T-FIX-1010：tick > 0 的速度/拍号映射点必须带**真实** old_*（取自工程现有映射），
    #[test]
    fn tempo_and_meter_points_carry_real_old_values_and_drop_stale_points() {
        let mut project = content_free_project();
        project.tempo_map.insert(960, 140.0);
        project.tempo_map.insert(1920, 90.0);
        project.time_signature_map.insert(
            960,
            TimeSignature {
                numerator: 3,
                denominator: 4,
            },
        );
        project.time_signature_map.insert(
            1920,
            TimeSignature {
                numerator: 7,
                denominator: 8,
            },
        );
        let mut parsed = two_notes(960);
        parsed = recording(parsed, MidiAuxEventKind::Tempo, 1);
        parsed = recording(parsed, MidiAuxEventKind::TimeSignature, 1);
        parsed.tempos = vec![MidiTempo {
            tick: 960,
            microseconds_per_quarter: Some(400_000),
            numerator: Some(3),
            denominator_pow2: Some(2),
        }];
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("计划");
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 960, old_bpm: Some(old), new_bpm: Some(new) }
                    if (*old - 140.0).abs() < 1e-6 && (*new - 150.0).abs() < 1e-4
            )),
            "960 的 tempo 点必须带 old=140（工程现值）: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTempoPoint { tick: 1920, old_bpm: Some(old), new_bpm: None }
                    if (*old - 90.0).abs() < 1e-6
            )),
            "1920 的陈旧 tempo 点必须删除: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint {
                    tick: 960,
                    old_time_signature: Some(old),
                    new_time_signature: Some(new),
                } if old.numerator == 3 && new.numerator == 3
            )),
            "960 的拍号点必须带 old=3/4（工程现值）: {:?}",
            plan.ops
        );
        assert!(
            plan.ops.iter().any(|op| matches!(
                op,
                Op::SetTimeSignaturePoint {
                    tick: 1920,
                    old_time_signature: Some(old),
                    new_time_signature: None,
                } if old.numerator == 7
            )),
            "1920 的陈旧拍号点必须删除: {:?}",
            plan.ops
        );
    }

    /// T-FIX-1010：多轨拆分时主总线节点**只发一次**（旧写法在循环里按未变更的
    #[test]
    fn split_import_emits_the_master_routing_node_once() {
        let mut parsed = two_notes(960);
        parsed.tracks = 4;
        parsed.notes = (0..4)
            .flat_map(|track| {
                [ParsedNote {
                    track,
                    channel: 0,
                    key: 60 + u8::try_from(track).expect("track fits"),
                    velocity: 100,
                    start_tick: 0,
                    end_tick: 960,
                }]
            })
            .collect();
        parsed.end_tick = 960;
        let mut project = content_free_project();
        let master_id = project.master_bus_track_id;
        project
            .routing_graph
            .nodes
            .retain(|node| *node != master_id);
        project
            .routing_graph
            .edges
            .retain(|_, edge| edge.source_node != master_id && edge.destination_node != master_id);
        assert!(
            !project
                .routing_graph
                .nodes
                .contains(&project.master_bus_track_id),
            "夹具必须让主总线不在图里，才能暴露重复发射"
        );
        let plan =
            plan_midi_import(&project, &parsed, &MidiImportOptions::default()).expect("计划");
        let master_nodes = plan
            .ops
            .iter()
            .filter(|op| matches!(op, Op::AddRoutingNode { node } if *node == project.master_bus_track_id))
            .count();
        assert_eq!(
            master_nodes, 1,
            "主总线 AddRoutingNode 必须恰好一次，实测 {master_nodes}: {:?}",
            plan.ops
        );
    }

    /// M1-D11①：分轨采纳的 `FF 03` 轨名不得再计入 TrackName 损失 ——
    #[test]
    fn split_track_names_are_not_counted_as_lost() {
        let mut parsed = two_notes(960);
        parsed.tracks = 3;
        parsed.notes = (0..3)
            .map(|track| ParsedNote {
                track,
                channel: 0,
                key: 60 + u8::try_from(track).expect("track fits"),
                velocity: 100,
                start_tick: 0,
                end_tick: 960,
            })
            .collect();
        parsed.end_tick = 960;
        parsed.track_names = vec![
            track_name(0, 0, Some("Alpha")),
            track_name(1, 0, Some("Beta")),
            track_name(2, 0, Some("Gamma")),
        ];
        let parsed = recording(parsed, MidiAuxEventKind::TrackName, 3);
        let project = content_free_project();
        // adopt_track_name: 首轨名进目标轨是新建轨语义，显式 opt-in。
        let plan = plan_midi_import(
            &project,
            &parsed,
            &MidiImportOptions {
                adopt_track_name: true,
                ..Default::default()
            },
        )
        .expect("计划");
        let new_names: Vec<&str> = plan
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddTrack { track, .. } => Some(track.name.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            new_names.contains(&"Beta") && new_names.contains(&"Gamma"),
            "分轨必须采纳 Beta/Gamma 为新轨名：{new_names:?}"
        );
        assert_eq!(
            plan.losses.aux_events[&MidiAuxEventKind::TrackName],
            MidiLossCount {
                read: 3,
                dropped: 0,
            },
            "首轨 Alpha 进目标轨、分轨 Beta/Gamma 进新轨 ⇒ 三条都落地"
        );
    }

    /// M1-D11①（之三）：`model_note_span` 在 `start_tick == u64::MAX` 时不得溢出 ——
    #[test]
    fn model_note_span_saturates_at_u64_max() {
        let note = ParsedNote {
            track: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            start_tick: u64::MAX,
            end_tick: u64::MAX,
        };
        let (start, end) = model_note_span(&note, 960);
        assert_eq!(end - start, 1, "末端音符至少 1 tick：({start}, {end})");
    }
}

#[cfg(test)]
mod metadata_disclosure_regression_tests {
    use super::*;
    use crate::midi::{MidiAuxEventCounts, MidiFormat, ParsedKeySignature, ParsedTrackName};

    fn empty_parsed() -> ParsedMidi {
        ParsedMidi {
            format: MidiFormat::SingleTrack,
            ppq: 960,
            tracks: 1,
            aux_events: MidiAuxEventCounts::default(),
            tempos: Vec::new(),
            track_names: Vec::new(),
            copyrights: Vec::new(),
            texts: Vec::new(),
            instrument_names: Vec::new(),
            program_names: Vec::new(),
            markers: Vec::new(),
            end_tick: 0,
            notes: Vec::new(),
            lyrics: Vec::new(),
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

    #[test]
    fn invalid_ff59_minor_byte_is_a_loud_key_signature_loss() {
        let project = YebanProjectV1::default();
        let mut parsed = empty_parsed();
        parsed.aux_events.record(MidiAuxEventKind::KeySignature);
        parsed.key_signatures = vec![ParsedKeySignature {
            tick: 0,
            sharps_flats: 0,
            is_minor: true,
        }];
        parsed.invalid_key_signature_minor = vec![2];
        let adoption = adopt_key_signature(&parsed, &project, true);
        assert!(adoption.op.is_none(), "invalid mi byte must not be adopted");
        assert_eq!(adoption.dropped, 1);
        let reason = adoption.reason.expect("must disclose invalid mi byte");
        assert!(reason.contains("invalid-minor-byte"), "{reason}");
        assert!(reason.contains("[2]"), "{reason}");
    }

    #[test]
    fn musicxml_work_title_and_part_name_are_mapped_into_parsed_midi() {
        let xml = r#"<?xml version="1.0"?>
<score-partwise>
  <work><work-title>My Work</work-title></work>
  <part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
  <part id="P1"><measure number="1">
    <attributes><divisions>1</divisions></attributes>
    <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note>
  </measure></part>
</score-partwise>"#;
        let score = crate::musicxml::parse_musicxml(xml.as_bytes()).expect("parse musicxml");
        assert_eq!(score.work_title.as_deref(), Some("My Work"));
        assert_eq!(score.parts[0].name, "Piano");
        let parsed = crate::musicxml::score_to_parsed_midi(&score);
        assert!(
            parsed
                .texts
                .iter()
                .any(|event| event.text.as_deref() == Some("My Work")),
            "work-title must reach parsed texts: {:?}",
            parsed.texts
        );
        assert!(
            parsed
                .track_names
                .iter()
                .any(|event| event.text.as_deref() == Some("Piano")),
            "part-name must reach parsed track_names: {:?}",
            parsed.track_names
        );
        let project = YebanProjectV1 {
            title: String::new(),
            ..YebanProjectV1::default()
        };
        let adoption = adopt_title(&parsed, &project, true);
        assert!(
            matches!(adoption.op, Some(Op::SetTitle { new_title, .. }) if new_title == "My Work"),
            "empty project must adopt work-title: {:?}",
            adoption.reason
        );
    }

    #[test]
    fn blocked_title_adoption_is_disclosed_instead_of_silent() {
        let project = YebanProjectV1 {
            title: "Existing".to_owned(),
            ..YebanProjectV1::default()
        };
        let mut parsed = empty_parsed();
        parsed.texts = vec![ParsedTrackName {
            track: 0,
            tick: 0,
            text: Some("New Title".to_owned()),
        }];
        let adoption = adopt_title(&parsed, &project, true);
        assert!(adoption.op.is_none());
        assert_eq!(adoption.dropped, 1);
        assert!(
            adoption
                .reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("title-not-adopted")),
            "{:?}",
            adoption.reason
        );
    }
}

#[cfg(test)]
mod program_change_roundtrip_tests {
    use super::*;
    use yeban_model::TrackKind;

    #[test]
    fn stored_program_change_survives_roundtrip_without_name_guess() {
        for (name, program) in [("Lead Synth", 0u8), ("Bass DI", 33u8)] {
            let mut project = yeban_model::samples::demo_project();
            let master = project.master_bus_track_id;
            let target = project
                .tracks
                .values_mut()
                .find(|track| track.id != master && track.kind == TrackKind::Midi)
                .expect("演示工程必须有 MIDI 轨");
            target.name = name.to_owned();
            target.midi_program = Some(program);
            let export = crate::export::export_from_project(&project).expect("导出投影");
            let bytes = export.to_smf_bytes().expect("SMF 编码");
            let parsed = crate::midi::parse_smf(&bytes).expect("SMF 回读");
            assert!(
                parsed
                    .program_changes
                    .iter()
                    .any(|change| change.program == program),
                "{name}: 导出必须保留存储的 Program Change {program}，实际 {:?}",
                parsed.program_changes
            );
            let mut dest = content_free_project();
            let plan =
                plan_midi_import(&dest, &parsed, &MidiImportOptions::default()).expect("导入规划");
            let attached = plan.ops.iter().any(|op| match op {
                Op::SetTrackMidiProgram {
                    new_program: Some(value),
                    ..
                } => *value == program,
                Op::AddTrack { track, .. } => track.midi_program == Some(program),
                _ => false,
            });
            assert!(
                attached,
                "{name}: 导入必须把 Program Change {program} 写回轨道"
            );
            let _ = &mut dest;
        }
    }
}
