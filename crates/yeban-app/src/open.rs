//! 打开一个真实的 `.yeban` 文件 —— **纯函数**（字节 → 工程）+ **一个文件入口**。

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
const BACKFILLED_ASSET_LICENSE: &str = "unknown";

/// 合法 `.yeban` 文件的字节上限：**4 GiB**（`1 << 32`）。
pub const MAX_PROJECT_FILE_BYTES: u64 = 1 << 32;

/// 版本过新时给用户的下载 / 检查更新入口（T-FIX-2002212）。
pub const UPGRADE_URL: &str = "https://github.com/gradetwo/yeban/releases";

/// 打开一个 `.yeban` 文件时的可注入上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectOpenOptions {
    /// 容器层的四道上限 + 条目数上限（`[MUST-GATE-007]`）。
    pub limits: ContainerLimits,
    /// 文件字节上限（默认 [`MAX_PROJECT_FILE_BYTES`]）。
    pub max_file_bytes: u64,
    /// T-FIX-330：资产引用缺口是否升级为**打开失败**。
    pub strict_missing_assets: bool,
    /// 预制引用缺口是否升级为**打开失败**（T-FIX-806）。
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

/// GUI 打开工程的统一口径（T-FIX-2020526 / ISS-MY9ZR4Y1-4BC943）：
/// 缺失音频资产**不**升级为打开失败——与 MCP `yeban_open_project` 同口径，
/// 工程照常打开，缺失项经 [`missing_assets_notice`] 披露并给重定位入口；
/// 保存侧已有缺失资产拒绝守卫，不会把缺口静默写回文件。预制引用仍严格。
/// 所有 GUI 打开路径（运行期 / 启动器 / 模板 / 草稿恢复）共用这一份，
/// 不许各路径再手写 `strict_missing_assets: true` 漂移。
#[must_use]
pub fn gui_open_options() -> ProjectOpenOptions {
    ProjectOpenOptions {
        strict_missing_assets: false,
        strict_preset_references: true,
        ..ProjectOpenOptions::default()
    }
}

/// 打开 `.yeban` 失败的原因。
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
    MissingAsset {
        /// 首个缺失的资产哈希。
        hash: yeban_model::AssetHash,
        /// 引用该哈希的定位串（已排序）。
        referenced_by: Vec<String>,
        /// 本次打开一共缺多少个不同资产（首个之外还有几个）。
        missing_count: usize,
    },
    /// 工程轨引用了**无法解析**的预制（T-FIX-806）。
    PresetReference {
        /// 给用户看的完整原因（含缺失标识与查找位置）。
        detail: String,
    },
    /// 文件有 ZIP 结构、但被容器层拒绝：**原样**携带 `yeban-model` 的裁决。
    Container(ContainerError),
    /// 文件**不是** `.yeban` 容器（连 ZIP 结构都没有：裸 `project.json` / 随机字节 / 空文件）。
    NotAYebanContainer {
        /// 调用方给的路径。
        path: PathBuf,
        /// 容器读取器给出的原始裁决。
        container: ContainerError,
    },
}

impl OpenError {
    /// 如果这次失败是**容器层**的裁决，借出它的精确变体（压缩法 / ZIP64 / 炸弹 / 路径 …）。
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
            Self::PresetReference { detail } => write!(formatter, "预设引用校验失败: {detail}"),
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
pub fn open_project_archive(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<ProjectArchive, OpenError> {
    let (archive, _) = open_project_archive_with_audit(bytes, limits)?;
    Ok(archive)
}

/// 内部入口：只做一次 `audit_project_assets`，避免 stepwise 打开链路重复解析 `history.dag` 三次。
fn open_project_archive_with_audit(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<(ProjectArchive, AssetAudit), OpenError> {
    let archive = read_project_container(bytes, limits)?;
    finish_archive_open(archive)
}

/// 流式版内部入口（T-FIX-2020297）：条目直接读入 owned 缓冲，不整包读入，
/// 大工程打开峰值从「整包 + 资产拷贝」双份降为单份。
fn open_project_archive_from_reader_with_audit<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<(ProjectArchive, AssetAudit), OpenError> {
    let archive = yeban_model::container::read_project_container_from_reader(reader, limits)?;
    finish_archive_open(archive)
}

fn finish_archive_open(
    mut archive: ProjectArchive,
) -> Result<(ProjectArchive, AssetAudit), OpenError> {
    let backfilled = backfill_audio_index_from_pool(&mut archive);
    if backfilled > 0 {
        archive.load_notes.push(format!(
            "资产索引补登：{backfilled} 个音频片段引用的资产在 `assets/` 池里有字节、但 \
             `project.assets` 缺索引项；已按池字节补登（`byte_len` 取自池、`original_path` \
             留空、`license` = `{BACKFILLED_ASSET_LICENSE}`）。本条只改内存中的装载结果，\
             文件未被改写；下次保存会把补登后的索引一并写出。"
        ));
    }
    let audit = audit_project_assets(&archive);
    if !audit.missing.is_empty() {
        let first = &audit.missing[0];
        archive.load_notes.push(format!(
            "资产缺口：工程 / 历史引用了 {} 个不在资产池里的资产；首个 `{}`（引用: {}）。\
             本条仅为装载报告，未改动工程内容，文件未被改写",
            audit.missing.len(),
            first.hash,
            first.referenced_by.join(", ")
        ));
    }
    Ok((archive, audit))
}

/// 按资产池字节补登 `project.assets` 缺失的索引项，返回补登条数。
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
pub fn open_project_bytes(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<YebanProjectV1, OpenError> {
    Ok(open_project_archive(bytes, limits)?.project)
}

/// **入口**：从一个真实路径打开 `.yeban`，返回全保真的归档（含工程 / 历史 / 资产）。
pub fn open_project_archive_file(
    path: impl AsRef<Path>,
    options: &ProjectOpenOptions,
) -> Result<ProjectArchive, OpenError> {
    let path = path.as_ref();
    let mut file = open_capped_file(path, options.max_file_bytes)?;
    let (archive, audit) = open_project_archive_from_reader_with_audit(&mut file, &options.limits)?;
    if options.strict_preset_references {
        validate_preset_references(&archive)?;
    }
    if options.strict_missing_assets
        && let Some(first) = audit.missing.first()
    {
        return Err(OpenError::MissingAsset {
            hash: first.hash.clone(),
            referenced_by: first.referenced_by.clone(),
            missing_count: audit.missing.len(),
        });
    }
    Ok(archive)
}

/// 打开文件并做尺寸闸门（流式打开用；内容由 reader 入口按条读取）。
fn open_capped_file(path: &Path, max_file_bytes: u64) -> Result<std::fs::File, OpenError> {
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
    if path.is_dir() {
        return Err(OpenError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::IsADirectory,
                "path is a directory, not a file",
            ),
        });
    }
    std::fs::File::open(path).map_err(|source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// 探文件头 ZIP 签名（错误分类用；reader 入口自行 seek，不受影响）。
fn file_has_zip_signature(file: &mut std::fs::File) -> bool {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut head = [0u8; 4];
    let ok = file.seek(SeekFrom::Start(0)).is_ok() && file.read_exact(&mut head).is_ok();
    ok && has_zip_signature(&head)
}

/// `--open` 报告里 `format=` 的**唯一**取值。
pub const DOCUMENT_FORMAT: &str = yeban_model::container::DOCUMENT_FORMAT;

/// 一个**被引用却不在资产池**里的资产（T-FIX-330）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingAssetReference {
    /// 缺失的 CAS 哈希。
    pub hash: yeban_model::AssetHash,
    /// 谁引用了它（已排序，便于稳定比较与回执）。
    pub referenced_by: Vec<String>,
}

/// 一次打开时的**跨层资产核对**读数（T-FIX-330）。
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenLoadPhase {
    /// 正在读盘（`read_capped` 整文件读；`file_bytes` 只有读完那一刻是 `Some`）。
    Reading,
    /// 正在解码容器（ZIP 解包 + `project.json` 解析）。
    Decoding,
    /// 正在核对资产（严格模式下缺资产直接拒绝）。
    Auditing,
    /// 正在建视图（装载已交回 UI 线程，换入/投影进行中；T-FIX-2016290）。
    BuildingView,
}

/// **命令行的打开入口**：只接受 `.yeban` 容器。
pub fn open_project_document_file(
    path: impl AsRef<Path>,
    options: &ProjectOpenOptions,
) -> Result<OpenedProject, OpenError> {
    let path = path.as_ref();
    let never_cancelled = std::sync::atomic::AtomicBool::new(false);
    match open_project_document_file_stepwise(path, options, &never_cancelled, &mut |_, _, _| {}) {
        Ok(Some(opened)) => Ok(opened),
        Ok(None) => unreachable!("单调用入口的取消标志永不置位，分步返回 None 不可能到达这里"),
        Err(error) => Err(error),
    }
}

/// 分步打开（后台线程用）：与 [`open_project_document_file`] **同一段**组合，
pub(crate) fn open_project_document_file_stepwise(
    path: &Path,
    options: &ProjectOpenOptions,
    cancelled: &std::sync::atomic::AtomicBool,
    on_phase: &mut dyn FnMut(OpenLoadPhase, f32, Option<u64>),
) -> Result<Option<OpenedProject>, OpenError> {
    on_phase(OpenLoadPhase::Reading, 0.0, None);
    // T-FIX-2020297：流式打开，不再整包读入后与资产拷贝双份驻留。
    let mut file = open_capped_file(path, options.max_file_bytes)?;
    let file_bytes = file.metadata().map(|meta| meta.len()).unwrap_or_default();
    let zip_signature = file_has_zip_signature(&mut file);
    on_phase(OpenLoadPhase::Reading, 0.3, Some(file_bytes));
    if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(None);
    }
    on_phase(OpenLoadPhase::Decoding, 0.55, Some(file_bytes));
    let (archive, asset_audit) =
        match open_project_archive_from_reader_with_audit(&mut file, &options.limits) {
            Ok(pair) => pair,
            Err(OpenError::Container(container)) if !zip_signature => {
                return Err(OpenError::NotAYebanContainer {
                    path: path.to_path_buf(),
                    container,
                });
            }
            Err(other) => return Err(other),
        };
    if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(None);
    }
    on_phase(OpenLoadPhase::Auditing, 0.85, Some(file_bytes));
    if options.strict_preset_references {
        validate_preset_references(&archive)?;
    }
    if options.strict_missing_assets
        && let Some(first) = asset_audit.missing.first()
    {
        return Err(OpenError::MissingAsset {
            hash: first.hash.clone(),
            referenced_by: first.referenced_by.clone(),
            missing_count: asset_audit.missing.len(),
        });
    }
    Ok(Some(OpenedProject {
        archive,
        file_bytes,
        asset_audit,
    }))
}

/// 这份字节有没有 ZIP 结构（三种签名：local header / EOCD / data descriptor）。
fn has_zip_signature(bytes: &[u8]) -> bool {
    const SIGNATURES: [&[u8; 4]; 3] = [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"];
    SIGNATURES
        .iter()
        .any(|signature| bytes.starts_with(signature.as_slice()))
}

/// 打开时校验 `track.preset` 的全部引用（T-FIX-806）。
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
                detail: format!("内嵌预设条目名非法：`{entry_name}`"),
            })
        );
        let preset = Preset::parse(bytes).map_err(|error| OpenError::PresetReference {
            detail: format!("内嵌预设 `{id}` 解析失败：{error}"),
        })?;
        if preset.id != id {
            return Err(OpenError::PresetReference {
                detail: format!(
                    "内嵌预设条目 `{entry_name}` 里的标识是 `{}`，与条目名不符",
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
                detail: format!("用户预设 `{id}` 超过读取上限 {USER_PRESET_READ_MAX_BYTES} 字节"),
            })
        } else {
            std::fs::read(&path).map_err(|_| OpenError::PresetReference {
                detail: format!(
                    "缺用户预设 `{id}`（用户库里没有 {}），拒绝静默回干声",
                    path.display()
                ),
            })
        }?;
        Preset::parse(&bytes).map_err(|error| OpenError::PresetReference {
            detail: format!("用户预设 `{id}` 损坏：{error}"),
        })?;
    }
    Ok(())
}

