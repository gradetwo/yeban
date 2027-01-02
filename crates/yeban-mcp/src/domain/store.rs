//! 工程文件读写（`.yeban` **ZIP 容器**是**唯一**工程格式）、**原子落盘**与

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use yeban_model::container::{
    ContainerError, ContainerLimits, MAX_ENTRY_NAME_BYTES, serialize_project_with_writer_version,
    write_project_container_preencoded_verified,
};
use yeban_model::project::{ClipContent, DEFAULT_WRITER_VERSION};
use yeban_model::{AssetHash, CommitGraph, EntityId, YebanProjectV1};

use super::MAIN_BRANCH;
use super::error::{Fault, from_io};
use super::lock::{self, LockError};
use crate::jsonrpc::{ErrorObject, NOT_IMPLEMENTED};
use crate::tools::ErrorCode;

pub use super::lock::{
    HEARTBEAT_INTERVAL_SECS, LOCK_SUFFIX, LockFileSnapshot, LockGuard, LockMetadata, LockMode,
    STALE_HEARTBEAT_SECS, hostname, lock_path, read_metadata, read_snapshot,
};

/// 临时文件名的前缀字符（隐藏文件，且带 `.tmp-` 标记）。
pub const TEMP_INFIX: &str = yeban_model::container::TEMP_INFIX;

/// 残留临时文件**变陈旧**的年龄门槛（T-FIX-495）。
const STALE_TEMP_MAX_AGE: Duration = Duration::from_secs(3600);

/// 一件原子落盘临时文件残留的读数（T-FIX-2020739）：进程在写盘窗口被
/// SIGKILL 后遗留的隐藏 `.<目标名>.tmp-<ULID>`。`removed` 为真表示本次
/// 已清理；为假表示仍留在磁盘上（太新、可能属于另一个活进程正在写的
/// 临时文件，绝不误删），调用方必须响亮披露，不得静默共存。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanTempFile {
    /// 残留临时文件的完整路径。
    pub path: PathBuf,
    /// 残留字节数。
    pub bytes: u64,
    /// 距最后修改的秒数（未来时间戳按 0 计）。
    pub age_secs: u64,
    /// 本次是否已删除（仅陈旧残留会被删除）。
    pub removed: bool,
}

impl OrphanTempFile {
    /// 回执里 `orphanTempFiles[]` 的逐条形状。
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.display().to_string(),
            "bytes": self.bytes,
            "ageSecs": self.age_secs,
            "removed": self.removed,
        })
    }

    /// 回执里 `warnings[]` 的逐条形状（`code: "orphanTempFile"`）：同时带
    /// `message`（open 回执口径）与 `hint`（母带回执口径），两条路径共用
    /// 同一构建器，不各写一份。
    #[must_use]
    pub fn warning_json(&self) -> serde_json::Value {
        let message = if self.removed {
            format!(
                "发现并已清理陈旧的原子落盘临时文件残留（多半是先前进程被杀时遗留）：{}（{} 字节，{} 秒未修改）",
                self.path.display(),
                self.bytes,
                self.age_secs
            )
        } else {
            format!(
                "发现原子落盘临时文件残留（多半是先前进程被杀时遗留，也可能属于另一个仍在写的进程，故未删除）：{}（{} 字节，{} 秒未修改）；确认没有进程在写它之后可手动删除",
                self.path.display(),
                self.bytes,
                self.age_secs
            )
        };
        serde_json::json!({
            "code": "orphanTempFile",
            "message": message,
            "hint": message,
            "path": self.path.display().to_string(),
            "bytes": self.bytes,
            "ageSecs": self.age_secs,
            "removed": self.removed,
        })
    }
}

/// 临时文件名指向的目标文件名：`[.]<目标名>.tmp-<ULID>` 才算本实现的
/// 原子落盘残留；后缀不是规范 ULID 的同名文件（用户自己的
/// `.tmp-backup` 之类）一律不认、不碰。
fn temp_file_target(name: &str) -> Option<&str> {
    let plain = name.strip_prefix('.').unwrap_or(name);
    let (target, suffix) = plain.rsplit_once(TEMP_INFIX)?;
    if target.is_empty() || suffix.len() != 26 {
        return None;
    }
    let mut chars = suffix.chars();
    // ULID 首字符只可能是 0..=7（48 位时间戳的高位），其余为 Crockford
    // Base32（排除 I、L、O、U）。
    if !chars
        .next()
        .is_some_and(|first| ('0'..='7').contains(&first))
    {
        return None;
    }
    let crockford = |c: char| c.is_ascii_digit() || c.is_ascii_uppercase() && !"ILOU".contains(c);
    suffix.chars().all(crockford).then_some(target)
}

/// 扫描 `parent` 下的原子落盘临时文件残留（T-FIX-2020739，唯一定义）：
/// `only_target` 给定时只认该目标名的残留；`remove_stale` 为真时删除
/// 超过 [`STALE_TEMP_MAX_AGE`] 未修改的陈旧残留（T-FIX-495 的清扫口径），
/// 新残留一律保留——它可能属于另一个活进程正在写的临时文件。无论删没
/// 删，每件残留都逐条返回，调用方负责响亮披露，绝不静默。
fn scan_orphan_temp_files(
    parent: &Path,
    only_target: Option<&str>,
    remove_stale: bool,
) -> Vec<OrphanTempFile> {
    let now = SystemTime::now();
    let cutoff = now.checked_sub(STALE_TEMP_MAX_AGE);
    let entries = ok_or_return!(fs::read_dir(parent), Vec::new());
    let mut orphans = Vec::new();
    for entry in entries.flatten() {
        let file_type = ok_or_continue!(entry.file_type());
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(target) = temp_file_target(&name) else {
            continue;
        };
        if only_target.is_some_and(|only| only != target) {
            continue;
        }
        let metadata = ok_or_continue!(entry.metadata());
        let modified = ok_or_continue!(metadata.modified());
        let path = entry.path();
        let removed = remove_stale
            && cutoff.is_some_and(|cutoff| modified < cutoff)
            && fs::remove_file(&path).is_ok();
        orphans.push(OrphanTempFile {
            path,
            bytes: metadata.len(),
            age_secs: now.duration_since(modified).map_or(0, |age| age.as_secs()),
            removed,
        });
    }
    orphans.sort_by(|left, right| left.path.cmp(&right.path));
    orphans
}

/// `dir` 下全部原子落盘临时文件残留（只披露、不删除）：打开工程时用，
/// 让先前进程被杀遗留的渲染/保存临时文件在 open 回执里响亮出现。
#[must_use]
pub fn orphan_temp_files_in(dir: &Path) -> Vec<OrphanTempFile> {
    scan_orphan_temp_files(dir, None, false)
}

/// `.yeban` 容器的 ZIP 本地文件头签名（`PK\x03\x04`）。
pub const CONTAINER_MAGIC: [u8; 4] = *b"PK\x03\x04";

/// 内容摘要（SHA-256 十六进制）—— 直接复用 `yeban-model` 的 CAS 哈希实现。
#[must_use]
pub fn digest_of(bytes: &[u8]) -> String {
    AssetHash::of_bytes(bytes).as_str().to_owned()
}

/// 数出 Audio 片段引用的、**同时**不在 `project.assets` 索引与本次会话 CAS 池里的
#[must_use]
pub(crate) fn missing_audio_assets(
    project: &YebanProjectV1,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> BTreeSet<AssetHash> {
    missing_audio_assets_where(project, |asset| assets.contains_key(asset))
}

/// [`missing_audio_assets`] 的谓词版（同一判据、唯一定义）：CAS 在场性由调用方
/// 的存储形态决定（会话池映射 / `AssetStore` 投影 / 规划中的登记），判据本身
/// 不复制第二份。
#[must_use]
pub(crate) fn missing_audio_assets_where(
    project: &YebanProjectV1,
    bytes_present: impl Fn(&AssetHash) -> bool,
) -> BTreeSet<AssetHash> {
    let mut missing = BTreeSet::new();
    for entry in project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &entry.content
            && (!project.assets.contains_key(asset) || !bytes_present(asset))
        {
            missing.insert(asset.clone());
        }
    }
    missing
}

/// 缺失音频资产披露的**唯一** JSON 形状（`missingAudioAssets[]`）：打开/保存、
/// preflight 与诊断包共用同一构建器，逐条给哈希、索引里的 `originalPath`
/// （未登记索引时为 `null`，不编造路径）与引用它的全部 clip（含未摆放的
/// clip_pool 条目，此时 `trackId`/`placementId` 为 `null`）。
#[must_use]
pub(crate) fn missing_audio_assets_json(
    project: &YebanProjectV1,
    missing: &[AssetHash],
) -> Vec<serde_json::Value> {
    missing
        .iter()
        .map(|hash| {
            let mut clips = Vec::new();
            for entry in project.clip_pool.values() {
                if !matches!(&entry.content, ClipContent::Audio { asset, .. } if asset == hash) {
                    continue;
                }
                let mut placed = false;
                for track in project.tracks.values() {
                    for placement in track.clips.values() {
                        if placement.clip_id == entry.id {
                            placed = true;
                            clips.push(serde_json::json!({
                                "clipId": entry.id.to_canonical_string(),
                                "clipName": entry.name,
                                "trackId": track.id.to_canonical_string(),
                                "placementId": placement.id.to_canonical_string(),
                            }));
                        }
                    }
                }
                if !placed {
                    clips.push(serde_json::json!({
                        "clipId": entry.id.to_canonical_string(),
                        "clipName": entry.name,
                        "trackId": serde_json::Value::Null,
                        "placementId": serde_json::Value::Null,
                    }));
                }
            }
            serde_json::json!({
                "asset": hash.as_str(),
                "hash": hash.as_str(),
                "originalPath": project
                    .assets
                    .get(hash)
                    .map(|meta| serde_json::Value::from(meta.original_path.clone()))
                    .unwrap_or(serde_json::Value::Null),
                "clips": clips,
                "message": "音频片段引用了不在工程索引/容器资产池里的资产",
            })
        })
        .collect()
}

/// T-FIX-500：缺件保存的响亮拒绝。错误码只用既有 `IO_ERROR`；`data.reason`
pub(crate) fn missing_audio_assets_fault(missing: &BTreeSet<AssetHash>) -> Fault {
    let hashes: Vec<String> = missing
        .iter()
        .map(AssetHash::as_str)
        .map(str::to_owned)
        .collect();
    fault_json!(io_error, format!(
            "工程含 {} 项悬空音频资产 (clip_pool 引用的哈希不在 project.assets / CAS 字节池) ⇒ 拒绝保存: {hashes:?}",
            missing.len()
        ), "reason": "missingAudioAsset",
            "missingAssets": hashes,)
}

/// `yeban_open_project` / `yeban_save_project` 响应里 `format` 的**唯一**取值。
pub const DOCUMENT_FORMAT: &str = yeban_model::container::DOCUMENT_FORMAT;

/// 一次加载的完整结果（工程 + 容器里另外两类条目）。
#[derive(Debug, Clone)]
pub struct LoadedProject {
    /// 已通过版本门与 `validate()` 的工程文档。
    pub project: YebanProjectV1,
    /// 文件字节数（**容器字节**，不是 `project.json` 的长度）。
    pub bytes: u64,
    /// `history.dag` 解析出的提交图谱；空图谱为 `None`。
    pub graph: Option<CommitGraph>,
    /// `assets/{sha256}` 解出的 CAS 资产池（键序确定）；没有资产时为空。
    pub assets: BTreeMap<AssetHash, Vec<u8>>,
    /// 容器里 `presets/user/*.json` 的内嵌用户预制条目（名 + 字节，名升序）；
    pub embedded_presets: Vec<(String, Vec<u8>)>,
    /// 容器里 `proposals.json` 恢复出的提案集（未合并 + 已决策归档；T-FIX-43）；
    pub proposals: BTreeMap<EntityId, super::proposal::Proposal>,
    /// 容器缺少 `proposals.json` 条目、但 `history.dag` 仍留有提案分支
    /// （ISS-MYA08R8H-3DE82A）：说明提案段在容器的复制/同步/重打包中丢失，
    /// 打开与保存都必须响亮披露，不能装成「从来没有提案」。
    pub proposals_segment_missing: bool,
    /// 装载期说明（未知字段、排序归一化等）；打开回执必须原样响亮带出。
    pub load_notes: Vec<String>,
}

/// 流式打开前探文件头 ZIP 签名（错误分类用；探完不影响 reader 定位，
/// reader 入口自行 seek）。
fn file_has_zip_signature(file: &mut fs::File) -> bool {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut head = [0u8; 4];
    let ok = file.seek(SeekFrom::Start(0)).is_ok() && file.read_exact(&mut head).is_ok();
    ok && has_zip_signature(&head)
}

