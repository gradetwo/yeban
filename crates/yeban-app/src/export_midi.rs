//! `--export-midi` 的**消费侧**：映射与编码已下移到 `yeban-midi`（与 MCP 工具**共用同一实现**）。

#![allow(unused_imports)] // 宽集合：缺失由编译器点名，多余由本行放行（账本第 339-341 轮）
use crate::save::{SaveError, write_file_atomically};
pub use yeban_midi::export::{ControlChangeSkipReason, MidiExportReport, export_from_project};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use yeban_midi::midi::{
    DEFAULT_PPQ, MidiError, MidiExport, MidiExportTrack, MidiFormat, MidiTempo,
};
use yeban_model::music::MidiNote;
use yeban_model::project::{ClipContent, ClipPlacement, YebanProjectV1};
use yeban_model::{EntityId, PPQ};

/// 导出失败的原因。
#[derive(Debug)]
pub enum MidiExportError {
    /// 映射/编码失败（领域侧，来自共享 crate）。
    Export(yeban_midi::export::MidiExportError),
    /// 编码器拒绝。
    Encode(MidiError),
    /// T-FIX-2002193：目标已存在，而调用方用的是**拒绝覆盖**策略。
    TargetExists {
        /// 已存在的目标路径。
        path: PathBuf,
    },
    /// T-FIX-2002237（ISS-MX332B9V-8460F2）：输出路径已有扩展名，但不是 SMF 的 `.mid`/`.midi`。
    InvalidExtension {
        /// 用户给出的原始输出路径（原样回显，便于定位）。
        path: PathBuf,
        /// 原路径上的扩展名文本（不含前导点）。
        received: String,
    },
    /// 原子落盘失败（I/O）。
    Save(crate::save::SaveError),
}

impl MidiExportError {
    /// T-FIX-1147：与 MCP 冻结错误码同词汇的稳定码（⛔ 不是 Rust 变体名）。
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Export(_) | Self::Encode(_) => "INVALID_PARAMETER_RANGE",
            Self::TargetExists { .. } => "CONFLICT",
            Self::InvalidExtension { .. } => "INVALID_PARAMETER_RANGE",
            Self::Save(error) => crate::export_failure_code::save_error_code(error),
        }
    }
}

impl core::fmt::Display for MidiExportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Export(e) => write!(f, "{e}"),
            Self::Encode(e) => write!(f, "{e}"),
            Self::TargetExists { path } => write!(
                f,
                "目标文件已存在 `{}` ⇒ 拒绝静默覆盖（要覆盖请走显式 overwrite 入口）",
                path.display()
            ),
            Self::InvalidExtension { path, received } => write!(
                f,
                "MIDI 导出路径扩展名与产物不符：{}（实际 .{received}，期望 .mid 或 .midi，大小写不敏感）",
                path.display()
            ),
            Self::Save(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MidiExportError {}

impl From<yeban_midi::export::MidiExportError> for MidiExportError {
    fn from(error: yeban_midi::export::MidiExportError) -> Self {
        Self::Export(error)
    }
}

/// MIDI 导出接受的扩展名（与 MCP `plan_export_midi` 的 `["mid", "midi"]` 同口径）。
const MIDI_EXPORT_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// 归一化 MIDI 导出路径（T-FIX-2002237 / ISS-MX332B9V-8460F2）。
fn prepare_midi_output_path(path: &Path) -> Result<PathBuf, MidiExportError> {
    match path.extension() {
        None => {
            let mut normalized = path.to_path_buf();
            normalized.set_extension("mid");
            Ok(normalized)
        }
        Some(ext) => {
            let ext = ext.to_string_lossy();
            if MIDI_EXPORT_EXTENSIONS
                .iter()
                .any(|expected| ext.eq_ignore_ascii_case(expected))
            {
                Ok(path.to_path_buf())
            } else {
                Err(MidiExportError::InvalidExtension {
                    path: path.to_path_buf(),
                    received: ext.into_owned(),
                })
            }
        }
    }
}

/// 把工程写成 `.mid` 文件（**覆盖策略由调用方显式指定**，T-FIX-2002193）。
pub fn export_project_to_file_with_policy(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<MidiExportReport, MidiExportError> {
    let path = prepare_midi_output_path(path.as_ref())?;
    let path = path.as_path();
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let non_regular = (meta.file_type().is_symlink() && std::fs::metadata(path).is_err())
            || meta.is_dir()
            || std::fs::metadata(path).is_ok_and(|m| !m.is_file());
        if non_regular {
            return Err(MidiExportError::Save(crate::save::SaveError::Io {
                path: path.to_path_buf(),
                action: std::borrow::Cow::Borrowed("validate output target"),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "output target is not a regular file (FIFO/device/socket/dir/dangling symlink): {}",
                        path.display()
                    ),
                ),
            }));
        }
    }
    let existed = path.exists();
    if existed && !overwrite {
        return Err(MidiExportError::TargetExists {
            path: path.to_path_buf(),
        });
    }
    let export = export_from_project(project)?;
    let bytes = export.to_smf_bytes().map_err(MidiExportError::Encode)?;
    let saved = crate::save::write_file_atomically(&bytes, path).map_err(MidiExportError::Save)?;
    let (channels_reused, max_tracks_per_channel) =
        yeban_midi::export::channel_reuse_report(&export.tracks);
    let skips = yeban_midi::export::control_change_skips(project)?; // T-FIX-2002213：同轨多通道带 CC 的受影响轨数（零字节变化，只做披露）。
    let cc_channel_conflicts = yeban_midi::export::cc_channel_conflict_report(&export.tracks);
    Ok(MidiExportReport {
        path: saved.path,
        bytes: saved.bytes,
        temp_name: saved.temp_name,
        durability_warning: saved.durability.warning().map(str::to_owned),
        tracks: export.tracks.len(),
        notes: export.tracks.iter().map(|t| t.notes.len()).sum(),
        tempos: export.tempos.len(),
        ppq: export.ppq,
        format: export.format,
        channels_reused,
        max_tracks_per_channel,
        control_changes: export.control_change_count(),
        control_changes_by_controller: export.control_change_distribution(),
        control_changes_skipped: skips.total,
        control_changes_skipped_by_reason: skips.by_reason,
        overwritten: existed,
        cc_channel_conflicts,
    })
}

/// ⭐ T-FIX-2003159：CC 分布的回执写法：`7:2,10:1`（控制器号升序）；空表写 `-`
pub(crate) fn cc_distribution_text(by_controller: &BTreeMap<u8, usize>) -> String {
    if by_controller.is_empty() {
        return "-".to_owned();
    }
    by_controller
        .iter()
        .map(|(controller, count)| format!("{controller}:{count}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// ⭐ T-FIX-2003159：CC 跳过原因的回执写法：`readDisabled:2,inaudible:1`
pub(crate) fn cc_skips_text(by_reason: &BTreeMap<ControlChangeSkipReason, usize>) -> String {
    if by_reason.is_empty() {
        return "-".to_owned();
    }
    by_reason
        .iter()
        .map(|(reason, count)| format!("{}:{count}", reason.label()))
        .collect::<Vec<_>>()
        .join(",")
}

/// 把工程写成 `.mid` 文件（**显式覆盖策略**：目标已存在时原子替换）。
pub fn export_project_to_file(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
) -> Result<MidiExportReport, MidiExportError> {
    export_project_to_file_with_policy(project, path, true)
}
