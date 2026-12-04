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

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::{MidiNote, Op};

    /// 一段**最小合法 SMF**（格式 0、960 PPQ、一个 C4 音符）。
    ///
    /// 手写字节而不是借用导出器：本判据要独立于"导出"那条路（否则来源判据会随导出器一起漂移）。
    fn minimal_smf() -> Vec<u8> {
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

    /// 判据（父单：**钉住来源标记**，⛔ 不靠代码写法保证）。
    #[test]
    fn the_import_commit_is_stamped_midi_input_and_the_ui_entry_still_reads_user_ui() {
        let project = yeban_model::samples::filled_project();
        let session =
            crate::undo::UndoSession::open("<判据:导入来源>", "yeban-app", project.clone(), 1)
                .expect("打开会话");
        let port = crate::undo::UndoPort::new(session);
        assert_eq!(port.last_commit_origin(), None, "还没提交过 ⇒ 无来源读数");

        let notes_before: usize = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(std::collections::BTreeMap::len)
            .sum();
        let report = import_midi_bytes(&port, &minimal_smf(), &MidiImportOptions::default(), 10)
            .expect("最小 SMF 必须能导入");
        assert_eq!(report.notes, 1, "只导入了文件里的那一个音符");
        // ① 核心语义：这次提交的来源是 `MidiInput`。
        assert_eq!(
            port.last_commit_origin(),
            Some(OpOrigin::MidiInput),
            "导入提交必须被标成 `MidiInput`（⛔ 不是 `UserUi`）"
        );
        assert_eq!(report.origin, OpOrigin::MidiInput, "报告与端口读数必须一致");
        let notes_after: usize = port
            .project()
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .map(std::collections::BTreeMap::len)
            .sum();
        assert_eq!(
            notes_after,
            notes_before + report.notes,
            "这次提交必须真的带上全部导入 op"
        );

        // ② 负对照：界面入口仍记成 `UserUi` ⇒ 来源读数**有判别力**。
        let (track_id, clip_id) =
            destination(&project, &MidiImportOptions::default()).expect("必须能找到目标");
        let op = Op::AddNote {
            track_id,
            clip_id,
            note: MidiNote::new(EntityId::new(), 0, 60, 240),
        };
        port.commit_ops(11, "ui: add note", vec![op])
            .expect("界面入口提交");
        assert_eq!(
            port.last_commit_origin(),
            Some(OpOrigin::UserUi),
            "界面入口必须记成 `UserUi`（否则上面那条断言没有判别力）"
        );
    }

    /// 一段单音符 SMF（格式 0、960 PPQ）：一颗 C4 从 tick 0 响到 `end_tick`。
    fn long_note_smf(end_tick: u32) -> Vec<u8> {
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
        track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]); // tempo 500000
        track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]); // note on C4 vel 100
        track.extend(vlq(end_tick));
        track.extend_from_slice(&[0x80, 0x3C, 0x40]); // note off
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]); // end of track
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&u32::try_from(track.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(&track);
        bytes
    }

    /// 判据 c（拒绝非法字节）：真的喂一段非 SMF 字节 ⇒ `Parse`，且**不产生任何操作**。
    #[test]
    fn invalid_bytes_are_refused_before_any_operation_is_built() {
        let project = yeban_model::samples::filled_project();
        let session =
            crate::undo::UndoSession::open("<判据:import-midi>", "yeban-app", project.clone(), 1)
                .expect("打开会话");
        let port = crate::undo::UndoPort::new(session);
        let error = import_midi_bytes(
            &port,
            b"this is not a midi file",
            &MidiImportOptions::default(),
            2,
        )
        .expect_err("非法字节必须被拒绝");
        assert!(
            matches!(error, MidiImportError::Parse(_)),
            "实际: {error:?}"
        );
        assert_eq!(
            port.last_commit_origin(),
            None,
            "解析失败 ⇒ ⛔ 一次提交都不许发生"
        );
        assert_eq!(
            port.project().clip_pool.len(),
            project.clip_pool.len(),
            "工程必须逐字未变"
        );
    }

    /// ⭐ T-FIX-354 验收（端到端）：8 小节摆放 ＋ 16 小节 MIDI 经
    /// [`import_midi_bytes`] 一次提交后摆放撑到 16 小节、音符全在；一次撤销把
    /// 摆放与音符一起还原（扩展与音符同一批次、可撤销）。
    #[test]
    fn import_extends_a_short_placement_and_undo_restores_it() {
        const EIGHT_BARS: u64 = 8 * 3840;
        const SIXTEEN_BARS: u64 = 16 * 3840;
        let mut project = yeban_model::samples::filled_project();
        let (track_id, clip_id) =
            destination(&project, &MidiImportOptions::default()).expect("必须有目标");
        let placement_id = project
            .tracks
            .get(&track_id)
            .expect("目标轨")
            .clips
            .values()
            .find(|placement| placement.clip_id == clip_id)
            .expect("目标摆放")
            .id;
        {
            let placement = project
                .tracks
                .get_mut(&track_id)
                .expect("目标轨")
                .clips
                .get_mut(&placement_id)
                .expect("目标摆放");
            placement.duration_ticks = EIGHT_BARS;
            placement.loop_config = yeban_model::LoopConfig::default();
        }
        let session =
            crate::undo::UndoSession::open("<判据:T-FIX-354>", "yeban-app", project.clone(), 1)
                .expect("打开会话");
        let port = crate::undo::UndoPort::new(session);

        let report = import_midi_bytes(
            &port,
            &long_note_smf(u32::try_from(SIXTEEN_BARS).expect("16 小节放得进 u32")),
            &MidiImportOptions::default(),
            10,
        )
        .expect("16 小节 MIDI 必须能导入");
        assert_eq!(report.notes, 1);
        assert_eq!(report.audible_notes, 1, "扩展后音符必须可听");
        assert_eq!(report.clipped_notes, 0);
        assert_eq!(report.target_duration_ticks, EIGHT_BARS);
        assert_eq!(report.required_duration_ticks, SIXTEEN_BARS);

        let after = port.project();
        let placement = after
            .tracks
            .get(&track_id)
            .expect("目标轨")
            .clips
            .get(&placement_id)
            .expect("目标摆放");
        assert_eq!(
            placement.duration_ticks, SIXTEEN_BARS,
            "导入后摆放必须撑到 16 小节"
        );
        let notes = after
            .clip_pool
            .get(&clip_id)
            .expect("目标片段")
            .content
            .notes()
            .expect("MIDI 片段");
        assert_eq!(notes.len(), 5, "原有 4 颗 ＋ 导入 1 颗");

        // 一次撤销 = 回退整个批次（扩展 ＋ 音符一起还原）。
        port.perform(crate::undo::UiAction::Undo);
        let undone = port.project();
        let placement = undone
            .tracks
            .get(&track_id)
            .expect("目标轨")
            .clips
            .get(&placement_id)
            .expect("目标摆放");
        assert_eq!(
            placement.duration_ticks, EIGHT_BARS,
            "撤销后摆放回到 8 小节"
        );
        let notes = undone
            .clip_pool
            .get(&clip_id)
            .expect("目标片段")
            .content
            .notes()
            .expect("MIDI 片段");
        assert_eq!(notes.len(), 4, "撤销后导入的音符也没了");
    }
    /// T-FIX-720 判据：空 MIDI 轨没有任何摆放 ⇒ GUI/核心导入自建空片段 + 摆放，
    /// 音符与落点同一批提交；一次撤销把新建片段、摆放与音符一起还原。
    #[test]
    fn empty_track_import_creates_a_placement_and_lands_notes() {
        let mut project = yeban_model::samples::filled_project();
        let target = destination(&project, &MidiImportOptions::default())
            .expect("样本工程有目标")
            .0;
        project
            .tracks
            .get_mut(&target)
            .expect("目标轨")
            .clips
            .clear();
        let options = MidiImportOptions {
            track_id: Some(target),
            clip_id: None,
            ..Default::default()
        };
        let before = destination(&project, &options).expect_err("空轨必须没有可导入目标");
        assert!(
            matches!(before, MidiImportError::NoDestination(_)),
            "前提：空轨无摆放必须被拒绝，实际: {before:?}"
        );

        let session =
            crate::undo::UndoSession::open("<判据:T-FIX-720>", "yeban-app", project.clone(), 1)
                .expect("打开会话");
        let port = UndoPort::new(session);
        let report = import_midi_bytes(&port, &minimal_smf(), &options, 10)
            .expect("空轨必须能自建落点并落谱");
        assert_eq!(report.notes, 1, "文件里的音符必须进来");
        assert_eq!(report.track_id, target, "落点必须留在调用方选的轨");
        assert_eq!(report.audible_notes, 1, "自建落点后音符必须可听");
        assert_eq!(report.clipped_notes, 0, "自建落点不得把音符报成被裁");
        assert_eq!(
            (report.target_duration_ticks, report.required_duration_ticks),
            (MODEL_PPQ, MODEL_PPQ),
            "自建摆放时值与内容末端必须由同一次计划读出"
        );

        let after = port.project();
        let entry = after
            .clip_pool
            .get(&report.clip_id)
            .expect("自建片段必须进池");
        let notes = entry.content.notes().expect("自建片段必须是 MIDI");
        assert_eq!(notes.len(), 1, "自建片段里必须有导入的音符");
        let placement = after
            .tracks
            .get(&target)
            .expect("目标轨")
            .clips
            .values()
            .find(|placement| placement.clip_id == report.clip_id)
            .expect("自建摆放必须挂到目标轨");
        assert!(
            placement.duration_ticks >= report.required_duration_ticks
                && placement.duration_ticks > 0,
            "自建摆放时值必须覆盖整段内容: duration={} required={}",
            placement.duration_ticks,
            report.required_duration_ticks
        );
        assert_eq!(
            after.clip_pool.len(),
            project.clip_pool.len() + 1,
            "只许新增自建片段，不许顺手多造"
        );

        port.perform(crate::undo::UiAction::Undo);
        let undone = port.project();
        assert!(
            undone.tracks[&target].clips.is_empty(),
            "一次撤销必须把自建摆放也收回"
        );
        assert!(
            !undone.clip_pool.contains_key(&report.clip_id),
            "一次撤销必须把自建片段也收回"
        );
        assert_eq!(
            undone.clip_pool.len(),
            project.clip_pool.len(),
            "撤销后片段池回到导入前"
        );
    }

    /// T-FIX-720 判据：没有轨提示时也走同一条自建落点（空工程/空轨的 GUI 缺省）。
    #[test]
    fn empty_track_import_without_track_hint_also_creates_a_placement() {
        let mut project = yeban_model::samples::filled_project();
        let target = destination(&project, &MidiImportOptions::default())
            .expect("样本工程有目标")
            .0;
        project
            .tracks
            .get_mut(&target)
            .expect("目标轨")
            .clips
            .clear();
        let session = crate::undo::UndoSession::open(
            "<判据:T-FIX-720-default>",
            "yeban-app",
            project.clone(),
            1,
        )
        .expect("打开会话");
        let port = UndoPort::new(session);
        let report = import_midi_bytes(
            &port,
            &minimal_smf(),
            &MidiImportOptions {
                track_id: None,
                clip_id: None,
                ..Default::default()
            },
            10,
        )
        .expect("无轨提示时空轨也必须能导入");
        assert_eq!(report.notes, 1);
        assert_eq!(report.track_id, target, "缺省应落在第一条空轨");
        assert!(
            port.project().tracks[&target]
                .clips
                .values()
                .any(|placement| placement.clip_id == report.clip_id),
            "缺省自建摆放必须挂到目标轨"
        );
    }

    /// T-FIX-720 回归：已有片段的轨仍按原目标导入，不额外造片段。
    #[test]
    fn existing_placement_import_does_not_create_another_clip() {
        let project = yeban_model::samples::filled_project();
        let (track_id, clip_id) =
            destination(&project, &MidiImportOptions::default()).expect("样本工程有目标");
        let placements_before = project.tracks[&track_id].clips.len();
        let session = crate::undo::UndoSession::open(
            "<判据:T-FIX-720-existing>",
            "yeban-app",
            project.clone(),
            1,
        )
        .expect("打开会话");
        let port = UndoPort::new(session);
        let report = import_midi_bytes(
            &port,
            &minimal_smf(),
            &MidiImportOptions {
                track_id: Some(track_id),
                clip_id: Some(clip_id),
                ..Default::default()
            },
            10,
        )
        .expect("已有片段轨必须照常导入");
        assert_eq!(report.clip_id, clip_id, "目标片段不能被换掉");
        assert_eq!(
            port.project().tracks[&track_id].clips.len(),
            placements_before,
            "已有落点的轨不许额外造摆放"
        );
        assert_eq!(
            port.project().clip_pool.len(),
            project.clip_pool.len(),
            "已有落点的轨不许额外造片段"
        );
    }
}