/// **任务书点名的入口**：`open_project_file(path) -> Result<YebanProjectV1, OpenError>`。
pub fn open_project_file(path: impl AsRef<Path>) -> Result<YebanProjectV1, OpenError> {
    let archive = open_project_archive_file(path, &ProjectOpenOptions::default())?;
    Ok(archive.project)
}

/// 收集一个归档里所有**必须能从资产池取到字节**的引用（单一定义在
/// `yeban_model::asset_audit`，与 MCP / GUI 未引用资产读数与清理共用）。
fn collect_asset_references(
    archive: &ProjectArchive,
) -> BTreeMap<yeban_model::AssetHash, BTreeSet<String>> {
    let graph = yeban_model::decode_history_dag(&archive.history_dag)
        .ok()
        .flatten();
    yeban_model::asset_audit::referenced_asset_hashes(&archive.project, graph.as_ref())
}

/// 把审计出的缺口升级成**打开失败**；`None` 表示没有缺口。
/// **跨层资产核对**：枚举工程 / 历史里的可解析引用，与容器资产池做双向差集。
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

fn fill(template: &str, args: &[&str]) -> String {
    let mut text = template.to_owned();
    for (index, arg) in args.iter().enumerate() {
        text = text.replace(&format!("{{{}}}", index + 1), arg);
    }
    text
}

/// [`Language::ALL`] 里的下标（认不出的语言退回源语言，与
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

/// 兼容提示 · 装载处理一行（`{1}` = 项数，`{2}` = 逐条内容）。
const COMPAT_NOTES_IN: [&str; 9] = [
    "装载时自动处理 {1} 项：{2}",
    "Automatic handling on load: {1} items: {2}",
    "Traitement automatique au chargement : {1} éléments : {2}",
    "Procesamiento automático al cargar: {1} elementos: {2}",
    "Processamento automático ao carregar: {1} itens: {2}",
    "読み込み時の自動処理：{1} 件：{2}",
    "불러올 때 자동 처리: {1}개 항목: {2}",
    "Автоматическая обработка при загрузке: {1} шт.: {2}",
    "Automatische Verarbeitung beim Laden: {1} Einträge: {2}",
];

/// 装载提示 · 外层包装（中性命名：资产缺口与版本无关，不冒充旧版兼容问题）（`{1}` = 各行内容以“。”连接）。
const COMPAT_WRAPPER_IN: [&str; 9] = [
    "工程装载提示：{1}。原文件未被改写；下次保存会把处理后的内容一并写出。",
    "Project load notice: {1}. The original file was not rewritten; the handled content will be written out together on the next save.",
    "Avis de chargement du projet : {1}. Le fichier d'origine n'a pas été réécrit ; le contenu traité sera écrit en même temps à la prochaine sauvegarde.",
    "Aviso de carga del proyecto: {1}. El archivo original no se reescribió; el contenido procesado se escribirá junto con el próximo guardado.",
    "Aviso de carregamento do projeto: {1}. O arquivo original não foi regravado; o conteúdo processado será gravado junto no próximo salvamento.",
    "プロジェクト読み込みの注意：{1}。元のファイルは書き換えられていません。処理後の内容は次回保存時にまとめて書き出されます。",
    "프로젝트 불러오기 안내: {1}. 원본 파일은 다시 쓰이지 않았습니다. 처리된 내용은 다음 저장 때 함께 기록됩니다.",
    "Уведомление о загрузке проекта: {1}. Исходный файл не перезаписан; обработанное содержимое будет записано вместе с ним при следующем сохранении.",
    "Hinweis zum Laden des Projekts: {1}. Die Originaldatei wurde nicht umgeschrieben; der aufbereitete Inhalt wird beim nächsten Speichern mitgeschrieben.",
];

/// GUI 打开失败的**外层包装句**（`{1}` = 路径，`{2}` = `describe_open_error_in` 的正文）。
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

/// 打开失败 · 文件不存在（T-FIX-2019583：直白说法 + 下一步）。
const OPEN_NOT_FOUND_IN: [&str; 9] = [
    "找不到这个文件，它可能已被移动或删除。请检查路径是否正确，或从「文件」菜单重新打开工程。",
    "This file could not be found. It may have been moved or deleted. Check that the path is correct, or open a project from the File menu.",
    "Ce fichier est introuvable. Il a peut-être été déplacé ou supprimé. Vérifiez le chemin, ou ouvrez un projet depuis le menu Fichier.",
    "No se encontró este archivo. Puede que se haya movido o eliminado. Compruebe la ruta o abra un proyecto desde el menú Archivo.",
    "Este arquivo não foi encontrado. Ele pode ter sido movido ou excluído. Verifique o caminho ou abra um projeto pelo menu Arquivo.",
    "このファイルが見つかりません。移動または削除された可能性があります。パスを確認するか、「ファイル」メニューからプロジェクトを開いてください。",
    "이 파일을 찾을 수 없습니다. 이동되었거나 삭제되었을 수 있습니다. 경로를 확인하거나 「파일」 메뉴에서 프로젝트를 열어 주세요.",
    "Файл не найден. Возможно, он был перемещён или удалён. Проверьте путь или откройте проект через меню «Файл».",
    "Diese Datei wurde nicht gefunden. Sie wurde möglicherweise verschoben oder gelöscht. Prüfen Sie den Pfad oder öffnen Sie ein Projekt über das Menü „Datei“.",
];

