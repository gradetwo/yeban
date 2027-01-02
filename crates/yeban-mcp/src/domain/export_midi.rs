//! `yeban_export_midi` 的实现 —— **只读**地把活跃工程经 `yeban-midi` 的**共享映射**

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_midi::export::{
    ControlChangeSkipReason, MidiExportError, control_change_skips, export_from_project,
};
use yeban_midi::midi::MidiFormat;
use yeban_model::AssetHash;
use yeban_model::project::YebanProjectV1;

use crate::tools::ErrorCode;

use super::error::Fault;
use super::export_range::{ExportRange, SliceStats, content_end_tick_and_seconds};

/// `data.encoding` 的取值（唯一字面量，判据从它派生）。
pub const BASE64_ENCODING: &str = "base64";

/// `data.source` 的取值：**唯一**映射入口的规范名字。
pub const MAPPING_SOURCE: &str = "yeban_midi::export::export_from_project";

/// `data.encoder` 的取值：**唯一** SMF 编码器的规范名字。
pub const ENCODER_SOURCE: &str = "yeban_midi::midi::MidiExport::to_smf_bytes";

/// RFC 4648 §4 的标准 base64 字母表（`+` / `/`，带 `=` 填充）。
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 一次 `yeban_export_midi` 的规划产物（`plan` 编字节；`apply` 依 `land_path` 内联回传或落盘）。
#[derive(Debug)]
pub struct MidiExportArtifact {
    /// SMF 字节（`MThd` + conductor `MTrk` + 每条导出轨道一条 `MTrk`）。
    pub bytes: Vec<u8>,
    /// 写进 `MThd` 的时间分度（恒为工程的 960 PPQ，[MODEL-AST-001]）。
    pub ppq: u16,
    /// 写进 `MThd` 的格式（恒为 SMF 1 / [`MidiFormat::Parallel`]）。
    pub format: MidiFormat,
    /// 导出的 `MTrk` 条数（**不含** conductor 轨）。
    pub tracks: usize,
    /// 导出的音符总数。
    pub notes: usize,
    /// tempo map 的事件条数。
    pub tempos: usize,
    /// ⭐ `#312`：**实际写进 SMF** 的歌词元事件（`FF 05`）条数。
    pub lyrics: usize,
    /// ⭐ `#312`：带 `phonemes` 的音符数（SMF 无载体 ⇒ 进 `unsupported` 的 `phonemes`）。
    pub phoneme_notes: u64,
    /// 鼓轨上被显式改成非 ch10 的音符数（强制回 ch10 后仍如实告警）。
    pub drum_channel_overrides: usize,
    /// Audible audio track count not representable in SMF (reported in `unsupported`).
    pub audio_tracks_dropped: u64,
    /// Active non-instrument FX devices not representable in SMF (reported in `unsupported`).
    pub insert_devices_dropped: u64,
    /// Looping MIDI placements not unrolled into SMF (reported in `unsupported`).
    pub looping_placements: u64,
    /// Same-pitch overlapping note pairs whose durations may shift on SMF roundtrip.
    pub overlapping_same_pitch_notes: u64,
    /// Audible empty MIDI tracks skipped because SMF track has no notes or CC lanes (`ISS-MXWG8K5W`).
    pub empty_tracks_dropped: u64,
    /// Non-empty MIDI clip names on exported tracks not representable in SMF (`ISS-MXWG8K5W`).
    pub clip_names_dropped: u64,
    /// Automation lanes whose target has no SMF representation (SendGain/DeviceParam etc.).
    pub automation_lanes_dropped: u64,
    /// Non-master tracks with a non-zero `tune_offset_cents` not representable in SMF.
    pub track_tune_dropped: u64,
    /// Non-master tracks with a non-zero `delay_samples` not representable in SMF.
    pub track_delay_dropped: u64,
    /// Non-master tracks with content excluded because `mute == true` (SMF has no mute).
    pub muted_tracks_dropped: u64,
    /// Non-master tracks with content excluded by another track's solo (SMF has no solo).
    pub solo_excluded_tracks_dropped: u64,
    /// Master bus is muted (render is silent; SMF cannot encode master mute).
    pub master_muted: bool,
    /// Master bus solo flag is set (render ignores it; SMF cannot encode it).
    pub master_soloed: bool,
    /// Sections sharing the same start tick (smf FF 06 marker dedupes to one).
    pub duplicate_section_markers: u64,
    /// Scene markers (no SMF representation; reported in `unsupported`).
    pub scene_markers_dropped: u64,
    /// ⭐ T-FIX-2003159：**实际写进 SMF** 的 CC 事件条数（泳道 CC + RPN 弯音范围 CC，
    pub control_changes: usize,
    /// ⭐ T-FIX-2003159：写出的 CC 按控制器号的分布（`{7: 2, 10: 1}`；空 = 零 CC）。
    pub control_changes_by_controller: BTreeMap<u8, usize>,
    /// ⭐ T-FIX-2003159：因门控 / 读通 / 内容缺失被跳过的 CC 点条数。
    pub control_changes_skipped: usize,
    /// ⭐ T-FIX-2003159：跳过的 CC 点按原因的分布（键 = `ControlChangeSkipReason::label`
    pub control_changes_skipped_by_reason: BTreeMap<ControlChangeSkipReason, usize>,
    /// 字节的 SHA-256（与容器 CAS 的 `AssetHash` 同一口径，调用方可直接做完整性核对）。
    pub sha256: String,
    /// 可选落盘目标（T-FIX-1131）。`None` = 维持只读 base64 契约（字节内联回传）；
    pub land_path: Option<PathBuf>,
    /// 区间选择器（ISS-MY9ZPVUY-F1C0BF）；`None` = 全工程。
    pub range: Option<ExportRange>,
    /// 切片统计（区间外排除/裁剪计数）。
    pub slice_stats: Option<SliceStats>,
    /// T-FIX-2020754: 内容末 tick（与 MusicXML 同名同义）。
    pub end_tick: u64,
    /// T-FIX-2020754: endTick 经 tempo map 积分的时长（秒）。
    pub duration_seconds: f64,
    /// ISS-MYBXA3SD-0083A8: non-blocking warnings (e.g. `exportRangeClampedToContentEnd`).
    pub warnings: Vec<Value>,
}

