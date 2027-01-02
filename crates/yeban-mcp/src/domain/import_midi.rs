//! `yeban_import_midi` 的实现 —— 把标准 MIDI 文件 (.mid) 从磁盘导入进空的 MIDI 片段。

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use yeban_midi::import::{
    MODEL_PPQ, MidiImportError, MidiImportLosses, MidiImportOptions, MidiLyricCounts,
    created_tracks_and_clips, destination, import_target_is_empty, note_limit_refusal,
    plan_midi_import,
};
use yeban_midi::midi::{MidiAuxEventKind, MidiError, ParsedMidi, parse_smf};
use yeban_model::project::{TrackKind, YebanProjectV1};
use yeban_model::{ClipContent, EntityId, Op, OpOrigin};

use crate::tools::ToolResponse;
use crate::undo_session::CommitRequest;

use super::error::Fault;
use super::ids::deterministic_id;

/// 多轨拆分时新建音轨的描述信息。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreatedTrackInfo {
    /// 新建音轨的身份。
    pub track_id: EntityId,
    /// 新建音轨的名称。
    pub track_name: String,
    /// 放置在该轨上的新建片段身份。
    pub clip_id: EntityId,
}

/// 一次 `yeban_import_midi` 的只读规划产物。
#[derive(Debug, Clone)]
pub struct MidiImport {
    /// 源标准 MIDI 文件路径。
    pub path: PathBuf,
    /// 源文件字节长度。
    pub byte_len: u64,
    /// SMF 格式号（`0` 或 `1`）。
    pub format: u16,
    /// 源文件的时间分度（PPQ）。
    pub source_ppq: u16,
    /// 工程目标时间分度（恒为 960 PPQ）。
    pub target_ppq: u64,
    /// 目标音轨身份。
    pub track_id: EntityId,
    /// 目标片段身份。
    pub clip_id: EntityId,
    /// 导入的音符条数。
    pub note_count: usize,
    /// ⭐ T-FIX-354：导入后**实际可听**的音符条数（`note_count` 的子集）。
    pub audible_notes: usize,
    /// ⭐ T-FIX-354：导入后**一遍都排不出来**的音符条数。
    pub clipped_notes: usize,
    /// ⭐ T-FIX-354：目标摆放导入**前**的时长（tick）。
    pub target_duration_ticks: u64,
    /// ⭐ T-FIX-354：目标摆放容纳全部内容所需的**最小**时长（tick）。
    pub required_duration_ticks: u64,
    /// 歌词读取、归属与丢弃计数。
    pub lyric_counts: MidiLyricCounts,
    /// 音符与歌词以外的逐类丢失统计。
    pub losses: MidiImportLosses,
    /// 采纳到工程全局 `bpm` 的速度值（未采纳为 `None`）。
    pub adopted_tempo_bpm: Option<f64>,
    /// 采纳到工程全局 `time_signature` 的拍号 `(numerator, denominator)`（未采纳为 `None`）。
    pub adopted_time_signature: Option<(u8, u8)>,
    /// 采纳到工程全局 `tempo_map` 的变速映射点 (tick -> BPM)（未采纳为 None）。
    pub adopted_tempo_map: Option<std::collections::BTreeMap<u64, f64>>,
    /// 采纳到工程全局 `time_signature_map` 的拍号映射点 (tick -> (num, den))（未采纳为 None）。
    pub adopted_time_signature_map: Option<std::collections::BTreeMap<u64, (u8, u8)>>,
    /// 采纳到工程全局 `key_signature` 的调号 `(sharps_flats, is_minor)`（未采纳为 `None`）。
    pub adopted_key_signature: Option<(i8, bool)>,
    /// 采纳到目标音轨 `TrackV3::name` 的轨名（未采纳为 `None`）。
    pub adopted_track_name: Option<String>,
    /// 采纳到工程全局 `title` 的标题（未采纳为 `None`）。
    pub adopted_title: Option<String>,
    /// 采纳到工程全局 `author` 的版权声明（未采纳为 `None`）。
    pub adopted_copyright: Option<String>,
    /// 待原子提交的模型操作序列。
    pub ops: Vec<Op>,
    /// 多轨拆分时额外创建的音轨列表（若未拆轨或仅单轨则为空 Vec）。
    pub created_tracks: Vec<CreatedTrackInfo>,
}

