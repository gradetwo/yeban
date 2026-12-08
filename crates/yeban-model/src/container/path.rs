//! `MUST-GATE-006`：归档条目目标路径的规范化与拒绝判定。

use super::ContainerError;

/// 单个条目名的字节上限。
pub const MAX_ENTRY_NAME_BYTES: usize = 4096;

/// Windows 保留设备名（大小写不敏感；含扩展名时按主干匹配，因为 `CON.txt` 同样是设备）。
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 把 ZIP 条目的原始名字判定为**安全相对路径**，或返回拒绝原因。
pub fn normalize_entry_name(raw: &str) -> Result<String, ContainerError> {
    if raw.is_empty() {
        return Err(ContainerError::EmptyEntryName);
    }
    if raw.len() > MAX_ENTRY_NAME_BYTES {
        return Err(ContainerError::EntryNameTooLong {
            len: raw.len(),
            max: MAX_ENTRY_NAME_BYTES,
        });
    }
    if raw.starts_with('/') {
        return Err(ContainerError::AbsoluteEntryPath {
            name: raw.to_owned(),
        });
    }
    if raw.ends_with('/') {
        return Err(ContainerError::DirectoryEntryUnsupported {
            name: raw.to_owned(),
        });
    }
    if raw.contains('\0') {
        return Err(ContainerError::NulInEntryName {
            name: raw.to_owned(),
        });
    }
    if raw.contains('\\') {
        return Err(ContainerError::BackslashInEntryName {
            name: raw.to_owned(),
        });
    }
    if raw.contains(':') {
        return Err(ContainerError::ColonInEntryName {
            name: raw.to_owned(),
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(ContainerError::ControlCharInEntryName {
            name: raw.to_owned(),
        });
    }
    if let Some(ch) = raw.chars().find(|c| !c.is_ascii()) {
        return Err(ContainerError::NonAsciiEntryName {
            name: raw.to_owned(),
            ch,
        });
    }

    let mut normalized = String::with_capacity(raw.len());
    for segment in raw.split('/') {
        if segment.is_empty() {
            return Err(ContainerError::EmptyPathSegment {
                name: raw.to_owned(),
            });
        }
        if segment == "." {
            return Err(ContainerError::CurrentDirSegment {
                name: raw.to_owned(),
            });
        }
        if segment == ".." {
            return Err(ContainerError::ParentDirSegment {
                name: raw.to_owned(),
            });
        }
        if segment.ends_with('.') || segment.ends_with(' ') {
            return Err(ContainerError::TrailingDotOrSpaceSegment {
                name: raw.to_owned(),
            });
        }
        if is_windows_reserved_device(segment) {
            return Err(ContainerError::WindowsReservedName {
                name: raw.to_owned(),
            });
        }
        if !normalized.is_empty() {
            normalized.push('/');
        }
        normalized.push_str(segment);
    }
    Ok(normalized)
}

/// 段的主干（第一个 `.` 之前的部分）是否为 Windows 保留设备名。
fn is_windows_reserved_device(segment: &str) -> bool {
    let stem = match segment.split('.').next() {
        Some(stem) => stem,
        None => segment,
    };
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}
