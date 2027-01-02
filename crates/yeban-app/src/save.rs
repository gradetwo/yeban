//! 保存一个 `.yeban` 工程 —— **原子落盘**（`[ARCH-SEC-004]`）的最小实现。

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use yeban_model::container::{ContainerError, ProjectArchive};
use yeban_model::ids::{AssetHash, EntityId};
use yeban_model::project::{ClipContent, DEFAULT_WRITER_VERSION, YebanProjectV1};

use crate::project_lock;

/// 临时文件名里的固定中缀（`[ARCH-SEC-004]` 的 `<目标文件名>.tmp-{ulid}` 形态）。
pub const TEMP_INFIX: &str = yeban_model::container::TEMP_INFIX;

/// 残留临时文件**变陈旧**的年龄门槛（T-FIX-495）。
const STALE_TEMP_MAX_AGE: Duration = Duration::from_secs(3600);

/// 清扫 `target` 同目录下属于**同一份工程文件**的陈旧临时文件残留（T-FIX-495）。
fn sweep_stale_temp_files(target: &Path) -> usize {
    let file_name = some_or_return!(target.file_name().and_then(|name| name.to_str()), 0);
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let cutoff = some_or_return!(SystemTime::now().checked_sub(STALE_TEMP_MAX_AGE), 0);
    let plain_prefix = format!("{file_name}{TEMP_INFIX}");
    let hidden_prefix = format!(".{file_name}{TEMP_INFIX}");
    let entries = ok_or_return!(std::fs::read_dir(&parent), 0);
    let mut removed = 0;
    for entry in entries.flatten() {
        let file_type = ok_or_continue!(entry.file_type());
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with(&plain_prefix) || name.starts_with(&hidden_prefix)) {
            continue;
        }
        let metadata = ok_or_continue!(entry.metadata());
        let modified = ok_or_continue!(metadata.modified());
        if modified >= cutoff {
            continue;
        }
        if std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 一次成功保存的读数（`ui/force_save` 的结构化回执就用它）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveReport {
    /// 最终落点（调用方给的那个路径）。
    pub path: PathBuf,
    /// 写出的容器字节数。
    pub bytes: usize,
    /// 用过的临时文件名（**保存成功后它不应再存在**；判据会去查）。
    pub temp_name: String,
    /// 持久化读数（T-FIX-324）：文件内容是否连同**目录项**一起落盘。
    pub durability: Durability,
}

/// 一次成功保存的持久化读数（T-FIX-324）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Durability {
    /// 文件内容与目录项都已落盘（rename 后的刷目录成功；`Windows` 分支不刷目录，
    Durable,
    /// 文件内容已落盘（`rename` 成功），但**目录项**持久化未能确认（Unix 刷目录失败）。
    Warning {
        /// 给用户看的一句话（带目录路径与底层错误，说清“文件已替换”这个事实）。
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

/// 保存失败的原因（**每一种都如实上报**，绝不"写了个空文件也算成功"）。
#[derive(Debug)]
pub enum SaveError {
    /// 目标路径没有文件名（例如以 `/` 结尾）⇒ 无法构造同目录临时文件。
    NoFileName {
        /// 调用方给的路径。
        path: PathBuf,
    },
    /// 容器序列化被拒绝（`yeban-model` 的裁决，原样携带）。
    Container(ContainerError),
    /// I/O 失败（哪个路径、哪个动作、底层错误）。
    Io {
        /// 出问题的路径。
        path: PathBuf,
        /// 正在做什么（`"写临时文件"` / `"刷盘"` / `"原子重命名"` / `"刷盘目录"`；
        /// 已本地化的动作名以 owned 形态进来）。
        action: Cow<'static, str>,
        /// 底层错误。
        source: std::io::Error,
    },
    /// 写盘被系统拒绝（`PermissionDenied`）：目标目录只读/权限不足。
    PermissionDenied {
        /// 出问题的路径。
        path: PathBuf,
        /// 正在做什么。
        action: Cow<'static, str>,
        /// 底层错误（保留 `ErrorKind::PermissionDenied` 供调用方判断）。
        source: std::io::Error,
    },
    /// 目标工程文件的 `.yeban.lock` **排他写**建议锁被别的活着的持有者占用 ⇒
    Locked(Box<LockHold>),
    /// ⭐ **目标已存在**（T-FIX-308）：`save_new_archive_file` 的"不覆盖"语义。
    TargetExists {
        /// 已经存在的目标路径。
        path: PathBuf,
    },
    /// ⭐ 裁决 3658 F-01：写盘前的最后一道 `YebanProjectV1::validate()` 没通过
    /// （例如悬空 `folder_id` 触发的 `TrackNotFound`）⇒ 响亮拒存，绝不写出打不开的容器。
    InvalidProject {
        /// 校验错误的逐字文本（`ModelError` 的 `Display`）。
        message: String,
    },
    /// 本平台没有可用的 OS 建议锁 ⇒ **显式**失败，绝不静默放行并发写。
    LockUnsupported {
        /// 企图写入的工程路径。
        path: PathBuf,
        /// `std::env::consts::OS`。
        os: &'static str,
        /// 规范 ID（`ARCH-SEC-001` / `MUST-GATE-008`）。
        spec_id: &'static str,
    },
    /// ⭐ **工程含音频片段 ⇒ 裸工程入口拒绝写**（T-FIX-329 的 API 硬化）。
    RequiresArchive {
        /// 工程里 `ClipContent::Audio` 片段的条数。
        audio_clips: usize,
    },
    /// ⭐ **音频片段引用的资产缺条目**（T-FIX-329 的 API 硬化）：归档入口在写盘前
    MissingAsset {
        /// 缺失的资产哈希（去重升序；装在 `Box` 里控制错误值尺寸，
        missing: Box<BTreeSet<AssetHash>>,
    },
    /// 目标路径无法规范化成 Windows 长名（T-FIX-2016205）；绝不拿 8.3 别名写盘。
    Path {
        /// 调用方给的原始路径。
        path: PathBuf,
        /// 规范化失败原因（装箱避免撑大 `SaveError`/CLI 错误枚举）。
        source: Box<crate::path_normalize::PathNormalizeError>,
    },
}

/// [`SaveError::Locked`] 的诊断载荷（谁占着、占用的是哪个锁文件）。
#[derive(Debug)]
pub struct LockHold {
    /// 企图写入的工程路径。
    pub path: PathBuf,
    /// 被占用的锁文件路径（`<工程>.lock`）。
    pub lock_file: PathBuf,
    /// 持有者文本（读不到时给出**原因**，而不是空串）。
    pub holder: String,
    /// 持有者元数据的可读性口径（`available` / `unavailable-on-this-platform` / `unavailable`）。
    pub holder_metadata: &'static str,
    /// 持有者的锁模式（元数据读不到时为 `None`）。
    pub holder_mode: Option<String>,
}

impl SaveError {
    /// 保存链路的 I/O 错误入口：`PermissionDenied` 单独分类，其余保持 `Io`。
    #[must_use]
    pub(crate) fn io(
        path: PathBuf,
        action: impl Into<Cow<'static, str>>,
        source: std::io::Error,
    ) -> Self {
        let action = action.into();
        if source.kind() == std::io::ErrorKind::PermissionDenied {
            Self::PermissionDenied {
                path,
                action,
                source,
            }
        } else {
            Self::Io {
                path,
                action,
                source,
            }
        }
    }

    /// 如果这次失败来自容器层，借出它的精确变体（压缩法 / 路径攻击 / CRC …）。
    #[must_use]
    pub const fn container(&self) -> Option<&ContainerError> {
        match self {
            Self::Container(error) => Some(error),
            Self::NoFileName { .. }
            | Self::TargetExists { .. }
            | Self::InvalidProject { .. }
            | Self::Io { .. }
            | Self::PermissionDenied { .. }
            | Self::Locked(_)
            | Self::LockUnsupported { .. }
            | Self::RequiresArchive { .. }
            | Self::MissingAsset { .. }
            | Self::Path { .. } => None,
        }
    }
}

impl core::fmt::Display for SaveError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoFileName { path } => {
                write!(
                    formatter,
                    "`{}` 没有文件名, 无法构造同目录临时文件",
                    path.display()
                )
            }
            Self::InvalidProject { message } => {
                write!(formatter, "工程校验没通过, 拒绝保存: {message}")
            }
            Self::Container(error) => write!(formatter, "容器写出被拒绝: {error}"),
            Self::Io {
                path,
                action,
                source,
            } => write!(formatter, "{action} `{}` 失败: {source}", path.display()),
            Self::PermissionDenied {
                path,
                action,
                source: _,
            } => {
                let template = crate::l9!(
                    crate::host::current_language();
                    "保存目标 `{}` 权限不足（{}），无法写入。请确认目标目录可写，或改存到用户目录（如“文档”或“下载”）后重试。";
                    "Permission denied for save target `{}` during {}. Check that the target directory is writable, or save to a user folder such as Documents or Downloads and try again.";
                    "Accès refusé pour la cible d’enregistrement `{}` pendant {} : écriture impossible. Vérifiez que le dossier cible est inscriptible, ou enregistrez dans un dossier utilisateur (Documents ou Téléchargements) et réessayez.";
                    "Permiso denegado para el destino de guardado `{}` durante {}: no se puede escribir. Compruebe que la carpeta de destino sea escribible o guarde en una carpeta de usuario (Documentos o Descargas) e inténtelo de nuevo.";
                    "Permissão negada para o destino de salvamento `{}` durante {}: não foi possível gravar. Verifique se a pasta de destino permite gravação ou salve em uma pasta do usuário (Documentos ou Downloads) e tente novamente.";
                    "保存先 `{}` の権限が不足しているため（{}）、書き込めません。保存先フォルダーが書き込み可能か確認するか、ユーザーフォルダー（ドキュメントまたはダウンロード）に保存して再試行してください。";
                    "저장 대상 `{}`에 대한 권한이 없어({}) 기록할 수 없습니다. 대상 폴더에 쓰기 권한이 있는지 확인하거나 사용자 폴더(문서 또는 다운로드)에 저장한 뒤 다시 시도하세요.";
                    "Недостаточно прав для сохранения в `{}` при действии «{}». Проверьте, что целевая папка доступна для записи, или сохраните в пользовательскую папку (Документы или Загрузки) и повторите попытку.";
                    "Zugriff auf das Speicherziel `{}` verweigert ({}) – Schreiben nicht möglich. Prüfen Sie, ob der Zielordner beschreibbar ist, oder speichern Sie in einem Benutzerordner (Dokumente oder Downloads) und versuchen Sie es erneut."
                );
                write!(
                    formatter,
                    "{}",
                    crate::i18n::render(
                        template,
                        &[path.display().to_string(), action.to_string()]
                    )
                )
            }
            Self::Locked(hold) => write!(
                formatter,
                "`{}` 被 `.yeban.lock` 建议锁占用 ⇒ 拒绝写入 (绝不绕过锁覆盖别人的工程): \
                 锁文件={} 持有者={} holderMetadata={} holderMode={}",
                hold.path.display(),
                hold.lock_file.display(),
                hold.holder,
                hold.holder_metadata,
                hold.holder_mode.as_deref().unwrap_or("<unknown>"),
            ),
            Self::TargetExists { path } => write!(
                formatter,
                "目标工程已存在 `{}` ⇒ 新建工程拒绝覆盖（要覆盖请走显式 overwrite 入口）",
                path.display()
            ),
            Self::LockUnsupported { path, os, spec_id } => write!(
                formatter,
                "平台 `{os}` 没有实现 OS 建议锁 ({spec_id}) ⇒ 拒绝写入 `{}` \
                 (绝不静默放任并发写)",
                path.display()
            ),
            Self::RequiresArchive { audio_clips } => write!(
                formatter,
                "工程含 {audio_clips} 个音频片段, 裸工程入口只写空资产池 ⇒ 拒绝写出 \
                 (T-FIX-329: 会写成缺素材坏文件) —— 请改用保真归档入口 save_archive_file"
            ),
            Self::MissingAsset { missing } => write!(
                formatter,
                "归档缺 {} 项音频资产 (clip_pool 引用的哈希在索引/字节池缺条目) ⇒ 拒绝写盘: {:?}",
                missing.len(),
                missing
            ),
            Self::Path { path, source } => write!(
                formatter,
                "{}",
                crate::trf!(
                    "保存目标 `{}` 无法取得 Windows 长名 ⇒ 拒绝写盘（避免把长文件名改成 8.3 短名）: {}",
                    path.display(),
                    source
                )
            ),
        }
    }
}