/// 这份字节有没有 ZIP 结构（三种签名：local header / EOCD / data descriptor）。
#[must_use]
pub fn has_zip_signature(bytes: &[u8]) -> bool {
    const SIGNATURES: [&[u8; 4]; 3] = [&CONTAINER_MAGIC, b"PK\x05\x06", b"PK\x07\x08"];
    SIGNATURES
        .iter()
        .any(|signature| bytes.starts_with(signature.as_slice()))
}

/// 容器层拒绝的五种性质（**全部**出口都是 [`ErrorCode::IoError`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerRejection {
    /// Zip-Slip 一族（`MUST-GATE-006`）。
    PathTraversal,
    /// 解压炸弹一族（`MUST-GATE-007`）。
    ArchiveBomb,
    /// 本实现明确不支持的归档特性（压缩法 / ZIP64 / 加密……）。
    Unsupported,
    /// 归档结构本身畸形或内容被篡改。
    Malformed,
    /// 归档合法，但不满足 §5.3 的内容布局。
    Layout,
}

impl ContainerRejection {
    /// 规范字符串（进 `error.data.category`）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PathTraversal => "path-traversal",
            Self::ArchiveBomb => "archive-bomb",
            Self::Unsupported => "unsupported-container-feature",
            Self::Malformed => "malformed-container",
            Self::Layout => "container-layout",
        }
    }

    /// 这一分类的规范 ID。
    #[must_use]
    pub const fn spec_id(self) -> &'static str {
        match self {
            Self::PathTraversal => "MUST-GATE-006",
            Self::ArchiveBomb => "MUST-GATE-007",
            Self::Unsupported | Self::Malformed | Self::Layout => "ARCH-SEC-003",
        }
    }
}

/// [`ContainerError`] → 分类。
#[must_use]
pub const fn container_rejection(error: &ContainerError) -> ContainerRejection {
    use ContainerError as E;
    match error {
        E::EmptyEntryName
        | E::EntryNameTooLong { .. }
        | E::AbsoluteEntryPath { .. }
        | E::ParentDirSegment { .. }
        | E::CurrentDirSegment { .. }
        | E::EmptyPathSegment { .. }
        | E::DirectoryEntryUnsupported { .. }
        | E::BackslashInEntryName { .. }
        | E::ColonInEntryName { .. }
        | E::NulInEntryName { .. }
        | E::ControlCharInEntryName { .. }
        | E::TrailingDotOrSpaceSegment { .. }
        | E::WindowsReservedName { .. }
        | E::NonAsciiEntryName { .. }
        | E::DuplicateEntryName { .. }
        | E::SymlinkEntryUnsupported { .. } => ContainerRejection::PathTraversal,

        E::EntryTooLarge { .. }
        | E::EntryActualTooLarge { .. }
        | E::ArchiveTooLarge { .. }
        | E::ExpansionRatioExceeded { .. }
        | E::EntryDataOverlap { .. }
        | E::TooManyEntries { .. } => ContainerRejection::ArchiveBomb,

        E::UnsupportedMultiDisk
        | E::UnsupportedZip64
        | E::UnsupportedCompression { .. }
        | E::UnsupportedDataDescriptor { .. }
        | E::EncryptedEntryUnsupported { .. } => ContainerRejection::Unsupported,

        E::EocdNotFound
        | E::TruncatedArchive
        | E::CentralDirectoryOutOfBounds
        | E::CentralDirectorySizeMismatch { .. }
        | E::TruncatedCentralDirectory { .. }
        | E::BadCentralDirectorySignature { .. }
        | E::EntryNameNotUtf8 { .. }
        | E::LocalHeaderOutOfBounds { .. }
        | E::BadLocalHeaderSignature { .. }
        | E::LocalCentralMismatch { .. }
        | E::TruncatedEntryData { .. }
        | E::EntryDataPastCentralDirectory { .. }
        | E::StoredSizeMismatch { .. }
        | E::CrcMismatch { .. } => ContainerRejection::Malformed,

        E::MissingProjectJson
        | E::MissingHistoryDag
        | E::InvalidProjectJson { .. }
        | E::UnexpectedContainerEntry { .. }
        | E::InvalidAssetName { .. }
        | E::AssetHashMismatch { .. }
        | E::ContainerSerialization { .. }
        | E::SchemaRejected { .. }
        | E::VersionTooNew { .. }
        | E::RoutingCycle { .. }
        | E::AuxMigrationRequired { .. }
        | E::FactoryAssetUnavailable { .. } => ContainerRejection::Layout,
    }
}

/// [`ContainerError`] → 契约 [`Fault`]（**唯一**映射；容器内部问题出口 `IO_ERROR`）。
#[must_use]
pub fn container_fault(path: &Path, error: &ContainerError) -> Fault {
    let rejection = container_rejection(error);
    if let ContainerError::RoutingCycle { .. } = error {
        return fault_json!(domain_with_data, ErrorCode::RoutingCycleDetected, format!("`{}` 的工程路由成环: {error}", path.display()), "specId": rejection.spec_id(),
                "category": rejection.as_str(),
                "containerError": format!("{error:?}"),
                "path": path.display().to_string(),);
    }
    fault_json!(io_error, format!(
            "`{}` 不是可接受的 .yeban 容器 [{} / {}]: {error}",
            path.display(),
            rejection.as_str(),
            rejection.spec_id()
        ), "specId": rejection.spec_id(),
            "category": rejection.as_str(),
            "containerError": format!("{error:?}"),
            "path": path.display().to_string(),)
}

/// **不是 `.yeban` 容器**的精确拒绝（`ADR-0001 D43`）。
#[must_use]
pub fn not_a_container_fault(path: &Path, error: &ContainerError) -> Fault {
    let rejection = container_rejection(error);
    fault_json!(io_error, format!(
            "`{}` 不是 `.yeban` 容器 (容器裁决: {error})",
            path.display()
        ), "specId": rejection.spec_id(),
            "category": rejection.as_str(),
            "containerError": format!("{error:?}"),
            "path": path.display().to_string(),)
}

/// 一次成功的加锁（守卫 + 可观察的结果面）。
#[derive(Debug)]
pub struct AcquiredLock {
    /// RAII 守卫（`Drop` 释放建议锁）。
    pub guard: LockGuard,
    /// 从首次尝试到拿到锁的**墙钟**毫秒数（0 = 一次就成了）。
    pub waited_ms: u64,
    /// 有界等待实际重试了几轮（`0` = 首轮成功）。
    pub waited_steps: u32,
}

impl AcquiredLock {
    /// 是否接管了一份崩溃遗留的陈旧锁文件。
    #[must_use]
    pub const fn took_over_stale_lock(&self) -> bool {
        self.guard.took_over_stale_lock()
    }
    /// 为拿到这把锁实测等待了多久（墙钟毫秒）。
    #[must_use]
    pub const fn waited_ms(&self) -> u64 {
        self.waited_ms
    }
    /// 有界等待消耗了几轮退避（不是毫秒）。
    #[must_use]
    pub const fn waited_steps(&self) -> u32 {
        self.waited_steps
    }
}

/// **拿到锁**（原子创建 + OS 建议锁）：`MUST-GATE-008` 的唯一入口。
const LOCK_WAIT_ATTEMPTS: u32 = 6;
const LOCK_WAIT_STEP_MS: u64 = 10;
/// PROJECT_LOCKED 载荷里的建议重试间隔（与上面的步长同源）。
const LOCK_RETRY_AFTER_MS: u64 = LOCK_WAIT_STEP_MS;

#[cfg(test)]
thread_local! {
    #[allow(missing_docs)]
    pub static SIMULATE_TRANSIENT_LOCK_HOLD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn take_simulated_transient_hold() -> u32 {
    SIMULATE_TRANSIENT_LOCK_HOLD.with(|slot| slot.replace(0))
}

#[cfg(test)]
thread_local! {
    pub(crate) static SIMULATE_LOCK_WAIT_DELAY_MS: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

fn lock_wait_sleep_ms() -> u64 {
    #[cfg(test)]
    if let Some(ms) = SIMULATE_LOCK_WAIT_DELAY_MS.with(std::cell::Cell::get) {
        return ms;
    }
    LOCK_WAIT_STEP_MS
}

/// **拿到锁**（有界等待版）：瞬时占用时按 LOCK_WAIT_STEP_MS 退避重试，预算耗尽后
pub fn lock(project_path: &Path, mode: LockMode) -> Result<AcquiredLock, Fault> {
    let start = std::time::Instant::now();
    let mut waited_steps = 0_u32;
    for attempt in 0..=LOCK_WAIT_ATTEMPTS {
        match lock::acquire(project_path, mode) {
            Ok(guard) => {
                #[cfg(test)]
                if take_simulated_transient_hold() > 0 {
                    drop(guard);
                    std::thread::sleep(std::time::Duration::from_millis(lock_wait_sleep_ms()));
                    waited_steps = waited_steps.saturating_add(1);
                    continue;
                }
                let waited_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                return Ok(AcquiredLock {
                    guard,
                    waited_ms,
                    waited_steps,
                });
            }
            Err(LockError::WouldBlock { snapshot }) => {
                if attempt == LOCK_WAIT_ATTEMPTS {
                    return Err(locked_fault_with_snapshot(project_path, &snapshot));
                }
                std::thread::sleep(std::time::Duration::from_millis(lock_wait_sleep_ms()));
                waited_steps = waited_steps.saturating_add(1);
            }
            Err(error) => return Err(lock_fault(project_path, error)),
        }
    }
    Err(lock_fault(
        project_path,
        LockError::WouldBlock {
            snapshot: LockFileSnapshot::read(&lock_path(project_path)),
        },
    ))
}

/// `read_only: bool` 形态的兼容入口（`domain/mod.rs` 的历史调用点）。
pub fn acquire_lock(project_path: &Path, read_only: bool) -> Result<AcquiredLock, Fault> {
    let mode = if read_only {
        LockMode::SharedRead
    } else {
        LockMode::ExclusiveWrite
    };
    lock(project_path, mode)
}

/// [`LockError`] → [`Fault`] 的**唯一**映射。
#[must_use]
pub fn lock_fault(project_path: &Path, error: LockError) -> Fault {
    match error {
        LockError::WouldBlock { snapshot } => locked_fault_with_snapshot(project_path, &snapshot),
        LockError::UnsupportedPlatform { os, spec_id } => Fault::implementation(
            ErrorObject::new(
                NOT_IMPLEMENTED,
                format!("平台 `{os}` 没有可用的 OS 建议锁, 拒绝打开以防并发写坏工程"),
            )
            .with_data(serde_json::json!({
                "code": ErrorCode::NotImplemented.as_str(),
                "specId": spec_id,
                "os": os,
                "detail": "ARCH-SEC-001 的 OS 建议锁在本平台没有实现; 本实现刻意不静默放行",
                "lockFile": lock_path(project_path).display().to_string(),
            })),
        ),
        LockError::Io(error) => from_io(
            &format!("获取建议锁 {}", lock_path(project_path).display()),
            &error,
        ),
    }
}

/// `PROJECT_LOCKED` 的载荷（best-effort 读一次持有者元数据）。
#[must_use]
pub fn locked_fault(project_path: &Path) -> Fault {
    locked_fault_with_snapshot(project_path, &read_snapshot(project_path))
}

/// `PROJECT_LOCKED` 的载荷（带持有者元数据 + 建议锁诊断，便于人眼排查）。
#[must_use]
pub fn locked_fault_with_snapshot(project_path: &Path, snapshot: &LockFileSnapshot) -> Fault {
    let lock = lock_path(project_path);
    let parsed = snapshot.metadata();
    let heartbeat_age = parsed
        .as_ref()
        .map(LockMetadata::heartbeat_age_secs)
        .unwrap_or(0);
    fault_json!(domain_with_data, ErrorCode::ProjectLocked, format!(
            "工程已被 OS 建议锁占用 (建议锁由内核持有, 持有者进程死亡时会自动释放): {}",
            lock.display()
        ), "lockFile": lock.display().to_string(),
            "holder": snapshot.holder_text(),
            "holderMetadata": snapshot.availability(),
            "holderPid": parsed.as_ref().map(|meta| meta.pid),
            "holderMode": parsed.as_ref().map(|meta| meta.lock_mode.clone()),
            "heartbeatAgeSecs": heartbeat_age,
            "staleHeartbeatSecs": STALE_HEARTBEAT_SECS,
            "advisoryLockHeld": true,
            "retryAfterMs": LOCK_RETRY_AFTER_MS,)
}

/// 容器**文件**大小的上限（`MUST-GATE-007` 在 I/O 层的落点）。
#[must_use]
pub fn max_container_file_bytes(limits: &ContainerLimits) -> u64 {
    let entries = u64::try_from(limits.max_entries).unwrap_or(u64::MAX);
    let per_entry_metadata = (MAX_ENTRY_NAME_BYTES as u64 + 128) * 2;
    limits
        .max_total_bytes
        .saturating_add(entries.saturating_mul(per_entry_metadata))
        .saturating_add(4_096)
}

/// 文件**太大，连读都不读**（`MUST-GATE-007` 的 I/O 层闸门）。
fn oversized_file_fault(path: &Path, len: u64, max: u64) -> Fault {
    fault_json!(io_error, format!(
            "`{}` 有 {len} 字节, 超过容器文件上限 {max} 字节 —— 在读进内存之前就拒绝 (MUST-GATE-007)",
            path.display()
        ), "specId": "MUST-GATE-007",
            "category": ContainerRejection::ArchiveBomb.as_str(),
            "fileBytes": len,
            "maxFileBytes": max,
            "path": path.display().to_string(),)
}

/// **读取并校验**一个工程文件（只接受 `.yeban` 容器），使用规范默认上限。
pub fn load_project(path: &Path) -> Result<LoadedProject, Fault> {
    load_project_with_limits(path, &ContainerLimits::default())
}

/// 只打开普通文件（symlink 跟随到目标；FIFO / 设备 / 目录 / 套接字在 `open()` 前拒绝）。
fn open_regular_input(path: &Path) -> std::io::Result<fs::File> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        let followed = fs::metadata(path)?;
        if !followed.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("input path is not a regular file: {}", path.display()),
            ));
        }
    } else if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("input path is not a regular file: {}", path.display()),
        ));
    }
    fs::File::open(path)
}