/// 打开失败 · 读文件失败（`{1}` = 系统给出的原因）。
const OPEN_IO_FAILED_IN: [&str; 9] = [
    "读不了这个文件（{1}）。请确认文件可读、磁盘可用后重试，或从「文件」菜单打开其他工程。",
    "This file could not be read ({1}). Make sure the file is readable and the disk is available, then try again, or open another project from the File menu.",
    "Ce fichier n’a pas pu être lu ({1}). Vérifiez que le fichier est lisible et le disque disponible, puis réessayez, ou ouvrez un autre projet depuis le menu Fichier.",
    "No se pudo leer este archivo ({1}). Compruebe que el archivo se puede leer y el disco está disponible, inténtelo de nuevo o abra otro proyecto desde el menú Archivo.",
    "Não foi possível ler este arquivo ({1}). Verifique se o arquivo pode ser lido e o disco está disponível, tente de novo ou abra outro projeto pelo menu Arquivo.",
    "このファイルを読み取れませんでした（{1}）。ファイルが読み取り可能でディスクが利用できるか確認して再試行するか、「ファイル」メニューから別のプロジェクトを開いてください。",
    "이 파일을 읽을 수 없습니다({1}). 파일을 읽을 수 있고 디스크를 사용할 수 있는지 확인한 뒤 다시 시도하거나, 「파일」 메뉴에서 다른 프로젝트를 열어 주세요.",
    "Не удалось прочитать файл ({1}). Убедитесь, что файл доступен для чтения, а диск доступен, повторите попытку или откройте другой проект через меню «Файл».",
    "Diese Datei konnte nicht gelesen werden ({1}). Stellen Sie sicher, dass die Datei lesbar und das Laufwerk verfügbar ist, versuchen Sie es erneut oder öffnen Sie ein anderes Projekt über das Menü „Datei“.",
];

/// 打开失败 · 不是 `.yeban` 工程文件（解析细节只进诊断日志，T-FIX-2019583）。
const OPEN_NOT_CONTAINER_IN: [&str; 9] = [
    "这不是 Yeban 工程文件（.yeban），无法打开。请确认选对了文件，或从「文件」菜单打开 .yeban 工程。详细原因已写入日志。",
    "This is not a Yeban project file (.yeban), so it cannot be opened. Make sure you picked the right file, or open a .yeban project from the File menu. Details were written to the log.",
    "Ce n’est pas un fichier de projet Yeban (.yeban), il ne peut donc pas être ouvert. Vérifiez que vous avez choisi le bon fichier, ou ouvrez un projet .yeban depuis le menu Fichier. Les détails ont été écrits dans le journal.",
    "Este no es un archivo de proyecto de Yeban (.yeban), así que no se puede abrir. Compruebe que eligió el archivo correcto o abra un proyecto .yeban desde el menú Archivo. Los detalles se escribieron en el registro.",
    "Este não é um arquivo de projeto do Yeban (.yeban), por isso não pode ser aberto. Verifique se escolheu o arquivo certo ou abra um projeto .yeban pelo menu Arquivo. Os detalhes foram gravados no registro.",
    "これは Yeban プロジェクトファイル（.yeban）ではないため開けません。正しいファイルを選んだか確認するか、「ファイル」メニューから .yeban プロジェクトを開いてください。詳細はログに書き込まれました。",
    "Yeban 프로젝트 파일(.yeban)이 아니어서 열 수 없습니다. 올바른 파일을 선택했는지 확인하거나 「파일」 메뉴에서 .yeban 프로젝트를 열어 주세요. 자세한 내용은 로그에 기록되었습니다.",
    "Это не файл проекта Yeban (.yeban), поэтому его нельзя открыть. Убедитесь, что выбран правильный файл, или откройте проект .yeban через меню «Файл». Подробности записаны в журнал.",
    "Dies ist keine Yeban-Projektdatei (.yeban) und kann daher nicht geöffnet werden. Stellen Sie sicher, dass Sie die richtige Datei gewählt haben, oder öffnen Sie ein .yeban-Projekt über das Menü „Datei“. Einzelheiten wurden ins Protokoll geschrieben.",
];

/// 打开失败 · 工程条目或总体积超出安全上限（`{1}` = 实际大小，`{2}` = 上限；T-FIX-20261230）。
const OPEN_CONTAINER_TOO_LARGE_IN: [&str; 9] = [
    "这个工程文件超出单条目或总解压体积上限（实际 {1} 字节，上限 {2} 字节），并非文件损坏，当前工程未被改动。请将超大外部素材改用外链/精简格式，或使用支持更大上限的构建打开。详细原因已写入日志。",
    "This project file exceeds the single-entry or total uncompressed size limit ({1} bytes actual, {2} bytes limit). The file is not corrupted, and the current project was not changed. Consider referencing very large media externally or using a more compact format. Details were written to the log.",
    "Ce fichier de projet dépasse la limite de taille décompressée (réel {1} octets, limite {2} octets). Le fichier n’est pas corrompu et le projet actuel n’a pas été modifié. Envisagez de référencer les médias très volumineux en externe. Les détails ont été écrits dans le journal.",
    "Este archivo de proyecto supera el límite de tamaño descomprimido ({1} bytes reales, límite {2} bytes). El archivo no está dañado y el proyecto actual no se ha modificado. Considere referenciar los archivos muy grandes externamente. Los detalles se escribieron en el registro.",
    "Este arquivo de projeto excede o limite de tamanho descompactado ({1} bytes reais, limite {2} bytes). O arquivo não está corrompido e o projeto atual não foi alterado. Considere referenciar mídias muito grandes externamente. Os detalhes foram gravados no registro.",
    "このプロジェクトファイルは展開後サイズの上限を超えています（実際 {1} バイト、上限 {2} バイト）。ファイルは破損しておらず、現在のプロジェクトは変更されていません。非常に大きい素材は外部参照や軽量形式の利用をご検討ください。詳細はログに書き込まれました。",
    "이 프로젝트 파일은 압축 해제 크기 한도를 초과했습니다(실제 {1}바이트, 한도 {2}바이트). 파일은 손상되지 않았으며 현재 프로젝트는 변경되지 않았습니다. 매우 큰 미디어는 외부 참조 또는 압축 형식 사용을 검토하세요. 자세한 내용은 로그에 기록되었습니다.",
    "Этот файл проекта превышает предел распакованного размера ({1} байт фактически, предел {2} байт). Файл не повреждён, текущий проект не изменён. Рассмотрите внешнюю ссылку на очень крупные медиафайлы. Подробности записаны в журнал.",
    "Diese Projektdatei überschreitet das Limit der entpackten Größe ({1} Bytes tatsächlich, Limit {2} Bytes). Die Datei ist nicht beschädigt und das aktuelle Projekt wurde nicht verändert. Erwägen Sie externe Referenzen für sehr große Medien. Einzelheiten wurden ins Protokoll geschrieben.",
];

/// 打开失败 · 工程文件损坏/不完整（容器裁决细节只进诊断日志，T-FIX-2019583）。
const OPEN_CONTAINER_REJECTED_IN: [&str; 9] = [
    "这个工程文件损坏或不完整，无法打开。系统不会自动生成备份；若同目录有完好的自动保存草稿，恢复面板会列出它。从「文件」菜单打开其他工程也可以。详细原因已写入日志。",
    "This project file is damaged or incomplete and cannot be opened. No backup is generated automatically; if a complete autosave draft sits beside it, the recovery panel will list it. You can also open another project from the File menu. Details were written to the log.",
    "Ce fichier de projet est endommagé ou incomplet et ne peut pas être ouvert. Aucune copie de sauvegarde n’est générée automatiquement ; si un brouillon de sauvegarde automatique complet se trouve à côté, le panneau de récupération le listera. Vous pouvez aussi ouvrir un autre projet depuis le menu Fichier. Les détails ont été écrits dans le journal.",
    "Este archivo de proyecto está dañado o incompleto y no se puede abrir. No se genera ninguna copia de seguridad automáticamente; si junto a él hay un borrador de guardado automático completo, el panel de recuperación lo mostrará. También puede abrir otro proyecto desde el menú Archivo. Los detalles se escribieron en el registro.",
    "Este arquivo de projeto está danificado ou incompleto e não pode ser aberto. Nenhuma cópia de segurança é gerada automaticamente; se houver um rascunho completo de salvamento automático ao lado, o painel de recuperação o listará. Você também pode abrir outro projeto pelo menu Arquivo. Os detalhes foram gravados no registro.",
    "このプロジェクトファイルは破損しているか不完全なため開けません。バックアップは自動生成されません。同じフォルダに完全な自動保存ドラフトがあれば、復元パネルに表示されます。「ファイル」メニューから別のプロジェクトを開くこともできます。詳細はログに書き込まれました。",
    "이 프로젝트 파일이 손상되었거나 불완전하여 열 수 없습니다. 백업은 자동으로 생성되지 않습니다. 같은 폴더에 완전한 자동 저장 초안이 있으면 복구 패널에 표시됩니다. 「파일」 메뉴에서 다른 프로젝트를 열 수도 있습니다. 자세한 내용은 로그에 기록되었습니다.",
    "Файл проекта повреждён или неполон, открыть его нельзя. Резервная копия автоматически не создаётся; если рядом есть целый черновик автосохранения, панель восстановления его покажет. Можно также открыть другой проект через меню «Файл». Подробности записаны в журнал.",
    "Diese Projektdatei ist beschädigt oder unvollständig und kann nicht geöffnet werden. Es wird keine Sicherungskopie automatisch erstellt; liegt daneben ein vollständiger Autosave-Entwurf, listet ihn das Wiederherstellungsfeld. Sie können auch ein anderes Projekt über das Menü „Datei“ öffnen. Einzelheiten wurden ins Protokoll geschrieben.",
];

