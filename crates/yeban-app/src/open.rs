//! 打开一个真实的 `.yeban` 文件 —— **纯函数**（字节 → 工程）+ **一个文件入口**。
//!
//! 规范来源 (Normative)：
//! - `[ARCH-SEC-003]` / `[MUST-GATE-006]` / `[MUST-GATE-007]`：`.yeban` 是标准 ZIP 子集，
//!   两条 MUST 防御（Zip-Slip、解压炸弹）由 [`yeban_model::container`] 执行 —— 本模块
//!   **不重写**任何一条，只做"把裁决**如实**转达给调用方"。
//! - `[MODEL-AST-002]`：`project.json` 反序列化出的 `YebanProjectV1` 是唯一权威结构。
//! - `[MODEL-ISO-001]`：`history.dag`（提交图谱）与 `assets/{sha256}`（CAS 资产池）
//!   是**另外两层**状态，不属于工程文档。本模块因此提供两条返回形态：
//!   只要工程的 [`open_project_file`]，以及**全保真**的 [`open_project_archive_file`]
//!   （历史 / 资产不会被静默丢弃，见 [`open_project_bytes`] 的文档）。
//!
//! ## 为什么这一层是**纯函数 + 薄 I/O**，而且零 Slint 依赖
//!
//! 容器读取全部逻辑都在 `yeban-model::container` 里，本模块只加三件事：
//!
//! 1. **文件尺寸上限**（[`MAX_PROJECT_FILE_BYTES`]）：在 `read` **之前**按 metadata 判定，
//!    避免"先读进内存再拒绝"；
//! 2. **错误如实映射**（[`OpenError`]）：容器拒绝的压缩法 / 炸弹 / 路径攻击 ⇒
//!    [`OpenError::Container`] 携带**原样的** [`ContainerError`] 变体，
//!    绝不退化成 `Ok(空工程)`；
//! 3. **可注入的上限**（[`ProjectOpenOptions`]）：CI 判据能在几十字节的数据上触发上限。
//!
//! 零 Slint 依赖带来两件事：本机可以 `rustc --edition 2024 --test` **真跑**全部判据
//! （见 notes §4），以及"打开文件"这件事与界面**没有任何耦合** ——
//! 它将来接进 `main.rs` 的命令行 / 会话层时，不需要碰事件循环（本线**没有**改 `main.rs`）。
//!
//! ## 与 `main.rs` 的关系（边界）
//!
//! 本模块交付"可被调用的入口"（[`open_project_file`] / [`open_project_archive_file`] /
//! [`open_project_document_file`]），**不**决定命令行语法、不打印、不碰事件循环。
//! `--open` 的语法与输出属 `src/cli.rs`；把工程注入界面属 `host.rs`（D28 的唯一注入点）。
//! 这条边界让本模块保持零 Slint，从而可被判据在本机用 `rustc --edition 2024 --test` 真跑。
//!
//! ## 容器是**唯一**工程格式（ADR-0001 **D43**）
//!
//! 本模块曾经有一条"裸 `project.json` 兼容读路径"（把裸 JSON 在内存里包成最小容器再读）。
//! D43 明确：1.0.0 之前没有历史包袱与兼容需求 ⇒ **直接推翻**。那条路径连同它的
//! 形态枚举、错误分类与"像 ZIP 就绝不掉进 JSON 分支"的补丁式判断已经**整段删除**。
//!
//! 删掉兼容之后，打开一个非容器文件（裸 JSON / 随机字节 / 空文件）得到的是
//! **一个精确的错误**（[`OpenError::NotAYebanContainer`]，携带容器层的原裁决），
//! 既不是"打开成空工程"，也不是泛化的"未知格式" —— 见 [`open_project_document_file`]。
//! 报告里的 `format=` 只剩一个取值（[`DOCUMENT_FORMAT`]）。

use std::fmt;
use std::path::{Path, PathBuf};

use std::collections::{BTreeMap, BTreeSet};

use crate::cli::Language;
use yeban_model::container::{
    ContainerError, ContainerLimits, ProjectArchive, VersionTooNewKind, read_project_container,
};
use yeban_model::project::{
    AssetMetadata, ClipContent, DEFAULT_WRITER_VERSION, MediaKind, READER_SCHEMA_VERSION,
    YebanProjectV1,
};

/// 装载时补登的索引项用的许可标识（`[MUST-GATE-014]` 要求逐条可查）。
///
/// 补登的条目**不知道**原始许可（文件里根本没有这条记录），所以写 `unknown` 而不是
/// 编一个看起来合理的值：可查 ≠ 看起来完整，`unknown` 是诚实的读数。
const BACKFILLED_ASSET_LICENSE: &str = "unknown";

/// 合法 `.yeban` 文件的字节上限：**4 GiB**（`1 << 32`）。
///
/// 取值不是拍脑袋：`.yeban` 是 **ZIP32** 容器（`yeban-model` 明确拒绝 ZIP64 与多卷 ——
/// 见 `ContainerError::UnsupportedZip64` / `UnsupportedMultiDisk`），
/// 因此偏移与尺寸字段都是 `u32`；一个超过 4 GiB 的文件不可能是一个合法 `.yeban`。
/// 有了这条，`open_project_file` 就不必把任意大的文件读进内存再让容器去拒绝。
pub const MAX_PROJECT_FILE_BYTES: u64 = 1 << 32;

/// 版本过新时给用户的下载 / 检查更新入口（T-FIX-2002212）。
///
/// 桌面端没有内置自更新器；把官方发布页写进错误文案，用户至少有一个可复制 /
/// 可点击的确定入口，而不是只看到英文 schema 裁决。
pub const UPGRADE_URL: &str = "https://github.com/gradetwo/yeban/releases";

/// 打开一个 `.yeban` 文件时的可注入上限。
///
/// 为什么把上限做成结构体而不是常量：判据要在**几十字节**的数据上触发"文件过大 / 炸弹"，
/// 不可能真去造一个 4 GiB 的文件。生产调用点用 [`ProjectOpenOptions::default`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectOpenOptions {
    /// 容器层的四道上限 + 条目数上限（`[MUST-GATE-007]`）。
    pub limits: ContainerLimits,
    /// 文件字节上限（默认 [`MAX_PROJECT_FILE_BYTES`]）。
    pub max_file_bytes: u64,
    /// T-FIX-330：资产引用缺口是否升级为**打开失败**。
    ///
    /// `false`（兼容默认）：打开成功，缺口写进 [`ProjectArchive::load_notes`] 与
    /// [`OpenedProject::asset_audit`]，由调用方显示；`true`（生产 UI / 严格入口）：
    /// 首个缺口返回 [`OpenError::MissingAsset`]，⛔ 不给"有片段但无声"的工程开门。
    pub strict_missing_assets: bool,
    /// 预制引用缺口是否升级为**打开失败**（T-FIX-806）。
    ///
    /// `false`（兼容默认）：沿既有行为；`true`（生产 GUI / CLI）：先解析内嵌
    /// 用户预制、再校验全部 `track.preset` 引用（系统预制查发行表，用户预制
    /// 查内嵌副本或用户库），首个缺口返回 [`OpenError::PresetReference`]。
    /// 与 MCP `plan_open` 的 `parse_embedded_presets` + `validate_preset_references`
    /// 同一段口径，⛔ 不静默打开一个缺预制的工程。
    pub strict_preset_references: bool,
}

impl Default for ProjectOpenOptions {
    /// 生产口径：容器默认上限 + [`MAX_PROJECT_FILE_BYTES`]。
    fn default() -> Self {
        Self {
            limits: ContainerLimits::default(),
            max_file_bytes: MAX_PROJECT_FILE_BYTES,
            strict_missing_assets: false,
            strict_preset_references: false,
        }
    }
}

