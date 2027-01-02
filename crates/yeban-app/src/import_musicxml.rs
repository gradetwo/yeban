//! ISS-MX333F5Y-EBB0D5：MusicXML / `.mxl` → 工程音符的**最小导入接线**。

use std::path::Path;

use yeban_midi::import::{
    MODEL_PPQ, MidiImportError, MidiImportLosses, MidiImportOptions, MidiImportPlan,
    MidiLyricCounts, created_tracks_and_clips, destination_existing_notes, plan_midi_import,
};
use yeban_midi::midi::ParsedMidi;
use yeban_midi::musicxml::{MusicXmlImportReport as MusicXmlSkips, MusicXmlScore};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MidiNote, Op, OpOrigin, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};

use crate::undo::UndoPort;

/// 读文件并按扩展名选 `.mxl`（zip 容器）或 `.musicxml`（纯 XML）解析。
///
/// ⭐ T-FIX-2017018：**带着解析层的跳过回执一起返回**——跳过元素绝不静默丢弃。
pub fn read_score_with_report(path: &Path) -> Result<(MusicXmlScore, MusicXmlSkips), String> {
    // ISS-MYBOSQ0J-C30580：读入前先按文件体积拒绝超限输入（纯 .musicxml 与
    // .mxl 压缩文件同口径 32 MiB，与 MCP read_bounded 一致），不得把几十 MB
    // 甚至更大的文件整份读进内存再解析；.mxl 解压后另有条目上限把关。
    let max = yeban_midi::musicxml::MAX_MUSICXML_BYTES as u64;
    if let Ok(metadata) = std::fs::metadata(path)
        && metadata.len() > max
    {
        return Err(format!(
            "`{}` 有 {} 字节，超过 MusicXML 导入上限 {max} 字节（32 MiB），拒绝导入",
            path.display(),
            metadata.len()
        ));
    }
    // 元数据与读取之间文件仍可能被换大：有界读兜底，至多读上限 + 1 字节。
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| {
            std::io::Read::read_to_end(&mut std::io::Read::take(file, max + 1), &mut bytes)
        })
        .map_err(|error| format!("failed to read `{}`: {error}", path.display()))?;
    if bytes.len() as u64 > max {
        return Err(format!(
            "`{}` 超过 MusicXML 导入上限 {max} 字节（32 MiB），拒绝导入",
            path.display()
        ));
    }
    let is_mxl = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mxl"));
    if is_mxl {
        yeban_midi::mxl::parse_mxl_with_report(&bytes)
            .map_err(|error| format!("解析 `{}` 的 MXL 容器失败: {error}", path.display()))
    } else {
        yeban_midi::musicxml::parse_musicxml_with_report(&bytes)
            .map_err(|error| format!("解析 `{}` 失败: {error}", path.display()))
    }
}

/// 只要乐谱、丢掉跳过回执的读法（⛔ 仅限自带回执的调用方；新代码用
/// [`read_score_with_report`]，跳过元素不许静默）。
pub fn read_score(path: &Path) -> Result<MusicXmlScore, String> {
    read_score_with_report(path).map(|(score, _skips)| score)
}

/// 把已解析分数按部件顺序摊成模型音符（960 PPQ 原样、力度原样）。
#[must_use]
pub fn score_to_notes(score: &MusicXmlScore) -> Vec<MidiNote> {
    score
        .parts
        .iter()
        .flat_map(|part| part.notes.iter())
        .map(|note| {
            let mut midi = MidiNote::new(
                EntityId::new(),
                note.start_tick,
                note.key,
                note.duration_ticks,
            );
            midi.velocity = note.velocity;
            midi.channel = None;
            midi
        })
        .collect()
}

/// T-FIX-2005996：MusicXML 导入的失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicXmlImportError {
    /// 文件解析失败（`read_score` 的错误文本原样透传）。
    Parse(String),
    /// 规划/提交失败（复用 [`MidiImportError`] 的全部变体）。
    Import(MidiImportError),
}

