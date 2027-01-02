//! `yeban_import_musicxml` 的实现 —— 把 MusicXML / `.mxl` 文件从磁盘导入进空的 MIDI 片段。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use yeban_midi::import::{MidiImportLosses, MidiLyricCounts};
use yeban_midi::musicxml::{parse_musicxml, score_to_parsed_midi};
use yeban_midi::mxl::parse_mxl;
use yeban_model::project::YebanProjectV1;
use yeban_model::{EntityId, Op};

use crate::tools::ToolResponse;

use super::error::Fault;
use super::import_midi::{
    CreatedTrackInfo, ScoreImportConfig, apply_with_payload, plan_with_parser,
};

/// 一次 `yeban_import_musicxml` 的只读规划产物。
///
/// 调号不在采纳面内：MusicXML 的 `key`/`clef` 元素未实现（登记在
/// `unsupported_elements`），`key_signatures` 恒空，故本结构与 `describe()`
/// 都没有 `adoptedKeySignature` 字段（T-FIX-2017402 删除恒 null 字段，
/// 与 MIDI 面同名字段的真实采纳语义区分）。
#[derive(Debug, Clone)]
pub struct MusicXmlImport {
    /// 源 MusicXML / `.mxl` 文件路径。
    pub path: PathBuf,
    /// 源文件字节长度。
    pub byte_len: u64,
    /// 文件声明的 `divisions`（每四分音符的单位数）。
    pub divisions: u32,
    /// 源文件的部件数。
    pub parts: usize,
    /// 源文件的时间分度（恒为 960 PPQ）。
    pub source_ppq: u16,
    /// 工程目标时间分度（恒为 960 PPQ）。
    pub target_ppq: u64,
    /// 目标音轨身份。
    pub track_id: EntityId,
    /// 目标片段身份。
    pub clip_id: EntityId,
    /// 导入的音符总数。
    pub note_count: usize,
    /// 导入后实际落在本轨摆放窗内、播放能听到的音符数。
    pub audible_notes: usize,
    /// 超出目标摆放时值而被裁剪的音符数。
    pub clipped_notes: usize,
    /// 目标摆放当前的时值（tick）。
    pub target_duration_ticks: u64,
    /// 目标摆放容纳全部内容所需的最小时长（tick）。
    pub required_duration_ticks: u64,
    /// 歌词读取、归属与丢弃计数（取自 `<lyric><text>`；按 `attach_lyrics` 同口径）。
    pub lyric_counts: MidiLyricCounts,
    /// 音符与歌词以外的逐类丢失统计。
    pub losses: MidiImportLosses,
    /// 采纳到工程全局 `bpm` 的速度（未采纳为 `None`）。
    pub adopted_tempo_bpm: Option<f64>,
    /// 采纳到工程全局 `time_signature` 的拍号（未采纳为 `None`）。
    pub adopted_time_signature: Option<(u8, u8)>,
    /// 采纳到工程全局 `tempo_map` 的变速点表（未采纳为 `None`）。
    pub adopted_tempo_map: Option<BTreeMap<u64, f64>>,
    /// 采纳到工程全局 `time_signature_map` 的变拍点表（未采纳为 `None`）。
    pub adopted_time_signature_map: Option<BTreeMap<u64, (u8, u8)>>,
    /// 采纳到目标轨的轨名（未采纳为 `None`）。
    pub adopted_track_name: Option<String>,
    /// 采纳到工程全局 `title` 的作品标题（未采纳为 `None`）。
    pub adopted_title: Option<String>,
    /// 采纳到工程全局 `author` 的版权声明（未采纳为 `None`）。
    pub adopted_copyright: Option<String>,
    /// 白名单之外的元素名 ⇒ 出现次数（出现即容错跳过，只登记）。
    pub ignored_elements: BTreeMap<String, u64>,
    /// 已知但本 MVP 未实现的元素名 ⇒ 出现次数。
    pub unsupported_elements: BTreeMap<String, u64>,
    /// 待原子提交的模型操作序列。
    pub ops: Vec<Op>,
    /// 多轨拆分时额外创建的音轨列表（MusicXML 恒为单轨，恒为空 Vec）。
    pub created_tracks: Vec<CreatedTrackInfo>,
}

