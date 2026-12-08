//! ISS 系：MusicXML **导出**的应用侧接线（工程 → 分数 → `.musicxml` 文本）。
//!
//! 写出器住在 `yeban-midi`（[`yeban_midi::musicxml_export::export_musicxml`]）；
//! 本模块只做"模型音符 → 写出侧分数"的一段，⛔ 不复制写出逻辑。
//!
//! ## 口径
//!
//! - 只导出**音符轨**：`TrackKind::Midi` 的 MIDI 摆放逐音符摊到同一部件；
//!   音频轨 / 音频摆放在报告里计数跳过（⛔ 不静默）。
//! - 音符时间 = `摆放.start_tick + 音符.start_tick`（960 PPQ，与内部时钟一致）。
//! - 循环摆放**不展开**：只导出第一遍，按 `loop-not-unrolled` 计数。
//! - 静音摆放跳过并计数；主总线轨跳过并计数。
//! - 表现力字段（概率 / 连击 / 微时值 / 滑音 / 弯音 / 歌词）进报告计数
//!   （MusicXML 第一期不表达这些）。
//! - 速度：`bpm` 落在 tick 0，`tempo_map` 逐 tick 输出；拍号：`time_signature` 落在 tick 0，
//!   `time_signature_map` 逐 tick 输出。

use std::collections::BTreeMap;
use std::path::Path;

use yeban_midi::musicxml_export::{MusicXmlExport, export_musicxml};
use yeban_model::YebanProjectV1;

/// 工程 → MusicXML 文本（含报告）。
///
/// # Errors
///
/// 结构与拍号参数非法时返回可读原因（见 [`yeban_midi::musicxml_export::MusicXmlExportError`]）。
pub fn export_project_musicxml(project: &YebanProjectV1) -> Result<MusicXmlExport, String> {
    let (score, skipped) = yeban_midi::musicxml_export::project_to_export_score(project);
    let mut export =
        export_musicxml(&score).map_err(|error| format!("写出 MusicXML 失败: {error}"))?;
    for (reason, occurrences) in skipped {
        *export.report.unsupported.entry(reason).or_insert(0) += occurrences;
    }
    Ok(export)
}

/// 工程 → `.musicxml` 文件（UTF-8）。
///
/// # Errors
///
/// 写出失败 / 落盘失败时返回可读原因；⛔ 不静默降级成空文件。
pub fn write_project_musicxml(
    project: &YebanProjectV1,
    path: &Path,
) -> Result<MusicXmlExport, String> {
    let export = export_project_musicxml(project)?;
    std::fs::write(path, export.xml.as_bytes())
        .map_err(|error| format!("写入 `{}` 失败: {error}", path.display()))?;
    Ok(export)
}

/// T-FIX-2005996：MusicXML 导出的文件落点报告（与 `MidiExportReport`
/// 同形状；`bytes` 是 `write_file_atomically` 的容器字节数）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicXmlExportFileReport {
    /// 最终落点。
    pub path: std::path::PathBuf,
    /// 写出的容器字节数。
    pub bytes: usize,
    /// 用过的临时文件名。
    pub temp_name: String,
    /// 持久化警告（T-FIX-691：刷目录失败时不静默报成功）。
    pub durability_warning: Option<String>,
    /// 是否替换了已存在的文件（拒绝策略下恒 false）。
    pub overwritten: bool,
    /// 写出的部件数。
    pub parts: u64,
    /// 写出的音符数。
    pub notes: u64,
    /// 写出的休止符数。
    pub rests: u64,
    /// 不支持 / 被降级的项 ⇒ 次数。
    pub unsupported: BTreeMap<String, u64>,
}

/// T-FIX-2005996：`exported-musicxml:` 回执行（与 `exported-midi:` 同格式族）。
#[must_use]
pub fn exported_musicxml_line(report: &MusicXmlExportFileReport) -> String {
    let unsupported = if report.unsupported.is_empty() {
        "-".to_owned()
    } else {
        report
            .unsupported
            .iter()
            .map(|(reason, count)| format!("{reason}:{count}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "exported-musicxml: path={} bytes={} parts={} notes={} rests={} temp={} overwritten={} durabilityWarning={} unsupported={}",
        report.path.display(),
        report.bytes,
        report.parts,
        report.notes,
        report.rests,
        report.temp_name,
        report.overwritten,
        report.durability_warning.as_deref().unwrap_or("-"),
        unsupported,
    )
}

/// T-FIX-2005996：MusicXML 导出的文件落点失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicXmlExportError {
    /// 拒绝策略下目标已存在（一个字节都不写）。
    TargetExists {
        /// 已存在的目标路径。
        path: std::path::PathBuf,
    },
    /// 写出失败（结构/拍号参数非法）。
    Export(String),
    /// 原子写盘失败。
    Save(String),
}

impl std::fmt::Display for MusicXmlExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TargetExists { path } => {
                write!(f, "目标已存在，拒绝覆盖：{}", path.display())
            }
            Self::Export(detail) => write!(f, "{detail}"),
            Self::Save(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for MusicXmlExportError {}

/// T-FIX-2005996：工程 → `.musicxml` 文件（带 T-FIX-2002193
/// 拒绝策略 + T-FIX-691 原子写盘 + 持久化警告）。
///
/// 与 `export_midi::export_project_to_file_with_policy` 同口径：
/// `overwrite=false` 且目标已存在 ⇒ 返回 [`MusicXmlExportError::TargetExists`]，
/// 一个字节都不写；否则原子写盘（同目录临时文件 + 重命名）。
///
/// # Errors
///
/// 目标已存在 / 写出失败 / 落盘失败时返回可读原因。
pub fn write_project_musicxml_with_policy(
    project: &YebanProjectV1,
    path: &Path,
    overwrite: bool,
) -> Result<MusicXmlExportFileReport, MusicXmlExportError> {
    let existed = path.exists();
    if existed && !overwrite {
        return Err(MusicXmlExportError::TargetExists {
            path: path.to_path_buf(),
        });
    }
    let export = export_project_musicxml(project).map_err(MusicXmlExportError::Export)?;
    let saved = crate::save::write_file_atomically(export.xml.as_bytes(), path)
        .map_err(|error| MusicXmlExportError::Save(error.to_string()))?;
    Ok(MusicXmlExportFileReport {
        path: saved.path,
        bytes: saved.bytes,
        temp_name: saved.temp_name,
        durability_warning: saved.durability.warning().map(str::to_owned),
        overwritten: existed,
        parts: export.report.parts,
        notes: export.report.notes,
        rests: export.report.rests,
        unsupported: export.report.unsupported,
    })
}