/// 打开失败 · 同目录有完好草稿时点名（`{1}` = 草稿路径，T-FIX-2020117 F1）。
const OPEN_DRAFT_AVAILABLE_IN: [&str; 9] = [
    "同目录有一份完好的自动保存草稿 {1}，已在恢复面板列出，可从面板恢复这份草稿。",
    "A complete autosave draft sits beside it: {1}. It is listed in the recovery panel, where you can restore it.",
    "Un brouillon de sauvegarde automatique complet se trouve à côté : {1}. Il est listé dans le panneau de récupération, où vous pouvez le restaurer.",
    "Junto a él hay un borrador de guardado automático completo: {1}. Aparece en el panel de recuperación, desde donde puede restaurarlo.",
    "Ao lado há um rascunho completo de salvamento automático: {1}. Ele está listado no painel de recuperação, onde você pode restaurá-lo.",
    "同じフォルダに完全な自動保存ドラフト {1} があります。復元パネルに表示されているので、そこから復元できます。",
    "같은 폴더에 완전한 자동 저장 초안 {1} 이(가) 있습니다. 복구 패널에 표시되어 있으니 거기서 복구할 수 있습니다.",
    "Рядом есть целый черновик автосохранения: {1}. Он показан в панели восстановления, оттуда его можно восстановить.",
    "Daneben liegt ein vollständiger Autosave-Entwurf: {1}. Er steht im Wiederherstellungsfeld und kann dort wiederhergestellt werden.",
];

/// 打开失败 · 同目录有轮换 `.bak` 备份时点名（`{1}` = 最新备份路径；Wave D）。
const OPEN_BACKUP_AVAILABLE_IN: [&str; 9] = [
    "同目录发现可用备份 {1}（共 {2} 份）；可通过「文件 → 从备份恢复」检查并恢复，不会静默覆盖原文件。",
    "Found backup {1} ({2} total) beside this project. You can inspect and restore it via File -> Restore from Backup; the original file is never overwritten silently.",
    "Sauvegarde {1} trouvée ({2} au total) à côté de ce projet. Vous pouvez l’inspecter et la restaurer via Fichier -> Restaurer depuis une sauvegarde ; le fichier d’origine n’est jamais écrasé silencieusement.",
    "Se encontró la copia de seguridad {1} ({2} en total) junto a este proyecto. Puede revisarla y restaurarla desde Archivo -> Restaurar desde copia de seguridad; el archivo original nunca se sobrescribe en silencio.",
    "Backup {1} encontrado ({2} no total) ao lado deste projeto. Você pode inspecioná-lo e restaurá-lo em Arquivo -> Restaurar backup; o arquivo original nunca é sobrescrito silenciosamente.",
    "同じフォルダにバックアップ {1}（全 {2} 件）が見つかりました。「ファイル → バックアップから復元」から確認・復元できます（元ファイルを無断で上書きしません）。",
    "같은 폴더에서 백업 {1}(총 {2}개)을(를) 찾았습니다. 「파일 → 백업에서 복원」에서 확인 및 복원할 수 있으며 원본 파일은 조용히 덮어쓰지 않습니다.",
    "Рядом найдена резервная копия {1} (всего {2}). Её можно проверить и восстановить через «Файл → Восстановить из резервной копии»; исходный файл не перезаписывается молча.",
    "Neben diesem Projekt wurde die Sicherung {1} ({2} insgesamt) gefunden. Sie können sie über Datei -> Aus Sicherung wiederherstellen prüfen und laden; die Originaldatei wird nie still überschrieben.",
];

/// 打开失败 · 旧 Aux 路由边需迁移（T-FIX-2020126 F4）：GUI/TUI/CLI 无迁移
/// 入口，响亮指向 MCP `yeban_open_project` 的迁移参数，不装损坏。
const OPEN_AUX_MIGRATION_IN: [&str; 9] = [
    "这个工程含旧版 Aux 总线之间的路由边，本界面没有迁移入口，无法直接打开。文件未被改动。请经 MCP 工具 yeban_open_project 打开：先用 migrationDryRun 预览迁移计划，确认后用 autoMigrate 迁移打开并保存，之后即可在本界面打开。",
    "This project contains legacy routing edges between Aux buses and this interface has no migration entry, so it cannot be opened directly. The file was not changed. Open it through the MCP tool yeban_open_project: preview the migration plan with migrationDryRun, then open with autoMigrate and save; afterwards it will open here.",
    "Ce projet contient d'anciennes arêtes de routage entre bus Aux et cette interface n'a pas d'entrée de migration ; il ne peut pas être ouvert directement. Le fichier n'a pas été modifié. Ouvrez-le via l'outil MCP yeban_open_project : prévisualisez le plan avec migrationDryRun, puis ouvrez avec autoMigrate et enregistrez ; il s'ouvrira ensuite ici.",
    "Este proyecto contiene aristas de enrutamiento antiguas entre buses Aux y esta interfaz no tiene entrada de migración, así que no puede abrirse directamente. El archivo no se modificó. Ábralo con la herramienta MCP yeban_open_project: previsualice el plan con migrationDryRun, luego ábralo con autoMigrate y guarde; después se abrirá aquí.",
    "Este projeto contém arestas de roteamento antigas entre barramentos Aux e esta interface não tem entrada de migração, por isso não pode ser aberto diretamente. O arquivo não foi alterado. Abra-o pela ferramenta MCP yeban_open_project: pré-visualize o plano com migrationDryRun, depois abra com autoMigrate e salve; em seguida ele abrirá aqui.",
    "このプロジェクトには旧形式の Aux バス間ルーティング辺が含まれ、この画面には移行入口がないため直接開けません。ファイルは変更されていません。MCP ツール yeban_open_project で開いてください：まず migrationDryRun で移行計画を確認し、autoMigrate で移行して開いて保存すれば、以後この画面で開けます。",
    "이 프로젝트에는 구형 Aux 버스 간 라우팅 간선이 들어 있고 이 화면에는 마이그레이션 입구가 없어 직접 열 수 없습니다. 파일은 변경되지 않았습니다. MCP 도구 yeban_open_project 로 여세요: 먼저 migrationDryRun 으로 마이그레이션 계획을 확인하고 autoMigrate 로 마이그레이션해 열어 저장하면 이후 이 화면에서 열립니다.",
    "Этот проект содержит устаревшие рёбра маршрутизации между шинами Aux, а в этом интерфейсе нет входа миграции, поэтому напрямую открыть его нельзя. Файл не изменён. Откройте его через MCP-инструмент yeban_open_project: сначала просмотрите план миграции через migrationDryRun, затем откройте с autoMigrate и сохраните; после этого проект будет открываться здесь.",
    "Dieses Projekt enthält alte Routing-Kanten zwischen Aux-Bussen, und diese Oberfläche hat keinen Migrationseinstieg; es kann daher nicht direkt geöffnet werden. Die Datei wurde nicht verändert. Öffnen Sie es über das MCP-Werkzeug yeban_open_project: zuerst den Migrationsplan mit migrationDryRun ansehen, dann mit autoMigrate öffnen und speichern; danach lässt es sich hier öffnen.",
];

