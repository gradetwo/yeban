//! **「另存为」路径解析**（T-FIX-1120）：把用户粘进文件名框的完整路径拆成
//! 「目录 ＋ 文件名」，并把 Windows 的两种分隔符归一。
//!
//! 为什么需要单独一层：Windows 原生保存对话框把文件名框里的 `C:/Users/...`
//! 当成一个**文件名**（`:`、`/` 都是非法文件名字符），于是先弹「文件名无效」，
//! 根本走不到保存逻辑。产品侧在对话框返回后用本模块把完整路径解析成真实落点，
//! 并在文件名本身非法时给出**点名原因 ＋ 改法**的错误，而不是静默取消。
//!
//! 本模块是**纯字符串**解析：不查盘、不建目录、不判存在性。这样判据能覆盖
//! Windows 盘符、UNC、混用 `/` 与 `\`、重复分隔符，而不依赖当前平台。

use std::fmt;
use std::path::PathBuf;

/// 一条解析后的保存落点。
///
/// `normalized` 统一使用 `\`（Windows 路径的书写口径）；`directory` 是最后一段
/// 分隔符之前的部分（裸文件名时为 `None`），`file_name` 是最后一段。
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
    /// 仅用于跨平台编译与测试，产品落盘只在 Windows 分支调用。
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
///
/// `Display` 的每一条都同时给出「哪里错」与「怎么改」——这是本单的验收点：
/// 用户不能只看到「文件名无效」而不知道下一步。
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
        }
    }
}

impl std::error::Error for SavePathError {}