#[cfg(test)]
mod metadata_adoption_tests {
    use super::*;
    use crate::undo::UndoPort;
    use yeban_midi::midi::MidiAuxEventKind;

    /// 造一份**只差 tempo** 的最小 SMF：1 条轨、960 PPQ、一个 C4 音符、⭐ 指定的
    /// `(tick, µs/四分音符)` 序列（tick 是全轨绝对 tick）。
    fn smf_with_tempos(tempos: &[(u32, u32)]) -> Vec<u8> {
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
            // `FF 51 03 <3 字节大端 µs/四分音符>`
            track.extend_from_slice(&[0xFF, 0x51, 0x03]);
            track.extend_from_slice(&micros.to_be_bytes()[1..]);
        }
        // 音符在 tempo 之后（tick 仍是 0 或已推进的 cursor —— 用 delta 对齐到 960）。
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

    /// ⭐ `#342` **主判据（单值可以落）**：文件只有**唯一条 tick 0 tempo** ⇒ 它就是
    /// 整份文件的 tempo ⇒ 落进 `project.bpm`（`SetTempo`）。
    #[test]
    fn a_single_tick_zero_tempo_is_adopted_into_the_project_bpm() {
        // 250_000 µs/四分音符 = **240 BPM**（与工程侧 90 BPM 明显不同）。
        const EXTREME_MICROS: u32 = 250_000;
        let bytes = smf_with_tempos(&[(0, EXTREME_MICROS)]);

        // ⭐ 控制臂（前置）：文件**真的**携带 240 BPM，⛔ 不是"看起来极端"。
        let parsed_file = yeban_midi::midi::parse_smf(&bytes).expect("解析自造 SMF");
        assert_eq!(parsed_file.tempos.len(), 1, "文件必须真的带一条 tempo");
        assert_eq!(
            parsed_file.tempos[0].microseconds_per_quarter,
            Some(EXTREME_MICROS),
            "文件带的必须是那个极端 tempo"
        );
        assert_eq!(parsed_file.tempos[0].tick, 0, "唯一条 tempo 必须在 tick 0");

        // 工程侧：**没有内容**（否则内容门槛会拒绝采纳）+ `bpm = 90`。
        let mut project = content_free_project();
        project.bpm = 90.0;
        let session = crate::undo::UndoSession::open(
            "<判据:单值 tempo 落进 bpm>",
            "yeban-app",
            project.clone(),
            1,
        )
        .expect("打开会话");
        let port = UndoPort::new(session);

        let report = import_midi_bytes(&port, &bytes, &MidiImportOptions::default(), 10)
            .expect("单 tempo 的 SMF 必须能导入");

        assert_eq!(
            report.notes, 1,
            "⭐ 控制臂：音符必须真的进来了（⛔ 否则'`bpm` 变了'可能只是没导入）"
        );
        assert_eq!(
            (
                report.losses.aux_events[&MidiAuxEventKind::Tempo].read,
                report.losses.aux_events[&MidiAuxEventKind::Tempo].dropped
            ),
            (1, 0),
            "唯一条 tick 0 tempo ⇒ 落地，不是损失"
        );
        // ⭐ 主断言：工程的 `bpm` = 文件里的 240。
        assert_eq!(
            port.project().bpm,
            240.0,
            "唯一条 tick 0 tempo 是整份文件的 tempo ⇒ 落进 `project.bpm`（单标量能承载）"
        );
        assert_eq!(
            port.project().transport.count_in_bars,
            project.transport.count_in_bars,
            "⭐ 相邻字段（同一 `TransportConfig`）必须一字不变 —— 证明改的不是别处"
        );
    }