/// 打开失败的错误按当前界面语言写给用户看（T-FIX-2006677）。
/// 非版本类错误同样人话化（T-FIX-2019583）：不存在/非容器/损坏给下一步，
/// 容器解析细节只进诊断日志，不拼进用户句。
#[must_use]
pub fn describe_open_error_in(error: &OpenError, lang: Language) -> String {
    let index = language_index(lang);
    match error {
        OpenError::Io { source, .. } => {
            return if source.kind() == std::io::ErrorKind::NotFound {
                OPEN_NOT_FOUND_IN[index].to_owned()
            } else {
                fill(OPEN_IO_FAILED_IN[index], &[&source.to_string()])
            };
        }
        OpenError::NotAYebanContainer { container, .. } => {
            eprintln!("open rejected, not a .yeban container: {container}");
            return OPEN_NOT_CONTAINER_IN[index].to_owned();
        }
        OpenError::Container(ContainerError::AuxMigrationRequired { .. }) => {
            return OPEN_AUX_MIGRATION_IN[index].to_owned();
        }
        OpenError::Container(ContainerError::EntryTooLarge { declared, max }) => {
            eprintln!("open rejected by entry size limit: declared={declared} max={max}");
            return fill(
                OPEN_CONTAINER_TOO_LARGE_IN[index],
                &[&declared.to_string(), &max.to_string()],
            );
        }
        OpenError::Container(ContainerError::ArchiveTooLarge { actual, max }) => {
            eprintln!("open rejected by archive size limit: actual={actual} max={max}");
            return fill(
                OPEN_CONTAINER_TOO_LARGE_IN[index],
                &[&actual.to_string(), &max.to_string()],
            );
        }
        OpenError::Container(container) if error.version_too_new().is_none() => {
            eprintln!("open rejected by container check: {container}");
            return OPEN_CONTAINER_REJECTED_IN[index].to_owned();
        }
        _ => {}
    }
    let Some((kind, required, supported)) = error.version_too_new() else {
        return error.to_string();
    };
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
#[must_use]
pub fn open_failure_message_in(path: &Path, error: &OpenError, lang: Language) -> String {
    let index = language_index(lang);
    let detail = describe_open_error_in(error, lang);
    // T-FIX-2020117 F1：容器损坏且同目录有完好草稿时点名草稿——救援
    // 副本就在旁边，不许只说「换一份备份」指向不存在的东西。恢复面板
    // 由宿主在打开失败时触发扫描列出（见 host 侧 open-failure 扫描）。
    let detail = if (matches!(error, OpenError::Container(_))
        || matches!(error, OpenError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound))
        && error.version_too_new().is_none()
        && !matches!(
            error,
            OpenError::Container(
                ContainerError::AuxMigrationRequired { .. }
                    | ContainerError::EntryTooLarge { .. }
                    | ContainerError::ArchiveTooLarge { .. }
            )
        ) {
        let mut with_hints = detail;
        if let Some(draft) = crate::autosave::recoverable_draft_for(path) {
            with_hints.push_str(&fill(
                OPEN_DRAFT_AVAILABLE_IN[index],
                &[&draft.display().to_string()],
            ));
        }
        let backups = yeban_model::container::backup::list_project_backups(path, 5);
        if let Some(latest) = backups.first() {
            with_hints.push_str(&fill(
                OPEN_BACKUP_AVAILABLE_IN[index],
                &[&latest.display().to_string(), &backups.len().to_string()],
            ));
        }
        with_hints
    } else {
        detail
    };
    let path = path.display().to_string();
    fill(OPEN_FAILED_WRAPPER_IN[index], &[&path, &detail])
}

/// 缺失资产披露文案（T-FIX-2020526）：`{1}` = 缺失个数，`{2}` = 逐项清单
/// （哈希 + 引用方）。九语与 [`Language::ALL`] 同序。
const MISSING_ASSETS_NOTICE_IN: [&str; 9] = [
    "工程已打开，但有 {1} 个音频资产缺失（引用它们的片段暂时无声）：{2}。重定位入口：用「导入音频」选择原文件，内容哈希一致即原位重链、不新增片段；选错文件不会消除缺失。补齐前保存会被拒绝，工程文件未被改写。",
    "Project opened, but {1} audio asset(s) are missing (clips referencing them are silent for now): {2}. To relocate: use Import Audio and pick the original file; a matching content hash relinks it in place without adding a clip, and picking a wrong file will not clear the missing item. Saving is refused until they are restored; the project file was not modified.",
    "Projet ouvert, mais {1} ressource(s) audio manquante(s) (les clips qui les référencent sont muets pour le moment) : {2}. Pour relocaliser : utilisez Importer l'audio et choisissez le fichier d'origine ; un hachage de contenu identique le relie sur place sans ajouter de clip, et un mauvais fichier n'effacera pas l'élément manquant. L'enregistrement est refusé tant qu'elles ne sont pas restaurées ; le fichier du projet n'a pas été modifié.",
    "Proyecto abierto, pero faltan {1} recurso(s) de audio (los clips que los referencian están en silencio por ahora): {2}. Para reubicar: usa Importar audio y elige el archivo original; un hash de contenido coincidente lo revincula en su sitio sin añadir un clip, y elegir un archivo incorrecto no eliminará el elemento faltante. Guardar se rechaza hasta restaurarlos; el archivo del proyecto no se modificó.",
    "Projeto aberto, mas {1} recurso(s) de áudio estão faltando (os clipes que os referenciam estão silenciosos por enquanto): {2}. Para relocalizar: use Importar áudio e escolha o arquivo original; um hash de conteúdo coincidente o revincula no lugar sem adicionar um clipe, e escolher um arquivo errado não limpará o item faltante. Salvar é recusado até restaurá-los; o arquivo do projeto não foi modificado.",
    "プロジェクトを開きましたが、オーディオアセットが {1} 件不足しています（参照するクリップは当面無音です）：{2}。再配置の入口：「オーディオをインポート」で元のファイルを選んでください。内容ハッシュが一致すればクリップを追加せずその場で再リンクされ、違うファイルを選んでも不足は解消しません。補うまで保存は拒否されます。プロジェクトファイルは変更されていません。",
    "프로젝트를 열었지만 오디오 자산 {1}개가 없습니다(참조하는 클립은 당분간 무음입니다): {2}. 재배치 입구: '오디오 가져오기'로 원본 파일을 선택하세요. 내용 해시가 일치하면 클립을 추가하지 않고 제자리에서 다시 연결되며, 잘못된 파일을 선택해도 누락은 사라지지 않습니다. 복원하기 전에는 저장이 거부됩니다. 프로젝트 파일은 수정되지 않았습니다.",
    "Проект открыт, но отсутствует аудиоматериалов: {1} (клипы, ссылающиеся на них, пока без звука): {2}. Как перепривязать: используйте «Импорт аудио» и выберите исходный файл; совпадающий хэш содержимого перепривяжет его на месте без добавления клипа, а неверный файл не уберёт отсутствующий элемент. Сохранение отклоняется, пока они не восстановлены; файл проекта не изменён.",
    "Projekt geöffnet, aber {1} Audio-Asset(s) fehlen (Clips, die darauf verweisen, sind vorerst stumm): {2}. Zum Neuzuordnen: Nutzen Sie Audio importieren und wählen Sie die Originaldatei; ein übereinstimmender Inhalts-Hash verknüpft sie an Ort und Stelle neu, ohne einen Clip hinzuzufügen, und eine falsche Datei beseitigt den fehlenden Eintrag nicht. Speichern wird abgelehnt, bis sie wiederhergestellt sind; die Projektdatei wurde nicht verändert.",
];

/// 打开后**必须可见**的缺失资产披露（T-FIX-2020526）：个数 + 逐项哈希与
/// 引用方 + 重定位入口说明。无缺失返回 `None`。清单至多列 8 项，超出以
/// `…` 收尾（总数仍在文案里明示）。
#[must_use]
pub fn missing_assets_notice(missing: &[MissingAssetReference], lang: Language) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    let mut items: Vec<String> = missing
        .iter()
        .take(8)
        .map(|item| {
            format!(
                "`{}`（{}）",
                item.hash.as_str(),
                item.referenced_by.join(", ")
            )
        })
        .collect();
    if missing.len() > items.len() {
        items.push("…".to_owned());
    }
    Some(fill(
        MISSING_ASSETS_NOTICE_IN[language_index(lang)],
        &[&missing.len().to_string(), &items.join("；")],
    ))
}

/// 未合并提案披露文案（T-FIX-2020564）：`{1}` = 未合并提案个数。
/// 九语与 [`Language::ALL`] 同序。
const PENDING_PROPOSALS_NOTICE_IN: [&str; 9] = [
    "工程已打开，但有 {1} 个未合并的待确认提案尚未生效（界面显示的是主分支）。请到提案抽屉逐条「采纳」或「放弃」；未处置前保存会原样保留这些提案，不会丢失，也不会自动合并。",
    "Project opened, but {1} unmerged proposal(s) are still pending and not in effect (you are viewing the main branch). Review each one in the proposals drawer and accept or reject it; saving before you decide preserves the proposals as-is, without losing or auto-merging them.",
    "Projet ouvert, mais {1} proposition(s) non fusionnée(s) sont encore en attente et sans effet (vous voyez la branche principale). Examinez chacune dans le tiroir des propositions et acceptez-la ou rejetez-la ; enregistrer avant de décider conserve les propositions telles quelles, sans les perdre ni les fusionner automatiquement.",
    "Proyecto abierto, pero {1} propuesta(s) sin fusionar siguen pendientes y sin efecto (estás viendo la rama principal). Revisa cada una en el cajón de propuestas y acéptala o recházala; guardar antes de decidir conserva las propuestas tal cual, sin perderlas ni fusionarlas automáticamente.",
    "Projeto aberto, mas {1} proposta(s) não mesclada(s) ainda estão pendentes e sem efeito (você está vendo a branch principal). Revise cada uma na gaveta de propostas e aceite ou rejeite; salvar antes de decidir preserva as propostas como estão, sem perdê-las nem mesclá-las automaticamente.",
    "プロジェクトを開きましたが、未マージの提案が {1} 件保留中で、まだ反映されていません（表示はメインブランチです）。提案ドロワーで1件ずつ確認し、「採用」または「破棄」してください。決める前に保存しても提案はそのまま保持され、失われたり自動マージされたりしません。",
    "프로젝트를 열었지만 병합되지 않은 제안 {1}개가 아직 보류 중이며 적용되지 않았습니다(메인 브랜치를 보고 있습니다). 제안 서랍에서 하나씩 확인해 '채택' 또는 '포기'하세요. 결정 전에 저장해도 제안은 그대로 보존되며 사라지거나 자동 병합되지 않습니다.",
    "Проект открыт, но {1} неслитых предложений всё ещё ожидают решения и не вступили в силу (вы видите главную ветку). Рассмотрите каждое в панели предложений и примите или отклоните; сохранение до решения сохранит предложения как есть, без потери и автоматического слияния.",
    "Projekt geöffnet, aber {1} nicht zusammengeführte Vorschläge sind noch ausstehend und nicht wirksam (Sie sehen den Hauptzweig). Prüfen Sie jeden in der Vorschlags-Schublade und nehmen Sie ihn an oder lehnen Sie ihn ab; Speichern vor der Entscheidung bewahrt die Vorschläge unverändert, ohne sie zu verlieren oder automatisch zusammenzuführen.",
];

