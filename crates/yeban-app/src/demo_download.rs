//! T-FIX-158：demo 选择页的**远程 demo 下载**核心（无 UI 依赖）。
//!
//! 8 首 demo 常驻清单（名字/子目录/工程文件名/封面文件名）＋ 下载执行器：
//! - 基址可用 `YEBAN_DEMOS_REMOTE_BASE` 覆盖（判据用本地夹具服务器，不依赖真 GitHub）；
//! - 下载写**临时文件**，校验通过才 `rename` 成正式名（半成品绝不冒充已下载）；
//! - 进度事件单调递增；可取消（取消后不留任何文件）；失败带可重试的错误文本。
//!
//! ⛔ 本模块不做 UI：卡片状态由调用方按事件驱动。

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 一首远程 demo 的静态描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoSpec {
    /// extras 仓 `demos/` 下的子目录名。
    pub dir: &'static str,
    /// 工程文件名（`.yeban` 容器）。
    pub file: &'static str,
    /// 封面文件名（与工程同目录）。
    pub cover: &'static str,
    /// 干净歌名（卡片主面显示）。
    pub title: &'static str,
}

/// 8 首内置远程 demo（与 gradetwo/yeban-extras 的 demos/ 逐项对应）。
pub const DEMOS: [DemoSpec; 8] = [
    DemoSpec {
        dir: "雨声太吵",
        file: "雨声太吵.yeban",
        cover: "雨声太吵.png",
        title: "雨声太吵",
    },
    DemoSpec {
        dir: "潮",
        file: "潮.yeban",
        cover: "潮.png",
        title: "潮",
    },
    DemoSpec {
        dir: "失重",
        file: "失重.yeban",
        cover: "失重.png",
        title: "失重",
    },
    DemoSpec {
        dir: "失语",
        file: "失语.yeban",
        cover: "失语.jpg",
        title: "失语",
    },
    DemoSpec {
        dir: "呢喃",
        file: "呢喃.yeban",
        cover: "呢喃.jpg",
        title: "呢喃",
    },
    DemoSpec {
        dir: "下一个路口",
        file: "下一个路口.yeban",
        cover: "下一个路口.png",
        title: "下一个路口",
    },
    DemoSpec {
        dir: "回头路",
        file: "回头路.yeban",
        cover: "回头路.png",
        title: "回头路",
    },
    DemoSpec {
        dir: "那个午后",
        file: "那个午后.yeban",
        cover: "那个午后.png",
        title: "那个午后",
    },
];

/// demo 下载的连接超时：对齐同仓音源下载（sound_library.rs）的 30 秒口径。
///
/// T-FIX-1479：旧值 15 秒在弱网抖动时会直接判 `timeout: connect`；官方 demo
/// 走 GitHub media（LFS），慢链路首包经常超过 15 秒，故按音源下载的既有口径
/// 统一为 30 秒。
pub const DEMO_CONNECT_TIMEOUT_SECS: u64 = 30;

/// demo 下载的单次读取超时：对齐 sound_library 的 `DOWNLOAD_READ_TIMEOUT_SECS`。
///
/// T-FIX-1479：官方 demo 约 38 MB，慢链路（实测约 10 KB/s）需要更长的
/// per-read 窗口；45 秒与音源下载一致，避免把“慢”误判成“断”。
pub const DEMO_READ_TIMEOUT_SECS: u64 = 45;

/// 默认远端基址（GitHub media 端点；LFS 对象必须走 media 域）。
pub const DEFAULT_REMOTE_BASE: &str =
    "https://media.githubusercontent.com/media/gradetwo/yeban-extras/main/demos";

/// 远端基址：`YEBAN_DEMOS_REMOTE_BASE` 覆盖优先，否则用默认值。
#[must_use]
pub fn remote_base() -> String {
    std::env::var("YEBAN_DEMOS_REMOTE_BASE").unwrap_or_else(|_| DEFAULT_REMOTE_BASE.to_owned())
}

/// 某首 demo 的工程下载 URL。
#[must_use]
pub fn project_url(base: &str, spec: &DemoSpec) -> String {
    format!(
        "{}/{}/{}",
        base.trim_end_matches('/'),
        encode_segment(spec.dir),
        encode_segment(spec.file)
    )
}