/// 对普通文件做读取前大小预检 + 流式上限读取（防止读入过程中文件继续增长）。
fn read_bounded_file(file: fs::File, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let declared = file.metadata()?.len();
    if declared > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("file exceeds {max_bytes} byte limit"),
        ));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(declared).unwrap_or(0));
    let mut limited = std::io::Read::take(file, max_bytes.saturating_add(1));
    std::io::Read::read_to_end(&mut limited, &mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("file exceeds {max_bytes} byte limit"),
        ));
    }
    Ok(bytes)
}

/// 以流式上限读入文件原始字节（保留 [`std::io::ErrorKind`] 供调用方分类错误）。
pub(crate) fn read_bounded_io(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let file = open_regular_input(path)?;
    read_bounded_file(file, max_bytes)
}

/// 以普通文件预检 + 有界读取读入文件（禁止无界 `fs::read` 把 FIFO/设备/恶意大文件读进内存）。
pub(crate) fn read_bounded(path: &Path, max_bytes: u64, what: &str) -> Result<Vec<u8>, Fault> {
    let file = open_regular_input(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidInput {
            Fault::io_error(
                format!(
                    "`{what}` 不是普通文件（FIFO/设备/目录/套接字等），拒绝读取: {}",
                    path.display()
                ),
                serde_json::json!({
                    "reason": "inputNotRegularFile",
                    "path": path.display().to_string(),
                    "stateChanged": false,
                }),
            )
        } else {
            from_io(&format!("读取 {what}"), &error)
        }
    })?;
    read_bounded_file(file, max_bytes).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidInput {
            Fault::io_error(
                format!(
                    "`{what}` 超过允许上限 {max_bytes} 字节，拒绝读取: {}",
                    path.display()
                ),
                serde_json::json!({
                    "reason": "inputExceedsByteLimit",
                    "path": path.display().to_string(),
                    "maxBytes": max_bytes,
                    "stateChanged": false,
                }),
            )
        } else {
            from_io(&format!("读取 {what}"), &error)
        }
    })
}

/// 同 [`load_project`]，但上限**可注入**（判据要在小文件上触发"文件过大"这一道）。
pub fn load_project_with_limits(
    path: &Path,
    limits: &ContainerLimits,
) -> Result<LoadedProject, Fault> {
    if !path.is_file() {
        return Err(missing_project_fault(path));
    }
    let max_file = max_container_file_bytes(limits);
    let declared = fs::metadata(path)
        .map_err(|error| from_io(&format!("读取元数据 {}", path.display()), &error))?
        .len();
    if declared > max_file {
        return Err(oversized_file_fault(path, declared, max_file));
    }
    // T-FIX-2020297：流式打开——条目直接读入 owned 缓冲，不再整包读成
    // 一份 Vec 后与资产拷贝双份驻留（92MB 工程峰值约减半）。
    let mut file = fs::File::open(path)
        .map_err(|error| from_io(&format!("读取 {}", path.display()), &error))?;
    load_container(path, &mut file, declared, limits).map_err(|e| attach_backups_if_any(path, e))
}

/// 旧工程迁移加载模式（REQ-01）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadMigrationMode {
    /// 严格校验（默认）：遇到非法路由边返回结构化 `RoutingEdgeKindMismatch` 报错。
    Strict,
    /// 仅预览迁移计划，不打开也不改盘。
    DryRun,
    /// 内存中自动迁移旧版 `Aux -> Aux` 路由边后再校验打开。
    AutoMigrate,
}

/// 带迁移支持的加载结果（REQ-01）。
#[derive(Debug)]
pub enum LoadMigrationOutcome {
    /// 正常打开（可选附带本次自动迁移报告）。
    Loaded {
        /// 加载后的工程。
        loaded: Box<LoadedProject>,
        /// 若执行了自动迁移则为 `Some(report)`。
        migration: Option<yeban_model::AuxChainMigrationReport>,
    },
    /// `migrationDryRun: true` 预览结果（未打开、未改盘）。
    DryRunPlan(yeban_model::AuxChainMigrationPlan),
}

fn missing_project_fault(path: &Path) -> Fault {
    let fault = Fault::domain(
        ErrorCode::FileNotFound,
        format!("工程文件不存在或不是普通文件: {}", path.display()),
    );
    attach_backups_if_any(path, fault)
}

fn attach_backups_if_any(path: &Path, mut fault: Fault) -> Fault {
    let backups = yeban_model::container::backup::list_project_backups(path, 5);
    if backups.is_empty() {
        return fault;
    }
    let list: Vec<serde_json::Value> = backups
        .iter()
        .map(|entry| {
            let bytes = fs::metadata(entry).map(|m| m.len()).unwrap_or(0);
            serde_json::json!({
                "path": entry.display().to_string(),
                "bytes": bytes,
            })
        })
        .collect();
    if let Fault::Domain { data, .. } = &mut fault {
        match data {
            Some(serde_json::Value::Object(map)) => {
                map.insert(
                    "availableBackups".to_owned(),
                    serde_json::Value::Array(list),
                );
            }
            None => {
                *data = Some(serde_json::json!({ "availableBackups": list }));
            }
            _ => {}
        }
    }
    fault
}

/// 带旧工程迁移支持的加载入口（REQ-01）。
pub fn load_project_with_migration(
    path: &Path,
    limits: &ContainerLimits,
    mode: LoadMigrationMode,
) -> Result<LoadMigrationOutcome, Fault> {
    if !path.is_file() {
        return Err(missing_project_fault(path));
    }
    let max_file = max_container_file_bytes(limits);
    let declared = fs::metadata(path)
        .map_err(|error| from_io(&format!("读取元数据 {}", path.display()), &error))?
        .len();
    if declared > max_file {
        return Err(oversized_file_fault(path, declared, max_file));
    }
    let mut file = fs::File::open(path)
        .map_err(|error| from_io(&format!("读取 {}", path.display()), &error))?;
    load_container_with_migration(path, &mut file, declared, limits, mode)
        .map_err(|e| attach_backups_if_any(path, e))
}

/// 容器形态的加载 —— **唯一**的加载路径（`ARCH-SEC-003`）。
fn load_container(
    path: &Path,
    file: &mut fs::File,
    len: u64,
    limits: &ContainerLimits,
) -> Result<LoadedProject, Fault> {
    match load_container_with_migration(path, file, len, limits, LoadMigrationMode::Strict)? {
        LoadMigrationOutcome::Loaded { loaded, .. } => Ok(*loaded),
        LoadMigrationOutcome::DryRunPlan(_) => unreachable!("Strict mode never returns DryRunPlan"),
    }
}

fn load_container_with_migration(
    path: &Path,
    file: &mut fs::File,
    len: u64,
    limits: &ContainerLimits,
    mode: LoadMigrationMode,
) -> Result<LoadMigrationOutcome, Fault> {
    let zip_signature = file_has_zip_signature(file);
    if mode == LoadMigrationMode::DryRun {
        let archive = match yeban_model::container::read_project_container_unvalidated_from_reader(
            file, limits,
        ) {
            Ok(archive) => archive,
            Err(error) if !zip_signature => {
                return Err(not_a_container_fault(path, &error));
            }
            Err(error) => return Err(container_fault(path, &error)),
        };
        let plan = archive.project.plan_aux_to_aux_migration();
        return Ok(LoadMigrationOutcome::DryRunPlan(plan));
    }

    let (archive, migration) =
        match yeban_model::container::read_project_container_from_reader(file, limits) {
            Ok(archive) => (archive, None),
            Err(error) if !zip_signature => {
                return Err(not_a_container_fault(path, &error));
            }
            Err(
                ContainerError::SchemaRejected { .. } | ContainerError::AuxMigrationRequired { .. },
            ) => {
                // 二次读入未校验容器以识别结构化 RoutingEdgeKindMismatch 并支持显式迁移（REQ-01）。
                let mut raw =
                    match yeban_model::container::read_project_container_unvalidated_from_reader(
                        file, limits,
                    ) {
                        Ok(raw) => raw,
                        Err(inner) => return Err(container_fault(path, &inner)),
                    };
                match raw.project.validate() {
                    Err(
                        model_err @ (yeban_model::ModelError::RoutingEdgeKindMismatch { .. }
                        | yeban_model::ModelError::SendSourceIsBus { .. }),
                    ) => {
                        if mode == LoadMigrationMode::AutoMigrate {
                            let report = raw.project.migrate_aux_to_aux_edges();
                            raw.project.validate().map_err(|after| {
                                super::error::from_model("自动迁移后工程校验", &after)
                            })?;
                            (raw, Some(report))
                        } else if let yeban_model::ModelError::SendSourceIsBus { bus } = &model_err
                            && let Some(edge) = raw.project.routing_graph.edges.values().find(|e| {
                                e.source_node == *bus
                                    && e.kind == yeban_model::RoutingKind::SendToAux
                            })
                        {
                            let src_kind = raw
                                .project
                                .tracks
                                .get(&edge.source_node)
                                .map_or(yeban_model::TrackKind::AuxReturn, |t| t.kind);
                            let dst_kind = raw
                                .project
                                .tracks
                                .get(&edge.destination_node)
                                .map_or(yeban_model::TrackKind::AuxReturn, |t| t.kind);
                            let synth = yeban_model::ModelError::RoutingEdgeKindMismatch {
                                edge: edge.id,
                                kind: edge.kind,
                                source_node: edge.source_node,
                                source_kind: src_kind,
                                destination_node: edge.destination_node,
                                destination_kind: dst_kind,
                            };
                            return Err(super::error::from_model("打开工程路由校验", &synth));
                        } else {
                            return Err(super::error::from_model("打开工程路由校验", &model_err));
                        }
                    }
                    Err(other_model_err) => {
                        return Err(container_fault(
                            path,
                            &ContainerError::SchemaRejected {
                                detail: other_model_err.to_string(),
                            },
                        ));
                    }
                    Ok(()) => (raw, None),
                }
            }
            Err(error) => return Err(container_fault(path, &error)),
        };
    let (graph, history_note) = decode_history_dag(path, &archive.history_dag)?;
    let proposals_segment_missing = archive.proposals.is_none()
        && graph.as_ref().is_some_and(|graph| {
            graph
                .branches
                .keys()
                .any(|branch| branch.starts_with(super::PROPOSAL_BRANCH_PREFIX))
        });
    let proposals = decode_proposals(path, archive.proposals.as_deref())?;
    let mut load_notes = archive.load_notes;
    if let Some(note) = history_note {
        load_notes.push(note);
    }
    Ok(LoadMigrationOutcome::Loaded {
        loaded: Box::new(LoadedProject {
            project: archive.project,
            bytes: len,
            graph,
            assets: archive.assets.into_iter().collect(),
            embedded_presets: archive.embedded_presets,
            proposals,
            proposals_segment_missing,
            load_notes,
        }),
        migration,
    })
}

/// `proposals.json` 的读取口径（T-FIX-43）。
pub(super) fn decode_proposals(
    path: &Path,
    raw: Option<&[u8]>,
) -> Result<BTreeMap<EntityId, super::proposal::Proposal>, Fault> {
    let raw = some_or_return!(raw, Ok(BTreeMap::new()));
    super::proposal::restore_proposals(raw).map_err(|detail| {
        fault_json!(io_error, format!("工程的提案段无法恢复 ({}): {detail}", path.display()), "containerEntry": yeban_model::container::PROPOSALS_JSON_NAME,)
    })
}