/// 容器提案段里的未合并提案个数（段内只存 open 记录，见 yeban-mcp
/// `proposals_segment` 口径）。无段 / 空段 / 解析失败返回 0——解析失败
/// 的段在权威装载时另有响亮拒绝，这里只做披露计数，不猜测内容。
#[must_use]
pub fn pending_proposal_count(proposals: Option<&[u8]>) -> usize {
    let Some(bytes) = proposals else {
        return 0;
    };
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|value| {
            value
                .get("proposals")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len)
        })
        .unwrap_or(0)
}

/// 打开后**必须可见**的未合并提案披露（T-FIX-2020564 / ISS-MY9WKISS-CA22C5）：
/// 个数 + 未生效说明 + 提案抽屉采纳/放弃入口。无未合并提案返回 `None`。
#[must_use]
pub fn pending_proposals_notice(proposals: Option<&[u8]>, lang: Language) -> Option<String> {
    let count = pending_proposal_count(proposals);
    if count == 0 {
        return None;
    }
    Some(fill(
        PENDING_PROPOSALS_NOTICE_IN[language_index(lang)],
        &[&count.to_string()],
    ))
}

/// 旧格式草稿缺 `proposals.json` 而原工程仍有 open 提案时的覆盖拒绝文案
/// （T-FIX-2021002 / ISS-MYBNU0TU-5CB0B2）：`{1}` = 原工程未合并提案个数。
/// 九语与 [`Language::ALL`] 同序。无论是恢复前拒绝打开，还是保存前拒绝覆盖，
/// 都复用同一句话，明确点名缺失成员与未改动的原工程。
const DRAFT_MISSING_PROPOSALS_REFUSAL_IN: [&str; 9] = [
    "已拒绝：这份旧草稿缺少 proposals.json 提案成员，而原工程还有 {1} 条未合并（open）提案；用草稿恢复并保存会永久删除这些提案。原工程与草稿都保持原样，未写入任何内容。",
    "Refused: this legacy draft has no proposals.json member, while the original project still has {1} unmerged open proposal(s); restoring from the draft and saving would permanently delete them. Both the original project and the draft are left unchanged; nothing was written.",
    "Refusé : ce brouillon hérité ne contient pas de membre proposals.json, alors que le projet d'origine a encore {1} proposition(s) non fusionnée(s) ouverte(s) ; restaurer depuis ce brouillon puis enregistrer les supprimerait définitivement. Le projet d'origine et le brouillon restent inchangés ; rien n'a été écrit.",
    "Rechazado: este borrador antiguo no tiene el miembro proposals.json, mientras que el proyecto original aún tiene {1} propuesta(s) abierta(s) sin fusionar; restaurar desde el borrador y guardar las eliminaría permanentemente. El proyecto original y el borrador quedan intactos; no se escribió nada.",
    "Recusado: este rascunho antigo não tem o membro proposals.json, enquanto o projeto original ainda tem {1} proposta(s) aberta(s) não mesclada(s); restaurar a partir do rascunho e salvar as excluiria permanentemente. O projeto original e o rascunho permanecem intactos; nada foi escrito.",
    "拒否しました：この旧形式の下書きには proposals.json メンバーがありませんが、元のプロジェクトには未マージのオープン提案が {1} 件残っています。下書きから復元して保存すると、それらの提案は永久に削除されます。元のプロジェクトと下書きはどちらも変更されず、何も書き込まれていません。",
    "거부했습니다: 이 이전 형식 초안에는 proposals.json 멤버가 없지만 원래 프로젝트에는 아직 병합되지 않은 열린 제안이 {1}개 있습니다. 초안에서 복구한 뒤 저장하면 해당 제안이 영구 삭제됩니다. 원래 프로젝트와 초안은 모두 그대로 유지되었으며 아무것도 기록되지 않았습니다.",
    "Отклонено: в этом устаревшем черновике отсутствует элемент proposals.json, а в исходном проекте всё ещё есть {1} неслитое(-ых) открытое(-ых) предложение(-й); восстановление из черновика и сохранение навсегда удалят их. Исходный проект и черновик не изменены; ничего не записано.",
    "Abgelehnt: Dieser Altentwurf enthält keinen proposals.json-Eintrag, während das Originalprojekt noch {1} nicht zusammengeführte offene Vorschläge hat; Wiederherstellen aus dem Entwurf und Speichern würde sie dauerhaft löschen. Originalprojekt und Entwurf bleiben unverändert; es wurde nichts geschrieben.",
];

/// 旧草稿覆盖含提案原工程的风险拒绝文案（九语，`{1}` = 原工程 open 提案数）。
#[must_use]
pub fn draft_missing_proposals_conflict_message(count: usize, lang: Language) -> String {
    fill(
        DRAFT_MISSING_PROPOSALS_REFUSAL_IN[language_index(lang)],
        &[&count.to_string()],
    )
}

/// 读取一个工程文件里 `proposals.json` 的 open 提案数（保存守卫 / 恢复冲突检测用）。
/// 只在罕见风险路径调用；不属于 UI 热路径，调用方必须在后台线程执行。
pub fn project_file_pending_proposal_count(path: &Path) -> Result<usize, String> {
    let document = open_project_document_file(path, &gui_open_options())
        .map_err(|error| open_failure_message_in(path, &error, crate::cli::Language::ZhCn))?;
    Ok(pending_proposal_count(
        document.archive.proposals.as_deref(),
    ))
}

/// 旧格式草稿缺 `proposals.json` 成员、而它将来要覆盖的原工程仍有 open 提案：
/// 返回冲突（原工程路径 + open 提案数）。原工程不存在视为无冲突（保存会新建）；
/// 原工程存在但无法检查时响亮报错（由调用方拒绝恢复并披露），绝不静默放行。
pub fn recovery_draft_proposal_conflict(
    draft_path: &Path,
    draft_proposals: Option<&[u8]>,
) -> Result<Option<(PathBuf, usize)>, String> {
    if draft_proposals.is_some() {
        return Ok(None);
    }
    let Some(original) = crate::autosave::recovery_original_project_path(draft_path) else {
        return Ok(None);
    };
    if !original.is_file() {
        return Ok(None);
    }
    let count = project_file_pending_proposal_count(&original)?;
    Ok((count > 0).then_some((original, count)))
}

/// 未保存确认对话框里的 pending 披露（T-FIX-2020616）：`{1}` = 未合并提案
/// 个数，`{2}` = 提案 ID 清单（至多 8 个，超出以 `…` 收尾）。九语同序。
const PENDING_PROPOSALS_GUARD_DETAIL_IN: [&str; 9] = [
    "另有 {1} 条未合并的待确认提案尚未保存（{2}）：保存会原样保留这些提案；放弃改动将丢失未保存的提案。",
    "There are also {1} unmerged pending proposal(s) not yet saved ({2}): saving preserves them as-is; discarding changes loses the unsaved proposals.",
    "Il y a aussi {1} proposition(s) en attente non fusionnée(s) et non enregistrée(s) ({2}) : enregistrer les conserve telles quelles ; ignorer les modifications perd les propositions non enregistrées.",
    "También hay {1} propuesta(s) pendiente(s) sin fusionar y sin guardar ({2}): guardar las conserva tal cual; descartar los cambios pierde las propuestas sin guardar.",
    "Também há {1} proposta(s) pendente(s) não mesclada(s) e não salva(s) ({2}): salvar as preserva como estão; descartar as alterações perde as propostas não salvas.",
    "未マージで未保存の保留中提案があと {1} 件あります（{2}）：保存すればそのまま保持されます。変更を破棄すると未保存の提案は失われます。",
    "병합되지 않았고 아직 저장되지 않은 보류 중 제안이 {1}개 더 있습니다({2}): 저장하면 그대로 보존되고, 변경을 버리면 저장되지 않은 제안은 사라집니다.",
    "Есть ещё {1} неслитых ожидающих предложений, которые не сохранены ({2}): сохранение сохранит их как есть; отмена изменений потеряет несохранённые предложения.",
    "Es gibt außerdem {1} nicht zusammengeführte, noch nicht gespeicherte Vorschläge ({2}): Speichern bewahrt sie unverändert; Verwerfen der Änderungen verliert die ungespeicherten Vorschläge.",
];

