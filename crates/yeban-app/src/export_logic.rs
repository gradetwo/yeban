//! `--export-logic` 的**消费侧**：映射与编码已住在 `yeban-render` 的 `logic` 模块，

#![allow(unused_imports)] // 宽集合：缺失由编译器点名，多余由本行放行（账本第 339-341 轮）
use std::path::{Path, PathBuf};

/// 写进目录名的 alternative 编号（三位十进制）。
pub const LOGIC_ALTERNATIVE: &str = "000";

/// `.logicx` bundle 的**扩展名**（含点）。
pub const LOGIC_BUNDLE_EXTENSION: &str = ".logicx";

/// 把 `--export-logic` 的取值补成**以 `.logicx` 结尾**的目录（`#200`）。
#[must_use]
pub fn logic_bundle_directory(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let name = some_or_return!(path.file_name(), path.to_path_buf());
    if name
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(LOGIC_BUNDLE_EXTENSION)
    {
        return path.to_path_buf();
    }
    let mut suffixed = name.to_os_string();
    suffixed.push(LOGIC_BUNDLE_EXTENSION);
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(suffixed),
        _ => PathBuf::from(suffixed),
    }
}

/// `.logicx` 导出失败的原因。
#[derive(Debug)]
pub enum LogicExportError {
    /// bundle 目录建不出来（路径被普通文件挡住 / 权限）。
    Directory {
        /// 建目录失败的那一层。
        path: PathBuf,
        /// I/O 原因。
        source: std::io::Error,
    },
    /// 原子落盘失败（临时文件 / 刷盘 / 原子重命名任一步）。
    Save(crate::save::SaveError),
}

impl LogicExportError {
    /// T-FIX-1147：与 MCP 冻结错误码同词汇的稳定码（⛔ 不是 Rust 变体名）。
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Directory { .. } => "IO_ERROR",
            Self::Save(error) => crate::export_failure_code::save_error_code(error),
        }
    }
}

impl core::fmt::Display for LogicExportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Directory { path, source } => {
                write!(
                    formatter,
                    "创建 bundle 目录 `{}` 失败: {source}",
                    path.display()
                )
            }
            Self::Save(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for LogicExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Directory { source, .. } => Some(source),
            Self::Save(error) => Some(error),
        }
    }
}

impl From<crate::save::SaveError> for LogicExportError {
    fn from(error: crate::save::SaveError) -> Self {
        Self::Save(error)
    }
}

/// 一次成功导出的读数（bundle 目录 + 每个文件实际写出的字节数 + 映射计数 + **完整的**损失表）。
#[cfg(feature = "experimental-logic-export")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicExportReport {
    /// **实际落盘**的 bundle 目录 —— 用户给的值缺 `.logicx` 时这里是**补过**的路径
    pub directory: PathBuf,
    /// 包内相对路径 → 实际落盘的字节数（按 `BTreeMap` 键序）。
    pub files: Vec<(String, usize)>,
    /// 写进 `ProjectData` 的 region 条数。
    pub mapped_regions: usize,
    /// 写进 `ProjectData` 的音符事件数。
    pub mapped_notes: usize,
    /// 映射损失表（与写进 `MetaData.plist` 的 `YebanMappingLosses` 同一份产物）。
    pub losses: Vec<yeban_render::logic::LogicLoss>,
    /// T-FIX-691：持久化警告（`rename` 成功但刷目录失败 = 已提交、持久化未确认），
    pub durability_warnings: Vec<String>,
}

/// 把工程写成一个 `.logicx` **bundle 目录**，并**同时**返回映射损失表。
#[cfg(feature = "experimental-logic-export")]
pub fn export_project_to_bundle(
    project: &yeban_model::YebanProjectV1,
    directory: impl AsRef<Path>,
) -> Result<LogicExportReport, LogicExportError> {
    let directory = logic_bundle_directory(directory);
    let variant = if project.title.trim().is_empty() {
        "Yeban Arrangement".to_owned()
    } else {
        project.title.clone()
    };
    let bundle =
        yeban_render::logic::build_bundle_from_donor(project, LOGIC_ALTERNATIVE, variant.as_str());

    let mut files = Vec::with_capacity(bundle.files.len());
    let mut durability_warnings: Vec<String> = Vec::new();
    for (relative, bytes) in &bundle.files {
        let path = directory.join(relative);
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|source| LogicExportError::Directory {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let saved = crate::save::write_file_atomically(bytes, &path)?;
        if let Some(warning) = saved.durability.warning().map(str::to_owned)
            && !durability_warnings.contains(&warning)
        {
            durability_warnings.push(warning);
        }
        files.push((relative.clone(), saved.bytes));
    }

    Ok(LogicExportReport {
        directory,
        files,
        mapped_regions: bundle.mapped_regions,
        mapped_notes: bundle.mapped_notes,
        losses: bundle.losses,
        durability_warnings,
    })
}