impl core::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Container(error) => Some(error),
            Self::Io { source, .. } | Self::PermissionDenied { source, .. } => Some(source),
            Self::Path { source, .. } => Some(source.as_ref()),
            Self::NoFileName { .. }
            | Self::TargetExists { .. }
            | Self::InvalidProject { .. }
            | Self::Locked(_)
            | Self::LockUnsupported { .. }
            | Self::RequiresArchive { .. }
            | Self::MissingAsset { .. } => None,
        }
    }
}

impl From<ContainerError> for SaveError {
    fn from(value: ContainerError) -> Self {
        Self::Container(value)
    }
}

/// 数一数工程里 `ClipContent::Audio` 片段的条数（T-FIX-329 的判定读数）。
fn audio_clip_count(project: &YebanProjectV1) -> usize {
    project
        .clip_pool
        .values()
        .filter(|entry| matches!(entry.content, ClipContent::Audio { .. }))
        .count()
}

/// 归档入口的跨层核对（T-FIX-329）：Audio 片段引用的哈希必须同时在
fn missing_audio_assets_borrowed<B: AssetBytes>(
    project: &YebanProjectV1,
    assets: &[(AssetHash, B)],
) -> BTreeSet<AssetHash> {
    let cas: BTreeSet<&AssetHash> = assets.iter().map(|(hash, _)| hash).collect();
    let mut missing = BTreeSet::new();
    for entry in project.clip_pool.values() {
        if let ClipContent::Audio { asset, .. } = &entry.content {
            let in_index = project.assets.contains_key(asset);
            let in_cas = cas.contains(asset);
            if !in_index || !in_cas {
                missing.insert(asset.clone());
            }
        }
    }
    missing
}

