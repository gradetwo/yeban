//! `yeban_import_musicxml` 的实现 —— 把 MusicXML / `.mxl` 文件从磁盘导入进空的 MIDI 片段。
//!
//! 复用 [`super::import_midi`] 的共享规划与原子提交内核，只保留 MusicXML / `.mxl`
//! 解析、元信息字段（`divisions`/`parts`/`ignored_elements`/`unsupported_elements`）与
//! JSON 视图映射。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use yeban_midi::import::{MidiImportLosses, MidiLyricCounts};
use yeban_midi::musicxml::{parse_musicxml, score_to_parsed_midi};
use yeban_midi::mxl::parse_mxl;
use yeban_model::project::YebanProjectV1;
use yeban_model::{EntityId, Op};

use crate::tools::{ErrorCode, ToolResponse};

use super::error::Fault;
use super::import_midi::{
    CreatedTrackInfo, ScoreImportConfig, apply_with_payload, plan_with_parser,
};

/// 一次 `yeban_import_musicxml` 的只读规划产物。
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
    /// 歌词读取、归属与丢弃计数（MusicXML 无歌词事件，恒为零）。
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
    /// 采纳到工程全局 `key_signature` 的调号（未采纳为 `None`）。
    pub adopted_key_signature: Option<(i8, bool)>,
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
            allow_split_tracks: false,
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
                Fault::domain(
                    ErrorCode::InvalidParameterRange,
                    format!(
                        "failed to parse MusicXML file '{}': {message}",
                        path.display()
                    ),
                )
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
        adopted_key_signature: base.adopted_key_signature,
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
        "lossTotal": import.losses.loss_total(),
        "adoptedTempoBpm": import.adopted_tempo_bpm,
        "adoptedTimeSignature": import.adopted_time_signature.map(|(n, d)| json!({ "numerator": n, "denominator": d })),
        "adoptedTempoMap": import.adopted_tempo_map.as_ref().map(|m| {
            m.iter().map(|(t, bpm)| (t.to_string(), json!(*bpm))).collect::<BTreeMap<String, Value>>()
        }),
        "adoptedTimeSignatureMap": import.adopted_time_signature_map.as_ref().map(|m| {
            m.iter().map(|(t, (num, den))| (t.to_string(), json!({ "numerator": num, "denominator": den }))).collect::<BTreeMap<String, Value>>()
        }),
        "adoptedKeySignature": import.adopted_key_signature.map(|(sf, m)| json!({ "sharpsFlats": sf, "isMinor": m })),
        "adoptedTrackName": import.adopted_track_name,
        "adoptedTitle": import.adopted_title,
        "adoptedCopyright": import.adopted_copyright,
        "ignoredElements": import.ignored_elements,
        "unsupportedElements": import.unsupported_elements,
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
    use yeban_midi::import::MidiImportError;

    #[test]
    fn read_failure_is_an_io_error_with_a_next_step() {
        let fault = super::super::import_midi::map_import_error_for(
            "MusicXML",
            MidiImportError::Read("`/tmp/missing.musicxml`: No such file or directory".to_owned()),
        );
        assert_eq!(fault.domain_code(), Some(ErrorCode::IoError));
        let response = fault
            .to_tool_response()
            .expect("领域失败必须有 ToolResponse");
        assert_eq!(response["status"], "error");
        assert_eq!(response["error"]["code"], ErrorCode::IoError.as_str());
        assert!(
            response["error"]["data"]["next"]
                .as_str()
                .is_some_and(|next| next.contains("路径") && next.contains("权限")),
            "{response}"
        );
    }

    #[test]
    fn junk_bytes_fail_to_parse_on_both_paths() {
        assert!(
            parse_musicxml(b"not a musicxml file at all").is_err(),
            "非 XML 字节必须解析失败"
        );
        assert!(
            parse_mxl(b"not a zip at all").is_err(),
            "非 zip 字节必须解析失败"
        );
    }
}