/// `history.dag` 的读取口径（`ARCH-OPS-002`）。
/// 若 `history.dag` 损坏或缺少 `main` 分支，但 `project.json` 已通过全部校验，
/// 按救援模式重建空提交图谱并把告警写入 `load_notes`，避免完好工程永久打不开。
fn decode_history_dag(
    path: &Path,
    raw: &[u8],
) -> Result<(Option<CommitGraph>, Option<String>), Fault> {
    if raw.is_empty() {
        // ISS-MXV18CIP-C69331: warn loudly on 0-byte history.dag instead of silently dropping history.
        return Ok((
            None,
            Some(format!(
                "historyCorruptReset: `history.dag` 为空（0 字节）({}); 已按完好的 project.json 重建空提交图谱（原文件未被改写）",
                path.display()
            )),
        ));
    }
    let graph: CommitGraph = match serde_json::from_slice(raw) {
        Ok(graph) => graph,
        Err(error) => {
            return Ok((
                None,
                Some(format!(
                    "historyCorruptReset: `history.dag` 不是合法的 CommitGraph JSON ({}): {error}；已按完好的 project.json 重建空提交图谱（原文件未被改写）",
                    path.display()
                )),
            ));
        }
    };
    if graph.commits.is_empty() {
        return Ok((None, None));
    }
    if !graph.branches.contains_key(MAIN_BRANCH) {
        let branches: Vec<_> = graph.branches.keys().collect();
        return Ok((
            None,
            Some(format!(
                "historyCorruptReset: `history.dag` 有 {} 条提交但没有 `{MAIN_BRANCH}` 分支 ({}; branches={branches:?})；已按完好的 project.json 重建空提交图谱（原文件未被改写）",
                graph.commits.len(),
                path.display()
            )),
        ));
    }
    Ok((Some(graph), None))
}

/// 把工程序列化成**规范化文本**（美化 JSON + 结尾换行）。
pub fn serialize_project(project: &YebanProjectV1) -> Result<String, Fault> {
    let mut json = serde_json::to_string_pretty(project)
        .map_err(|error| Fault::io_msg(format!("序列化工程失败: {error}")))?;
    json.push('\n');
    Ok(json)
}

/// 片段内容摘要缓存：`clip_id -> sha256(compact json clip content)`。
/// 只被 transport/loop/section 等不改内容的结构操作复用，避免整池音符重序列化。
pub type ClipDigestCache = BTreeMap<EntityId, String>;

struct DigestHashWriter(yeban_model::AssetHasher);
impl std::io::Write for DigestHashWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn digest_of_serializable<T: serde::Serialize>(value: &T) -> Result<String, Fault> {
    let mut writer = std::io::BufWriter::with_capacity(
        64 * 1024,
        DigestHashWriter(yeban_model::AssetHasher::new()),
    );
    serde_json::to_writer(&mut writer, value)
        .map_err(|error| Fault::io_msg(format!("序列化工程摘要失败: {error}")))?;
    writer
        .flush()
        .map_err(|error| Fault::io_msg(format!("序列化工程摘要失败: {error}")))?;
    let inner = writer
        .into_inner()
        .map_err(|error| Fault::io_msg(format!("序列化工程摘要失败: {error}")))?;
    Ok(inner.0.finalize().as_str().to_owned())
}

fn clip_content_digest(content: &ClipContent) -> Result<String, Fault> {
    digest_of_serializable(content)
}

/// 工程内容摘要：对「结构骨架 + 每个片段内容摘要」的紧凑 JSON 求 SHA-256。
/// 大片段音符池不参与骨架序列化；`cache` 命中时只重算变化的片段内容（无变化则零片段深扫）。
pub fn digest_of_project_with_cache(
    project: &YebanProjectV1,
    cache: &ClipDigestCache,
) -> Result<(String, ClipDigestCache), Fault> {
    let mut new_cache = ClipDigestCache::new();
    let mut clip_pool = serde_json::Map::new();
    for (id, entry) in &project.clip_pool {
        let content_digest = match cache.get(id) {
            Some(cached) => cached.clone(),
            None => clip_content_digest(&entry.content)?,
        };
        new_cache.insert(*id, content_digest.clone());
        clip_pool.insert(
            id.to_canonical_string(),
            serde_json::json!({
                "id": entry.id.to_canonical_string(),
                "name": entry.name,
                "contentDigest": content_digest,
            }),
        );
    }
    let mut root = serde_json::Map::new();
    root.insert(
        "schema_version".to_owned(),
        serde_json::json!(project.schema_version),
    );
    root.insert(
        "min_reader_version".to_owned(),
        serde_json::json!(project.min_reader_version),
    );
    // Exclude volatile save-stamped `writer_version` and `metadata.modified_at_unix_ms`
    // so content digests stay identical across open, save, force-save, and reopen.
    root.insert(
        "id".to_owned(),
        serde_json::json!(project.id.to_canonical_string()),
    );
    root.insert("title".to_owned(), serde_json::json!(project.title));
    root.insert("author".to_owned(), serde_json::json!(project.author));
    root.insert(
        "license".to_owned(),
        serde_json::to_value(&project.license).map_err(serialization_fault)?,
    );
    root.insert(
        "attribution".to_owned(),
        serde_json::to_value(&project.attribution).map_err(serialization_fault)?,
    );
    root.insert("bpm".to_owned(), serde_json::json!(project.bpm));
    root.insert(
        "tempo_map".to_owned(),
        serde_json::to_value(&project.tempo_map).map_err(serialization_fault)?,
    );
    root.insert(
        "time_signature".to_owned(),
        serde_json::to_value(project.time_signature).map_err(serialization_fault)?,
    );
    root.insert(
        "time_signature_map".to_owned(),
        serde_json::to_value(&project.time_signature_map).map_err(serialization_fault)?,
    );
    root.insert(
        "key_signature".to_owned(),
        serde_json::to_value(project.key_signature).map_err(serialization_fault)?,
    );
    root.insert(
        "audio_config".to_owned(),
        serde_json::to_value(project.audio_config).map_err(serialization_fault)?,
    );
    root.insert("rng_seed".to_owned(), serde_json::json!(project.rng_seed));
    let mut metadata_value =
        serde_json::to_value(&project.metadata).map_err(serialization_fault)?;
    if let serde_json::Value::Object(map) = &mut metadata_value {
        map.remove("modified_at_unix_ms");
    }
    root.insert("metadata".to_owned(), metadata_value);
    root.insert(
        "transport".to_owned(),
        serde_json::to_value(project.transport).map_err(serialization_fault)?,
    );
    root.insert(
        "markers".to_owned(),
        serde_json::to_value(&project.markers).map_err(serialization_fault)?,
    );
    root.insert(
        "sections".to_owned(),
        serde_json::to_value(&project.sections).map_err(serialization_fault)?,
    );
    root.insert(
        "tracks".to_owned(),
        serde_json::to_value(&project.tracks).map_err(serialization_fault)?,
    );
    root.insert(
        "track_order".to_owned(),
        serde_json::to_value(&project.track_order).map_err(serialization_fault)?,
    );
    root.insert(
        "take_groups".to_owned(),
        serde_json::to_value(&project.take_groups).map_err(serialization_fault)?,
    );
    // ISS-MYAIR849-C004AA: placement_cues 是持久化字段，必须进摘要；
    // 漏掉时 setPlacementCue 改名不置 dirty、默认保存跳过写盘静默丢失。
    root.insert(
        "placement_cues".to_owned(),
        serde_json::to_value(&project.placement_cues).map_err(serialization_fault)?,
    );
    root.insert(
        "master_bus_track_id".to_owned(),
        serde_json::json!(project.master_bus_track_id.to_canonical_string()),
    );
    root.insert(
        "routing_graph".to_owned(),
        serde_json::to_value(&project.routing_graph).map_err(serialization_fault)?,
    );
    root.insert(
        "scenes".to_owned(),
        serde_json::to_value(&project.scenes).map_err(serialization_fault)?,
    );
    root.insert("clip_pool".to_owned(), serde_json::Value::Object(clip_pool));
    root.insert(
        "assets".to_owned(),
        serde_json::to_value(&project.assets).map_err(serialization_fault)?,
    );
    root.insert(
        "embedded_samples".to_owned(),
        serde_json::to_value(&project.embedded_samples).map_err(serialization_fault)?,
    );
    root.insert(
        "lyrics".to_owned(),
        serde_json::to_value(&project.lyrics).map_err(serialization_fault)?,
    );
    root.insert(
        "chords".to_owned(),
        serde_json::to_value(&project.chords).map_err(serialization_fault)?,
    );
    root.insert(
        "mod_routes".to_owned(),
        serde_json::to_value(&project.mod_routes).map_err(serialization_fault)?,
    );
    root.insert(
        "unknown_fields".to_owned(),
        serde_json::to_value(&project.unknown_fields).map_err(serialization_fault)?,
    );
    let digest = digest_of_serializable(&serde_json::Value::Object(root))?;
    Ok((digest, new_cache))
}

fn serialization_fault(error: serde_json::Error) -> Fault {
    Fault::io_msg(format!("序列化工程摘要失败: {error}"))
}

/// 流式计算工程内容摘要（骨架 + 片段内容摘要；冷启动建一次片段缓存）。
pub fn digest_of_project(project: &YebanProjectV1) -> Result<String, Fault> {
    Ok(digest_of_project_with_cache(project, &ClipDigestCache::new())?.0)
}

/// 产出 `.yeban` 容器的**字节**（`ARCH-SEC-003`）：工程 + 提交图谱 + CAS 资产池。
pub fn container_bytes(
    path: &Path,
    project: &YebanProjectV1,
    graph: &CommitGraph,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
) -> Result<Vec<u8>, Fault> {
    container_bytes_with_presets(path, project, graph, assets, &[])
}

/// 同 [`container_bytes`]，但把内嵌用户预制一并物化进包（设计稿 §5）：
pub fn container_bytes_with_presets(
    path: &Path,
    project: &YebanProjectV1,
    graph: &CommitGraph,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    presets: &[(String, Vec<u8>)],
) -> Result<Vec<u8>, Fault> {
    container_bytes_with_proposals(path, project, graph, assets, presets, None)
}

/// 同 [`container_bytes_with_presets`]，另加可选的未合并提案段
pub fn container_bytes_with_proposals(
    path: &Path,
    project: &YebanProjectV1,
    graph: &CommitGraph,
    assets: &BTreeMap<AssetHash, Vec<u8>>,
    presets: &[(String, Vec<u8>)],
    proposals: Option<&[u8]>,
) -> Result<Vec<u8>, Fault> {
    let history_dag = serde_json::to_vec(graph).map_err(|error| {
        fault_json!(io_error, format!("序列化提交图谱失败: {error}"), "specId": "ARCH-OPS-002")
    })?;
    let borrowed_assets: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();
    let borrowed_presets: Vec<(&str, &[u8])> = presets
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    // T-FIX-2020126 F1：MCP 保存与 app 保存漏斗同口径盖 writer_version
    // （复用模型层同一盖章序列化），盘上恒为本次构建，不误报兼容提示。
    let project_json = serialize_project_with_writer_version(project, DEFAULT_WRITER_VERSION)
        .map_err(|error| container_fault(path, &error))?;
    let empty_verified = std::collections::BTreeSet::new();
    write_project_container_preencoded_verified(
        &project_json,
        &history_dag,
        &borrowed_assets,
        &borrowed_presets,
        proposals,
        &empty_verified,
    )
    .map_err(|error| container_fault(path, &error))
}

/// 零克隆 + 免重复编码/哈希的增量容器打包入口（大工程高频保存快路径）。
pub fn container_bytes_preencoded_verified(
    path: &Path,
    project_json: &[u8],
    history_dag: &[u8],
    assets: &[(&AssetHash, &[u8])],
    presets: &[(&str, &[u8])],
    proposals: Option<&[u8]>,
    verified_asset_hashes: &std::collections::BTreeSet<AssetHash>,
) -> Result<Vec<u8>, Fault> {
    write_project_container_preencoded_verified(
        project_json,
        history_dag,
        assets,
        presets,
        proposals,
        verified_asset_hashes,
    )
    .map_err(|error| container_fault(path, &error))
}

/// 一次成功保存的持久化读数（T-FIX-498，与 app 侧 `save.rs` 的
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Durability {
    /// 文件内容与目录项都已落盘（rename 后的刷目录成功；`Windows` 分支不刷目录，
    Durable,
    /// 文件内容已落盘（`rename` 成功），但**目录项**持久化未能确认（Unix 刷目录失败）。
    Warning {
        /// 给用户看的一句话（带目录路径与底层错误，说清"文件已替换"这个事实）。
        message: String,
    },
}

impl Durability {
    /// 警告文案（[`Durability::Durable`] 恒为 [`Option::None`]）。
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        match self {
            Self::Durable => None,
            Self::Warning { message } => Some(message),
        }
    }
}

/// **原子**把 `bytes` 落盘到 `path`（同目录临时文件 + `fsync` + `rename` +
pub fn write_project_atomic(path: &Path, bytes: &[u8]) -> Result<(), Fault> {
    write_project_atomic_with_durability(path, bytes).map(|_| ())
}