/// 提案处置（采纳/放弃已保存提案）未保存时的确认披露（T-FIX-2020616）：
/// 此时段内已无 open 提案，个数披露不适用，但处置本身未落盘。九语同序。
const PROPOSALS_DISPOSITION_UNSAVED_DETAIL_IN: [&str; 9] = [
    "提案的采纳/放弃处置尚未保存：保存后才落盘，放弃改动将丢失这次处置。",
    "Proposal accept/reject decisions are not yet saved: they are only written on save; discarding changes loses those decisions.",
    "Les décisions d'acceptation/rejet des propositions ne sont pas encore enregistrées : elles ne sont écrites qu'à l'enregistrement ; ignorer les modifications les perd.",
    "Las decisiones de aceptar/rechazar propuestas aún no están guardadas: solo se escriben al guardar; descartar los cambios las pierde.",
    "As decisões de aceitar/rejeitar propostas ainda não foram salvas: só são gravadas ao salvar; descartar as alterações as perde.",
    "提案の採用/破棄の判断はまだ保存されていません：保存時にのみ書き込まれ、変更を破棄すると失われます。",
    "제안 채택/포기 결정이 아직 저장되지 않았습니다: 저장할 때만 기록되며, 변경을 버리면 사라집니다.",
    "Решения о принятии/отклонении предложений ещё не сохранены: они записываются только при сохранении; отмена изменений их потеряет.",
    "Entscheidungen zum Annehmen/Ablehnen von Vorschlägen sind noch nicht gespeichert: Sie werden erst beim Speichern geschrieben; Verwerfen der Änderungen verliert sie.",
];

/// GUI 导出未合并提案披露（T-FIX-2020952 / ISS-MYBBCK88-C0FE95）：
/// `{1}` = 未合并提案个数。导出只渲染主分支、提案不包含在内，必须在
/// 预检 / 完成 / 取消时明确披露个数与处置入口，与 MCP
/// `render_master` 的 pendingProposals 警告同口径。无提案返回 `None`
/// （不误报）。九语与 [`Language::ALL`] 同序。
const EXPORT_PENDING_PROPOSALS_WARNING_IN: [&str; 9] = [
    "警告：有 {1} 条未合并提案未包含在本次导出中，本次仅导出主分支；请先到提案抽屉采纳或放弃，合并后重新导出。",
    "Warning: {1} unmerged proposal(s) are not included in this export; only the main branch is exported. Accept or reject them in the proposals drawer first, then export again after merging.",
    "Avertissement : {1} proposition(s) non fusionnée(s) ne sont pas incluses dans cet export ; seule la branche principale est exportée. Acceptez-les ou rejetez-les d'abord dans le tiroir des propositions, puis réexportez après fusion.",
    "Advertencia: {1} propuesta(s) sin fusionar no se incluyen en esta exportación; solo se exporta la rama principal. Acéptalas o recházalas primero en el cajón de propuestas y vuelve a exportar tras fusionarlas.",
    "Aviso: {1} proposta(s) não mesclada(s) não estão incluídas nesta exportação; apenas a branch principal é exportada. Aceite ou rejeite primeiro na gaveta de propostas e exporte novamente após mesclar.",
    "警告：未マージの提案が {1} 件、今回のエクスポートに含まれていません。メインブランチのみがエクスポートされます。先に提案ドロワーで採用または破棄し、マージ後に再エクスポートしてください。",
    "경고: 병합되지 않은 제안 {1}개가 이번 내보내기에 포함되지 않았습니다. 메인 브랜치만 내보냅니다. 먼저 제안 서랍에서 채택하거나 포기한 뒤 병합 후 다시 내보내세요.",
    "Предупреждение: {1} неслитых предложений не включено в этот экспорт; экспортируется только главная ветка. Сначала примите или отклоните их в панели предложений, затем экспортируйте снова после объединения.",
    "Warnung: {1} nicht zusammengeführte Vorschläge sind in diesem Export nicht enthalten; exportiert wird nur der Hauptzweig. Nehmen Sie sie zuerst in der Vorschlags-Schublade an oder lehnen Sie sie ab und exportieren Sie nach dem Zusammenführen erneut.",
];

/// GUI 导出（WAV 对话框全格式同路径）的未合并提案警告：个数 + 仅主分支
/// + 处置入口。`count == 0` 返回 `None`。
#[must_use]
pub fn export_pending_proposals_warning(count: usize, lang: Language) -> Option<String> {
    if count == 0 {
        return None;
    }
    Some(fill(
        EXPORT_PENDING_PROPOSALS_WARNING_IN[language_index(lang)],
        &[&count.to_string()],
    ))
}

/// 把未合并提案警告拼到一行导出披露文案后（预检行 / 完成与取消 toast
/// 共用同一拼装点）：无提案原样返回；原行为空时警告独立成行（覆盖取消
/// 清空预检/结果行后仍须披露）。
#[must_use]
pub fn append_export_pending_warning(line: &str, count: usize, lang: Language) -> String {
    match export_pending_proposals_warning(count, lang) {
        None => line.to_owned(),
        Some(warning) if line.is_empty() => warning,
        Some(warning) => format!("{line} · {warning}"),
    }
}

/// GUI 导出捕获到的一组未合并提案披露快照（T-FIX-2021013 /
/// ISS-MYBMOICH-FF2C5A）：窗口回执、toast/状态行与分轨 manifest 共用同一份
/// 计数、ID 与警告文案，避免多入口各自解析段导致口径漂移。
#[derive(Clone, Debug)]
pub struct ExportPendingDisclosure {
    /// 未合并提案总数（段内计数与抽屉快照取大，绝不低报为 0）。
    pub count: usize,
    /// 回执/manifest 披露的提案 ID（至多 `MAX_DISCLOSED_PROPOSALS` 个）。
    pub proposal_ids: Vec<String>,
    /// 是否因超过披露上限而截断。
    pub truncated: bool,
    /// 未列出 ID 的条数。
    pub omitted_proposal_id_count: usize,
    /// 与窗口回执同一文案的警告（仅主分支 + 处置入口）。
    pub warning: String,
    /// 直接喂给 `stems::insert_pending_disclosure` 的 manifest 载荷
    /// （`pendingProposals` + `warnings` 与 MCP stems 同口径）。
    pub attachment: serde_json::Value,
}

impl ExportPendingDisclosure {
    /// 明示 ID 清单文本：超上限时以 `…` 收尾（总个数另见 `count`）。
    #[must_use]
    pub fn proposal_ids_text(&self) -> String {
        let mut ids = self.proposal_ids.clone();
        if self.truncated {
            ids.push("…".to_owned());
        }
        ids.join(",")
    }

    /// 窗口回执字段：个数、逐项 ID、同一句警告（只含主分支）。
    #[must_use]
    pub fn receipt_fields(&self) -> Vec<String> {
        let mut fields = vec![format!("pending_proposals={}", self.count)];
        let ids = self.proposal_ids_text();
        if !ids.is_empty() {
            fields.push(format!("pending_proposal_ids=\"{ids}\""));
        }
        fields.push(format!(
            "pending_warning=\"{}\"",
            self.warning.replace('"', "'")
        ));
        fields
    }
}

/// 从当前提案段与抽屉快照构造导出披露快照。无未合并提案返回 `None`
/// （无 pending 时绝不误报）。`fallback_count` 用于段尚未刷新但抽屉已知
/// 有提案的情形：计数取大，缺失 ID 以截断/省略数明示，不静默少报。
#[must_use]
pub fn export_pending_disclosure(
    proposals: Option<&[u8]>,
    fallback_count: usize,
    lang: Language,
) -> Option<ExportPendingDisclosure> {
    let ids = pending_proposal_ids(proposals);
    let count = pending_proposal_count(proposals)
        .max(ids.len())
        .max(fallback_count);
    let warning = export_pending_proposals_warning(count, lang)?;
    let cap = yeban_mcp::domain::MAX_DISCLOSED_PROPOSALS;
    let proposal_ids: Vec<String> = ids.into_iter().take(cap).collect();
    let truncated = count > proposal_ids.len();
    let omitted_proposal_id_count = count.saturating_sub(proposal_ids.len());
    let next_step = match proposal_ids.first() {
        Some(first) => serde_json::json!({
            "tool": "yeban_merge_proposal",
            "arguments": { "proposalId": first },
        }),
        None => serde_json::Value::Null,
    };
    let attachment = serde_json::json!({
        "pendingProposals": {
            "count": count,
            "limit": yeban_mcp::domain::MAX_OPEN_PROPOSALS,
            "proposalIds": proposal_ids,
            "proposalIdsTruncated": truncated,
            "omittedProposalIdCount": omitted_proposal_id_count,
        },
        "warnings": [{
            "code": "pendingProposals",
            "kind": "pendingProposals",
            "count": count,
            "blocking": false,
            "message": warning,
            "nextStep": next_step,
        }],
    });
    Some(ExportPendingDisclosure {
        count,
        proposal_ids,
        truncated,
        omitted_proposal_id_count,
        warning,
        attachment,
    })
}