/// 打开 `.yeban` 失败的原因。
///
/// **变体是契约**：容器拒绝的每一种原因都原样保留在 [`Self::Container`] 里
/// （压缩法 / ZIP64 / 炸弹 / 路径穿越 / CRC …），调用方可以据此给出精确的用户提示，
/// 也可以写精确判据。这里**刻意没有**"打开成空工程"这条路径 ——
/// 打不开就是打不开（那是 `[ARCH-SEC-003]` 要的语义）。
#[derive(Debug)]
pub enum OpenError {
    /// 读文件失败（不存在 / 权限 / 是目录 …）。
    Io {
        /// 出问题的路径（原样回显给调用方）。
        path: PathBuf,
        /// 底层 I/O 错误。
        source: std::io::Error,
    },
    /// 文件字节数超过上限（`metadata` 判定或读回后二次判定）。
    FileTooLarge {
        /// 出问题的路径。
        path: PathBuf,
        /// 实际（或声明）字节数。
        len: u64,
        /// 上限。
        max: u64,
    },
    /// 工程引用了容器资产池里**不存在**的资产（T-FIX-330）。
    ///
    /// 典型成因：`project.json` 的 Audio 片段 / `project.assets` 索引 /
    /// `embedded_samples` / 可解析历史指向了 `assets/{sha256}` 里没有的哈希。
    /// 旧行为会把它当成"打开成功"、之后引擎注入时才静默跳过 ⇒ 时间轴有片段但播放无声。
    /// 这里在**打开**这一跳就拒绝，并把首个哈希与引用定位串带进 UI 回执。
    MissingAsset {
        /// 首个缺失的资产哈希。
        hash: yeban_model::AssetHash,
        /// 引用该哈希的定位串（已排序）。
        referenced_by: Vec<String>,
        /// 本次打开一共缺多少个不同资产（首个之外还有几个）。
        missing_count: usize,
    },
    /// 工程轨引用了**无法解析**的预制（T-FIX-806）。
    ///
    /// 与 MCP 打开路径同段校验：内嵌用户预制先解析，再逐轨 `track.preset`
    /// 解析；系统预制必须在发行表里，用户预制必须在内嵌副本或用户库里。
    /// 首个缺口即拒绝打开，⛔ 不静默回干声。
    PresetReference {
        /// 给用户看的完整原因（含缺失标识与查找位置）。
        detail: String,
    },
    /// 文件有 ZIP 结构、但被容器层拒绝：**原样**携带 `yeban-model` 的裁决。
    ///
    /// 这一档的意思是"这**看起来是**一个 `.yeban`，但它坏了 / 不合法"（截断 / CRC /
    /// Zip-Slip / 炸弹 / 缺件 / 非法 `project.json` …）。
    Container(ContainerError),
    /// 文件**不是** `.yeban` 容器（连 ZIP 结构都没有：裸 `project.json` / 随机字节 / 空文件）。
    ///
    /// 携带**容器层的原裁决**（通常 [`ContainerError::EocdNotFound`]）：这正是本变体
    /// 存在的意义 —— "不是容器"这件事本身也有一个精确原因，把它吞掉退化成
    /// "无法识别的文件"、或者更糟地"打开成空工程"，都是在丢信息。
    NotAYebanContainer {
        /// 调用方给的路径。
        path: PathBuf,
        /// 容器读取器给出的原始裁决。
        container: ContainerError,
    },
}

impl OpenError {
    /// 如果这次失败是**容器层**的裁决，借出它的精确变体（压缩法 / ZIP64 / 炸弹 / 路径 …）。
    ///
    /// 存在的意义：调用方要能对"容器拒绝"做**精确**分支（而不是匹配一个字符串），
    /// 判据也要能比较精确错误码 —— [`OpenError`] 本身不能 `PartialEq`（`io::Error` 不是），
    /// 但 [`ContainerError`] 是，于是比较走这个访问器。
    ///
    /// [`Self::NotAYebanContainer`] 也算容器层的裁决（它携带原裁决），因此也返回 `Some`。
    #[must_use]
    pub const fn container(&self) -> Option<&ContainerError> {
        match self {
            Self::Container(error)
            | Self::NotAYebanContainer {
                container: error, ..
            } => Some(error),
            Self::Io { .. }
            | Self::FileTooLarge { .. }
            | Self::MissingAsset { .. }
            | Self::PresetReference { .. } => None,
        }
    }

    /// 是不是"工程由更新版本写入"：返回 `(原因档位, 工程要求, 本程序支持)`。
    ///
    /// 调用方要放升级按钮 / 发通知时按类型判断，⛔ 不匹配中英文错误串。
    /// 两档原因（T-FIX-2002210）共用 [`ContainerError::VersionTooNew`]，但 `kind`
    /// 不同：[`VersionTooNewKind::SchemaTooNew`] 是"文件太新"，
    /// [`VersionTooNewKind::ReaderTooOld`] 是"读取器太旧" —— 只看两侧数字分不出来。
    #[must_use]
    pub const fn version_too_new(&self) -> Option<(VersionTooNewKind, u32, u32)> {
        match self.container() {
            Some(ContainerError::VersionTooNew {
                kind,
                required,
                supported,
                ..
            }) => Some((*kind, *required, *supported)),
            _ => None,
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "无法读取 `{}`: {source}", path.display())
            }
            Self::FileTooLarge { path, len, max } => write!(
                formatter,
                "`{}` 有 {len} 字节, 超过 `.yeban` 文件上限 {max} 字节 (ZIP32 边界)",
                path.display()
            ),
            Self::MissingAsset {
                hash,
                referenced_by,
                missing_count,
            } => write!(
                formatter,
                "工程引用了 {missing_count} 个缺失资产：首个 `{hash}`（引用: {}）",
                referenced_by.join(", ")
            ),
            Self::PresetReference { detail } => write!(formatter, "预制引用校验失败: {detail}"),
            Self::Container(ContainerError::VersionTooNew {
                kind,
                required,
                supported,
                ..
            }) => match kind {
                VersionTooNewKind::SchemaTooNew => write!(
                    formatter,
                    "这个工程由更新版本的 Yeban 写入（工程版本 {required}，当前程序支持到 {supported}）。\
                     请升级 Yeban 后重新打开；下载/检查更新: {UPGRADE_URL}。\
                     本程序没有强行用旧版本改写它，当前文件未修改（避免丢掉新版本字段）。"
                ),
                VersionTooNewKind::ReaderTooOld => write!(
                    formatter,
                    "这个工程要求读取器版本达到 {required}，当前读取器是 {supported}。\
                     请升级 Yeban 到支持该工程的版本后重新打开；下载/检查更新: {UPGRADE_URL}。\
                     本程序没有强行用旧版本改写它，当前文件未修改（避免丢掉新版本字段）。"
                ),
            },
            Self::Container(error) => write!(formatter, "容器被拒绝: {error}"),
            Self::NotAYebanContainer { path, container } => write!(
                formatter,
                "`{}` 不是 `.yeban` 容器 (容器裁决: {container})",
                path.display()
            ),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Container(error)
            | Self::NotAYebanContainer {
                container: error, ..
            } => Some(error),
            Self::FileTooLarge { .. }
            | Self::MissingAsset { .. }
            | Self::PresetReference { .. } => None,
        }
    }
}

impl From<ContainerError> for OpenError {
    fn from(value: ContainerError) -> Self {
        Self::Container(value)
    }
}