/// 共享的乐谱导入格式配置（`import_midi` 与 `import_musicxml` 共用唯一规划内核）。
pub(super) struct ScoreImportConfig {
    pub format_label: &'static str,
    pub clip_id_prefix: &'static str,
    pub default_clip_name: &'static str,
    pub allow_split_tracks: bool,
}

pub(super) fn map_import_error_for(format_label: &str, err: MidiImportError) -> Fault {
    let next = err.next_action();
    match err {
        MidiImportError::Read(detail) => Fault::io_error(
            format!("{format_label} 文件读取失败: {detail}"),
            json!({ "next": next }),
        ),
        MidiImportError::Parse(detail) => Fault::invalid_param(
            format!("{format_label} 解析失败: {detail}"),
            json!({ "next": next }),
        ),
        MidiImportError::NoDestination(detail) => Fault::track_not_found(
            format!("没有可导入的 {format_label} 目标: {detail}"),
            json!({ "next": next }),
        ),
        MidiImportError::Empty(detail) => Fault::invalid_param(
            format!("{format_label} 文件为空: {detail}"),
            json!({ "next": next }),
        ),
        MidiImportError::SectionTickOutOfRange { field, value, max } => Fault::out_of_range(
            format!("{format_label} marker 派生段落 {field}={value} 超过时间轴上限 {max} tick"),
            json!({
                "reason": "sectionTickOutOfRange",
                "field": field,
                "value": value,
                "max": max,
                "next": next,
            }),
        ),
        MidiImportError::Refused(detail) => {
            Fault::conflict(format!("导入被拒绝: {detail}"), json!({ "next": next }))
        }
    }
}

/// 只读规划：从磁盘读取 MIDI 文件，校验目标音轨与片段，产出编辑操作。
pub fn plan(project: &YebanProjectV1, arguments: &Map<String, Value>) -> Result<MidiImport, Fault> {
    let (import, ()) = plan_with_parser(
        project,
        arguments,
        ScoreImportConfig {
            format_label: "MIDI",
            clip_id_prefix: "import-midi-clip",
            default_clip_name: "Imported MIDI",
            allow_split_tracks: true,
        },
        |path, bytes| {
            let parsed = parse_smf(bytes).map_err(|err| {
                if let MidiError::NoteLimitExceeded { observed, .. } = err {
                    return map_import_error_for(
                        "MIDI",
                        MidiImportError::Refused(note_limit_refusal(observed)),
                    );
                }
                Fault::invalid_param_msg(format!(
                    "failed to parse MIDI file '{}': {err}",
                    path.display()
                ))
            })?;
            Ok((parsed, ()))
        },
    )?;
    Ok(import)
}