/// 保存落盘专用的工程 JSON（T-FIX-2019933 F1）：克隆后经唯一写入口
/// `record_modification_time` 把 `modified_at_unix_ms` 刷新为保存时刻再
/// 序列化 —— 内存工程与脏判定指纹不动，盘上时间戳恒为本次保存时刻。
/// 本文件两条保存漏斗（`save_project_file` 与归档形态）共用，GUI / CLI /
/// TUI / autosave / 模板 / 导入迁移全部经此；只读打开、导出、渲染不经此，
/// 不会刷新。时钟读不到（0）时响亮告警并保留原值，绝不写 0 冒充。
fn stamped_project_json(project: &YebanProjectV1) -> Result<Vec<u8>, SaveError> {
    let mut stamped = project.clone();
    if !stamped.record_modification_time(yeban_model::project::now_unix_ms()) {
        eprintln!(
            "warning: system clock unavailable; modified_at_unix_ms kept at {} instead of stamping save time",
            stamped.metadata.modified_at_unix_ms
        );
    }
    Ok(
        yeban_model::container::serialize_project_with_writer_version(
            &stamped,
            DEFAULT_WRITER_VERSION,
        )?,
    )
}

/// 把工程写成一个 `.yeban` 容器并**原子替换**到 `path`。
pub fn save_project_file(
    project: &YebanProjectV1,
    path: impl AsRef<Path>,
) -> Result<SaveReport, SaveError> {
    let path = path.as_ref();
    let audio_clips = audio_clip_count(project);
    if audio_clips > 0 {
        return Err(SaveError::RequiresArchive { audio_clips });
    }
    let project_json = stamped_project_json(project)?;
    let empty_verified = BTreeSet::new();
    let prepared = yeban_model::container::PreparedContainer::prepare_preencoded_verified(
        &project_json,
        &[],
        &[],
        &[],
        None,
        &empty_verified,
    )?;
    let _lock = acquire_write_lock(path)?;
    write_file_atomically_with(path, None, |writer| prepared.write_to(writer))
}