    /// ⭐ T-FIX-2005325：工程**已有内容**（`filled_project`）也必须采纳 tempo map。
    /// 240 BPM @0 写 `project.bpm`；120 BPM @960 写 `project.tempo_map`。旧口径
    /// 以"改全局会重新计时"为由整类丢弃；任务单要求导入不丢 tempo 变化。
    #[test]
    fn a_tempo_map_is_adopted_even_when_the_project_has_content() {
        // 240 BPM @0，120 BPM @960（两个值都与工程的 90 不同）。
        let bytes = smf_with_tempos(&[(0, 250_000), (960, 500_000)]);
        let parsed_file = yeban_midi::midi::parse_smf(&bytes).expect("解析自造 SMF");
        assert_eq!(parsed_file.tempos.len(), 2, "控制臂：文件真的有两条 tempo");

        let mut project = yeban_model::samples::filled_project();
        project.bpm = 90.0;
        let session = crate::undo::UndoSession::open(
            "<判据:tempo map 不落>",
            "yeban-app",
            project.clone(),
            1,
        )
        .expect("打开会话");
        let port = UndoPort::new(session);
        let report = import_midi_bytes(&port, &bytes, &MidiImportOptions::default(), 10)
            .expect("两段 tempo 的 SMF 必须能导入");

        assert_eq!(report.notes, 1, "控制臂：音符必须真的进来了");
        assert!(
            (port.project().bpm - 240.0).abs() < 1e-6,
            "tick 0 的 240 BPM 必须写进 project.bpm: {}",
            port.project().bpm
        );
        assert!(
            (port.project().tempo_map.get(&960).copied().unwrap_or(0.0) - 120.0).abs() < 1e-6,
            "tick 960 的 120 BPM 必须写进 tempo_map: {:?}",
            port.project().tempo_map
        );
        assert_eq!(
            (
                report.losses.aux_events[&MidiAuxEventKind::Tempo].read,
                report.losses.aux_events[&MidiAuxEventKind::Tempo].dropped
            ),
            (2, 0),
            "两条 tempo 都落地"
        );
        assert!(
            !report
                .losses
                .aux_reasons
                .contains_key(&MidiAuxEventKind::Tempo),
            "落地的 tempo 不许编一条丢失原因"
        );
    }

