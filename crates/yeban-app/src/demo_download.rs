//! T-FIX-158：demo 选择页的**远程 demo 下载**核心（无 UI 依赖）。
//!
//! 8 首 demo 常驻清单（名字/子目录/工程文件名/封面文件名）＋ 下载执行器：
//! - 基址可用 `YEBAN_DEMOS_REMOTE_BASE` 覆盖（判据用本地夹具服务器，不依赖真 GitHub）；
//! - 下载写**临时文件**，大小 + ZIP 中央目录 + SHA-256 校验通过才 `rename` 成正式名
//!   （半成品绝不冒充已下载）；期望值随清单入仓，缺失视为清单缺陷并响亮失败；
//! - 进度事件单调递增；可取消（取消后不留任何文件）；失败带可重试的错误文本。
//!
//! ⛔ 本模块不做 UI：卡片状态由调用方按事件驱动。

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::Digest as _;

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
    /// 曲风（卡片副行显示）。有出处的写实值；没有出处时写 "未标注"，
    /// ⛔ 不编造流派。
    pub genre: &'static str,
    /// 上游 LFS 对象的字节数；下载完成后逐字节对账，⛔ 不能留空。
    pub size_bytes: u64,
    /// 上游 LFS 对象的 SHA-256（64 位小写十六进制）；下载完成后硬校验，
    /// ⛔ 空值不表示“跳过”，而是清单缺陷（见 [`DemoIntegrity`]）。
    pub sha256: &'static str,
}

/// 清单里的完整性元数据：大小 + SHA-256，两项都必须有效。
///
/// 这里刻意**不做**“空摘要就跳过校验”的分支：官方 demo 的期望值随代码入仓，
/// 缺失只能是维护错误。与音源包（`sound_library`）允许上游不发布摘要不同，
/// demo 没有“无摘要”这一档，所以空值必须响亮拒绝，⛔ 不静默降级成只看魔数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoIntegrity {
    /// 期望字节数（必须 > 0）。
    pub size_bytes: u64,
    /// 期望 SHA-256（必须恰好 64 位十六进制）。
    pub sha256: &'static str,
}

impl DemoSpec {
    /// 取本条 demo 的完整性期望值；调用方无需（也不能）自行决定跳过校验。
    #[must_use]
    pub fn integrity(&self) -> DemoIntegrity {
        DemoIntegrity {
            size_bytes: self.size_bytes,
            sha256: self.sha256,
        }
    }
}

