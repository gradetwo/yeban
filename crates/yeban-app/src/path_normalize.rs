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

/// 存在性探测用的路径（T-FIX-2019422 / T-FIX-2019603）：Windows 上按
/// [`verbatim_if_needed`] 补前缀，其它平台原样返回（前缀是 Win32 概念，
/// 别处加上只会变成字面文件名）。
///
/// 只改写绝对路径：相对路径与根相对形（`\foo`）先补前缀会拼成 `\\?\foo`，
/// 反而是坏路径；已带前缀与设备路径 `\\.\` 由 [`verbatim_if_needed`] 原样放行。
///
/// 与写盘前 [`normalize`] 同一判定，因此「能打开」与「能保存」不会各说一套。
#[must_use]
pub fn probe(path: &Path) -> PathBuf {
    if !cfg!(windows) || !path.is_absolute() {
        return path.to_path_buf();
    }
    verbatim_if_needed(path.to_path_buf())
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

/// 给超长 / UNC 路径补扩展长度前缀（`\\?\` / `\\?\UNC\`）：写盘前规范化
/// 与存在性探测（[`probe`]）共用这**一份**实现，不再另立第二套前缀规则。
///
/// 已是扩展长度路径、或按 UTF-16 计短于 [`LEGACY_MAX_PATH`] 的路径原样返回；
/// UNC 短路径不强制补前缀（与 Win32 语义一致，是否有必要由调用方判长决定）。
pub(crate) fn verbatim_if_needed(path: PathBuf) -> PathBuf {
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

#[cfg(test)]
mod probe_tests {
    //! T-FIX-2019603：存在性探测与写盘规范化共用同一份 verbatim 判定。
    use super::{LEGACY_MAX_PATH, path_utf16_units, probe, verbatim_if_needed};
    use std::path::{Path, PathBuf};

    #[test]
    fn short_absolute_and_relative_paths_stay_untouched() {
        for raw in [r"C:\Users\me\song.yeban", r"song.yeban", r"..\song.yeban"] {
            assert_eq!(
                verbatim_if_needed(PathBuf::from(raw)),
                PathBuf::from(raw),
                "{raw}"
            );
        }
    }

    #[test]
    fn overlong_absolute_path_gets_device_prefix() {
        let long = format!(r"C:\{}.yeban", "d".repeat(300));
        assert_eq!(
            verbatim_if_needed(PathBuf::from(&long)),
            PathBuf::from(format!(r"\\?\{long}"))
        );
    }

    #[test]
    fn unc_paths_keep_their_shape_behind_the_unc_prefix() {
        let unc = format!(r"\\server\share\{}", "d".repeat(300));
        assert_eq!(
            verbatim_if_needed(PathBuf::from(&unc)),
            PathBuf::from(format!(r"\\?\UNC\server\share\{}", "d".repeat(300)))
        );
    }

    #[test]
    fn already_verbatim_paths_are_not_prefixed_twice() {
        let already = format!(r"\\?\C:\{}", "d".repeat(300));
        assert_eq!(
            verbatim_if_needed(PathBuf::from(&already)),
            PathBuf::from(&already)
        );
    }

    /// 恰好在阈值上必须补前缀：`MAX_PATH` 之上还有结尾 NUL，单元数 **达到** 260
    /// 就已经放不进传统路径，不能等 261。
    #[test]
    fn exactly_max_path_units_gets_the_prefix() {
        let mut raw = String::from(r"C:\");
        raw.push_str(&"d".repeat(LEGACY_MAX_PATH - 3));
        let raw = PathBuf::from(raw);
        assert_eq!(path_utf16_units(&raw), LEGACY_MAX_PATH);
        assert_eq!(
            verbatim_if_needed(raw.clone()),
            PathBuf::from(format!(r"\\?\{}", raw.display()))
        );
    }

    /// 少一个单元就不补：判据是「达到」，不是「超过」。
    #[test]
    fn one_unit_below_the_limit_stays_untouched() {
        let mut raw = String::from(r"C:\");
        raw.push_str(&"d".repeat(LEGACY_MAX_PATH - 4));
        let raw = PathBuf::from(raw);
        assert_eq!(path_utf16_units(&raw), LEGACY_MAX_PATH - 1);
        assert_eq!(verbatim_if_needed(raw.clone()), raw);
    }

    /// 非 BMP 字符在 UTF-16 里是两个单元：按 `chars().count()` 判长会把这类
    /// 路径漏掉，这里钉住「按单元数、不按字符数」。
    #[test]
    fn non_bmp_characters_count_as_surrogate_pairs() {
        let emoji = "😀".repeat(100); // 100 个字符 = 200 个 UTF-16 单元
        let mut raw = String::from(r"C:\");
        raw.push_str(&emoji);
        raw.push_str(&"d".repeat(LEGACY_MAX_PATH - 203));
        let raw = PathBuf::from(raw);
        assert_eq!(raw.to_string_lossy().chars().count(), LEGACY_MAX_PATH - 100);
        assert_eq!(path_utf16_units(&raw), LEGACY_MAX_PATH);
        assert_eq!(
            verbatim_if_needed(raw.clone()),
            PathBuf::from(format!(r"\\?\{}", raw.display()))
        );
    }

    /// 根相对形 `\foo` 不是绝对路径：补前缀会拼成 `\\?\foo` 这种坏路径。
    #[test]
    fn root_relative_path_is_not_prefixed() {
        let long = format!(r"\{}.yeban", "d".repeat(300));
        assert_eq!(probe(Path::new(&long)), PathBuf::from(&long));
    }

    #[cfg(not(windows))]
    #[test]
    fn probe_is_identity_off_windows() {
        let long = format!(r"C:\{}.yeban", "d".repeat(300));
        assert_eq!(probe(Path::new(&long)), PathBuf::from(&long));
    }
}
