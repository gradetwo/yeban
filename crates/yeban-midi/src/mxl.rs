//! `.mxl`（**压缩** MusicXML，OPC/ZIP 容器）的**只读**导入：零新依赖。

use crate::musicxml::{
    MAX_MUSICXML_BYTES, MusicXmlError, MusicXmlImportReport, MusicXmlScore,
    parse_musicxml_with_report,
};

mod inflate;

pub use inflate::{InflateError, InflateErrorKind};

/// ZIP local file header 的固定部分（APPNOTE 4.3.7；单位：**字节**）。
const LOCAL_FIXED: usize = 30;
/// ZIP central directory header 的固定部分（APPNOTE 4.3.12；单位：**字节**）。
const CENTRAL_FIXED: usize = 46;
/// EOCD（End of Central Directory）的固定部分（APPNOTE 4.3.16；单位：**字节**）。
const EOCD_FIXED: usize = 22;
/// EOCD 注释的最大长度（APPNOTE 4.3.16；单位：**字节**）—— 也是向前搜索的窗口上界。
const EOCD_MAX_COMMENT: usize = 0xffff;

const LOCAL_SIGNATURE: [u8; 4] = *b"PK\x03\x04";
const CENTRAL_SIGNATURE: [u8; 4] = *b"PK\x01\x02";
const EOCD_SIGNATURE: [u8; 4] = *b"PK\x05\x06";

/// `META-INF/container.xml` 的条目名（OPC 规定，逐字节比较）。
const CONTAINER_NAME: &[u8] = b"META-INF/container.xml";

/// 容器层与 inflate 层的上界（单位见各字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MxlLimits {
    /// 单个条目**膨胀后**字节数的上界。
    pub max_entry_bytes: usize,
    /// 中央目录允许的条目数上界。
    pub max_entries: usize,
    /// 单个条目名允许的字节数上界。
    pub max_name_bytes: usize,
}

impl Default for MxlLimits {
    fn default() -> Self {
        Self {
            // ISS-MXXJ9LYG：与压缩输入 32 MiB 上限同口径；几十 KB 的解压炸弹不
            // 应靠 64 MiB 上界放行到 40 MB 谱面（纯文本 34 MB 反被 read_bounded 拒）。
            max_entry_bytes: MAX_MUSICXML_BYTES,
            max_entries: 1024,
            max_name_bytes: 4096,
        }
    }
}

/// `.mxl` 导入失败的字面读数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MxlError {
    /// 文件尾找不到 EOCD 签名 ⇒ 不是 ZIP 容器。
    NotZip,
    /// 结构被截断或字段自相矛盾。
    Malformed {
        /// 出问题的字节偏移。
        offset: usize,
        /// 一句话说明。
        detail: &'static str,
    },
    /// 条目**声明**的未压缩长度超过 [`MxlLimits::max_entry_bytes`] ⇒ **解压前**拒绝。
    LimitExceeded {
        /// 上界的名字（`"entries"` / `"name_bytes"` / `"entry_bytes"`）。
        limit: &'static str,
        /// 实际读数。
        value: usize,
        /// 允许的最大值。
        max: usize,
    },
    /// 条目**膨胀后**的输出在上界处被截停（声明的长度没超界 —— 声明可以撒谎）。
    InflatedTooLarge {
        /// 条目名。
        name: String,
        /// 允许的最大值（[`MxlLimits::max_entry_bytes`]）。
        max: usize,
    },
    /// 容器带 ZIP64 标记（条目数 `0xFFFF` 或尺寸/偏移 `0xFFFFFFFF`）。
    UnsupportedZip64,
    /// 条目的压缩法不是 0（stored）或 8（deflate）。
    UnsupportedCompression {
        /// 条目名（非 UTF-8 时按替换字符显示）。
        name: String,
        /// 压缩法编号。
        method: u16,
    },
    /// 条目带加密位（general purpose flag 的 bit 0）。
    Encrypted {
        /// 条目名（非 UTF-8 时按替换字符显示）。
        name: String,
    },
    /// 容器里没有 `META-INF/container.xml`。
    NoContainer,
    /// `META-INF/container.xml` 里没有 `<rootfile full-path="…">`。
    NoRootFile,
    /// `full-path` 指向的条目在中央目录里不存在。
    MissingRootFile {
        /// `full-path` 的值（已解 5 个预定义实体）。
        path: String,
    },
    /// raw DEFLATE 流非法（偏移是**该条目数据区**内的字节偏移）。
    InvalidDeflate {
        /// 出错时已消费的字节偏移（相对条目数据区）。
        offset: usize,
        /// 一句话说明。
        detail: &'static str,
    },
    /// 膨胀后的长度不等于中央目录声明的未压缩长度。
    SizeMismatch {
        /// 条目名。
        name: String,
        /// 中央目录声明的未压缩长度。
        declared: usize,
        /// 实际膨胀长度。
        actual: usize,
    },
    /// CRC-32 与中央目录的字段不符。
    CrcMismatch {
        /// 条目名。
        name: String,
        /// 中央目录声明的 CRC-32。
        declared: u32,
        /// 实际算出的 CRC-32。
        actual: u32,
    },
    /// 载荷不是本 crate 能读的 MusicXML（文本层的错误原样上传）。
    MusicXml(MusicXmlError),
}