/// **纯函数**：容器字节 → 全保真的 [`ProjectArchive`]（工程 + `history.dag` + 资产池）。
///
/// 这是本模块的核心：无 I/O、无 Slint、无隐藏状态，因此判据可以用
/// `write_project_container` 造一个真容器再用它读回来。
///
/// # Errors
///
/// 容器层的**全部**拒绝原因（路径穿越 / 炸弹 / ZIP64 / 压缩法 / CRC / 缺条目 / 非法工程 JSON …）
/// 原样出现在 [`OpenError::Container`] 里。
pub fn open_project_archive(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectArchive, OpenError> {
    let mut archive = read_project_container(bytes, limits)?;
    // T-FIX-329 的写前核对要求 Audio 片段的哈希**同时**在索引与池里；而今天 main 产出的
    // 归档只有池、没有索引（`--import-audio` / 录音落地都只写池）。装载时按池字节把索引
    // 补登回去，"打开→保存"才能闭环 —— 否则 329 一进 main，所有存量带音频工程都存不回去。
    // 补登了什么必须能从装载结果里看见（本模块的既有约定），所以同时写一条 `load_notes`。
    let backfilled = backfill_audio_index_from_pool(&mut archive);
    if backfilled > 0 {
        archive.load_notes.push(format!(
            "资产索引补登：{backfilled} 个音频片段引用的资产在 `assets/` 池里有字节、但 \
             `project.assets` 缺索引项；已按池字节补登（`byte_len` 取自池、`original_path` \
             留空、`license` = `{BACKFILLED_ASSET_LICENSE}`）。本条只改内存中的装载结果，\
             文件未被改写；下次保存会把补登后的索引一并写出。"
        ));
    }
    // T-FIX-330：容器读成功只证明 `assets/{sha256}` 的**字节与名字**自洽；
    // 它不证明工程 / 历史引用的哈希真的在池里。默认形态把缺口写进 `load_notes`
    // 并随 `OpenedProject.asset_audit` 交给 UI；严格形态（`OpenProjectOptions::
    // strict_missing_assets`）在 `open_project_archive_file` / `open_project_document_file`
    // 把它升级为 `OpenError::MissingAsset`。
    let audit = audit_project_assets(&archive);
    if !audit.missing.is_empty() {
        let first = &audit.missing[0];
        archive.load_notes.push(format!(
            "资产缺口：工程 / 历史引用了 {} 个不在资产池里的资产；首个 `{}`（引用: {}）",
            audit.missing.len(),
            first.hash,
            first.referenced_by.join(", ")
        ));
    }
    Ok(archive)
}

/// 按资产池字节补登 `project.assets` 缺失的索引项，返回补登条数。
///
/// ## 为什么需要（T-FIX-329 的兼容面）
///
/// 329 让保存入口拒绝"音频片段引用的哈希缺索引或缺池字节"。而**今天 main 产出的归档
/// 恰恰缺索引**：`--import-audio` 与录音落地都只往 CAS 池写字节。于是 329 一合入，
/// 存量带音频工程就会"能打开、存不回去"。修"以后不再产生"（384）治不了已有文件；
/// 这条修的是"已有文件还能不能救"。
///
/// ## 边界（刻意窄）
///
/// - **只补被 `ClipContent::Audio` 引用、且池里真有字节**的哈希。池里也没有的（真缺口）
///   一律不补 —— 留给 [`audit_project_assets`] 的 `missing` 去报，本函数⛔ 不制造"看着有、
///   其实没有"的条目。
/// - **只补索引，不动池**：字节是权威，本函数一个字节都不改。
/// - 池里没被任何片段引用的多余资产**不补** —— 它们必须继续出现在
///   `AssetAudit::unindexed_pool` 里（T-FIX-330 的读数语义）。
///
/// ## 确定性
///
/// 合成元数据只取输入里已有的信息：`byte_len` 取自池（重复哈希按写出端的"最后一次胜出"
/// 取值，与 [`crate::save`] 的去重语义一致）、`media_kind` 恒 `Audio`（引用它的就是音频
/// 片段）、`original_path` 留空（`AssetMetadata` 文档写明它只留痕、不参与寻址）、
/// `license` 用 [`BACKFILLED_ASSET_LICENSE`]。⛔ 不写机器相关路径，同一份字节在任何机器上
/// 补登结果相同。
fn backfill_audio_index_from_pool(archive: &mut ProjectArchive) -> usize {
    let mut missing_index = BTreeSet::new();
    for entry in archive.project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &entry.content
            && !archive.project.assets.contains_key(asset)
        {
            missing_index.insert(asset.clone());
        }
    }
    if missing_index.is_empty() {
        return 0;
    }

    let mut pool_lens: BTreeMap<yeban_model::AssetHash, u64> = BTreeMap::new();
    for (hash, data) in &archive.assets {
        // 倒序不需要：`BTreeMap::insert` 覆盖语义与"最后一次出现胜出"一致。
        pool_lens.insert(hash.clone(), u64::try_from(data.len()).unwrap_or(u64::MAX));
    }

    let mut backfilled = 0;
    for hash in missing_index {
        let Some(byte_len) = pool_lens.get(&hash).copied() else {
            continue; // 池里也没有 ⇒ 真缺口，留给 audit.missing
        };
        archive.project.assets.insert(
            hash.clone(),
            AssetMetadata {
                hash,
                original_path: String::new(),
                byte_len,
                media_kind: MediaKind::Audio,
                license: BACKFILLED_ASSET_LICENSE.to_owned(),

                frames: None,
                sample_rate: None,
            },
        );
        backfilled += 1;
    }
    backfilled
}

