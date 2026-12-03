//! `.yeban` 归档容器（规范 §5.3 / `ARCH-SEC-003`）—— 标准 ZIP 子集 + 两条 MUST 防御。
//!
//! # 规范来源
//!
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.3 `[ARCH-SEC-003]`：标准 ZIP 容器
//!   存储 `project.json`（`BTreeMap` 保证键序确定）、`history.dag`（版本提交树）、
//!   `assets/{sha256}`（CAS 资产池）；Zip-Slip 防御 (MUST)；解压炸弹防御 (MUST)。
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `[MUST-GATE-006]` / `[MUST-GATE-007]`。
//! - `docs/DEV_WORKFLOW.md` §3（需求 ID 闭环）与 `AGENTS.md` §2 红线 2/4/8。
//!
//! # 设计裁决（由集成者裁定，本模块照此执行）
//!
//! **不引入 `zip` / `flate2` 依赖。** 手写最小 ZIP 读写：
//!
//! - **只写 `stored`（method 0，不压缩）** 条目，但产出的是**标准 ZIP**
//!   （`unzip -l` / `unzip -p` 能读、能解出正确字节）。资产池里是已压缩的音频
//!   （FLAC/WAV），deflate 收益很小；换来的是 `yeban-model` **不新增任何第三方依赖**，
//!   于是本线的全部判据（含对抗性归档）都能在本机
//!   `bash scripts/gates/run-gates.sh crate yeban-model` 真跑，而不必等 CI。
//! - **读**到 `deflate`(method 8) 或任何其它压缩法一律 [`ContainerError::UnsupportedCompression`]，
//!   绝不静默跳过、也绝不猜测内容。
//!
//! # 两条 MUST 防御的落点
//!
//! | 门禁 | 实现 | 判据 |
//! | :--- | :--- | :--- |
//! | `MUST-GATE-006` Zip-Slip | [`normalize_entry_name`]：拒绝 `..` 段、绝对路径/盘符、`\`、`:`、NUL 与控制字符、空段、尾随点/空格、Windows 设备名、目录条目、符号链接条目；大小写折叠重名 | `tests/container_adversarial.rs` §Zip-Slip |
//! | `MUST-GATE-007` 解压炸弹 | [`ContainerLimits`] 四道上限（单条声明值、单条**实际**字节数、全归档实际字节数、整体膨胀比率）+ 条目数上限 | `tests/container_adversarial.rs` §炸弹 |
//!
//! **"实际写入量"是防谎报声明的关键**：限制判定既看 ZIP 里**声明**的 `uncompressed_size`
//! （fail-fast），也看读取器**真的materialize**的字节数（兜底）。谎报 `uncompressed = 1`
//! 的 2 MiB 条目会在"实际字节数"这一道被拦下（[`ContainerError::EntryActualTooLarge`]）。
//!
//! # 与 `[ARCH-SEC-004]` 的关系（本模块**不**做的事）
//!
//! `ARCH-SEC-004`（原子落盘：`.yeban.tmp-{ulid}` + `fsync` + 原子重命名）已由
//! `crates/yeban-mcp/src/domain/store.rs` 实现，属于 **I/O 层**责任。本模块是**纯字节层**：
//! 输入 `&[u8]`、输出 `Vec<u8>`，不碰文件系统、不碰 `unsafe`、不做权限判定。
//! 两者拼起来才是完整的"安全保存 + 安全加载"：本模块保证**字节流本身**不可越界，
//! `store.rs` 保证**落盘那一刻**不可撕裂。

mod crc32;
mod path;
mod zip;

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
/// 未合并提案段在容器内的固定条目名（T-FIX-43 扩展 §5.3 布局）。
///
/// 与 `history.dag` 同一条口径：本层只搬运**原始字节**，不解读内容 ——
/// 提案记录的模式（字段、版本、只存未合并者）由 `yeban-mcp` 的提案领域层
/// 拥有。条目**可选**：没有未合并提案的工程不写它，旧工程（无此条目）
/// 读出为 `None`，按空提案集处理。
pub const PROPOSALS_JSON_NAME: &str = "proposals.json";
/// CAS 资产池在容器内的固定目录前缀（规范 §5.3 的 `assets/{sha256}`）。
pub const ASSETS_DIR: &str = "assets";
/// `assets/` 前缀（含分隔符），拼接与剥离都用它，避免两处字面量漂移。
const ASSETS_PREFIX: &str = "assets/";

