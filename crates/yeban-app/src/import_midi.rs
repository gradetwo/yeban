//! MIDI 文件**导入**：把一段 SMF 里的音符变成工程里的**真实编辑操作**，并如实标注来源。
//!
//! ## 物理架构与纯映射下移 (`[ARCH-EXT-002]`, `#344`)
//!
//! SMF 纯映射（[`plan_midi_import`]、[`MidiImportPlan`]、[`MidiImportLosses`]、
//! [`destination`] 等）已下移至 [`yeban_midi::import`]。
//! 本模块通过 `pub use yeban_midi::import::*;` 重新导出全部纯映射契约，
//! 保持 100% 源码兼容性。
//!
//! 本模块仅承载与工程编辑会话、撤销栈（[`UndoPort`]）绑定的入口：
//! - [`import_midi_bytes`]
//! - [`import_midi_file`]
//! - [`MidiImportReport`]
//!
//! ## 数据流（每一步都复用既有设施，⛔ 无旁路）
//!
//! ```text
//! bytes ──▶ yeban_midi::midi::parse_smf（既有解析器）
//!       ──▶ plan_midi_import（yeban_midi::import 纯函数）
//!       ──▶ **一次** UndoPort::commit_ops_with_origin(now_ms, OpOrigin::MidiInput, …, ops)
//! ```
//!
//! ## 来源标记是**本切片的核心语义**
//!
//! 每个音符的来源都必须是 [`yeban_model::OpOrigin::MidiInput`]（⛔ 不是 `UserUi`）：
//! `UndoPort::commit_ops` 把来源写死成 `UserUi`，所以这里走**显式来源**的入口，
//! 并把来源打进报告行（`origin=midi-input`）⇒ 判据可以**读回**它。
//!
//! ## 全应用或全不应用
//!
//! 解析与映射**全部**在提交之前完成（纯函数 `plan_midi_import`）；只有全部成功才发出**一次**
//! 提交请求 ⇒ 非法输入不会留下半个工程（与 `--export-wav` 的"不留半成品"同族）。

use std::path::{Path, PathBuf};

pub use yeban_midi::import::*;
use yeban_midi::midi::parse_smf;
use yeban_model::{EntityId, Op, OpOrigin, YebanProjectV1};

use crate::undo::UndoPort;

/// 导入报告（形态照 `MidiExportReport`：路径／条数／目标／提交身份／**来源**）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiImportReport {
    /// 来源文件路径（从字节导入时为 `None`）。
    pub path: Option<PathBuf>,
    /// 导入的音符条数。
    pub notes: usize,
    /// ⭐ T-FIX-354：导入后**实际可听**的音符条数（`notes` 的子集）。
    pub audible_notes: usize,
    /// ⭐ T-FIX-354：导入后**一遍都排不出来**的音符条数（`notes - audible_notes`）。
    pub clipped_notes: usize,
    /// ⭐ T-FIX-354：目标摆放导入**前**的时长（tick）。
    pub target_duration_ticks: u64,
    /// ⭐ T-FIX-354：目标摆放容纳全部内容所需的**最小**时长（tick）。
    pub required_duration_ticks: u64,
    /// 目标音轨。
    pub track_id: EntityId,
    /// 目标片段。
    pub clip_id: EntityId,
    /// 本次提交的身份（撤销图里的提交 id）。
    pub commit: EntityId,
    /// 本次编辑的**来源标记**（本切片恒为 [`OpOrigin::MidiInput`]）。
    pub origin: OpOrigin,
    /// ⭐ `#317`：歌词的读取／归属／丢弃读数（⛔ 不沉默地少做）。
    pub lyrics: MidiLyricCounts,
    /// ⭐ `#318`：音符/歌词以外的逐类丢失读数（`format` / `file-tracks` /
    /// `track-partitions-dropped` / `channels` 是上下文，其余是 read/dropped 两列）。
    pub losses: MidiImportLosses,
}