/// 把一个**全保真归档**（工程 + `history.dag` + 资产池）写成一个 `.yeban` 容器并
pub fn save_archive_file(
    archive: &ProjectArchive,
    path: impl AsRef<Path>,
) -> Result<SaveReport, SaveError> {
    save_archive_file_with(archive, path.as_ref(), true, None)
}

/// 与 [`save_archive_file`] 同一条原子写，但调用方**已经持有**目标路径的
pub fn save_archive_file_with_lock(
    archive: &ProjectArchive,
    path: impl AsRef<Path>,
    guard: &project_lock::lock::LockGuard,
) -> Result<SaveReport, SaveError> {
    save_archive_file_with(archive, path.as_ref(), true, Some(guard))
}

/// 与 [`save_archive_file`] 同一条原子写，但**工程只借用**（T-FIX-457）。
/// 资产字节切片抽象：允许 `Vec<u8>` 与 `Arc<Vec<u8>>` 零深拷贝直接借用写出（P1-B）。
pub(crate) trait AssetBytes {
    fn as_bytes(&self) -> &[u8];
}

impl AssetBytes for Vec<u8> {
    fn as_bytes(&self) -> &[u8] {
        self.as_slice()
    }
}

impl AssetBytes for std::sync::Arc<Vec<u8>> {
    fn as_bytes(&self) -> &[u8] {
        self.as_slice()
    }
}

impl<T: AssetBytes> AssetBytes for &T {
    fn as_bytes(&self) -> &[u8] {
        (*self).as_bytes()
    }
}

