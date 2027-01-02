//! MIDI 文件**导入**：把一段 SMF 里的音符变成工程里的**真实编辑操作**，并如实标注来源。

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
    /// 本次导入真正新建的音轨数（不含复用既有空轨/目标轨）。
    pub created_tracks: usize,
    /// 本次导入真正新建的片段数（不含复用既有目标片段）。
    pub created_clips: usize,
    /// 本次提交的身份（撤销图里的提交 id）。
    pub commit: EntityId,
    /// 本次编辑的**来源标记**（本切片恒为 [`OpOrigin::MidiInput`]）。
    pub origin: OpOrigin,
    /// ⭐ `#317`：歌词的读取／归属／丢弃读数（⛔ 不沉默地少做）。
    pub lyrics: MidiLyricCounts,
    /// ⭐ `#318`：音符/歌词以外的逐类丢失读数（`format` / `file-tracks` /
    pub losses: MidiImportLosses,
    /// ⭐ T-FIX-2017018：MusicXML 解析期**跳过元素**的读数（MIDI 导入恒为 `None`）。
    pub skipped_elements: Option<ImportSkippedElements>,
}

/// ⭐ T-FIX-2017018：解析期被跳过元素的计数与明细（GUI 回执/告警用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSkippedElements {
    /// 跳过的**元素名类数**。
    pub classes: usize,
    /// 跳过的**出现次数**总和。
    pub occurrences: u64,
    /// 容错忽略元素类数（与 MCP `ignoredElements` 同源）。
    pub ignored_classes: usize,
    /// 容错忽略元素出现次数（与 MCP `ignoredElements` 同源）。
    pub ignored_occurrences: u64,
    /// 未支持元素类数（与 MCP `unsupportedElements` 同源）。
    pub unsupported_classes: usize,
    /// 未支持元素出现次数（与 MCP `unsupportedElements` 同源）。
    pub unsupported_occurrences: u64,
    /// 容错忽略元素逐项明细。
    pub ignored_detail: String,
    /// 未支持元素逐项明细。
    pub unsupported_detail: String,
    /// 逐类明细（元素名 + 次数 + 影响小节），来自解析层的 `detail()`。
    pub detail: String,
}

impl MidiImportReport {
    /// 一行可读摘要（CLI 打印它；`origin` 用可检索的短名）。
    #[must_use]
    pub fn summary(&self) -> String {
        let origin = match self.origin {
            OpOrigin::MidiInput => "midi-input",
            OpOrigin::UserUi => "user-ui",
            _ => "other",
        };
        format!(
            "imported-midi: path={} notes={} audibleNotes={} clippedNotes={} createdTracks={} createdClips={} targetDurationTicks={} requiredDurationTicks={} {} track={} clip={} commit={} origin={origin} {}",
            self.path
                .as_ref()
                .map_or_else(|| "<bytes>".to_owned(), |path| path.display().to_string()),
            self.notes,
            self.audible_notes,
            self.clipped_notes,
            self.created_tracks,
            self.created_clips,
            self.target_duration_ticks,
            self.required_duration_ticks,
            self.lyrics,
            self.track_id.to_canonical_string(),
            self.clip_id.to_canonical_string(),
            self.commit.to_canonical_string(),
            self.losses.loss_detail(),
        )
    }
}

