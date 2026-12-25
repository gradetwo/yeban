//! ISS 系：MusicXML **导出**的应用侧接线（工程 → 分数 → `.musicxml` 文本）。

use std::collections::BTreeMap;
use std::path::Path;

use yeban_midi::musicxml_export::{
    MusicXmlExport, export_musicxml, musicxml_export_extension_rejection,
};
use yeban_model::YebanProjectV1;

/// 工程 → MusicXML 文本（含报告）。
pub fn export_project_musicxml(project: &YebanProjectV1) -> Result<MusicXmlExport, String> {
    let (score, skipped) = yeban_midi::musicxml_export::project_to_export_score(project);
    let mut export =
        export_musicxml(&score).map_err(|error| format!("写出 MusicXML 失败: {error}"))?;
    for (reason, occurrences) in skipped {
        *export.report.unsupported.entry(reason).or_insert(0) += occurrences;
    }
    Ok(export)
}

/// Reject dangling symlinks, directories, and non-regular files (FIFO/device/socket)
/// so write/rename never hangs or corrupts special files.
fn reject_non_regular_target(path: &Path) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() && std::fs::metadata(path).is_err() {
            return Err(format!(
                "output target is a dangling symlink: {}",
                path.display()
            ));
        }
        if meta.is_dir() {
            return Err(format!("output target is a directory: {}", path.display()));
        }
        if let Ok(followed) = std::fs::metadata(path)
            && !followed.is_file()
        {
            return Err(format!(
                "output target is not a regular file (FIFO/device/socket): {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// 工程 → `.musicxml` 文件（UTF-8，原子写盘）。
pub fn write_project_musicxml(
    project: &YebanProjectV1,
    path: &Path,
) -> Result<MusicXmlExport, String> {
    if let Some(rejection) = musicxml_export_extension_rejection(path) {
        return Err(rejection);
    }
    reject_non_regular_target(path)?;
    let export = export_project_musicxml(project)?;
    crate::save::write_file_atomically(export.xml.as_bytes(), path)
        .map_err(|error| format!("failed to write `{}`: {error}", path.display()))?;
    Ok(export)
}

/// T-FIX-2005996：MusicXML 导出的文件落点报告（与 `MidiExportReport`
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
    /// T-FIX-2018801：目标后缀不是 `.musicxml`（含 `.mxl` 压缩容器），
    /// 导出为纯 XML 文本，拒绝落盘。
    UnsupportedExtension {
        /// 被拒绝的目标路径。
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
            Self::UnsupportedExtension { path } => write!(
                f,
                "{}",
                musicxml_export_extension_rejection(path)
                    .unwrap_or_else(|| path.display().to_string())
            ),
            Self::Export(detail) => write!(f, "{detail}"),
            Self::Save(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for MusicXmlExportError {}

/// T-FIX-2005996：工程 → `.musicxml` 文件（带 T-FIX-2002193
pub fn write_project_musicxml_with_policy(
    project: &YebanProjectV1,
    path: &Path,
    overwrite: bool,
) -> Result<MusicXmlExportFileReport, MusicXmlExportError> {
    if musicxml_export_extension_rejection(path).is_some() {
        return Err(MusicXmlExportError::UnsupportedExtension {
            path: path.to_path_buf(),
        });
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// T-FIX-2018801 判据：导出只接受 `.musicxml`（大小写不敏感）；
    /// `.mxl`/`.xml`/`.pdf`/无后缀两面写入口都响亮拒绝、点名实际后缀且不落盘。
    #[test]
    fn non_musicxml_extension_is_rejected_loudly_and_writes_nothing() {
        let dir =
            std::env::temp_dir().join(format!("yeban-musicxml-mxl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = YebanProjectV1::default();
        for name in [
            "score.mxl",
            "score.MXL",
            "score.MxL",
            "score.xml",
            "score.pdf",
            "score",
        ] {
            let path = dir.join(name);
            let err = write_project_musicxml_with_policy(&project, &path, true)
                .expect_err("非 .musicxml 后缀应被拒");
            assert!(
                matches!(err, MusicXmlExportError::UnsupportedExtension { .. }),
                "{err}"
            );
            let text = err.to_string();
            assert!(
                text.contains("纯 XML") && text.contains(".musicxml"),
                "{text}"
            );
            assert!(!path.exists(), "{name} 不应落盘");
            assert!(write_project_musicxml(&project, &path).is_err());
            assert!(!path.exists(), "{name} 不应落盘");
        }
        for name in ["score.musicxml", "score.MUSICXML"] {
            let path = dir.join(name);
            write_project_musicxml_with_policy(&project, &path, true)
                .unwrap_or_else(|error| panic!("{name} 应通过：{error}"));
            assert!(path.exists(), "{name} 应落盘");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