/// **纯函数**：容器字节 → `YebanProjectV1`（只要工程文档）。
///
/// 刻意**只**返回工程：`[MODEL-ISO-001]` 说得很清楚，`history.dag` 与资产池是另外两层状态。
/// 需要它们的调用方用 [`open_project_archive`] —— 这不是"静默丢弃"，而是两个显式的返回形态：
/// 名字与文档都写明了各自的取舍，判据也分别覆盖（`container_history_and_assets_survive_the_round_trip`）。
///
/// # Errors
///
/// 同 [`open_project_archive`]。
pub fn open_project_bytes(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<YebanProjectV1, OpenError> {
    Ok(open_project_archive(bytes, limits)?.project)
}

/// **入口**：从一个真实路径打开 `.yeban`，返回全保真的归档（含工程 / 历史 / 资产）。
///
/// 上限可用 [`ProjectOpenOptions`] 注入（判据与将来的受限环境用）。
///
/// # Errors
///
/// 见 [`OpenError`]：读失败 / 文件超上限 / 容器拒绝。
pub fn open_project_archive_file(
    path: impl AsRef<Path>,
    options: &ProjectOpenOptions,
) -> Result<ProjectArchive, OpenError> {
    let path = path.as_ref();
    let bytes = read_capped(path, options.max_file_bytes)?;
    let archive = open_project_archive(&bytes, &options.limits)?;
    if options.strict_preset_references {
        validate_preset_references(&archive)?;
    }
    if options.strict_missing_assets
        && let Some(error) = strict_missing_asset_error(&archive)
    {
        return Err(error);
    }
    Ok(archive)
}

/// 带尺寸闸门的读文件（`metadata` 判一次、读回后再判一次）。
///
/// 为什么要有这条独立函数：`[ARCH-SEC-003]` 的"读之前先按 metadata 判上限"与
/// 容器层防御是**两件事**，而"打开一个文档"（[`open_project_document_file`]）与
/// "打开一个容器"（[`open_project_archive_file`]）都必须走**同一份**闸门 ——
/// 两份就会漂移（其中一份迟早会忘了第二次判定）。
///
/// # Errors
///
/// [`OpenError::Io`]（不存在 / 权限 / 是目录）或 [`OpenError::FileTooLarge`]。
fn read_capped(path: &Path, max_file_bytes: u64) -> Result<Vec<u8>, OpenError> {
    let metadata = std::fs::metadata(path).map_err(|source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.len() > max_file_bytes {
        return Err(OpenError::FileTooLarge {
            path: path.to_path_buf(),
            len: metadata.len(),
            max: max_file_bytes,
        });
    }
    let bytes = std::fs::read(path).map_err(|source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    // `metadata` 与 `read` 之间文件可能变长（TOCTOU）：用**实际读到的**长度再判一次。
    // 这一条不是为了"防攻击"（本地文件本来就归用户所有），而是为了让上限的语义
    // 与"我们真的没有 materialize 超过上限的字节"一致。
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > max_file_bytes {
        return Err(OpenError::FileTooLarge {
            path: path.to_path_buf(),
            len,
            max: max_file_bytes,
        });
    }
    Ok(bytes)
}

/// `--open` 报告里 `format=` 的**唯一**取值。
///
/// 这里刻意**没有**一个"文档形态"枚举：ADR-0001 **D43** 之后 `.yeban` 容器是唯一的
/// 工程格式，一个只剩单个变体的枚举只会邀请人再往里面塞一个变体回来。常量把
/// "读法只有一条"这件事写死成事实 —— 判据也据此断言报告里**不可能**出现第二个值。
pub const DOCUMENT_FORMAT: &str = "yeban-container";

/// 一个**被引用却不在资产池**里的资产（T-FIX-330）。
///
/// `referenced_by` 是给人看的定位串：`track:<id>/placement:<id>/clip:<id>`、
/// `project.assets`、`embedded_samples:<path>`、`history:<commit>/<op>` 等。
/// 同一哈希的多个引用合并进同一条，不重复报。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingAssetReference {
    /// 缺失的 CAS 哈希。
    pub hash: yeban_model::AssetHash,
    /// 谁引用了它（已排序，便于稳定比较与回执）。
    pub referenced_by: Vec<String>,
}

/// 一次打开时的**跨层资产核对**读数（T-FIX-330）。
///
/// `missing` 非空时打开会失败（[`OpenError::MissingAsset`]）；成功打开时它恒为空，
/// 其余字段仍会给出「资产池 / 工程索引 / 引用」三边的多出与缺少，供 UI 与判据读数。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AssetAudit {
    /// 被引用到的不同资产哈希数（音轨摆放 / `project.assets` / `embedded_samples` / 历史）。
    pub referenced: usize,
    /// 容器资产池里的不同资产哈希数。
    pub pool: usize,
    /// `project.assets` 索引条目数。
    pub project_index: usize,
    /// 被引用但池里没有字节的资产；严格模式下非空 ⇒ 打开失败，默认模式写 `load_notes`。
    pub missing: Vec<MissingAssetReference>,
    /// `project.assets` 有索引、但池里没有字节的资产（索引多出，不致命，只作读数）。
    pub index_without_pool: Vec<yeban_model::AssetHash>,
    /// 池里有字节、但 `project.assets` 没有登记索引的资产（池多出/索引缺少，不致命）。
    pub unindexed_pool: Vec<yeban_model::AssetHash>,
    /// 池里有字节、但当前工程与可解析历史都没有引用的资产（多出，不致命）。
    pub unreferenced_pool: Vec<yeban_model::AssetHash>,
}

/// 一次成功的"打开一个文档"：全保真归档 + 文件字节数。
///
/// `file_bytes` 是**从磁盘读到的**字节数（不是 `metadata` 声明值）—— 命令行的
/// "打开了哪个文件、多少字节"必须是实测值。
#[derive(Debug, Clone, PartialEq)]
pub struct OpenedProject {
    /// 打开结果（含 `history.dag` / 资产池）。
    pub archive: ProjectArchive,
    /// 实际读入的字节数。
    pub file_bytes: u64,
    /// T-FIX-330：打开时的跨层资产核对读数（严格模式下成功时 `missing` 必为空）。
    pub asset_audit: AssetAudit,
}

/// 后台打开的**阶段**（工作线程向 UI 线程报告进度的唯一口径）。
///
/// 每个阶段只在**进入**时报告一次：`fraction` 是该阶段在整次打开里的锚点
/// （读盘 0.0→0.3、解码 0.55、核对 0.85、完成由排空那一跳写 1.0），⛔ 不是
/// 实测字节比 —— 解码 / 核对是整段调用，中间没有字节级进度可报（T-FIX-428）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenLoadPhase {
    /// 正在读盘（`read_capped` 整文件读；`file_bytes` 只有读完那一刻是 `Some`）。
    Reading,
    /// 正在解码容器（ZIP 解包 + `project.json` 解析）。
    Decoding,
    /// 正在核对资产（严格模式下缺资产直接拒绝）。
    Auditing,
}

/// **命令行的打开入口**：只接受 `.yeban` 容器。
///
/// ## 判定顺序（顺序是契约的一部分）
///
/// 1. 按**容器**读。成功 ⇒ [`Ok`]，`history.dag` / 资产池保真。
/// 2. 失败且文件**有 ZIP 结构**（前 4 字节是 `PK\x03\x04` / `PK\x05\x06` / `PK\x07\x08`）
///    ⇒ **原样上报容器裁决**（[`OpenError::Container`]）：截断 / 被篡改的 `.yeban`
///    因此永远拿到精确的容器错误码。
/// 3. 否则 ⇒ [`OpenError::NotAYebanContainer`]（携带容器原裁决，通常是
///    `EocdNotFound`）：**"你给的文件不是 `.yeban` 容器"** —— 裸 `project.json`、
///    随机字节、空文件都走这一支，一个都不会被"顺手当成工程打开"。
///
/// 任何一条失败路径都**不会**返回默认 / 空工程。
///
/// # Errors
///
/// 见 [`OpenError`]：读失败 / 超上限 / 容器拒绝 / 不是 `.yeban` 容器。
pub fn open_project_document_file(
    path: impl AsRef<Path>,
    options: &ProjectOpenOptions,
) -> Result<OpenedProject, OpenError> {
    let path = path.as_ref();
    // ⛔ 单调用入口没有取消源：取消标志永不置位，分步的 `Ok(None)` 不可能到达这里。
    // 组合只留一份（见 [`open_project_document_file_stepwise`]），⛔ 不复制第二份。
    let never_cancelled = std::sync::atomic::AtomicBool::new(false);
    match open_project_document_file_stepwise(path, options, &never_cancelled, &mut |_, _, _| {}) {
        Ok(Some(opened)) => Ok(opened),
        Ok(None) => unreachable!("单调用入口的取消标志永不置位，分步返回 None 不可能到达这里"),
        Err(error) => Err(error),
    }
}