impl core::fmt::Display for MxlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotZip => f.write_str("文件尾没有 ZIP 的 EOCD 签名 ⇒ 不是 .mxl 容器"),
            Self::Malformed { offset, detail } => {
                write!(f, "偏移 {offset} 处容器结构非法: {detail}")
            }
            Self::LimitExceeded { limit, value, max } => {
                write!(f, "{limit} = {value} 超过上界 {max}")
            }
            Self::InflatedTooLarge { name, max } => {
                write!(f, "条目 {name} 膨胀后超过上界 {max} 字节（已在上界处截停）")
            }
            Self::UnsupportedZip64 => f.write_str("容器带 ZIP64 标记（本模块不支持）"),
            Self::UnsupportedCompression { name, method } => {
                write!(f, "条目 {name} 的压缩法是 {method}（只认 0 与 8）")
            }
            Self::Encrypted { name } => write!(f, "条目 {name} 带加密位"),
            Self::NoContainer => f.write_str("容器里没有 META-INF/container.xml"),
            Self::NoRootFile => f.write_str("container.xml 里没有 <rootfile full-path=…>"),
            Self::MissingRootFile { path } => write!(f, "rootfile 指向的条目不存在: {path}"),
            Self::InvalidDeflate { offset, detail } => {
                write!(f, "偏移 {offset} 处 DEFLATE 流非法: {detail}")
            }
            Self::SizeMismatch {
                name,
                declared,
                actual,
            } => write!(
                f,
                "条目 {name} 膨胀后 {actual} 字节，中央目录声明 {declared} 字节"
            ),
            Self::CrcMismatch {
                name,
                declared,
                actual,
            } => write!(
                f,
                "条目 {name} 的 CRC-32 是 {actual:#010x}，中央目录声明 {declared:#010x}"
            ),
            Self::MusicXml(error) => write!(f, "载荷不是可读的 MusicXML: {error}"),
        }
    }
}

impl std::error::Error for MxlError {}

impl From<MusicXmlError> for MxlError {
    fn from(error: MusicXmlError) -> Self {
        Self::MusicXml(error)
    }
}

/// 中央目录里一个条目的**权威**字段（尺寸与 CRC 一律以中央目录为准，不看 local header）。
#[derive(Debug, Clone, Copy)]
struct CentralEntry<'a> {
    name: &'a [u8],
    flags: u16,
    method: u16,
    crc32: u32,
    compressed: u32,
    uncompressed: u32,
    local_offset: u32,
}

