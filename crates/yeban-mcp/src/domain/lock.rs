//! **操作系统级建议锁**：`.yeban.lock` 的跨平台封装 [ARCH-SEC-001, MUST-GATE-008]。

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// 锁文件后缀（`demo.yeban` → `demo.yeban.lock`）。
pub const LOCK_SUFFIX: &str = ".lock";

/// 规范 §0.2 第 5 条的续约间隔（秒）。当前实现不发送心跳，常量在此把规范值钉住。
pub const HEARTBEAT_INTERVAL_SECS: u64 = 3;

/// 规范 §0.2 第 5 条的陈旧阈值（秒）。**当前实现里不是接管判据**（见模块头）。
pub const STALE_HEARTBEAT_SECS: u64 = 15;

/// 锁模式（`ARCH-SEC-001` 第 3 条的双模式）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockMode {
    /// `EXCLUSIVE_WRITE`：交互式主会话、破坏性编辑 CLI ⇒ 排他写锁。
    ExclusiveWrite,
    /// `SHARED_READ`：离线分析、批处理导出、多 Agent 并行只读审查 ⇒ 共享读锁。
    SharedRead,
}

impl LockMode {
    /// 写进锁元数据 `lock_mode` 字段的规范字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExclusiveWrite => "ExclusiveWrite",
            Self::SharedRead => "SharedRead",
        }
    }

    /// 排他模式。
    #[must_use]
    pub const fn is_exclusive(self) -> bool {
        matches!(self, Self::ExclusiveWrite)
    }
}

/// 把工程路径归一化为规范路径（解析符号链接与相对段，不存在时解析最深存在祖先），
/// 确保原路径与任何符号链接别名映射到同一把 `.yeban.lock`（`RT02 #12`）。
fn canonical_project_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut suffix = Vec::new();
    let mut current = path;
    while let Some(name) = current.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() {
            break;
        }
        if let Ok(mut canon) = std::fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
        current = parent;
    }
    path.to_path_buf()
}

/// 工程文件的锁文件路径（`<工程文件名>.lock`，见 `docs/ledger/tools-domain-notes.md` needs-7）。
#[must_use]
pub fn lock_path(path: &Path) -> PathBuf {
    let canonical = canonical_project_path(path);
    let mut name = canonical.file_name().map_or_else(
        || std::ffi::OsString::from("project"),
        std::ffi::OsStr::to_os_string,
    );
    name.push(LOCK_SUFFIX);
    canonical.with_file_name(name)
}

/// 建议锁的失败分类。
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// 锁已被**别的活着的持有者**占用（内核仲裁，含跨进程与同进程另一个 fd）。
    #[error("文件建议锁已被其它持有者占用")]
    WouldBlock {
        /// 加锁前读到的锁文件快照（可能是"读不到"）。
        snapshot: LockFileSnapshot,
    },
    /// 本平台没有实现建议锁 ⇒ 显式失败，**绝不静默放过**。
    #[error("平台 `{os}` 没有实现 OS 建议锁 ({spec_id})；为避免静默放任并发写, 拒绝打开")]
    UnsupportedPlatform {
        /// `std::env::consts::OS`。
        os: &'static str,
        /// 规范 ID，便于在 JSON-RPC `data` 里定位。
        spec_id: &'static str,
    },
    /// 真实的 I/O 失败（权限、磁盘、坏 fd……）。
    #[error("文件建议锁系统调用失败: {0}")]
    Io(#[source] std::io::Error),
}

/// 锁文件在**某一次尝试加锁之前**的可读快照（`ARCH-SEC-001` 第 4 条）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockFileSnapshot {
    /// 锁文件原文；`None` = 读不到（Windows 强制锁 / 权限 / 文件刚被删）。
    raw: Option<String>,
}