/// 8 首内置远程 demo（与 gradetwo/yeban-extras 的 demos/ 逐项对应）。
///
/// `size_bytes` / `sha256` 取自 yeban-extras 的 LFS 对象元数据（2026-12-01 核对：
/// batch API 的 `oid`/`size` 与远端 `Content-Length`/`ETag` 逐项一致，其中
/// 《雨声太吵》另做了整文件下载复算）。上游替换 demo 时必须同步更新这两个值，
/// 否则下载会按设计响亮失败，而不是把新内容当旧内容放行。
pub const DEMOS: [DemoSpec; 8] = [
    DemoSpec {
        dir: "雨声太吵",
        file: "雨声太吵.yeban",
        cover: "雨声太吵.png",
        title: "雨声太吵",
        genre: "Grunge-Pop",
        size_bytes: 40174476,
        sha256: "c265bc3d9ca41254a1df23d2258c336436edadf5195497366bd79c1c7a630422",
    },
    DemoSpec {
        dir: "潮",
        file: "潮.yeban",
        cover: "潮.png",
        title: "潮",
        genre: "未标注",
        size_bytes: 235693364,
        sha256: "3b3553c7478a214902dc5180d8634f0f95237dc6faa76fd3f56f394b743cbb3e",
    },
    DemoSpec {
        dir: "失重",
        file: "失重.yeban",
        cover: "失重.png",
        title: "失重",
        genre: "未标注",
        size_bytes: 268876989,
        sha256: "5594c59108b1b5c9c6307e9da56a958f7f50d5528327d5746dc6e4af163ef62a",
    },
    DemoSpec {
        dir: "失语",
        file: "失语.yeban",
        cover: "失语.jpg",
        title: "失语",
        genre: "未标注",
        size_bytes: 268876967,
        sha256: "9d0f1ace9e90967a3422b7582e3fd849287e8242e4f16fefd2602bd5bcbcaa1e",
    },
    DemoSpec {
        dir: "呢喃",
        file: "呢喃.yeban",
        cover: "呢喃.jpg",
        title: "呢喃",
        genre: "未标注",
        size_bytes: 235693354,
        sha256: "f4f9adbca571d5b526bc2509f3e5903bc7e267e394b5cc0fc806eac5bd6de5b1",
    },
    DemoSpec {
        dir: "下一个路口",
        file: "下一个路口.yeban",
        cover: "下一个路口.png",
        title: "下一个路口",
        genre: "民谣",
        size_bytes: 60159634,
        sha256: "66b775ce3f904cdc93e99a3d74b98dd63243de61be1dc235d30b16b1eec50b95",
    },
    DemoSpec {
        dir: "回头路",
        file: "回头路.yeban",
        cover: "回头路.png",
        title: "回头路",
        genre: "民谣",
        size_bytes: 40348378,
        sha256: "1294121d0c98a2442327530b6324b3ac727e6986dd8e7a4361b75775ac116a96",
    },
    DemoSpec {
        dir: "那个午后",
        file: "那个午后.yeban",
        cover: "那个午后.png",
        title: "那个午后",
        genre: "民谣",
        size_bytes: 47202919,
        sha256: "ec8777b1a922177fb00bb8d76db5c065276b59550bfb7028ab7aa6b232e1dc05",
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

/// 下载内容的期望类型（决定落盘后的魔数校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedKind {
    /// `.yeban` 自包含 ZIP 容器。
    Project,
    /// 封面图片：PNG 或 JPEG（不按扩展名猜，按文件内容认）。
    Cover,
}

impl ExpectedKind {
    /// 人读名称（错误文案与回执共用）。
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "工程容器",
            Self::Cover => "封面图片",
        }
    }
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
    /// 清单里的完整性元数据缺失/畸形（大小为零或 SHA-256 不是 64 位十六进制）。
    ///
    /// 这不是“跳过校验”：官方 demo 必须带可用的期望值，配置缺陷要在下载前响亮失败。
    InvalidIntegrity,
    /// 下载字节数与清单登记不一致（截断或替换）。
    SizeMismatch,
    /// 下载内容的 SHA-256 与清单登记不一致（合法容器的内容替换）。
    ChecksumMismatch,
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
            Self::InvalidIntegrity => "invalid-integrity",
            Self::SizeMismatch => "size-mismatch",
            Self::ChecksumMismatch => "checksum-mismatch",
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

/// 容器校验：ZIP 中央目录可解析，且含工程容器必需的
/// `project.json` / `history.dag` 两个条目。
///
/// 只读中央目录，不解压资产；不再只看前 4 字节魔数，避免把
/// `PK\x03\x04` 开头、后续截断或中央目录损坏的响应判成已下载。
pub fn looks_like_container(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return false;
    };
    archive
        .by_name(yeban_model::container::PROJECT_JSON_NAME)
        .is_ok()
        && archive
            .by_name(yeban_model::container::HISTORY_DAG_NAME)
            .is_ok()
}

/// 封面校验：PNG 签名（`89 50 4E 47 0D 0A 1A 0A`）或 JPEG 起始（`FF D8 FF`）。
///
/// 封面清单里 PNG/JPG 混用；这里按**文件内容**认，不按扩展名猜 —— 用户拿到一个
/// 可显示的图片，卡片就不会空白。读不出签名 ⇒ `Corrupt`。
#[must_use]
pub fn looks_like_cover(path: &Path) -> bool {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 8];
    let Ok(read) = file.read(&mut header) else {
        return false;
    };
    (read >= PNG.len() && header == PNG) || (read >= 3 && header[..3] == [0xFF, 0xD8, 0xFF])
}