impl MidiExportArtifact {
    /// 工具结果的 JSON 载荷。
    #[must_use]
    pub fn data(&self) -> Value {
        let mut skipped_by_reason = serde_json::Map::new();
        for (reason, count) in &self.control_changes_skipped_by_reason {
            skipped_by_reason.insert(reason.label().to_owned(), Value::from(*count));
        }
        let mut data = json!({
            "format": format_name(self.format),
            "formatNumber": self.format.number(),
            "ppq": self.ppq,
            "tracks": self.tracks,
            "notes": self.notes,
            "tempos": self.tempos,
            "lyrics": self.lyrics,
            "controlChanges": self.control_changes,
            "controlChangesByController": serde_json::to_value(&self.control_changes_by_controller)
                .expect("控制器号分布必须能序列化"),
            "controlChangesSkipped": self.control_changes_skipped,
            "controlChangesSkippedByReason": Value::Object(skipped_by_reason),
            "bytes": self.bytes.len(),
            "encoding": BASE64_ENCODING,
            "content": base64_encode(&self.bytes),
            "sha256": self.sha256,
            "source": MAPPING_SOURCE,
            "encoder": ENCODER_SOURCE,
            "readOnly": true,
            "maxTick": self.end_tick,
            "endTick": self.end_tick,
            "durationSeconds": self.duration_seconds,
        });
        let mut unsupported: Vec<Value> = Vec::new();
        let mut counts = serde_json::Map::new();
        if self.phoneme_notes > 0 {
            unsupported.push(Value::from("phonemes"));
            counts.insert("phonemes".to_owned(), Value::from(self.phoneme_notes));
        }
        if self.audio_tracks_dropped > 0 {
            unsupported.push(Value::from("audioTracks"));
            counts.insert(
                "audioTracks".to_owned(),
                Value::from(self.audio_tracks_dropped),
            );
        }
        if self.insert_devices_dropped > 0 {
            unsupported.push(Value::from("insertDevices"));
            counts.insert(
                "insertDevices".to_owned(),
                Value::from(self.insert_devices_dropped),
            );
        }
        if self.looping_placements > 0 {
            unsupported.push(Value::from("loopingPlacements"));
            counts.insert(
                "loopingPlacements".to_owned(),
                Value::from(self.looping_placements),
            );
        }
        if self.overlapping_same_pitch_notes > 0 {
            unsupported.push(Value::from("overlappingSamePitchNotes"));
            counts.insert(
                "overlappingSamePitchNotes".to_owned(),
                Value::from(self.overlapping_same_pitch_notes),
            );
        }
        if self.empty_tracks_dropped > 0 {
            unsupported.push(Value::from("emptyTracks"));
            counts.insert(
                "emptyTracks".to_owned(),
                Value::from(self.empty_tracks_dropped),
            );
        }
        if self.clip_names_dropped > 0 {
            unsupported.push(Value::from("clipNames"));
            counts.insert("clipNames".to_owned(), Value::from(self.clip_names_dropped));
        }
        if self.automation_lanes_dropped > 0 {
            unsupported.push(Value::from("automationLanes"));
            counts.insert(
                "automationLanes".to_owned(),
                Value::from(self.automation_lanes_dropped),
            );
        }
        if self.track_tune_dropped > 0 {
            unsupported.push(Value::from("trackTune"));
            counts.insert("trackTune".to_owned(), Value::from(self.track_tune_dropped));
        }
        if self.track_delay_dropped > 0 {
            unsupported.push(Value::from("trackDelay"));
            counts.insert(
                "trackDelay".to_owned(),
                Value::from(self.track_delay_dropped),
            );
        }
        if self.muted_tracks_dropped > 0 {
            unsupported.push(Value::from("mutedTracks"));
            counts.insert(
                "mutedTracks".to_owned(),
                Value::from(self.muted_tracks_dropped),
            );
        }
        if self.solo_excluded_tracks_dropped > 0 {
            unsupported.push(Value::from("soloExcludedTracks"));
            counts.insert(
                "soloExcludedTracks".to_owned(),
                Value::from(self.solo_excluded_tracks_dropped),
            );
        }
        if self.master_muted {
            unsupported.push(Value::from("masterMute"));
            counts.insert("masterMute".to_owned(), Value::from(1));
        }
        if self.master_soloed {
            unsupported.push(Value::from("masterSolo"));
            counts.insert("masterSolo".to_owned(), Value::from(1));
        }
        if self.duplicate_section_markers > 0 {
            unsupported.push(Value::from("sectionMarkers"));
            counts.insert(
                "sectionMarkers".to_owned(),
                Value::from(self.duplicate_section_markers),
            );
        }
        if self.scene_markers_dropped > 0 {
            unsupported.push(Value::from("sceneMarkers"));
            counts.insert(
                "sceneMarkers".to_owned(),
                Value::from(self.scene_markers_dropped),
            );
        }
        data["unsupported"] = Value::Array(unsupported);
        data["unsupportedCounts"] = Value::Object(counts);
        if self.drum_channel_overrides > 0 {
            data["drumChannelOverrides"] = Value::from(self.drum_channel_overrides);
            data["drumChannelWarning"] = Value::from(format!(
                "{} 个鼓轨音符原本显式写在非 ch10 通道，已强制为 ch10（SMF 通道 9）",
                self.drum_channel_overrides
            ));
        }
        if let Some(range) = &self.range {
            data["range"] = range.to_value();
        }
        if let Some(stats) = &self.slice_stats {
            data["slice"] = stats.to_value();
        }
        if !self.warnings.is_empty() {
            data["warnings"] = Value::Array(self.warnings.clone());
        }
        if let Some(path) = &self.land_path {
            data["path"] = Value::from(path.display().to_string());
            data["inline"] = Value::from(false);
            data["landed"] = Value::from(true);
            data["readOnly"] = Value::from(false);
        } else {
            data["inline"] = Value::from(true);
            data["landed"] = Value::from(false);
            data["readOnly"] = Value::from(true);
        }
        data
    }
}