/// 路径段百分号编码（非 ASCII 与控制字符全部转义）。
///
/// http 1.5 的 URI 只接受 ASCII（127 以上非法）；中文目录名不编码时 ureq 在
/// agent.get() 处就解析失败，一个字节都不会发出。
#[must_use]
pub fn encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let ch = *byte;
        if ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'.' | b'_' | b'~') {
            out.push(ch as char);
        } else {
            out.push('%');
            out.push_str(&format!("{ch:02X}"));
        }
    }
    out
}

/// 某首 demo 的封面下载 URL。
#[must_use]
pub fn cover_url(base: &str, spec: &DemoSpec) -> String {
    format!(
        "{}/{}/{}",
        base.trim_end_matches('/'),
        encode_segment(spec.dir),
        encode_segment(spec.cover)
    )
}

/// 下载进度事件（UI 按它更新卡片）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadEvent {
    /// 已收字节数 / 总量（`None` = 服务端没给 Content-Length）。
    Progress {
        /// 已收字节数。
        received: u64,
        /// 总字节数（None = 服务端没给 Content-Length）。
        total: Option<u64>,
    },
    /// 完成：正式路径（已完成校验与改名）。
    Finished(PathBuf),
    /// 失败：人读原因（可重试）。
    Failed(String),
    /// 已取消（半成品已清理）。
    Cancelled,
}

/// 下载失败的原因分类（判据与卡片文案都读它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadError {
    /// 网络/HTTP 失败。
    Network,
    /// 落盘失败。
    Io,
    /// 校验失败（不是合法容器）。
    Corrupt,
    /// 调用方取消。
    Cancelled,
}

impl DownloadError {
    /// 机器可读原因名。
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Io => "io",
            Self::Corrupt => "corrupt",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 取消把手：`cancel()` 置位后，下载循环在下一次读块时退出并清理半成品。
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    /// 新建未置位的取消把手。
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
    /// 请求取消：下载循环在下一次读块时退出并清理半成品。
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    /// 是否已请求取消。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// 半成品临时名：`<file>.part`（完成才 `rename` 成正式名）。
#[must_use]
pub fn part_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    target.with_file_name(name)
}

/// 容器校验：ZIP 魔数 `PK\x03\x04`（`.yeban` 是自包含 ZIP 容器）。
///
/// 拿不到 LFS 指针 size 时的兜底口径：**至少**能认出是容器；读不出魔数 ⇒ `Corrupt`。
pub fn looks_like_container(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && magic == *b"PK\x03\x04"
}

/// `.part` 半成品的生命周期守卫：从临时文件创建起接管，任何错误返回
/// 都由 `Drop` 统一删除；成功 rename 后 `disarm`，不碰 target。
struct PartCleanup {
    path: PathBuf,
    armed: bool,
}

impl PartCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    /// 成功 rename 后解除守卫（`.part` 已不存在，target 不能被误删）。
    fn disarm(&mut self) {
        self.armed = false;
    }

    /// 显式清理并解除守卫；清理失败只记日志，不改变调用方正在返回的
    /// 原始下载错误。
    fn cleanup_now(&mut self) {
        if self.armed {
            self.armed = false;
            self.remove_part();
        }
    }

    fn remove_part(&self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!(
                    "demo-download: 清理半成品 `{}` 失败: {error}",
                    self.path.display()
                );
            }
        }
    }
}

impl Drop for PartCleanup {
    fn drop(&mut self) {
        if self.armed {
            self.remove_part();
        }
    }
}

/// 本次下载**新建**的缓存目录：失败/取消时只删仍然为空的那些。
///
/// 目录按“深 → 浅”记录，`remove_dir` 只接受空目录 ⇒ 已存在的非空缓存、
/// 或本次期间被别人写入了内容的目录都不会被误删。成功改名后 `disarm`。
struct CreatedDirCleanup {
    dirs: Vec<PathBuf>,
    armed: bool,
}