pub(crate) fn save_archive_parts_file<B: AssetBytes>(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(AssetHash, B)],
    proposals: Option<&[u8]>,
    embedded_presets: &[(String, Vec<u8>)],
    path: impl AsRef<Path>,
    progress: Option<&(dyn Fn(u8) + Send)>,
) -> Result<SaveReport, SaveError> {
    save_archive_parts_file_cancellable(
        project,
        history_dag,
        assets,
        proposals,
        embedded_presets,
        path,
        progress,
        None,
    )
}

/// T-FIX-2019631：带取消标志的保存入口。取消在安全点生效（序列化前、
/// 打包后、临时文件写出中、原子重命名前）；重命名是提交点，越过它取消
/// 不再回滚，调用方必须如实报「已保存」。取消时临时文件被删除、目标
/// 文件一位不动，绝不写半截文件冒充成功。
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_archive_parts_file_cancellable<B: AssetBytes>(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(AssetHash, B)],
    proposals: Option<&[u8]>,
    embedded_presets: &[(String, Vec<u8>)],
    path: impl AsRef<Path>,
    progress: Option<&(dyn Fn(u8) + Send)>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<SaveReport, SaveError> {
    save_archive_parts_file_with(
        project,
        history_dag,
        assets,
        proposals,
        embedded_presets,
        path.as_ref(),
        true,
        None,
        progress,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn save_archive_parts_file_cancellable_with_lock<B: AssetBytes>(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(AssetHash, B)],
    proposals: Option<&[u8]>,
    embedded_presets: &[(String, Vec<u8>)],
    path: impl AsRef<Path>,
    held_lock: Option<&project_lock::lock::LockGuard>,
    progress: Option<&(dyn Fn(u8) + Send)>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<SaveReport, SaveError> {
    save_archive_parts_file_with(
        project,
        history_dag,
        assets,
        proposals,
        embedded_presets,
        path.as_ref(),
        true,
        held_lock,
        progress,
        cancel,
    )
}

pub(crate) fn save_new_archive_parts_file<B: AssetBytes>(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(AssetHash, B)],
    proposals: Option<&[u8]>,
    embedded_presets: &[(String, Vec<u8>)],
    path: impl AsRef<Path>,
    progress: Option<&(dyn Fn(u8) + Send)>,
) -> Result<SaveReport, SaveError> {
    save_archive_parts_file_with(
        project,
        history_dag,
        assets,
        proposals,
        embedded_presets,
        path.as_ref(),
        false,
        None,
        progress,
        None,
    )
}

/// ⭐ **新建专用**（T-FIX-308）：与 [`save_archive_file`] 同一条原子写，但
pub fn save_new_archive_file(
    archive: &ProjectArchive,
    path: impl AsRef<Path>,
) -> Result<SaveReport, SaveError> {
    save_archive_file_with(archive, path.as_ref(), false, None)
}

/// [`save_archive_file`] 与 [`save_new_archive_file`] 的**唯一**实现体
fn save_archive_file_with(
    archive: &ProjectArchive,
    path: &Path,
    overwrite: bool,
    held_lock: Option<&project_lock::lock::LockGuard>,
) -> Result<SaveReport, SaveError> {
    let same_target = if let Some(guard) = held_lock {
        guard.project_path() == path
            || matches!(
                (std::fs::canonicalize(guard.project_path()), std::fs::canonicalize(path)),
                (Ok(l), Ok(r)) if l == r
            )
    } else {
        true
    };
    if let Some(guard) = held_lock
        && (!same_target || !guard.mode().is_exclusive())
    {
        return Err(SaveError::io(
            path.to_path_buf(),
            "核对已持有的 .yeban.lock 会话锁",
            std::io::Error::other(format!(
                "调用方传来的会话锁不属于目标工程（锁住的是 `{}`，模式 {:?}；目标 `{}`）",
                guard.project_path().display(),
                guard.mode(),
                path.display()
            )),
        ));
    }
    save_archive_parts_file_with(
        &archive.project,
        &archive.history_dag,
        &archive.assets,
        archive.proposals.as_deref(),
        &archive.embedded_presets,
        path,
        overwrite,
        held_lock,
        None,
        None,
    )
}

/// 保存进度阶段百分比（T-FIX-2015927）：打包开始 5%、打包完成（写盘开始）
/// 20%、写盘完成 100%。中间权重取自 47MB 计时（PREMISE.md）：打包 1613ms、
/// 裸写盘＋fsync 6169ms，打包约占两成（1613/(1613+6169)≈21%，取整 20%）。
/// 注：该计时在大服务器重载磁盘下测得，写盘份额为上限；健康磁盘上写盘更快，
/// 进度条只是更快地走完写盘段，阶段顺序与单调性不变。
pub(crate) const SAVE_PACK_START_PERCENT: u8 = 5;
pub(crate) const SAVE_DONE_PERCENT: u8 = 100;
const SAVE_PACK_DONE_PERCENT: u8 = 20;

/// 有钩子时上报一个保存进度百分比；无钩子时什么都不做。
pub(crate) fn report_save_progress(progress: Option<&(dyn Fn(u8) + Send)>, percent: u8) {
    if let Some(hook) = progress {
        hook(percent);
    }
}

/// 把 `&[(AssetHash, Vec<u8>)]` 转成写出端要的 `&[(&AssetHash, &[u8])]`（T-FIX-460）。
fn borrowed_assets_deduped<B: AssetBytes>(assets: &[(AssetHash, B)]) -> Vec<(&AssetHash, &[u8])> {
    let mut seen: BTreeSet<&AssetHash> = BTreeSet::new();
    let mut borrowed: Vec<(&AssetHash, &[u8])> = Vec::with_capacity(assets.len());
    for (hash, data) in assets.iter().rev() {
        if seen.insert(hash) {
            borrowed.push((hash, data.as_bytes()));
        }
    }
    borrowed.sort_by(|left, right| left.0.cmp(right.0));
    borrowed
}

/// [`save_archive_file_with`] 的借用形态：**唯一**实现体，归档形态只是转发。
#[allow(clippy::too_many_arguments)]
fn save_archive_parts_file_with<B: AssetBytes>(
    project: &YebanProjectV1,
    history_dag: &[u8],
    assets: &[(AssetHash, B)],
    proposals: Option<&[u8]>,
    embedded_presets: &[(String, Vec<u8>)],
    path: &Path,
    overwrite: bool,
    held_lock: Option<&project_lock::lock::LockGuard>,
    progress: Option<&(dyn Fn(u8) + Send)>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<SaveReport, SaveError> {
    if save_cancelled(cancel) {
        return Err(save_cancelled_error(path));
    }
    let missing = missing_audio_assets_borrowed(project, assets);
    if !missing.is_empty() {
        return Err(SaveError::MissingAsset {
            missing: Box::new(missing),
        });
    }
    // 裁决 3658 F-01：写盘前的最后一道门。`validate()` 只在**打开**时跑（container/mod.rs），
    // 保存路径此前不校验，于是带悬空 `folder_id` 的工程会被原样写出、下次打开直接报
    // `TrackNotFound`。这里显式拦住，并把校验错误逐字带出去。
    if let Err(error) = project.validate() {
        return Err(SaveError::InvalidProject {
            message: error.to_string(),
        });
    }
    let borrowed_assets = borrowed_assets_deduped(assets);
    let borrowed_presets: Vec<(&str, &[u8])> = embedded_presets
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    report_save_progress(progress, SAVE_PACK_START_PERCENT);
    let project_json = stamped_project_json(project)?;
    let empty_verified = BTreeSet::new();
    let prepared = yeban_model::container::PreparedContainer::prepare_preencoded_verified(
        &project_json,
        history_dag,
        &borrowed_assets,
        &borrowed_presets,
        proposals,
        &empty_verified,
    )?;
    report_save_progress(progress, SAVE_PACK_DONE_PERCENT);
    if save_cancelled(cancel) {
        return Err(save_cancelled_error(path));
    }
    let _lock = if held_lock.is_some() {
        None
    } else {
        Some(acquire_write_lock(path)?)
    };
    if !overwrite && path.exists() {
        return Err(SaveError::TargetExists {
            path: path.to_path_buf(),
        });
    }
    backup_existing_project_file(path);
    let report = write_file_atomically_with(path, cancel, |writer| prepared.write_to(writer))?;
    report_save_progress(progress, SAVE_DONE_PERCENT);
    Ok(report)
}

/// ISS-MXW1HV78：覆盖保存工程前把上一版复制为 `<工程>.bak`（64 字节以外的
/// 误删/写坏可从这里恢复）。只在目标已存在且扩展名是 `.yeban` 时做；备份失败
/// 不阻断本次保存，但如实写诊断日志。
pub(crate) fn project_backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

fn backup_existing_project_file(path: &Path) {
    match yeban_model::container::backup::rotate_project_backups_for_atomic_replace(
        path,
        yeban_model::container::backup::DEFAULT_BACKUP_GENERATIONS,
    ) {
        Ok(rotation) => {
            for corrupt in rotation.corrupt_backups {
                eprintln!(
                    "corrupt backup discarded before save: target={} backup={} generation={} bytes={} discarded={} error={}",
                    path.display(),
                    corrupt.path.display(),
                    corrupt.generation,
                    corrupt.bytes,
                    corrupt.discarded,
                    corrupt.error,
                );
            }
        }
        Err(error) => eprintln!(
            "backup rotation failed (save still proceeded): target={} error={error}",
            path.display(),
        ),
    }
}

/// 取目标工程文件的**排他写**建议锁，随这次写入的生命周期持有
fn acquire_write_lock(path: &Path) -> Result<project_lock::lock::LockGuard, SaveError> {
    use project_lock::lock::{LockError, LockMode, lock_path};

    file_name_of(path)?;
    project_lock::lock::acquire(path, LockMode::ExclusiveWrite).map_err(|error| match error {
        LockError::WouldBlock { snapshot } => SaveError::Locked(Box::new(LockHold {
            path: path.to_path_buf(),
            lock_file: lock_path(path),
            holder: snapshot.holder_text(),
            holder_metadata: snapshot.availability(),
            holder_mode: snapshot.metadata().map(|metadata| metadata.lock_mode),
        })),
        LockError::UnsupportedPlatform { os, spec_id } => SaveError::LockUnsupported {
            path: path.to_path_buf(),
            os,
            spec_id,
        },
        LockError::Io(source) => {
            // T-FIX-2019583：锁文件路径与底层错误只进诊断日志；用户句
            // 说人话并指向工程文件本身，不出现「排他写建议锁」行话。
            eprintln!(
                "acquire exclusive write lock failed: lock_file={} error={source}",
                lock_path(path).display()
            );
            SaveError::io(
                path.to_path_buf(),
                crate::tr!("确认工程文件没有被其他程序占用"),
                source,
            )
        }
    })
}

/// 目标路径的**文件名字段**（`NoFileName` 的**唯一**判定）。
fn file_name_of(path: &Path) -> Result<String, SaveError> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| SaveError::NoFileName {
            path: path.to_path_buf(),
        })
}