/// 共享的乐谱导入规划内核（`import_midi` 与 `import_musicxml` 共用，消除重复实现）。
pub(super) fn plan_with_parser<M, F>(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
    cfg: ScoreImportConfig,
    parse: F,
) -> Result<(MidiImport, M), Fault>
where
    F: FnOnce(&Path, &[u8]) -> Result<(ParsedMidi, M), Fault>,
{
    let raw_path = arguments
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| Fault::invalid_param_msg("parameter 'path' must be a string"))?;
    if raw_path.is_empty() {
        return Err(Fault::invalid_param_msg(
            "parameter 'path' must not be empty",
        ));
    }
    let path = PathBuf::from(raw_path);

    let track_id_opt = super::parse_optional_entity_id(arguments, "trackId")?;
    let clip_id_opt = super::parse_optional_entity_id(arguments, "clipId")?;
    let split_tracks = if cfg.allow_split_tracks {
        arguments
            .get("splitTracks")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    } else {
        true
    };

    if let Some(track_id) = track_id_opt {
        let Some(track) = project.tracks.get(&track_id) else {
            return Err(Fault::track_not_found_msg(format!(
                "track '{track_id}' not found"
            )));
        };
        if track_id == project.master_bus_track_id || track.kind != TrackKind::Midi {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "track '{track_id}' cannot be a MIDI/MusicXML import destination (must be a non-master MIDI track)"
                ),
                "reason": "masterTrackNotMidiDestination",
                "field": "trackId",
                "trackId": track_id.to_canonical_string(),
            ));
        }
        // ISS-MY75S96U-C69063: reject explicit frozen destination tracks loudly.
        if track.frozen == Some(true) {
            return Err(Fault::conflict(
                format!(
                    "destination track '{track_id}' is frozen; unfreeze it before importing MIDI/MusicXML onto it"
                ),
                json!({
                    "reason": "trackFrozen",
                    "field": "trackId",
                    "trackId": track_id.to_canonical_string(),
                    "next": "call yeban_unfreeze_track on this track or omit trackId to import into a fresh track",
                }),
            ));
        }
        // ISS-MY9ZE7EV-865F64: an explicit target track that already carries
        // notes must not silently stack a second overlapping placement/clip
        // at tick 0 (repeat import). Reject loudly; the caller can pick an
        // empty track/clip or omit trackId to get a fresh track.
        if clip_id_opt.is_none() {
            let existing_notes: usize = track
                .clips
                .values()
                .filter_map(|placement| project.clip_pool.get(&placement.clip_id))
                .map(|entry| match &entry.content {
                    ClipContent::Midi { notes } => notes.len(),
                    ClipContent::Audio { .. } => 0,
                })
                .sum();
            if existing_notes > 0 {
                return Err(Fault::conflict(
                    format!(
                        "destination track '{track_id}' already contains {existing_notes} notes; \
                         importing onto it would silently stack an overlapping placement at tick 0"
                    ),
                    json!({
                        "reason": "destinationTrackNotEmpty",
                        "field": "trackId",
                        "trackId": track_id.to_canonical_string(),
                        "existingNotes": existing_notes,
                        "next": "import into an empty track, specify an empty clipId, or omit trackId to create a fresh track",
                    }),
                ));
            }
        }
    }

    let resolved_track = match track_id_opt {
        Some(explicit) => Some(explicit),
        None => project
            .tracks
            .iter()
            .find(|(id, track)| {
                **id != project.master_bus_track_id
                    && track.kind == TrackKind::Midi
                    && track.clips.is_empty()
            })
            .map(|(id, _)| *id)
            .or_else(|| {
                project
                    .tracks
                    .iter()
                    .find(|(id, track)| {
                        **id != project.master_bus_track_id
                            && track.kind == TrackKind::Midi
                            && track.clips.values().all(|p| {
                                project.clip_pool.get(&p.clip_id).is_some_and(|e| {
                                    matches!(&e.content, ClipContent::Midi { notes } if notes.is_empty())
                                })
                            })
                    })
                    .map(|(id, _)| *id)
            }),
    };
    let mut auto_ops: Vec<Op> = Vec::new();
    let mut patched: Option<YebanProjectV1> = None;
    let mut auto_placement: Option<(EntityId, EntityId, EntityId)> = None;
    let mut auto_clip_id: Option<EntityId> = None;
    let mut auto_track: Option<EntityId> = None;
    // Only a track created by this import may adopt the source FF 03 name;
    // an existing track keeps its name (ISS-MY9ZE9RF-018D65).
    let mut created_track = false;
    if clip_id_opt.is_none() {
        let target_track = if let Some(track) = resolved_track
            && project
                .tracks
                .get(&track)
                .is_some_and(|t| t.kind == TrackKind::Midi && t.clips.is_empty())
        {
            Some(track)
        } else if track_id_opt.is_some() {
            destination(
                project,
                &MidiImportOptions {
                    track_id: track_id_opt,
                    clip_id: None,
                    split_tracks,
                    adopt_track_name: false,
                },
            )
            .ok()
            .filter(|(_, default_clip)| {
                project.clip_pool.get(default_clip).is_some_and(
                    |entry| matches!(&entry.content, ClipContent::Midi { notes } if !notes.is_empty()),
                )
            })
            .map(|(default_track, _)| default_track)
        } else if resolved_track.is_none() {
            // No empty MIDI track exists: create a fresh MIDI track instead of
            // hijacking a populated track or routing to an audio/bus track (P1-11).
            let mut project_clone = project.clone();
            let track_label = path.file_stem().map_or_else(
                || cfg.default_clip_name.to_owned(),
                |stem| stem.to_string_lossy().into_owned(),
            );
            let mut new_track_id = deterministic_id(&format!(
                "{}:track:{}",
                cfg.clip_id_prefix,
                path.to_string_lossy()
            ));
            let mut tsfx = 2u32;
            while project_clone.tracks.contains_key(&new_track_id) {
                new_track_id = deterministic_id(&format!(
                    "{}:track:{}:{}",
                    cfg.clip_id_prefix,
                    path.to_string_lossy(),
                    tsfx
                ));
                tsfx += 1;
            }
            let new_dev_id = deterministic_id(&format!(
                "{}:inst:{}",
                cfg.clip_id_prefix,
                new_track_id.to_canonical_string()
            ));
            let new_edge_id = deterministic_id(&format!(
                "{}:edge:{}",
                cfg.clip_id_prefix,
                new_track_id.to_canonical_string()
            ));
            let inst_device =
                yeban_model::builtin_instrument::builtin_instrument_device(new_dev_id);
            let new_track = yeban_model::TrackV3 {
                id: new_track_id,
                name: track_label,
                kind: TrackKind::Midi,
                solo_safe: true,
                devices: vec![inst_device.clone()],
                ..yeban_model::TrackV3::default()
            };
            let display_index = project_clone.display_track_ids().len();
            project_clone.tracks.insert(new_track_id, new_track.clone());
            project_clone.routing_graph.nodes.push(new_track_id);
            let edge = yeban_model::RoutingEdge {
                id: new_edge_id,
                source_node: new_track_id,
                destination_node: project_clone.master_bus_track_id,
                kind: yeban_model::RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            };
            project_clone.routing_graph.edges.insert(new_edge_id, edge);
            auto_ops.push(Op::AddTrack {
                track: yeban_model::TrackV3 {
                    devices: Vec::new(),
                    ..new_track
                },
                index: Some(display_index),
            });
            auto_ops.push(Op::AddRoutingNode { node: new_track_id });
            auto_ops.push(Op::InsertDevice {
                track_id: new_track_id,
                slot_index: 0,
                device: inst_device,
            });
            auto_ops.push(Op::ConnectRouting { edge });
            patched = Some(project_clone);
            created_track = true;
            Some(new_track_id)
        } else {
            None
        };
        auto_track = target_track;
    }
    if let Some(auto_track) = auto_track {
        let base_project = patched.as_ref().unwrap_or(project);
        let mut clip_id = deterministic_id(&format!(
            "{}:{}:{}",
            cfg.clip_id_prefix,
            auto_track.to_canonical_string(),
            path.to_string_lossy()
        ));
        let mut suffix = 2u32;
        while base_project.clip_pool.contains_key(&clip_id) {
            clip_id = deterministic_id(&format!(
                "{}:{}:{}:{}",
                cfg.clip_id_prefix,
                auto_track.to_canonical_string(),
                path.to_string_lossy(),
                suffix
            ));
            suffix += 1;
        }
        let placement_id = deterministic_id(&super::notes::placement_label(
            &clip_id.to_canonical_string(),
            &auto_track.to_canonical_string(),
            0,
        ));
        let entry = yeban_model::ClipPoolEntry {
            id: clip_id,
            name: path.file_stem().map_or_else(
                || cfg.default_clip_name.to_owned(),
                |stem| stem.to_string_lossy().into_owned(),
            ),
            content: ClipContent::Midi {
                notes: std::collections::BTreeMap::new(),
            },
        };
        let project_clone = patched.get_or_insert_with(|| project.clone());
        project_clone.clip_pool.insert(clip_id, entry.clone());
        auto_ops.push(Op::AddClip { clip: entry });
        auto_clip_id = Some(clip_id);
        auto_placement = Some((auto_track, clip_id, placement_id));
    }
    let project_view: &YebanProjectV1 = patched.as_ref().unwrap_or(project);

    let (track_id, clip_id) = destination(
        project_view,
        &MidiImportOptions {
            track_id: track_id_opt.or(auto_track),
            clip_id: clip_id_opt.or(auto_clip_id),
            split_tracks,
            adopt_track_name: false,
        },
    )
    .map_err(|err| map_import_error_for(cfg.format_label, err))?;

    let clip = project_view.clip_pool.get(&clip_id).ok_or_else(|| {
        Fault::clip_not_found_msg(format!("clip '{clip_id}' not found in clip pool"))
    })?;

    match &clip.content {
        ClipContent::Midi { notes } => {
            if !notes.is_empty() {
                return Err(Fault::conflict_msg(format!(
                    "destination clip '{clip_id}' is not empty (contains {} notes)",
                    notes.len()
                )));
            }
        }
        ClipContent::Audio { .. } => {
            return Err(Fault::invalid_param_msg(format!(
                "destination clip '{clip_id}' is an audio clip, not a MIDI clip"
            )));
        }
    }

    let bytes = super::store::read_bounded(&path, 32 * 1024 * 1024, &path.display().to_string())?;

    let (parsed, extra) = parse(&path, &bytes)?;

    let source_ppq_check = u64::from(parsed.ppq.max(1));
    let max_tick = yeban_model::project::MAX_TIMELINE_TICK;
    for note in &parsed.notes {
        let model_start = note
            .start_tick
            .saturating_mul(MODEL_PPQ)
            .saturating_div(source_ppq_check);
        let model_end = note
            .end_tick
            .saturating_mul(MODEL_PPQ)
            .saturating_add(source_ppq_check - 1)
            .saturating_div(source_ppq_check);
        if model_start > max_tick || model_end > max_tick {
            return Err(fault_json!(
                out_of_range,
                format!(
                    "imported {} note tick ({model_end}) exceeds maximum {max_tick}",
                    cfg.format_label
                ),
                "reason": "noteTickOutOfRange",
                "value": model_end,
                "max": max_tick,
            ));
        }
    }

    let mut auto_placement_value: Option<yeban_model::ClipPlacement> = None;
    if let Some((auto_track, auto_clip, placement_id)) = auto_placement {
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
            clip_id: auto_clip,
            start_tick: 0,
            duration_ticks: span_in_model.max(MODEL_PPQ),
            ..yeban_model::ClipPlacement::default()
        };
        auto_ops.push(Op::AddClipPlacement {
            track_id: auto_track,
            placement,
        });
        auto_placement_value = Some(placement);
    }

    let plan_view_owned: Option<YebanProjectV1> =
        match (auto_placement, auto_placement_value.as_ref()) {
            (Some((auto_track, _, _)), Some(placement)) => {
                let mut view = project_view.clone();
                view.tracks
                    .get_mut(&auto_track)
                    .expect("自建落点的轨必须在工程视图里")
                    .clips
                    .insert(placement.id, *placement);
                Some(view)
            }
            _ => None,
        };
    let plan_view: &YebanProjectV1 = plan_view_owned.as_ref().unwrap_or(project_view);

    let mut plan = plan_midi_import(
        plan_view,
        &parsed,
        &MidiImportOptions {
            track_id: Some(track_id),
            clip_id: Some(clip_id),
            split_tracks,
            adopt_track_name: created_track,
        },
    )
    .map_err(|err| map_import_error_for(cfg.format_label, err))?;

    if !auto_ops.is_empty() {
        // Fold AddNote ops targeting our freshly created `auto_clip_id` straight into its
        // `Op::AddClip` so large single-track MIDI imports stay well below MAX_COMMIT_OPS.
        if let Some(fresh_clip) = auto_clip_id
            && let Some(clip_op_pos) = auto_ops
                .iter()
                .position(|op| matches!(op, Op::AddClip { clip } if clip.id == fresh_clip))
        {
            let mut remainder = Vec::with_capacity(plan.ops.len());
            let mut bulk_notes = std::collections::BTreeMap::new();
            for op in plan.ops.drain(..) {
                match op {
                    Op::AddNote {
                        clip_id: note_clip,
                        note,
                        ..
                    } if note_clip == fresh_clip => {
                        bulk_notes.insert(note.id, note);
                    }
                    other => remainder.push(other),
                }
            }
            if !bulk_notes.is_empty()
                && let Op::AddClip { clip } = &mut auto_ops[clip_op_pos]
                && let ClipContent::Midi { notes } = &mut clip.content
            {
                notes.extend(bulk_notes);
            }
            auto_ops.append(&mut remainder);
        } else {
            auto_ops.append(&mut plan.ops);
        }
        plan.ops = auto_ops;
    }

    let mut adopted_tempo_bpm = None;
    let mut adopted_time_signature = None;
    let mut adopted_tempo_map: std::collections::BTreeMap<u64, f64> =
        std::collections::BTreeMap::new();
    let mut adopted_time_signature_map: std::collections::BTreeMap<u64, (u8, u8)> =
        std::collections::BTreeMap::new();
    let mut adopted_key_signature = None;
    let mut adopted_track_name = None;
    let mut adopted_title = None;
    let mut adopted_copyright = None;

    for op in &plan.ops {
        match op {
            Op::SetTempo { new_bpm, .. } => adopted_tempo_bpm = Some(*new_bpm),
            Op::SetTempoPoint {
                tick,
                new_bpm: Some(bpm),
                ..
            } => {
                adopted_tempo_map.insert(*tick, *bpm);
            }
            Op::SetTimeSignature {
                new_time_signature, ..
            } => {
                adopted_time_signature =
                    Some((new_time_signature.numerator, new_time_signature.denominator));
            }
            Op::SetTimeSignaturePoint {
                tick,
                new_time_signature: Some(ts),
                ..
            } => {
                adopted_time_signature_map.insert(*tick, (ts.numerator, ts.denominator));
            }
            Op::SetKeySignature {
                new_key_signature, ..
            } => {
                adopted_key_signature = new_key_signature.map(|ks| (ks.sharps_flats, ks.is_minor));
            }
            Op::SetTrackName { new_name, .. } => {
                adopted_track_name = Some(new_name.clone());
            }
            Op::SetTitle { new_title, .. } => adopted_title = Some(new_title.clone()),
            Op::SetAuthor { new_author, .. } => adopted_copyright = Some(new_author.clone()),
            _ => {}
        }
    }

    // T-FIX-2020601: with per-point tempo adoption, a dropped map
    // point no longer voids the base tempo. No SetTempo op plus an
    // adopted map point means the resulting base is the project bpm
    // (file base already equal, or T-FIX-2020899: the first tempo
    // point is late and the prevailing base bpm is kept as-is).
    if adopted_tempo_bpm.is_none()
        && plan
            .losses
            .aux_events
            .get(&MidiAuxEventKind::Tempo)
            .is_some_and(|c| c.read > 0 && (c.dropped == 0 || !adopted_tempo_map.is_empty()))
    {
        adopted_tempo_bpm = Some(project.bpm);
    }
    if adopted_time_signature.is_none()
        && plan
            .losses
            .aux_events
            .get(&MidiAuxEventKind::TimeSignature)
            .is_some_and(|c| c.read > 0 && c.dropped == 0)
    {
        adopted_time_signature = Some((
            project.time_signature.numerator,
            project.time_signature.denominator,
        ));
    }
    let target_empty = import_target_is_empty(project);
    if adopted_key_signature.is_none()
        && target_empty
        && plan
            .losses
            .aux_events
            .get(&MidiAuxEventKind::KeySignature)
            .is_some_and(|c| c.read > 0 && c.dropped == 0)
    {
        adopted_key_signature = project
            .key_signature
            .map(|ks| (ks.sharps_flats, ks.is_minor));
    }
    if adopted_tempo_map.is_empty()
        && target_empty
        && !project.tempo_map.is_empty()
        && plan
            .losses
            .aux_events
            .get(&MidiAuxEventKind::Tempo)
            .is_some_and(|c| c.read > 1 && c.dropped == 0)
    {
        adopted_tempo_map = project.tempo_map.clone();
    }
    if adopted_time_signature_map.is_empty()
        && target_empty
        && !project.time_signature_map.is_empty()
        && plan
            .losses
            .aux_events
            .get(&MidiAuxEventKind::TimeSignature)
            .is_some_and(|c| c.read > 1 && c.dropped == 0)
    {
        adopted_time_signature_map = project
            .time_signature_map
            .iter()
            .map(|(t, ts)| (*t, (ts.numerator, ts.denominator)))
            .collect();
    }
    if adopted_track_name.is_none()
        && plan
            .losses
            .aux_events
            .get(&MidiAuxEventKind::TrackName)
            .is_some_and(|c| c.read > 0 && c.dropped == 0)
        && let Some(track) = project.tracks.get(&track_id)
    {
        adopted_track_name = Some(track.name.clone());
    }

    let mut created_tracks = Vec::new();
    let mut pending_track: Option<(EntityId, String)> = None;
    for op in &plan.ops {
        match op {
            Op::AddTrack { track, .. } => {
                pending_track = Some((track.id, track.name.clone()));
            }
            Op::AddClipPlacement {
                track_id,
                placement,
            } => {
                if let Some((pending_id, name)) = pending_track.take()
                    && pending_id == *track_id
                {
                    created_tracks.push(CreatedTrackInfo {
                        track_id: *track_id,
                        track_name: name,
                        clip_id: placement.clip_id,
                    });
                }
            }
            _ => {}
        }
    }
    // T-FIX-2020594 (ISS-MYA1CBTD-64D32B): a created track may be renamed by
    // a later SetTrackName (the auto-created target starts with the file
    // stem, then adopts the source track name). The receipt must report the
    // final actual name, not the AddTrack placeholder.
    for op in &plan.ops {
        if let Op::SetTrackName {
            track_id, new_name, ..
        } = op
        {
            for created in created_tracks.iter_mut() {
                if created.track_id == *track_id {
                    created.track_name = new_name.clone();
                }
            }
        }
    }

    Ok((
        MidiImport {
            path,
            byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            format: plan.losses.format.number(),
            source_ppq: plan.ppq,
            target_ppq: MODEL_PPQ,
            track_id,
            clip_id,
            note_count: plan.notes,
            audible_notes: plan.audible_notes,
            clipped_notes: plan.clipped_notes,
            target_duration_ticks: plan.target_duration_ticks,
            required_duration_ticks: plan.required_duration_ticks,
            lyric_counts: plan.lyrics,
            losses: plan.losses,
            adopted_tempo_bpm,
            adopted_time_signature,
            adopted_tempo_map: (!adopted_tempo_map.is_empty()).then_some(adopted_tempo_map),
            adopted_time_signature_map: (!adopted_time_signature_map.is_empty())
                .then_some(adopted_time_signature_map),
            adopted_key_signature,
            adopted_track_name,
            adopted_title,
            adopted_copyright,
            ops: plan.ops,
            created_tracks,
        },
        extra,
    ))
}