impl LockFileSnapshot {
    /// 读一份快照。**调用点必须在任何加锁尝试之前**（否则 Windows 上读到的永远是"失败"）。
    #[must_use]
    pub fn read(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self { raw: Some(raw) },
            Err(_) => Self { raw: None },
        }
    }

    /// 读不到（不碰文件系统）。
    #[must_use]
    pub const fn unreadable() -> Self {
        Self { raw: None }
    }

    /// 是否读到了内容（**不是**"内容是否合法 JSON"）。
    #[must_use]
    pub const fn readable(&self) -> bool {
        self.raw.is_some()
    }

    /// 原文（读不到时为 `None`）。
    #[must_use]
    pub fn raw(&self) -> Option<&str> {
        self.raw.as_deref()
    }

    /// 解析出的持有者元数据（坏 JSON / 读不到 ⇒ `None`；**元数据不参与占用判定**）。
    #[must_use]
    pub fn metadata(&self) -> Option<LockMetadata> {
        self.raw.as_deref().and_then(LockMetadata::parse)
    }

    /// 进诊断载荷 `holderMetadata` 的口径字符串。
    #[must_use]
    pub const fn availability(&self) -> &'static str {
        if self.raw.is_some() {
            "available"
        } else if cfg!(windows) {
            "unavailable-on-this-platform"
        } else {
            "unavailable"
        }
    }

    /// 给人看的持有者文本（读不到时给出**原因**，而不是一个空串）。
    #[must_use]
    pub fn holder_text(&self) -> String {
        self.raw
            .clone()
            .unwrap_or_else(|| format!("<{}>", self.availability()))
    }
}

/// 锁文件里那份**给人看的**元数据协议（`ARCH-SEC-001` 第 4 条）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockMetadata {
    /// 持有者 PID。
    pub pid: u32,
    /// 持有者主机名。
    pub hostname: String,
    /// 持有者应用版本。
    pub app_version: String,
    /// `ExclusiveWrite` / `SharedRead`。
    pub lock_mode: String,
    /// 加锁时刻（Unix 秒）。
    pub started_at: u64,
    /// 最近心跳（Unix 秒）。当前实现只在获取锁时写一次。
    pub last_heartbeat: u64,
    /// 被锁的工程文件路径（规范 §0.2 示例里没有，但它是接管审计的关键字段）。
    pub project_path: String,
}

impl LockMetadata {
    /// 为一次成功的加锁构造元数据。
    #[must_use]
    pub fn new(project_path: &Path, mode: LockMode) -> Self {
        let now = unix_secs_now();
        Self {
            pid: std::process::id(),
            hostname: hostname(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            lock_mode: mode.as_str().to_owned(),
            started_at: now,
            last_heartbeat: now,
            project_path: project_path.display().to_string(),
        }
    }

    /// 解析锁文件内容。坏 JSON / 半截文件 ⇒ `None`（**不是**错误：
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        Some(Self {
            pid: u32::try_from(value.get("pid")?.as_u64()?).ok()?,
            hostname: value
                .get("hostname")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            app_version: value
                .get("app_version")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            lock_mode: value
                .get("lock_mode")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            started_at: value.get("started_at").and_then(Value::as_u64).unwrap_or(0),
            last_heartbeat: value
                .get("last_heartbeat")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            project_path: value
                .get("project_path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }

    /// 心跳距当前时刻的秒数（`0` 表示"就在刚刚"；时钟回拨按 `0` 处理）。
    #[must_use]
    pub fn heartbeat_age_secs(&self) -> u64 {
        unix_secs_now().saturating_sub(self.last_heartbeat)
    }

    /// 序列化成落盘文本（美化 JSON + 结尾换行）。
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(&serde_json::json!({
            "pid": self.pid,
            "hostname": self.hostname,
            "app_version": self.app_version,
            "lock_mode": self.lock_mode,
            "started_at": self.started_at,
            "last_heartbeat": self.last_heartbeat,
            "project_path": self.project_path,
        }))
        .unwrap_or_else(|_| String::from("{}"));
        json.push('\n');
        json
    }
}

/// 主机名（读不到就用 `unknown` —— 锁元数据不是承重信息）。
#[must_use]
pub fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| String::from("unknown"))
}

/// 当前 Unix 秒。
fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |delta| delta.as_secs())
}

/// Unix（macOS / Linux）：`std::fs::File::try_lock` 就是 `flock(2)`。
#[cfg(unix)]
mod platform {
    use super::LockError;

    /// 尝试取排他建议锁（非阻塞）。
    pub(super) fn try_lock_exclusive(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock().map_err(convert)
    }

    /// 尝试取共享建议锁（非阻塞）。
    pub(super) fn try_lock_shared(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock_shared().map_err(convert)
    }

    /// 释放本 fd 上的建议锁。
    pub(super) fn release(file: &std::fs::File) -> Result<(), LockError> {
        file.unlock().map_err(LockError::Io)
    }

    /// Unix 没有 Windows 的 delete-pending 窗口。
    pub(super) fn lock_file_is_delete_pending(_path: &std::path::Path) -> bool {
        false
    }

