//! ISS-MX333F5Y-EBB0D5：MusicXML / `.mxl` → 工程音符的**最小导入接线**。
//!
//! 解析层住在 `yeban-midi`（`parse_musicxml` / `parse_mxl`，97 条判据已存在）；
//! 本模块只做应用侧的"文件 → 已解析分数 → 模型音符"一段，⛔ 不复制解析逻辑。
//!
//! T-FIX-2005996：此前本模块只有 `read_score` / `score_to_notes` 两个
//! 纯函数，全仓没有任何调用方（CLI / MCP / GUI 全是零接线）。
//! 本单补上应用入口：把已解析分数经
//! `yeban_midi::musicxml::score_to_parsed_midi` 合成一份
//! [`ParsedMidi`]，复用 `yeban_midi::import::plan_midi_import`
//!（与 `--import-midi` 同一条落点选择 T-FIX-355、摆放扩展
//! T-FIX-354、可听/裁剪读数），经 [`UndoPort`] 一次提交。
//!
//! 落点口径（与 `--import-midi` 缺省一致）：全部音符合成**单轨**
//!（`ParsedMidi::format = SingleTrack`，`track = 0`），落第一条带
//! MIDI 片段的非 master 轨；无落点时沿用 T-FIX-720 的自建空落点
//! 路径（改编自 `crate::import_midi::import_midi_bytes`）。
//! 部件名不参与分轨（`score_to_notes` 本就是扁平化提取）；
//! 速度/拍号沿用 `score.tempos`（与 `parse_smf` 的 R5 口径一致），
//! 由 `plan_midi_import` 落进工程。
//!
//! 提交来源：[`OpOrigin::Import`]（"外部工程/格式导入"），⛔ 不是
//! `MidiInput`（那是 `--import-midi` / 硬件 MIDI 的来源标签）。

use std::path::Path;

use yeban_midi::import::{
    MODEL_PPQ, MidiImportError, MidiImportLosses, MidiImportOptions, MidiImportPlan,
    MidiLyricCounts, plan_midi_import,
};
use yeban_midi::midi::ParsedMidi;
use yeban_midi::musicxml::MusicXmlScore;
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, MidiNote, Op, OpOrigin, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};

use crate::undo::UndoPort;

/// 读文件并按扩展名选 `.mxl`（zip 容器）或 `.musicxml`（纯 XML）解析。
///
/// # Errors
///
/// 读盘失败 / 解析失败时返回可读原因；⛔ 不静默降级成空谱。
pub fn read_score(path: &Path) -> Result<MusicXmlScore, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("读取 `{}` 失败: {error}", path.display()))?;
    let is_mxl = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mxl"));
    if is_mxl {
        yeban_midi::mxl::parse_mxl(&bytes)
            .map_err(|error| format!("解析 `{}` 的 MXL 容器失败: {error}", path.display()))
    } else {
        yeban_midi::musicxml::parse_musicxml(&bytes)
            .map_err(|error| format!("解析 `{}` 失败: {error}", path.display()))
    }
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
            Self::Parse(detail) => write!(f, "MusicXML 解析失败：{detail}"),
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
    /// CLI 回执 `· 下一步：…` 共用）。
    #[must_use]
    pub const fn next_action(&self) -> &'static str {
        match self {
            Self::Parse(_) => "确认文件是 .musicxml / .mxl；如仍失败，请从源软件重新导出后再试",
            Self::Import(error) => error.next_action(),
        }
    }
}

/// T-FIX-2005996：一次 MusicXML 导入的结果（与 `MidiImportReport`
/// 同形状，来源固定为 [`OpOrigin::Import`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlImportReport {
    /// 导入的文件路径（`import_musicxml_score` 不填，由
    /// [`import_musicxml_file`] 补）。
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
    /// 本次导入提交的 commit id。
    pub commit: EntityId,
    /// 本次提交的来源（恒为 [`OpOrigin::Import`]）。
    pub origin: OpOrigin,
    /// 歌词的读取／归属／丢弃读数（MusicXML 无歌词事件，恒为零）。
    pub lyrics: MidiLyricCounts,
    /// 逐类丢失读数。
    pub losses: MidiImportLosses,
}

/// T-FIX-2005996：`imported-musicxml:` 回执行（CLI 批处理与 GUI
/// 回执共用；与 `exported-midi:` / `imported-midi:` 同格式族）。
#[must_use]
pub fn imported_musicxml_line(report: &MusicXmlImportReport) -> String {
    format!(
        "imported-musicxml: path={} notes={} audibleNotes={} clippedNotes={} \
         targetDurationTicks={} requiredDurationTicks={} track={} clip={} \
         commit={} origin=import {}",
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
        report.losses.loss_detail(),
    )
}

/// T-FIX-2005996：从已解析的乐谱导入（MCP `apply` 与 GUI
/// 回执共用；文件路径由调用方另行记录）。
///
/// # Errors
///
/// 无音符（[`MidiImportError::Empty`]）＋ [`plan_midi_import`] 的
/// 全部失败 ＋ 提交拒绝。
pub fn import_musicxml_score(
    port: &UndoPort,
    score: &MusicXmlScore,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    import_musicxml_score_with_options(port, score, &MidiImportOptions::default(), now_ms)
}

