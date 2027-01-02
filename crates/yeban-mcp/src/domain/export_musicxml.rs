//! `yeban_export_musicxml` 的实现 —— **只读**地把活跃工程经 `yeban-midi` 的**共享映射**

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_midi::musicxml_export::{MusicXmlExportError, export_musicxml, project_to_export_score};
use yeban_model::AssetHash;
use yeban_model::project::YebanProjectV1;

use super::error::Fault;
use super::export_range::{ExportRange, SliceStats, content_end_tick_and_seconds};
use super::render::empty_project_warning;

/// `data.encoding` 的取值（唯一字面量，判据从它派生）。
pub const UTF8_ENCODING: &str = "utf-8";

/// `data.source` 的取值：**唯一**映射入口的规范名字。
pub const MAPPING_SOURCE: &str =
    "yeban_midi::musicxml_export::project_to_export_score + export_musicxml";

/// `data.unsupported` / `data.unsupportedCounts` 的**完整**键集（34 键）。
///
/// 两段来源合并而成（顺序即文档里的分组顺序）：
///
/// 1. **映射层跳过 26 键** —— [`project_to_export_score`] 返回的计数字典
///    （`crates/yeban-midi/src/musicxml_export.rs` 的 `count(&mut counts, "…")`）：
///    工程级事件落点与轨/片段被跳过的原因。
/// 2. **写出层降级 7 键** —— `export_musicxml` 的 `report.count_unsupported("…")`：
///    音符被剔除、拍号记录非法、声部/谱表被归一、同键音符重叠等。
///
/// 登记侧（`tools.rs` 的 `yeban_export_musicxml` 摘要）与本常量必须同集；
/// 判据 `tests/musicxml_export_registry.rs` 直接扫 `yeban-midi` 源码的两个计数
/// 调用形状做红对照：**新增计数键而未登记 ⇒ 该判据红**。
pub const UNSUPPORTED_KEYS: [&str; 36] = [
    // —— 映射层跳过（28）——
    "tempo-map-at-zero-ignored",
    "time-signature-map-at-zero-ignored",
    "track-missing",
    "master-track-clips-not-exported",
    "audio-track-not-exported",
    "inaudible-track-skipped",
    "muted-placement-skipped",
    "missing-clip-pool-entry",
    "loop-not-unrolled",
    "audio-clip-not-exported",
    "note-probability-not-exported",
    "note-ratchet-not-exported",
    "note-micro-timing-not-exported",
    "note-slide-not-exported",
    "note-pitch-bend-not-exported",
    "note-detune-not-exported",
    "note-lyrics-not-exported",
    "automation-lanes-not-exported",
    "track-delay-not-exported",
    "routing-edges-not-exported",
    "aux-track-not-exported",
    "insert-devices-not-exported",
    "section-markers-not-exported",
    "scene-markers-not-exported",
    "placement-offset-not-exported",
    "placement-cues-not-exported",
    "note-trimmed-to-placement",
    "empty-track-omitted",
    // —— 写出层降级（8）——
    "zero-velocity-clamped",
    "zero-duration-note",
    "pitch-out-of-range",
    "voice-or-staff-normalized",
    "overlapping-note",
    "duplicate-part-id",
    "time-signature-at-zero-ignored",
    "time-signature-record-invalid",
];

/// [`UNSUPPORTED_KEYS`] 的只读视图（判据与文档共用，避免两处各写一份）。
#[must_use]
pub const fn unsupported_keys() -> &'static [&'static str] {
    &UNSUPPORTED_KEYS
}

/// 一次 `yeban_export_musicxml` 的规划产物（`plan` 编文本；`apply` 依 `land_path` 内联回传或落盘）。
#[derive(Debug)]
pub struct MusicXmlExportArtifact {
    /// MusicXML 文本（UTF-8）。
    pub xml: String,
    /// 写出的部件数。
    pub parts: u64,
    /// 写出的音符数（已剔除零时值与越界音高）。
    pub notes: u64,
    /// 写出的休止符数（补间隙用，不是源数据）。
    pub rests: u64,
    /// 拆出的音符段数（> 音符数时说明发生了跨小节/跨事件切分）。
    pub note_segments: u64,
    /// 写出的速度事件数。
    pub tempo_events: u64,
    /// 写出的拍号事件数（不含各部件第一小节的初始拍号）。
    pub time_signature_events: u64,
    /// 不支持 / 被降级的项 ⇒ 次数。
    pub unsupported: BTreeMap<String, u64>,
    /// 文本的 SHA-256（与容器 CAS 的 `AssetHash` 同一口径，调用方可直接做完整性核对）。
    pub sha256: String,
    /// 可选落盘目标（T-FIX-1131）。`None` = 维持只读内联契约（文本内联回传）；
    pub land_path: Option<PathBuf>,
    /// 非阻断预警（空工程 `emptyProject`，与渲染共用一处定义）。
    pub warnings: Vec<Value>,
    /// 区间选择器（ISS-MY9ZPVUY-F1C0BF）；`None` = 全工程。
    pub range: Option<ExportRange>,
    /// 切片统计（区间外排除/裁剪计数）。
    pub slice_stats: Option<SliceStats>,
    /// T-FIX-2020754: 内容末 tick（与 MIDI 同名同义）。
    pub end_tick: u64,
    /// T-FIX-2020754: endTick 经 tempo map 积分的时长（秒）。
    pub duration_seconds: f64,
    /// T-FIX-2020927: 实际写出的小节数（各部件同数，与 XML `<measure>` 同源）。
    pub measures: u64,
}

