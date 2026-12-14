//! Windows 对话框返回路径的**统一规范化**（T-FIX-2016205）。
//!
//! Windows 公共文件对话框在 8.3 短名卷上可能把 `C:\...\重开测 工程.yeban`
//! 交回成 `C:\...\重开测~1.YEB`；直接拿这个别名去 `fs::rename` 会把原有
//! 长目录项替换成短名。打开工程和保存工程都必须在写进当前工程状态之前
//! 把路径还原成**长名**，并且超过传统 `MAX_PATH` 的保存落点要显式拒绝，
//! 不能把对话框已经截短的名字当成用户输入。

use std::path::{Path, PathBuf};

/// Windows 传统路径上限（含结尾 NUL 的 `MAX_PATH`）。
pub use yeban_model::path_limits::{
    WINDOWS_MAX_PATH_UTF16_UNITS as LEGACY_MAX_PATH, path_utf16_units,
};

/// 路径规范化失败的原因。
#[derive(Debug)]
pub enum PathNormalizeError {
    /// 路径最后没有文件名。
    NoFileName(PathBuf),
    /// 打开目标不存在；或保存目标的父目录不可用。
    NotFound(PathBuf),
    /// `GetLongPathNameW` / 父目录查询失败。
    Io {
        /// 出问题的路径。
        path: PathBuf,
        /// 底层错误。
        source: std::io::Error,
    },
}

impl std::fmt::Display for PathNormalizeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoFileName(path) => write!(
                formatter,
                "{}",
                crate::trf!("`{}` 没有文件名，无法规范化路径", path.display())
            ),
            Self::NotFound(path) => write!(
                formatter,
                "{}",
                crate::trf!(
                    "路径 `{}` 不存在或父目录不可用；请重新选择已有目录",
                    path.display()
                )
            ),
            Self::Io { path, source } => write!(
                formatter,
                "{}",
                crate::trf!("规范化路径 `{}` 失败: {}", path.display(), source)
            ),
        }
    }
}

impl std::error::Error for PathNormalizeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::NoFileName(_) | Self::NotFound(_) => None,
        }
    }
}

/// **打开**对话框返回的路径：目标必须已存在，8.3 别名还原为长名。
pub fn normalize_picked_path(path: &Path) -> Result<PathBuf, PathNormalizeError> {
    normalize(path, false)
}

/// **保存**对话框返回的路径：目标可以尚未创建，父目录必须已存在。
pub fn normalize_save_target(path: &Path) -> Result<PathBuf, PathNormalizeError> {
    normalize(path, true)
}

#[cfg(not(windows))]
fn normalize(path: &Path, _allow_missing: bool) -> Result<PathBuf, PathNormalizeError> {
    Ok(path.to_path_buf())
}

#[cfg(windows)]
fn normalize(path: &Path, allow_missing: bool) -> Result<PathBuf, PathNormalizeError> {
    if path.as_os_str().is_empty() {
        return Err(PathNormalizeError::NoFileName(path.to_path_buf()));
    }
    // 相对路径先解析成绝对路径，确保 MAX_PATH/`\\?\` 判定与 GUI 对话框同一口径；
    // CLI `--save-as`/`--open` 传入的相对路径也必须在写盘前完成规范化。
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| PathNormalizeError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .join(path)
    };
    let path = resolved.as_path();
    // 已经是扩展长度路径，保留原样（`GetLongPathNameW` 对 `\\?\` 不保证可用）。
    if is_verbatim(path) {
        return Ok(path.to_path_buf());
    }
    if path.is_file() {
        return long_path(path).map(verbatim_if_needed);
    }
    if !allow_missing {
        return Err(PathNormalizeError::NotFound(path.to_path_buf()));
    }
    let Some(file_name) = path.file_name() else {
        return Err(PathNormalizeError::NoFileName(path.to_path_buf()));
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let Some(parent) = parent else {
        return Ok(path.to_path_buf());
    };
    if !parent.is_dir() {
        return Err(PathNormalizeError::NotFound(path.to_path_buf()));
    }
    let parent = long_path(parent)?;
    Ok(verbatim_if_needed(parent.join(file_name)))
}

#[cfg(windows)]
fn is_verbatim(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.starts_with(r"\\?\")
}

#[cfg(windows)]
fn long_path(path: &Path) -> Result<PathBuf, PathNormalizeError> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut capacity = 512usize;
    loop {
        let mut buffer = vec![0u16; capacity];
        // SAFETY: `wide` 是以 NUL 结尾的 UTF-16 路径；`buffer` 可写且长度
        // 与 `capacity` 一致。返回值 0 表示失败，>0 且小于缓冲区长度表示
        // 已写完整；等于/超过缓冲区长度时退避重试。
        let length =
            unsafe { GetLongPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 {
            return Err(PathNormalizeError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::last_os_error(),
            });
        }
        let length = length as usize;
        if length < buffer.len() {
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(
                &buffer[..length],
            )));
        }
        capacity = length
            .checked_add(1)
            .ok_or_else(|| PathNormalizeError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::other("GetLongPathNameW 返回了不可表示的路径长度"),
            })?;
    }
}

#[cfg(windows)]
fn verbatim_if_needed(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if text.starts_with(r"\\?\") || path_utf16_units(&path) < LEGACY_MAX_PATH {
        return path;
    }
    if let Some(unc) = text.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{unc}"));
    }
    PathBuf::from(format!(r"\\?\{text}"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefix_keeps_unc_shape() {
        let mut path = String::from(r"\\server\share\");
        path.push_str(&"a".repeat(250));
        let wrapped = verbatim_if_needed(PathBuf::from(path));
        assert!(
            wrapped
                .to_string_lossy()
                .starts_with(r"\\?\UNC\server\share\")
        );
    }
}

#[cfg(all(test, windows))]
mod relative_path_tests {
    use super::*;

    #[test]
    fn relative_save_target_is_resolved_before_length_normalization() {
        let resolved = normalize_save_target(Path::new("relative.yeban"))
            .expect("cwd 可用的相对保存目标必须能规范化");
        assert!(
            resolved.is_absolute(),
            "相对保存目标必须先解析为绝对路径: {}",
            resolved.display()
        );
        assert!(
            resolved.ends_with("relative.yeban"),
            "解析后仍必须保留文件名: {}",
            resolved.display()
        );
    }
}