    fn convert(error: std::fs::TryLockError) -> LockError {
        match error {
            std::fs::TryLockError::WouldBlock => LockError::WouldBlock {
                snapshot: super::LockFileSnapshot::unreadable(),
            },
            std::fs::TryLockError::Error(error) => LockError::Io(error),
        }
    }
}

/// Windows：std 内部走 `LockFileEx`。
#[cfg(windows)]
mod platform {
    use super::LockError;

    /// 真正的 Windows delete-pending 探测：打开属性句柄并读 `FILE_STANDARD_INFO`。
    #[allow(unsafe_code)]
    pub(super) fn lock_file_is_delete_pending(path: &std::path::Path) -> bool {
        use std::mem::size_of;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
            OPEN_EXISTING,
        };

        if path_is_absent_from_parent_directory(path) {
            return true;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut info = FILE_STANDARD_INFO::default();
        // SAFETY: `wide` 以 NUL 结尾；`info` 是栈上可写；句柄返回前关闭。
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return false;
            }
            let ok = GetFileInformationByHandleEx(
                handle,
                FileStandardInfo,
                std::ptr::from_mut(&mut info).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            );
            let _ = CloseHandle(handle);
            ok != 0 && info.DeletePending
        }
    }

    fn path_is_absent_from_parent_directory(path: &std::path::Path) -> bool {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        match std::fs::read_dir(parent) {
            Ok(entries) => !entries
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().as_os_str() == name),
            Err(_) => false,
        }
    }

    /// 尝试取排他建议锁（非阻塞）。
    pub(super) fn try_lock_exclusive(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock().map_err(convert)
    }

    /// 尝试取共享建议锁（非阻塞）。
    pub(super) fn try_lock_shared(file: &std::fs::File) -> Result<(), LockError> {
        file.try_lock_shared().map_err(convert)
    }

    /// 释放本句柄上的建议锁。
    pub(super) fn release(file: &std::fs::File) -> Result<(), LockError> {
        file.unlock().map_err(LockError::Io)
    }

    fn convert(error: std::fs::TryLockError) -> LockError {
        match error {
            std::fs::TryLockError::WouldBlock => LockError::WouldBlock {
                snapshot: super::LockFileSnapshot::unreadable(),
            },
            std::fs::TryLockError::Error(error) => LockError::Io(error),
        }
    }
}

/// 其它平台（wasm 等）：**显式**不支持，绝不静默放过并发写。
#[cfg(not(any(unix, windows)))]
mod platform {
    use super::LockError;

    /// 规范 ID（`ARCH-SEC-001`）+ `MUST-GATE-008`。
    const SPEC_ID: &str = "ARCH-SEC-001/MUST-GATE-008";

    fn unsupported() -> LockError {
        LockError::UnsupportedPlatform {
            os: std::env::consts::OS,
            spec_id: SPEC_ID,
        }
    }

    pub(super) fn try_lock_exclusive(_file: &std::fs::File) -> Result<(), LockError> {
        Err(unsupported())
    }

    pub(super) fn try_lock_shared(_file: &std::fs::File) -> Result<(), LockError> {
        Err(unsupported())
    }

    pub(super) fn release(_file: &std::fs::File) -> Result<(), LockError> {
        Err(unsupported())
    }

    /// 其它平台没有 Windows 的 delete-pending 窗口。
    pub(super) fn lock_file_is_delete_pending(_path: &std::path::Path) -> bool {
        false
    }
}

/// 持有中的 `.yeban.lock`（**原子创建 + OS 建议锁**，`Drop` 释放）。
#[derive(Debug)]
pub struct LockGuard {
    /// 加锁的目标（工程文件路径，不是锁文件路径）。
    project_path: PathBuf,
    /// 锁文件路径。
    path: PathBuf,
    /// 锁模式。
    mode: LockMode,
    /// **持有建议锁的句柄**。字段顺序保证它在 `Drop` 之前一直活着。
    file: Option<File>,
    /// 本次加锁是否是"接管崩溃遗留"。
    took_over_stale_lock: bool,
    /// **守卫自己携带的**持有者元数据（不读磁盘）。
    holder: Option<LockMetadata>,
    /// 加锁**之前**读到的锁文件快照（诊断用；可读性随平台而变）。
    holder_snapshot: LockFileSnapshot,
}