/// 内嵌用户预制条目的前缀（设计稿 §5：`presets/user/<id>.json`）。
pub const EMBEDDED_PRESET_PREFIX: &str = "presets/user/";
/// 内嵌用户预制条目的后缀。
pub const EMBEDDED_PRESET_SUFFIX: &str = ".json";

/// 单条目解压后体积上限的默认值：2 GB。
///
/// 规范原文是"≤ 2 GB"。这里取**十进制 2×10⁹**而不是 2 GiB（2×2³⁰）：后者比 2 GB 宽 7.4%，
/// 会在"GB 到底怎么算"的争议里站到放宽的一侧。安全上限一律往**紧**的一侧取。
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 2_000_000_000;

/// 全归档解压后总体积上限的默认值：8 GB。
///
/// 规范只钉住单条目与比率，这是本实现**额外**加的一道（防"每条都合法、合起来耗尽内存"）。
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 8_000_000_000;

/// 整体压缩膨胀比率的默认上限：`100:1`（规范 §5.3 原文）。
pub const DEFAULT_MAX_RATIO: u64 = 100;

/// 条目数上限的默认值。
///
/// ZIP32 的结构上限是 65534（`0xFFFF` 是 ZIP64 哨兵），但真实 `.yeban` 工程的条目数
/// 是"2 + 资产数"。4096 足够大，又能拦住"用海量条目做元数据放大"。
pub const DEFAULT_MAX_ENTRIES: usize = 4096;

/// `MUST-GATE-007` 的四道可注入上限（外加条目数）。
///
/// **阈值必须可注入**：判据要在几十字节的数据上触发上限，不可能真去造一个 2 GB 的归档。
/// 生产调用点用 [`ContainerLimits::default`]，判据用结构体字面量把上限压到极小的值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerLimits {
    /// 单条目解压后体积上限（字节）。规范要求 ≤ 2 GB，默认 [`DEFAULT_MAX_ENTRY_BYTES`]。
    pub max_entry_bytes: u64,
    /// 全归档解压后总体积上限（字节），默认 [`DEFAULT_MAX_TOTAL_BYTES`]。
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
    ///
    /// 这里**不**做路径校验：校验发生在 [`write_container`] / [`read_container`]，
    /// 因为构造一个"待校验的原始条目"是合法的中间状态（对抗性判据正是这么造恶意归档的）。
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

    /// 取出全部条目。
    #[must_use]
    pub fn into_entries(self) -> Vec<ContainerEntry> {
        self.entries
    }
}

/// 读工程容器时的结构化结果。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectArchive {
    /// `project.json` 反序列化出的工程文档。
    pub project: YebanProjectV1,
    /// `history.dag` 的原始字节（本层**不**解读：编解码口径见
    /// [`crate::commit::encode_history_dag`] / [`crate::commit::decode_history_dag`]）。
    pub history_dag: Vec<u8>,
    /// `proposals.json` 的原始字节（本层**不**解读：编解码口径由 `yeban-mcp`
    /// 的提案领域层拥有，见 [`PROPOSALS_JSON_NAME`]）。
    ///
    /// `None` = 容器里没有提案段（旧工程，或保存时没有未合并提案）⇒
    /// 调用方按**空提案集**处理，⛔ 不报错。
    pub proposals: Option<Vec<u8>>,
    /// `assets/{sha256}` 资产池，按哈希升序（= 容器内顺序 = `BTreeMap` 顺序）。
    pub assets: Vec<(AssetHash, Vec<u8>)>,
    /// 内嵌的用户预制（`presets/user/<ulid>.json`，一律 stored；设计稿 §5）。
    ///
    /// 系统预制凭标识引用，不进包；只有**用户**预制缺省物化进包。条目按名升序。
    pub embedded_presets: Vec<(String, Vec<u8>)>,
    /// ⭐ **装载留痕**：本次装载由装载层施加的规范化记录（人话，每条一项）。
    ///
    /// 空 ⇒ 装载没有改动任何东西。现有两项：① `routing_graph.nodes` 在文件
    /// 里未按字典序排列、装载时已排序（[MODEL-AST-003] 的装载强制，见
    /// `RoutingGraph::sort_nodes`）；② 文件含同 `schema_version` 的未知顶层字段
    /// （ISS-MX332OKV-A70CC3），已由 `#[serde(flatten)]` 原样收进
    /// `project.unknown_fields` 并会在保存时回写。「默认不能静默」：装载层修了什么，
    /// 调用方（打开工程的界面／CLI／MCP）必须能从装载结果里看见，
    /// ⛔ 不许静默改序后装作文件本来就这样。手工构造的新归档（保存
    /// 路径）恒为空。
    pub load_notes: Vec<String>,
}