/// 从**字节**导入（核心路径）：解析 ⇒ 映射 ⇒ **一次**带来源的提交。
pub fn import_midi_bytes(
    port: &UndoPort,
    bytes: &[u8],
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MidiImportReport, MidiImportError> {
    let parsed = parse_smf(bytes).map_err(|error| MidiImportError::Parse(error.to_string()))?;
    import_midi_parsed(port, &parsed, options, now_ms)
}

/// 后台线程安全的 SMF 读盘与解析（无 GUI / `UndoPort` 依赖）。
pub fn parse_midi_file(path: &Path) -> Result<yeban_midi::midi::ParsedMidi, MidiImportError> {
    let bytes = std::fs::read(path)
        .map_err(|error| MidiImportError::Read(format!("`{}`: {error}", path.display())))?;
    parse_smf(&bytes).map_err(|error| MidiImportError::Parse(error.to_string()))
}

/// 把已解析的 SMF 规划并提交到工程（UI 线程快速提交阶段）。
pub fn import_midi_parsed(
    port: &UndoPort,
    parsed: &yeban_midi::midi::ParsedMidi,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MidiImportReport, MidiImportError> {
    let plan = port
        .with_project(|project| -> Result<_, MidiImportError> {
            // ISS-MY9ZE8AY-0A20F0 / ISS-MY9ZE7EV-865F64: never silently merge
            // into (or stack onto) an existing non-empty destination clip.
            // No explicit track -> fall through to the auto-destination path
            // (empty track or a fresh track, like MCP); explicit track ->
            // refuse loudly.
            let dest_existing = if options.clip_id.is_none() {
                destination_existing_notes(project, options).unwrap_or(0)
            } else {
                0
            };
            let initial = if dest_existing > 0 && options.track_id.is_some() {
                Err(MidiImportError::Refused(format!(
                    "destination track already contains {dest_existing} notes; \
                     importing onto it would silently merge/stack at tick 0 \
                     (pick an empty track or import without a target track)"
                )))
            } else if dest_existing > 0 {
                Err(MidiImportError::NoDestination(format!(
                    "default destination clip already contains {dest_existing} notes"
                )))
            } else {
                plan_midi_import(project, parsed, options)
            };
            match initial {
                Ok(plan) => Ok(plan),
                Err(MidiImportError::NoDestination(no_destination))
                    if options.clip_id.is_none() =>
                {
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
                                track: yeban_model::TrackV3 {
                                    id: track_id,
                                    name: format!("MIDI {number}"),
                                    kind: yeban_model::TrackKind::Midi,
                                    solo_safe: true,
                                    ..yeban_model::TrackV3::default()
                                },
                                index: None,
                            });
                            ops.push(Op::AddRoutingNode { node: track_id });
                            ops.push(Op::InsertDevice {
                                track_id,
                                slot_index: 0,
                                device: yeban_model::builtin_instrument::builtin_instrument_device(
                                    EntityId::new(),
                                ),
                            });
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
                    patched
                        .tracks
                        .entry(auto_track)
                        .or_insert_with(|| yeban_model::TrackV3 {
                            id: auto_track,
                            name: format!("MIDI {}", project.tracks.len()),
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
                        adopt_track_name,
                    };
                    let mut auto_plan = plan_midi_import(&patched, parsed, &auto_options)?;
                    auto_plan.ops.splice(0..0, auto_ops);
                    Ok(auto_plan)
                }
                Err(error) => Err(error),
            }
        })
        .ok_or_else(|| MidiImportError::Refused("撤销端口此刻没有活跃工程".to_owned()))??;
    let (created_tracks, created_clips) = created_tracks_and_clips(&plan.ops);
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
        created_tracks,
        created_clips,
        commit,
        origin: OpOrigin::MidiInput,
        lyrics: plan.lyrics,
        losses: plan.losses,
        skipped_elements: None,
    })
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

/// 从**文件**导入（CLI 路径）。
pub fn import_midi_file(
    port: &UndoPort,
    path: &Path,
    options: &MidiImportOptions,
    now_ms: u64,
) -> Result<MidiImportReport, MidiImportError> {
    let parsed = parse_midi_file(path)?;
    let mut report = import_midi_parsed(port, &parsed, options, now_ms)?;
    report.path = Some(path.to_path_buf());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::UndoSession;

    /// ISS-MY9ZE8AY-0A20F0: GUI import into a project whose default
    /// destination clip already has notes must create a fresh track/clip,
    /// leaving the existing clip and track name untouched.
    #[test]
    fn gui_import_does_not_merge_into_existing_nonempty_clip() {
        let project = yeban_model::samples::filled_project();
        let (dest_track, dest_clip) =
            destination(&project, &MidiImportOptions::default()).expect("destination");
        let dest_name = project.tracks[&dest_track].name.clone();
        let dest_notes_before = match &project.clip_pool[&dest_clip].content {
            yeban_model::ClipContent::Midi { notes } => notes.len(),
            _ => panic!("midi clip"),
        };
        assert!(
            dest_notes_before > 0,
            "fixture destination must be non-empty"
        );
        let track_count_before = project.tracks.len();

        // Format-0 SMF with FF 03 "Piano" and one note.
        let mut track: Vec<u8> = Vec::new();
        track.extend_from_slice(&[0x00, 0xFF, 0x03, 0x05]);
        track.extend_from_slice(b"Piano");
        track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
        track.extend_from_slice(&[0x83, 0x60, 0x80, 0x3C, 0x00]);
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut smf = Vec::new();
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes());
        smf.extend_from_slice(&1u16.to_be_bytes());
        smf.extend_from_slice(&480u16.to_be_bytes());
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);

        let port = UndoPort::new(
            UndoSession::open("t2020523 fixture", "test", project, 1).expect("session"),
        );
        let report = import_midi_bytes(&port, &smf, &MidiImportOptions::default(), 2)
            .expect("import succeeds on a fresh track");
        assert_ne!(
            report.track_id, dest_track,
            "must not reuse the populated track"
        );
        assert_ne!(
            report.clip_id, dest_clip,
            "must not merge into the existing clip"
        );

        port.with_project(|after| {
            assert_eq!(after.tracks.len(), track_count_before + 1);
            assert_eq!(
                after.tracks[&dest_track].name, dest_name,
                "existing track renamed"
            );
            let dest_notes_after = match &after.clip_pool[&dest_clip].content {
                yeban_model::ClipContent::Midi { notes } => notes.len(),
                _ => panic!("midi clip"),
            };
            assert_eq!(
                dest_notes_after, dest_notes_before,
                "existing clip was merged into"
            );
            assert_eq!(
                after.tracks[&report.track_id].name, "Piano",
                "fresh track adopts the source name"
            );
        })
        .expect("project");
    }
}