    /// ⭐ T-FIX-2005325：真正的空工程（只有 master、零非 master 轨）也必须能导入。
    /// 旧 T-FIX-720 只处理"有空轨但没摆放"，空工程仍报 `NoDestination` ⇒ exit 3。
    /// 新路径自建一条 MIDI 轨 + 空片段 + 摆放，并连到 master；一次撤销全收回。
    #[test]
    fn empty_project_import_creates_a_midi_track_clip_and_placement() {
        let mut project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;
        project.tracks.retain(|id, _| *id == master);
        project.clip_pool.clear();
        assert_eq!(project.tracks.len(), 1, "夹具只剩 master");
        assert!(
            matches!(
                destination(&project, &MidiImportOptions::default()),
                Err(MidiImportError::NoDestination(_))
            ),
            "前提：零非 master 轨必须没有目标"
        );
        let tracks_before = project.tracks.len();
        let session = crate::undo::UndoSession::open(
            "<判据:T-FIX-2005325-empty-project>",
            "yeban-app",
            project.clone(),
            1,
        )
        .expect("打开会话");
        let port = UndoPort::new(session);
        let report = import_midi_bytes(
            &port,
            &smf_with_tempos(&[(0, 500_000)]),
            &MidiImportOptions::default(),
            10,
        )
        .expect("空工程必须自建 MIDI 目标并导入");
        assert_eq!(report.notes, 1, "音符必须进来");
        assert_eq!(report.audible_notes, 1, "自建落点后必须可听");
        assert_ne!(report.track_id, master, "落点必须是非 master 的新轨");
        let after = port.project();
        assert_eq!(after.tracks.len(), tracks_before + 1, "只多一条新轨");
        let track = after.tracks.get(&report.track_id).expect("新轨必须进工程");
        assert_eq!(track.kind, yeban_model::TrackKind::Midi);
        assert!(
            track.clips.values().any(|p| p.clip_id == report.clip_id),
            "自建摆放必须挂到新轨"
        );
        assert!(
            after.routing_graph.edges.values().any(|edge| {
                edge.source_node == report.track_id
                    && edge.destination_node == master
                    && edge.kind == yeban_model::RoutingKind::TrackToBus
            }),
            "新轨必须自动连到 master"
        );
        port.perform(crate::undo::UiAction::Undo);
        assert_eq!(
            port.project().tracks.len(),
            tracks_before,
            "一次撤销必须把新轨一起收回"
        );
        assert!(
            !port.project().clip_pool.contains_key(&report.clip_id),
            "一次撤销必须收回自建片段"
        );
    }
}