/// `ContainerError::VersionTooNew` 是哪一档版本原因。
///
/// 两档的 `required` / `supported` 数字形状相同（都是"文档要求 vs 本构建支持"），
/// 只看数字分不出来；`kind` 是 UI 分流建议的唯一类型化依据（T-FIX-2002210），
/// ⛔ 不靠匹配 `detail` 里的中英文错误串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionTooNewKind {
    /// 文档 `schema_version` 高于本读取器支持的上限：文件由更新版本的 Yeban 写入。
    SchemaTooNew,
    /// 文档 `min_reader_version` 高于本读取器版本：本读取器太旧。
    ReaderTooOld,
}

/// `.yeban` 容器层的错误类型。
///
/// 全部变体都**只**描述"为什么拒绝"，不带任何平台相关细节：同一条恶意归档在三个平台上
/// 必须得到同一个错误码（这是判据能跨机复现的前提）。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ContainerError {
    // ------------------------------------------------------------------
    // MUST-GATE-006：路径安全
    // ------------------------------------------------------------------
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
    ///
    /// NFC/NFD 等价码位与 Windows 上标数字别名（`COM¹` ≡ `COM1`）在 APFS/NTFS 上会
    /// 折叠成同一个文件；判定等价需要完整 Unicode 归一化表，本 crate 零依赖 ⇒
    /// 直接拒绝一切非 ASCII 名字（`.yeban` 的条目形状全是 ASCII，见 `normalize_entry_name`）。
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

    // ------------------------------------------------------------------
    // MUST-GATE-007：解压炸弹
    // ------------------------------------------------------------------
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
    ///
    /// 这里的两个数字是**实际读入字节 / 归档总字节**：声明值可被伪造，实际读入量不能。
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
    /// （同一份字节会被重复 materialize，或一个条目的数据覆盖另一个条目的头部）。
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

    // ------------------------------------------------------------------
    // 结构畸形
    // ------------------------------------------------------------------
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
    ///
    /// ZIP 的历史攻击面：不同解包器"以谁为准"不同 ⇒ 同一归档读出不同文件。
    /// 本实现的裁决是**两处都必须一致**，不一致即拒绝。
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

    // ------------------------------------------------------------------
    // 容器内容布局（§5.3 的三种条目）
    // ------------------------------------------------------------------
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
    ///
    /// 拒绝而不是"尽量读"：比本版本新的文档里可能有本版本**不认识**的字段，
    /// 读进来再存一次就会把用户的编辑悄悄丢掉；反序列化成功但 `validate()`
    /// 失败的文档（非法 BPM、拍号、路由环、悬空引用）同样不能进入运行态。
    /// GUI 与 TUI 共用本入口 ⇒ 两侧拿到**同一条**响亮失败（T-FIX-86② / T-FIX-1013）。
    #[error("`project.json` failed schema validation: {detail}")]
    SchemaRejected {
        /// `ModelError` 的原文。
        detail: String,
    },
    /// 工程由**更新版本**的 Yeban 写入：文档要求 `required`，本构建只支持到
    /// `supported`。这是 [`Self::SchemaRejected`] 里**可操作**的一档 ——
    /// 用户该做的是升级程序，而不是把文件当成坏文件（T-FIX-2002212）。
    ///
    /// 单独成变体而不是继续塞进 `SchemaRejected`：上层要能**按类型**给出
    /// "请升级 Yeban / 下载更新 / 文件未被修改" 的提示，而不是靠匹配英文串。
    /// 两档版本原因（T-FIX-2002210）共用这个变体，但 `kind` 必须不同 ——
    /// 只看 `required` / `supported` 两侧数字分不出来，UI 只能靠 `kind` 分流建议。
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
    /// 供上层映射到契约错误码 `ROUTING_CYCLE_DETECTED`。
    #[error("routing cycle detected: {}", crate::error::format_cycle_path(path))]
    RoutingCycle {
        /// 闭合环路径（首尾为同一节点）。
        path: Vec<EntityId>,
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
    /// 序列化工程文档失败。
    #[error("failed to serialize the project document: {detail}")]
    ContainerSerialization {
        /// `serde_json` 的错误描述。
        detail: String,
    },
}