/// 按期望类型校验落盘内容。
#[must_use]
pub fn looks_like_expected(path: &Path, expected: ExpectedKind) -> bool {
    match expected {
        ExpectedKind::Project => looks_like_container(path),
        ExpectedKind::Cover => looks_like_cover(path),
    }
}

/// SHA-256 期望值的形态校验：恰好 64 位 ASCII 十六进制，⛔ 不接受空串。
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// 下载前校验清单完整性：大小必须为正、摘要必须成形。
///
/// 返回人读缺陷说明（含歌名）；调用方把它映射成 [`DownloadError::InvalidIntegrity`]，
/// 在发请求/建目录之前就失败。⛔ 不走“空摘要 = 跳过校验”的静默降级。
fn invalid_integrity(spec: &DemoSpec) -> Option<String> {
    if spec.size_bytes == 0 {
        return Some(format!(
            "《{}》的清单缺少有效文件大小（size_bytes = 0），无法校验下载完整性；这是清单缺陷，已拒绝下载。",
            spec.title
        ));
    }
    if !is_sha256_hex(spec.sha256) {
        return Some(format!(
            "《{}》的清单缺少有效 SHA-256（需 64 位十六进制，实际 {:?}），无法校验下载完整性；这是清单缺陷，已拒绝下载。",
            spec.title, spec.sha256
        ));
    }
    None
}