/// 只读规划：从磁盘读取 MusicXML / `.mxl` 文件，校验目标音轨与片段，产出编辑操作。
pub fn plan(
    project: &YebanProjectV1,
    arguments: &Map<String, Value>,
) -> Result<MusicXmlImport, Fault> {
    let (base, (divisions, parts, ignored_elements, unsupported_elements)) = plan_with_parser(
        project,
        arguments,
        ScoreImportConfig {
            format_label: "MusicXML",
            clip_id_prefix: "import-musicxml-clip",
            default_clip_name: "Imported MusicXML",
            allow_split_tracks: true,
        },
        |path, bytes| {
            let is_mxl = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mxl"));
            let score = if is_mxl {
                parse_mxl(bytes).map_err(|error| error.to_string())
            } else {
                parse_musicxml(bytes).map_err(|error| error.to_string())
            }
            .map_err(|message| {
                Fault::invalid_param_msg(format!(
                    "failed to parse MusicXML file '{}': {message}",
                    path.display()
                ))
            })?;
            let parsed = score_to_parsed_midi(&score);
            Ok((
                parsed,
                (
                    score.divisions,
                    score.parts.len(),
                    score.ignored_elements,
                    score.unsupported_elements,
                ),
            ))
        },
    )?;

    Ok(MusicXmlImport {
        path: base.path,
        byte_len: base.byte_len,
        divisions,
        parts,
        source_ppq: base.source_ppq,
        target_ppq: base.target_ppq,
        track_id: base.track_id,
        clip_id: base.clip_id,
        note_count: base.note_count,
        audible_notes: base.audible_notes,
        clipped_notes: base.clipped_notes,
        target_duration_ticks: base.target_duration_ticks,
        required_duration_ticks: base.required_duration_ticks,
        lyric_counts: base.lyric_counts,
        losses: base.losses,
        adopted_tempo_bpm: base.adopted_tempo_bpm,
        adopted_time_signature: base.adopted_time_signature,
        adopted_tempo_map: base.adopted_tempo_map,
        adopted_time_signature_map: base.adopted_time_signature_map,
        adopted_track_name: base.adopted_track_name,
        adopted_title: base.adopted_title,
        adopted_copyright: base.adopted_copyright,
        ignored_elements,
        unsupported_elements,
        ops: base.ops,
        created_tracks: base.created_tracks,
    })
}

/// 把规划产物格式化为结构化 JSON 视图。
pub fn describe(import: &MusicXmlImport) -> Value {
    let losses_val: Value = serde_json::from_str(&import.losses.to_json())
        .unwrap_or_else(|_| Value::String(import.losses.to_json()));
    let ignored_total = yeban_midi::musicxml::element_occurrences_total(&import.ignored_elements);
    let unsupported_total =
        yeban_midi::musicxml::element_occurrences_total(&import.unsupported_elements);
    let loss_total =
        import
            .losses
            .musicxml_loss_total(import.lyric_counts, ignored_total, unsupported_total);
    let mut losses_val = losses_val;
    let ignored_elements_val = json!(&import.ignored_elements);
    let unsupported_elements_val = json!(&import.unsupported_elements);
    // T-FIX-2021061: `lossTotal` includes ignored/unsupported element
    // occurrences and dropped lyrics on top of MIDI planning losses. Expose
    // the complete named ledger inside `data.losses` (including every
    // container/leaf element name with its count) and make `losses.loss_total`
    // equal the top-level `lossTotal` so every counted loss is named and the
    // total reconciles with its detail instead of hiding element losses from
    // `losses` and forcing callers to reconstruct them from separate maps.
    if let Value::Object(losses) = &mut losses_val {
        losses.insert(
            "midi_loss_total".to_owned(),
            Value::from(import.losses.loss_total()),
        );
        losses.insert(
            "lyrics_dropped".to_owned(),
            Value::from(import.lyric_counts.dropped),
        );
        losses.insert("ignored_elements".to_owned(), ignored_elements_val.clone());
        losses.insert(
            "unsupported_elements".to_owned(),
            unsupported_elements_val.clone(),
        );
        losses.insert("loss_total".to_owned(), Value::from(loss_total));
    }
    let warnings = if loss_total > 0 {
        vec![json!({
            "code": "musicxmlImportLosses",
            "lossTotal": loss_total,
            "message": "some MusicXML elements or performance attributes were not adopted; see data.losses (named ledger: midi_loss_total, lyrics_dropped, ignored_elements, unsupported_elements, loss_total), data.ignoredElements and data.unsupportedElements",
        })]
    } else {
        Vec::new()
    };

    json!({
        "op": "import_musicxml",
        "path": import.path.display().to_string(),
        "byteLen": import.byte_len,
        "divisions": import.divisions,
        "parts": import.parts,
        "sourcePpq": import.source_ppq,
        "targetPpq": import.target_ppq,
        "trackId": import.track_id.to_canonical_string(),
        "clipId": import.clip_id.to_canonical_string(),
        "noteCount": import.note_count,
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
        "lossTotal": loss_total,
        "warnings": warnings,
        "adoptedTempoBpm": import.adopted_tempo_bpm,
        "adoptedTimeSignature": import.adopted_time_signature.map(|(n, d)| json!({ "numerator": n, "denominator": d })),
        "adoptedTempoMap": import.adopted_tempo_map.as_ref().map(|m| {
            m.iter().map(|(t, bpm)| (t.to_string(), json!(*bpm))).collect::<BTreeMap<String, Value>>()
        }),
        "adoptedTimeSignatureMap": import.adopted_time_signature_map.as_ref().map(|m| {
            m.iter().map(|(t, (num, den))| (t.to_string(), json!({ "numerator": num, "denominator": den }))).collect::<BTreeMap<String, Value>>()
        }),
        "adoptedTrackName": import.adopted_track_name,
        "adoptedTitle": import.adopted_title,
        "adoptedCopyright": import.adopted_copyright,
        "ignoredElements": ignored_elements_val,
        "unsupportedElements": unsupported_elements_val,
        "createdTracks": import.created_tracks.iter().map(|t| json!({
            "trackId": t.track_id.to_canonical_string(),
            "name": t.track_name,
            "clipId": t.clip_id.to_canonical_string(),
        })).collect::<Vec<_>>(),
    })
}