impl CreatedDirCleanup {
    fn new(dirs: Vec<PathBuf>) -> Self {
        Self { dirs, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    fn remove_empty_dirs(&self) {
        remove_empty_dirs(&self.dirs);
    }
}

impl Drop for CreatedDirCleanup {
    fn drop(&mut self) {
        if self.armed {
            self.remove_empty_dirs();
        }
    }
}

/// 记下 `parent` 这条路径上**尚不存在**的目录（深 → 浅，到第一个已存在项为止）。
///
/// 返回的每一项都是本次 `create_dir_all` 可能新建的；`create_dir_all` 失败时也用它
/// 把已经建到一半的空目录撤掉。
fn missing_parent_dirs(parent: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut cursor = Some(parent);
    while let Some(dir) = cursor {
        if dir.as_os_str().is_empty() || dir.exists() {
            break;
        }
        missing.push(dir.to_path_buf());
        cursor = dir.parent();
    }
    missing
}

fn remove_empty_dirs(dirs: &[PathBuf]) {
    for dir in dirs {
        match std::fs::remove_dir(dir) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::NotADirectory
                        | std::io::ErrorKind::DirectoryNotEmpty
                ) => {}
            Err(error) => {
                eprintln!(
                    "demo-download: 清理本次新建的空目录 `{}` 失败: {error}",
                    dir.display()
                );
            }
        }
    }
}

/// 同步下载到 `target`：临时文件 → 校验 → 改名。返回最终路径。
///
/// `notify` 收到每一次 Progress；取消时返回 `Err(Cancelled)` 且**不留文件**；
/// 每条失败路径在返回 `Err` 前恰好发一次 `DownloadEvent::Failed`（人读原因，
/// 可重试）；成功路径只发一次 `Finished`，取消路径只发一次 `Cancelled`。
pub fn download_to<F>(
    url: &str,
    target: &Path,
    cancel: &CancelFlag,
    mut notify: F,
) -> Result<PathBuf, (DownloadError, String)>
where
    F: FnMut(DownloadEvent),
{
    // T-FIX-640：失败终态统一收口 —— 内层只管干活（Progress/Cancelled/
    // Finished 照旧），任何非取消的 Err 在这里恰好补一次 Failed（人读原因
    // 即返回的错误文本），再把 Err 原样返回。单出口 ⇒ 每条失败路径恰好一次，
    // 成功与取消路径零次。
    match download_to_inner(url, target, cancel, &mut notify) {
        Ok(path) => Ok(path),
        Err((error, message)) => {
            if error != DownloadError::Cancelled {
                notify(DownloadEvent::Failed(message.clone()));
            }
            Err((error, message))
        }
    }
}

fn log_raw_error(context: &str, error: &dyn std::fmt::Display) {
    eprintln!("demo-download: {context}（原始错误，仅日志）: {error}");
}

/// 把 `ureq` 的请求错误翻成人话：只给用户“哪类网络问题 + 重试/取消”，
/// 原始 transport 串只进日志（T-FIX-1093）。
fn request_failure(error: ureq::Error, received: u64) -> (DownloadError, String) {
    log_raw_error("请求失败", &error);
    let kind = match &error {
        ureq::Error::Timeout(_) => "网络请求超时",
        ureq::Error::Io(io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            "网络请求超时"
        }
        ureq::Error::Io(io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::NotConnected
                    | std::io::ErrorKind::HostUnreachable
                    | std::io::ErrorKind::NetworkUnreachable
            ) =>
        {
            "无法连接 demo 服务器"
        }
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => "无法连接 demo 服务器",
        ureq::Error::StatusCode(code) => {
            return (
                DownloadError::Network,
                format!(
                    "请求失败：demo 服务器返回 HTTP {code}，已下载 {received} 字节；请稍后重试，或取消下载稍后再试。"
                ),
            );
        }
        ureq::Error::BadUri(_) => "demo 地址无效",
        _ => "网络请求失败",
    };
    network_failure_message("请求失败", kind, received)
}

/// 统一网络失败人读文案：点名原因、已下载字节数、重试与取消指引。
fn network_failure_message(prefix: &str, kind: &str, received: u64) -> (DownloadError, String) {
    (
        DownloadError::Network,
        format!("{prefix}：{kind}，已下载 {received} 字节；请检查网络后重试，或取消下载稍后再试。"),
    )
}

