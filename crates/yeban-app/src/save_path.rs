//! **「另存为」路径解析**（T-FIX-1120）：把用户粘进文件名框的完整路径拆成

use std::fmt;
use std::path::PathBuf;

/// 一条解析后的保存落点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePath {
    normalized: String,
    directory: Option<String>,
    file_name: String,
}

impl SavePath {
    /// 归一后的完整路径（Windows 口径，分隔符为 `\`）。
    #[must_use]
    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// 目录部分；用户只填了文件名时为 `None`。
    #[must_use]
    pub fn directory(&self) -> Option<&str> {
        self.directory.as_deref()
    }

    /// 最后一段文件名。
    #[must_use]
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// 变成平台路径。Windows 上保留盘符/UNC；其它平台把 `\` 映射成当前主分隔符，
    #[must_use]
    pub fn into_path_buf(self) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(self.normalized)
        }
        #[cfg(not(windows))]
        {
            PathBuf::from(self.normalized.replace('\\', "/"))
        }
    }
}

/// 路径/文件名不能作为保存落点时的**可读原因**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavePathError {
    /// 输入为空。
    Empty,
    /// 含 NUL（复制粘贴里常见的隐藏字符）。
    Nul,
    /// `C:foo` 这种盘符相对路径。
    DriveRelative(String),
    /// `\Users\...` 这种有根但没有盘符的路径。
    RootedWithoutDrive(String),
    /// 路径最后没有文件名（例如只写了 `C:\Users\`）。
    MissingFileName(String),
    /// 文件名（最后一段）含 Windows 不允许的字符。
    InvalidFileNameChar {
        /// 用户输入的文件名（最后一段）。
        name: String,
        /// 触发的非法字符。
        ch: char,
    },
    /// 文件名以点或空格结尾。
    TrailingChar {
        /// 用户输入的文件名（最后一段）。
        name: String,
        /// 触发的结尾字符（`.` 或空格）。
        ch: char,
    },
    /// Windows 保留设备名（CON / NUL / COM1 ...）。
    ReservedName(String),
    /// 文件名过长。
    TooLong {
        /// 用户输入的文件名（最后一段）。
        name: String,
        /// 实际字符数。
        chars: usize,
    },
    /// Windows 传统保存对话框/路径总长度已到 `MAX_PATH` 边界；对话框可能
    /// 已经把用户输入的文件名截短，必须拒绝写盘而不是保存一个改名文件。
    PathTooLong {
        /// 实际字符数。
        chars: usize,
    },
}

impl fmt::Display for SavePathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(
                f,
                "文件名为空。请输入文件名（例如 `我的工程.yeban`），或粘贴完整路径（例如 `C:\\Users\\Administrator\\Work\\我的工程.yeban`）。"
            ),
            Self::Nul => write!(
                f,
                "路径里有不可见的 NUL 字符。请重新复制路径，去掉隐藏字符后再试。"
            ),
            Self::DriveRelative(input) => write!(
                f,
                "路径 `{input}` 是盘符相对路径（盘符后没有反斜杠）。请改成绝对路径，例如 `C:\\...`，或只填文件名。"
            ),
            Self::RootedWithoutDrive(input) => write!(
                f,
                "路径 `{input}` 没有盘符，Windows 无法确定存到哪个盘。请补上盘符（例如 `C:\\Users\\...`），或只填文件名。"
            ),
            Self::MissingFileName(input) => write!(
                f,
                "路径 `{input}` 最后缺少文件名。请在末尾补上文件名（例如 `我的工程.yeban`）。"
            ),
            Self::InvalidFileNameChar { name, ch } => write!(
                f,
                "文件名 `{name}` 含 Windows 不允许的字符 `{ch}`。请删掉 `{ch}`；文件名里不能带冒号，目录只能写在路径前面。"
            ),
            Self::TrailingChar { name, ch } => write!(
                f,
                "文件名 `{name}` 以{}结尾，Windows 会截断或拒绝。请删掉末尾的{}。",
                if *ch == '.' { "点" } else { "空格" },
                if *ch == '.' { "点" } else { "空格" }
            ),
            Self::ReservedName(name) => write!(
                f,
                "`{name}` 是 Windows 保留设备名，不能作为文件名。请换一个名字（例如 `我的工程.yeban`）。"
            ),
            Self::TooLong { name, chars } => write!(
                f,
                "文件名 `{name}` 过长（{chars} 个字符，上限 255）。请缩短文件名后再试。"
            ),
            Self::PathTooLong { chars } => write!(
                f,
                "{}",
                crate::trf!(
                    "保存路径总长度 {} 个字符，已达到 Windows 传统路径上限 260。保存对话框可能已经截短了文件名；本次没有写盘。请缩短目录或文件名后重试。",
                    chars
                )
            ),
        }
    }
}

impl std::error::Error for SavePathError {}