impl CentralEntry<'_> {
    fn display_name(&self) -> String {
        String::from_utf8_lossy(self.name).into_owned()
    }
}

/// 解析 `.mxl` 字节（**只读**），返回与 [`parse_musicxml`] 同一个 [`MusicXmlScore`]（默认上界）。
pub fn parse_mxl(bytes: &[u8]) -> Result<MusicXmlScore, MxlError> {
    parse_mxl_with_limits(bytes, &MxlLimits::default())
}

/// 解析 `.mxl` 字节，并一并返回 MusicXML **导入回执**（跳过元素 + 影响小节）。
pub fn parse_mxl_with_report(
    bytes: &[u8],
) -> Result<(MusicXmlScore, MusicXmlImportReport), MxlError> {
    parse_mxl_with_limits_and_report(bytes, &MxlLimits::default())
}

/// 与 [`parse_mxl`] 相同，但由调用方给定上界（判据用它证明上界真的会开火）。
pub fn parse_mxl_with_limits(bytes: &[u8], limits: &MxlLimits) -> Result<MusicXmlScore, MxlError> {
    parse_mxl_with_limits_and_report(bytes, limits).map(|(score, _report)| score)
}

/// 与 [`parse_mxl_with_limits`] 相同，但保留导入回执。
pub fn parse_mxl_with_limits_and_report(
    bytes: &[u8],
    limits: &MxlLimits,
) -> Result<(MusicXmlScore, MusicXmlImportReport), MxlError> {
    let entries = central_directory(bytes, limits)?;
    let container = find_entry(&entries, CONTAINER_NAME).ok_or(MxlError::NoContainer)?;
    let container_xml = read_entry(bytes, &container, limits)?;
    let path = rootfile_path(&container_xml)?;
    let root = find_entry(&entries, path.as_bytes())
        .ok_or_else(|| MxlError::MissingRootFile { path: path.clone() })?;
    let payload = read_entry(bytes, &root, limits)?;
    Ok(parse_musicxml_with_report(&payload)?)
}

/// 中央目录里的全部条目，按它们在目录里的顺序。
fn central_directory<'a>(
    bytes: &'a [u8],
    limits: &MxlLimits,
) -> Result<Vec<CentralEntry<'a>>, MxlError> {
    let eocd = find_eocd(bytes)?;
    let total = usize::from(u16_at(bytes, eocd + 10)?);
    let size = u32_at(bytes, eocd + 12)?;
    let offset = u32_at(bytes, eocd + 16)?;
    if total == usize::from(u16::MAX) || size == u32::MAX || offset == u32::MAX {
        return Err(MxlError::UnsupportedZip64);
    }
    if total > limits.max_entries {
        return Err(MxlError::LimitExceeded {
            limit: "entries",
            value: total,
            max: limits.max_entries,
        });
    }
    let offset = offset as usize;
    let end = offset
        .checked_add(size as usize)
        .ok_or(MxlError::Malformed {
            offset: eocd,
            detail: "中央目录的偏移 + 尺寸溢出",
        })?;
    if end > bytes.len() {
        return Err(MxlError::Malformed {
            offset: eocd,
            detail: "中央目录越过文件尾",
        });
    }

    let mut entries = Vec::with_capacity(total);
    let mut pos = offset;
    for _ in 0..total {
        if bytes.get(pos..pos + 4) != Some(CENTRAL_SIGNATURE.as_slice()) {
            return Err(MxlError::Malformed {
                offset: pos,
                detail: "中央目录条目的签名不是 PK\\x01\\x02",
            });
        }
        let name_len = usize::from(u16_at(bytes, pos + 28)?);
        let extra_len = usize::from(u16_at(bytes, pos + 30)?);
        let comment_len = usize::from(u16_at(bytes, pos + 32)?);
        let compressed = u32_at(bytes, pos + 20)?;
        let uncompressed = u32_at(bytes, pos + 24)?;
        let local_offset = u32_at(bytes, pos + 42)?;
        if compressed == u32::MAX || uncompressed == u32::MAX || local_offset == u32::MAX {
            return Err(MxlError::UnsupportedZip64);
        }
        if name_len > limits.max_name_bytes {
            return Err(MxlError::LimitExceeded {
                limit: "name_bytes",
                value: name_len,
                max: limits.max_name_bytes,
            });
        }
        let name_start = pos + CENTRAL_FIXED;
        let name = bytes
            .get(name_start..name_start + name_len)
            .ok_or(MxlError::Malformed {
                offset: name_start,
                detail: "条目名越过文件尾",
            })?;
        let flags = u16_at(bytes, pos + 8)?;
        let method = u16_at(bytes, pos + 10)?;
        let crc32 = u32_at(bytes, pos + 16)?;
        entries.push(CentralEntry {
            name,
            flags,
            method,
            crc32,
            compressed,
            uncompressed,
            local_offset,
        });
        pos = name_start + name_len + extra_len + comment_len;
        if pos > bytes.len() {
            return Err(MxlError::Malformed {
                offset: pos,
                detail: "中央目录条目越过文件尾",
            });
        }
    }
    Ok(entries)
}