impl std::fmt::Display for MusicXmlImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(detail) => write!(f, "{}", crate::trf!("MusicXML 解析失败：{}", detail)),
            Self::Import(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for MusicXmlImportError {}

impl From<MidiImportError> for MusicXmlImportError {
    fn from(error: MidiImportError) -> Self {
        Self::Import(error)
    }
}

impl MusicXmlImportError {
    /// 下一步（与 `MidiImportError::next_action` 同一条人话口径；
    /// T-FIX-2017205：走九语词表，不再硬编码中文返回值）。
    #[must_use]
    pub fn next_action(&self) -> String {
        match self {
            Self::Parse(_) => {
                crate::tr!("确认文件是 .musicxml / .mxl；如仍失败，请从源软件重新导出后再试")
            }
            Self::Import(error) => crate::i18n::tr(error.next_action()),
        }
    }
}

/// T-FIX-2005996：一次 MusicXML 导入的结果（与 `MidiImportReport`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlImportReport {
    /// 导入的文件路径（`import_musicxml_score` 不填，由
    pub path: Option<std::path::PathBuf>,
    /// 导入的音符条数。
    pub notes: usize,
    /// 导入后实际可听的音符条数（`notes` 的子集）。
    pub audible_notes: usize,
    /// 导入后一遍都排不出来的音符条数（`notes - audible_notes`）。
    pub clipped_notes: usize,
    /// 目标摆放导入前的时长（tick）。
    pub target_duration_ticks: u64,
    /// 目标摆放容纳全部内容所需的最小长度（tick）。
    pub required_duration_ticks: u64,
    /// 目标音轨。
    pub track_id: EntityId,
    /// 目标片段。
    pub clip_id: EntityId,
    /// 本次导入真正新建的音轨数。
    pub created_tracks: usize,
    /// 本次导入真正新建的片段数。
    pub created_clips: usize,
    /// 本次导入提交的 commit id。
    pub commit: EntityId,
    /// 本次提交的来源（恒为 [`OpOrigin::Import`]）。
    pub origin: OpOrigin,
    /// 歌词的读取／归属／丢弃读数（MusicXML 无歌词事件，恒为零）。
    pub lyrics: MidiLyricCounts,
    /// 逐类丢失读数。
    pub losses: MidiImportLosses,
    /// ⭐ T-FIX-2017018：解析期被跳过元素的回执（类数/次数/逐类明细）。
    pub skips: MusicXmlSkips,
}

/// ⭐ T-FIX-2017018：解析回执 → GUI 回执载体的**唯一**换算点。
#[must_use]
pub fn gui_skip_summary(
    skips: &MusicXmlSkips,
) -> Option<crate::import_midi::ImportSkippedElements> {
    if skips.is_empty() {
        return None;
    }
    Some(crate::import_midi::ImportSkippedElements {
        classes: skips.skipped_element_count(),
        occurrences: skips.skipped_occurrences(),
        ignored_classes: skips.ignored.len(),
        ignored_occurrences: skips.ignored_occurrences(),
        unsupported_classes: skips.unsupported.len(),
        unsupported_occurrences: skips.unsupported_occurrences(),
        ignored_detail: skips.ignored_detail(),
        unsupported_detail: skips.unsupported_detail(),
        detail: skips.detail(),
    })
}

/// T-FIX-2005996：`imported-musicxml:` 回执行（CLI 批处理与 GUI
#[must_use]
pub fn imported_musicxml_line(report: &MusicXmlImportReport) -> String {
    format!(
        "imported-musicxml: path={} notes={} audibleNotes={} clippedNotes={} \
         targetDurationTicks={} requiredDurationTicks={} track={} clip={} \
         commit={} origin=import skippedElements={} skippedOccurrences={} \
         skippedDetail=\"{}\" {}",
        report
            .path
            .as_ref()
            .map_or_else(|| "-".to_owned(), |path| path.display().to_string()),
        report.notes,
        report.audible_notes,
        report.clipped_notes,
        report.target_duration_ticks,
        report.required_duration_ticks,
        report.track_id,
        report.clip_id,
        report.commit,
        report.skips.skipped_element_count(),
        report.skips.skipped_occurrences(),
        report.skips.detail(),
        report.losses.loss_detail(),
    )
}