/// 解析用户输入：接受裸文件名、盘符绝对路径、UNC，以及混用/重复的 `/` 与 `\`。
///
/// 规则：
/// * `C:/Users//Administrator//Work//x.yeban` ⇒ `C:\Users\Administrator\Work\x.yeban`；
/// * 盘符后必须跟 `\`；`C:foo` 是盘符相对路径，点名要求改成 `C:\foo`；
/// * `\Users\x` 有根无盘符，点名要求补盘符（或只填文件名）；
/// * 文件名（最后一段）才做非法字符/保留名/结尾点空格检查。
pub fn parse_save_path(input: &str) -> Result<SavePath, SavePathError> {
    let input = input.trim_matches(|c| c == '\r' || c == '\n');
    if input.trim().is_empty() {
        return Err(SavePathError::Empty);
    }
    if input.contains('\0') {
        return Err(SavePathError::Nul);
    }

    // 从「复制为路径」来的字符串有时带一对引号；只剥外层成对引号，
    // 不把引号当文件名的一部分（Windows 文件名本身也不允许 `"`）。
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
        // 末尾分隔符意味着最后一段是空 —— 不管前面多完整，都没有文件名。
        return Err(SavePathError::MissingFileName(input.to_owned()));
    }

    // UNC：`\\server\share\...`。至少要有 server + share + 文件名。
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
///
/// `prefix` 是 drive/UNC 的固定前缀，例如 `C:\` 或 `\\server\share` 之前的 `\\`。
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
        // `\\server\share` 是共享根，不是「server 下的 share 文件」；
        // 至少要有 `\\server\share\文件名` 三段。
        return Err(SavePathError::MissingFileName(input.to_owned()));
    }
    validate_file_name(file_name)?;

    let directory = match prefix {
        // 盘符根：`C:\x.yeban` 的目录是 `C:\`。
        p if p.ends_with(":\\") => {
            let drive = p.trim_end_matches('\\');
            if parts.len() == 1 {
                Some(format!("{drive}\\"))
            } else {
                Some(format!("{drive}\\{}", parts[..parts.len() - 1].join("\\")))
            }
        }
        // UNC：`\\server\share\x.yeban` 的目录是 `\\server\share`。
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
        // 相对路径：首段之前没有分隔符时 directory = None。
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
    // `\\server` collapse 后只剩一个 `\`；把 UNC 的第二个前缀补回来。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_windows_path_with_double_forward_slashes_is_normalized_and_split() {
        let parsed = parse_save_path("C://Users//Administrator//Work//t619//t619-mix.yeban")
            .expect("完整路径必须接受");
        assert_eq!(
            parsed.normalized(),
            "C:\\Users\\Administrator\\Work\\t619\\t619-mix.yeban"
        );
        assert_eq!(
            parsed.directory(),
            Some("C:\\Users\\Administrator\\Work\\t619")
        );
        assert_eq!(parsed.file_name(), "t619-mix.yeban");
    }

    #[test]
    fn mixed_and_repeated_separators_are_same_as_native_windows_path() {
        let parsed =
            parse_save_path("C:/Users\\Administrator//Work///x.yeban").expect("混用分隔符必须接受");
        assert_eq!(
            parsed.normalized(),
            "C:\\Users\\Administrator\\Work\\x.yeban"
        );
        assert_eq!(parsed.directory(), Some("C:\\Users\\Administrator\\Work"));
    }

    #[test]
    fn bare_file_name_stays_a_file_name() {
        let parsed = parse_save_path("t619-mix.yeban").expect("裸文件名必须接受");
        assert_eq!(parsed.normalized(), "t619-mix.yeban");
        assert_eq!(parsed.directory(), None);
        assert_eq!(parsed.file_name(), "t619-mix.yeban");
    }

    #[test]
    fn drive_root_is_a_directory_not_a_file_name() {
        let parsed = parse_save_path("C:\\Users\\x.yeban").expect("盘符路径必须接受");
        assert_eq!(parsed.directory(), Some("C:\\Users"));
        assert_eq!(parsed.file_name(), "x.yeban");
    }

    #[test]
    fn unc_path_is_split_without_losing_the_unc_prefix() {
        let parsed = parse_save_path("\\\\server\\share\\folder\\x.yeban").expect("UNC 必须接受");
        assert_eq!(parsed.normalized(), "\\\\server\\share\\folder\\x.yeban");
        assert_eq!(parsed.directory(), Some("\\\\server\\share\\folder"));
        assert_eq!(parsed.file_name(), "x.yeban");
    }

    #[test]
    fn drive_relative_path_names_the_fix() {
        let error = parse_save_path("C:foo.yeban").expect_err("盘符相对必须拒绝");
        let text = error.to_string();
        assert!(text.contains("盘符相对"), "原因必须点名，实为: {text}");
        assert!(text.contains("C:\\"), "改法必须给出，实为: {text}");
    }

    #[test]
    fn rooted_without_drive_names_the_fix() {
        let error = parse_save_path("\\Users\\x.yeban").expect_err("无盘符根必须拒绝");
        let text = error.to_string();
        assert!(text.contains("没有盘符"), "原因必须点名，实为: {text}");
        assert!(
            text.contains("只填文件名") || text.contains("C:\\"),
            "改法必须给出，实为: {text}"
        );
    }

    #[test]
    fn missing_file_name_names_the_fix() {
        let error = parse_save_path("C:\\Users\\").expect_err("末尾没有文件名必须拒绝");
        assert!(error.to_string().contains("缺少文件名"), "实为: {error}");
    }

    #[test]
    fn colon_in_file_name_names_reason_and_fix() {
        let error = parse_save_path("C:\\Users\\bad:name.yeban").expect_err("文件名冒号必须拒绝");
        let text = error.to_string();
        assert!(text.contains("`:`"), "原因必须点名字符，实为: {text}");
        assert!(
            text.contains("文件名里不能带冒号"),
            "改法必须给出，实为: {text}"
        );
    }

    #[test]
    fn trailing_dot_and_space_are_explained() {
        for input in ["C:\\Users\\bad.yeban.", "C:\\Users\\bad.yeban "] {
            let error = parse_save_path(input).expect_err("结尾点/空格必须拒绝");
            let text = error.to_string();
            assert!(text.contains("末尾"), "改法必须给出，实为: {text}");
        }
    }

    #[test]
    fn reserved_device_name_is_rejected_with_a_new_name_suggestion() {
        let error = parse_save_path("C:\\Users\\CON.yeban").expect_err("CON 必须拒绝");
        let text = error.to_string();
        assert!(text.contains("保留设备名"), "原因必须点名，实为: {text}");
        assert!(text.contains("换一个名字"), "改法必须给出，实为: {text}");
    }

    #[test]
    fn quoted_path_is_unwrapped_before_parsing() {
        let parsed = parse_save_path("\"C:/Users/Administrator/x.yeban\"")
            .expect("引号包裹的完整路径必须接受");
        assert_eq!(parsed.normalized(), "C:\\Users\\Administrator\\x.yeban");
    }
}