/// 规划：把活跃工程投影成 SMF 字节（**本函数不碰磁盘**、不改任何状态）。
pub fn plan(project: &YebanProjectV1) -> Result<MidiExportArtifact, Fault> {
    let export = export_from_project(project).map_err(|error| map_export_error(&error))?;
    let bytes = export.to_smf_bytes().map_err(|error| {
        Fault::domain(ErrorCode::RenderFailed, format!("SMF 编码被拒绝: {error}"))
    })?;
    let skips = control_change_skips(project).map_err(|error| map_export_error(&error))?;
    let mut audio_tracks_dropped = 0_u64;
    let mut insert_devices_dropped = 0_u64;
    let mut looping_placements = 0_u64;
    let mut empty_tracks_dropped = 0_u64;
    let mut clip_names_dropped = 0_u64;
    let mut automation_lanes_dropped = 0_u64;
    let mut track_tune_dropped = 0_u64;
    let mut track_delay_dropped = 0_u64;
    let mut muted_tracks_dropped = 0_u64;
    let mut solo_excluded_tracks_dropped = 0_u64;
    let mut duplicate_section_markers = 0_u64;
    let scene_markers_dropped = project.scenes.len() as u64;
    for track in project.tracks.values() {
        if track.id == project.master_bus_track_id {
            continue;
        }
        let has_content = !track.clips.is_empty() || track.sampler.is_some();
        if has_content && track.mute {
            muted_tracks_dropped += 1;
        } else if has_content && !project.track_is_audible(track.id) {
            solo_excluded_tracks_dropped += 1;
        }
        if track.tune_offset_cents.is_some_and(|cents| cents != 0.0) {
            track_tune_dropped += 1;
        }
        if track.delay_samples.is_some_and(|delay| delay != 0) {
            track_delay_dropped += 1;
        }
        if !track.mute
            && project.track_is_audible(track.id)
            && track.kind == yeban_model::TrackKind::Midi
        {
            let has_midi_notes = track.clips.values().any(|p| {
                project.placement_is_audible(p)
                    && project
                        .clip_pool
                        .get(&p.clip_id)
                        .and_then(|c| c.content.notes())
                        .is_some_and(|n| !n.is_empty())
            });
            let has_midi_cc = track.automation_lanes.values().any(|lane| {
                lane.read_enabled
                    && !lane.points.is_empty()
                    && matches!(
                        lane.target,
                        yeban_model::project::AutomationTarget::MidiCc { .. }
                    )
            });
            if !has_midi_notes && !has_midi_cc {
                empty_tracks_dropped += 1;
            } else {
                for p in track.clips.values() {
                    if project.placement_is_audible(p)
                        && let Some(entry) = project.clip_pool.get(&p.clip_id)
                        && matches!(entry.content, yeban_model::ClipContent::Midi { .. })
                        && !entry.name.trim().is_empty()
                    {
                        clip_names_dropped += 1;
                    }
                }
            }
        }
        if !track.mute
            && track.clips.values().any(|p| {
                project.placement_is_audible(p)
                    && matches!(
                        project.clip_pool.get(&p.clip_id).map(|c| &c.content),
                        Some(yeban_model::ClipContent::Audio { .. })
                    )
            })
        {
            audio_tracks_dropped += 1;
        }
        insert_devices_dropped += track
            .devices
            .iter()
            .filter(|d| {
                !d.bypassed
                    && matches!(
                        d.kind,
                        yeban_model::DeviceKind::InternalEffect
                            | yeban_model::DeviceKind::ExternalEffect
                    )
            })
            .count() as u64;
        automation_lanes_dropped += track
            .automation_lanes
            .values()
            .filter(|lane| {
                lane.read_enabled
                    && !lane.points.is_empty()
                    && !matches!(
                        lane.target,
                        yeban_model::project::AutomationTarget::TrackVolume { .. }
                            | yeban_model::project::AutomationTarget::TrackPan { .. }
                            | yeban_model::project::AutomationTarget::MidiCc { .. }
                    )
            })
            .count() as u64;
        looping_placements += track
            .clips
            .values()
            .filter(|p| {
                project.placement_is_audible(p)
                    && p.loop_config.enabled
                    && p.duration_ticks == 0
                    && matches!(
                        project.clip_pool.get(&p.clip_id).map(|c| &c.content),
                        Some(yeban_model::ClipContent::Midi { .. })
                    )
            })
            .count() as u64;
    }
    let mut overlapping_same_pitch_notes = 0_u64;
    for track in &export.tracks {
        let mut keys: Vec<(u8, u8, u64, u64)> = track
            .notes
            .iter()
            .map(|n| {
                (
                    n.channel.unwrap_or(track.channel),
                    n.pitch,
                    n.start_tick,
                    n.start_tick.saturating_add(n.duration_ticks),
                )
            })
            .collect();
        keys.sort_unstable_by_key(|&(ch, pitch, start, end)| (ch, pitch, start, end));
        let mut prev: Option<(u8, u8, u64)> = None;
        for (ch, pitch, start, end) in keys {
            if let Some((pch, ppitch, pend)) = prev
                && pch == ch
                && ppitch == pitch
                && start < pend
            {
                overlapping_same_pitch_notes += 1;
                prev = Some((ch, pitch, pend.max(end)));
            } else {
                prev = Some((ch, pitch, end));
            }
        }
    }
    {
        let mut ticks = std::collections::BTreeSet::new();
        for section in project.sections.values() {
            if section.name.is_empty() || section.end_tick <= section.start_tick {
                continue;
            }
            if !ticks.insert(section.start_tick) {
                duplicate_section_markers += 1;
            }
        }
    }
    let (end_tick, duration_seconds) = content_end_tick_and_seconds(project);
    Ok(MidiExportArtifact {
        ppq: export.ppq,
        format: export.format,
        tracks: export.tracks.len(),
        notes: export.tracks.iter().map(|track| track.notes.len()).sum(),
        tempos: export
            .tempos
            .iter()
            .filter(|t| t.microseconds_per_quarter.is_some())
            .count(),
        lyrics: export.lyric_events(),
        phoneme_notes: export.notes_with_phonemes(),
        drum_channel_overrides: export.drum_channel_overrides,
        audio_tracks_dropped,
        insert_devices_dropped,
        looping_placements,
        overlapping_same_pitch_notes,
        empty_tracks_dropped,
        clip_names_dropped,
        automation_lanes_dropped,
        track_tune_dropped,
        track_delay_dropped,
        muted_tracks_dropped,
        solo_excluded_tracks_dropped,
        master_muted: project
            .tracks
            .get(&project.master_bus_track_id)
            .is_some_and(|master| master.mute),
        master_soloed: project
            .tracks
            .get(&project.master_bus_track_id)
            .is_some_and(|master| master.solo),
        duplicate_section_markers,
        scene_markers_dropped,
        control_changes: export.control_change_count(),
        control_changes_by_controller: export.control_change_distribution(),
        control_changes_skipped: skips.total,
        control_changes_skipped_by_reason: skips.by_reason,
        sha256: AssetHash::of_bytes(&bytes).as_str().to_owned(),
        bytes,
        land_path: None,
        range: None,
        slice_stats: None,
        end_tick,
        duration_seconds,
        warnings: Vec::new(),
    })
}