/// T-FIX-2005996：从已解析的乐谱导入（MCP `apply` 与 GUI
pub fn import_musicxml_score(
    port: &UndoPort,
    score: &MusicXmlScore,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    import_musicxml_score_with_options(port, score, &MidiImportOptions::default(), now_ms)
}

/// T-FIX-2005996：从已解析的乐谱导入（带调用方选项；GUI 路径）。
pub fn import_musicxml_score_with_options(
    port: &UndoPort,
    score: &MusicXmlScore,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    import_musicxml_score_with_options_and_skips(
        port,
        score,
        &MusicXmlSkips::default(),
        options,
        now_ms,
    )
}

/// ⭐ T-FIX-2017018：带解析期跳过回执的核心入口（GUI/CLI 文件路径都走它）。
pub fn import_musicxml_score_with_options_and_skips(
    port: &UndoPort,
    score: &MusicXmlScore,
    skips: &MusicXmlSkips,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    let parsed = yeban_midi::musicxml::score_to_parsed_midi(score);
    if parsed.notes.is_empty() {
        return Err(MidiImportError::Empty("MusicXML 乐谱里没有音符".to_owned()).into());
    }
    let plan = port
        .with_project(|project| {
            // Same non-empty-destination guard as MIDI import
            // (ISS-MY9ZE8AY-0A20F0): never silently merge into an existing
            // non-empty clip; explicit track refuses, otherwise auto-create.
            let dest_existing = if options.clip_id.is_none() {
                destination_existing_notes(project, options).unwrap_or(0)
            } else {
                0
            };
            let initial = if dest_existing > 0 && options.track_id.is_some() {
                Err(MidiImportError::Refused(format!(
                    "destination track already contains {dest_existing} notes; \
                     importing onto it would silently merge/stack at tick 0"
                )))
            } else if dest_existing > 0 {
                Err(MidiImportError::NoDestination(format!(
                    "default destination clip already contains {dest_existing} notes"
                )))
            } else {
                plan_midi_import(project, &parsed, options)
            };
            match initial {
                Ok(plan) => Ok(plan),
                Err(MidiImportError::NoDestination(no_destination)) => {
                    plan_with_auto_destination(project, &parsed, options, no_destination)
                }
                Err(error) => Err(error),
            }
        })
        .ok_or_else(|| MidiImportError::Refused("撤销端口此刻没有活跃工程".to_owned()))??;
    let (created_tracks, created_clips) = created_tracks_and_clips(&plan.ops);
    let commit = port
        .commit_ops_with_origin(now_ms, OpOrigin::Import, "import musicxml", plan.ops)
        .map_err(|refusal| MidiImportError::Refused(refusal.to_string()))?;
    Ok(MusicXmlImportReport {
        path: None,
        notes: plan.notes,
        audible_notes: plan.audible_notes,
        clipped_notes: plan.clipped_notes,
        target_duration_ticks: plan.target_duration_ticks,
        required_duration_ticks: plan.required_duration_ticks,
        track_id: plan.track_id,
        clip_id: plan.clip_id,
        created_tracks,
        created_clips,
        commit,
        origin: OpOrigin::Import,
        lyrics: plan.lyrics,
        losses: plan.losses,
        skips: skips.clone(),
    })
}

/// T-FIX-2005996：从文件导入（CLI 路径）。
pub fn import_musicxml_file(
    port: &UndoPort,
    path: &Path,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    import_musicxml_file_with_options(port, path, &MidiImportOptions::default(), now_ms)
}

/// T-FIX-2005996：从文件导入（带调用方选项；GUI 路径）。
pub fn import_musicxml_file_with_options(
    port: &UndoPort,
    path: &Path,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    let (score, skips) = read_score_with_report(path).map_err(MusicXmlImportError::Parse)?;
    let mut report =
        import_musicxml_score_with_options_and_skips(port, &score, &skips, options, now_ms)?;
    report.path = Some(path.to_path_buf());
    Ok(report)
}