/// 把一段已经算好的字节**原子**写到 `path`（`[ARCH-SEC-004]` 的第 1~3.5 步）。
pub fn write_file_atomically(
    bytes: &[u8],
    path: impl AsRef<Path>,
) -> Result<SaveReport, SaveError> {
    write_file_atomically_with(path.as_ref(), None, |writer| {
        writer.write_all(bytes)?;
        Ok(bytes.len())
    })
}

/// 零整包内存复制的流式原子写盘（`[ARCH-SEC-004]` 同口径：临时文件 + `sync_all` + 原子重命名 + 刷目录）。
fn write_file_atomically_with<F>(
    path: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    write_fn: F,
) -> Result<SaveReport, SaveError>
where
    F: FnOnce(&mut CancelWriter<'_, &mut std::io::BufWriter<File>>) -> std::io::Result<usize>,
{
    let raw_path = path.to_path_buf();
    let path = crate::path_normalize::normalize_save_target(&raw_path).map_err(|source| {
        SaveError::Path {
            path: raw_path.clone(),
            source: Box::new(source),
        }
    })?;
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        let non_regular = (meta.file_type().is_symlink() && std::fs::metadata(&path).is_err())
            || meta.is_dir()
            || std::fs::metadata(&path).is_ok_and(|m| !m.is_file());
        if non_regular {
            return Err(SaveError::Io {
                path: path.clone(),
                action: Cow::Borrowed("validate output target"),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "output target is not a regular file (FIFO/device/socket/dir/dangling symlink): {}",
                        path.display()
                    ),
                ),
            });
        }
    }
    let file_name = file_name_of(&path)?;

    let temp_name = format!(
        "{file_name}{TEMP_INFIX}{}",
        EntityId::new().to_canonical_string()
    );
    let temp_path = path.with_file_name(&temp_name);

    let bytes_written = match write_temp_with(&temp_path, cancel, write_fn) {
        Ok(written) => written,
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(error);
        }
    };

    // T-FIX-2019631：重命名是提交点——它之前取消仍然算数，删临时文件、
    // 目标一位不动；越过它取消不再回滚（调用方如实报已保存）。
    if save_cancelled(cancel) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(save_cancelled_error(&path));
    }

    if let Err(source) = std::fs::rename(&temp_path, &path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(SaveError::io(
            path.clone(),
            crate::tr!("原子重命名"),
            source,
        ));
    }

    #[cfg(unix)]
    let mut durability = Durability::Durable;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Err(source) = sync_directory(dir) {
            durability = Durability::Warning {
                message: format!(
                    "文件已替换，但目录项未确认持久化（刷目录 `{}` 失败: {source}）",
                    dir.display()
                ),
            };
        }
    }

    sweep_stale_temp_files(&path);

    Ok(SaveReport {
        path,
        bytes: bytes_written,
        temp_name,
        #[cfg(unix)]
        durability,
        #[cfg(not(unix))]
        durability: Durability::Durable,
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
    File::open(dir).and_then(|handle| handle.sync_all())
}

#[cfg(all(test, unix))]
thread_local! {
    pub(crate) static DIR_SYNC_INJECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// T-FIX-2019631：用户取消保存时 [`SaveError::Io`] 的动作标记——
/// `save_action` 据此把结局分流成 `SaveOutcome::Cancelled`，不与真 I/O
/// 失败混同（真失败即使同时置了取消标志也仍是失败，见分流处注释）。
pub(crate) const SAVE_CANCELLED_ACTION: &str = "取消保存";

/// 取消标志是否已置（无标志 = 不可取消，恒假）。
pub(crate) fn save_cancelled(cancel: Option<&std::sync::atomic::AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
}

/// 取消结局的错误值：动作带 [`SAVE_CANCELLED_ACTION`] 标记、底层
/// `Interrupted`，目标文件一位未动（临时文件由调用方删除）。
fn save_cancelled_error(path: &Path) -> SaveError {
    SaveError::Io {
        path: path.to_path_buf(),
        action: SAVE_CANCELLED_ACTION.into(),
        source: std::io::Error::new(std::io::ErrorKind::Interrupted, "save cancelled by user"),
    }
}

/// T-FIX-2019631：写临时文件时的取消守卫——每次写前查标志，置位即
/// `Interrupted` 停下，大资产写出中途也能停，不等整包写完。
struct CancelWriter<'a, W> {
    inner: W,
    cancel: Option<&'a std::sync::atomic::AtomicBool>,
}

impl<W: Write> Write for CancelWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if save_cancelled(self.cancel) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "save cancelled by user",
            ));
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if save_cancelled(self.cancel) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "save cancelled by user",
            ));
        }
        self.inner.flush()
    }
}