impl MidiImportReport {
    /// 一行可读摘要（CLI 打印它；`origin` 用可检索的短名）。
    ///
    /// ⭐ `#317`：`lyrics= attached= dropped=` 是三类**互不重叠**的读数；
    /// `non-utf8=` / `empty=` 是另外两类（见 [`MidiLyricCounts`]）。恒等式
    /// `lyrics == attached + dropped` 由 [`MidiLyricCounts::is_consistent`] 自检。
    ///
    /// ⭐ `#318`：在歌词五读数之后追加——
    /// - **上下文（总是打印）**：`format=` / `file-tracks=` / `track-partitions-dropped=` /
    ///   `channels=`（值再小也不是"没有这个读数"）；
    /// - **每个 aux 事件类**（仅 `read>0` 才打印，避免普通文件变长）：
    ///   `<kind>-read=N <kind>-dropped=N`（键名见 [`yeban_midi::midi::MidiAuxEventKind::key`]）；
    /// - **两个按音符计的属性**：`note-channel-*` / `note-off-velocity-*`
    ///   （`note-channel-dropped = 0`：通道值逐音符保存在 `MidiNote::channel`；
    ///   `note-off-velocity-*` 才是 `read == dropped == notes`）。
    ///
    /// ⚠ `dropped == read` 今天只对**无落点**的 14 类成立；有落点的十类（`#342`
    /// 起四类、后续 ADR 扩到十类）`dropped` 可能小于 `read`，且 `dropped > 0` 时
    /// 会多一段 `<kind>-reason=<精确原因>`。⛔ 不许删判据。
    #[must_use]
    pub fn summary(&self) -> String {
        let origin = match self.origin {
            OpOrigin::MidiInput => "midi-input",
            OpOrigin::UserUi => "user-ui",
            _ => "other",
        };
        // ⭐ `#319`：`format=` 起的整段尾部（上下文 ＋ 按音符 ＋ 24 类逐类）由
        // [`MidiImportLosses::loss_detail`] **唯一**格式化；GUI 的 `loss_detail="…"`
        // 字段读的是**同一串** ⇒ 两个出口不可能各说各话（CLI 行逐字不变）。
        //
        // ⭐ T-FIX-354：四个时长/可听读数**必须**放在 `origin=` 之前 —— GUI 的
        // `loss_detail` 逐字等于 CLI 行 `origin=midi-input ` 之后的尾部（`#319`
        // 判据），尾部一字都不能动；`notes=` 在前 ⇒ 旧的 `field(line, "notes")`
        // 仍取到第一个 `notes=`（`audibleNotes=` 里的大写 `N` 不会误 match）。
        format!(
            "imported-midi: path={} notes={} audibleNotes={} clippedNotes={} targetDurationTicks={} requiredDurationTicks={} {} track={} clip={} commit={} origin={origin} {}",
            self.path
                .as_ref()
                .map_or_else(|| "<bytes>".to_owned(), |path| path.display().to_string()),
            self.notes,
            self.audible_notes,
            self.clipped_notes,
            self.target_duration_ticks,
            self.required_duration_ticks,
            // ⭐ `#320`：五个歌词读数由 `MidiLyricCounts` 的 `Display` **唯一**格式化；
            // GUI 的 `lyrics_detail="…"` 打印同一串 ⇒ CLI 行逐字不变。
            self.lyrics,
            self.track_id.to_canonical_string(),
            self.clip_id.to_canonical_string(),
            self.commit.to_canonical_string(),
            self.losses.loss_detail(),
        )
    }
}

