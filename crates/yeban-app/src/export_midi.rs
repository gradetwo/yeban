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
    ///
    /// 与 `save_new_archive_file` 的 [`crate::save::SaveError::TargetExists`]、
    /// `--export-stems` 的"目标已存在整批拒绝"同一条纪律：⛔ 不静默替换、
    /// ⛔ 不备份改名、⛔ 不弹确认（批处理与 GUI 回执一致地响亮失败）。
    /// 要覆盖必须走显式的 `overwrite=true` 入口（`export_project_to_file_with_policy`）。
    TargetExists {
        /// 已存在的目标路径。
        path: PathBuf,
    },
    /// T-FIX-2002237（ISS-MX332B9V-8460F2）：输出路径已有扩展名，但不是 SMF 的 `.mid`/`.midi`。
    ///
    /// 有扩展名却既非 `mid` 也非 `midi`（大小写不敏感）⇒ 拒绝，`received` 是原扩展名文本。
    /// ⛔ 不自动改写非 mid 扩展名、⛔ 不把 SMF 字节写进 `.wav`/`.txt` 这类外部工具会误判的文件。
    /// 无扩展名的路径不进这里——它由 [`prepare_midi_output_path`] 补上默认 `.mid`。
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
            // 与 MCP `guard_file_output_with_extensions` 同词汇：扩展名不符是参数范围错，不是 I/O。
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
/// 大小写不敏感——与 MCP guard 的 `eq_ignore_ascii_case` 一致。
const MIDI_EXPORT_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// 归一化 MIDI 导出路径（T-FIX-2002237 / ISS-MX332B9V-8460F2）。
///
/// - 无扩展名 ⇒ 补默认 `.mid`；
/// - 有扩展名且大小写不敏感命中 [`MIDI_EXPORT_EXTENSIONS`] ⇒ 原样保留；
/// - 其它扩展名 ⇒ [`MidiExportError::InvalidExtension`]。
///
/// ⚠ 与 MCP `yeban_export_midi` 的 `guard_file_output_with_extensions(&path, ..,
/// &["mid","midi"])` **同一组扩展名**：CLI / GUI / TUI 走本函数，MCP 走那把尺子，
/// 两侧口径一致。⛔ 本函数只处理扩展名，不碰父目录、工程/锁文件护栏。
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
///
/// `overwrite = false`：目标已存在 ⇒ 在任何字节写出之前返回
/// [`MidiExportError::TargetExists`]（与 `save_new_archive_file` / `--export-stems`
/// 同一条"不静默替换"纪律）。`overwrite = true`：原子替换已存在目标。
/// 两种策略下回执都如实报 `overwritten`（是否替换了已有文件）。
///
/// 编码与落盘只有这一份实现；`export_project_to_file` 是 `overwrite=true` 的薄封装，
/// 供需要无条件覆盖的既有调用点（耐久判据 / TUI / 内部测试）保持语义不变。
pub fn export_project_to_file_with_policy(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<MidiExportReport, MidiExportError> {
    // T-FIX-2002237：先用扩展名门归一化路径；非 mid 扩展名在这里就被拒，⛔ 一个字节都不写。
    let path = prepare_midi_output_path(path.as_ref())?;
    let path = path.as_path();
    // T-FIX-2002193：落盘前先看目标。拒绝策略下已存在 ⇒ 一个字节都不写。
    let existed = path.exists();
    if existed && !overwrite {
        return Err(MidiExportError::TargetExists {
            path: path.to_path_buf(),
        });
    }
    let export = export_from_project(project)?;
    let bytes = export.to_smf_bytes().map_err(MidiExportError::Encode)?;
    let saved = crate::save::write_file_atomically(&bytes, path).map_err(MidiExportError::Save)?;
    // T-FIX-505：通道复用必须与导出通道分配同源（同一份 export.tracks）。
    let (channels_reused, max_tracks_per_channel) =
        yeban_midi::export::channel_reuse_report(&export.tracks);
    // ⭐ T-FIX-2003159：CC 读数与跳过汇总与映射层同源（同一份 export / 同一组门函数）。
    let skips = yeban_midi::export::control_change_skips(project)?; // T-FIX-2002213：同轨多通道带 CC 的受影响轨数（零字节变化，只做披露）。
    let cc_channel_conflicts = yeban_midi::export::cc_channel_conflict_report(&export.tracks);
    Ok(MidiExportReport {
        path: saved.path,
        bytes: saved.bytes,
        temp_name: saved.temp_name,
        // T-FIX-691：`write_file_atomically` 的持久化警告必须进回执（此前只取了
        // path/bytes/temp_name，警告被静默丢弃，刷目录失败时导出照样报成功）。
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
///（"零 CC"本身是事实，⛔ 不留空值让人猜）。CLI 行与 GUI 回执共用同一份写法。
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
///（原因短名见 `ControlChangeSkipReason::label`）；空表写 `-`。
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
///
/// 这是历史入口，语义与下移前完全一致（`overwrite=true`）。CLI `--export-midi`
/// 与 GUI 导出按钮走 [`export_project_to_file_with_policy`] 的 `overwrite=false`，
/// 不给用户原文件"静默替换"。需要无条件覆盖的内部调用点（耐久判据 / TUI）保留本入口。
pub fn export_project_to_file(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
) -> Result<MidiExportReport, MidiExportError> {
    export_project_to_file_with_policy(project, path, true)
}