impl LockGuard {
    /// 锁文件路径。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 被锁的工程文件路径。
    #[must_use]
    pub fn project_path(&self) -> &Path {
        &self.project_path
    }

    /// 锁模式。
    #[must_use]
    pub const fn mode(&self) -> LockMode {
        self.mode
    }

    /// 本次加锁是否接管了一份**崩溃遗留的陈旧锁文件**。
    #[must_use]
    pub const fn took_over_stale_lock(&self) -> bool {
        self.took_over_stale_lock
    }

    /// **持有者元数据**（`ARCH-SEC-001` 第 4 条）。
    #[must_use]
    pub const fn holder(&self) -> Option<&LockMetadata> {
        self.holder.as_ref()
    }

    /// 加锁**之前**读到的锁文件快照（可读性随平台而变）。
    #[must_use]
    pub const fn holder_snapshot(&self) -> &LockFileSnapshot {
        &self.holder_snapshot
    }

    /// 持有中的建议锁句柄（只读；用于让"锁一直活着"有可观察出口）。
    #[must_use]
    pub fn file(&self) -> Option<&File> {
        self.file.as_ref()
    }

    /// 锁文件路径当前是否仍指向本守卫打开的同一文件（被其它持有者替换时为 false）。
    #[must_use]
    pub fn owns_lock_file(&self) -> bool {
        self.file
            .as_ref()
            .is_some_and(|file| path_is_same_file(&self.path, file).unwrap_or(false))
    }

    /// 锁文件的**磁盘内容**（诊断用，best-effort）。
    #[must_use]
    pub fn lock_file_contents(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_else(|_| String::from("<unreadable>"))
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            if self.mode.is_exclusive() {
                if path_is_same_file(&self.path, &file).unwrap_or(false) {
                    let _ = std::fs::remove_file(&self.path);
                }
                let _ = platform::release(&file);
            } else {
                // Windows 不允许在同一句柄上把已持有的共享锁直接升级为独占锁；
                // 先释放共享锁，再独占试探是否只剩空文件可安全删除。
                let _ = platform::release(&file);
                if platform::try_lock_exclusive(&file).is_ok()
                    && file.metadata().is_ok_and(|meta| meta.len() == 0)
                    && path_is_same_file(&self.path, &file).unwrap_or(false)
                {
                    // SharedRead readers leave behind a 0-byte `.lock` file that would
                    // otherwise make the next ExclusiveWrite falsely report stale-lock takeover.
                    let _ = std::fs::remove_file(&self.path);
                }
                let _ = platform::release(&file);
            }
            drop(file);
        }
    }
}

/// **原子创建 + OS 建议锁**。
pub fn acquire(project_path: &Path, mode: LockMode) -> Result<LockGuard, LockError> {
    let lock_file = lock_path(project_path);
    for _ in 0..LOCK_ACQUIRE_ATTEMPTS {
        if let Some(guard) = try_acquire_once(project_path, &lock_file, mode)? {
            return Ok(guard);
        }
    }
    Err(LockError::Io(std::io::Error::other(format!(
        "锁文件标识在 {LOCK_ACQUIRE_ATTEMPTS} 次尝试内反复变化，拒绝持有一把无法证明属于该路径的锁: {}",
        lock_file.display()
    ))))
}

/// 一次「打开 → 加锁 → 身份校验」。身份不符（路径已指向别的文件）⇒ `Ok(None)`，
fn try_acquire_once(
    project_path: &Path,
    lock_file: &Path,
    mode: LockMode,
) -> Result<Option<LockGuard>, LockError> {
    let (file, created) = open_lock_file(lock_file)?;
    #[cfg(test)]
    {
        let hook = BETWEEN_OPEN_AND_LOCK.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }
    let holder_snapshot = LockFileSnapshot::read(lock_file);
    let took_over_stale_lock = !created && mode.is_exclusive();

    let locked = if mode.is_exclusive() {
        platform::try_lock_exclusive(&file)
    } else {
        platform::try_lock_shared(&file)
    };
    if let Err(error) = locked {
        return Err(match error {
            LockError::WouldBlock { .. } => LockError::WouldBlock {
                snapshot: holder_snapshot,
            },
            other => other,
        });
    }

    match path_is_same_file(lock_file, &file) {
        Ok(true) => {}
        Ok(false) => {
            let _ = platform::release(&file);
            drop(file);
            return Ok(None);
        }
        Err(error) => {
            let _ = platform::release(&file);
            return Err(LockError::Io(error));
        }
    }

    let mut guard = LockGuard {
        project_path: project_path.to_path_buf(),
        path: lock_file.to_path_buf(),
        mode,
        file: Some(file),
        took_over_stale_lock,
        holder: if mode.is_exclusive() {
            None
        } else {
            holder_snapshot.metadata()
        },
        holder_snapshot,
    };

    if mode.is_exclusive() {
        let metadata = LockMetadata::new(project_path, mode);
        if let Err(error) = rewrite_metadata(guard.file.as_ref(), &metadata) {
            let ours = guard
                .file
                .as_ref()
                .is_some_and(|file| path_is_same_file(&guard.path, file).unwrap_or(false));
            if ours {
                let _ = std::fs::remove_file(&guard.path);
            }
            guard.file = None;
            return Err(LockError::Io(error));
        }
        guard.holder = Some(metadata);
    }
    Ok(Some(guard))
}