/// 从**字节**导入（核心路径）：解析 ⇒ 映射 ⇒ **一次**带来源的提交。
///
/// # Errors
///
/// 解析失败 / 没有目标 / 空文件 / 提交被拒绝。
pub fn import_midi_bytes(
    port: &UndoPort,
    bytes: &[u8],
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MidiImportReport, MidiImportError> {
    let parsed = parse_smf(bytes).map_err(|error| MidiImportError::Parse(error.to_string()))?;
    let plan = port
        .with_project(|project| -> Result<_, MidiImportError> {
            match plan_midi_import(project, &parsed, options) {
                Ok(plan) => Ok(plan),
                // ⭐ T-FIX-720：GUI 导入腿空轨无落点。与 MCP T-FIX-41 同一语义：目标轨
                // 一条摆放都没有时，先自建空 MIDI 片段 + 摆放；时值按整段内容算，
                // 与音符同一次原子提交。只在 Destination 失败、且未显式给 clip 时触发，
                // 已有可导入落点的正常路径逐字不变（⛔ 不改 T-FIX-364 的时长/冲突范围）。
                Err(MidiImportError::NoDestination(no_destination))
                    if options.clip_id.is_none() =>
                {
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
                                track: yeban_model::TrackV3 {
                                    id: track_id,
                                    name: "MIDI 1".to_owned(),
                                    kind: yeban_model::TrackKind::Midi,
                                    solo_safe: true,
                                    ..yeban_model::TrackV3::default()
                                },
                                index: None,
                            });
                            ops.push(Op::AddRoutingNode { node: track_id });
                            ops.push(Op::ConnectRouting {
                                edge: yeban_model::RoutingEdge {
                                    id: EntityId::new(),
                                    source_node: track_id,
                                    destination_node: project.master_bus_track_id,
                                    kind: yeban_model::RoutingKind::TrackToBus,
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
                    let entry = yeban_model::ClipPoolEntry {
                        id: clip_id,
                        name: "Imported MIDI".to_owned(),
                        content: yeban_model::ClipContent::Midi {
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
                    let placement = yeban_model::ClipPlacement {
                        id: placement_id,
                        clip_id,
                        start_tick: 0,
                        duration_ticks: span_in_model.max(MODEL_PPQ),
                        ..yeban_model::ClipPlacement::default()
                    };
                    let mut patched = project.clone();
                    patched.clip_pool.insert(clip_id, entry.clone());
                    // 新建轨的完整定义已经在 `created_ops` 里；这里只把影子轨塞进
                    // 纯映射的只读快照，让 `plan_midi_import` 能看见落点。
                    patched
                        .tracks
                        .entry(auto_track)
                        .or_insert_with(|| yeban_model::TrackV3 {
                            id: auto_track,
                            name: "MIDI 1".to_owned(),
                            kind: yeban_model::TrackKind::Midi,
                            solo_safe: true,
                            ..yeban_model::TrackV3::default()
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
                    let auto_ops = created_ops;
                    let auto_options = MidiImportOptions {
                        track_id: Some(auto_track),
                        clip_id: Some(clip_id),
                        split_tracks: options.split_tracks,
                    };
                    let mut auto_plan = plan_midi_import(&patched, &parsed, &auto_options)?;
                    auto_plan.ops.splice(0..0, auto_ops);
                    Ok(auto_plan)
                }
                Err(error) => Err(error),
            }
        })
        .ok_or_else(|| MidiImportError::Refused("撤销端口此刻没有活跃工程".to_owned()))??;
    let commit = port
        .commit_ops_with_origin(now_ms, OpOrigin::MidiInput, "import midi", plan.ops)
        .map_err(|refusal| MidiImportError::Refused(refusal.to_string()))?;
    Ok(MidiImportReport {
        path: None,
        notes: plan.notes,
        audible_notes: plan.audible_notes,
        clipped_notes: plan.clipped_notes,
        target_duration_ticks: plan.target_duration_ticks,
        required_duration_ticks: plan.required_duration_ticks,
        track_id: plan.track_id,
        clip_id: plan.clip_id,
        commit,
        origin: OpOrigin::MidiInput,
        lyrics: plan.lyrics,
        losses: plan.losses,
    })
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

/// 从**文件**导入（CLI 路径）。
///
/// # Errors
///
/// 读文件失败（映射为 [`MidiImportError::Read`]）＋ [`import_midi_bytes`] 的全部失败。
pub fn import_midi_file(
    port: &UndoPort,
    path: &Path,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MidiImportReport, MidiImportError> {
    let bytes = std::fs::read(path)
        .map_err(|error| MidiImportError::Read(format!("`{}`: {error}", path.display())))?;
    let mut report = import_midi_bytes(port, &bytes, options, now_ms)?;
    report.path = Some(path.to_path_buf());
    Ok(report)
}