/// 分步打开（后台线程用）：与 [`open_project_document_file`] **同一段**组合，
///
/// 只是每步之间向调用方报告进度并给取消留出检查点 —— 读盘 / 解码 / 资产核对
/// 全在调用方的线程上跑（T-FIX-428：`wire_open_project` 的工作线程），⛔ 不再
/// 占着 UI 线程。
///
/// `cancelled` 被置位时返回 `Ok(None)`：⛔ 不是错误 —— 取消不是失败，调用方按
/// "用户取消、当前工程一位不动"回执。检查点在每步**之间**（读盘 / 解码 / 核对
/// 各自是整段调用，段内不停 —— 取消总在下一段开始前生效）。
///
/// `on_phase` 在每步**进入**时调一次（`fraction` 是 [`OpenLoadPhase`] 的锚点；
/// `file_bytes` 只有读完那一刻是 `Some`，之前是 `None`）。
///
/// # Errors
///
/// 与 [`open_project_document_file`] 逐字相同。
pub(crate) fn open_project_document_file_stepwise(
    path: &Path,
    options: &ProjectOpenOptions,
    cancelled: &std::sync::atomic::AtomicBool,
    on_phase: &mut dyn FnMut(OpenLoadPhase, f32, Option<u64>),
) -> Result<Option<OpenedProject>, OpenError> {
    on_phase(OpenLoadPhase::Reading, 0.0, None);
    let bytes = read_capped(path, options.max_file_bytes)?;
    let file_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    on_phase(OpenLoadPhase::Reading, 0.3, Some(file_bytes));
    if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(None);
    }
    on_phase(OpenLoadPhase::Decoding, 0.55, Some(file_bytes));
    let archive = match open_project_archive(&bytes, &options.limits) {
        Ok(archive) => archive,
        Err(OpenError::Container(container)) if !has_zip_signature(&bytes) => {
            return Err(OpenError::NotAYebanContainer {
                path: path.to_path_buf(),
                container,
            });
        }
        // ZIP 结构在 ⇒ "容器坏了"，原样转达；`open_project_archive` 只剩容器裁决与
        // 超限两支，而超限已被上面的 `read_capped` 拦下。
        Err(other) => return Err(other),
    };
    if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(None);
    }
    on_phase(OpenLoadPhase::Auditing, 0.85, Some(file_bytes));
    // 与 MCP `plan_open` 同序：先预制引用，再资产缺口（两者都缺时先报预制）。
    if options.strict_preset_references {
        validate_preset_references(&archive)?;
    }
    if options.strict_missing_assets
        && let Some(error) = strict_missing_asset_error(&archive)
    {
        return Err(error);
    }
    let asset_audit = audit_project_assets(&archive);
    Ok(Some(OpenedProject {
        archive,
        file_bytes,
        asset_audit,
    }))
}

