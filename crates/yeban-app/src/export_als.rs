//! `--export-als` 的**消费侧**：映射与 Gzip 封装已住在 `yeban-render` 的 `als` 模块，

#![allow(unused_imports)] // 宽集合：缺失由编译器点名，多余由本行放行（账本第 339-341 轮）
use std::path::{Path, PathBuf};

/// `.als` 导出失败的原因。
#[derive(Debug)]
pub enum AlsExportError {
    /// 映射 / Gzip 封装失败（领域侧，来自 `yeban-render` 的 `als` 模块）。
    #[cfg(feature = "experimental-als-export")]
    Export(yeban_render::als::AlsExportError),
    /// 烘焙 sidecar 失败（渲染 / 落盘）。响亮失败，⛔ 不带着"已烘焙"标记导出。
    #[cfg(feature = "experimental-als-export")]
    Bake(String),
    /// 原子落盘失败（I/O：临时文件 / 刷盘 / 原子重命名任一步）。
    Save(crate::save::SaveError),
}

impl AlsExportError {
    /// T-FIX-1147：与 MCP 冻结错误码同词汇的稳定码（⛔ 不是 Rust 变体名）。
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            #[cfg(feature = "experimental-als-export")]
            Self::Export(_) | Self::Bake(_) => "INVALID_PARAMETER_RANGE",
            Self::Save(error) => crate::export_failure_code::save_error_code(error),
        }
    }
}

impl core::fmt::Display for AlsExportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            #[cfg(feature = "experimental-als-export")]
            Self::Export(error) => write!(formatter, "{error}"),
            #[cfg(feature = "experimental-als-export")]
            Self::Bake(reason) => write!(formatter, "烘焙分轨失败: {reason}"),
            Self::Save(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for AlsExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            #[cfg(feature = "experimental-als-export")]
            Self::Export(error) => Some(error),
            #[cfg(feature = "experimental-als-export")]
            Self::Bake(_) => None,
            Self::Save(error) => Some(error),
        }
    }
}

#[cfg(feature = "experimental-als-export")]
impl From<yeban_render::als::AlsExportError> for AlsExportError {
    fn from(error: yeban_render::als::AlsExportError) -> Self {
        Self::Export(error)
    }
}

/// 一次成功导出的读数（落点 + 映射计数 + **完整的**损失表）。
#[cfg(feature = "experimental-als-export")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlsExportReport {
    /// 最终落点（调用方给的那个路径）。
    pub path: PathBuf,
    /// 实际落盘的字节数（**读回来的事实**，不是编码器声明的）。
    pub bytes: usize,
    /// 用过的临时文件名（成功之后它不应再存在；判据会去查）。
    pub temp_name: String,
    /// T-FIX-691：持久化警告（`rename` 成功但刷目录失败 = 已提交、持久化未确认）。
    pub durability_warning: Option<String>,
    /// 写进 XML 的轨道数。
    pub mapped_tracks: usize,
    /// 写进 XML 的片段数。
    pub mapped_clips: usize,
    /// 写进 XML 的音符事件数。
    pub mapped_notes: usize,
    /// 映射损失表（与写进 XML 的 `<!-- yeban-loss … -->` 注释同一份产物）。
    pub losses: Vec<yeban_render::als::AlsLoss>,
}

/// 把工程写成 `.als` 文件（Gzip 压缩的 XML），并**同时**返回映射损失表。
#[cfg(feature = "experimental-als-export")]
pub fn export_project_to_file(
    project: &yeban_model::YebanProjectV1,
    path: impl AsRef<Path>,
) -> Result<AlsExportReport, AlsExportError> {
    export_project_to_file_with_bakes(project, path, &[])
}

/// 同 [`export_project_to_file`]，把**已真实落盘**的烘焙分轨注入 `.als`（T-FIX-2005091）。
#[cfg(feature = "experimental-als-export")]
pub fn export_project_to_file_with_bakes(
    project: &yeban_model::YebanProjectV1,
    path: impl AsRef<Path>,
    bakes: &[yeban_render::als::BakedTrackAudio],
) -> Result<AlsExportReport, AlsExportError> {
    let export = yeban_render::als::export_project_with_baked(project, bakes)?;
    let saved =
        crate::save::write_file_atomically(&export.bytes, path).map_err(AlsExportError::Save)?;
    Ok(AlsExportReport {
        path: saved.path,
        bytes: saved.bytes,
        temp_name: saved.temp_name,
        durability_warning: saved.durability.warning().map(str::to_owned),
        mapped_tracks: export.mapped_tracks,
        mapped_clips: export.mapped_clips,
        mapped_notes: export.mapped_notes,
        losses: export.losses,
    })
}

#[cfg(all(test, feature = "experimental-als-export"))]
mod tests {
    use super::*;
    use yeban_model::EntityId;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-export-als-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 判据（T-FIX-691）：rename 成功但**目录项刷盘失败** ⇒ 导出仍成功，但回执必须带
    #[cfg(unix)]
    #[test]
    fn a_failed_directory_sync_is_carried_in_the_receipt() {
        let dir = scratch_dir("dirsync");
        let target = dir.join("warned.als");

        crate::save::DIR_SYNC_INJECTION.with(|cell| cell.set(true));
        let report = export_project_to_file(&crate::bridge::demo_project(), &target);
        crate::save::DIR_SYNC_INJECTION.with(|cell| cell.set(false));

        let report = report.expect("rename 已成功 ⇒ 导出已提交，不是失败");
        let warning = report
            .durability_warning
            .as_deref()
            .expect("刷目录失败时回执必须带持久化警告（⛔ 不许静默丢弃 saved.durability）");
        assert!(
            warning.contains("目录项未确认持久化"),
            "警告必须说清'文件已替换、目录项未确认': {warning}"
        );
        assert_eq!(
            report.bytes,
            std::fs::metadata(&target).expect("文件在").len() as usize
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上条判据的反面（T-FIX-691）：注入关掉时同一导出必须仍是干净回执（无警告）。
    #[cfg(unix)]
    #[test]
    fn a_normal_export_carries_no_durability_warning() {
        let dir = scratch_dir("durable");
        let target = dir.join("quiet.als");
        let report =
            export_project_to_file(&crate::bridge::demo_project(), &target).expect("导出必须成功");
        assert!(
            report.durability_warning.is_none(),
            "健康路径回执不得凭空多出警告: {:?}",
            report.durability_warning
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