/// [`MidiExportError`] → 契约错误码的映射（**只用 `ADR-0001` D25 的 20 值联集**，不发明新码）。
fn map_export_error(error: &MidiExportError) -> Fault {
    match error {
        MidiExportError::NoMidiContent => Fault::render_failed(
            "工程里没有任何可导出的 MIDI 音符 (没有非主总线轨道含非静音 MIDI 摆放)",
            json!({
                "reason": "noMidiContent",
                "hint": concat!(
                    "先在一条非主总线轨道上写入至少 1 个可闻 MIDI 音符 ",
                    "(velocity > 0、durationTicks > 0, 且轨道未被 mute / 未被别的 solo 排除), ",
                    "再重试 yeban_export_midi; 可用 yeban_query_project 读取 tracks 与 clip_pool 核对摆放。",
                ),
                "nextStep": {
                    "tool": "yeban_query_project",
                    "arguments": { "fields": ["tracks", "clip_pool"] },
                    "action": "核对 tracks[].clips 与 clip_pool 里哪些 MIDI 摆放可闻, 再补音符或解除 mute/solo 后重试",
                },
            }),
        ),
        MidiExportError::DanglingClip { track, clip } => Fault::clip_not_found(
            format!("轨道 {track} 的摆放引用了不存在的片段 {clip} (工程不合法)"),
            json!({
                "reason": "danglingClip",
                "field": "track.clips.clipId",
                "track": track.to_canonical_string(),
                "clip": clip.to_canonical_string(),
                "trackId": track.to_canonical_string(),
                "clipId": clip.to_canonical_string(),
                "hint": concat!(
                    "工程不合法: 这条摆放引用的片段不在 clip_pool 里。先用 ",
                    "yeban_query_project 读取 tracks 与 clip_pool, 定位这条摆放后把它移除, ",
                    "或改引一个现存片段 (经 yeban_edit_notes 的 removeClip / placement 形态), 再重试。",
                ),
                "nextStep": {
                    "tool": "yeban_query_project",
                    "arguments": { "fields": ["tracks", "clip_pool"] },
                    "action": "核对这条轨道上的摆放与 clip_pool, 再移除悬空摆放或改引现存片段",
                },
            }),
        ),
        MidiExportError::UnsupportedTimeSignature { denominator } => Fault::invalid_param(
            format!("拍号分母 {denominator} 不是 2 的幂, SMF 的拍号元事件表达不出来"),
            json!({
                "reason": "unsupportedTimeSignature",
                "field": "timeSignature.denominator",
                "denominator": denominator,
                "received": denominator,
                "expected": "2 的幂 (1 / 2 / 4 / 8 / 16 / 32)",
                "hint": concat!(
                    "用 yeban_edit_notes 的 setTimeSignature op 把工程拍号改成分母为 2 的幂 ",
                    "(例如 3/4 或 4/4), 再重试; yeban_export_midi 本身没有拍号入参。",
                ),
                "nextStep": {
                    "tool": "yeban_edit_notes",
                    "arguments": {
                        "ops": [{ "kind": "setTimeSignature", "timeSignature": "4/4" }],
                        "autoMerge": true,
                    },
                    "action": "先把工程拍号改成 4/4 (或保持节拍语义的其它 2 的幂分母), 再导出",
                },
            }),
        ),
        MidiExportError::PpqUnrepresentable { ppq } => Fault::invalid_param(
            format!("工程的 PPQ {ppq} 装不进 SMF 的时间分度字段"),
            json!({
                "reason": "ppqUnrepresentable",
                "field": "ppq",
                "ppq": ppq,
                "received": ppq,
                "expected": "1..=32767 (SMF 头的时间分度字段只有 15 位)",
                "hint": concat!(
                    "yeban_export_midi 没有 PPQ 入参, 本工具改不了工程的 PPQ。",
                    "先用 yeban_query_project 读工程全文的 PPQ; ",
                    "若工程来自外部导入或被手工篡改, 请按模型固定的 PPQ 重建工程后再导出, ",
                    "不要试图通过导出参数绕过。",
                ),
            }),
        ),
        MidiExportError::PpqMismatch { project, encoder } => Fault::conflict(
            format!(
                "工程 PPQ {project} 与编码器默认 PPQ {encoder} 不一致 —— 拒绝导出 (不许偷偷换算)"
            ),
            json!({
                "reason": "ppqMismatch",
                "field": "ppq",
                "projectPpq": project,
                "encoderPpq": encoder,
                "hint": concat!(
                    "这是工程时钟基准与编码器默认值不一致的构建缺陷, ",
                    "yeban_export_midi 没有可改的入参。请保留 projectPpq 与 encoderPpq 两个值上报管理侧; ",
                    "不要手工改工程 PPQ 绕过。",
                ),
            }),
        ),
        MidiExportError::Encode(error) => Fault::render_failed(
            format!("SMF 编码被拒绝: {error}"),
            json!({
                "reason": "encoderRejected",
                "field": "notes",
                "encoderError": error.to_string(),
                "hint": concat!(
                    "按 encoderError 定位越界音符 (pitch / velocity 必须在 0..=127, ",
                    "durationTicks 与 delta 必须装进 SMF VLQ); ",
                    "用 yeban_query_project 读取 tracks 与 clip_pool 找到音符后修正, 再重试。",
                    "若错误文本不含具体音符, 请把整条 encoderError 随问题上报。",
                ),
                "nextStep": {
                    "tool": "yeban_query_project",
                    "arguments": { "fields": ["tracks", "clip_pool"] },
                    "action": "定位越界音符并按 encoderError 修正后重试",
                },
            }),
        ),
    }
}