/// 把规划产物格式化为结构化 JSON 视图。
pub fn describe(import: &MidiImport) -> Value {
    let losses_val: Value = serde_json::from_str(&import.losses.to_json())
        .unwrap_or_else(|_| Value::String(import.losses.to_json()));
    let mut inert_ccs: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
    for op in &import.ops {
        if let Op::SetAutomationLane {
            target: yeban_model::AutomationTarget::MidiCc { controller, .. },
            ..
        } = op
            && !yeban_model::articulation::ALL_KNOWN_ENGINE_MIDI_CCS.contains(controller)
        {
            inert_ccs.insert(*controller);
        }
    }
    let mut warnings: Vec<Value> = Vec::new();
    // T-FIX-2020521 (ISS-MY9ZE91Z-32ED45): dropped meta/aux events must be
    // disclosed on the receipt itself, not only inside data.losses, so the
    // content/structuredContent summary cannot report a plain success.
    let loss_total = import.losses.loss_total();
    if loss_total > 0 {
        warnings.push(json!({
            "code": "midiImportLosses",
            "lossTotal": loss_total,
            "skippedEmptyTracks": import.losses.empty_tracks_skipped,
            "skippedControlTracks": import.losses.control_tracks_skipped,
            "unmappedProgramChanges": import.losses.unmapped_program_changes,
            "message": "MIDI import skipped note-less tracks, dropped meta/aux events, or substituted the default timbre for unmapped program changes; see data.losses for per-kind counts and reasons",
        }));
    }
    if !inert_ccs.is_empty() {
        let list: Vec<u8> = inert_ccs.into_iter().collect();
        warnings.push(json!({
            "code": "inertMidiCcLanes",
            "controllers": list,
            "message": "generic MIDI CC automation lanes were preserved for editing and export but are not consumed by DSP rendering",
        }));
    }

    let (created_track_count, created_clip_count) = created_tracks_and_clips(&import.ops);
    let mut out = json!({
        "op": "import_midi",
        "path": import.path.display().to_string(),
        "byteLen": import.byte_len,
        "format": import.format,
        "sourcePpq": import.source_ppq,
        "targetPpq": import.target_ppq,
        "trackId": import.track_id.to_canonical_string(),
        "clipId": import.clip_id.to_canonical_string(),
        "noteCount": import.note_count,
        "createdTrackCount": created_track_count,
        "createdClipCount": created_clip_count,
        "skippedEmptyTracks": import.losses.empty_tracks_skipped,
        "skippedControlTracks": import.losses.control_tracks_skipped,
        "unmappedProgramChanges": import.losses.unmapped_program_changes,
        "audibleNotes": import.audible_notes,
        "clippedNotes": import.clipped_notes,
        "targetDurationTicks": import.target_duration_ticks,
        "requiredDurationTicks": import.required_duration_ticks,
        "lyricCounts": {
            "attached": import.lyric_counts.attached,
            "orphan": import.lyric_counts.dropped,
            "dropped": import.lyric_counts.dropped,
            "read": import.lyric_counts.read,
            "nonUtf8": import.lyric_counts.non_utf8,
            "empty": import.lyric_counts.empty,
        },
        "losses": losses_val,
        "lossTotal": import.losses.loss_total(),
        "adoptedTempoBpm": import.adopted_tempo_bpm,
        "adoptedTimeSignature": import.adopted_time_signature.map(|(n, d)| json!({ "numerator": n, "denominator": d })),
        "adoptedTempoMap": import.adopted_tempo_map.as_ref().map(|m| {
            m.iter().map(|(t, bpm)| (t.to_string(), json!(*bpm))).collect::<std::collections::BTreeMap<String, Value>>()
        }),
        "adoptedTimeSignatureMap": import.adopted_time_signature_map.as_ref().map(|m| {
            m.iter().map(|(t, (num, den))| (t.to_string(), json!({ "numerator": num, "denominator": den }))).collect::<std::collections::BTreeMap<String, Value>>()
        }),
        "adoptedKeySignature": import.adopted_key_signature.map(|(sf, m)| json!({ "sharpsFlats": sf, "isMinor": m })),
        "adoptedTrackName": import.adopted_track_name,
        "adoptedTitle": import.adopted_title,
        "adoptedCopyright": import.adopted_copyright,
        "createdTracks": import.created_tracks.iter().map(|t| json!({
            "trackId": t.track_id.to_canonical_string(),
            "name": t.track_name,
            "clipId": t.clip_id.to_canonical_string(),
        })).collect::<Vec<_>>(),
    });
    if !warnings.is_empty() {
        out["warnings"] = Value::Array(warnings);
    }
    out
}