/// 执行 MusicXML 导入：原子提交所有 ops 到撤销历史中。
pub fn apply(domain: &mut super::Domain, import: &MusicXmlImport) -> Result<ToolResponse, Fault> {
    apply_with_payload(
        domain,
        format!("import_musicxml {}", import.path.display()),
        &import.ops,
        describe(import),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_midi::import::MidiLossCount;
    use yeban_midi::midi::MidiFormat;

    fn sample_import() -> MusicXmlImport {
        MusicXmlImport {
            path: PathBuf::from("score.musicxml"),
            byte_len: 0,
            divisions: 1,
            parts: 1,
            source_ppq: 960,
            target_ppq: 960,
            track_id: EntityId::default(),
            clip_id: EntityId::default(),
            note_count: 0,
            audible_notes: 0,
            clipped_notes: 0,
            target_duration_ticks: 0,
            required_duration_ticks: 0,
            lyric_counts: MidiLyricCounts::default(),
            losses: MidiImportLosses {
                format: MidiFormat::SingleTrack,
                file_tracks: 1,
                track_partitions_dropped: 0,
                distinct_channels: 0,
                empty_tracks_skipped: 0,
                control_tracks_skipped: 0,
                zero_duration_notes_clamped: 0,
                unmapped_program_changes: 0,
                note_channel_values: MidiLossCount::default(),
                note_off_velocity_values: MidiLossCount::default(),
                aux_events: BTreeMap::new(),
                aux_reasons: BTreeMap::new(),
            },
            adopted_tempo_bpm: None,
            adopted_time_signature: None,
            adopted_tempo_map: None,
            adopted_time_signature_map: None,
            adopted_track_name: None,
            adopted_title: None,
            adopted_copyright: None,
            ignored_elements: BTreeMap::new(),
            unsupported_elements: BTreeMap::new(),
            ops: Vec::new(),
            created_tracks: Vec::new(),
        }
    }

    /// T-FIX-2017402 I1：MusicXML 的 key/clef 未实现、调号永不采纳，
    /// describe 不得再输出恒 null 的 adoptedKeySignature 误导调用方。
    #[test]
    fn describe_omits_adopted_key_signature() {
        let view = describe(&sample_import());
        assert!(
            view.get("adoptedKeySignature").is_none(),
            "adoptedKeySignature 必须缺席而非恒 null：{view}"
        );
        assert!(view.get("adoptedTempoBpm").is_some());
        assert!(view.get("adoptedTimeSignature").is_some());
    }
}
