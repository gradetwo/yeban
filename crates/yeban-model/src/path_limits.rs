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

/// Windows 保留设备名（大小写不敏感；含扩展名时按主干匹配，因为 `CON.txt` 同样是设备）。
const WINDOWS_RESERVED_NAMES: [&str; 24] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CONIN$",
    "CONOUT$",
];

/// 单个文件名在 Windows 上的 UTF-16 单元上限（NTFS 单组件上限）。
pub const WINDOWS_MAX_FILE_NAME_UTF16_UNITS: usize = 255;

/// 文件名主干（第一个 `.` 之前、去掉尾随点与空格）是否为 Windows 保留设备名。
#[must_use]
pub fn is_windows_reserved_device_name(file_name: &str) -> bool {
    let stem = file_name
        .split('.')
        .next()
        .unwrap_or(file_name)
        .trim_end_matches(['.', ' ']);
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

/// `file_name`（单个组件，不含目录）违反 Windows 文件名规则时返回人读原因，
/// 合法时返回 `None`。纯判据、不依赖运行平台，便于在任何平台上测边界；
/// 调用方负责只在目标平台为 Windows 时据此拒绝（冒号等字符在 POSIX 上合法）。
///
/// 覆盖：空名、`.` / `..`、非法字符 `< > : " / \ | ? *` 与控制字符
/// （冒号在 NTFS 上会被解释为备用数据流分隔符，绝不能拼进临时文件名）、
/// 尾随点或空格（Win32 会静默剥掉，导致落盘名与用户所见不一致）、
/// 保留设备名、单组件长度上限。
#[must_use]
pub fn windows_file_name_violation(file_name: &str) -> Option<String> {
    if file_name.is_empty() {
        return Some("文件名为空".to_owned());
    }
    if file_name == "." || file_name == ".." {
        return Some(format!("文件名 `{file_name}` 是相对目录名，不是文件名"));
    }
    if let Some(ch) = file_name.chars().find(|ch| {
        matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
    }) {
        return Some(format!(
            "文件名含有 Windows 不允许的字符 `{}`",
            ch.escape_debug()
        ));
    }
    if file_name.ends_with('.') || file_name.ends_with(' ') {
        return Some("文件名以点或空格结尾，Windows 会静默剥掉尾随点与空格".to_owned());
    }
    if is_windows_reserved_device_name(file_name) {
        return Some(format!(
            "文件名主干 `{}` 是 Windows 保留设备名",
            file_name.split('.').next().unwrap_or(file_name)
        ));
    }
    let units = file_name.encode_utf16().count();
    if units > WINDOWS_MAX_FILE_NAME_UTF16_UNITS {
        return Some(format!(
            "文件名共 {units} 个 UTF-16 单元，超过 Windows 单文件名上限 {WINDOWS_MAX_FILE_NAME_UTF16_UNITS}"
        ));
    }
    None
}

#[cfg(test)]
mod windows_file_name_tests {
    use super::windows_file_name_violation;

    #[test]
    fn colon_and_other_illegal_names_are_rejected() {
        for name in [
            "bad:name.wav",
            "a<b.wav",
            "a>b.wav",
            "a\"b.wav",
            "a/b.wav",
            "a\\b.wav",
            "a|b.wav",
            "a?b.wav",
            "a*b.wav",
            "a\tb.wav",
            "a\u{1}b.wav",
            "",
            ".",
            "..",
            "name.wav.",
            "name.wav ",
            "CON.wav",
            "con",
            "Nul.mp3",
            "COM1.flac",
            "lpt9.ogg",
            "AUX .wav",
        ] {
            assert!(
                windows_file_name_violation(name).is_some(),
                "{name:?} 必须被拒绝"
            );
        }
        let long = format!("{}.wav", "a".repeat(252));
        assert!(windows_file_name_violation(&long).is_some());
    }

    #[test]
    fn legal_names_pass_exactly() {
        for name in [
            "bad name.wav",
            "中文 混音_最终版.wav",
            "my_song-2.flac",
            "CONSOLE.wav",
            "com10.wav",
            ".hidden.wav",
            "a.b.c.wav",
        ] {
            assert_eq!(windows_file_name_violation(name), None, "{name:?}");
        }
        let at_limit = format!("{}.wav", "a".repeat(251));
        assert_eq!(windows_file_name_violation(&at_limit), None);
    }
}