/// 保存前校验目标父目录存在；缺失时给**业务对象**（path/parent）而不是内部锁路径。
pub fn ensure_save_parent(path: &Path) -> Result<(), Fault> {
    let parent = parent_dir(path);
    if parent.is_dir() {
        return Ok(());
    }
    Err(
        fault_json!(domain_with_data, ErrorCode::FileNotFound, format!("保存目标父目录不存在: {}", parent.display()), "field": "path",
        "path": path.display().to_string(),
        "parent": parent.display().to_string(),
        "reason": "parentDirectoryMissing",
        "nextStep": {
            "tool": "yeban_save_project",
            "action": "本工具不会自动创建父目录；先创建该父目录，或把 path 改为已存在目录下的文件后重试"
        }),
    )
}

/// **原子**把 `bytes` 落盘到 `path`，并返回持久化读数（[`Durability`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtomicWrite {
    /// 持久化裁决（`Durable` / `Warning`）。
    pub durability: Durability,
    /// 本次使用的同目录临时文件名。
    pub temp_name: String,
    /// 同一目标的临时文件残留（T-FIX-2020739）：陈旧的已清理、新鲜的
    /// 保留待披露；空数组表示同目录无残留。
    pub orphan_temps: Vec<OrphanTempFile>,
}

/// **原子**把 `bytes` 落盘到 `path`，返回持久化读数（[`Durability`]）。
pub fn write_project_atomic_with_durability(
    path: &Path,
    bytes: &[u8],
) -> Result<Durability, Fault> {
    write_project_atomic_with_details(path, bytes).map(|written| written.durability)
}

/// 与 [`write_project_atomic_with_durability`] 同一个协议，但可在分块写临时文件
/// 期间通过 `cancel` 中止，并在发布（轮转 `.bak` / rename）前调用 `before_commit`：
/// 返回 `false` 表示发布前已被取消，临时文件被清理、目标保持原状。
pub fn write_project_atomic_with_durability_cancellable(
    path: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
    before_commit: Option<&mut dyn FnMut() -> bool>,
) -> Result<Durability, Fault> {
    write_project_atomic_with_details_cancellable(path, bytes, cancel, before_commit)
        .map(|written| written.durability)
}

/// 与 [`write_project_atomic_with_durability`] 同一个协议，额外把临时文件名带出来。
pub fn write_project_atomic_with_details(path: &Path, bytes: &[u8]) -> Result<AtomicWrite, Fault> {
    write_project_atomic_with_details_cancellable(path, bytes, None, None)
}

/// 与 [`write_project_atomic_with_durability_cancellable`] 同一个协议，额外
/// 把临时文件名与同一目标的残留临时文件读数带出来（异步母带渲染回执用）。
pub fn write_project_atomic_with_details_cancellable(
    path: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
    mut before_commit: Option<&mut dyn FnMut() -> bool>,
) -> Result<AtomicWrite, Fault> {
    let parent = parent_dir(path);
    if !parent.is_dir() {
        return Err(Fault::io_msg(format!(
            "目标父目录不存在: {}",
            parent.display()
        )));
    }
    let stem = path.file_name().map_or_else(
        || String::from("project"),
        |name| name.to_string_lossy().into_owned(),
    );
    let temp = parent.join(format!(
        ".{stem}{TEMP_INFIX}{}",
        EntityId::new().to_canonical_string()
    ));
    let temp_name = temp.file_name().map_or_else(
        || String::from("project"),
        |name| name.to_string_lossy().into_owned(),
    );

    // Write and sync the new temp file BEFORE rotating backups so a disk-full or I/O
    // failure while writing never shifts away old `.bak` generations or leaves a
    // truncated newest `.bak` (ISS-MY6H2XZ4-E90ECD).
    let write_outcome = write_temp_synced_cancellable(&temp, bytes, cancel);
    if let Err(error) = write_outcome {
        let _ = fs::remove_file(&temp);
        return Err(from_io(
            &format!("原子保存 {} (临时文件 {})", path.display(), temp.display()),
            &error,
        ));
    }
    if cancel.is_some_and(|token| token.load(Ordering::Acquire)) {
        let _ = fs::remove_file(&temp);
        return Err(Fault::io_msg(format!(
            "原子写入在发布前已取消: {}",
            path.display()
        )));
    }
    if let Some(hook) = before_commit.as_mut()
        && !hook()
    {
        let _ = fs::remove_file(&temp);
        return Err(Fault::io_msg(format!(
            "原子写入在发布前被拒绝: {}",
            path.display()
        )));
    }
    // Rotate `.bak` .. `.bak.(N-1)` via hard-link (zero extra blocks, staged copy fallback)
    // right before atomically renaming `temp` over `path`.
    // ISS-MXV04LCC-6D5B68: preserve existing file permissions on Unix before rename
    // so overwriting a 0600 file never silently widens it to 0644.
    #[cfg(unix)]
    if let Ok(existing_meta) = fs::symlink_metadata(path)
        && existing_meta.file_type().is_file()
    {
        let _ = fs::set_permissions(&temp, existing_meta.permissions());
    }
    if let Err(error) = yeban_model::container::backup::rotate_project_backups_for_atomic_replace(
        path,
        yeban_model::container::backup::DEFAULT_BACKUP_GENERATIONS,
    ) {
        eprintln!(
            "mcp backup rotation failed (save still proceeded): target={} error={error}",
            path.display()
        );
    }
    let outcome = fs::rename(&temp, path);
    if outcome.is_err() {
        let _ = fs::remove_file(&temp);
    }
    outcome.map_err(|error| {
        from_io(
            &format!("原子保存 {} (临时文件 {})", path.display(), temp.display()),
            &error,
        )
    })?;

    // T-FIX-2020739：同目标残留临时文件——陈旧的清理、新鲜的保留，
    // 逐条带回回执披露，绝不与新文件静默共存。
    let orphan_temps = scan_orphan_temp_files(&parent, Some(&stem), true);

    #[cfg(unix)]
    if let Err(source) = sync_directory(&parent) {
        return Ok(AtomicWrite {
            durability: Durability::Warning {
                message: format!(
                    "文件已替换，但目录项未确认持久化（刷目录 `{}` 失败: {source}）",
                    parent.display()
                ),
            },
            temp_name,
            orphan_temps,
        });
    }

    Ok(AtomicWrite {
        durability: Durability::Durable,
        temp_name,
        orphan_temps,
    })
}

/// 第 3.5 步的本体（Unix）：打开目录并 `sync_all`。
#[cfg(unix)]
fn sync_directory(dir: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    {
        if DIR_SYNC_INJECTION.with(std::cell::Cell::get) {
            return Err(std::io::Error::other("注入的目录刷盘失败（判据）"));
        }
    }
    fs::File::open(dir).and_then(|handle| handle.sync_all())
}

#[cfg(all(test, unix))]
thread_local! {
    pub(crate) static DIR_SYNC_INJECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// 三阶段写入本体；失败时不留半成品（调用方负责清理临时文件）。
/// 给出 `cancel` 时按 1 MiB 分块写，并在每块前与刷盘前检查取消令牌。
fn write_temp_synced_cancellable(
    temp: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> std::io::Result<()> {
    const CANCEL_CHUNK_BYTES: usize = 1024 * 1024;
    let mut file = OpenOptions::new().write(true).create_new(true).open(temp)?;
    if let Some(token) = cancel {
        for chunk in bytes.chunks(CANCEL_CHUNK_BYTES) {
            if token.load(Ordering::Acquire) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "atomic write cancelled",
                ));
            }
            file.write_all(chunk)?;
        }
        if token.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "atomic write cancelled",
            ));
        }
    } else {
        file.write_all(bytes)?;
    }
    file.sync_all()
}

/// 父目录（没有父目录时用 `.`，而不是空 `Path`）。
#[must_use]
pub fn parent_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// 工程容器扩展名（不含点）。
const PROJECT_EXTENSION: &str = "yeban";
/// 工程锁文件名后缀。
const PROJECT_LOCK_SUFFIX: &str = ".yeban.lock";