/// `acquire` 的**整体**尝试次数上限（打开 + 加锁 + 身份校验算一次）。
const LOCK_ACQUIRE_ATTEMPTS: usize = 8;

#[cfg(test)]
thread_local! {
    static BETWEEN_OPEN_AND_LOCK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// 单次打开最多尝试 `create_new` 的次数。
const LOCK_OPEN_ATTEMPTS: usize = 8;

/// Windows delete-pending 重试之间的退避。
const LOCK_OPEN_DELETE_PENDING_RETRY_DELAY: Duration = Duration::from_millis(5);

/// 判据缝：下一次 `create_new` 报 `AlreadyExists` 后删掉锁文件，模拟并发释放。
#[cfg(test)]
static DELETE_LOCK_FILE_AFTER_ALREADY_EXISTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static FORCE_LOCK_FILE_PERMISSION_DENIED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static FORCE_LOCK_FILE_PERMISSION_DENIED_ALWAYS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    static FORCE_LOCK_FILE_DELETE_PENDING: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn forced_lock_file_permission_denied() -> bool {
    if FORCE_LOCK_FILE_PERMISSION_DENIED_ALWAYS.with(std::cell::Cell::get) {
        return true;
    }
    FORCE_LOCK_FILE_PERMISSION_DENIED.with(|flag| flag.replace(false))
}

fn lock_file_is_delete_pending(path: &Path) -> bool {
    #[cfg(test)]
    if FORCE_LOCK_FILE_DELETE_PENDING.with(std::cell::Cell::get) {
        return true;
    }
    platform::lock_file_is_delete_pending(path)
}

/// 检查锁路径本身是否为符号链接，若是则立即拒绝（防止把诱饵/其它文件当锁或 `set_len(0)`）。
fn reject_symlink_lock_file(lock_file: &Path) -> Result<(), LockError> {
    match std::fs::symlink_metadata(lock_file) {
        Ok(meta) if meta.file_type().is_symlink() => Err(LockError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "refusing to follow symlink lock file: {}",
                lock_file.display()
            ),
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(LockError::Io(error)),
    }
}

/// 打开（必要时原子创建）锁文件。返回 `(file, 是否由本次创建)`。
fn open_lock_file(lock_file: &Path) -> Result<(File, bool), LockError> {
    let mut last_not_found = None;
    let mut last_retryable = None;
    for _ in 0..LOCK_OPEN_ATTEMPTS {
        reject_symlink_lock_file(lock_file)?;
        #[cfg(test)]
        if forced_lock_file_permission_denied() {
            let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
            if lock_file_is_delete_pending(lock_file) {
                last_retryable = Some(error);
                std::thread::sleep(LOCK_OPEN_DELETE_PENDING_RETRY_DELAY);
                continue;
            }
            return Err(LockError::Io(error));
        }
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(lock_file)
        {
            Ok(file) => return Ok((file, true)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                #[cfg(test)]
                if DELETE_LOCK_FILE_AFTER_ALREADY_EXISTS
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    let _ = std::fs::remove_file(lock_file);
                }
                reject_symlink_lock_file(lock_file)?;
                match OpenOptions::new().read(true).write(true).open(lock_file) {
                    Ok(file) => return Ok((file, false)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        last_not_found = Some(error);
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::PermissionDenied
                            && lock_file_is_delete_pending(lock_file) =>
                    {
                        last_retryable = Some(error);
                        std::thread::sleep(LOCK_OPEN_DELETE_PENDING_RETRY_DELAY);
                    }
                    Err(error) => return Err(LockError::Io(error)),
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    && lock_file_is_delete_pending(lock_file) =>
            {
                last_retryable = Some(error);
                std::thread::sleep(LOCK_OPEN_DELETE_PENDING_RETRY_DELAY);
            }
            Err(error) => return Err(LockError::Io(error)),
        }
    }
    Err(LockError::Io(
        last_retryable.or(last_not_found).unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "锁文件在 create_new/open 竞态里反复消失（重试上限已到）",
            )
        }),
    ))
}

