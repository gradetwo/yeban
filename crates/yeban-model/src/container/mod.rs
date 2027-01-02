//! `.yeban` 归档容器（规范 §5.3 / `ARCH-SEC-003`）—— 标准 ZIP 子集 + 两条 MUST 防御。

pub mod backup;
mod crc32;
mod path;
mod zip;

pub use backup::{
    BackupRotation, CorruptBackup, DEFAULT_BACKUP_GENERATIONS, backup_path_for,
    list_project_backups, project_path_for_backup, rotate_project_backups,
    rotate_project_backups_for_atomic_replace, validate_project_container_file,
};
pub use path::{MAX_ENTRY_NAME_BYTES, normalize_entry_name};

use std::collections::BTreeMap;

use thiserror::Error;

use crate::error::ModelError;
use crate::ids::{AssetHash, EntityId};
use crate::project::YebanProjectV1;

/// 工程文档在容器内的固定条目名（规范 §5.3 原文）。
pub const PROJECT_JSON_NAME: &str = "project.json";
/// 提交树在容器内的固定条目名（规范 §5.3 原文）。
pub const HISTORY_DAG_NAME: &str = "history.dag";
/// 工程文档格式的协议名（`--open` 报告与 MCP `format` 字段的唯一取值）：
/// 单点登记在此，app/mcp 别名，不各写一份。
pub const DOCUMENT_FORMAT: &str = "yeban-container";
/// 原子落盘临时文件名的固定中缀（`[ARCH-SEC-004]` 的 `<目标文件名>.tmp-{ulid}` 形态）：
/// 单点登记在此，app/mcp 别名，不各写一份。
pub const TEMP_INFIX: &str = ".tmp-";
/// 未合并提案段在容器内的固定条目名（T-FIX-43 扩展 §5.3 布局）。
pub const PROPOSALS_JSON_NAME: &str = "proposals.json";
/// `assets/` 前缀（含分隔符），拼接与剥离都用它，避免两处字面量漂移。
const ASSETS_PREFIX: &str = "assets/";

/// 内嵌用户预制条目的前缀（设计稿 §5：`presets/user/<id>.json`）。
const EMBEDDED_PRESET_PREFIX: &str = "presets/user/";
/// 内嵌用户预制条目的后缀。
const EMBEDDED_PRESET_SUFFIX: &str = ".json";

/// 单条目解压后体积上限的默认值：2 GiB（与规范 §5.3 一致，允许 30 分钟以上 48kHz/立体声 WAV 内嵌落盘）。
const DEFAULT_MAX_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 全归档解压后总体积上限的默认值：8 GiB（配合 100:1 膨胀比上限防止炸弹归档）。
const DEFAULT_MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// 整体压缩膨胀比率的默认上限：`100:1`（规范 §5.3 原文）。
pub const DEFAULT_MAX_RATIO: u64 = 100;

/// 条目数上限的默认值。
pub const DEFAULT_MAX_ENTRIES: usize = 4096;

/// `MUST-GATE-007` 的四道可注入上限（外加条目数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerLimits {
    /// 单条目解压后体积上限（字节）。规范要求 ≤ 2 GB，默认 `DEFAULT_MAX_ENTRY_BYTES`。
    pub max_entry_bytes: u64,
    /// 全归档解压后总体积上限（字节），默认 `DEFAULT_MAX_TOTAL_BYTES`。
    pub max_total_bytes: u64,
    /// 整体压缩膨胀比率上限（`解压后 / 压缩后`），默认 [`DEFAULT_MAX_RATIO`]，即 `100:1`。
    pub max_ratio: u64,
    /// 条目数上限，默认 [`DEFAULT_MAX_ENTRIES`]。
    pub max_entries: usize,
}

impl Default for ContainerLimits {
    /// 规范 §5.3 的上限（`2 GB` / `100:1`）+ 本实现额外加的两道（总体积 / 条目数）。
    fn default() -> Self {
        Self {
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_ratio: DEFAULT_MAX_RATIO,
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

/// 写出前的**读侧同款**预检：条目数 / 单条体积 / 解压总量三项，用与
/// [`read_container`] 完全相同的一组限额（[`ContainerLimits`]，数字只在
/// [`DEFAULT_MAX_ENTRIES`] 等处定义一次）比较。
///
/// 写侧一律 `stored`，压缩后 = 解压后，膨胀比恒为 `1:1`，故比率一项在写侧不设门槛；
/// 其余三项任一超限都返回错误，调用方据此放弃保存，绝不产出「存得下、打不开」的容器。
pub(crate) fn check_container_limits(
    entry_count: usize,
    entry_sizes: impl IntoIterator<Item = u64>,
    limits: &ContainerLimits,
) -> Result<(), ContainerError> {
    if entry_count > limits.max_entries {
        return Err(ContainerError::TooManyEntries {
            found: entry_count,
            max: limits.max_entries,
        });
    }
    let mut total: u64 = 0;
    for size in entry_sizes {
        if size > limits.max_entry_bytes {
            return Err(ContainerError::EntryTooLarge {
                declared: size,
                max: limits.max_entry_bytes,
            });
        }
        total = total.saturating_add(size);
        if total > limits.max_total_bytes {
            return Err(ContainerError::ArchiveTooLarge {
                actual: total,
                max: limits.max_total_bytes,
            });
        }
    }
    Ok(())
}

/// 容器内的一个条目：规范化后的名字 + 原始字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerEntry {
    /// 已通过 [`normalize_entry_name`] 的安全相对路径（`/` 分隔，无 `..`）。
    pub name: String,
    /// 条目内容。
    pub data: Vec<u8>,
}

impl ContainerEntry {
    /// 构造一个条目。
    pub fn new(name: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            data: data.into(),
        }
    }
}

/// 读取成功后的容器视图。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContainerArchive {
    /// 按 central directory 顺序存放的条目。
    entries: Vec<ContainerEntry>,
}

impl ContainerArchive {
    /// 全部条目（central directory 顺序）。
    #[must_use]
    pub fn entries(&self) -> &[ContainerEntry] {
        &self.entries
    }

    /// 按名字取条目。
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ContainerEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// 条目数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空容器。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 全部条目名。
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.name.as_str())
    }
}

/// 读工程容器时的结构化结果。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectArchive {
    /// `project.json` 反序列化出的工程文档。
    pub project: YebanProjectV1,
    /// `history.dag` 的原始字节（本层**不**解读：编解码口径见
    pub history_dag: Vec<u8>,
    /// `proposals.json` 的原始字节（本层**不**解读：编解码口径由 `yeban-mcp`
    pub proposals: Option<Vec<u8>>,
    /// `assets/{sha256}` 资产池，按哈希升序（= 容器内顺序 = `BTreeMap` 顺序）。
    pub assets: Vec<(AssetHash, Vec<u8>)>,
    /// 内嵌的用户预制（`presets/user/<ulid>.json`，一律 stored；设计稿 §5）。
    pub embedded_presets: Vec<(String, Vec<u8>)>,
    /// ⭐ **装载留痕**：本次装载由装载层施加的规范化记录（人话，每条一项）。
    pub load_notes: Vec<String>,
}

/// `ContainerError::VersionTooNew` 是哪一档版本原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionTooNewKind {
    /// 文档 `schema_version` 高于本读取器支持的上限：文件由更新版本的 Yeban 写入。
    SchemaTooNew,
    /// 文档 `min_reader_version` 高于本读取器版本：本读取器太旧。
    ReaderTooOld,
}

