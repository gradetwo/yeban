//! `MUST-GATE-006`：归档条目目标路径的规范化与拒绝判定。
//!
//! # 规范原文（`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.3 / `ARCH-SEC-003`）
//!
//! > **Zip-Slip 路径遍历防御 (MUST)** ：解包与导入 `.yeban` 归档时，必须对每个 Zip 内部条目的
//! > 目标路径进行 `canonicalize()` 规范化检查，严禁包含 `..`、绝对根路径或跨卷符号链接，
//! > 杜绝路径穿越任意文件覆盖漏洞。
//!
//! # 本实现如何把"canonicalize()"落成可判定的纯函数
//!
//! 真正的 `std::fs::canonicalize()` 要求路径**已经存在于文件系统上**，因此在"决定是否解包"
//! 这一步根本不可用（解包前的目标文件还不存在），而且它把判定交给了 OS 的具体规范化规则
//! （macOS 的 HFS+/APFS 会做 Unicode 分解与忽略大小写，Windows 会剥掉尾随点与空格）——
//! 三个平台会给出三个不同的答案。安全边界不能是"看平台"。
//!
//! 因此这里做**纯语法层**的规范化判定，并且采用比"改写"更强的策略：
//!
//! **接受 == 原样，拒绝 == 报错；绝不静默重写危险名字。**
//!
//! 为什么不"修正"（例如把 `a/../../b` 折叠成 `b`）：把恶意条目重写成合法条目，等于把一个
//! 攻击信号变成一个**看起来正常**的条目——调用方再也无法区分"归档本来就是这样"和"我们
//! 改过它"。规范要求"100% 拦截"，拦截的定义就是拒绝。这也让本函数成为一个**全函数**：
//! 它的接受集合是安全的、封闭的（每个被接受的输出都等于输入，且不含任何危险构造）。
//!
//! # 判定清单（每一条都有对应判据）
//!
//! | 构造 | 判据 | 依据 |
//! | :--- | :--- | :--- |
//! | 空名字 | [`ContainerError::EmptyEntryName`] | 不是合法文件名 |
//! | 超过 4096 字节 | [`ContainerError::EntryNameTooLong`] | 内存放大防护 |
//! | 以 `/` 开头（含 `//server/share`） | [`ContainerError::AbsoluteEntryPath`] | 绝对根路径 |
//! | 含 `..` 段 | [`ContainerError::ParentDirSegment`] | Zip-Slip 本体 |
//! | 含 `.` 段 | [`ContainerError::CurrentDirSegment`] | 规范化歧义 |
//! | 含空段（`a//b`、`a/`、`/a`） | [`ContainerError::EmptyPathSegment`] | 空段在不同平台被折叠 |
//! | 以 `/` 结尾（目录条目） | [`ContainerError::DirectoryEntryUnsupported`] | `.yeban` 只存文件 |
//! | 含 `\` | [`ContainerError::BackslashInEntryName`] | Windows 上是分隔符 |
//! | 含 `:` | [`ContainerError::ColonInEntryName`] | `C:\`、`C:rel`、NTFS 数据流 |
//! | 含 NUL | [`ContainerError::NulInEntryName`] | C 字符串截断 |
//! | 含其它 C0 控制字符 / DEL | [`ContainerError::ControlCharInEntryName`] | 终端与 shell 注入 |
//! | 段以 `.` 或空格结尾 | [`ContainerError::TrailingDotOrSpaceSegment`] | Windows 会剥离 ⇒ `".. "` → `..` |
//! | 段是 Windows 设备名（`CON`/`NUL`/`COM1`…） | [`ContainerError::WindowsReservedName`] | 写设备而非文件 |
//! | 大小写变体重名 | [`ContainerError::DuplicateEntryName`] | APFS/NTFS 上互相覆盖 |
//! | 含任何非 ASCII 字符 | [`ContainerError::NonAsciiEntryName`] | NFC/NFD 等价码位与 Windows 上标别名（`COM¹` ≡ `COM1`）在 APFS/NTFS 上折叠 |
//!
//! # 为什么**拒绝**非 ASCII 名字（审计 F10，2026-11-30）
//!
//! APFS 以 NFD 存名字、NTFS 另有上标数字别名（`COM¹` ≡ `COM1`、`LPT²` ≡ `LPT2`）⇒
//! 两个**不同字节**的条目名可以在目标文件系统上折叠成同一个文件，实现"覆盖写"。
//! 要真正判定"两个名字是否等价"，需要完整的 Unicode 规范化表（`unicode-normalization`
//! 的 NFC/NFD 表 + 大小写折叠表），而本 crate 有**零依赖**目标。
//!
//! 因此这里不做**部分**规范化（半张表比不做更危险：它会让"已覆盖"成为假话），而是
//! **拒绝一切非 ASCII 字符**：`.yeban` 的条目形状由写入器决定，只有
//! `project.json` / `history.dag` / `assets/<64 hex>` 三种，**全部是 ASCII**。
//! 于是"落在本函数射程内的名字"里，唯一的等价折叠是 ASCII 大小写折叠，
//! 而它已由 [`ContainerError::DuplicateEntryName`] 在写入与读取两处响亮拒绝。
//!
//! 代价（如实登记）：读不了第三方的、带 Unicode 文件名的 `.yeban`；这是**有意**的取舍，
//! 而不是漏判 —— 拒绝比静默覆盖安全。
//!
//! # 明确**不**做的事
//!
//! - 不做百分号解码：`..%2f` 是**字面文件名**，不是路径。ZIP 规范没有百分号解码这一步，
//!   任何"先解码再判定"的读者才会中招。本函数把它当普通名字接受（判据钉住这一点）。

use super::ContainerError;

/// 单个条目名的字节上限。
///
/// ZIP32 的文件名字段本身可到 65535 字节，但 `.yeban` 只用 `project.json`、`history.dag`、
/// `assets/<64 hex>` 三种形状（最长的 `assets/` + 64 = 71 字节）。4096 是一个远大于真实需求、
/// 又足以拦住"用超长名字做内存放大"的上限。
pub const MAX_ENTRY_NAME_BYTES: usize = 4096;

/// Windows 保留设备名（大小写不敏感；含扩展名时按主干匹配，因为 `CON.txt` 同样是设备）。
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 把 ZIP 条目的原始名字判定为**安全相对路径**，或返回拒绝原因。
///
/// 返回的 `String` 保证：
/// 1. 非空、长度 ≤ [`MAX_ENTRY_NAME_BYTES`]；
/// 2. 只含 `/` 作为分隔符，且不含空段、`.` 段、`..` 段；
/// 3. 不以 `/` 开头（相对路径），不含 `\`、`:`、NUL 或任何控制字符，且**全是 ASCII**；
/// 4. 每个段都不以 `.` / 空格结尾，且不是 Windows 保留设备名。
///
/// 当前实现对**被接受**的输入返回与输入逐字节相同的字符串（见模块文档"接受 == 原样"）。
///
/// # Errors
///
/// 上述任一构造命中时返回对应的 [`ContainerError`] 变体。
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
    // 审计 F10：非 ASCII 名字一律拒绝（理由见模块文档"为什么拒绝非 ASCII 名字"）。
    // 这条必须在分段判定**之前**：`．` (U+FF0E) 之类全角字符不是分隔符，但它在 APFS/NTFS
    // 上的等价类不可枚举 ⇒ 早拒绝，免得后面每条规则都要各自考虑 Unicode。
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