/// `assets/{sha256}` 的条目名（规范 §5.3 的 CAS 布局）。
#[must_use]
pub fn asset_entry_name(hash: &AssetHash) -> String {
    format!("{ASSETS_PREFIX}{hash}")
}

/// 把条目序列写成标准 ZIP 字节流（method 0 `stored`）。
///
/// # 与任务书的签名差异（有意为之）
///
/// 任务书建议 `write_container(entries) -> Vec<u8>`。这里多一个 `Result`：写入口
/// **同样**做路径与重复名校验，否则我们能写出自己读不回来的容器
/// （"写得出、读不回"就是最坏的一种失配，必须让它变成编译期可见的 `Result`）。
///
/// # 顺序与确定性
///
/// 条目**按调用方给的顺序**写出，两级时间戳常量化为 `DOS_TIME` ⇒ 同一份输入两次写出
/// 逐字节相同（`ARCH-DET-001`，由公共断言 `assert_round_trip` 钉住，它被 4 条判据调用：
/// `empty_container_round_trips` / `single_entry_round_trips` / `multi_entry_round_trips` /
/// `megabyte_payload_round_trips_byte_exact`）。
/// **输入顺序本身是输入的一部分**：同一个逻辑内容换一个条目顺序会得到不同的归档字节。
/// 需要"顺序无关"请用 [`write_project_container`]（按资产哈希升序排）或
/// [`write_project_container_borrowed`]（同样按哈希升序排，判据
/// `project_container_is_independent_of_btreemap_insertion_order` 与
/// `borrowed_asset_writer_is_independent_of_input_slice_order` 钉住）。
///
/// # Errors
///
/// 条目名不安全（见 [`normalize_entry_name`]）、大小写折叠后重名、条目数或体积超出 ZIP32 上限。
pub fn write_container(entries: &[ContainerEntry]) -> Result<Vec<u8>, ContainerError> {
    zip::write_zip(entries)
}