/// `.yeban` 容器层的错误类型。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ContainerError {
    /// 条目名为空。
    #[error("entry name is empty")]
    EmptyEntryName,
    /// 条目名超过字节上限。
    #[error("entry name is {len} bytes, over the {max}-byte limit")]
    EntryNameTooLong {
        /// 实际长度（字节）。
        len: usize,
        /// 上限（字节）。
        max: usize,
    },
    /// 条目名是绝对路径（以 `/` 开头，含 `//server/share` 形式的 UNC 路径）。
    #[error("entry name `{name}` is an absolute path")]
    AbsoluteEntryPath {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含 `..` 段（Zip-Slip 本体）。
    #[error("entry name `{name}` contains a `..` parent-directory segment")]
    ParentDirSegment {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含 `.` 段（规范化歧义：不同解包器折叠规则不同）。
    #[error("entry name `{name}` contains a `.` segment")]
    CurrentDirSegment {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含空段（`a//b`、`/a`、`a/`）。
    #[error("entry name `{name}` contains an empty path segment")]
    EmptyPathSegment {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名以 `/` 结尾（目录条目）。`.yeban` 容器只存文件。
    #[error("entry name `{name}` is a directory entry; the container stores files only")]
    DirectoryEntryUnsupported {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含反斜杠（Windows 上它是路径分隔符）。
    #[error("entry name `{name}` contains a backslash")]
    BackslashInEntryName {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含冒号（`C:\` / `C:rel` 盘符，或 NTFS 数据流 `file:stream`）。
    #[error("entry name `{name}` contains a colon (drive letter or NTFS data stream)")]
    ColonInEntryName {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含 NUL 字节。
    #[error("entry name `{name}` contains a NUL byte")]
    NulInEntryName {
        /// 被拒绝的原始名字（调试形式）。
        name: String,
    },
    /// 条目名含 C0 控制字符或 DEL。
    #[error("entry name `{name}` contains a control character")]
    ControlCharInEntryName {
        /// 被拒绝的原始名字（调试形式）。
        name: String,
    },
    /// 条目名的某个段以 `.` 或空格结尾（Windows 会剥离它们 ⇒ `".. "` 等价于 `..`）。
    #[error("entry name `{name}` has a segment ending in `.` or space")]
    TrailingDotOrSpaceSegment {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名的某个段是 Windows 保留设备名（`CON` / `NUL` / `COM1` …）。
    #[error("entry name `{name}` uses a reserved Windows device name")]
    WindowsReservedName {
        /// 被拒绝的原始名字。
        name: String,
    },
    /// 条目名含非 ASCII 字符（审计 F10）。
    #[error("entry name `{name}` contains the non-ASCII character {ch:?}; names must be ASCII")]
    NonAsciiEntryName {
        /// 被拒绝的原始名字。
        name: String,
        /// 第一个非 ASCII 字符。
        ch: char,
    },
    /// 条目名与另一条目重复（大小写折叠后）。会互相覆盖的归档一律拒绝。
    #[error("entry name `{name}` appears more than once (case-insensitive)")]
    DuplicateEntryName {
        /// 重复的名字。
        name: String,
    },
    /// 条目被声明为 Unix 符号链接（`ARCH-SEC-003` 的"跨卷符号链接"）。
    #[error("entry #{index} `{name}` is a symbolic link; the container stores regular files only")]
    SymlinkEntryUnsupported {
        /// central directory 中的序号。
        index: usize,
        /// 条目名。
        name: String,
    },

    /// 条目**声明**的解压体积超过 `max_entry_bytes`。
    #[error("entry declares {declared} uncompressed bytes, over the {max}-byte per-entry limit")]
    EntryTooLarge {
        /// 声明的解压体积。
        declared: u64,
        /// 上限。
        max: u64,
    },
    /// 条目**实际**需要读取的字节数超过 `max_entry_bytes`（声明撒谎时的兜底）。
    #[error("entry actually materializes {actual} bytes, over the {max}-byte per-entry limit")]
    EntryActualTooLarge {
        /// 实际字节数。
        actual: u64,
        /// 上限。
        max: u64,
    },
    /// 全归档**实际**累计体积超过 `max_total_bytes`。
    #[error("archive actually materializes {actual} bytes in total, over the {max}-byte limit")]
    ArchiveTooLarge {
        /// 累计实际字节数。
        actual: u64,
        /// 上限。
        max: u64,
    },
    /// 整体压缩膨胀比率超过 `max_ratio`。
    #[error(
        "expansion ratio {uncompressed}:{compressed} exceeds the {max_ratio}:1 limit \
         (actually read {uncompressed} bytes from a {compressed}-byte archive)"
    )]
    ExpansionRatioExceeded {
        /// 累计实际读入的数据字节。
        uncompressed: u64,
        /// 归档总字节数。
        compressed: u64,
        /// 比率上限。
        max_ratio: u64,
    },
    /// 两个条目的 `[local_start, data_end)` 区段在归档里重叠
    #[error("entry data of #{first_index} and #{second_index} overlap at archive offset {offset}")]
    EntryDataOverlap {
        /// 先登记的条目序号。
        first_index: usize,
        /// 后登记的条目序号。
        second_index: usize,
        /// 重叠起始的文件偏移。
        offset: usize,
    },
    /// 条目数超过 `max_entries`。
    #[error("archive has {found} entries, over the {max}-entry limit")]
    TooManyEntries {
        /// 实际条目数。
        found: usize,
        /// 上限。
        max: usize,
    },

    /// 找不到合法的 EOCD。
    #[error("end-of-central-directory record not found")]
    EocdNotFound,
    /// 读越界（某一结构的长度声明超出了输入字节流）。
    #[error("archive is truncated")]
    TruncatedArchive,
    /// 多卷 / 跨盘归档（`.yeban` 必须是单文件）。
    #[error("multi-disk archives are not supported")]
    UnsupportedMultiDisk,
    /// ZIP64 结构（`.yeban` 单条目上限 2 GB ⇒ ZIP32 足够）。
    #[error("ZIP64 archives are not supported")]
    UnsupportedZip64,
    /// 不支持的压缩法（含 `deflate`）。明确报错，绝不静默跳过。
    #[error("entry #{index} uses compression method {method}; only stored (0) is supported")]
    UnsupportedCompression {
        /// central directory 中的序号。
        index: usize,
        /// 实际的压缩法编号。
        method: u16,
    },
    /// 条目使用 data descriptor（尺寸写在数据之后）。
    #[error("entry #{index} uses a data descriptor")]
    UnsupportedDataDescriptor {
        /// central directory 中的序号。
        index: usize,
    },
    /// 条目已加密。
    #[error("entry #{index} `{name}` is encrypted")]
    EncryptedEntryUnsupported {
        /// central directory 中的序号。
        index: usize,
        /// 条目名。
        name: String,
    },
    /// central directory 的偏移/长度越界（或落在 EOCD 之后）。
    #[error("central directory offset/length is out of bounds")]
    CentralDirectoryOutOfBounds,
    /// central directory 的声明长度与实际解析消耗的字节数不符。
    #[error("central directory declares {declared} bytes but {actual} bytes were parsed")]
    CentralDirectorySizeMismatch {
        /// EOCD 声明的长度。
        declared: usize,
        /// 实际解析消耗的长度。
        actual: usize,
    },
    /// central directory 在某条记录中间就结束了。
    #[error("central directory record #{index} is truncated")]
    TruncatedCentralDirectory {
        /// central directory 中的序号。
        index: usize,
    },
    /// central directory 记录签名不对。
    #[error("central directory record #{index} has signature {found:#010X}")]
    BadCentralDirectorySignature {
        /// central directory 中的序号。
        index: usize,
        /// 实际读到的签名。
        found: u32,
    },
    /// 条目名不是合法 UTF-8（CP437 名字本实现不解码）。
    #[error("entry #{index} has a non-UTF-8 name")]
    EntryNameNotUtf8 {
        /// central directory 中的序号。
        index: usize,
    },
    /// local file header 的偏移越界。
    #[error("local file header of entry #{index} is out of bounds")]
    LocalHeaderOutOfBounds {
        /// central directory 中的序号。
        index: usize,
    },
    /// local file header 签名不对。
    #[error("local file header of entry #{index} has signature {found:#010X}")]
    BadLocalHeaderSignature {
        /// central directory 中的序号。
        index: usize,
        /// 实际读到的签名。
        found: u32,
    },
    /// local file header 与 central directory 对同一字段给出不同值。
    #[error("entry #{index} `{name}`: local file header disagrees with the central directory")]
    LocalCentralMismatch {
        /// central directory 中的序号。
        index: usize,
        /// 条目名。
        name: String,
    },
    /// 条目数据区越界。
    #[error("data of entry #{index} is truncated")]
    TruncatedEntryData {
        /// central directory 中的序号。
        index: usize,
    },
    /// 条目数据区的结束位置越过了 central directory 起点。
    #[error(
        "data of entry #{index} ends at {data_end}, past the central directory start {central_start}"
    )]
    EntryDataPastCentralDirectory {
        /// central directory 中的序号。
        index: usize,
        /// 数据区结束偏移。
        data_end: usize,
        /// central directory 起始偏移。
        central_start: usize,
    },
    /// `stored` 条目的压缩前后尺寸不一致（声明自相矛盾）。
    #[error(
        "entry #{index} `{name}` is stored but declares compressed {compressed} != \
         uncompressed {uncompressed}"
    )]
    StoredSizeMismatch {
        /// central directory 中的序号。
        index: usize,
        /// 条目名。
        name: String,
        /// 声明的压缩后大小。
        compressed: u32,
        /// 声明的解压后大小。
        uncompressed: u32,
    },
    /// CRC-32 校验失败（内容被篡改或损坏）。
    #[error(
        "entry #{index} `{name}` CRC mismatch: header says {declared:#010X}, data is {actual:#010X}"
    )]
    CrcMismatch {
        /// central directory 中的序号。
        index: usize,
        /// 条目名。
        name: String,
        /// header 声明的 CRC-32。
        declared: u32,
        /// 实际算出的 CRC-32。
        actual: u32,
    },

    /// 缺少 `project.json`。
    #[error("container has no `project.json` entry")]
    MissingProjectJson,
    /// 缺少 `history.dag`。
    #[error("container has no `history.dag` entry")]
    MissingHistoryDag,
    /// `project.json` 不是合法的工程文档。
    #[error("`project.json` is not a valid YebanProjectV1: {detail}")]
    InvalidProjectJson {
        /// `serde_json` 的错误描述。
        detail: String,
    },
    /// `project.json` 未通过版本门或模型不变量校验。
    #[error("`project.json` failed schema validation: {detail}")]
    SchemaRejected {
        /// `ModelError` 的原文。
        detail: String,
    },
    /// 工程由**更新版本**的 Yeban 写入：文档要求 `required`，本构建只支持到
    #[error("project requires Yeban {required}, this build supports {supported}: {detail}")]
    VersionTooNew {
        /// 哪一档版本原因：文件太新，还是读取器太旧。
        kind: VersionTooNewKind,
        /// 文档要求的最低 Yeban 版本（schema 版本或 min_reader_version）。
        required: u32,
        /// 本读取器/构建支持的最高版本。
        supported: u32,
        /// `ModelError` / 版本头探针的原文，供诊断保留精确依据。
        detail: String,
    },
    /// 路由音频子图成环：保留 `validate()` 的类型化裁决，不压成字符串，
    #[error("routing cycle detected: {}", crate::error::format_cycle_path(path))]
    RoutingCycle {
        /// 闭合环路径（首尾为同一节点）。
        path: Vec<EntityId>,
    },
    /// 工程含旧版 `AuxReturn -> AuxReturn` `TrackToBus` 路由边，严格读拒绝；
    /// 保留类型化裁决（仿 `RoutingCycle`），供各面给出指向 MCP
    /// `yeban_open_project` 的 `autoMigrate` / `migrationDryRun` 迁移提示
    /// （T-FIX-2020126 F4），不压成通用损坏文案。
    #[error("project needs Aux routing migration: {detail}")]
    AuxMigrationRequired {
        /// `ModelError` 的原文。
        detail: String,
    },
    /// 容器里出现了 §5.3 未定义的条目。
    #[error("container has an unexpected entry `{name}`")]
    UnexpectedContainerEntry {
        /// 条目名。
        name: String,
    },
    /// `assets/` 下的条目名不是 64 位小写十六进制 SHA-256。
    #[error("asset entry `{name}` does not carry a canonical SHA-256 digest")]
    InvalidAssetName {
        /// 条目名。
        name: String,
    },
    /// 资产字节的 SHA-256 与条目名（CAS 键）不符。
    #[error("asset `{declared}` hashes to {actual} instead")]
    AssetHashMismatch {
        /// 条目名携带的（或调用方声明的）摘要。
        declared: String,
        /// 对实际字节算出的摘要。
        actual: String,
    },
    /// 轻量工程中引用的官方工厂采样无法还原。
    #[error("factory asset `{factory_ref}` unavailable: {detail}")]
    FactoryAssetUnavailable {
        /// 工厂采样引用（`pack_id/relative_path`）。
        factory_ref: String,
        /// 失败原因。
        detail: String,
    },
    /// 序列化工程文档失败。
    #[error("failed to serialize the project document: {detail}")]
    ContainerSerialization {
        /// `serde_json` 的错误描述。
        detail: String,
    },
}

/// `assets/{sha256}` 的条目名（规范 §5.3 的 CAS 布局）。
#[must_use]
fn asset_entry_name(hash: &AssetHash) -> String {
    format!("{ASSETS_PREFIX}{hash}")
}

/// 把条目序列写成标准 ZIP 字节流（method 0 `stored`）。
pub fn write_container(entries: &[ContainerEntry]) -> Result<Vec<u8>, ContainerError> {
    zip::write_zip(entries)
}

/// 解析并校验 `.yeban` 容器，应用 `MUST-GATE-006` / `MUST-GATE-007` 两条防御。
pub fn read_container(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ContainerArchive, ContainerError> {
    let entries = zip::read_zip(bytes, limits)?;
    Ok(ContainerArchive { entries })
}

/// 将容器条目以流式方式写出到任意 `Write`（可压缩条目自动采用 `DEFLATE`，
/// 避免整包内存缓冲并显著减小 `.yeban` 文本/JSON 负载体积）。
pub fn write_container_compressed_to<W: std::io::Write>(
    entries: &[ContainerEntry],
    writer: &mut W,
) -> Result<usize, ContainerError> {
    zip::write_zip_deflate_to(entries, writer)
}

/// 从任意 `Read + Seek` 流式读取并校验 `.yeban` 容器（同时支持 `STORED` 与 `DEFLATE`），
/// 仅在校验 EOCD/中央目录和限额后按条读取，避免整包一次性读入内存。
pub fn read_container_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<ContainerArchive, ContainerError> {
    let entries = zip::read_zip_from_reader(reader, limits)?;
    Ok(ContainerArchive { entries })
}

/// 按 §5.3 的布局写出一个工程容器：`project.json` + `history.dag` + `assets/{sha256}`。
pub fn write_project_container(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Result<Vec<u8>, ContainerError> {
    let borrowed: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();
    write_project_container_borrowed(project, history_dag, &borrowed)
}

/// 按 §5.3 的布局写出工程容器，资产以**借用**的 `(哈希, 字节)` 切片给出。
pub fn write_project_container_borrowed(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
) -> Result<Vec<u8>, ContainerError> {
    write_project_container_with_presets_borrowed(project, history_dag, assets, &[])
}

/// `.yeban` 工程容器资产存储模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectStorageMode {
    /// 完整自包含模式：所有引用资产按 SHA-256 去重内嵌进 `assets/{sha256}`。
    #[default]
    Full,
    /// 轻量工程模式：官方工厂采样（`AssetMetadata::is_factory_asset()`）仅保留
    /// `project.json` 中的工厂相对 ID 与 SHA-256 哈希，不内嵌其原始二进制；
    /// 用户自定义/切片音频仍按 SHA-256 CAS 去重内嵌。
    Lightweight,
}

/// 按指定存储模式写出 `.yeban` 工程容器（自动完成 SHA-256 去重，轻量模式跳过工厂采样字节）。
pub fn write_project_container_with_mode(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    mode: ProjectStorageMode,
) -> Result<Vec<u8>, ContainerError> {
    let borrowed: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();
    write_project_container_borrowed_with_mode(project, history_dag, &borrowed, mode)
}

/// 按指定存储模式写出 `.yeban` 工程容器（借用资产切片版，按 SHA-256 去重）。
pub fn write_project_container_borrowed_with_mode(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    mode: ProjectStorageMode,
) -> Result<Vec<u8>, ContainerError> {
    let mut dedup: BTreeMap<&AssetHash, &[u8]> = BTreeMap::new();
    for &(hash, data) in assets {
        if mode == ProjectStorageMode::Lightweight
            && project
                .assets
                .get(hash)
                .is_some_and(crate::project::AssetMetadata::is_factory_asset)
        {
            continue;
        }
        dedup.entry(hash).or_insert(data);
    }
    let filtered: Vec<(&AssetHash, &[u8])> = dedup.into_iter().collect();
    write_project_container_with_presets_borrowed(project, history_dag, &filtered, &[])
}

/// 还原轻量工程中未内嵌的官方工厂采样：按 `factory://<pack_id>/<relative_path>`
/// 从外部解析器（例如 [`crate::sample_pak::SamplePakReader`]）按需加载，并强制校验 SHA-256。
/// 就地解析轻量工程中缺失的官方工厂采样（零拷贝已内嵌 WAV 资产，避免全量克隆 `embedded_assets`）。
pub fn resolve_lightweight_assets_in_place<F>(
    project: &YebanProjectV1,
    assets: &mut BTreeMap<AssetHash, Vec<u8>>,
    mut resolve_factory: F,
) -> Result<usize, ContainerError>
where
    F: FnMut(&str, &str) -> Result<Vec<u8>, String>,
{
    let mut loaded = 0usize;
    for (hash, meta) in &project.assets {
        if assets.contains_key(hash) {
            continue;
        }
        let Some((pack_id, rel_path)) = meta.factory_ref() else {
            continue;
        };
        let bytes = resolve_factory(pack_id, rel_path).map_err(|detail| {
            ContainerError::FactoryAssetUnavailable {
                factory_ref: format!("{pack_id}/{rel_path}"),
                detail,
            }
        })?;
        let actual = AssetHash::of_bytes(&bytes);
        if &actual != hash {
            return Err(ContainerError::AssetHashMismatch {
                declared: hash.to_string(),
                actual: actual.to_string(),
            });
        }
        assets.insert(hash.clone(), bytes);
        loaded += 1;
    }
    Ok(loaded)
}

/// 解析轻量工程的工厂采样引用，返回包含内嵌与工厂采样的完整资产表（克隆后就地解析）。
pub fn resolve_lightweight_assets<F>(
    project: &YebanProjectV1,
    embedded_assets: &BTreeMap<AssetHash, Vec<u8>>,
    resolve_factory: F,
) -> Result<BTreeMap<AssetHash, Vec<u8>>, ContainerError>
where
    F: FnMut(&str, &str) -> Result<Vec<u8>, String>,
{
    let mut resolved = embedded_assets.clone();
    resolve_lightweight_assets_in_place(project, &mut resolved, resolve_factory)?;
    Ok(resolved)
}

/// 按 §5.3 布局写出工程容器，另加内嵌用户预制（设计稿 §5）。
fn write_project_container_with_presets_borrowed(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    presets: &[(&str, &[u8])],
) -> Result<Vec<u8>, ContainerError> {
    write_project_container_with_proposals_borrowed(project, history_dag, assets, presets, None)
}

/// 按工程规模预估 JSON 序列化字节数，免 `notes-100k` 保存时 `Vec` 二十余次倍增拷贝。
fn estimated_project_json_bytes(project: &YebanProjectV1) -> usize {
    let note_count: usize = project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(std::collections::BTreeMap::len)
        .sum();
    4096usize
        .saturating_add(project.tracks.len().saturating_mul(1024))
        .saturating_add(note_count.saturating_mul(220))
}

/// 零克隆覆盖 `writer_version` 序列化 `YebanProjectV1`（与克隆改字段后 `serde_json::to_vec` 逐字节一致）。
#[derive(serde::Serialize)]
struct ProjectWithWriterVersion<'a> {
    schema_version: u32,
    min_reader_version: u32,
    writer_version: &'a str,
    id: crate::ids::EntityId,
    title: &'a str,
    author: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    license: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: &'a Option<String>,
    bpm: f64,
    tempo_map: &'a std::collections::BTreeMap<u64, f64>,
    time_signature: crate::TimeSignature,
    time_signature_map: &'a std::collections::BTreeMap<u64, crate::TimeSignature>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_signature: &'a Option<crate::KeySignature>,
    audio_config: &'a crate::project::ProjectAudioConfig,
    rng_seed: u64,
    metadata: &'a crate::project::ProjectMetadata,
    transport: &'a crate::project::TransportConfig,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    markers: &'a Vec<crate::project::PlaybackMarker>,
    sections: &'a std::collections::BTreeMap<crate::ids::EntityId, crate::project::SectionV3>,
    tracks: &'a std::collections::BTreeMap<crate::ids::EntityId, crate::project::TrackV3>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    track_order: &'a Vec<crate::ids::EntityId>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    take_groups: &'a std::collections::BTreeMap<crate::ids::EntityId, crate::project::TakeGroup>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    placement_cues:
        &'a std::collections::BTreeMap<crate::ids::EntityId, crate::project::PlacementCue>,
    master_bus_track_id: crate::ids::EntityId,
    routing_graph: &'a crate::project::RoutingGraph,
    scenes: &'a std::collections::BTreeMap<crate::ids::EntityId, crate::project::SceneV3>,
    clip_pool: &'a std::collections::BTreeMap<crate::ids::EntityId, crate::project::ClipPoolEntry>,
    assets: &'a std::collections::BTreeMap<AssetHash, crate::project::AssetMetadata>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    embedded_samples: &'a std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lyrics: &'a Vec<crate::lyrics::LyricLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    chords: &'a Vec<crate::project::ChordMarker>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mod_routes: &'a Vec<crate::project::ModRoute>,
    #[serde(flatten, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    unknown_fields: &'a std::collections::BTreeMap<String, serde_json::Value>,
}

/// 将工程以指定的 `writer_version` 序列化为 JSON 字节（预分配容量、零 `YebanProjectV1::clone`）。
pub fn serialize_project_with_writer_version(
    project: &YebanProjectV1,
    writer_version: &str,
) -> Result<Vec<u8>, ContainerError> {
    let mut json = Vec::with_capacity(estimated_project_json_bytes(project));
    if project.writer_version == writer_version {
        serde_json::to_writer(&mut json, project).map_err(|error| {
            ContainerError::ContainerSerialization {
                detail: error.to_string(),
            }
        })?;
        return Ok(json);
    }
    let YebanProjectV1 {
        schema_version,
        min_reader_version,
        writer_version: _,
        id,
        title,
        author,
        license,
        attribution,
        bpm,
        tempo_map,
        time_signature,
        time_signature_map,
        key_signature,
        audio_config,
        rng_seed,
        metadata,
        transport,
        markers,
        sections,
        tracks,
        track_order,
        take_groups,
        placement_cues,
        master_bus_track_id,
        routing_graph,
        scenes,
        clip_pool,
        assets,
        embedded_samples,
        lyrics,
        chords,
        mod_routes,
        unknown_fields,
    } = project;
    let wrapped = ProjectWithWriterVersion {
        schema_version: *schema_version,
        min_reader_version: *min_reader_version,
        writer_version,
        id: *id,
        title,
        author,
        license,
        attribution,
        bpm: *bpm,
        tempo_map,
        time_signature: *time_signature,
        time_signature_map,
        key_signature,
        audio_config,
        rng_seed: *rng_seed,
        metadata,
        transport,
        markers,
        sections,
        tracks,
        track_order,
        take_groups,
        placement_cues,
        master_bus_track_id: *master_bus_track_id,
        routing_graph,
        scenes,
        clip_pool,
        assets,
        embedded_samples,
        lyrics,
        chords,
        mod_routes,
        unknown_fields,
    };
    serde_json::to_writer(&mut json, &wrapped).map_err(|error| {
        ContainerError::ContainerSerialization {
            detail: error.to_string(),
        }
    })?;
    Ok(json)
}

/// 同 `write_project_container_with_presets_borrowed`，另加可选的未合并
pub fn write_project_container_with_proposals_borrowed(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    presets: &[(&str, &[u8])],
    proposals: Option<&[u8]>,
) -> Result<Vec<u8>, ContainerError> {
    let mut json = Vec::with_capacity(estimated_project_json_bytes(project));
    serde_json::to_writer(&mut json, project).map_err(|error| {
        ContainerError::ContainerSerialization {
            detail: error.to_string(),
        }
    })?;
    let empty_verified = std::collections::BTreeSet::new();
    write_project_container_preencoded_verified(
        &json,
        history_dag,
        assets,
        presets,
        proposals,
        &empty_verified,
    )
}

/// 已完成资产哈希核验、路径规范化与全条目 CRC-32 预计算的零拷贝容器写计划。
///
/// 相比 [`write_project_container_preencoded_verified`]，调用方可直接 [`Self::write_to`]
/// 流式落盘或流式送入哈希器，消除整份归档（数十 MB）的中间内存分配与复制，且与
/// [`Self::to_vec`] 逐字节一致。
pub struct PreparedContainer<'a> {
    zip: zip::PreparedZip<'a>,
}

impl<'a> PreparedContainer<'a> {
    /// 单遍融合并发计算全部条目 CRC-32 与未校验资产的 SHA-256，核验无误后返回写计划。
    pub fn prepare_preencoded_verified(
        project_json: &'a [u8],
        history_dag: &'a [u8],
        assets: &[(&AssetHash, &'a [u8])],
        presets: &[(&str, &'a [u8])],
        proposals: Option<&'a [u8]>,
        verified_asset_hashes: &std::collections::BTreeSet<AssetHash>,
    ) -> Result<Self, ContainerError> {
        let mut ordered: Vec<(&AssetHash, &'a [u8])> = assets.to_vec();
        ordered.sort_by(|left, right| left.0.cmp(right.0));

        let mut names: Vec<String> = Vec::with_capacity(ordered.len());
        for &(hash, _) in &ordered {
            names.push(asset_entry_name(hash));
        }

        let mut ordered_presets: Vec<(&str, &'a [u8])> = presets.to_vec();
        ordered_presets.sort_by(|left, right| left.0.cmp(right.0));
        for &(name, data) in &ordered_presets {
            validate_embedded_preset_entry(name, data)?;
        }

        let mut entries: Vec<(&str, &'a [u8], bool)> = Vec::with_capacity(
            2 + ordered.len() + ordered_presets.len() + usize::from(proposals.is_some()),
        );
        entries.push((PROJECT_JSON_NAME, project_json, false));
        entries.push((HISTORY_DAG_NAME, history_dag, false));
        if let Some(proposals) = proposals {
            entries.push((PROPOSALS_JSON_NAME, proposals, false));
        }
        let asset_offset = entries.len();
        for (index, &(hash, data)) in ordered.iter().enumerate() {
            let need_verify = !verified_asset_hashes.contains(hash);
            entries.push((names[index].as_str(), data, need_verify));
        }
        for &(name, data) in &ordered_presets {
            entries.push((name, data, false));
        }

        let (zip, shas) = zip::PreparedZip::prepare_with_sha256(&entries)?;
        for (index, &(hash, _)) in ordered.iter().enumerate() {
            if let Some(actual) = &shas[asset_offset + index]
                && actual != hash
            {
                return Err(ContainerError::AssetHashMismatch {
                    declared: hash.to_string(),
                    actual: actual.to_string(),
                });
            }
        }
        Ok(Self { zip })
    }

    /// 精确写出字节数。
    #[must_use]
    pub const fn total_len(&self) -> usize {
        self.zip.total_len()
    }

    /// 零整包内存拷贝流式写入任意 [`std::io::Write`]。
    pub fn write_to<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<usize> {
        self.zip.write_to(writer)
    }

    /// 物化为内存字节流。
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        self.zip.to_vec()
    }
}

/// 增量持久化快路径：调用方已序列化 `project_json` 与 `history_dag`，并提供本会话已通过
/// SHA-256 校验的不可变资产哈希集合 `verified_asset_hashes`；命中集合的资产免重复哈希，
/// 未命中或新增资产仍严格全量校验，写出字节与 [`write_project_container_with_proposals_borrowed`] 逐位一致。
pub fn write_project_container_preencoded_verified(
    project_json: &[u8],
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    presets: &[(&str, &[u8])],
    proposals: Option<&[u8]>,
    verified_asset_hashes: &std::collections::BTreeSet<AssetHash>,
) -> Result<Vec<u8>, ContainerError> {
    let prepared = PreparedContainer::prepare_preencoded_verified(
        project_json,
        history_dag,
        assets,
        presets,
        proposals,
        verified_asset_hashes,
    )?;
    Ok(prepared.to_vec())
}

/// 流式计算工程确定性容器（空 `history.dag` + 空资产池）的 SHA-256，免分配整份 ZIP 字节流。
pub fn project_container_sha256(project: &YebanProjectV1) -> Result<AssetHash, ContainerError> {
    use sha2::{Digest as _, Sha256};

    struct Sha256Writer(Sha256);
    impl std::io::Write for Sha256Writer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut json = Vec::with_capacity(estimated_project_json_bytes(project));
    serde_json::to_writer(&mut json, project).map_err(|error| {
        ContainerError::ContainerSerialization {
            detail: error.to_string(),
        }
    })?;
    let empty_verified = std::collections::BTreeSet::new();
    let prepared = PreparedContainer::prepare_preencoded_verified(
        &json,
        &[],
        &[],
        &[],
        None,
        &empty_verified,
    )?;
    let mut writer = Sha256Writer(Sha256::new());
    let _ = prepared.write_to(&mut writer);
    let digest = writer.0.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for &byte in &digest {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0F) as usize] as char);
    }
    Ok(AssetHash(hex))
}

/// 校验一条内嵌预制条目（名形 + 64 KiB 上限）。
fn validate_embedded_preset_entry(name: &str, data: &[u8]) -> Result<(), ContainerError> {
    let ok = name
        .strip_prefix(EMBEDDED_PRESET_PREFIX)
        .and_then(|rest| rest.strip_suffix(EMBEDDED_PRESET_SUFFIX))
        .is_some_and(|ulid| !ulid.is_empty() && !ulid.contains('/'));
    if !ok {
        return Err(ContainerError::ContainerSerialization {
            detail: format!("内嵌预制条目名非法（须为 presets/user/<ulid>.json）: {name}"),
        });
    }
    if data.len() > crate::preset::PRESET_MAX_BYTES {
        return Err(ContainerError::ContainerSerialization {
            detail: format!("内嵌预制 {name} 超过 64 KiB 上限（{} 字节）", data.len()),
        });
    }
    Ok(())
}

/// 一份工程容器的头部探针结果：只含判断「能不能读」所需的版本字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDocumentHeader {
    /// 文档 schema 版本。
    pub schema_version: u32,
    /// 读取本文档所需的最低读取器版本。
    pub min_reader_version: u32,
    /// 写入程序版本标记（语义版本字符串，仅作诊断显示）。
    pub writer_version: String,
}

/// 只读原始 `project.json` 头部字段的探针（其余字段不反序列化）。
#[derive(serde::Deserialize)]
struct ProjectHeaderProbe {
    /// 文档 schema 版本。
    schema_version: u32,
    /// 最低读取器版本。
    min_reader_version: u32,
    /// 写入程序版本标记（仅作诊断显示）。
    writer_version: String,
}

/// 轻量探测一份工程容器：完整执行 ZIP 结构 / 安全判定，但**不 materialize
pub fn read_project_document_header(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectDocumentHeader, ContainerError> {
    let project_json = zip::read_project_json_without_assets(bytes, limits)?;
    probe_project_header(&project_json)
}

/// 流式轻量探测工程容器版本头（仅将 `project.json` 读入内存，其余条目 64 KiB 流式校验 CRC-32）。
pub fn read_project_document_header_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<ProjectDocumentHeader, ContainerError> {
    let project_json = zip::read_project_json_without_assets_from_reader(reader, limits)?;
    probe_project_header(&project_json)
}

/// 只探 `project.json` 版本头并过版本门（不反序列化其余字段）：完整打开与
/// 模板预检共用同一探针，过新/过旧在全量反序列化之前响亮拒绝，过新且
/// 字段形状不兼容时也先得版本裁决而非通用 JSON 拒绝（T-FIX-2020126 F2）。
fn probe_project_header(project_json: &[u8]) -> Result<ProjectDocumentHeader, ContainerError> {
    let probe: ProjectHeaderProbe = serde_json::from_slice(project_json).map_err(|error| {
        ContainerError::InvalidProjectJson {
            detail: error.to_string(),
        }
    })?;
    if probe.schema_version < crate::project::MIN_SCHEMA_VERSION {
        return Err(ContainerError::SchemaRejected {
            detail: format!(
                "文档 schema_version={} 低于最低支持的 {}",
                probe.schema_version,
                crate::project::MIN_SCHEMA_VERSION
            ),
        });
    }
    if probe.schema_version > crate::project::READER_SCHEMA_VERSION {
        return Err(ContainerError::VersionTooNew {
            kind: VersionTooNewKind::SchemaTooNew,
            required: probe.schema_version,
            supported: crate::project::READER_SCHEMA_VERSION,
            detail: format!(
                "文档 schema_version={} 高于当前读取器支持的 {}",
                probe.schema_version,
                crate::project::READER_SCHEMA_VERSION
            ),
        });
    }
    if probe.min_reader_version > crate::project::READER_SCHEMA_VERSION {
        return Err(ContainerError::VersionTooNew {
            kind: VersionTooNewKind::ReaderTooOld,
            required: probe.min_reader_version,
            supported: crate::project::READER_SCHEMA_VERSION,
            detail: format!(
                "文档要求最低读取器版本 {}，当前读取器 {}",
                probe.min_reader_version,
                crate::project::READER_SCHEMA_VERSION
            ),
        });
    }
    Ok(ProjectDocumentHeader {
        schema_version: probe.schema_version,
        min_reader_version: probe.min_reader_version,
        writer_version: probe.writer_version,
    })
}

/// 读取一个按 §5.3 布局写出的工程容器，并校验 CAS 完整性。
pub fn read_project_container(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectArchive, ContainerError> {
    let entries = zip::read_zip_borrowed(bytes, limits, Some(ASSETS_PREFIX))?
        .into_iter()
        .map(|entry| {
            (
                entry.name,
                std::borrow::Cow::Borrowed(entry.data),
                entry.sha256,
            )
        })
        .collect();
    read_project_container_inner(entries, true)
}

/// 读取一个工程容器并校验 ZIP/CAS 与 schema 读入版本，但**跳过** `project.validate()`（用于显式迁移工具读取旧版不合法路由边）。
pub fn read_project_container_unvalidated(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectArchive, ContainerError> {
    let entries = zip::read_zip_borrowed(bytes, limits, Some(ASSETS_PREFIX))?
        .into_iter()
        .map(|entry| {
            (
                entry.name,
                std::borrow::Cow::Borrowed(entry.data),
                entry.sha256,
            )
        })
        .collect();
    read_project_container_inner(entries, false)
}

/// 流式读取工程容器（T-FIX-2020297）：条目直接读入 owned 缓冲，调用方无需
/// 先把整包文件读成一份 `Vec<u8>`，大工程打开时资产字节只驻留一份
/// （峰值从「整包 + 资产拷贝」双份降为单份）。校验口径与
/// [`read_project_container`] 一致。
pub fn read_project_container_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<ProjectArchive, ContainerError> {
    let entries = zip::read_zip_owned_from_reader(reader, limits, Some(ASSETS_PREFIX))?
        .into_iter()
        .map(|(entry, sha256)| (entry.name, std::borrow::Cow::Owned(entry.data), sha256))
        .collect();
    read_project_container_inner(entries, true)
}

/// [`read_project_container_from_reader`] 的未校验版（迁移工具用）。
pub fn read_project_container_unvalidated_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<ProjectArchive, ContainerError> {
    let entries = zip::read_zip_owned_from_reader(reader, limits, Some(ASSETS_PREFIX))?
        .into_iter()
        .map(|(entry, sha256)| (entry.name, std::borrow::Cow::Owned(entry.data), sha256))
        .collect();
    read_project_container_inner(entries, false)
}

fn read_project_container_inner(
    entries: Vec<(String, std::borrow::Cow<'_, [u8]>, Option<AssetHash>)>,
    validate: bool,
) -> Result<ProjectArchive, ContainerError> {
    let mut project_json: Option<std::borrow::Cow<'_, [u8]>> = None;
    let mut history_dag: Option<Vec<u8>> = None;
    let mut proposals: Option<Vec<u8>> = None;
    let mut assets: Vec<(AssetHash, std::borrow::Cow<'_, [u8]>, Option<AssetHash>)> = Vec::new();
    let mut embedded_presets: Vec<(String, Vec<u8>)> = Vec::new();
    let mut first_structural_err: Option<ContainerError> = None;
    for (name, data, sha256) in entries {
        if name == PROJECT_JSON_NAME {
            project_json = Some(data);
        } else if name == HISTORY_DAG_NAME {
            history_dag = Some(data.into_owned());
        } else if name == PROPOSALS_JSON_NAME {
            proposals = Some(data.into_owned());
        } else if let Some(digest) = name.strip_prefix(ASSETS_PREFIX) {
            let hash = match AssetHash::parse(digest) {
                Ok(hash) => hash,
                Err(_) => {
                    first_structural_err =
                        Some(ContainerError::InvalidAssetName { name: name.clone() });
                    break;
                }
            };
            assets.push((hash, data, sha256));
        } else if name.starts_with(EMBEDDED_PRESET_PREFIX) {
            if let Err(err) = validate_embedded_preset_entry(&name, &data) {
                first_structural_err = Some(err);
                break;
            }
            embedded_presets.push((name, data.into_owned()));
        } else {
            first_structural_err = Some(ContainerError::UnexpectedContainerEntry { name });
            break;
        }
    }
    let mut owned_assets: Vec<(AssetHash, Vec<u8>)> = Vec::with_capacity(assets.len());
    for (hash, data, sha256) in assets {
        let actual = sha256.unwrap_or_else(|| AssetHash::of_bytes(&data));
        if actual != hash {
            return Err(ContainerError::AssetHashMismatch {
                declared: hash.to_string(),
                actual: actual.to_string(),
            });
        }
        // owned 条目零拷贝接管；borrowed 条目才复制（T-FIX-2020297）。
        owned_assets.push((hash, data.into_owned()));
    }
    let assets = owned_assets;
    if let Some(err) = first_structural_err {
        return Err(err);
    }
    let project_json = project_json.ok_or(ContainerError::MissingProjectJson)?;
    // 版本门探针先行（T-FIX-2020126 F2）：过新/过旧先于全量反序列化裁决，
    // 形状不兼容的过新文件也得 VersionTooNew 升级提示，不落通用拒绝。
    probe_project_header(&project_json)?;
    let mut load_notes = Vec::new();
    let (project_res, unsorted_nodes_len) =
        crate::project::with_unsorted_routing_nodes_probe(|| {
            serde_json::from_slice::<YebanProjectV1>(&project_json)
        });
    let mut project = project_res.map_err(|error| ContainerError::InvalidProjectJson {
        detail: error.to_string(),
    })?;
    // 播放标记存储序是删除/改名/列表/跳转的确定性前提（(tick, id) 序，
    // 与 AddPlaybackMarker 维护的序一致）；文件里乱序时装载排序并响亮登记，
    // 不静默改文件（T-FIX-2019834）。
    if !project
        .markers
        .is_sorted_by_key(|marker| (marker.tick, marker.id))
    {
        let len = project.markers.len();
        project
            .markers
            .sort_by_key(|marker| (marker.tick, marker.id));
        load_notes.push(format!(
            "markers 在文件中未按 (tick, id) 排列（{len} 个标记），装载时已排序；\
             本条只改内存中的装载结果，文件未被改写"
        ));
    }
    if let Some(len) = unsorted_nodes_len {
        load_notes.push(format!(
            "routing_graph.nodes 在文件中未按字典序排列（{len} 个节点），装载时已排序；\
             本条只改内存中的装载结果，文件未被改写"
        ));
    }
    // 已知顶层扩展键（exportEnd 等合法工程配置）经 unknown_fields
    // flatten 持久化，不是未知字段，不得误报（T-FIX-2020814）。
    let unknown_top_keys: Vec<&str> = project
        .unknown_fields
        .keys()
        .map(String::as_str)
        .filter(|key| !crate::migration::KNOWN_TOP_LEVEL_EXTENSION_KEYS.contains(key))
        .collect();
    if !unknown_top_keys.is_empty() {
        load_notes.push(format!(
            "工程含 {} 个同 schema_version 未知顶层字段（{}），已原样保留，保存时不会丢失；\
             本条只改内存中的装载结果，文件未被改写",
            unknown_top_keys.len(),
            unknown_top_keys.join(", ")
        ));
    }
    // 嵌套未知字段不保留（只有顶层与 metadata flatten 保留）：装载时逐键
    // 差分响亮登记将被丢弃的嵌套键，绝不静默（T-FIX-2020126 F3）。
    match nested_unknown_field_paths(&project_json, &project) {
        Ok(report) if report.total > 0 => {
            let shown = report
                .paths
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let more = if report.total > 8 {
                format!(" 等共 {} 处", report.total)
            } else {
                String::new()
            };
            load_notes.push(format!(
                "工程含同 schema_version 未知嵌套字段（{shown}{more}），本构建不认识、不会保留，\
                 下次保存时将被丢弃（值为 null/false/0/空串/空数组/空对象等平凡默认值的键不点名）；\
                 顶层与 metadata 未知字段则原样保留。\
                 本条只改内存中的装载结果，文件未被改写"
            ));
        }
        Ok(_) => {}
        Err(detail) => load_notes.push(format!(
            "嵌套未知字段差分未能完成（{detail}），可能存在将被丢弃的嵌套未知字段未逐键点名；\
             顶层与 metadata 未知字段则原样保留。本条只改内存中的装载结果，文件未被改写"
        )),
    }
    // 孤儿 cue（指向已删摆放的死条目，旧工程删除摆放时未清理所致）：
    // 装载时响亮披露并清理，绝不静默保留；文件未被改写，下次保存落盘
    // 清理结果即回收路径（T-FIX-2020435）。
    let orphan_cues = project.orphan_placement_cue_ids();
    if !orphan_cues.is_empty() {
        let shown = orphan_cues
            .iter()
            .take(8)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let more = if orphan_cues.len() > 8 {
            format!(" 等共 {} 条", orphan_cues.len())
        } else {
            String::new()
        };
        for placement_id in &orphan_cues {
            project.placement_cues.remove(placement_id);
        }
        load_notes.push(format!(
            "工程含 {} 条孤儿 placement cue（摆放已不存在：{shown}{more}），装载时已清理；\
             本条只改内存中的装载结果，文件未被改写，下次保存时清理结果落盘",
            orphan_cues.len()
        ));
    }
    // 重复 placement cue 编号：编号是 cue 身份，但旧工程可能带同号多项；
    // 装载不拒载、不丢弃任何一条（数据原样保留待用户改号），只响亮披露
    // 重复编号分组与涉及 placementId（有界样本 + 计数）。
    let duplicate_cue_groups = project.duplicate_placement_cue_number_groups();
    if !duplicate_cue_groups.is_empty() {
        let total_placements: usize = duplicate_cue_groups
            .iter()
            .map(|group| group.placement_ids.len())
            .sum();
        let shown_groups = duplicate_cue_groups
            .iter()
            .take(8)
            .map(|group| {
                let shown_ids = group
                    .placement_ids
                    .iter()
                    .take(8)
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let more_ids = if group.placement_ids.len() > 8 {
                    format!(" 等共 {} 条", group.placement_ids.len())
                } else {
                    String::new()
                };
                format!(
                    "#{}（{} 条：{shown_ids}{more_ids}）",
                    group.number_key,
                    group.placement_ids.len()
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let more_groups = if duplicate_cue_groups.len() > 8 {
            format!(" 等共 {} 组", duplicate_cue_groups.len())
        } else {
            String::new()
        };
        load_notes.push(format!(
            "工程含 {} 个重复 placement cue 编号（共涉及 {total_placements} 条 cue：{shown_groups}{more_groups}）；\
             编号是 cue 身份、工程内应唯一，装载不拒载也不静默丢弃任何一条，数据原样保留待改号。\
             本条只改内存中的装载结果，文件未被改写",
            duplicate_cue_groups.len()
        ));
    }
    project.check_readable().map_err(|error| match error {
        ModelError::SchemaVersionTooNew { found, supported } => ContainerError::VersionTooNew {
            kind: VersionTooNewKind::SchemaTooNew,
            required: found,
            supported,
            detail: error.to_string(),
        },
        ModelError::ReaderTooOld { required, actual } => ContainerError::VersionTooNew {
            kind: VersionTooNewKind::ReaderTooOld,
            required,
            supported: actual,
            detail: error.to_string(),
        },
        other => ContainerError::SchemaRejected {
            detail: other.to_string(),
        },
    })?;
    if validate {
        project.validate().map_err(|error| match error {
            ModelError::RoutingCycle { path } => ContainerError::RoutingCycle { path },
            // 旧 Aux->Aux 边：类型化拒绝并指向 MCP 迁移入口（T-FIX-2020126 F4）。
            aux @ ModelError::RoutingEdgeKindMismatch {
                kind: crate::project::RoutingKind::TrackToBus,
                source_kind: crate::project::TrackKind::AuxReturn,
                destination_kind: crate::project::TrackKind::AuxReturn,
                ..
            } => ContainerError::AuxMigrationRequired {
                detail: format!(
                    "{aux}; migrate via MCP yeban_open_project autoMigrate (preview with migrationDryRun), then save"
                ),
            },
            other => ContainerError::SchemaRejected {
                detail: other.to_string(),
            },
        })?;
    }
    let history_dag = match history_dag {
        Some(raw) => raw,
        None => {
            load_notes.push(
                "history.dag 缺失：已按完好的 project.json 重建空提交图谱（原文件未被改写；下次保存将补写 history.dag）。"
                    .to_owned(),
            );
            Vec::new()
        }
    };
    Ok(ProjectArchive {
        project,
        history_dag,
        proposals,
        assets,
        embedded_presets,
        load_notes,
    })
}

/// 逐键差分找出装载后不会保留的嵌套未知字段路径（T-FIX-2020126 F3）：
/// 原始 JSON 与装载工程重序列化逐层比对键集，顶层与 `metadata` 的
/// flatten 保留键天然在重序列化中出现、不误报；值为 null/false/0/空串/
/// 空数组/空对象的键多为显式写出的默认值（`skip_serializing_if` 省略），
/// 点名路径上限 64 处防病态文件撑爆装载说明，但总数照实全数；
/// 差分本身失败响亮返回原因，绝不静默返空装作无未知字段。
struct NestedUnknownReport {
    paths: Vec<String>,
    total: usize,
}

struct SliceCompareWriter<'a> {
    expected: &'a [u8],
    pos: usize,
    matched: bool,
}

impl<'a> SliceCompareWriter<'a> {
    fn new(expected: &'a [u8]) -> Self {
        Self {
            expected,
            pos: 0,
            matched: true,
        }
    }

    fn is_exact_match(&self) -> bool {
        self.matched && self.pos == self.expected.len()
    }
}

impl std::io::Write for SliceCompareWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let end = self.pos.saturating_add(buf.len());
        if !self.matched || end > self.expected.len() || &self.expected[self.pos..end] != buf {
            self.matched = false;
            return Err(std::io::Error::other("mismatch"));
        }
        self.pos = end;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn nested_unknown_field_paths(
    project_json: &[u8],
    project: &YebanProjectV1,
) -> Result<NestedUnknownReport, String> {
    // 零分配快路径：由本版 Yeban 写出的紧凑 JSON 与 `serde_json::to_writer(project)` 逐字节一致，
    // 若流式比对全相等则数学上必无任何未知嵌套字段，省去双份 `serde_json::Value` DOM 构造。
    let mut cmp = SliceCompareWriter::new(project_json);
    if serde_json::to_writer(&mut cmp, project).is_ok() && cmp.is_exact_match() {
        return Ok(NestedUnknownReport {
            paths: Vec::new(),
            total: 0,
        });
    }
    let original = serde_json::from_slice::<serde_json::Value>(project_json)
        .map_err(|error| format!("failed to parse raw project.json: {error}"))?;
    let reserialized = serde_json::to_value(project)
        .map_err(|error| format!("failed to reserialize loaded project: {error}"))?;
    fn trivial(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Null => true,
            serde_json::Value::Bool(flag) => !flag,
            serde_json::Value::Number(number) => number.as_f64() == Some(0.0),
            serde_json::Value::String(text) => text.is_empty(),
            serde_json::Value::Array(items) => items.is_empty(),
            serde_json::Value::Object(map) => map.is_empty(),
        }
    }
    fn walk(
        original: &serde_json::Value,
        reserialized: &serde_json::Value,
        path: &mut String,
        out: &mut Vec<String>,
        total: &mut usize,
    ) {
        match (original, reserialized) {
            (serde_json::Value::Object(orig), serde_json::Value::Object(reser)) => {
                // 直接位于 `tracks.<id>` 下时，`inputChannels` 是 `input_channels`
                // 的 serde 别名：装载后规范化为下划线名，不应被差分误判成未知字段。
                let in_track_object = path.starts_with("tracks.")
                    && path.bytes().filter(|byte| *byte == b'.').count() == 1
                    && !path.contains('[');
                for (key, value) in orig {
                    let reser_key = if in_track_object && key == "inputChannels" {
                        "input_channels"
                    } else {
                        key.as_str()
                    };
                    let mark = path.len();
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(key);
                    match reser.get(reser_key) {
                        Some(reser_value) => walk(value, reser_value, path, out, total),
                        None if !trivial(value) => {
                            *total += 1;
                            if out.len() < 64 {
                                out.push(path.clone());
                            }
                        }
                        None => {}
                    }
                    path.truncate(mark);
                }
            }
            (serde_json::Value::Array(orig), serde_json::Value::Array(reser)) => {
                for (index, (value, reser_value)) in orig.iter().zip(reser.iter()).enumerate() {
                    let mark = path.len();
                    path.push_str(&format!("[{index}]"));
                    walk(value, reser_value, path, out, total);
                    path.truncate(mark);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut total = 0;
    walk(
        &original,
        &reserialized,
        &mut String::new(),
        &mut out,
        &mut total,
    );
    Ok(NestedUnknownReport { paths: out, total })
}

#[cfg(test)]
mod header_schema_lower_bound_tests {
    #[test]
    fn header_probe_shares_the_min_schema_version_bound() {
        let source = include_str!("mod.rs");
        assert!(
            source.contains("crate::project::MIN_SCHEMA_VERSION"),
            "头部探针必须引用与 check_readable 相同的下界常量"
        );
    }
}

#[cfg(test)]
mod write_limit_tests {
    use super::{
        ContainerError, ContainerLimits, DEFAULT_MAX_ENTRIES, DEFAULT_MAX_ENTRY_BYTES,
        DEFAULT_MAX_TOTAL_BYTES, check_container_limits,
    };

    #[test]
    fn write_side_rejects_more_entries_than_reader_accepts() {
        let limits = ContainerLimits::default();
        let count = limits.max_entries + 1;
        let err = check_container_limits(count, std::iter::repeat_n(1_u64, count), &limits)
            .expect_err("超条目数必须在写侧被拒");
        match err {
            ContainerError::TooManyEntries { found, max } => {
                assert_eq!(found, DEFAULT_MAX_ENTRIES + 1);
                assert_eq!(max, DEFAULT_MAX_ENTRIES, "上限必须等于读侧同一常量");
            }
            other => panic!("必须是 TooManyEntries，实际 {other:?}"),
        }
    }

    #[test]
    fn write_side_rejects_single_entry_over_reader_limit_without_allocating() {
        let limits = ContainerLimits::default();
        let declared = limits.max_entry_bytes + 1;
        let err = check_container_limits(1, [declared], &limits).expect_err("超单条体积必须被拒");
        match err {
            ContainerError::EntryTooLarge { declared: got, max } => {
                assert_eq!(got, DEFAULT_MAX_ENTRY_BYTES + 1);
                assert_eq!(max, DEFAULT_MAX_ENTRY_BYTES);
            }
            other => panic!("必须是 EntryTooLarge，实际 {other:?}"),
        }
    }

    #[test]
    fn write_side_rejects_total_over_reader_limit() {
        let limits = ContainerLimits::default();
        // 每条都低于单条上限（2 GiB），5 条合计越过总量上限（8 GiB）。
        let per_entry = (limits.max_total_bytes / 5) + 1;
        assert!(per_entry < limits.max_entry_bytes, "夹具必须只咬总量这一道");
        let err = check_container_limits(5, std::iter::repeat_n(per_entry, 5), &limits)
            .expect_err("超解压总量必须被拒");
        match err {
            ContainerError::ArchiveTooLarge { actual, max } => {
                assert_eq!(actual, per_entry * 5);
                assert_eq!(max, DEFAULT_MAX_TOTAL_BYTES);
            }
            other => panic!("必须是 ArchiveTooLarge，实际 {other:?}"),
        }
    }

    #[test]
    fn write_side_accepts_exactly_at_the_limits() {
        let limits = ContainerLimits::default();
        assert!(
            check_container_limits(
                limits.max_entries,
                std::iter::repeat_n(0_u64, limits.max_entries),
                &limits
            )
            .is_ok(),
            "恰在条目数上限的容器必须允许保存"
        );
        assert!(
            check_container_limits(1, [limits.max_entry_bytes], &limits).is_ok(),
            "恰在单条上限的条目必须允许保存"
        );
        // 单条上限 2 GB < 总量上限 8 GB，用 5 条各 1.6 GB 恰好顶到总量上限。
        let exact_total = limits.max_total_bytes / 5;
        assert!(exact_total < limits.max_entry_bytes);
        assert!(
            check_container_limits(5, std::iter::repeat_n(exact_total, 5), &limits).is_ok(),
            "恰在总量上限的容器必须允许保存"
        );
    }
}