thread_local! {
    static SANDBOX_PROJECT_OVERRIDE: std::cell::RefCell<Option<Option<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

/// Temporarily overrides the project path used as the default export sandbox root
/// on the current thread (restored on normal return or panic unwind).
pub(crate) fn with_sandbox_project_path<R>(sandbox: Option<&Path>, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<Option<PathBuf>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            SANDBOX_PROJECT_OVERRIDE.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let prev =
        SANDBOX_PROJECT_OVERRIDE.with(|slot| slot.replace(Some(sandbox.map(Path::to_path_buf))));
    let _reset = Reset(prev);
    f()
}

fn effective_sandbox_project_path<R>(
    fallback: Option<&Path>,
    f: impl FnOnce(Option<&Path>) -> R,
) -> R {
    SANDBOX_PROJECT_OVERRIDE.with(|slot| {
        let borrow = slot.borrow();
        let chosen = match borrow.as_ref() {
            Some(override_path) => override_path.as_deref(),
            None => fallback,
        };
        f(chosen)
    })
}

/// 导出路径的 `~` 展开（T-FIX-2021208）：`~` 与 `~/...` 统一展开到家目录，
/// 所有导出工具共用这一份，避免 render_master 响亮失败而 export_stems
/// 静默写进字面 `./~/` 的不对称。`~user` 形式不展开（不是当前用户家目录
/// 的约定写法）；家目录不可定位时响亮拒绝，绝不回退字面路径。
pub(crate) fn expand_tilde_path(path: &Path) -> Result<PathBuf, Fault> {
    let home = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .map(PathBuf::from);
    expand_tilde_path_with_home(path, home.as_deref())
}

fn expand_tilde_path_with_home(path: &Path, home: Option<&Path>) -> Result<PathBuf, Fault> {
    let mut components = path.components();
    match components.next() {
        Some(Component::Normal(first)) if first == "~" => {}
        _ => return Ok(path.to_path_buf()),
    }
    let Some(home) = home.filter(|home| !home.as_os_str().is_empty()) else {
        return Err(fault_json!(
            invalid_param,
            format!(
                "无法展开 `~` 路径 {}：HOME / USERPROFILE 均未设置，拒绝写进字面 `~` 目录",
                path.display()
            ),
            "reason": "homeDirectoryUnavailable",
            "path": path.display().to_string(),
            "hint": "改用绝对路径，或为服务进程设置 HOME",
        ));
    };
    Ok(home.join(components.as_path()))
}

/// 生成一个**文件**产物：校验扩展名、拒绝目录/受保护目标。
pub(crate) fn guard_file_output(
    output: &Path,
    project_path: Option<&Path>,
    expected_extension: &str,
) -> Result<(), Fault> {
    effective_sandbox_project_path(project_path, |sandbox| {
        guard_file_output_with_sandbox(output, project_path, sandbox, expected_extension)
    })
}

/// 生成一个**文件**产物，并把「活跃工程自覆写保护」与「默认导出沙箱根」解耦。
/// 用于 MCP 为 `sample`-only 打开物化在 `/tmp` 的临时副本：沙箱根传 `None`（回退 cwd），
/// 同时仍阻止覆写 `/tmp` 里的活跃副本本身。
pub(crate) fn guard_file_output_with_sandbox(
    output: &Path,
    project_path: Option<&Path>,
    sandbox_project_path: Option<&Path>,
    expected_extension: &str,
) -> Result<(), Fault> {
    guard_file_output_inner(
        output,
        project_path,
        sandbox_project_path,
        Some(&[expected_extension]),
    )
}

/// 生成一个**文件**产物：校验一组等价扩展名、拒绝目录/受保护目标，并独立指定默认导出沙箱根。
pub(crate) fn guard_file_output_with_extensions_and_sandbox(
    output: &Path,
    project_path: Option<&Path>,
    sandbox_project_path: Option<&Path>,
    expected_extensions: &[&str],
) -> Result<(), Fault> {
    guard_file_output_inner(
        output,
        project_path,
        sandbox_project_path,
        Some(expected_extensions),
    )
}

/// 判断两个路径是否指向同一目标（含相对路径、硬链接与符号链接）。
pub(crate) fn paths_refer_to_same_target(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    if same_file(left, right).unwrap_or(false) {
        return true;
    }
    match (resolve_target(left), resolve_target(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// T-FIX-2018801：导出目标已存在 ⇒ 响亮拒绝覆盖（与 CLI `TargetExists` 同口径）。
///
/// 用 `symlink_metadata` 判存在：悬空符号链接也算已存在，rename 不得顶掉它。
pub(crate) fn ensure_export_target_absent(output: &Path) -> Result<(), Fault> {
    if fs::symlink_metadata(output).is_ok() {
        return Err(fault_json!(
            conflict,
            format!("目标已存在，拒绝覆盖：{}", output.display()),
            "reason": "exportTargetExists",
            "path": output.display().to_string(),
        ));
    }
    Ok(())
}

/// ISS-MYABJ09P-EE3D5B：异步渲染启动时捕获输出父目录的解析后落点。
///
/// 父目录在启动时已是符号链接是合法目的地（解析结果即校验过的落点）；
/// 危险的是渲染期间父目录被换成指向别处的符号链接，最终写入会静默改道。
pub(crate) fn resolved_output_parent(output: &Path) -> Result<PathBuf, Fault> {
    resolve_target(&parent_dir(output))
}

/// 在途输出路径预留的归一化比较键（ISS-MYCGP87O-D0DB02）：同一文件的
/// 不同写法必须得到同一键，否则 `real/./alias.wav` 或经符号链接目录的
/// 别名会绕过 `renderOutputPathInUse` 准入检查、被 accepted/queued 后
/// 才异步失败。登记（`TaskState::set_paths`）与准入比较共用本函数，
/// 只此一处定义。
///
/// 归一化顺序：目标已存在时整体 canonicalize（连末段符号链接一并
/// 解析）；否则 canonicalize 已存在的父目录（内核解析 `.`/`..` 与
/// 目录符号链接）再拼回文件名；父目录不存在时退到最近已存在祖先的
/// 解析（`resolve_target`，词面消解 `.`/`..`）；再失败退词面绝对路径。
/// 永不失败：键只用于相等比较，退化路径仍与自身相等。
pub(crate) fn normalized_output_path_key(output: &Path) -> PathBuf {
    let key = if let Ok(canonical) = fs::canonicalize(output) {
        canonical
    } else if let Some(file_name) = output.file_name()
        && let Ok(parent) = fs::canonicalize(parent_dir(output))
    {
        parent.join(file_name)
    } else if let Ok(resolved) = resolve_target(output) {
        resolved
    } else if let Ok(absolute) = absolute_lexical(output) {
        absolute
    } else {
        output.to_path_buf()
    };
    // Windows 文件系统默认大小写不敏感：末段文件尚不存在时
    // canonicalize 给不出磁盘上的真实大小写，键统一小写比较。
    #[cfg(windows)]
    let key = PathBuf::from(key.to_string_lossy().to_lowercase());
    key
}

/// 异步渲染启动时捕获的输出目标身份（ISS-MYA9EF17-9A669A）。
///
/// `overwrite:true` 是启动时刻对当时目标的授权，不是无限期授权：
/// 渲染期间目标被新建（启动时不存在）或被改写/替换时，旧任务的
/// 最终发布不得静默覆盖这份更新的文件（典型：close 后重开做同步
/// 渲染，孤儿异步任务随后落盘顶掉它，同步回执 sha 与磁盘分叉）。
/// 身份 = 存在性 + 类型 + 长度 + mtime + 符号链接指向（unix 另加
/// dev/ino 区分同名替换）；不读文件内容，大文件零额外成本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutputTargetSnapshot(Option<TargetIdentity>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct TargetIdentity {
    is_symlink: bool,
    is_dir: bool,
    len: u64,
    modified: Option<SystemTime>,
    link_target: Option<PathBuf>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

/// 捕获输出目标当前身份；不存在记为缺席，其余元数据错误响亮失败。
pub(crate) fn capture_output_target(output: &Path) -> Result<OutputTargetSnapshot, Fault> {
    match fs::symlink_metadata(output) {
        Ok(metadata) => {
            #[cfg(unix)]
            let (dev, ino) = {
                use std::os::unix::fs::MetadataExt as _;
                (metadata.dev(), metadata.ino())
            };
            Ok(OutputTargetSnapshot(Some(TargetIdentity {
                is_symlink: metadata.file_type().is_symlink(),
                is_dir: metadata.is_dir(),
                len: metadata.len(),
                modified: metadata.modified().ok(),
                link_target: if metadata.file_type().is_symlink() {
                    fs::read_link(output).ok()
                } else {
                    None
                },
                #[cfg(unix)]
                dev,
                #[cfg(unix)]
                ino,
            })))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(OutputTargetSnapshot(None))
        }
        Err(error) => Err(from_io(
            &format!("读取输出目标元数据 {}", output.display()),
            &error,
        )),
    }
}

/// 发布前复检：目标身份与启动捕获不一致 ⇒ 响亮拒绝、不落盘，
/// 更新的文件原样保留；调用方确认后重新启动渲染即可。
pub(crate) fn ensure_output_target_unchanged(
    output: &Path,
    expected: &OutputTargetSnapshot,
) -> Result<(), Fault> {
    if &capture_output_target(output)? == expected {
        return Ok(());
    }
    Err(fault_json!(
        conflict,
        format!(
            "输出目标在渲染期间被新建或改写，拒绝以启动时的覆盖授权顶掉更新的文件：{}",
            output.display()
        ),
        "reason": "outputTargetChangedDuringRender",
        "path": output.display().to_string(),
        "targetExistedAtStart": expected.0.is_some(),
        "hint": "目标文件比本次渲染更新；确认要覆盖它后重新启动渲染",
    ))
}

/// 最终写入前复检：父目录解析后落点与启动捕获不一致 ⇒ 响亮拒绝、不落盘。
pub(crate) fn ensure_output_parent_unchanged(output: &Path, expected: &Path) -> Result<(), Fault> {
    let actual = resolved_output_parent(output)?;
    if actual != expected {
        return Err(fault_json!(
            conflict,
            format!(
                "输出父目录在渲染期间被更换（启动时解析为 {}，写入前解析为 {}），拒绝改道写入：{}",
                expected.display(),
                actual.display(),
                output.display()
            ),
            "reason": "outputParentChanged",
            "path": output.display().to_string(),
            "expectedParent": expected.display().to_string(),
            "actualParent": actual.display().to_string(),
            "hint": "父目录可能在渲染期间被替换为符号链接；确认目标目录后重新启动渲染",
        ));
    }
    Ok(())
}

/// 生成 bundle 内部文件：拒绝目录/受保护目标，但不按用户文件名校验扩展名。
#[cfg(feature = "experimental-logic-export")]
pub(crate) fn guard_generated_file_output(
    output: &Path,
    project_path: Option<&Path>,
) -> Result<(), Fault> {
    guard_file_output_inner(output, project_path, project_path, None)
}

/// 可选的 MCP 导出沙箱根目录环境变量（非空时限制所有导出文件与目录落在该目录之内）。
pub const ENV_EXPORT_ROOT: &str = "YEBAN_MCP_EXPORT_ROOT";

fn guard_export_root_with(
    resolved: &Path,
    output: &Path,
    sandbox_root: Option<&Path>,
) -> Result<(), Fault> {
    let Some(root) = sandbox_root else {
        return Ok(());
    };
    let resolved_root = resolve_target(root)?;
    if !resolved.starts_with(&resolved_root) {
        return Err(fault_json!(
            invalid_param,
            format!(
                "输出路径超出导出沙箱根目录（{}）: {}",
                resolved_root.display(),
                output.display()
            ),
            "rule": "exportPathOutsideSandboxRoot",
            "outputPath": output.display().to_string(),
            "resolvedPath": resolved.display().to_string(),
            "sandboxRoot": resolved_root.display().to_string(),
            "env": ENV_EXPORT_ROOT,
        ));
    }
    Ok(())
}

thread_local! {
    /// 当 GUI 通过原生文件夹选择对话框显式挑选了输出目录时，放行默认导出沙箱根校验
    /// （显式设置了 `YEBAN_MCP_EXPORT_ROOT` 时仍以该环境变量为准；保护活跃工程、
    /// `.yeban.lock`、符号链接、扩展名及 `stemFileEscapedOutDir` 均保持不变）。
    static ALLOW_USER_PICKED_OUTSIDE_SANDBOX: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// 在作用域内放行 GUI 用户显式选定的输出目录（不影响 MCP 工具默认沙箱）。
pub(crate) fn with_user_picked_output_dir<R>(f: impl FnOnce() -> R) -> R {
    ALLOW_USER_PICKED_OUTSIDE_SANDBOX.with(|flag| {
        let prev = flag.replace(true);
        struct Reset<'a>(&'a std::cell::Cell<bool>, bool);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let _reset = Reset(flag, prev);
        f()
    })
}

fn guard_export_root(
    resolved: &Path,
    output: &Path,
    project_path: Option<&Path>,
) -> Result<(), Fault> {
    let explicit_root = match std::env::var_os(ENV_EXPORT_ROOT) {
        None => None,
        Some(value) if value.to_string_lossy().trim().is_empty() => {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "`{ENV_EXPORT_ROOT}` is set to an empty or whitespace-only value; unset it to use default roots or set an absolute directory path"
                ),
                "rule": "emptyExportRootEnv",
                "reason": "emptyExportRootEnv",
                "env": ENV_EXPORT_ROOT,
                "outputPath": output.display().to_string(),
            ));
        }
        Some(value) => Some(PathBuf::from(value)),
    };
    if let Some(ref root) = explicit_root {
        return guard_export_root_with(resolved, output, Some(root));
    }
    if ALLOW_USER_PICKED_OUTSIDE_SANDBOX.with(std::cell::Cell::get) {
        return Ok(());
    }
    let lexical = absolute_lexical(output)?;
    let raw_temp = std::env::temp_dir();
    let temp_root = resolve_target(&raw_temp).ok();
    let lexical_in_temp = lexical.starts_with(&raw_temp)
        || temp_root
            .as_ref()
            .is_some_and(|tmp| lexical.starts_with(tmp));
    if lexical_in_temp
        && let Some(ref tmp) = temp_root
        && resolved.starts_with(tmp)
    {
        return Ok(());
    }
    // 未设 YEBAN_MCP_EXPORT_ROOT 时默认允许两个合法根：工程所在目录与进程 cwd。
    // 旧实现只取工程目录，导致「工程在 A、从 B 启动/导出到 B」被拒而只能落到 /tmp。
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(parent) = project_path.and_then(Path::parent) {
        roots.push(parent.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        let same = roots
            .iter()
            .any(|root| match (resolve_target(root), resolve_target(&cwd)) {
                (Ok(a), Ok(b)) => a == b,
                _ => root == &cwd,
            });
        if !same {
            roots.push(cwd);
        }
    }
    // Also allow the user preset library directory when no explicit
    // YEBAN_MCP_EXPORT_ROOT is configured (on Windows `%APPDATA%\yeban\presets`
    // often lives on a different drive than the project or workspace cwd).
    if let Ok(preset_dir) = yeban_model::preset::user_preset_library_dir() {
        let same =
            roots.iter().any(
                |root| match (resolve_target(root), resolve_target(&preset_dir)) {
                    (Ok(a), Ok(b)) => a == b,
                    _ => root == &preset_dir,
                },
            );
        if !same {
            roots.push(preset_dir);
        }
    }
    if roots.is_empty() {
        return Ok(());
    }
    guard_export_roots_with(resolved, output, &roots)
}

fn guard_export_roots_with(resolved: &Path, output: &Path, roots: &[PathBuf]) -> Result<(), Fault> {
    for root in roots {
        if guard_export_root_with(resolved, output, Some(root)).is_ok() {
            return Ok(());
        }
    }
    // 全部根都不包含目标时复用单根拒绝形状；优先指向工程根（若存在），否则 cwd。
    guard_export_root_with(resolved, output, roots.first().map(PathBuf::as_path))
}

fn reject_non_directory_parent(output: &Path) -> Result<(), Fault> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
        && parent.exists()
        && !parent.is_dir()
    {
        return Err(fault_json!(
            invalid_param,
            format!("输出父目录不存在或不是目录: `{}`", parent.display()),
            "reason": "outputParentDirectoryMissing",
            "field": "path",
            "path": output.display().to_string(),
            "parent": parent.display().to_string(),
            "hint": "请先创建目标目录或改为已存在的输出目录后重试",
        ));
    }
    Ok(())
}

fn guard_file_output_inner(
    output: &Path,
    project_path: Option<&Path>,
    sandbox_project_path: Option<&Path>,
    expected_extensions: Option<&[&str]>,
) -> Result<(), Fault> {
    guard_file_output_inner_preamble(output)?;
    reject_non_directory_parent(output)?;
    let resolved = resolve_target(output)?;
    guard_export_root(&resolved, output, sandbox_project_path)?;
    // ISS-MXX60UTZ / ISS-MXX60U2C: reject dangling symlinks, dirs, and non-regular files upfront.
    reject_non_regular_output_target(output)?;
    if let Some(project) = project_path {
        if same_file(output, project)? || resolved == resolve_target(project)? {
            return Err(protected_fault(
                output,
                "activeProject",
                Some(project),
                "输出路径解析后就是当前活跃工程；导出会覆写工程字节，已拒绝",
            ));
        }
        let active_lock = lock::lock_path(project);
        if same_file(output, &active_lock)? || resolved == resolve_target(&active_lock)? {
            return Err(protected_fault(
                output,
                "lockFile",
                Some(&active_lock),
                "输出路径解析后就是当前活跃工程的锁文件（.yeban.lock）；已拒绝",
            ));
        }
    }
    if is_lock_name(output) || is_lock_name(&resolved) {
        return Err(protected_fault(
            output,
            "lockFile",
            Some(&resolved),
            "输出路径是 .yeban.lock（工程排他锁）；改用普通输出文件名，不要碰锁文件",
        ));
    }
    if let Ok(metadata) = fs::metadata(output)
        && metadata.is_dir()
    {
        return Err(directory_fault(output));
    }
    if is_project_name(&resolved) {
        return Err(protected_fault(
            output,
            "projectFile",
            Some(&resolved),
            "输出目标是 .yeban 工程文件；导出工具不能把音频/工程字节写进别的工程",
        ));
    }
    guard_hardlink_alias(output, project_path)?;
    if let Some(expected_extensions) = expected_extensions
        && !expected_extensions
            .iter()
            .any(|expected| has_extension(&resolved, expected))
    {
        return Err(extension_fault(output, expected_extensions, &resolved));
    }
    Ok(())
}

/// 新建/另存工程：必须是 `.yeban` 文件，且不能是目录或受保护硬链接别名。
pub(crate) fn guard_project_output(output: &Path) -> Result<(), Fault> {
    reject_placeholder_output_path(output)?;
    // ISS-MXSIZYZS: reject when parent path exists as a non-directory file before resolving target;
    // allow not-yet-created subdirectories so auto-create contracts keep working.
    reject_non_directory_parent(output)?;
    let resolved = resolve_target(output)?;
    reject_non_regular_output_target(output)?;
    if is_lock_name(output) || is_lock_name(&resolved) {
        return Err(protected_fault(
            output,
            "lockFile",
            Some(&resolved),
            "工程目标不能是 .yeban.lock；换一个新工程路径",
        ));
    }
    guard_hardlink_alias(output, None)?;
    if !has_extension(&resolved, PROJECT_EXTENSION) {
        return Err(extension_fault(output, &[PROJECT_EXTENSION], &resolved));
    }
    // ISS-MY7KJWF7-77269D: reject whitespace-only stems and control characters in project filenames.
    if let Some(file_name) = output.file_name().and_then(|n| n.to_str())
        && (file_name.chars().any(char::is_control)
            || output
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.trim().is_empty()))
    {
        return Err(fault_json!(
            invalid_param,
            format!("工程文件名非法（不能含控制字符或为空白）: `{file_name}`"),
            "field": "path",
            "reason": "invalidProjectFileName",
            "path": output.display().to_string(),
        ));
    }
    Ok(())
}