/// 把摘要字节拼成小写十六进制（与 `sound_library::sha256_file` 同一口径）。
fn hex_digest(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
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

/// 同步下载到 `target`：临时文件 → 大小/ZIP 中央目录/SHA-256 校验 → 改名。返回最终路径。
///
/// `spec` 提供**入仓的期望完整性**（大小 + SHA-256）；参数是必填的，调用方
/// 没有“不校验”的入口。下载边写边算 SHA-256，落盘后先对账字节数与 ZIP
/// 中央目录，再验摘要；任何一项不符都删除半成品并返回可重试的错误，⛔ 不静默放行。
///
/// `notify` 收到每一次 Progress；取消时返回 `Err(Cancelled)` 且**不留文件**；
/// 每条失败路径在返回 `Err` 前恰好发一次 `DownloadEvent::Failed`（人读原因，
/// 可重试）；成功路径只发一次 `Finished`，取消路径只发一次 `Cancelled`。
pub fn download_to<F>(
    url: &str,
    spec: &DemoSpec,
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
    match download_to_inner(
        url,
        ExpectedKind::Project,
        Some(spec),
        target,
        cancel,
        &mut notify,
    ) {
        Ok(path) => Ok(path),
        Err((error, message)) => {
            if error != DownloadError::Cancelled {
                notify(DownloadEvent::Failed(message.clone()));
            }
            Err((error, message))
        }
    }
}

/// 按期望类型下载到 `target`：临时文件 → 按 `expected` 校验魔数 → 改名。
///
/// 封面走 `ExpectedKind::Cover`（按 PNG/JPEG 签名校验，不要求工程的 SHA-256 清单）；
/// 与 [`download_to`] 共用相同的临时文件清理、超时与失败事件收口语义。
pub fn download_to_expected<F>(
    url: &str,
    target: &Path,
    expected: ExpectedKind,
    cancel: &CancelFlag,
    mut notify: F,
) -> Result<PathBuf, (DownloadError, String)>
where
    F: FnMut(DownloadEvent),
{
    match download_to_inner(url, expected, None, target, cancel, &mut notify) {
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

/// `download_to` / `download_to_expected` 的内层：临时文件 → 魔数（及可选大小/SHA-256）校验 → 改名。
/// `notify` 收到每一次 Progress；取消时发一次 `Cancelled` 并返回 `Err(Cancelled)`。
fn download_to_inner<F>(
    url: &str,
    expected_kind: ExpectedKind,
    integrity_spec: Option<&DemoSpec>,
    target: &Path,
    cancel: &CancelFlag,
    mut notify: F,
) -> Result<PathBuf, (DownloadError, String)>
where
    F: FnMut(DownloadEvent),
{
    let expected_integrity = if let Some(spec) = integrity_spec {
        if let Some(message) = invalid_integrity(spec) {
            return Err((DownloadError::InvalidIntegrity, message));
        }
        Some(spec.integrity())
    } else {
        None
    };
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
        .and_then(|value| value.parse::<u64>().ok())
        // 服务端没给长度时用清单登记值做进度分母；真正的完整性对账在落盘后。
        .or_else(|| expected_integrity.map(|expected| expected.size_bytes));

    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create(&part).map_err(|error| {
        log_raw_error("建临时文件失败", &error);
        (
            DownloadError::Io,
            "建临时文件失败：无法写入缓存目录，请检查磁盘空间与目录权限后重试。".to_owned(),
        )
    })?;
    let mut hasher = sha2::Sha256::new();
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
        hasher.update(&buffer[..read]);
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
    if !looks_like_expected(&part, expected_kind) {
        return Err((
            DownloadError::Corrupt,
            format!(
                "下载内容不是合法的{}，请重试；如果反复失败，请取消下载后重新打开演示。",
                expected_kind.label()
            ),
        ));
    }
    if let Some(expected) = expected_integrity {
        let digest = hasher.finalize();
        let actual_sha = hex_digest(&digest);
        if received != expected.size_bytes {
            return Err((
                DownloadError::SizeMismatch,
                format!(
                    "下载大小与清单不符：期望 {} 字节，实际 {received} 字节；文件可能被截断或替换，已丢弃，请重试。",
                    expected.size_bytes
                ),
            ));
        }
        if !actual_sha.eq_ignore_ascii_case(expected.sha256) {
            return Err((
                DownloadError::ChecksumMismatch,
                format!(
                    "下载内容与清单的 SHA-256 不符：期望 {}，实际 {actual_sha}；文件可能被替换或损坏，已丢弃，请重试。",
                    expected.sha256
                ),
            ));
        }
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

/// 已下载判定：正式文件存在、字节数与清单一致且是容器（半成品不算）。
///
/// 这里只做便宜的元数据/中央目录检查；SHA-256 在**下载时**硬校验（见
/// [`download_to`]）。若缓存文件的字节数被改短，判据会把它当成未下载并重新下载。
#[must_use]
pub fn is_downloaded(root: &Path, spec: &DemoSpec) -> bool {
    let path = cached_project(root, spec);
    if !path.is_file() || !looks_like_container(&path) {
        return false;
    }
    std::fs::metadata(&path).is_ok_and(|meta| meta.len() == spec.size_bytes)
}

/// demo 的本地封面缓存路径：`<root>/<dir>/<cover>`。
#[must_use]
pub fn cached_cover(root: &Path, spec: &DemoSpec) -> PathBuf {
    root.join(spec.dir).join(spec.cover)
}

/// 封面是否已下载：正式文件存在且是 PNG/JPEG。
#[must_use]
pub fn is_cover_downloaded(root: &Path, spec: &DemoSpec) -> bool {
    let path = cached_cover(root, spec);
    path.is_file() && looks_like_cover(&path)
}

/// 一首 demo 是否**完整**下载：工程与封面都在且都通过魔数校验。
#[must_use]
pub fn is_complete(root: &Path, spec: &DemoSpec) -> bool {
    is_downloaded(root, spec) && is_cover_downloaded(root, spec)
}

/// 一首 demo 编排下载的进度事件：每个事件都带上是哪一部分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemoDownloadEvent {
    /// 工程下载事件。
    Project(DownloadEvent),
    /// 封面下载事件。
    Cover(DownloadEvent),
}

/// 单个部分的下载结果（回执里工程与封面各一份，互不覆盖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    /// 已下载、已校验、已改名到正式路径。
    Downloaded(PathBuf),
    /// 失败：机器可读原因 + 人读文本。
    Failed {
        /// 失败分类。
        reason: DownloadError,
        /// 可重试的人读原因。
        message: String,
    },
    /// 前一步失败，本部分没有发起请求（不会用空文件冒充）。
    NotAttempted,
}

impl DownloadOutcome {
    /// 是否真的下载成功。
    #[must_use]
    pub fn is_downloaded(&self) -> bool {
        matches!(self, Self::Downloaded(_))
    }

    /// 成功时的正式路径。
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Downloaded(path) => Some(path),
            Self::Failed { .. } | Self::NotAttempted => None,
        }
    }

    /// 失败分类名（成功或未尝试时 `None`）。
    #[must_use]
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Downloaded(_) | Self::NotAttempted => None,
            Self::Failed { reason, .. } => Some(reason.reason()),
        }
    }
}

