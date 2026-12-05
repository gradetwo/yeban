//! `yeban_export_musicxml` 的实现 —— **只读**地把活跃工程经 `yeban-midi` 的**共享映射**
//! 投影成 MusicXML 文本，再以 UTF-8 字符串回传。
//!
//! ## 唯一实现（本模块不写第二份映射 / 写出器）
//!
//! ```text
//! YebanProjectV1
//!   └─ yeban_midi::musicxml_export::project_to_export_score  // 共享映射层 (与 app 的 --export-musicxml 同一份)
//!        └─ yeban_midi::musicxml_export::export_musicxml     // 共享写出器
//!             └─ 本模块只做 JSON 信封
//! ```
//!
//! 判据 `crates/yeban-mcp/tests/extension_tools.rs` 的
//! `export_musicxml_round_trips_in_memory_through_the_shared_mapping` 断言
//! "工具回传的 XML **逐字节等于** 共享映射直接写出的 XML"，并把 XML 喂回
//! `yeban_midi::musicxml::parse_musicxml` 数音符 —— 因此本模块不可能成为第二份会漂移的实现。
//!
//! ## 内联文本与可选落盘（T-FIX-1131 / D47 修订的 MusicXML 版）
//!
//! MusicXML 是 UTF-8 **文本**，不走 base64：`content` 就是 XML 字符串本身
//! （`encoding: "utf-8"`），调用方无需解码。
//! - 不给 `path`：维持原只读契约，XML 内联回传；回执显式标 `inline: true` / `landed: false`，
//!   不落盘、不改工程状态。
//! - 给 `path`：`apply` 复用同一份 XML，走与 render/stems 同一把尺子
//!   （`store::guard_file_output_with_extensions` 预检 +
//!   `store::write_project_atomic_with_durability` 原子落盘），回执带
//!   `path` / `bytes` / `sha256` / `durabilityWarning`。
//!
//! 工具副作用按最坏情况声明为 `SideEffect::Disk`；`dryRun` 只走 `plan`/`describe`，
//! ⛔ 不落盘（预览给出将写的目标路径）。
//!
//! ## 边界（如实登记）
//!
//! - 响应的 `content` 是**完整** MusicXML 文本；大工程会得到一个很大的字符串，
//!   调用方自己要控制上下文占用（本模块不做分页 —— 分页会把 XML 切成不可独立解析的碎片）。
//! - 映射的全部边界（静音摆放跳过、音频片段不导出、主总线不导出、循环摆放不展开、
//!   表现力字段只计数……）由 `yeban-midi` 的模块文档**唯一**登记，本模块一个字节都不重新解释。
//! - 空工程导出成功（0 部件 / 0 音符的有效空谱），⛔ 不是错误。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_midi::musicxml_export::{MusicXmlExportError, export_musicxml, project_to_export_score};
use yeban_model::AssetHash;
use yeban_model::project::YebanProjectV1;

use crate::tools::ErrorCode;

use super::error::Fault;

/// `data.encoding` 的取值（唯一字面量，判据从它派生）。
pub const UTF8_ENCODING: &str = "utf-8";

/// `data.source` 的取值：**唯一**映射入口的规范名字。
///
/// 把它写进响应而不是留给台账：调用方据此知道"这份 XML 与 app CLI 的 `--export-musicxml`
/// 是同一段代码产出的"，而不是两家各自实现。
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
    /// `Some` = `apply` 阶段把同一份文本原子写到该路径，回执带 `path`。
    ///
    /// 路径护栏在 `plan` 里预检（`store::guard_file_output_with_extensions`），落盘复用与渲染/
    /// 母带/分轨同一把尺子（`store::write_project_atomic_with_durability`），
    /// ⛔ 本模块不造第二份映射/写出实现，也不自己写盘。
    pub land_path: Option<PathBuf>,
}