/// T-FIX-720 的自建空落点路径（改编自
fn plan_with_auto_destination(
    project: &YebanProjectV1,
    parsed: &ParsedMidi,
    options: &MidiImportOptions,
    no_destination: String,
) -> Result<MidiImportPlan, MidiImportError> {
    let existing_track = auto_track_for_empty_destination(project, options);
    let adopt_track_name = existing_track.is_none();
    let (auto_track, mut created_ops) = match existing_track {
        Some(track) => (track, Vec::new()),
        None if options.track_id.is_none() => {
            let track_id = EntityId::new();
            let mut ops = Vec::new();
            if !project
                .routing_graph
                .nodes
                .contains(&project.master_bus_track_id)
            {
                ops.push(Op::AddRoutingNode {
                    node: project.master_bus_track_id,
                });
            }
            let number = project.tracks.len();
            ops.push(Op::AddTrack {
                track: TrackV3 {
                    id: track_id,
                    name: format!("MIDI {number}"),
                    kind: TrackKind::Midi,
                    solo_safe: true,
                    ..TrackV3::default()
                },
                index: None,
            });
            ops.push(Op::AddRoutingNode { node: track_id });
            ops.push(Op::InsertDevice {
                track_id,
                slot_index: 0,
                device: yeban_model::builtin_instrument::builtin_instrument_device(EntityId::new()),
            });
            ops.push(Op::ConnectRouting {
                edge: RoutingEdge {
                    id: EntityId::new(),
                    source_node: track_id,
                    destination_node: project.master_bus_track_id,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            });
            (track_id, ops)
        }
        None => return Err(MidiImportError::NoDestination(no_destination)),
    };
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    let entry = ClipPoolEntry {
        id: clip_id,
        name: "Imported MusicXML".to_owned(),
        content: ClipContent::Midi {
            notes: std::collections::BTreeMap::new(),
        },
    };
    let span_ticks = parsed
        .notes
        .iter()
        .map(|note| note.end_tick)
        .max()
        .unwrap_or(0);
    let source_ppq = u64::from(parsed.ppq.max(1));
    let span_in_model = span_ticks
        .saturating_mul(MODEL_PPQ)
        .saturating_add(source_ppq - 1)
        / source_ppq;
    let placement = ClipPlacement {
        id: placement_id,
        clip_id,
        start_tick: 0,
        duration_ticks: span_in_model.max(MODEL_PPQ),
        ..ClipPlacement::default()
    };
    let mut patched = project.clone();
    patched.clip_pool.insert(clip_id, entry.clone());
    patched.tracks.entry(auto_track).or_insert_with(|| TrackV3 {
        id: auto_track,
        name: format!("MIDI {}", project.tracks.len()),
        kind: TrackKind::Midi,
        solo_safe: true,
        ..TrackV3::default()
    });
    patched
        .tracks
        .get_mut(&auto_track)
        .expect("自建落点的轨必须在工程里")
        .clips
        .insert(placement_id, placement);
    created_ops.push(Op::AddClip { clip: entry });
    created_ops.push(Op::AddClipPlacement {
        track_id: auto_track,
        placement,
    });
    let auto_options = MidiImportOptions {
        track_id: Some(auto_track),
        clip_id: Some(clip_id),
        split_tracks: options.split_tracks,
        adopt_track_name,
    };
    let mut auto_plan = plan_midi_import(&patched, parsed, &auto_options)?;
    auto_plan.ops.splice(0..0, created_ops);
    Ok(auto_plan)
}

/// 空轨无落点时，找一条**可以自建落点**的轨：显式轨必须真的存在且没有任何
fn auto_track_for_empty_destination(
    project: &YebanProjectV1,
    options: &MidiImportOptions,
) -> Option<EntityId> {
    if let Some(track_id) = options.track_id {
        return project
            .tracks
            .get(&track_id)
            .filter(|track| {
                track.clips.is_empty()
                    && track.kind == yeban_model::TrackKind::Midi
                    && track_id != project.master_bus_track_id
            })
            .map(|_| track_id);
    }
    project
        .tracks
        .iter()
        .filter(|(id, track)| {
            **id != project.master_bus_track_id && track.kind == yeban_model::TrackKind::Midi
        })
        .find(|(_, track)| track.clips.is_empty())
        .map(|(id, _)| *id)
}