/// 一首 demo 完整下载的回执：工程与封面**分开**报状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoDownloadReceipt {
    /// 工程部分。
    pub project: DownloadOutcome,
    /// 封面部分。
    pub cover: DownloadOutcome,
}

impl DemoDownloadReceipt {
    /// 工程是否可用（封面失败不影响它）。
    #[must_use]
    pub fn project_available(&self) -> bool {
        self.project.is_downloaded()
    }

    /// 封面是否可用。
    #[must_use]
    pub fn cover_available(&self) -> bool {
        self.cover.is_downloaded()
    }

    /// 工程与封面都成功才算完整完成。
    #[must_use]
    pub fn complete(&self) -> bool {
        self.project_available() && self.cover_available()
    }

    /// 工程可用但封面失败：卡片可降级为无封面，但工程仍能打开。
    #[must_use]
    pub fn degraded_to_project_only(&self) -> bool {
        self.project_available() && !self.cover_available()
    }

    /// 面向卡片/回执的粗粒度状态：`complete` / `project-only` / `project-failed`。
    #[must_use]
    pub fn status(&self) -> &'static str {
        if self.complete() {
            "complete"
        } else if self.project_available() {
            "project-only"
        } else {
            "project-failed"
        }
    }
}

/// 编排一首 demo 的完整下载：先工程（含大小与 SHA-256 校验），后封面（PNG/JPEG 魔数校验）。
///
/// - 工程失败 ⇒ 封面 `NotAttempted`，不在没有工程的情况下单独摆一张封面；
/// - 工程成功、封面失败 ⇒ 工程保留，回执 `project: Downloaded` / `cover: Failed`，
///   调用方按 `degraded_to_project_only()` 显示无封面卡片并保留“重试封面”；
/// - 两部分都成功 ⇒ `complete()` 为真。
///
/// 取消位一旦置位，工程失败后不会继续发封面请求。
pub fn download_demo<F>(
    base: &str,
    root: &Path,
    spec: &DemoSpec,
    cancel: &CancelFlag,
    mut notify: F,
) -> DemoDownloadReceipt
where
    F: FnMut(DemoDownloadEvent),
{
    let project = match download_to(
        &project_url(base, spec),
        spec,
        &cached_project(root, spec),
        cancel,
        |event| notify(DemoDownloadEvent::Project(event)),
    ) {
        Ok(path) => DownloadOutcome::Downloaded(path),
        Err((reason, message)) => DownloadOutcome::Failed { reason, message },
    };
    if !project.is_downloaded() {
        return DemoDownloadReceipt {
            project,
            cover: DownloadOutcome::NotAttempted,
        };
    }
    let cover = match download_to_expected(
        &cover_url(base, spec),
        &cached_cover(root, spec),
        ExpectedKind::Cover,
        cancel,
        |event| notify(DemoDownloadEvent::Cover(event)),
    ) {
        Ok(path) => DownloadOutcome::Downloaded(path),
        Err((reason, message)) => DownloadOutcome::Failed { reason, message },
    };
    DemoDownloadReceipt { project, cover }
}

/// demo 缓存根的环境变量覆盖（判据与开发用；生产不设）。
pub const CACHE_DIR_ENV: &str = "YEBAN_DEMOS_CACHE";