impl MusicXmlExportArtifact {
    /// 工具结果的 JSON 载荷。
    #[must_use]
    pub fn data(&self) -> Value {
        let mut unsupported: Vec<Value> = Vec::new();
        let mut counts = serde_json::Map::new();
        for (reason, count) in &self.unsupported {
            unsupported.push(Value::from(reason.clone()));
            counts.insert(reason.clone(), Value::from(*count));
        }
        let cues_omitted = self
            .unsupported
            .get("placement-cues-not-exported")
            .copied()
            .unwrap_or(0);
        let mut data = json!({
            "parts": self.parts,
            "notes": self.notes,
            "rests": self.rests,
            "noteSegments": self.note_segments,
            "tempoEvents": self.tempo_events,
            "timeSignatureEvents": self.time_signature_events,
            "unsupported": unsupported,
            "unsupportedCounts": Value::Object(counts),
            "cuesOmitted": cues_omitted,
            "bytes": self.xml.len(),
            "encoding": UTF8_ENCODING,
            "content": self.xml,
            "sha256": self.sha256,
            "source": MAPPING_SOURCE,
            "readOnly": true,
            "warnings": self.warnings,
            "maxTick": self.end_tick,
            "endTick": self.end_tick,
            "durationSeconds": self.duration_seconds,
            "measures": self.measures,
        });
        if let Some(range) = &self.range {
            data["range"] = range.to_value();
        }
        if let Some(stats) = &self.slice_stats {
            data["slice"] = stats.to_value();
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

/// 规划：把活跃工程投影成 MusicXML 文本（**本函数不碰磁盘**、不改任何状态）。
pub fn plan(project: &YebanProjectV1) -> Result<MusicXmlExportArtifact, Fault> {
    let (score, skipped) = project_to_export_score(project);
    let export = export_musicxml(&score).map_err(|error| map_export_error(&error))?;
    let (end_tick, duration_seconds) = content_end_tick_and_seconds(project);
    Ok(MusicXmlExportArtifact {
        parts: export.report.parts,
        notes: export.report.notes,
        rests: export.report.rests,
        note_segments: export.report.note_segments,
        tempo_events: export.report.tempo_events,
        time_signature_events: export.report.time_signature_events,
        unsupported: {
            let mut merged = export.report.unsupported.clone();
            for (reason, occurrences) in skipped {
                *merged.entry(reason).or_insert(0) += occurrences;
            }
            merged
        },
        sha256: AssetHash::of_bytes(export.xml.as_bytes())
            .as_str()
            .to_owned(),
        xml: export.xml,
        warnings: empty_project_warning(project)
            .map(|mut warning| {
                warning["parts"] = Value::from(export.report.parts);
                warning["notes"] = Value::from(export.report.notes);
                vec![warning]
            })
            .unwrap_or_default(),
        land_path: None,
        range: None,
        slice_stats: None,
        end_tick,
        duration_seconds,
        measures: export.report.measures,
    })
}

/// [`MusicXmlExportError`] → 契约错误码的映射（**只用 `ADR-0001` D25 的 20 值联集**，不发明新码）。
fn map_export_error(error: &MusicXmlExportError) -> Fault {
    match error {
        MusicXmlExportError::ZeroDivisions => Fault::invalid_param(
            "MusicXML 导出被拒绝：divisions 必须 > 0",
            json!({ "hint": "检查工程的时间分度设置" }),
        ),
        MusicXmlExportError::DivisionsNotDivisibleByBeat {
            divisions,
            denominator,
        } => Fault::invalid_param(
            format!("MusicXML 导出被拒绝：divisions {divisions} 不能被拍号分母 {denominator} 整除"),
            json!({ "hint": "检查工程的拍号分母与时间分度设置" }),
        ),
        MusicXmlExportError::InvalidTimeSignature {
            numerator,
            denominator,
        } => Fault::invalid_param(
            format!("MusicXML 导出被拒绝：拍号 {numerator}/{denominator} 非法"),
            json!({ "hint": "检查工程的拍号设置（分子 > 0，分母须为 1/2/4/8/16/32）" }),
        ),
    }
}