/// 解析并校验 `.yeban` 容器，应用 `MUST-GATE-006` / `MUST-GATE-007` 两条防御。
///
/// 判定顺序（**顺序本身是契约的一部分**，判据断言精确错误码）见 `src/container/zip.rs`
/// 中 `read_zip` 的文档注释（私有模块，不经 rustdoc 暴露）。
///
/// # Errors
///
/// 路径穿越、解压炸弹、结构畸形、CRC 不匹配等任一命中时返回对应的 [`ContainerError`]。
pub fn read_container(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ContainerArchive, ContainerError> {
    let entries = zip::read_zip(bytes, limits)?;
    Ok(ContainerArchive { entries })
}

/// 按 §5.3 的布局写出一个工程容器：`project.json` + `history.dag` + `assets/{sha256}`。
///
/// 资产以调用方给的 `BTreeMap` 顺序写出（**键序确定**，[`crate::project::YebanProjectV1`]
/// 的 `assets` 索引也是 `BTreeMap`）⇒ 同一工程内容两次写出的字节完全相同
/// （`ARCH-DET-001`，由判据 `project_container_is_independent_of_btreemap_insertion_order` 钉住）。
///
/// 本函数是 [`write_project_container_borrowed`] 的适配层：它只借用 `BTreeMap` 里的
/// 资产字节 ⇒ 写出路径**不再为任何一条资产复制一份 `Vec<u8>`**。
///
/// # Errors
///
/// - 工程文档序列化失败（[`ContainerError::ContainerSerialization`]）；
/// - 资产字节的 SHA-256 与其 CAS 键不符（[`ContainerError::AssetHashMismatch`]）；
/// - 以及 [`write_container`] 的全部错误。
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
///
/// 存在的理由（`docs/ledger/app-cli-notes.md` §8 needs-2）：调用方通常已经持有
/// `Vec<(AssetHash, Vec<u8>)>`（[`ProjectArchive::assets`] 就是这个形状）。把它重建成
/// [`write_project_container`] 要的 `BTreeMap` 会对**每一条资产**多复制一份字节；
/// 本入口不要求所有权 ⇒ 除最终归档缓冲本身之外，写出路径不再复制资产内容。
///
/// 顺序：资产按哈希**升序**写出（与 `BTreeMap` 的迭代顺序一致）⇒
/// **输入切片本身的顺序不影响归档字节**（`ARCH-DET-001`）。
///
/// # Errors
///
/// - 工程文档序列化失败（[`ContainerError::ContainerSerialization`]）；
/// - 资产字节的 SHA-256 与其 CAS 键不符（[`ContainerError::AssetHashMismatch`]）；
/// - 两个资产的哈希相同（[`ContainerError::DuplicateEntryName`] —— 同名条目由
///   [`write_container`] 拒绝，与 `BTreeMap` 形态"键不可能重复"的语义对齐）；
/// - 以及 [`write_container`] 的全部错误。
pub fn write_project_container_borrowed(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
) -> Result<Vec<u8>, ContainerError> {
    write_project_container_with_presets_borrowed(project, history_dag, assets, &[])
}

/// 按 §5.3 布局写出工程容器，另加内嵌用户预制（设计稿 §5）。
///
/// 预制条目按名**升序**写出（与资产按哈希升序同一确定性口径）；每条须是
/// `presets/user/<ulid>.json` 且不超过 64 KiB（[`crate::preset::PRESET_MAX_BYTES`]），
/// 否则 [`ContainerError::ContainerSerialization`]。写出只用 `stored`
/// （[`zip::write_zip_borrowed`] 本来就只写 method 0），`deflate` 条目
/// 在读侧会被拒绝。
///
/// # Errors
///
/// 同 [`write_project_container_borrowed`]，外加预制条目名非法或超限。
pub fn write_project_container_with_presets_borrowed(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    presets: &[(&str, &[u8])],
) -> Result<Vec<u8>, ContainerError> {
    write_project_container_with_proposals_borrowed(project, history_dag, assets, presets, None)
}

/// 同 [`write_project_container_with_presets_borrowed`]，另加可选的未合并
/// 提案段（[`PROPOSALS_JSON_NAME`]，T-FIX-43）。
///
/// `proposals = None` 时不写提案条目，产出字节与
/// [`write_project_container_with_presets_borrowed`] **逐字节相同**（没有
/// 未合并提案的工程不因本扩展而改变落盘形态）。`Some` 时条目紧随
/// `history.dag` 写出，位置固定 ⇒ 同一内容两次写出字节完全相同
/// （`ARCH-DET-001`）。提案段的内容口径由调用方（`yeban-mcp`）拥有，
/// 本层只按原始字节搬运，不解读、不校验其内部结构（与 `history_dag`
/// 同一条口径）；体积上限由读侧的 [`ContainerLimits`] 统一把守。
///
/// # Errors
///
/// 同 [`write_project_container_with_presets_borrowed`]。
pub fn write_project_container_with_proposals_borrowed(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    presets: &[(&str, &[u8])],
    proposals: Option<&[u8]>,
) -> Result<Vec<u8>, ContainerError> {
    let json =
        serde_json::to_vec(project).map_err(|error| ContainerError::ContainerSerialization {
            detail: error.to_string(),
        })?;

    // 按哈希升序（= `BTreeMap` 键序 = 归档确定性）。排序只搬运引用，不碰资产字节。
    let mut ordered: Vec<(&AssetHash, &[u8])> = assets.to_vec();
    ordered.sort_by(|left, right| left.0.cmp(right.0));

    let mut names: Vec<String> = Vec::with_capacity(ordered.len());
    for &(hash, data) in &ordered {
        let actual = AssetHash::of_bytes(data);
        if &actual != hash {
            return Err(ContainerError::AssetHashMismatch {
                declared: hash.to_string(),
                actual: actual.to_string(),
            });
        }
        names.push(asset_entry_name(hash));
    }

    let mut entries: Vec<(&str, &[u8])> =
        Vec::with_capacity(2 + ordered.len() + presets.len() + usize::from(proposals.is_some()));
    entries.push((PROJECT_JSON_NAME, json.as_slice()));
    entries.push((HISTORY_DAG_NAME, history_dag));
    if let Some(proposals) = proposals {
        entries.push((PROPOSALS_JSON_NAME, proposals));
    }
    for (index, &(_, data)) in ordered.iter().enumerate() {
        entries.push((names[index].as_str(), data));
    }
    let mut ordered_presets: Vec<(&str, &[u8])> = presets.to_vec();
    ordered_presets.sort_by(|left, right| left.0.cmp(right.0));
    for (name, data) in ordered_presets {
        validate_embedded_preset_entry(name, data)?;
        entries.push((name, data));
    }
    zip::write_zip_borrowed(&entries)
}

/// 校验一条内嵌预制条目（名形 + 64 KiB 上限）。
///
/// # Errors
///
/// 名不是 `presets/user/<ulid>.json` 或字节超限 → `ContainerSerialization`。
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

/// 装载留痕探针：只读原始 `project.json` 里的 `routing_graph.nodes`
/// 原始顺序（其余字段由 serde 跳过，不构造完整文档）。
///
/// 存在的理由见 [`read_project_container`] 的留痕段：`RoutingGraph`
/// 的反序列化会排序，解析后无从分辨文件原本是否有序，只能在解析
/// **之前**对原始字节探一次。
#[derive(serde::Deserialize)]
struct RoutingNodesProbe {
    /// 路由图（只取 `nodes`）。
    routing_graph: RoutingNodesOnly,
}

/// [`RoutingNodesProbe`] 的内层（只取 `nodes`）。
#[derive(serde::Deserialize)]
struct RoutingNodesOnly {
    /// 文件里的原始节点顺序。
    nodes: Vec<crate::ids::EntityId>,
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
    /// ⚠ ISS-MX332SYU-BE27DE：与 [`crate::project::YebanProjectV1`] 同口径
    /// **必填** —— 探针宽容会让模板预检通过、真正打开却失败。
    writer_version: String,
}

/// 轻量探测一份工程容器：完整执行 ZIP 结构 / 安全判定，但**不 materialize
/// 任何资产字节**，只读出 `project.json` 的版本头。
///
/// 这是 T-FIX-296 给模板清单用的预检入口：选择器只需要知道「这份 `.yeban`
/// 是不是当前读取器能打开的工程容器」，不需要把整包资产解码进内存（整包
/// 解码的性能问题属于 T-FIX-290）。判定口径与 [`read_project_container`]
/// 的版本门一致：`schema_version` 或 `min_reader_version` 高于
/// [`crate::project::READER_SCHEMA_VERSION`] ⇒ [`ContainerError::VersionTooNew`]。
///
/// # Errors
///
/// ZIP 结构 / 安全判定（路径穿越、压缩法、加密、ZIP64、CRC、条目重叠等）
/// 与 [`read_project_container`] 同源；另加 `project.json` / `history.dag`
/// 缺失、`project.json` 不是合法 JSON、版本过新。
pub fn read_project_document_header(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectDocumentHeader, ContainerError> {
    let project_json = zip::read_project_json_without_assets(bytes, limits)?;
    let probe: ProjectHeaderProbe = serde_json::from_slice(&project_json).map_err(|error| {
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
///
/// 装载规范化（`routing_graph.nodes` 排序，[MODEL-AST-003]）若改动了
/// 文件里的顺序，会逐项记进返回值的 [`ProjectArchive::load_notes`]，
/// ⛔ 不静默改序。同 `schema_version` 的未知顶层字段（原被静默丢弃、
/// 再次保存即永久丢失，ISS-MX332OKV-A70CC3）现在原样收进
/// `project.unknown_fields` 并在保存时回写，数量与键名同样记进 `load_notes`。
///
/// # Errors
///
/// - 缺少 `project.json` / `history.dag`（[`ContainerError::MissingProjectJson`] /
///   [`ContainerError::MissingHistoryDag`]）；
/// - 出现 §5.3 未定义的条目（[`ContainerError::UnexpectedContainerEntry`]）；
/// - 资产名不是规范 SHA-256（[`ContainerError::InvalidAssetName`]）或内容哈希不符
///   （[`ContainerError::AssetHashMismatch`]）；
/// - `project.json` 反序列化失败（[`ContainerError::InvalidProjectJson`]）；
/// - 工程由更新版本写入，本读取器版本门拒绝（[`ContainerError::VersionTooNew`]）；
/// - `project.json` 通过反序列化但违反模型不变量（非法 BPM、拍号、路由环、
///   悬空引用等，[`ContainerError::SchemaRejected`]）；
/// - 内嵌预制条目名非法或超过 64 KiB（[`ContainerError::ContainerSerialization`]）；
/// - 以及 [`read_container`] 的全部错误（两条 MUST 防御先于内容解读生效）。
pub fn read_project_container(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectArchive, ContainerError> {
    let archive = read_container(bytes, limits)?;
    let mut project_json: Option<Vec<u8>> = None;
    let mut history_dag: Option<Vec<u8>> = None;
    let mut proposals: Option<Vec<u8>> = None;
    let mut assets: Vec<(AssetHash, Vec<u8>)> = Vec::new();
    let mut embedded_presets: Vec<(String, Vec<u8>)> = Vec::new();
    // ⭐ 按值消费归档、逐条**移动**条目字节进结果（T-FIX-44）：旧实现借用
    //    迭代 + 逐条 `clone()`，装载期间归档与结果同时持有全部资产字节，
    //    峰值内存约为载荷的 2 倍（音频资产是载荷主体）。`into_entries`
    //    之后每份字节只有一个所有者；公开 API 与错误语义不变 —— 校验
    //    （资产哈希、预制条目）仍在移动前对同一份字节完成。
    for entry in archive.into_entries() {
        if entry.name == PROJECT_JSON_NAME {
            project_json = Some(entry.data);
        } else if entry.name == HISTORY_DAG_NAME {
            history_dag = Some(entry.data);
        } else if entry.name == PROPOSALS_JSON_NAME {
            // 可选段：原样搬运，本层不解读（见 `ProjectArchive::proposals`）。
            proposals = Some(entry.data);
        } else if let Some(digest) = entry.name.strip_prefix(ASSETS_PREFIX) {
            let hash = AssetHash::parse(digest).map_err(|_| ContainerError::InvalidAssetName {
                name: entry.name.clone(),
            })?;
            let actual = AssetHash::of_bytes(&entry.data);
            if actual != hash {
                return Err(ContainerError::AssetHashMismatch {
                    declared: hash.to_string(),
                    actual: actual.to_string(),
                });
            }
            assets.push((hash, entry.data));
        } else if entry.name.starts_with(EMBEDDED_PRESET_PREFIX) {
            validate_embedded_preset_entry(&entry.name, &entry.data)?;
            embedded_presets.push((entry.name, entry.data));
        } else {
            return Err(ContainerError::UnexpectedContainerEntry { name: entry.name });
        }
    }
    let project_json = project_json.ok_or(ContainerError::MissingProjectJson)?;
    // ⭐ 装载留痕（「默认不能静默」）：`RoutingGraph` 的反序列化会把
    //    `nodes` 排序（装载强制 [MODEL-AST-003]），但排序发生在解析
    //    内部、解析完无从分辨文件里原本是否有序 ⇒ 这里先用只读
    //    `nodes` 的探针解析原始字节比对，改过序就记进 `load_notes`。
    //    探针失败不另行报错：主解析会以 `InvalidProjectJson` 给出裁决。
    let mut load_notes = Vec::new();
    if let Ok(probe) = serde_json::from_slice::<RoutingNodesProbe>(&project_json) {
        let on_disk = &probe.routing_graph.nodes;
        if !on_disk.is_sorted() {
            load_notes.push(format!(
                "routing_graph.nodes 在文件中未按字典序排列（{} 个节点），装载时已排序",
                on_disk.len()
            ));
        }
    }
    let project: YebanProjectV1 = serde_json::from_slice(&project_json).map_err(|error| {
        ContainerError::InvalidProjectJson {
            detail: error.to_string(),
        }
    })?;
    // ⭐ 「默认不能静默」（ISS-MX332OKV-A70CC3）：同 schema_version 的未知顶层字段
    //    过去被 serde 静默丢弃、再保存即永久丢失。现在 `#[serde(flatten)]` 已原样
    //    收进 `project.unknown_fields`，这里把数量与键名记进 `load_notes`，让打开
    //    工程的 GUI / TUI / CLI 调用方看得见（保存时这些字段会原样回写，不再丢）。
    if !project.unknown_fields.is_empty() {
        let mut keys: Vec<&str> = project.unknown_fields.keys().map(String::as_str).collect();
        keys.sort_unstable(); // BTreeMap 已升序，这里显式钉住展示顺序
        load_notes.push(format!(
            "工程含 {} 个同 schema_version 未知顶层字段（{}），已原样保留，保存时不会丢失",
            project.unknown_fields.len(),
            keys.join(", ")
        ));
    }
    // 版本门 [ROAD-M1-001]：比本读取器新的文档必须**拒绝**（错误原文带两侧版本）。
    // 放在反序列化之后、返回之前：此处是 GUI / TUI / CLI 打开容器的**唯一**入口。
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
    // 模型不变量门：`serde` 只保证 JSON 形状，`validate()` 才检查 BPM、拍号、
    // 路由图与悬空引用。桌面端 open/startup 直接透传本函数，若不在这里执行，
    // 非法工程会绕过所有 GUI/TUI/CLI 共用的容器入口进入运行态。
    project.validate().map_err(|error| match error {
        ModelError::RoutingCycle { path } => ContainerError::RoutingCycle { path },
        other => ContainerError::SchemaRejected {
            detail: other.to_string(),
        },
    })?;
    Ok(ProjectArchive {
        project,
        history_dag: history_dag.ok_or(ContainerError::MissingHistoryDag)?,
        proposals,
        assets,
        embedded_presets,
        load_notes,
    })
}

#[cfg(test)]
mod header_probe_schema_tests {
    /// ISS-MX332SYU-BE27DE：探针与完整解析共用同一份版本头必填表。
    #[test]
    fn header_probe_requires_the_same_version_keys_as_full_parse() {
        let missing_min = br#"{"schema_version":1,"writer_version":"0.0.1"}"#;
        let missing_writer = br#"{"schema_version":1,"min_reader_version":0}"#;
        assert!(
            serde_json::from_slice::<super::ProjectHeaderProbe>(missing_min).is_err(),
            "缺 min_reader_version 必须被探针拒绝（与完整解析一致）"
        );
        assert!(
            serde_json::from_slice::<super::ProjectHeaderProbe>(missing_writer).is_err(),
            "缺 writer_version 必须被探针拒绝（与完整解析一致）"
        );
        let complete = br#"{"schema_version":1,"min_reader_version":0,"writer_version":"0.0.1"}"#;
        assert!(
            serde_json::from_slice::<super::ProjectHeaderProbe>(complete).is_ok(),
            "完整版本头必须可解析"
        );
    }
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