/// 读取响应体失败：区分超时与中途断流，同样不把底层 IO 串露给用户。
fn read_failure(error: std::io::Error, received: u64) -> (DownloadError, String) {
    log_raw_error("读取响应失败", &error);
    let kind = if matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        "网络读取超时"
    } else {
        "下载过程中网络连接中断"
    };
    network_failure_message("读取失败", kind, received)
}

/// `download_to` 的内层：临时文件 → 校验 → 改名。`notify` 收到每一次
/// Progress；取消时发一次 `Cancelled` 并返回 `Err(Cancelled)`。
fn download_to_inner<F>(
    url: &str,
    target: &Path,
    cancel: &CancelFlag,
    mut notify: F,
) -> Result<PathBuf, (DownloadError, String)>
where
    F: FnMut(DownloadEvent),
{
    let mut dir_cleanup = CreatedDirCleanup::new(Vec::new());
    if let Some(parent) = target.parent() {
        let missing = missing_parent_dirs(parent);
        if let Err(error) = std::fs::create_dir_all(parent) {
            log_raw_error("建目录失败", &error);
            remove_empty_dirs(&missing);
            return Err((
                DownloadError::Io,
                "建目录失败：无法创建缓存目录，请检查磁盘空间与目录权限后重试。".to_owned(),
            ));
        }
        // 失败/取消时按“深 → 浅”撤掉本次新建的空目录；成功 rename 后 disarm。
        dir_cleanup = CreatedDirCleanup::new(missing);
    }
    let part = part_path(target);
    let _ = std::fs::remove_file(&part);
    let mut part_cleanup = PartCleanup::new(part.clone());

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(
            DEMO_CONNECT_TIMEOUT_SECS,
        )))
        .timeout_per_read(Some(std::time::Duration::from_secs(DEMO_READ_TIMEOUT_SECS)))
        .build()
        .into();
    let response = agent
        .get(url)
        .call()
        .map_err(|error| request_failure(error, 0))?;
    let total: Option<u64> = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());

    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create(&part).map_err(|error| {
        log_raw_error("建临时文件失败", &error);
        (
            DownloadError::Io,
            "建临时文件失败：无法写入缓存目录，请检查磁盘空间与目录权限后重试。".to_owned(),
        )
    })?;
    let mut received: u64 = 0;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            drop(file);
            part_cleanup.cleanup_now();
            notify(DownloadEvent::Cancelled);
            return Err((DownloadError::Cancelled, "已取消".to_owned()));
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| read_failure(error, received))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|error| {
            log_raw_error("写入失败", &error);
            (
                DownloadError::Io,
                "写入失败：无法写入缓存文件，请检查磁盘空间与目录权限后重试。".to_owned(),
            )
        })?;
        received += read as u64;
        notify(DownloadEvent::Progress { received, total });
    }
    file.flush().map_err(|error| {
        log_raw_error("flush 失败", &error);
        (
            DownloadError::Io,
            "flush 失败：无法把缓存写入磁盘，请检查磁盘空间后重试。".to_owned(),
        )
    })?;
    drop(file);

    if let Some(total) = total
        && received != total
    {
        return Err((
            DownloadError::Network,
            format!(
                "下载不完整：已下载 {received} / {total} 字节；请检查网络后重试，或取消下载稍后再试。"
            ),
        ));
    }
    if !looks_like_container(&part) {
        return Err((
            DownloadError::Corrupt,
            "下载内容不是合法的工程容器，请重试；如果反复失败，请取消下载后重新打开演示。"
                .to_owned(),
        ));
    }
    if let Err(error) = std::fs::rename(&part, target) {
        log_raw_error("改名失败", &error);
        return Err((
            DownloadError::Io,
            "改名失败：无法把下载文件放到目标位置，请检查目标目录权限后重试。".to_owned(),
        ));
    }
    part_cleanup.disarm();
    dir_cleanup.disarm();
    notify(DownloadEvent::Finished(target.to_path_buf()));
    Ok(target.to_path_buf())
}

/// demo 的本地缓存路径：`<root>/<dir>/<file>`。
#[must_use]
pub fn cached_project(root: &Path, spec: &DemoSpec) -> PathBuf {
    root.join(spec.dir).join(spec.file)
}

/// 已下载判定：正式文件存在且是容器（半成品不算）。
#[must_use]
pub fn is_downloaded(root: &Path, spec: &DemoSpec) -> bool {
    let path = cached_project(root, spec);
    path.is_file() && looks_like_container(&path)
}

