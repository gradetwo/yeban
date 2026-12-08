//! `yeban_export_musicxml` 的实现 —— **只读**地把活跃工程经 `yeban-midi` 的**共享映射**

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_midi::musicxml_export::{MusicXmlExportError, export_musicxml, project_to_export_score};
use yeban_model::AssetHash;
use yeban_model::project::YebanProjectV1;

use super::error::Fault;

/// `data.encoding` 的取值（唯一字面量，判据从它派生）。
pub const UTF8_ENCODING: &str = "utf-8";

/// `data.source` 的取值：**唯一**映射入口的规范名字。
pub const MAPPING_SOURCE: &str =
    "yeban_midi::musicxml_export::project_to_export_score + export_musicxml";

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
        let mut data = json!({
            "parts": self.parts,
            "notes": self.notes,
            "rests": self.rests,
            "noteSegments": self.note_segments,
            "tempoEvents": self.tempo_events,
            "timeSignatureEvents": self.time_signature_events,
            "unsupported": unsupported,
            "unsupportedCounts": Value::Object(counts),
            "bytes": self.xml.len(),
            "encoding": UTF8_ENCODING,
            "content": self.xml,
            "sha256": self.sha256,
            "source": MAPPING_SOURCE,
            "readOnly": true,
        });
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
        land_path: None,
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