/// T-FIX-2005996：从已解析的乐谱导入（带调用方选项；GUI 路径）。
///
/// 与 [`import_musicxml_score`] 同一实现，只多一个 `options` 参数：GUI 把用户当前
/// 选中的轨 / 片段传进来（T-FIX-355，`import-midi` 的 GUI 接线同一条规则），
/// 而不是永远用「第一条非主轨的第一个摆放」。
///
/// # Errors
///
/// 无音符（[`MidiImportError::Empty`]）＋ [`plan_midi_import`] 的
/// 全部失败 ＋ 提交拒绝。
pub fn import_musicxml_score_with_options(
    port: &UndoPort,
    score: &MusicXmlScore,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    let parsed = yeban_midi::musicxml::score_to_parsed_midi(score);
    if parsed.notes.is_empty() {
        return Err(MidiImportError::Empty("MusicXML 乐谱里没有音符".to_owned()).into());
    }
    let plan = port
        .with_project(
            |project| match plan_midi_import(project, &parsed, options) {
                Ok(plan) => Ok(plan),
                Err(MidiImportError::NoDestination(no_destination)) => {
                    plan_with_auto_destination(project, &parsed, options, no_destination)
                }
                Err(error) => Err(error),
            },
        )
        .ok_or_else(|| MidiImportError::Refused("撤销端口此刻没有活跃工程".to_owned()))??;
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
        commit,
        origin: OpOrigin::Import,
        lyrics: plan.lyrics,
        losses: plan.losses,
    })
}

/// T-FIX-2005996：从文件导入（CLI 路径）。
///
/// # Errors
///
/// 读文件/解析失败（[`MusicXmlImportError::Parse`]）＋
/// [`import_musicxml_score`] 的全部失败。
pub fn import_musicxml_file(
    port: &UndoPort,
    path: &Path,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    import_musicxml_file_with_options(port, path, &MidiImportOptions::default(), now_ms)
}

/// T-FIX-2005996：从文件导入（带调用方选项；GUI 路径）。
///
/// 与 [`import_musicxml_file`] 同一实现，只多一个 `options` 参数（见
/// [`import_musicxml_score_with_options`]）。
///
/// # Errors
///
/// 读文件/解析失败（[`MusicXmlImportError::Parse`]）＋
/// [`import_musicxml_score_with_options`] 的全部失败。
pub fn import_musicxml_file_with_options(
    port: &UndoPort,
    path: &Path,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MusicXmlImportReport, MusicXmlImportError> {
    let score = read_score(path).map_err(MusicXmlImportError::Parse)?;
    let mut report = import_musicxml_score_with_options(port, &score, options, now_ms)?;
    report.path = Some(path.to_path_buf());
    Ok(report)
}

/// T-FIX-720 的自建空落点路径（改编自
/// `crate::import_midi::import_midi_bytes`，仅两处不同：
/// 片段名是 `Imported MusicXML`；`split_tracks` 沿用调用方缺省）。
///
/// 触发条件：`plan_midi_import` 报 `NoDestination`（目标轨是空轨
/// 或工程里没有可落的片段）。已有摆放的轨不在这里被改写。
fn plan_with_auto_destination(
    project: &YebanProjectV1,
    parsed: &ParsedMidi,
    options: &MidiImportOptions,
    no_destination: String,
) -> Result<MidiImportPlan, MidiImportError> {
    // 没有可用空轨时，只有"工程里根本没有非 master 音轨"才自建一条
    // MIDI 轨（真正的空工程）；已有非 master 轨但每条都有摆放时，
    // 仍按原样响亮拒绝，⛔ 不为了导入悄悄多造一条轨。
    let existing_track = auto_track_for_empty_destination(project, options);
    let (auto_track, mut created_ops) = match existing_track {
        Some(track) => (track, Vec::new()),
        None if project
            .tracks
            .keys()
            .all(|id| *id == project.master_bus_track_id) =>
        {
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
            ops.push(Op::AddTrack {
                track: TrackV3 {
                    id: track_id,
                    name: "MIDI 1".to_owned(),
                    kind: TrackKind::Midi,
                    solo_safe: true,
                    ..TrackV3::default()
                },
                index: None,
            });
            ops.push(Op::AddRoutingNode { node: track_id });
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
    // 新建轨的完整定义已经在 `created_ops` 里；这里只把影子轨塞进
    // 纯映射的只读快照，让 `plan_midi_import` 能看见落点。
    patched.tracks.entry(auto_track).or_insert_with(|| TrackV3 {
        id: auto_track,
        name: "MIDI 1".to_owned(),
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
    };
    let mut auto_plan = plan_midi_import(&patched, parsed, &auto_options)?;
    auto_plan.ops.splice(0..0, created_ops);
    Ok(auto_plan)
}

/// 空轨无落点时，找一条**可以自建落点**的轨：显式轨必须真的存在且没有任何
/// 摆放；缺省时取第一条非 master、没有任何摆放的音轨。已有摆放的轨不在这里
/// 被改写（正常 `destination` 已成功，根本不会走到本函数）。
fn auto_track_for_empty_destination(
    project: &YebanProjectV1,
    options: &MidiImportOptions,
) -> Option<EntityId> {
    if let Some(track_id) = options.track_id {
        return project
            .tracks
            .get(&track_id)
            .filter(|track| track.clips.is_empty())
            .map(|_| track_id);
    }
    project
        .tracks
        .iter()
        .filter(|(id, _)| **id != project.master_bus_track_id)
        .find(|(_, track)| track.clips.is_empty())
        .map(|(id, _)| *id)
}