/// 共享的乐谱导入原子提交实现（`import_midi` 与 `import_musicxml` 共用）。
pub(super) fn apply_with_payload(
    domain: &mut super::Domain,
    message: String,
    ops: &[Op],
    mut payload: Value,
) -> Result<ToolResponse, Fault> {
    super::undo_session::check_batch_size(ops.len()).map_err(super::undo_refusal_to_fault)?;
    let now_ms = domain.now_ms();
    let commit_id = {
        let super::Domain {
            active,
            graph,
            undo,
            ..
        } = domain;
        let active = active.as_mut().ok_or_else(super::no_active_project)?;
        *active.cached_digest.borrow_mut() = None;
        *active.clip_digest_cache.borrow_mut() = super::store::ClipDigestCache::new();
        super::undo_session::commit(
            graph.make_mut(),
            &mut active.project,
            undo,
            CommitRequest {
                now_ms,
                origin: OpOrigin::McpEdit {
                    agent_name: super::AGENT_NAME.to_owned(),
                },
                message,
                ops: ops.to_vec(),
            },
        )
        .map_err(super::undo_refusal_to_fault)?
    };

    let record = domain
        .graph
        .commits
        .get(&commit_id)
        .cloned()
        .ok_or_else(|| {
            Fault::entity_not_found_msg(format!("commit {commit_id} not found after commit"))
        })?;

    if let Value::Object(ref mut map) = payload {
        map.insert("commit".to_owned(), super::commit_summary(&record));
        map.insert("applied".to_owned(), Value::Bool(true));
        map.insert("commitCount".to_owned(), Value::from(domain.commit_count()));
        // 直接导入落 main 会移动基线（速度/拍号/音符），回执必须与
        // propose/merge/save 同口径披露未合并提案集合（有界 id），
        // 不能让既有提案被静默搁浅成不可合并/不可试听。
        map.insert(
            "pendingProposals".to_owned(),
            super::pending_disclosure_value(domain, super::PendingDisclosure::NoSave),
        );
    }
    Ok(ToolResponse::success(payload))
}

/// 执行 MIDI 导入：原子提交所有 ops 到撤销历史中。
pub fn apply(domain: &mut super::Domain, import: &MidiImport) -> Result<ToolResponse, Fault> {
    apply_with_payload(
        domain,
        format!("import_midi {}", import.path.display()),
        &import.ops,
        describe(import),
    )
}