/// 拒绝 shell 风格 `~` / `~/...` 输出路径：MCP 参数不是 shell，不会展开
/// 家目录；静默按字面量建 `./~/` 目录会写到错误位置（ISS-MYC9JW12-EB6DE5）。
fn reject_tilde_output_path(output: &Path) -> Result<(), Fault> {
    let first_is_tilde = matches!(
        output.components().next(),
        Some(Component::Normal(name)) if name.to_string_lossy().starts_with('~')
    );
    if !first_is_tilde {
        return Ok(());
    }
    let raw = output.to_string_lossy();
    Err(fault_json!(
        invalid_param,
        format!("输出路径不支持 shell 家目录展开（~）：{raw}"),
        "rule": "tildePathNotExpanded",
        "reason": "tildePathNotExpanded",
        "field": "path",
        "outputPath": raw.into_owned(),
        "hint": "参数不是 shell，不会把 ~ 展开成家目录；请改用绝对路径（自行展开 $HOME）或项目/当前目录下的相对路径",
    ))
}

/// Reject template placeholder paths such as `<output.wav>` or `{master.wav}`.
fn reject_placeholder_output_path(output: &Path) -> Result<(), Fault> {
    reject_tilde_output_path(output)?;
    let raw = output.to_string_lossy();
    let has_angle = raw.find('<').is_some_and(|i| raw[i + 1..].contains('>'));
    let has_brace = raw.find('{').is_some_and(|i| raw[i + 1..].contains('}'));
    if has_angle || has_brace {
        return Err(fault_json!(
            invalid_param,
            format!("output path contains a template placeholder and was rejected: {raw}"),
            "reason": "placeholderOutputPath",
            "path": raw.into_owned(),
        ));
    }
    Ok(())
}

/// Reject dangling symlinks, directories, and non-regular files (FIFO/device/socket).
fn reject_non_regular_output_target(output: &Path) -> Result<(), Fault> {
    if let Ok(meta) = fs::symlink_metadata(output) {
        if meta.file_type().is_symlink() && fs::metadata(output).is_err() {
            return Err(fault_json!(
                conflict,
                format!("output target is a dangling symlink, refusing write: {}", output.display()),
                "reason": "danglingSymlinkTarget",
                "path": output.display().to_string(),
            ));
        }
        if meta.is_dir() {
            return Err(directory_fault(output));
        }
        if let Ok(followed) = fs::metadata(output)
            && !followed.is_file()
        {
            return Err(fault_json!(
                invalid_param,
                format!(
                    "output target is not a regular file (FIFO/device/socket would block write), refusing export: {}",
                    output.display()
                ),
                "reason": "outputTargetNotRegularFile",
                "path": output.display().to_string(),
            ));
        }
    }
    Ok(())
}

fn guard_file_output_inner_preamble(output: &Path) -> Result<(), Fault> {
    reject_placeholder_output_path(output)
}
pub(crate) fn guard_directory_output(
    output: &Path,
    project_path: Option<&Path>,
) -> Result<(), Fault> {
    effective_sandbox_project_path(project_path, |sandbox| {
        guard_directory_output_with_sandbox(output, project_path, sandbox)
    })
}

/// 同 [`guard_directory_output`]，但允许独立指定默认导出沙箱根的工程路径。
pub(crate) fn guard_directory_output_with_sandbox(
    output: &Path,
    project_path: Option<&Path>,
    sandbox_project_path: Option<&Path>,
) -> Result<(), Fault> {
    reject_tilde_output_path(output)?;
    // ISS-MXX60U2C-552548: reject dangling symlinks upfront before resolve_target falls back to parent dir.
    if let Ok(meta) = fs::symlink_metadata(output)
        && meta.file_type().is_symlink()
        && fs::metadata(output).is_err()
    {
        return Err(fault_json!(
            conflict,
            format!("输出目录是悬空符号链接，拒绝写入: {}", output.display()),
            "reason": "danglingSymlinkTarget",
            "field": "outDir",
            "path": output.display().to_string(),
        ));
    }
    let resolved = resolve_target(output)?;
    guard_export_root(&resolved, output, sandbox_project_path)?;
    if let Ok(metadata) = fs::metadata(output)
        && !metadata.is_dir()
    {
        return Err(
            fault_json!(invalid_param, format!("输出目录不是目录: {}", output.display()), "rule": "outputPathIsNotDirectory",
                "field": "outDir",
                "outputPath": output.display().to_string(),
                "resolvedPath": resolved.display().to_string(),
                "hint": "给一个目录路径（已存在或可创建）；不要把工程/锁文件当输出目录",),
        );
    }
    if is_lock_name(output) || is_lock_name(&resolved) {
        return Err(protected_fault(
            output,
            "lockFile",
            Some(&resolved),
            "输出目录不能是 .yeban.lock；换一个普通目录",
        ));
    }
    if let Some(project) = project_path {
        if same_file(output, project)? || resolved == resolve_target(project)? {
            return Err(protected_fault(
                output,
                "activeProject",
                Some(project),
                "输出目录解析后是当前活跃工程文件；换一个普通目录",
            ));
        }
        let active_lock = lock::lock_path(project);
        if same_file(output, &active_lock)? || resolved == resolve_target(&active_lock)? {
            return Err(protected_fault(
                output,
                "lockFile",
                Some(&active_lock),
                "输出目录解析后是当前活跃工程的锁文件；换一个普通目录",
            ));
        }
    }
    Ok(())
}

fn extension_fault(output: &Path, expected: &[&str], resolved: &Path) -> Fault {
    let expected_display = expected
        .iter()
        .map(|extension| format!(".{extension}"))
        .collect::<Vec<_>>()
        .join("/");
    let received = resolved
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_else(|| "<无扩展名>".to_owned());
    fault_json!(invalid_param, format!(
            "输出路径扩展名与产物不符: {} (期望 {expected_display}, 实际 {received})",
            output.display()
        ), "rule": "outputExtensionMismatch",
            "field": "path",
            "outputPath": output.display().to_string(),
            "resolvedPath": resolved.display().to_string(),
            "expectedExtension": expected_display,
            "receivedExtension": received,
            "hint": format!(
                "把输出文件名改成 {expected_display} 后缀（大小写不敏感）；本工具按产物容器类型校验，不能把 WAV/MIDI/工程字节写进别的扩展名"
            ),)
}

fn directory_fault(output: &Path) -> Fault {
    fault_json!(invalid_param, format!("输出路径本身是目录, 不能当文件覆写: {}", output.display()), "rule": "outputPathIsDirectory",
            "field": "path",
            "outputPath": output.display().to_string(),
            "hint": "换成目录里的具体文件名；目录路径只接受 outDir 类参数",)
}

fn protected_fault(
    output: &Path,
    target_kind: &str,
    protected: Option<&Path>,
    hint: &str,
) -> Fault {
    fault_json!(invalid_param, format!(
            "输出路径命中受保护目标 ({target_kind}): {}",
            output.display()
        ), "rule": "protectedOutputTarget",
            "field": "path",
            "outputPath": output.display().to_string(),
            "targetKind": target_kind,
            "protectedPath": protected.map(|path| path.display().to_string()),
            "hint": hint,)
}

fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension().is_some_and(|extension| {
        extension
            .to_string_lossy()
            .trim_start_matches('.')
            .eq_ignore_ascii_case(expected)
    })
}

fn is_project_name(path: &Path) -> bool {
    has_extension(path, PROJECT_EXTENSION)
}

fn is_lock_name(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(PROJECT_LOCK_SUFFIX)
    })
}

/// 解析路径到"最深存在祖先 canonicalize + 尚不存在尾段"的规范形状。
fn resolve_target(path: &Path) -> Result<PathBuf, Fault> {
    let lexical = absolute_lexical(path)?;
    if let Ok(canonical) = fs::canonicalize(&lexical) {
        return Ok(canonical);
    }
    let mut ancestor = lexical.clone();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        let name = some_or_return!(
            ancestor.file_name().map(std::ffi::OsStr::to_os_string),
            Err(io_fault(path, "路径没有可解析的祖先目录"))
        );
        tail.push(name);
        if !ancestor.pop() {
            return Err(io_fault(path, "路径没有可解析的祖先目录"));
        }
        if let Ok(canonical) = fs::canonicalize(&ancestor) {
            let mut resolved = canonical;
            for component in tail.iter().rev() {
                resolved.push(component);
            }
            return Ok(normalize_lexical(&resolved));
        }
    }
}

fn absolute_lexical(path: &Path) -> Result<PathBuf, Fault> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| io_fault(path, &format!("取当前目录失败: {error}")))?
            .join(path)
    };
    Ok(normalize_lexical(&absolute))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(value) => normalized.push(value),
        }
    }
    normalized
}

fn io_fault(path: &Path, reason: &str) -> Fault {
    fault_json!(io_error, format!("解析输出路径失败 {}: {reason}", path.display()), "field": "path",
            "outputPath": path.display().to_string(),
            "hint": reason,)
}

fn same_file(left: &Path, right: &Path) -> Result<bool, Fault> {
    // ISS-MY9X3IGR-FC5F01: identity must come from metadata, never from
    // opening the file — an existing export target that is not readable
    // by this process (mode/owner) otherwise fails the guard with EACCES
    // before the overwrite decision, breaking `overwrite:true` and
    // masking the clear target-exists error.
    fn identity(path: &Path) -> Result<Option<(u64, u64)>, Fault> {
        match fs::metadata(path) {
            Ok(meta) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    Ok(Some((meta.dev(), meta.ino())))
                }
                #[cfg(not(unix))]
                {
                    let _ = meta;
                    Ok(None)
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_fault(path, &format!("读取文件身份失败: {error}"))),
        }
    }
    match (identity(left)?, identity(right)?) {
        (Some(a), Some(b)) => Ok(a == b),
        _ => Ok(false),
    }
}

#[cfg(unix)]
fn is_multi_hardlink(path: &Path) -> Result<bool, Fault> {
    use std::os::unix::fs::MetadataExt;
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_file() && meta.nlink() > 1),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_fault(path, &format!("读取硬链接计数失败: {error}"))),
    }
}

#[cfg(not(unix))]
fn is_multi_hardlink(_path: &Path) -> Result<bool, Fault> {
    Ok(false)
}

fn matching_protected_peer(
    output: &Path,
    dir: &Path,
) -> Result<Option<(&'static str, PathBuf)>, Fault> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(None);
    };
    for entry in entries.flatten() {
        let candidate = entry.path();
        if candidate == output {
            continue;
        }
        let kind = if is_lock_name(&candidate) {
            Some("lockFile")
        } else if is_project_name(&candidate) {
            Some("projectFile")
        } else {
            None
        };
        if let Some(kind) = kind
            && same_file(output, &candidate)?
        {
            return Ok(Some((kind, candidate)));
        }
    }
    Ok(None)
}