/// 容器提案段里的未合并提案 ID 清单（段内顺序；无段/坏段返回空）。
#[must_use]
pub fn pending_proposal_ids(proposals: Option<&[u8]>) -> Vec<String> {
    let Some(bytes) = proposals else {
        return Vec::new();
    };
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|value| {
            value
                .get("proposals")
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            item.get("id")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                        .collect()
                })
        })
        .unwrap_or_default()
}

/// 未保存确认对话框必须披露的 pending 个数与 ID（T-FIX-2020616 /
/// ISS-MYA3RV8Y-FA3DAD）。无未合并提案返回 `None`。
#[must_use]
pub fn pending_proposals_guard_detail(proposals: Option<&[u8]>, lang: Language) -> Option<String> {
    let ids = pending_proposal_ids(proposals);
    if ids.is_empty() {
        return None;
    }
    let mut shown: Vec<String> = ids.iter().take(8).cloned().collect();
    if ids.len() > shown.len() {
        shown.push("…".to_owned());
    }
    Some(fill(
        PENDING_PROPOSALS_GUARD_DETAIL_IN[language_index(lang)],
        &[&ids.len().to_string(), &shown.join(", ")],
    ))
}

/// 提案处置未保存时的确认披露（T-FIX-2020616）。
#[must_use]
pub fn proposals_disposition_unsaved_detail(lang: Language) -> String {
    PROPOSALS_DISPOSITION_UNSAVED_DETAIL_IN[language_index(lang)].to_owned()
}

/// 打开工程时**必须可见**的装载说明：写入方差异与逐条装载处理（T-FIX-2003921）。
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 资产缺口与版本无关：只有装载说明、写入方相同时，包装必须是中性的
    /// 工程装载提示，不得冒充旧版兼容问题（审计 R1757-2 O2）。
    #[test]
    fn load_notice_wrapper_is_neutral_for_asset_gap_only() {
        let project = YebanProjectV1::default();
        let notes = vec![
            "资产缺口：工程 / 历史引用了 1 个不在资产池里的资产；首个 `x`（引用: y）。\
             本条仅为装载报告，未改动工程内容，文件未被改写"
                .to_owned(),
        ];
        let notice = open_compatibility_notice(&project, &notes, Language::ZhCn)
            .expect("load notes must surface a notice");
        assert!(notice.starts_with("工程装载提示："), "{notice}");
        assert!(!notice.contains("旧版"), "{notice}");
        assert!(notice.contains("文件未被改写"), "{notice}");
        assert!(open_compatibility_notice(&project, &[], Language::ZhCn).is_none());
    }

    /// T-FIX-2020526：GUI 打开口径不得把缺失资产升级为打开失败
    /// （ISS-MY9ZR4Y1-4BC943），预制引用仍严格。
    #[test]
    fn gui_open_options_tolerate_missing_assets() {
        let options = gui_open_options();
        assert!(!options.strict_missing_assets);
        assert!(options.strict_preset_references);
    }

    /// T-FIX-2020526：缺失披露须含个数、哈希、引用方与重定位入口，
    /// 中英两语都成立；无缺失不披露。
    #[test]
    fn missing_assets_notice_discloses_items_and_relocate_entry() {
        let hash = yeban_model::AssetHash::of_bytes(b"missing-audio");
        let missing = vec![MissingAssetReference {
            hash: hash.clone(),
            referenced_by: vec!["clip_pool:abc".to_owned()],
        }];
        let zh = missing_assets_notice(&missing, Language::ZhCn).expect("zh notice");
        assert!(zh.contains("1 个音频资产缺失"), "{zh}");
        assert!(zh.contains(hash.as_str()), "{zh}");
        assert!(zh.contains("clip_pool:abc"), "{zh}");
        assert!(zh.contains("导入音频"), "{zh}");
        let en = missing_assets_notice(&missing, Language::EnUs).expect("en notice");
        assert!(en.contains("1 audio asset(s) are missing"), "{en}");
        assert!(en.contains(hash.as_str()), "{en}");
        assert!(en.contains("Import Audio"), "{en}");
        assert!(missing_assets_notice(&[], Language::EnUs).is_none());
    }

    /// T-FIX-2020564：含 pending 提案段的工程重开须披露个数与处置入口；
    /// 无段 / 空段 / 坏段不披露（坏段由权威装载响亮拒绝）。
    #[test]
    fn pending_proposals_notice_discloses_count_and_entry() {
        let segment = br#"{"version":1,"proposals":[{"id":"a"},{"id":"b"}]}"#;
        assert_eq!(pending_proposal_count(Some(segment)), 2);
        let zh = pending_proposals_notice(Some(segment), Language::ZhCn).expect("zh notice");
        assert!(zh.contains("2 个未合并"), "{zh}");
        assert!(zh.contains("提案抽屉"), "{zh}");
        let en = pending_proposals_notice(Some(segment), Language::EnUs).expect("en notice");
        assert!(en.contains("2 unmerged proposal(s)"), "{en}");
        assert!(en.contains("proposals drawer"), "{en}");
        assert!(pending_proposals_notice(None, Language::EnUs).is_none());
        assert!(
            pending_proposals_notice(Some(br#"{"version":1,"proposals":[]}"#), Language::EnUs)
                .is_none()
        );
        assert!(pending_proposals_notice(Some(b"{"), Language::EnUs).is_none());
    }

    /// T-FIX-2020952：GUI 导出 pending 披露 count=0 不出现、1/多条带个数
    /// 与仅主分支说明，九语均非空且含个数。
    #[test]
    fn export_pending_proposals_warning_discloses_count_main_branch_only() {
        for lang in Language::ALL {
            assert!(export_pending_proposals_warning(0, lang).is_none());
            for count in [1_usize, 3] {
                let text = export_pending_proposals_warning(count, lang)
                    .expect("pending warning for count > 0");
                assert!(text.contains(&count.to_string()), "{lang:?}: {text}");
            }
        }
        let zh = export_pending_proposals_warning(1, Language::ZhCn).expect("zh warning");
        assert!(zh.contains("1 条未合并提案"), "{zh}");
        assert!(zh.contains("仅导出主分支"), "{zh}");
        assert!(zh.contains("提案抽屉"), "{zh}");
        let en = export_pending_proposals_warning(3, Language::EnUs).expect("en warning");
        assert!(en.contains("3 unmerged proposal(s)"), "{en}");
        assert!(en.contains("only the main branch"), "{en}");
        // 拼装点：count=0 原样、完成/取消行带警告、空行警告独立成行。
        assert_eq!(
            append_export_pending_warning("done", 0, Language::EnUs),
            "done"
        );
        let done = append_export_pending_warning("done", 2, Language::EnUs);
        assert!(done.starts_with("done · "), "{done}");
        assert!(done.contains("2 unmerged proposal(s)"), "{done}");
        let cancelled = append_export_pending_warning("", 1, Language::ZhCn);
        assert!(cancelled.contains("1 条未合并提案"), "{cancelled}");
    }

    /// T-FIX-2020616：未保存确认对话框须披露 pending 个数与 ID；
    /// 无 pending 不披露；处置未保存文案九语非空。
    #[test]
    fn pending_proposals_guard_detail_discloses_count_and_ids() {
        let segment = br#"{"version":1,"proposals":[{"id":"01AAA"},{"id":"01BBB"}]}"#;
        assert_eq!(pending_proposal_ids(Some(segment)), ["01AAA", "01BBB"]);
        let zh = pending_proposals_guard_detail(Some(segment), Language::ZhCn).expect("zh detail");
        assert!(zh.contains("2 条未合并"), "{zh}");
        assert!(zh.contains("01AAA") && zh.contains("01BBB"), "{zh}");
        let en = pending_proposals_guard_detail(Some(segment), Language::EnUs).expect("en detail");
        assert!(en.contains("2 unmerged pending proposal(s)"), "{en}");
        assert!(en.contains("01AAA"), "{en}");
        assert!(pending_proposals_guard_detail(None, Language::EnUs).is_none());
        assert!(
            pending_proposals_guard_detail(
                Some(br#"{"version":1,"proposals":[]}"#),
                Language::EnUs
            )
            .is_none()
        );
        for lang in Language::ALL {
            assert!(!proposals_disposition_unsaved_detail(lang).trim().is_empty());
        }
    }
}