/// **原子地**把锁内容重写成给定元数据（`ftruncate` + `write` + `fsync`）。
fn rewrite_metadata(file: Option<&File>, metadata: &LockMetadata) -> std::io::Result<()> {
    let Some(file) = file else {
        return Err(std::io::Error::other("锁句柄已经不在守卫里"));
    };
    file.set_len(0)?;
    (&*file).write_all(metadata.to_json().as_bytes())?;
    file.sync_all()
}

/// 判断 `path` 此刻是否仍指向 `file` 打开的那个文件（设备 + inode / 文件索引）。
fn path_is_same_file(path: &Path, file: &File) -> std::io::Result<bool> {
    let held = same_file::Handle::from_file(file.try_clone()?)?;
    match same_file::Handle::from_path(path) {
        Ok(probe) => Ok(held == probe),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// 读锁文件里的持有者元数据（诊断用）。返回 `(原文, 解析结果)`。
#[must_use]
pub fn read_metadata(project_path: &Path) -> (String, Option<LockMetadata>) {
    let snapshot = read_snapshot(project_path);
    (snapshot.holder_text(), snapshot.metadata())
}

/// 读一份锁文件快照（诊断用；**不 panic**）。
#[must_use]
pub fn read_snapshot(project_path: &Path) -> LockFileSnapshot {
    LockFileSnapshot::read(&lock_path(project_path))
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::{LockError, LockFileSnapshot};

    #[test]
    fn lock_error_text_and_source_are_pinned() {
        let blocked = LockError::WouldBlock {
            snapshot: LockFileSnapshot::unreadable(),
        };
        assert_eq!(blocked.to_string(), "文件建议锁已被其它持有者占用");
        assert!(blocked.source().is_none());
        let unsupported = LockError::UnsupportedPlatform {
            os: "plan9",
            spec_id: "ARCH-SEC-001",
        };
        assert_eq!(
            unsupported.to_string(),
            "平台 `plan9` 没有实现 OS 建议锁 (ARCH-SEC-001)；为避免静默放任并发写, 拒绝打开"
        );
        assert!(unsupported.source().is_none());
        let io = LockError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert_eq!(io.to_string(), "文件建议锁系统调用失败: denied");
        assert!(io.source().is_some());
    }

    #[test]
    fn shared_read_drop_removes_empty_lock_file() {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-shared-lock-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = dir.join("song.yeban");
        let lock = super::lock_path(&project);

        {
            let guard =
                super::acquire(&project, super::LockMode::SharedRead).expect("acquire shared read");
            assert!(lock.exists(), "shared read creates .lock while held");
            assert!(!guard.took_over_stale_lock());
        }
        assert!(
            !lock.exists(),
            "dropping the last SharedRead guard must remove the 0-byte .lock file"
        );

        let writer = super::acquire(&project, super::LockMode::ExclusiveWrite)
            .expect("acquire exclusive write after shared read drop");
        assert!(
            !writer.took_over_stale_lock(),
            "next writer must not falsely report stale-lock takeover"
        );
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn replaced_lock_file_is_not_owned() {
        let dir =
            std::env::temp_dir().join(format!("yeban-mcp-replaced-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = dir.join("song.yeban");
        let guard = super::acquire(&project, super::LockMode::ExclusiveWrite)
            .expect("acquire exclusive write");
        assert!(guard.owns_lock_file());
        std::fs::remove_file(guard.path()).expect("unlink old lock");
        std::fs::write(guard.path(), b"other-holder").expect("replacement lock");
        assert!(
            !guard.owns_lock_file(),
            "锁文件被其它持有者替换后不得宣称 owns/released"
        );
        let lock = super::lock_path(&project);
        drop(guard);
        assert_eq!(
            std::fs::read(&lock).expect("replacement lock remains"),
            b"other-holder",
            "Drop 不得删除其它持有者替换后的锁文件"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