/// 官方 demo 的本地缓存根目录（T-FIX-951）：`YEBAN_DEMOS_DIR` 设了就与清单扫描
/// 同一处（下载完成即出现在演示分类）；未设时退到用户缓存目录，⛔ 不写仓库。
///
/// 不引入 `dirs` 之类的新依赖：XDG / Windows 本地应用数据 / HOME 依次尝试，
/// 全拿不到才退到临时目录（功能仍可用，只是不保证跨会话持久）。
#[must_use]
pub fn cache_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("YEBAN_DEMOS_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|value| PathBuf::from(value).join("cache"))
        })
        .or_else(|| std::env::var_os("HOME").map(|value| PathBuf::from(value).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("yeban").join("demos")
}

#[cfg(test)]
mod t_fix_1093_messages {
    use super::{DEMO_CONNECT_TIMEOUT_SECS, DEMO_READ_TIMEOUT_SECS, read_failure, request_failure};

    fn assert_actionable(message: &str) {
        assert!(
            message.contains("重试") && message.contains("取消"),
            "失败文案必须同时给出重试与取消指引: {message:?}"
        );
        assert!(
            message.contains("已下载"),
            "失败文案必须说明已下载字节数: {message:?}"
        );
        for raw in ["ureq", "os error", "timed out", "Connection refused"] {
            assert!(
                !message.contains(raw),
                "用户文案不得暴露原始 transport 串 {raw:?}: {message:?}"
            );
        }
    }

    #[test]
    fn request_timeout_and_connect_failures_are_readable() {
        let (error, message) = request_failure(ureq::Error::Timeout(ureq::Timeout::PerRead), 0);
        assert_eq!(error, super::DownloadError::Network);
        assert!(message.contains("超时"), "超时必须点名: {message:?}");
        assert!(
            message.contains("已下载 0 字节"),
            "连接阶段失败须报 0 字节: {message:?}"
        );
        assert_actionable(&message);

        let (error, message) = request_failure(ureq::Error::ConnectionFailed, 0);
        assert_eq!(error, super::DownloadError::Network);
        assert!(
            message.contains("无法连接 demo 服务器"),
            "连接失败必须点名: {message:?}"
        );
        assert_actionable(&message);

        let refused = std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "raw connection refused",
        );
        let (error, message) = request_failure(ureq::Error::Io(refused), 0);
        assert_eq!(error, super::DownloadError::Network);
        assert!(
            message.contains("无法连接 demo 服务器"),
            "ureq 包裹的连接拒绝也必须点名: {message:?}"
        );
        assert_actionable(&message);
    }

    #[test]
    fn read_timeout_and_midstream_failures_are_readable() {
        let timeout = std::io::Error::new(std::io::ErrorKind::TimedOut, "raw socket timeout");
        let (error, message) = read_failure(timeout, 315_400);
        assert_eq!(error, super::DownloadError::Network);
        assert!(
            message.contains("网络读取超时"),
            "读取超时必须点名: {message:?}"
        );
        assert!(
            message.contains("已下载 315400 字节"),
            "读取超时必须报出已下载字节数: {message:?}"
        );
        assert_actionable(&message);

        let reset = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "raw reset");
        let (error, message) = read_failure(reset, 409_600);
        assert_eq!(error, super::DownloadError::Network);
        assert!(
            message.contains("网络连接中断"),
            "中途断流必须点名: {message:?}"
        );
        assert!(
            message.contains("已下载 409600 字节"),
            "中途断流必须报出已下载字节数: {message:?}"
        );
        assert_actionable(&message);
    }

    /// T-FIX-1479：demo 下载必须与音源下载同口径 —— 连接 30 s、per-read 45 s。
    #[test]
    fn demo_timeouts_align_with_sound_library() {
        assert_eq!(DEMO_CONNECT_TIMEOUT_SECS, 30);
        assert_eq!(DEMO_READ_TIMEOUT_SECS, 45);
        assert_eq!(
            DEMO_READ_TIMEOUT_SECS,
            crate::sound_library::DOWNLOAD_READ_TIMEOUT_SECS,
            "demo 读超时不得再落后于音源下载"
        );
    }
}