/// demo 缓存根的平台公式（纯函数：判据在同一台机器上读三档读数）。
///
/// | 平台 | 路径 |
/// | :--- | :--- |
/// | macOS | `<home>/Library/Application Support/dev.yeban.app/demos` |
/// | Linux | `$XDG_DATA_HOME/yeban/demos`，缺省 `<home>/.local/share/yeban/demos` |
/// | Windows | `%APPDATA%/yeban/demos` |
///
/// 不创建目录、不查存在性：只是路径公式。
#[must_use]
pub fn cache_root_for(
    platform: crate::samples::LibraryPlatform,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
    appdata: Option<&Path>,
) -> PathBuf {
    use crate::samples::LibraryPlatform;
    match platform {
        LibraryPlatform::MacOs => home
            .map_or_else(PathBuf::new, Path::to_path_buf)
            .join("Library/Application Support/dev.yeban.app/demos"),
        LibraryPlatform::Linux => {
            if let Some(xdg) = xdg_data_home {
                xdg.join("yeban/demos")
            } else if let Some(home) = home {
                home.join(".local/share/yeban/demos")
            } else {
                PathBuf::from("yeban/demos")
            }
        }
        LibraryPlatform::Windows => appdata
            .map_or_else(PathBuf::new, Path::to_path_buf)
            .join("yeban/demos"),
    }
}

/// 当前进程的 demo 缓存根：`YEBAN_DEMOS_CACHE` 非空 ⇒ 用它；
/// 兼容旧开发口径 `YEBAN_DEMOS_DIR`；否则按平台用户数据目录惯例。
///
/// ⛔ 不写仓库、不写临时目录：三平台都落在各自的「用户数据目录/demos」。
#[must_use]
pub fn cache_root() -> PathBuf {
    for key in [CACHE_DIR_ENV, "YEBAN_DEMOS_DIR"] {
        if let Some(raw) = std::env::var_os(key)
            && !raw.is_empty()
        {
            return PathBuf::from(raw);
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    cache_root_for(
        crate::samples::LibraryPlatform::current(),
        home.as_deref(),
        xdg.as_deref(),
        appdata.as_deref(),
    )
}

/// 某首 demo 的封面缓存路径：`<root>/<dir>/<cover>`。
#[must_use]
pub fn cached_cover(root: &Path, spec: &DemoSpec) -> PathBuf {
    root.join(spec.dir).join(spec.cover)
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

/// T-FIX-543（返工）：缓存目录必须落在三平台各自的用户数据目录，
/// ⛔ 不再用 XDG_CACHE_HOME / LOCALAPPDATA\cache 这类缓存目录。
#[cfg(test)]
mod t_fix_543_cache_paths {
    use super::{DEMOS, cache_root_for, cached_cover};
    use crate::samples::LibraryPlatform;
    use std::path::{Path, PathBuf};

    #[test]
    fn cache_root_follows_the_platform_conventions() {
        let home = Path::new("/home/u");
        let xdg = Path::new("/xdg-data");
        let appdata = Path::new("C:/Users/u/AppData/Roaming");
        assert_eq!(
            cache_root_for(LibraryPlatform::MacOs, Some(home), None, None),
            PathBuf::from("/home/u/Library/Application Support/dev.yeban.app/demos")
        );
        assert_eq!(
            cache_root_for(LibraryPlatform::Linux, Some(home), Some(xdg), None),
            PathBuf::from("/xdg-data/yeban/demos")
        );
        assert_eq!(
            cache_root_for(LibraryPlatform::Linux, Some(home), None, None),
            PathBuf::from("/home/u/.local/share/yeban/demos")
        );
        assert_eq!(
            cache_root_for(LibraryPlatform::Windows, Some(home), None, Some(appdata)),
            PathBuf::from("C:/Users/u/AppData/Roaming/yeban/demos")
        );
    }

    #[test]
    fn every_official_demo_has_a_cover_path_under_the_same_root() {
        let root = Path::new("/data/yeban/demos");
        for spec in &DEMOS {
            let cover = cached_cover(root, spec);
            assert_eq!(cover, root.join(spec.dir).join(spec.cover));
            assert!(
                cover.starts_with(root),
                "封面必须与工程在同一缓存根: {:?}",
                cover
            );
        }
    }
}