impl MusicXmlExportArtifact {
    /// 工具结果的 JSON 载荷。
    ///
    /// `dryRun` 预览与真调用**共用**这一个函数（`mod.rs` 的 `describe` 把它的键并进预览），
    /// 因此"预览说的"与"真做的"逐字段相同 —— 这是 `tests/extension_tools.rs` 的 ② 号口径。
    #[must_use]
    pub fn data(&self) -> Value {
        let mut unsupported: Vec<Value> = Vec::new();
        let mut counts = serde_json::Map::new();
        for (reason, count) in &self.unsupported {
            unsupported.push(Value::from(reason.clone()));
            counts.insert(reason.clone(), Value::from(*count));
        }
        let mut data = json!({
            // 读数（与 `yeban_midi::musicxml_export::MusicXmlExportReport` 同名）。
            "parts": self.parts,
            "notes": self.notes,
            "rests": self.rests,
            "noteSegments": self.note_segments,
            "tempoEvents": self.tempo_events,
            "timeSignatureEvents": self.time_signature_events,
            // 不支持 / 被降级的项（只含条数 > 0 的原因）。
            "unsupported": unsupported,
            "unsupportedCounts": Value::Object(counts),
            // 载荷：字节长度 + XML 正文 + SHA-256（调用方三样都要，缺一都要再问一次）。
            "bytes": self.xml.len(),
            "encoding": UTF8_ENCODING,
            "content": self.xml,
            "sha256": self.sha256,
            // 事实来源：调用方据此确认这不是第二份实现。
            "source": MAPPING_SOURCE,
            // 只读：工程状态一位都没改（`mod.rs` 的 `project_after` 对它返回 `None`）。
            "readOnly": true,
        });
        // T-FIX-1131：显式区分"内联文本"与"已落盘文件"。
        // 无 path：`inline: true` / `landed: false`，`content` 是内联 XML 文本，
        // 调用方必须自己决定写到哪里 —— 不再让 Agent 按"导出给路径"的心智模型误判。
        // 有 path：`inline: false` / `landed: true`，另附 `path` / `bytes` / `sha256`
        // （后两者上面已有，此处只补 `path` 与标志位），`apply` 真的落盘。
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
/// `land_path` 由调用方 [`super::plan_export_musicxml`] 依实参设置；落盘是 `apply` 的事。
///
/// # Errors
///
/// - `NO_ACTIVE_PROJECT`：由调用方 [`super::require_active`] 判（本函数只收 `&YebanProjectV1`）；
/// - `INVALID_PARAMETER_RANGE`：拍号或 `divisions` 装不进 MusicXML 的字段。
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
        // 本层只负责"编文本"；落盘目标由 plan_export_musicxml 依实参设置。
        land_path: None,
    })
}

/// [`MusicXmlExportError`] → 契约错误码的映射（**只用 `ADR-0001` D25 的 20 值联集**，不发明新码）。
///
/// 每条 `error.data` **必须**带非空 `hint`（可执行修正指引）；能点到单一工程字段的
/// 错误同时带 `field`，能对应一个现成只读/编辑工具错误带 `nextStep`。只给错误码
/// 会让 Agent 知道"失败了"却不知道"下一步做什么"（T-FIX-1090）。
fn map_export_error(error: &MusicXmlExportError) -> Fault {
    match error {
        MusicXmlExportError::ZeroDivisions => Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "MusicXML 导出被拒绝：divisions 必须 > 0",
            json!({ "hint": "检查工程的时间分度设置" }),
        ),
        MusicXmlExportError::DivisionsNotDivisibleByBeat {
            divisions,
            denominator,
        } => Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("MusicXML 导出被拒绝：divisions {divisions} 不能被拍号分母 {denominator} 整除"),
            json!({ "hint": "检查工程的拍号分母与时间分度设置" }),
        ),
        MusicXmlExportError::InvalidTimeSignature {
            numerator,
            denominator,
        } => Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            format!("MusicXML 导出被拒绝：拍号 {numerator}/{denominator} 非法"),
            json!({ "hint": "检查工程的拍号设置（分子 > 0，分母须为 1/2/4/8/16/32）" }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_on_a_filled_project_roundtrips_through_the_parser() {
        let project = yeban_model::samples::filled_project();
        let artifact = plan(&project).expect("样例工程必须能导出");
        assert!(artifact.notes > 0, "样例工程应当导出音符");
        assert!(artifact.parts >= 1, "样例工程应当导出部件");
        assert!(!artifact.xml.is_empty(), "导出的 XML 必须非空");
        // 回读：音符数与导出报告一致（导出 → 导入往返）。
        let score = yeban_midi::musicxml::parse_musicxml(artifact.xml.as_bytes())
            .expect("导出的 XML 必须能被导入侧解析");
        assert_eq!(
            score.note_count() as u64,
            artifact.notes,
            "读回的音符数必须与导出报告一致"
        );
        let data = artifact.data();
        assert_eq!(data["encoding"], UTF8_ENCODING);
        assert_eq!(data["content"].as_str(), Some(artifact.xml.as_str()));
        assert_eq!(data["inline"], true);
        assert_eq!(data["landed"], false);
    }
}
