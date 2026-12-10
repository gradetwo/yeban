//! Windows 传统 `MAX_PATH` 的共用判据（模型侧，不依赖运行平台）。

use std::path::{Path, PathBuf};

/// Windows 传统 `MAX_PATH` 的总长（含结尾 NUL，单位 UTF-16 单元）。
pub const WINDOWS_MAX_PATH_UTF16_UNITS: usize = 260;

/// Windows 传统 `MAX_PATH` 允许的**内容**长度（不含结尾 NUL，单位 UTF-16 单元）。
pub const WINDOWS_MAX_PATH_CONTENT_UTF16_UNITS: usize = WINDOWS_MAX_PATH_UTF16_UNITS - 1;

/// 一条按 Windows 口径计长的路径读数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsPathLength {
    /// 被计长的路径。
    pub path: PathBuf,
    /// 实际 UTF-16 单元数。
    pub utf16_units: usize,
    /// 生效的上限（UTF-16 单元）。
    pub max_utf16_units: usize,
}

/// 路径按 Windows 口径计的 UTF-16 单元数（不依赖运行平台，便于判据直接测边界）。
#[must_use]
pub fn path_utf16_units(path: &Path) -> usize {
    path.as_os_str().to_string_lossy().encode_utf16().count()
}

/// `path` 超出 `max_utf16_units` 时返回读数，否则 `None`。
#[must_use]
pub fn windows_path_length(path: &Path, max_utf16_units: usize) -> Option<WindowsPathLength> {
    let utf16_units = path_utf16_units(path);
    (utf16_units > max_utf16_units).then(|| WindowsPathLength {
        path: path.to_path_buf(),
        utf16_units,
        max_utf16_units,
    })
}

/// 先把 `path` 绝对化，再按 Windows `MAX_PATH`（内容上限 259 单元）判长。
///
/// 绝对化失败时按原路径判长；调用方负责只在 Windows 上使用这条判据。
#[must_use]
pub fn windows_path_limit_violation(path: &Path) -> Option<WindowsPathLength> {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    windows_path_length(&absolute, WINDOWS_MAX_PATH_CONTENT_UTF16_UNITS)
}