/// 这份字节有没有 ZIP 结构（三种签名：local header / EOCD / data descriptor）。
///
/// **这不是格式探测，也不是为兼容而写的护栏**（旧版用它来防止"看起来像 ZIP 的东西掉进
/// 裸 JSON 分支"，那条分支已经删掉）。它现在只服务一件事：把诊断分成
/// "你给的不是 `.yeban`"与"你的 `.yeban` 坏了"两档，而不是把两者糊成一句
/// "无法识别的文件"。截断的 `.yeban` 前 4 字节仍是 `PK\x03\x04`，因此它落在
/// "坏了"那一档，拿到的是精确的容器错误码（判据 `truncated_containers_keep_their_precise_container_verdict`）。
fn has_zip_signature(bytes: &[u8]) -> bool {
    const SIGNATURES: [&[u8; 4]; 3] = [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"];
    SIGNATURES
        .iter()
        .any(|signature| bytes.starts_with(signature.as_slice()))
}

/// 打开时校验 `track.preset` 的全部引用（T-FIX-806）。
///
/// 默认构建直接复用 `yeban-mcp` 的 `parse_embedded_presets` +
/// `validate_preset_references`（与 MCP `yeban_open_project` **同一段**实现）：
/// 先解析 `presets/user/<id>.json` 内嵌副本，再逐轨解析预制标识；系统预制
/// 必须在发行表里，用户预制必须在内嵌副本或用户库里。首个缺口即返回
/// [`OpenError::PresetReference`]，⛔ 不静默打开一个缺预制的工程。
///
/// `--no-default-features` 构建没有 `yeban-mcp` 依赖边，因此保留一份**逐条同义**
/// 的本地校验（同一条 `Preset::parse` / `is_factory_preset` / 用户库路径），
/// 不让"未编译 MCP"退化成静默放行。
#[cfg(feature = "in-process-mcp")]
fn validate_preset_references(
    archive: &yeban_model::container::ProjectArchive,
) -> Result<(), OpenError> {
    use yeban_mcp::domain::error::Fault;
    fn fault_message(fault: Fault) -> String {
        match fault {
            Fault::Domain { message, .. } => message,
            Fault::Impl { error } => error.message,
        }
    }
    let embedded = yeban_mcp::domain::preset::parse_embedded_presets(&archive.embedded_presets)
        .map_err(|fault| OpenError::PresetReference {
            detail: fault_message(fault),
        })?;
    yeban_mcp::domain::preset::validate_preset_references(&archive.project, &embedded).map_err(
        |fault| OpenError::PresetReference {
            detail: fault_message(fault),
        },
    )?;
    Ok(())
}

#[cfg(not(feature = "in-process-mcp"))]
fn validate_preset_references(
    archive: &yeban_model::container::ProjectArchive,
) -> Result<(), OpenError> {
    use std::collections::BTreeMap;
    use yeban_model::preset::{
        Preset, is_factory_preset, preset_id_from_embedded_entry, user_preset_library_dir,
        validate_preset_id,
    };
    const USER_PRESET_READ_MAX_BYTES: u64 = 16 * 1024 * 1024;
    let mut embedded: BTreeMap<String, Preset> = BTreeMap::new();
    for (entry_name, bytes) in &archive.embedded_presets {
        let id = some_or_return!(
            preset_id_from_embedded_entry(entry_name),
            Err(OpenError::PresetReference {
                detail: format!("内嵌预制条目名非法：`{entry_name}`"),
            })
        );
        let preset = Preset::parse(bytes).map_err(|error| OpenError::PresetReference {
            detail: format!("内嵌预制 `{id}` 解析失败：{error}"),
        })?;
        if preset.id != id {
            return Err(OpenError::PresetReference {
                detail: format!(
                    "内嵌预制条目 `{entry_name}` 里的标识是 `{}`，与条目名不符",
                    preset.id
                ),
            });
        }
        embedded.insert(id, preset);
    }
    for track in archive.project.tracks.values() {
        let state = some_or_continue!(track.preset.as_ref());
        let id = some_or_continue!(state.preset_id.as_deref());
        validate_preset_id(id).map_err(|error| OpenError::PresetReference {
            detail: error.to_string(),
        })?;
        if is_factory_preset(id) || embedded.contains_key(id) {
            continue;
        }
        let file = id.strip_prefix("user:").unwrap_or(id);
        let path = user_preset_library_dir()
            .map(|dir| dir.join(format!("{file}.json")))
            .map_err(|detail| OpenError::PresetReference { detail })?;
        let too_large =
            std::fs::metadata(&path).is_ok_and(|meta| meta.len() > USER_PRESET_READ_MAX_BYTES);
        let bytes = if too_large {
            Err(OpenError::PresetReference {
                detail: format!("用户预制 `{id}` 超过读取上限 {USER_PRESET_READ_MAX_BYTES} 字节"),
            })
        } else {
            std::fs::read(&path).map_err(|_| OpenError::PresetReference {
                detail: format!(
                    "缺用户预制 `{id}`（用户库里没有 {}），拒绝静默回干声",
                    path.display()
                ),
            })
        }?;
        Preset::parse(&bytes).map_err(|error| OpenError::PresetReference {
            detail: format!("用户预制 `{id}` 损坏：{error}"),
        })?;
    }
    Ok(())
}

/// **任务书点名的入口**：`open_project_file(path) -> Result<YebanProjectV1, OpenError>`。
///
/// 用生产默认上限（[`ProjectOpenOptions::default`]）；只要工程文档。
/// 需要 `history.dag` / 资产池的调用方改用 [`open_project_archive_file`]。
///
/// # Errors
///
/// 同 [`open_project_archive_file`]。
pub fn open_project_file(path: impl AsRef<Path>) -> Result<YebanProjectV1, OpenError> {
    let archive = open_project_archive_file(path, &ProjectOpenOptions::default())?;
    Ok(archive.project)
}

/// 收集一个归档里所有**必须能从资产池取到字节**的引用。
///
/// 口径（T-FIX-330，逐条可复核）：
/// - `clip_pool` 的每个 `ClipContent::Audio`；
/// - `tracks[*].clips[*]` 的摆放（给 `track/placement/clip` 定位串，同一片段多摆一处就多一条引用）；
/// - `project.embedded_samples` 的哈希值（SFZ / 样本内嵌索引）；
/// - `history.dag` 中**可解析**的 `AddClip` / `SetClipAsset` / `SetAsset`：历史里的旧资产
///   仍要能取到字节才能重放撤销；解不开的历史**不阻断打开**（它与现有
///   `decode_history_dag` 的消费者同口径，坏历史由那条线响亮报错）。
///
/// `project.assets` 的索引键**不算**硬引用：它可能保留已删除资产的元数据；
/// 与池的差集分别记进 [`AssetAudit::index_without_pool`] / [`AssetAudit::unindexed_pool`]。
fn collect_asset_references(
    archive: &ProjectArchive,
) -> BTreeMap<yeban_model::AssetHash, BTreeSet<String>> {
    let mut refs: BTreeMap<yeban_model::AssetHash, BTreeSet<String>> = BTreeMap::new();
    let mut add = |hash: &yeban_model::AssetHash, label: String| {
        refs.entry(hash.clone()).or_default().insert(label);
    };

    for (clip_id, clip) in &archive.project.clip_pool {
        if let ClipContent::Audio { asset, .. } = &clip.content {
            add(asset, format!("clip:{clip_id}"));
        }
    }
    for (track_id, track) in &archive.project.tracks {
        for (placement_id, placement) in &track.clips {
            let clip = some_or_continue!(archive.project.clip_pool.get(&placement.clip_id));
            if let ClipContent::Audio { asset, .. } = &clip.content {
                add(
                    asset,
                    format!(
                        "track:{track_id}/placement:{placement_id}/clip:{}",
                        placement.clip_id
                    ),
                );
            }
        }
    }
    for (path, hash) in &archive.project.embedded_samples {
        if let Ok(hash) = yeban_model::AssetHash::parse(hash.clone()) {
            add(&hash, format!("embedded_samples:{path}"));
        }
    }

    if let Ok(Some(graph)) = yeban_model::decode_history_dag(&archive.history_dag) {
        for (commit_id, commit) in &graph.commits {
            for (index, stamped) in commit.ops.iter().enumerate() {
                let label = format!("history:{commit_id}/op{index}");
                match &stamped.op {
                    yeban_model::Op::AddClip { clip } => {
                        if let ClipContent::Audio { asset, .. } = &clip.content {
                            add(asset, format!("{label}/AddClip"));
                        }
                    }
                    yeban_model::Op::SetClipAsset {
                        old_asset,
                        new_asset,
                        ..
                    } => {
                        add(old_asset, format!("{label}/SetClipAsset.old"));
                        add(new_asset, format!("{label}/SetClipAsset.new"));
                    }
                    yeban_model::Op::SetAsset { asset_hash, .. } => {
                        add(asset_hash, format!("{label}/SetAsset"));
                    }
                    _ => {}
                }
            }
        }
    }
    refs
}

/// 把审计出的缺口升级成**打开失败**；`None` 表示没有缺口。
fn strict_missing_asset_error(archive: &ProjectArchive) -> Option<OpenError> {
    let audit = audit_project_assets(archive);
    let first = audit.missing.first()?;
    Some(OpenError::MissingAsset {
        hash: first.hash.clone(),
        referenced_by: first.referenced_by.clone(),
        missing_count: audit.missing.len(),
    })
}

/// **跨层资产核对**：枚举工程 / 历史里的可解析引用，与容器资产池做双向差集。
///
/// 返回读数；`missing` 非空时 [`open_project_archive`] 会把它升级为
/// [`OpenError::MissingAsset`]（打开失败），而不是让引擎在注入阶段静默跳过。
#[must_use]
pub fn audit_project_assets(archive: &ProjectArchive) -> AssetAudit {
    let refs = collect_asset_references(archive);
    let pool: BTreeSet<yeban_model::AssetHash> = archive
        .assets
        .iter()
        .map(|(hash, _)| hash.clone())
        .collect();
    let project_index: BTreeSet<yeban_model::AssetHash> =
        archive.project.assets.keys().cloned().collect();

    let mut missing: Vec<MissingAssetReference> = refs
        .iter()
        .filter(|(hash, _)| !pool.contains(*hash))
        .map(|(hash, labels)| MissingAssetReference {
            hash: hash.clone(),
            referenced_by: labels.iter().cloned().collect(),
        })
        .collect();
    missing.sort_by(|left, right| left.hash.cmp(&right.hash));

    AssetAudit {
        referenced: refs.len(),
        pool: pool.len(),
        project_index: project_index.len(),
        missing,
        index_without_pool: project_index.difference(&pool).cloned().collect(),
        unindexed_pool: pool.difference(&project_index).cloned().collect(),
        unreferenced_pool: pool
            .iter()
            .filter(|hash| !refs.contains_key(*hash))
            .cloned()
            .collect(),
    }
}

// 九语运行时提示串（T-FIX-2006677）。
//
// 运行时提示串**不走 `.po`**：Rust 代码调不了 Slint 编译期宏 `@tr`，且
// `i18n_coverage` 判据②要求 `.po` 的 msgid 集合与 `@tr` 调用点集合精确相等
// —— 只进词表、无调用点的条目是孤儿条，会打红该判据；运行时也没有任何代码会
// 查它们。故此处沿用仓内既有模式（`automation` 的九语模板表）：九语模板按 [`Language::ALL`] 顺序排，`{1}`…
// 占位由 [`fill`] 填，调用方传 [`current_language()`]（`host.rs`）。
// 中文（源语言）模板与 [`fmt::Display`] 的原文逐字一致，见
// `tests::upgrade_prompt_zh_matches_display_verbatim`。
// `Display` 本身不动：CLI 诊断口径与钉住它的判据（`tests/open_project_file.rs`
// 的升级提示断言）继续读原文。
fn fill(template: &str, args: &[&str]) -> String {
    let mut text = template.to_owned();
    for (index, arg) in args.iter().enumerate() {
        text = text.replace(&format!("{{{}}}", index + 1), arg);
    }
    text
}

/// [`Language::ALL`] 里的下标（认不出的语言退回源语言，与
/// `host::current_language` 同款）。
fn language_index(lang: Language) -> usize {
    Language::ALL
        .iter()
        .position(|candidate| *candidate == lang)
        .unwrap_or(0)
}

/// 升级提示 · 工程版本过新（`{1}` = 工程版本，`{2}` = 当前程序支持到，`{3}` = 升级地址）。
const UPGRADE_PROMPT_SCHEMA_TOO_NEW_IN: [&str; 9] = [
    "这个工程由更新版本的 Yeban 写入（工程版本 {1}，当前程序支持到 {2}）。请升级 Yeban 后重新打开；下载/检查更新: {3}。本程序没有强行用旧版本改写它，当前文件未修改（避免丢掉新版本字段）。",
    "This project was written by a newer version of Yeban (project version {1}; this build supports up to {2}). Please upgrade Yeban and reopen it; download / check for updates: {3}. This build did not rewrite the file with an older version, and the file is unchanged (so no newer-version fields are lost).",
    "Ce projet a été écrit par une version plus récente de Yeban (version du projet {1} ; cette compilation prend en charge jusqu'à {2}). Veuillez mettre Yeban à jour puis le rouvrir ; télécharger / vérifier les mises à jour : {3}. Cette compilation n'a pas réécrit le fichier avec une version plus ancienne et le fichier n'a pas été modifié (pour ne pas perdre les champs de la nouvelle version).",
    "Este proyecto fue escrito por una versión más nueva de Yeban (versión del proyecto {1}; esta compilación admite hasta {2}). Actualice Yeban y vuelva a abrirlo; descargar / buscar actualizaciones: {3}. Esta compilación no reescribió el archivo con una versión anterior y el archivo no se modificó (para no perder los campos de la versión nueva).",
    "Este projeto foi escrito por uma versão mais nova do Yeban (versão do projeto {1}; esta compilação admite até {2}). Atualize o Yeban e reabra-o; baixar / verificar atualizações: {3}. Esta compilação não regravou o arquivo com uma versão anterior e o arquivo não foi modificado (para não perder os campos da versão nova).",
    "このプロジェクトは新しいバージョンの Yeban で書かれています（プロジェクトバージョン {1}、このビルドが対応するのは {2} まで）。Yeban をアップグレードしてから再度開いてください。ダウンロード / 更新の確認：{3}。このビルドが古いバージョンでファイルを書き換えることはなく、ファイルは変更されていません（新しいバージョンのフィールドを失わないため）。",
    "이 프로젝트는 더 새로운 버전의 Yeban으로 작성되었습니다(프로젝트 버전 {1}, 이 빌드는 {2}까지 지원). Yeban을 업그레이드한 뒤 다시 열어 주세요. 다운로드 / 업데이트 확인: {3}. 이 빌드는 구버전으로 파일을 다시 쓰지 않았으며 파일은 변경되지 않았습니다(새 버전 필드를 잃지 않기 위함).",
    "Этот проект записан более новой версией Yeban (версия проекта {1}; эта сборка поддерживает до {2}). Обновите Yeban и откройте файл снова; скачать / проверить обновления: {3}. Эта сборка не перезаписывала файл более старой версией, и файл не изменён (чтобы не потерять поля новой версии).",
    "Dieses Projekt wurde mit einer neueren Version von Yeban geschrieben (Projektversion {1}; dieser Build unterstützt bis {2}). Bitte aktualisieren Sie Yeban und öffnen Sie es erneut; Download / auf Updates prüfen: {3}. Dieser Build hat die Datei nicht mit einer älteren Version umgeschrieben und die Datei wurde nicht verändert (damit keine Felder der neueren Version verloren gehen).",
];

/// 升级提示 · 读取器太旧（`{1}` = 要求达到的读取器版本，`{2}` = 当前读取器，`{3}` = 升级地址）。
const UPGRADE_PROMPT_READER_TOO_OLD_IN: [&str; 9] = [
    "这个工程要求读取器版本达到 {1}，当前读取器是 {2}。请升级 Yeban 到支持该工程的版本后重新打开；下载/检查更新: {3}。本程序没有强行用旧版本改写它，当前文件未修改（避免丢掉新版本字段）。",
    "This project requires reader version {1}; the current reader is {2}. Please upgrade Yeban to a version that supports this project and reopen it; download / check for updates: {3}. This build did not rewrite the file with an older version, and the file is unchanged (so no newer-version fields are lost).",
    "Ce projet exige la version de lecteur {1} ; le lecteur actuel est {2}. Veuillez mettre Yeban à jour vers une version prenant en charge ce projet puis le rouvrir ; télécharger / vérifier les mises à jour : {3}. Cette compilation n'a pas réécrit le fichier avec une version plus ancienne et le fichier n'a pas été modifié (pour ne pas perdre les champs de la nouvelle version).",
    "Este proyecto exige la versión de lector {1}; el lector actual es {2}. Actualice Yeban a una versión que admita este proyecto y vuelva a abrirlo; descargar / buscar actualizaciones: {3}. Esta compilación no reescribió el archivo con una versión anterior y el archivo no se modificó (para no perder los campos de la versión nueva).",
    "Este projeto exige a versão de leitor {1}; o leitor atual é {2}. Atualize o Yeban para uma versão que admita este projeto e reabra-o; baixar / verificar atualizações: {3}. Esta compilação não regravou o arquivo com uma versão anterior e o arquivo não foi modificado (para não perder os campos da versão nova).",
    "このプロジェクトはリーダーバージョン {1} を要求します。現在のリーダーは {2} です。対応するバージョンの Yeban にアップグレードしてから再度開いてください。ダウンロード / 更新の確認：{3}。このビルドが古いバージョンでファイルを書き換えることはなく、ファイルは変更されていません（新しいバージョンのフィールドを失わないため）。",
    "이 프로젝트는 리더 버전 {1}을(를) 요구합니다. 현재 리더는 {2}입니다. 이 프로젝트를 지원하는 버전의 Yeban으로 업그레이드한 뒤 다시 열어 주세요. 다운로드 / 업데이트 확인: {3}. 이 빌드는 구버전으로 파일을 다시 쓰지 않았으며 파일은 변경되지 않았습니다(새 버전 필드를 잃지 않기 위함).",
    "Этому проекту требуется версия программы чтения {1}; текущая программа чтения — {2}. Обновите Yeban до версии, поддерживающей этот проект, и откройте файл снова; скачать / проверить обновления: {3}. Эта сборка не перезаписывала файл более старой версией, и файл не изменён (чтобы не потерять поля новой версии).",
    "Dieses Projekt verlangt Leserversion {1}; der aktuelle Leser ist {2}. Bitte aktualisieren Sie Yeban auf eine Version, die dieses Projekt unterstützt, und öffnen Sie es erneut; Download / auf Updates prüfen: {3}. Dieser Build hat die Datei nicht mit einer älteren Version umgeschrieben und die Datei wurde nicht verändert (damit keine Felder der neueren Version verloren gehen).",
];

/// 兼容提示 · 写入方一行（`{1}` = 写入构建，`{2}` = 当前构建，`{3}` = schema_version，`{4}` = 读取器支持到）。
const COMPAT_WRITER_IN: [&str; 9] = [
    "工程由 `{1}` 写入（当前构建 `{2}`）；schema_version={3}（读取器支持到 {4}），按原 schema 读取，未做字段迁移",
    "Project written by `{1}` (current build `{2}`); schema_version={3} (reader supports up to {4}); read with the original schema, no field migration",
    "Projet écrit par `{1}` (compilation actuelle `{2}`) ; schema_version={3} (lecteur pris en charge jusqu'à {4}) ; lu avec le schéma d'origine, sans migration de champs",
    "Proyecto escrito por `{1}` (compilación actual `{2}`); schema_version={3} (lector admitido hasta {4}); leído con el esquema original, sin migración de campos",
    "Projeto escrito por `{1}` (compilação atual `{2}`); schema_version={3} (leitor admitido até {4}); lido com o esquema original, sem migração de campos",
    "`{1}` によって書かれたプロジェクト（現在のビルド `{2}`）；schema_version={3}（リーダーは {4} まで対応）；元のスキーマで読み込み、フィールドの移行なし",
    "`{1}` 빌드가 쓴 프로젝트(현재 빌드 `{2}`); schema_version={3}(리더는 {4}까지 지원); 원래 스키마대로 읽었으며 필드 이관 없음",
    "Проект записан сборкой `{1}` (текущая сборка `{2}`); schema_version={3} (программа чтения поддерживает до {4}); прочитан с исходной схемой, без миграции полей",
    "Projekt geschrieben von `{1}` (aktueller Build `{2}`); schema_version={3} (Leser unterstützt bis {4}); mit dem ursprünglichen Schema gelesen, keine Feldmigration",
];

/// 兼容提示 · 迁移/补登一行（`{1}` = 项数，`{2}` = 逐条内容）。
const COMPAT_NOTES_IN: [&str; 9] = [
    "装载时自动迁移/补登 {1} 项：{2}",
    "Automatic migration / back-fill on load: {1} items: {2}",
    "Migration / complément automatique au chargement : {1} éléments : {2}",
    "Migración / relleno automático al cargar: {1} elementos: {2}",
    "Migração / preenchimento automático ao carregar: {1} itens: {2}",
    "読み込み時の自動移行 / 補完：{1} 件：{2}",
    "불러올 때 자동 이관 / 보충: {1}개 항목: {2}",
    "Автоматическая миграция / дополнение при загрузке: {1} шт.: {2}",
    "Automatische Migration / Nachpflege beim Laden: {1} Einträge: {2}",
];

/// 兼容提示 · 外层包装（`{1}` = 各行内容以“。”连接）。
const COMPAT_WRAPPER_IN: [&str; 9] = [
    "旧版工程兼容提示：{1}。原文件未被改写；下次保存会把迁移后的内容一并写出。",
    "Legacy project compatibility notice: {1}. The original file was not rewritten; the migrated content will be written out together on the next save.",
    "Avis de compatibilité de projet ancien : {1}. Le fichier d'origine n'a pas été réécrit ; le contenu migré sera écrit en même temps à la prochaine sauvegarde.",
    "Aviso de compatibilidad de proyecto antiguo: {1}. El archivo original no se reescribió; el contenido migrado se escribirá junto con el próximo guardado.",
    "Aviso de compatibilidade de projeto antigo: {1}. O arquivo original não foi regravado; o conteúdo migrado será escrito junto no próximo salvamento.",
    "旧版プロジェクト互換性の注意：{1}。元のファイルは書き換えられていません。移行後の内容は次回保存時にまとめて書き出されます。",
    "구버전 프로젝트 호환 안내: {1}. 원본 파일은 다시 쓰이지 않았습니다. 이관된 내용은 다음 저장 때 함께 기록됩니다.",
    "Уведомление о совместимости со старым проектом: {1}. Исходный файл не перезаписан; перенесённое содержимое будет записано вместе с ним при следующем сохранении.",
    "Kompatibilitätshinweis für Altprojekte: {1}. Die Originaldatei wurde nicht umgeschrieben; der migrierte Inhalt wird beim nächsten Speichern mitgeschrieben.",
];

/// GUI 打开失败的**外层包装句**（`{1}` = 路径，`{2}` = `describe_open_error_in` 的正文）。
///
/// 三处 GUI 拼装（`host.rs` 的同步打开、启动选择器后台读、常规后台打开）共用
/// 本表；中文模板与旧输出逐字相同：
/// `打开 \`{path}\` 失败（当前工程一位没动）: {error}`。CLI 诊断与 `Display` 不动。
const OPEN_FAILED_WRAPPER_IN: [&str; 9] = [
    "打开 `{1}` 失败（当前工程一位没动）: {2}",
    "Failed to open `{1}` (the current project was not changed at all): {2}",
    "Échec de l’ouverture de « {1} » (le projet actuel n’a pas été modifié du tout) : {2}",
    "No se pudo abrir `{1}` (el proyecto actual no se ha modificado en absoluto): {2}",
    "Falha ao abrir `{1}` (o projeto atual não foi alterado de forma alguma): {2}",
    "`{1}` を開けませんでした（現在のプロジェクトはまったく変更されていません）：{2}",
    "`{1}`을(를) 열지 못했습니다(현재 프로젝트는 전혀 변경되지 않았습니다): {2}",
    "Не удалось открыть `{1}` (текущий проект не изменён ни на байт): {2}",
    "`{1}` konnte nicht geöffnet werden (das aktuelle Projekt wurde überhaupt nicht verändert): {2}",
];

/// 打开失败的错误按当前界面语言写给用户看（T-FIX-2006677）。
///
/// 只有“工程版本过新”两档走九语模板；其余错误原样返回 [`fmt::Display`] 文本
/// （诊断类文案按口径不翻译，CLI 与钉住 `Display` 的判据继续读原文）。
/// 调用方是 GUI 打开失败的三处消息拼装（`host.rs`），传
/// [`current_language()`]（`host.rs`）；`Display` 本身不动。
#[must_use]
pub fn describe_open_error_in(error: &OpenError, lang: Language) -> String {
    let Some((kind, required, supported)) = error.version_too_new() else {
        return error.to_string();
    };
    let index = language_index(lang);
    let required = required.to_string();
    let supported = supported.to_string();
    match kind {
        VersionTooNewKind::SchemaTooNew => fill(
            UPGRADE_PROMPT_SCHEMA_TOO_NEW_IN[index],
            &[&required, &supported, UPGRADE_URL],
        ),
        VersionTooNewKind::ReaderTooOld => fill(
            UPGRADE_PROMPT_READER_TOO_OLD_IN[index],
            &[&required, &supported, UPGRADE_URL],
        ),
    }
}

/// GUI 打开失败的完整消息：本地化包装句 + 本地化正文（T-FIX-2006886）。
///
/// 包装句与正文**同语言**；中文与旧版逐字一致。`Display` 与 CLI 诊断口径不动。
#[must_use]
pub fn open_failure_message_in(path: &Path, error: &OpenError, lang: Language) -> String {
    let index = language_index(lang);
    let path = path.display().to_string();
    let detail = describe_open_error_in(error, lang);
    fill(OPEN_FAILED_WRAPPER_IN[index], &[&path, &detail])
}

/// 打开旧版工程时**必须可见**的版本 / 迁移说明（T-FIX-2003921）。
///
/// 返回 `Some` 的两类情形，都是此前会被静默吞掉的：
/// 1. `writer_version` 与当前构建不同 —— 工程由别的构建写入（更旧或更新都可能），
///    至少要让用户知道"这份工程不是本版本存的"；schema 相同就说明按 schema 1
///    原样读取，没有字段迁移。
/// 2. `load_notes` 非空 —— 打开时**已经发生了**自动迁移/补登（例如
///    `project.assets` 缺索引、按资产池字节补登）。`load_notes` 是那条迁移的
///    唯一书面记录；GUI 此前在 `archive` 换手时把它丢掉，用户看不到"文件在内存里
///    已经被改过、下次保存会写出补登结果"。
///
/// 文案里明确三件事：谁写的 / 迁移了几项 / 文件本身是否已被改写。⛔ 不把
/// "兼容打开"说成"已升级文件"，也不把自动补登说成无损。
/// 文案按 `lang` 取九语模板（见本文件上方的九语表）；中文模板与旧版输出逐字一致。
#[must_use]
pub fn open_compatibility_notice(
    project: &YebanProjectV1,
    load_notes: &[String],
    lang: Language,
) -> Option<String> {
    let index = language_index(lang);
    let mut parts = Vec::new();
    if project.writer_version != DEFAULT_WRITER_VERSION {
        parts.push(fill(
            COMPAT_WRITER_IN[index],
            &[
                &project.writer_version,
                DEFAULT_WRITER_VERSION,
                &project.schema_version.to_string(),
                &READER_SCHEMA_VERSION.to_string(),
            ],
        ));
    }
    if !load_notes.is_empty() {
        parts.push(fill(
            COMPAT_NOTES_IN[index],
            &[&load_notes.len().to_string(), &load_notes.join("；")],
        ));
    }
    if parts.is_empty() {
        return None;
    }
    Some(fill(COMPAT_WRAPPER_IN[index], &[&parts.join("。")]))
}