/// 检查已有目标文件是否为受保护工程/锁文件的硬链接别名（`ISS-MXW809HP-130814`）。
fn guard_hardlink_alias(output: &Path, project_path: Option<&Path>) -> Result<(), Fault> {
    let exists = match fs::metadata(output) {
        Ok(meta) => meta.is_file(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(io_fault(output, &format!("检查目标文件失败: {error}"))),
    };
    if !exists {
        return Ok(());
    }
    let out_parent = output.parent();
    if let Some(parent) = out_parent
        && let Some((kind, peer)) = matching_protected_peer(output, parent)?
    {
        return Err(protected_fault(
            output,
            kind,
            Some(&peer),
            "输出路径与受保护的工程/锁文件共享同一 inode（硬链接别名），已拒绝",
        ));
    }
    if let Some(proj_parent) = project_path.and_then(Path::parent)
        && Some(proj_parent) != out_parent
        && let Some((kind, peer)) = matching_protected_peer(output, proj_parent)?
    {
        return Err(protected_fault(
            output,
            kind,
            Some(&peer),
            "输出路径与受保护的工程/锁文件共享同一 inode（硬链接别名），已拒绝",
        ));
    }
    if is_multi_hardlink(output)? {
        return Err(protected_fault(
            output,
            "hardlink",
            None,
            "拒绝覆写多硬链接文件（可能与其它目录下的工程或锁文件共享同一 inode）",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod writer_version_stamp_tests {
    use super::*;

    /// T-FIX-2020126 F1 红对照：旧构建工程经 MCP 保存漏斗落盘后，
    /// 盘上 writer_version 必须是本次构建（修前原样保留旧值）。
    #[test]
    fn mcp_container_bytes_stamp_current_writer_version() {
        let mut project = yeban_model::samples::demo_project();
        project.writer_version = "yeban-old-build-0.0.0".to_owned();
        let bytes = container_bytes(
            Path::new("stamp.yeban"),
            &project,
            &CommitGraph::new(),
            &BTreeMap::new(),
        )
        .expect("MCP 保存漏斗应写出容器");
        let archive =
            yeban_model::container::read_project_container(&bytes, &ContainerLimits::default())
                .expect("写出的容器应可读回");
        assert_eq!(
            archive.project.writer_version, DEFAULT_WRITER_VERSION,
            "MCP 保存必须盖本次构建 writer_version"
        );
    }

    /// ISS-MY9X3IGR-FC5F01: an existing but unreadable export target must
    /// not fail the guard with EACCES (identity from metadata, no open).
    #[cfg(unix)]
    #[test]
    fn guard_accepts_unreadable_existing_target() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("yeban-store-unreadable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let target = dir.join("cue.txt");
        std::fs::write(&target, b"old").expect("write");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let result = guard_file_output(&target, None, "txt");
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
        let _ = std::fs::remove_dir_all(&dir);
        result.expect("unreadable existing target must pass guard for overwrite");
    }

    #[test]
    fn digest_invariant_across_writer_version_and_modified_at() {
        let mut project = yeban_model::samples::demo_project();
        project.writer_version = "yeban-old-build-0.0.0".to_owned();
        project.metadata.modified_at_unix_ms = 1_000;
        let before = digest_of_project(&project).expect("digest before");

        let mut stamped = project.clone();
        stamped.writer_version = DEFAULT_WRITER_VERSION.to_owned();
        stamped.metadata.modified_at_unix_ms = 9_999_999;
        let after = digest_of_project(&stamped).expect("digest after");
        assert_eq!(
            before, after,
            "content digest must ignore save-stamped writer_version and modified_at_unix_ms"
        );
    }
}

#[cfg(test)]
mod export_sandbox_tests {
    use super::*;

    #[test]
    fn guard_export_root_allows_inside_and_rejects_outside() {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-export-root-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("exports");
        fs::create_dir_all(&root).expect("mkdir");
        let inside = root.join("mix.wav");
        let resolved_inside = resolve_target(&inside).expect("resolve inside");
        guard_export_root_with(&resolved_inside, &inside, Some(&root))
            .expect("inside root should pass");

        let outside = dir.join("other.wav");
        let resolved_outside = resolve_target(&outside).expect("resolve outside");
        let err = guard_export_root_with(&resolved_outside, &outside, Some(&root))
            .expect_err("outside root must be rejected");
        assert!(format!("{err:?}").contains("导出沙箱根目录"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn guard_export_roots_accepts_either_project_dir_or_cwd() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-export-roots-union-{}",
            std::process::id()
        ));
        let project_dir = dir.join("project");
        let cwd_dir = dir.join("cwd");
        fs::create_dir_all(&project_dir).expect("mkdir project");
        fs::create_dir_all(&cwd_dir).expect("mkdir cwd");

        let in_cwd = cwd_dir.join("mix.wav");
        let resolved_in_cwd = resolve_target(&in_cwd).expect("resolve cwd file");
        guard_export_roots_with(
            &resolved_in_cwd,
            &in_cwd,
            &[project_dir.clone(), cwd_dir.clone()],
        )
        .expect("cwd root must be accepted even when project lives elsewhere");

        let in_project = project_dir.join("mix.wav");
        let resolved_in_project = resolve_target(&in_project).expect("resolve project file");
        guard_export_roots_with(
            &resolved_in_project,
            &in_project,
            &[project_dir.clone(), cwd_dir.clone()],
        )
        .expect("project root must be accepted");

        let outside = dir.join("elsewhere").join("mix.wav");
        let resolved_outside = resolve_target(&outside).expect("resolve outside file");
        let err = guard_export_roots_with(
            &resolved_outside,
            &outside,
            &[project_dir.clone(), cwd_dir.clone()],
        )
        .expect_err("outside both roots must still be rejected");
        assert!(format!("{err:?}").contains("导出沙箱根目录"));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod musicxml_export_extensions_tests {
    use super::*;

    /// T-FIX-2018801 判据：导出只接受 `.musicxml`（大小写不敏感）；
    /// `.mxl`/`.xml`/`.pdf`/无后缀一律响亮拒绝并点名实际后缀。
    #[test]
    fn guard_accepts_only_musicxml_extension() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-musicxml-ext-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        for name in ["score.musicxml", "score.MUSICXML"] {
            let path = dir.join(name);
            guard_file_output(
                &path,
                None,
                yeban_midi::musicxml_export::MUSICXML_EXPORT_EXTENSION,
            )
            .unwrap_or_else(|error| panic!("{name} 应通过：{error:?}"));
        }
        for name in ["score.mxl", "score.MXL", "score.xml", "score.pdf", "score"] {
            let rejected = dir.join(name);
            let err = guard_file_output(
                &rejected,
                None,
                yeban_midi::musicxml_export::MUSICXML_EXPORT_EXTENSION,
            )
            .expect_err(&format!("{name} 应被拒"));
            assert!(
                format!("{err:?}").contains(".musicxml"),
                "{name} 拒绝须点名期望后缀：{err:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// T-FIX-2018801 判据：导出目标已存在 ⇒ 拒绝覆盖且不改动原文件；
    /// 目标不存在 ⇒ 放行。
    #[test]
    fn existing_export_target_is_rejected_without_touching_it() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-musicxml-exists-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let absent = dir.join("new.musicxml");
        ensure_export_target_absent(&absent).expect("不存在的目标应放行");
        let existing = dir.join("old.musicxml");
        fs::write(&existing, b"keep-me").expect("写既有目标");
        let err = ensure_export_target_absent(&existing).expect_err("已存在目标应被拒");
        assert!(
            format!("{err:?}").contains("拒绝覆盖"),
            "拒绝须点名覆盖：{err:?}"
        );
        assert_eq!(
            fs::read(&existing).expect("读既有目标"),
            b"keep-me",
            "原文件不得被改动"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

/// 原子写的持久化读数判据（前置 (a) 的落地证明）。
#[cfg(all(test, unix))]
mod durability_tests {
    use super::*;

    /// T-FIX-2020531：取消令牌置位或在发布前守卫返回 false 时，原子写必须清理
    /// 临时文件、保持既有目标逐字节不变，不得发布新内容。
    #[test]
    fn cancellable_atomic_write_aborts_cleanly_before_commit() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-store-cancel-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("p.wav");
        fs::write(&target, b"old-sentinel").expect("write old");

        let pre_cancelled = AtomicBool::new(true);
        let err = write_project_atomic_with_durability_cancellable(
            &target,
            b"must-not-land",
            Some(&pre_cancelled),
            None,
        )
        .expect_err("pre-cancelled atomic write must abort");
        assert!(format!("{err:?}").contains("原子保存"), "{err:?}");
        assert_eq!(fs::read(&target).expect("read target"), b"old-sentinel");

        let cancel = AtomicBool::new(false);
        let mut before_commit = || false;
        let err = write_project_atomic_with_durability_cancellable(
            &target,
            b"must-not-land",
            Some(&cancel),
            Some(&mut before_commit),
        )
        .expect_err("before_commit=false must abort publication");
        assert!(
            format!("{err:?}").contains("原子写入在发布前被拒绝"),
            "{err:?}"
        );
        assert_eq!(fs::read(&target).expect("read target"), b"old-sentinel");

        let names: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["p.wav".to_owned()],
            "no temp leftovers: {names:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// T-FIX-2019681 判据：`write_project_atomic` 在 rename 之后必须刷父目录，
    /// 刷不动时**明确降级**为 `Durability::Warning`（而不是照样报 Durable）。
    #[test]
    fn atomic_write_reports_directory_sync_failure_as_a_warning() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-store-durability-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("p.yeban");

        let fresh = write_project_atomic_with_details(&target, b"v1").expect("首写");
        assert_eq!(
            fresh.durability,
            Durability::Durable,
            "目录刷得动时必须报 Durable"
        );
        assert_eq!(fs::read(&target).expect("读回"), b"v1");

        DIR_SYNC_INJECTION.with(|cell| cell.set(true));
        let degraded = write_project_atomic_with_details(&target, b"v2").expect("注入后仍要落盘");
        DIR_SYNC_INJECTION.with(|cell| cell.set(false));
        match degraded.durability {
            Durability::Warning { message } => {
                assert!(message.contains("目录项未确认持久化"), "{message}");
            }
            Durability::Durable => panic!("注入目录刷盘失败后不得报 Durable"),
        }
        assert_eq!(
            fs::read(&target).expect("读回"),
            b"v2",
            "降级只改读数，文件仍必须换掉"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod export_sandbox_symlink_tests {
    use super::*;

    #[test]
    fn symlink_into_temp_dir_does_not_bypass_export_sandbox() {
        let base_parent = std::env::current_dir().expect("cwd");
        let base = base_parent.join(format!(
            ".yeban-mcp-sandbox-symlink-{}-base",
            std::process::id()
        ));
        let target_dir = std::env::temp_dir().join(format!(
            "yeban-mcp-sandbox-symlink-{}-target",
            std::process::id()
        ));
        struct Cleanup(PathBuf, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
                let _ = fs::remove_dir_all(&self.1);
            }
        }
        let _cleanup = Cleanup(base.clone(), target_dir.clone());
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&target_dir);
        fs::create_dir_all(&base).expect("mkdir base");
        fs::create_dir_all(&target_dir).expect("mkdir target");

        let link = base.join("linkdir");
        std::os::unix::fs::symlink(&target_dir, &link).expect("symlink");
        let project = base.join("a.yeban");
        fs::write(&project, b"proj").expect("write project");
        let escaped = link.join("out.wav");

        let err = guard_file_output(&escaped, Some(&project), "wav")
            .expect_err("symlink pointing into temp_dir must not bypass project sandbox");
        assert!(
            format!("{err:?}").contains("exportPathOutsideSandboxRoot"),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn ephemeral_sample_sandbox_none_allows_cwd_export() {
        let cwd = std::env::current_dir().expect("cwd");
        let sample = std::env::temp_dir().join(format!(
            "yeban-mcp-ephemeral-sandbox-{}.yeban",
            std::process::id()
        ));
        let _ = fs::remove_file(&sample);
        fs::write(&sample, b"sample").expect("write sample");

        let cwd_out = cwd.join(format!("yeban-tmp-check-{}.wav", std::process::id()));
        guard_file_output_with_sandbox(&cwd_out, Some(&sample), None, "wav")
            .expect("sandbox_project_path=None should allow export under cwd");

        let err = guard_file_output_with_sandbox(&sample, Some(&sample), None, "yeban")
            .expect_err("must still reject overwriting the active ephemeral project file");
        assert!(
            format!("{err:?}").contains("activeProject"),
            "unexpected error: {err:?}"
        );

        let _ = fs::remove_file(&sample);
    }
}