/// `MidiFormat` → 规范短名（响应里的 `format` 字段）。
#[must_use]
const fn format_name(format: MidiFormat) -> &'static str {
    match format {
        MidiFormat::SingleTrack => "smf0",
        MidiFormat::Parallel => "smf1",
    }
}

/// RFC 4648 §4 的标准 base64 编码（带 `=` 填充；零第三方依赖，`as_chunks::<3>()` 批量写字节）。
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    let (chunks, rem) = bytes.as_chunks::<3>();
    for &[b0, b1, b2] in chunks {
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.extend_from_slice(&[
            BASE64_ALPHABET[((triple >> 18) & 0x3F) as usize],
            BASE64_ALPHABET[((triple >> 12) & 0x3F) as usize],
            BASE64_ALPHABET[((triple >> 6) & 0x3F) as usize],
            BASE64_ALPHABET[(triple & 0x3F) as usize],
        ]);
    }
    match *rem {
        [b0] => {
            let triple = u32::from(b0) << 16;
            out.extend_from_slice(&[
                BASE64_ALPHABET[((triple >> 18) & 0x3F) as usize],
                BASE64_ALPHABET[((triple >> 12) & 0x3F) as usize],
                b'=',
                b'=',
            ]);
        }
        [b0, b1] => {
            let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            out.extend_from_slice(&[
                BASE64_ALPHABET[((triple >> 18) & 0x3F) as usize],
                BASE64_ALPHABET[((triple >> 12) & 0x3F) as usize],
                BASE64_ALPHABET[((triple >> 6) & 0x3F) as usize],
                b'=',
            ]);
        }
        _ => {}
    }
    String::from_utf8(out).expect("BASE64_ALPHABET is pure ASCII")
}