/// 解析用户输入：接受裸文件名、盘符绝对路径、UNC，以及混用/重复的 `/` 与 `\`。
pub fn parse_save_path(input: &str) -> Result<SavePath, SavePathError> {
    let input = input.trim_matches(|c| c == '\r' || c == '\n');
    if input.trim().is_empty() {
        return Err(SavePathError::Empty);
    }
    if input.contains('\0') {
        return Err(SavePathError::Nul);
    }

    let input = if input.len() >= 2 && input.starts_with('"') && input.ends_with('"') {
        &input[1..input.len() - 1]
    } else {
        input
    };
    if input.trim().is_empty() {
        return Err(SavePathError::Empty);
    }

    let normalized = collapse_separators(&input.replace('/', "\\"));
    if normalized.is_empty() {
        return Err(SavePathError::Empty);
    }
    if normalized.ends_with('\\') {
        return Err(SavePathError::MissingFileName(input.to_owned()));
    }

    if let Some(unc_tail) = normalized.strip_prefix("\\\\") {
        let parts = non_empty_parts(unc_tail);
        return finish_parts(normalized.clone(), parts, "\\\\", input);
    }

    let bytes = normalized.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if has_drive {
        if bytes.len() == 2 {
            return Err(SavePathError::MissingFileName(input.to_owned()));
        }
        if bytes[2] != b'\\' {
            return Err(SavePathError::DriveRelative(input.to_owned()));
        }
        let drive_prefix = &normalized[..3];
        let parts = non_empty_parts(&normalized[3..]);
        return finish_parts(normalized.clone(), parts, drive_prefix, input);
    }

    if normalized.starts_with('\\') {
        return Err(SavePathError::RootedWithoutDrive(input.to_owned()));
    }

    let parts = non_empty_parts(&normalized);
    finish_parts(normalized.clone(), parts, "", input)
}

/// 把已拆出的路径段装成 [`SavePath`]，并校验最后一段。
fn finish_parts(
    normalized: String,
    parts: Vec<&str>,
    prefix: &str,
    input: &str,
) -> Result<SavePath, SavePathError> {
    let Some(file_name) = parts.last().copied() else {
        return Err(SavePathError::MissingFileName(input.to_owned()));
    };
    if file_name.is_empty() {
        return Err(SavePathError::MissingFileName(input.to_owned()));
    }
    if prefix == "\\\\" && parts.len() < 3 {
        return Err(SavePathError::MissingFileName(input.to_owned()));
    }
    validate_file_name(file_name)?;
    validate_total_path_length(&normalized)?;

    let directory = match prefix {
        p if p.ends_with(":\\") => {
            let drive = p.trim_end_matches('\\');
            if parts.len() == 1 {
                Some(format!("{drive}\\"))
            } else {
                Some(format!("{drive}\\{}", parts[..parts.len() - 1].join("\\")))
            }
        }
        "\\\\" => {
            let mut directory = format!("\\\\{}", parts[0]);
            if parts.len() >= 2 {
                directory.push('\\');
                directory.push_str(parts[1]);
            }
            if parts.len() > 2 {
                directory.push('\\');
                directory.push_str(&parts[2..parts.len() - 1].join("\\"));
            }
            Some(directory)
        }
        "" => {
            if parts.len() == 1 {
                None
            } else {
                Some(parts[..parts.len() - 1].join("\\"))
            }
        }
        _ => {
            return Err(SavePathError::MissingFileName(input.to_owned()));
        }
    };

    Ok(SavePath {
        normalized,
        directory,
        file_name: file_name.to_owned(),
    })
}

fn non_empty_parts(input: &str) -> Vec<&str> {
    input.split('\\').filter(|part| !part.is_empty()).collect()
}

/// Windows 传统路径总长度门禁（T-FIX-2016205）。
///
/// 公共保存对话框返回的路径如果已经到 `MAX_PATH`，有可能它已经把用户输入
/// 的尾部截掉；此时不能拿返回值继续写盘。已显式带 `\\?\` 的扩展长度路径
/// 不受此限。
fn validate_total_path_length(normalized: &str) -> Result<(), SavePathError> {
    let chars = normalized.chars().count();
    if chars >= crate::path_normalize::LEGACY_MAX_PATH && !normalized.starts_with(r"\\?\") {
        return Err(SavePathError::PathTooLong { chars });
    }
    Ok(())
}

/// 保留开头的 UNC `\\`，其余连续分隔符压成一个。
fn collapse_separators(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_sep = false;
    for ch in input.chars() {
        if ch == '\\' {
            if !last_sep {
                out.push(ch);
            }
            last_sep = true;
        } else {
            out.push(ch);
            last_sep = false;
        }
    }
    if input.starts_with("\\\\") && !out.starts_with("\\\\") {
        out.insert(0, '\\');
    }
    out
}

fn validate_file_name(name: &str) -> Result<(), SavePathError> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(SavePathError::MissingFileName(name.to_owned()));
    }
    for ch in name.chars() {
        if ch < ' ' || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            return Err(SavePathError::InvalidFileNameChar {
                name: name.to_owned(),
                ch,
            });
        }
    }
    if let Some(ch @ ('.' | ' ')) = name.chars().last() {
        return Err(SavePathError::TrailingChar {
            name: name.to_owned(),
            ch,
        });
    }
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return Err(SavePathError::ReservedName(name.to_owned()));
    }
    let chars = name.chars().count();
    if chars > 255 {
        return Err(SavePathError::TooLong {
            name: name.to_owned(),
            chars,
        });
    }
    Ok(())
}