/// 从文件尾向前找 EOCD（APPNOTE 4.3.16）；注释最长 65535 字节 ⇒ 回到该窗口之外就放弃。
fn find_eocd(bytes: &[u8]) -> Result<usize, MxlError> {
    if bytes.len() < EOCD_FIXED {
        return Err(MxlError::NotZip);
    }
    let lowest = bytes.len().saturating_sub(EOCD_FIXED + EOCD_MAX_COMMENT);
    let mut pos = bytes.len() - EOCD_FIXED;
    loop {
        if bytes.get(pos..pos + 4) == Some(EOCD_SIGNATURE.as_slice()) {
            let comment = usize::from(u16_at(bytes, pos + 20)?);
            if pos + EOCD_FIXED + comment == bytes.len() {
                return Ok(pos);
            }
        }
        if pos == lowest {
            return Err(MxlError::NotZip);
        }
        pos -= 1;
    }
}

/// 按**条目名逐字节**查找（⛔ 不做大小写折叠或路径归一化：那是猜测，不是 OPC 语义）。
fn find_entry<'a>(entries: &'a [CentralEntry<'a>], name: &[u8]) -> Option<CentralEntry<'a>> {
    entries.iter().copied().find(|entry| entry.name == name)
}

/// 取本地文件头之后的数据区（⛔ 尺寸用中央目录的值 ⇒ data descriptor 容器也能读）。
fn entry_data<'a>(bytes: &'a [u8], entry: &CentralEntry<'_>) -> Result<&'a [u8], MxlError> {
    let offset = entry.local_offset as usize;
    if bytes.get(offset..offset + 4) != Some(LOCAL_SIGNATURE.as_slice()) {
        return Err(MxlError::Malformed {
            offset,
            detail: "local file header 的签名不是 PK\\x03\\x04",
        });
    }
    let name_len = usize::from(u16_at(bytes, offset + 26)?);
    let extra_len = usize::from(u16_at(bytes, offset + 28)?);
    let start = offset
        .checked_add(LOCAL_FIXED)
        .and_then(|value| value.checked_add(name_len))
        .and_then(|value| value.checked_add(extra_len))
        .ok_or(MxlError::Malformed {
            offset,
            detail: "local file header 的长度字段溢出",
        })?;
    let end = start
        .checked_add(entry.compressed as usize)
        .ok_or(MxlError::Malformed {
            offset: start,
            detail: "条目数据区长度溢出",
        })?;
    bytes.get(start..end).ok_or(MxlError::Malformed {
        offset: start,
        detail: "条目数据区越过文件尾",
    })
}

/// 解出一个条目的**未压缩**内容，并核对长度与 CRC-32。
fn read_entry(
    bytes: &[u8],
    entry: &CentralEntry<'_>,
    limits: &MxlLimits,
) -> Result<Vec<u8>, MxlError> {
    let name = entry.display_name();
    if entry.flags & 0x0001 != 0 {
        return Err(MxlError::Encrypted { name });
    }
    let declared = entry.uncompressed as usize;
    if declared > limits.max_entry_bytes {
        return Err(MxlError::LimitExceeded {
            limit: "entry_bytes",
            value: declared,
            max: limits.max_entry_bytes,
        });
    }
    let data = entry_data(bytes, entry)?;
    let actual = match entry.method {
        0 => data.to_vec(),
        8 => inflate::inflate_raw(data, limits.max_entry_bytes).map_err(|error| {
            match error.kind {
                InflateErrorKind::Limit => MxlError::InflatedTooLarge {
                    name: entry.display_name(),
                    max: limits.max_entry_bytes,
                },
                InflateErrorKind::Malformed => MxlError::InvalidDeflate {
                    offset: error.offset,
                    detail: error.detail,
                },
            }
        })?,
        method => {
            return Err(MxlError::UnsupportedCompression { name, method });
        }
    };
    if actual.len() != declared {
        return Err(MxlError::SizeMismatch {
            name,
            declared,
            actual: actual.len(),
        });
    }
    let actual_crc = crc32(&actual);
    if actual_crc != entry.crc32 {
        return Err(MxlError::CrcMismatch {
            name,
            declared: entry.crc32,
            actual: actual_crc,
        });
    }
    Ok(actual)
}

/// 从 `META-INF/container.xml` 里取**第一个** `<rootfile full-path="…">` 的值。
fn rootfile_path(xml: &[u8]) -> Result<String, MxlError> {
    let mut pos = 0usize;
    while let Some(open) = memchr(b'<', &xml[pos..]) {
        let open = pos + open;
        let rest = &xml[open..];
        if rest.starts_with(b"<!--") {
            let end = some_or_return!(find(rest, b"-->"), Err(MxlError::NoRootFile));
            pos = open + end + 3;
            continue;
        }
        if rest.starts_with(b"<?") {
            let end = some_or_return!(find(rest, b"?>"), Err(MxlError::NoRootFile));
            pos = open + end + 2;
            continue;
        }
        if rest.starts_with(b"<!") {
            let end = some_or_return!(memchr(b'>', rest), Err(MxlError::NoRootFile));
            pos = open + end + 1;
            continue;
        }
        let end = some_or_return!(tag_end(rest), Err(MxlError::NoRootFile));
        let tag = &rest[1..end];
        if tag_name(tag) == Some(b"rootfile".as_slice())
            && let Some(value) = attribute(tag, b"full-path")
        {
            return Ok(decode_entities(&value));
        }
        pos = open + end + 1;
    }
    Err(MxlError::NoRootFile)
}

/// 找到标签的 `>`（⛔ 跳过引号内的 `>`）。
fn tag_end(rest: &[u8]) -> Option<usize> {
    let mut quote = None;
    for (index, &byte) in rest.iter().enumerate() {
        match quote {
            Some(open) => {
                if byte == open {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return Some(index),
                _ => {}
            },
        }
    }
    None
}

/// 标签名（`<rootfile …>` ⇒ `rootfile`；不含 `<` / `>` / `/` / 空白）。
fn tag_name(tag: &[u8]) -> Option<&[u8]> {
    let start = tag.iter().position(|byte| !byte.is_ascii_whitespace())?;
    let end = tag[start..]
        .iter()
        .position(|byte| byte.is_ascii_whitespace() || *byte == b'/' || *byte == b'>')
        .map_or(tag.len(), |offset| start + offset);
    tag.get(start..end)
}

/// 取标签里某个属性的值（去引号，⛔ 不解实体；调用方决定要不要解）。
fn attribute(tag: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    let mut quote: Option<u8> = None;
    while let Some(&byte) = tag.get(pos) {
        match quote {
            Some(open) => {
                if byte == open {
                    quote = None;
                }
                pos += 1;
            }
            None if byte == b'"' || byte == b'\'' => {
                quote = Some(byte);
                pos += 1;
            }
            None => {
                let boundary = pos == 0 || !is_name_byte(tag[pos - 1]);
                if boundary
                    && tag[pos..].starts_with(key)
                    && let Some(value) = quoted_value(tag, pos + key.len())
                {
                    return Some(value);
                }
                pos += 1;
            }
        }
    }
    None
}

/// `=` 之后被引号包住的值；`cursor` 指向属性名的下一个字节。
fn quoted_value(tag: &[u8], mut cursor: usize) -> Option<Vec<u8>> {
    while tag.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    if tag.get(cursor) != Some(&b'=') {
        return None;
    }
    cursor += 1;
    while tag.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    let opening = *tag.get(cursor)?;
    if opening != b'"' && opening != b'\'' {
        return None;
    }
    let start = cursor + 1;
    let end = start + memchr(opening, tag.get(start..)?)?;
    tag.get(start..end).map(<[u8]>::to_vec)
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.' || byte == b':'
}

/// 解 XML 的 5 个预定义实体；其它 `&…` 原样保留（见模块文档的边界第 5 条）。
fn decode_entities(value: &[u8]) -> String {
    let text = String::from_utf8_lossy(value);
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

const CRC32_POLY: u32 = 0xedb8_8320;

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if (crc & 1) == 1 {
                (crc >> 1) ^ CRC32_POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC32_T0: [u32; 256] = build_crc32_table();

const fn build_crc32_table_n(n: usize) -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = CRC32_T0[i];
        let mut step = 0;
        while step < n {
            crc = (crc >> 8) ^ CRC32_T0[(crc & 0xff) as usize];
            step += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC32_T1: [u32; 256] = build_crc32_table_n(1);
static CRC32_T2: [u32; 256] = build_crc32_table_n(2);
static CRC32_T3: [u32; 256] = build_crc32_table_n(3);
static CRC32_T4: [u32; 256] = build_crc32_table_n(4);
static CRC32_T5: [u32; 256] = build_crc32_table_n(5);
static CRC32_T6: [u32; 256] = build_crc32_table_n(6);
static CRC32_T7: [u32; 256] = build_crc32_table_n(7);

/// CRC-32（IEEE 802.3，反射多项式 `0xEDB88320`，slice-by-8 查表）。
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let lo = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let hi = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        crc ^= lo;
        crc = CRC32_T7[(crc & 0xff) as usize]
            ^ CRC32_T6[((crc >> 8) & 0xff) as usize]
            ^ CRC32_T5[((crc >> 16) & 0xff) as usize]
            ^ CRC32_T4[((crc >> 24) & 0xff) as usize]
            ^ CRC32_T3[(hi & 0xff) as usize]
            ^ CRC32_T2[((hi >> 8) & 0xff) as usize]
            ^ CRC32_T1[((hi >> 16) & 0xff) as usize]
            ^ CRC32_T0[((hi >> 24) & 0xff) as usize];
    }
    for &byte in rem {
        crc = (crc >> 8) ^ CRC32_T0[((crc ^ u32::from(byte)) & 0xff) as usize];
    }
    !crc
}

fn memchr(needle: u8, haystack: &[u8]) -> Option<usize> {
    haystack.iter().position(|byte| *byte == needle)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, MxlError> {
    let slice = bytes.get(offset..offset + 2).ok_or(MxlError::Malformed {
        offset,
        detail: "读 16 位字段时越过文件尾",
    })?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, MxlError> {
    let slice = bytes.get(offset..offset + 4).ok_or(MxlError::Malformed {
        offset,
        detail: "读 32 位字段时越过文件尾",
    })?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}