/// 写临时文件 + `sync_all`（`[ARCH-SEC-004]` 的第 1、2 步，256 KiB 缓冲流式写出）。
fn write_temp_with<F>(
    temp_path: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    write_fn: F,
) -> Result<usize, SaveError>
where
    F: FnOnce(&mut CancelWriter<'_, &mut std::io::BufWriter<File>>) -> std::io::Result<usize>,
{
    let handle = File::options()
        .write(true)
        .create_new(true)
        .open(temp_path)
        .map_err(|source| SaveError::io(temp_path.to_path_buf(), "写临时文件", source))?;
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, handle);
    let written = {
        let mut cancel_writer = CancelWriter {
            inner: &mut writer,
            cancel,
        };
        write_fn(&mut cancel_writer).map_err(|source| {
            if save_cancelled(cancel) && source.kind() == std::io::ErrorKind::Interrupted {
                save_cancelled_error(temp_path)
            } else {
                SaveError::io(temp_path.to_path_buf(), "写临时文件", source)
            }
        })?
    };
    if save_cancelled(cancel) {
        return Err(save_cancelled_error(temp_path));
    }
    writer
        .flush()
        .map_err(|source| SaveError::io(temp_path.to_path_buf(), "写临时文件", source))?;
    let handle = writer.into_inner().map_err(|error| {
        SaveError::io(temp_path.to_path_buf(), "写临时文件", error.into_error())
    })?;
    handle
        .sync_all()
        .map_err(|source| SaveError::io(temp_path.to_path_buf(), "刷盘", source))?;
    Ok(written)
}

#[cfg(test)]
mod permission_denied_tests {
    use super::*;

    #[test]
    fn permission_denied_is_classified_separately() {
        let error = SaveError::io(
            PathBuf::from("C:\\readonly\\song.yeban"),
            "写临时文件",
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        );
        assert!(
            matches!(error, SaveError::PermissionDenied { .. }),
            "PermissionDenied 必须单独分类，不能落回泛化 Io"
        );
    }

    #[test]
    fn other_io_stays_generic() {
        let error = SaveError::io(
            PathBuf::from("C:\\work\\song.yeban"),
            "刷盘",
            std::io::Error::from(std::io::ErrorKind::Other),
        );
        assert!(matches!(error, SaveError::Io { .. }));
    }
}
