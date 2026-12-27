//! T-FIX-158：demo 选择页的**远程 demo 下载**核心（无 UI 依赖）。

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::Digest as _;

use crate::sound_library::{parse_content_range_start, range_header, resume_plan};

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
    pub genre: &'static str,
    /// 上游 LFS 对象的字节数；下载完成后逐字节对账，⛔ 不能留空。
    pub size_bytes: u64,
    /// 上游 LFS 对象的 SHA-256（64 位小写十六进制）；下载完成后硬校验，
    pub sha256: &'static str,
}

/// 清单里的完整性元数据：大小 + SHA-256，两项都必须有效。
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

/// 8 首内置远程 demo（与 gradetwo/yeban-extras 的 demos/ 逐项对应，2026-12-16 核对）。
pub const DEMOS: [DemoSpec; 8] = [
    DemoSpec {
        dir: "雨声太吵",
        file: "雨声太吵.yeban",
        cover: "雨声太吵.png",
        title: "雨声太吵",
        genre: "Grunge-Pop",
        size_bytes: 78225822,
        sha256: "11d2f48cba6a508172852e681a82e15ccfa81fc9c69712672abad3e347426ab8",
    },
    DemoSpec {
        dir: "潮",
        file: "潮.yeban",
        cover: "潮.png",
        title: "潮",
        genre: "未标注",
        size_bytes: 81133343,
        sha256: "e1e9a7b3768ba777b2c4c43c6619cdc5d4d95a636f9c5821c32b0dceec8905a9",
    },
    DemoSpec {
        dir: "失重",
        file: "失重.yeban",
        cover: "失重.png",
        title: "失重",
        genre: "未标注",
        size_bytes: 86401727,
        sha256: "bcdd25f204efe4e92cd3de28ca0a20950350a31c96394e2fff1d47f525402b16",
    },
    DemoSpec {
        dir: "失语",
        file: "失语.yeban",
        cover: "失语.jpg",
        title: "失语",
        genre: "未标注",
        size_bytes: 87355190,
        sha256: "ae0027fcedb78a9cccb370893551c97c2b710283f098804bb96927f9f1efa597",
    },
    DemoSpec {
        dir: "呢喃",
        file: "呢喃.yeban",
        cover: "呢喃.jpg",
        title: "呢喃",
        genre: "未标注",
        size_bytes: 81986089,
        sha256: "db678541ea526bdc504a0cd33643b3ba84e4c67d8722339203e8806e49ca85ef",
    },
    DemoSpec {
        dir: "下一个路口",
        file: "下一个路口.yeban",
        cover: "下一个路口.png",
        title: "下一个路口",
        genre: "民谣",
        size_bytes: 136356677,
        sha256: "4ac7fb68044a50606c94bfb02622fa44383b17c9e77624eb284115ca4bacdd0e",
    },
    DemoSpec {
        dir: "回头路",
        file: "回头路.yeban",
        cover: "回头路.png",
        title: "回头路",
        genre: "民谣",
        size_bytes: 86124002,
        sha256: "c763126101d2ad73e237e7695ed8d42edda83292bfb7a7618eac0830e8069e38",
    },
    DemoSpec {
        dir: "那个午后",
        file: "那个午后.yeban",
        cover: "那个午后.png",
        title: "那个午后",
        genre: "民谣",
        size_bytes: 108789310,
        sha256: "a910ebc2de3f4c1e3e0c8dd714e49108d2db2d81c5e409bd239073376bd57161",
    },
];

/// demo 下载的连接超时：对齐同仓音源下载（sound_library.rs）的 30 秒口径。
pub const DEMO_CONNECT_TIMEOUT_SECS: u64 = 30;

/// demo 下载的单次读取超时：对齐 sound_library 的 `DOWNLOAD_READ_TIMEOUT_SECS`。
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
        /// 当前估算速率（字节/秒；尚未采样 ⇒ `None`）。
        bytes_per_sec: Option<u64>,
        /// 预计剩余秒数（总量未知或速率为 0 ⇒ `None`）。
        eta_secs: Option<u64>,
    },
    /// 完成：正式路径（已完成校验与改名）。
    Finished(PathBuf),
    /// 失败：人读原因（可重试）。
    Failed(String),
    /// 已取消（半成品已保留，重试可续传）。
    Cancelled,
}

/// 下载失败的原因分类（判据与卡片文案都读它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadError {
    /// 网络/HTTP 失败。
    Network,
    /// TLS 证书校验或代理类失败（企业代理拦截 / 自定义 CA 未受系统信任等）：
    /// 与普通网络失败分开，文案单独提示检查代理与 CA（T-FIX-2019565）。
    CertificateOrProxy,
    /// 落盘失败。
    Io,
    /// 校验失败（不是合法容器）。
    Corrupt,
    /// 清单里的完整性元数据缺失/畸形（大小为零或 SHA-256 不是 64 位十六进制）。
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
            Self::CertificateOrProxy => "certificate-or-proxy",
            Self::Io => "io",
            Self::Corrupt => "corrupt",
            Self::InvalidIntegrity => "invalid-integrity",
            Self::SizeMismatch => "size-mismatch",
            Self::ChecksumMismatch => "checksum-mismatch",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 取消把手：`cancel()` 置位后，下载循环在下一次读块时退出并保留半成品（重试可续传）。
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
pub fn looks_like_container(path: &Path) -> bool {
    let file = ok_or_return!(std::fs::File::open(path), false);
    let mut archive = ok_or_return!(zip::ZipArchive::new(file), false);
    archive
        .by_name(yeban_model::container::PROJECT_JSON_NAME)
        .is_ok()
        && archive
            .by_name(yeban_model::container::HISTORY_DAG_NAME)
            .is_ok()
}

/// 封面校验：PNG 签名（`89 50 4E 47 0D 0A 1A 0A`）或 JPEG 起始（`FF D8 FF`）。
#[must_use]
pub fn looks_like_cover(path: &Path) -> bool {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut file = ok_or_return!(std::fs::File::open(path), false);
    let mut header = [0u8; 8];
    let read = ok_or_return!(file.read(&mut header), false);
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

/// `.part` 半成品的生命周期守卫：从临时文件创建起接管；校验失败等错误返回时删 `.part`，
/// 取消/网络失败时调用方先 `disarm` 保留断点（重试可续传）。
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

/// 续传时把已落盘的断点内容喂给 hasher（最终 SHA-256 必须覆盖全文件）。
/// 读到的字节数必须恰好等于 `start_at`，否则断点不可信。
fn seed_hasher_from_part(
    part: &Path,
    start_at: u64,
    hasher: &mut sha2::Sha256,
) -> Result<(), String> {
    let mut file =
        std::fs::File::open(part).map_err(|error| format!("断点文件无法打开：{error}"))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut read_total: u64 = 0;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("断点文件读取失败：{error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        read_total += read as u64;
    }
    if read_total != start_at {
        return Err(format!(
            "断点文件长度已变化（期望 {start_at} 字节，实际 {read_total} 字节）"
        ));
    }
    Ok(())
}

/// 同步下载到 `target`：临时文件 → 大小/ZIP 中央目录/SHA-256 校验 → 改名。返回最终路径。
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

/// 请求/读取失败的分类（T-FIX-2019565）：分类只在这里定义一次，
/// 请求路径与读取路径共用，文案按分类取，不在多处复制字符串匹配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestFailureKind {
    /// 超时。
    Timeout,
    /// 连不上服务器（拒绝/重置/不可达/DNS）。
    Unreachable,
    /// 服务器返回 HTTP 错误码。
    HttpStatus(u16),
    /// demo 地址本身无效。
    BadUri,
    /// TLS 证书校验或代理类失败：单独文案提示检查代理与 CA。
    CertificateOrProxy,
    /// 其余网络失败：保留通用重试文案。
    Generic,
}

/// IO 错误的分类（请求与读取共用）。
///
/// 证书校验失败主要以这一形态冒泡：rustls 握手把 `rustls::Error`
/// （如 UnknownIssuer）包成 `io::ErrorKind::InvalidData`，ureq 再转成
/// `ureq::Error::Io`——不认这一形态，证书错误就只剩通用网络失败文案，
/// 企业代理/自定义 CA 用户无从自救。本仓没有 rustls 直接依赖、ureq
/// 也不再导出其错误类型，故按 IO 形态分类，不做错误文本字符串匹配。
fn classify_io_error(error: &std::io::Error) -> RequestFailureKind {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
            RequestFailureKind::Timeout
        }
        std::io::ErrorKind::ConnectionRefused
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::NotConnected
        | std::io::ErrorKind::HostUnreachable
        | std::io::ErrorKind::NetworkUnreachable => RequestFailureKind::Unreachable,
        std::io::ErrorKind::InvalidData => RequestFailureKind::CertificateOrProxy,
        _ => RequestFailureKind::Generic,
    }
}

/// `ureq` 请求错误的分类：TLS/代理的具名变体与 IO 形态同归一类。
fn classify_request_error(error: &ureq::Error) -> RequestFailureKind {
    match error {
        ureq::Error::Timeout(_) => RequestFailureKind::Timeout,
        ureq::Error::Io(io) => classify_io_error(io),
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => {
            RequestFailureKind::Unreachable
        }
        ureq::Error::StatusCode(code) => RequestFailureKind::HttpStatus(*code),
        ureq::Error::BadUri(_) => RequestFailureKind::BadUri,
        ureq::Error::Rustls(_)
        | ureq::Error::Tls(_)
        | ureq::Error::Pem(_)
        | ureq::Error::ConnectProxyFailed(_)
        | ureq::Error::InvalidProxyUrl => RequestFailureKind::CertificateOrProxy,
        _ => RequestFailureKind::Generic,
    }
}

/// 证书/代理类失败的单独文案：点名证书校验、提示检查代理与系统 CA 信任。
fn certificate_or_proxy_failure(received: u64) -> (DownloadError, String) {
    let kept = if received > 0 {
        crate::tr!("（断点已保留，重试将续传）")
    } else {
        String::new()
    };
    (
        DownloadError::CertificateOrProxy,
        crate::trf!(
            "请求失败：TLS 证书校验未通过，已下载 {} 字节{}；若在企业代理或自定义 CA 环境，请先确认代理设置无误、且自定义 CA 已加入系统信任，再点击重试或切换其他工程。",
            received,
            kept
        ),
    )
}

/// 把 `ureq` 的请求错误翻成人话：只给用户“哪类网络问题 + 重试/取消”，
/// 证书/代理类单独成文案（检查代理/CA），其余保留原重试文案。
fn request_failure(error: ureq::Error, received: u64) -> (DownloadError, String) {
    log_raw_error("请求失败", &error);
    let kind = match classify_request_error(&error) {
        RequestFailureKind::Timeout => "网络请求超时",
        RequestFailureKind::Unreachable => "无法连接 demo 服务器",
        RequestFailureKind::HttpStatus(code) => {
            return (
                DownloadError::Network,
                format!(
                    "请求失败：demo 服务器返回 HTTP {code}，已下载 {received} 字节{}；请点击重试，或稍后再试／切换其他工程。",
                    kept_hint(received)
                ),
            );
        }
        RequestFailureKind::BadUri => "demo 地址无效",
        RequestFailureKind::CertificateOrProxy => {
            return certificate_or_proxy_failure(received);
        }
        RequestFailureKind::Generic => "网络请求失败",
    };
    network_failure_message("请求失败", kind, received)
}

/// 失败文案里的断点保留提示：有已落盘字节时才出现（0 字节时原文案不变）。
fn kept_hint(received: u64) -> &'static str {
    if received > 0 {
        "（断点已保留，重试将续传）"
    } else {
        ""
    }
}

/// 统一网络失败人读文案：点名原因、已下载字节数、重试与取消指引。
fn network_failure_message(prefix: &str, kind: &str, received: u64) -> (DownloadError, String) {
    (
        DownloadError::Network,
        format!(
            "{prefix}：{kind}，已下载 {received} 字节{}；请检查网络后点击重试，或切换其他工程。",
            kept_hint(received)
        ),
    )
}

/// 读取响应体失败：区分超时、证书/代理与中途断流，同样不把底层 IO 串露给用户。
fn read_failure(error: std::io::Error, received: u64) -> (DownloadError, String) {
    log_raw_error("读取响应失败", &error);
    let kind = match classify_io_error(&error) {
        RequestFailureKind::Timeout => "网络读取超时",
        RequestFailureKind::CertificateOrProxy => {
            return certificate_or_proxy_failure(received);
        }
        _ => "下载过程中网络连接中断",
    };
    network_failure_message("读取失败", kind, received)
}

/// `download_to` / `download_to_expected` 的内层：临时文件 → 魔数（及可选大小/SHA-256）校验 → 改名。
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
        dir_cleanup = CreatedDirCleanup::new(missing);
    }
    let part = part_path(target);
    // 断点续传（T-FIX-2016164）：不再无条件删 .part；现有字节数即 resume_from。
    let mut resume_from = std::fs::metadata(&part).map_or(0, |meta| meta.len());
    if let Some(expected) = expected_integrity
        && resume_from > 0
        && resume_from >= expected.size_bytes
    {
        // 断点已达/超过清单大小：无法续传（要么已下完未改名，要么远端已换文件），丢弃后从零重下。
        eprintln!(
            "demo-download: 断点 {resume_from} 字节已达/超过清单 {} 字节，无法续传，已丢弃断点从零重下",
            expected.size_bytes
        );
        let _ = std::fs::remove_file(&part);
        resume_from = 0;
    }
    let mut part_cleanup = PartCleanup::new(part.clone());

    const DEMO_READ_SLICE_SECS: u64 = 2;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_resolve(Some(std::time::Duration::from_secs(
            DEMO_CONNECT_TIMEOUT_SECS.min(15),
        )))
        .timeout_connect(Some(std::time::Duration::from_secs(
            DEMO_CONNECT_TIMEOUT_SECS,
        )))
        .timeout_recv_response(Some(std::time::Duration::from_secs(
            DEMO_CONNECT_TIMEOUT_SECS,
        )))
        .timeout_per_read(Some(std::time::Duration::from_secs(DEMO_READ_SLICE_SECS)))
        .max_redirects(5)
        .build()
        .into();
    // 请求循环：最多两次（首次 + 一次 416/异常 206 后的无 Range 重试）。
    // GitHub 代理加速（开关打开时才改写；demo 走的 media.githubusercontent.com 在白名单内）。
    let accelerated = crate::github_proxy::accelerate_if_enabled(url);
    let mut retried = false;
    let cancelled = || (DownloadError::Cancelled, "已取消".to_owned());
    let (response, start_at, total) = loop {
        if cancel.is_cancelled() {
            part_cleanup.disarm();
            notify(DownloadEvent::Cancelled);
            return Err(cancelled());
        }
        let mut request = agent.get(&accelerated);
        if let Some(range) = range_header(resume_from) {
            request = request.header("Range", &range);
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(416)) if resume_from > 0 && !retried => {
                // 416：服务器认为断点无效（远端已变小/不存在），丢弃旧字节从零重下。
                eprintln!(
                    "demo-download: 服务器返回 416（断点 {resume_from} 字节已失效），已丢弃旧字节从零重下"
                );
                let _ = std::fs::remove_file(&part);
                resume_from = 0;
                retried = true;
                continue;
            }
            Err(error) => {
                // 网络失败：保留断点，重试可续传。
                part_cleanup.disarm();
                return Err(request_failure(error, resume_from));
            }
        };
        let status = response.status().as_u16();
        let content_range = response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let registry_size = expected_integrity.map_or(0, |expected| expected.size_bytes);
        let plan = resume_plan(resume_from, status, content_range.as_deref(), registry_size);
        let total = plan
            .total
            .or_else(|| {
                response
                    .headers()
                    .get("content-length")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .map(|len| plan.start_at + len)
            })
            .or_else(|| expected_integrity.map(|expected| expected.size_bytes));
        if !plan.restart_from_zero {
            break (response, plan.start_at, total);
        }
        if status == 200 {
            // 服务器忽略 Range，直接给了全量：该响应体就是完整文件，可直接用。
            eprintln!(
                "demo-download: 服务器未按断点续传（HTTP 200，未给 206），已丢弃 {resume_from} 字节旧内容从零重下"
            );
            break (response, 0, total);
        }
        if parse_content_range_start(content_range.as_deref()) == Some(0) {
            // 206 但起点为 0：响应体实为全量，可直接用。
            eprintln!(
                "demo-download: 服务器返回 206 但 Content-Range 起点为 0，已丢弃 {resume_from} 字节旧内容从零重下"
            );
            break (response, 0, total);
        }
        if !retried {
            // 206 但 Content-Range 起点/总量不对：响应体不可用，丢弃旧字节后重新请求（无 Range）。
            eprintln!(
                "demo-download: 服务器未按断点续传（HTTP {status}，Content-Range {content_range:?}），已丢弃旧字节从零重下"
            );
            let _ = std::fs::remove_file(&part);
            resume_from = 0;
            retried = true;
            continue;
        }
        // 已重试一次仍不对：响亮报错，不静默；旧断点已无用，随返回丢弃（守卫 armed）。
        return Err((
            DownloadError::Network,
            format!("服务器多次未按断点续传（HTTP {status}），已丢弃断点，请重试。"),
        ));
    };

    let mut reader = response.into_body().into_reader();
    let mut file = if start_at > 0 {
        match std::fs::OpenOptions::new().append(true).open(&part) {
            Ok(file) => file,
            Err(error) => {
                log_raw_error("打开断点文件失败", &error);
                part_cleanup.disarm();
                return Err((
                    DownloadError::Io,
                    "打开断点文件失败：无法继续写入缓存文件，请检查磁盘空间与目录权限后重试。"
                        .to_owned(),
                ));
            }
        }
    } else {
        match std::fs::File::create(&part) {
            Ok(file) => file,
            Err(error) => {
                log_raw_error("建临时文件失败", &error);
                part_cleanup.disarm();
                return Err((
                    DownloadError::Io,
                    "建临时文件失败：无法写入缓存目录，请检查磁盘空间与目录权限后重试。".to_owned(),
                ));
            }
        }
    };
    let mut hasher = sha2::Sha256::new();
    let mut received: u64 = start_at;
    if start_at > 0 {
        // 把已落盘的断点内容喂给 hasher，否则最终 SHA-256 只覆盖后半段。
        if let Err(message) = seed_hasher_from_part(&part, start_at, &mut hasher) {
            log_raw_error("断点校验失败", &message);
            return Err((
                DownloadError::Io,
                format!("{message}，已丢弃断点，请重试。"),
            ));
        }
    }
    let mut buffer = [0u8; 64 * 1024];
    let stall_limit = std::time::Duration::from_secs(DEMO_READ_TIMEOUT_SECS);
    let mut last_progress = std::time::Instant::now();
    let started_at = std::time::Instant::now();
    let start_received = received;
    let mut smoothed_bps: f64 = 0.0;
    loop {
        if cancel.is_cancelled() {
            drop(file);
            // 取消保留断点，重试可续传（T-FIX-2016164）。
            part_cleanup.disarm();
            notify(DownloadEvent::Cancelled);
            return Err(cancelled());
        }
        let read = match reader.read(&mut buffer) {
            Ok(read) => read,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                if cancel.is_cancelled() {
                    drop(file);
                    part_cleanup.disarm();
                    notify(DownloadEvent::Cancelled);
                    return Err(cancelled());
                }
                if last_progress.elapsed() >= stall_limit {
                    drop(file);
                    part_cleanup.disarm();
                    return Err(read_failure(error, received));
                }
                continue;
            }
            Err(error) => {
                drop(file);
                // 网络失败保留断点，重试可续传（T-FIX-2016164）。
                part_cleanup.disarm();
                return Err(read_failure(error, received));
            }
        };
        if read == 0 {
            break;
        }
        last_progress = std::time::Instant::now();
        file.write_all(&buffer[..read]).map_err(|error| {
            log_raw_error("写入失败", &error);
            (
                DownloadError::Io,
                "写入失败：无法写入缓存文件，请检查磁盘空间与目录权限后重试。".to_owned(),
            )
        })?;
        hasher.update(&buffer[..read]);
        received += read as u64;
        let elapsed_secs = started_at.elapsed().as_secs_f64();
        let (bytes_per_sec, eta_secs) = if elapsed_secs >= 0.15 {
            let inst_bps = received.saturating_sub(start_received) as f64 / elapsed_secs;
            smoothed_bps = if smoothed_bps <= 0.0 {
                inst_bps
            } else {
                smoothed_bps * 0.7 + inst_bps * 0.3
            };
            let bps = (smoothed_bps.max(0.0)) as u64;
            let eta = total
                .filter(|t| *t >= received && bps > 0)
                .map(|t| (t - received) / bps);
            ((bps > 0).then_some(bps), eta)
        } else {
            (None, None)
        };
        notify(DownloadEvent::Progress {
            received,
            total,
            bytes_per_sec,
            eta_secs,
        });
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
        // 下载不完整但字节是有效前缀：保留断点，重试可续传（T-FIX-2016164）。
        part_cleanup.disarm();
        return Err((
            DownloadError::Network,
            format!(
                "下载不完整：已下载 {received} / {total} 字节，断点已保留，重试将续传；请检查网络后点击重试，或切换其他工程。"
            ),
        ));
    }
    if let Some(expected) = expected_integrity
        && received != expected.size_bytes
    {
        return Err((
            DownloadError::SizeMismatch,
            format!(
                "下载大小与清单不符：期望 {} 字节，实际 {received} 字节；文件可能被截断或替换，已丢弃，请重试。",
                expected.size_bytes
            ),
        ));
    }
    if !looks_like_expected(&part, expected_kind) {
        return Err((
            DownloadError::Corrupt,
            format!(
                "下载内容不是合法的{}，请点击重试；如果反复失败，请切换其他演示或内置示例工程。",
                expected_kind.label()
            ),
        ));
    }
    if let Some(expected) = expected_integrity {
        let digest = hasher.finalize();
        let actual_sha = hex_digest(&digest);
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
        // Windows 下覆盖已有旧缓存文件时 rename 会报错；先删旧目标再重试一次。
        let retry = if target.exists() {
            let _ = std::fs::remove_file(target);
            std::fs::rename(&part, target)
        } else {
            Err(error)
        };
        if let Err(error) = retry {
            log_raw_error("改名失败", &error);
            return Err((
                DownloadError::Io,
                "改名失败：无法把下载文件放到目标位置，请检查目标目录权限后重试。".to_owned(),
            ));
        }
    }
    part_cleanup.disarm();
    dir_cleanup.disarm();
    notify(DownloadEvent::Finished(target.to_path_buf()));
    Ok(target.to_path_buf())
}

/// 进程级 demo 缓存 SHA-256 验证缓存：按 `(路径, 字节数, 修改时间)` 记忆已校验的摘要，
/// 避免列表刷新与打开前重复对数十 MB 文件做全量哈希，同时在文件大小或时间戳变动时自动失效重算。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CachedShaKey {
    path: PathBuf,
    len: u64,
    mtime_nanos: u128,
}

static VERIFIED_DEMO_SHA_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::BTreeMap<CachedShaKey, String>>,
> = std::sync::OnceLock::new();

fn verified_sha_cache()
-> &'static std::sync::Mutex<std::collections::BTreeMap<CachedShaKey, String>> {
    VERIFIED_DEMO_SHA_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

fn file_sha256_cached(path: &Path, meta: &std::fs::Metadata) -> Option<String> {
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let key = CachedShaKey {
        path: path.to_path_buf(),
        len: meta.len(),
        mtime_nanos,
    };
    if let Ok(guard) = verified_sha_cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some(hit.clone());
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let sha = hex_digest(&hasher.finalize());
    if let Ok(mut guard) = verified_sha_cache().lock() {
        if guard.len() >= 32 {
            guard.clear();
        }
        guard.insert(key, sha.clone());
    }
    Some(sha)
}

/// 校验本地缓存 demo 文件是否与清单完全一致：文件存在、字节数相等、容器魔数合法且 SHA-256 匹配。
/// 字节数不等时 O(1) 立即返回 `false`，不读盘做哈希。
#[must_use]
pub fn verify_cached_file(path: &Path, spec: &DemoSpec) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() != spec.size_bytes {
        return false;
    }
    if !looks_like_container(path) {
        return false;
    }
    if spec.sha256.is_empty() {
        return true;
    }
    file_sha256_cached(path, &meta).is_some_and(|sha| sha.eq_ignore_ascii_case(spec.sha256))
}

/// demo 的本地缓存路径：`<root>/<dir>/<file>`。
#[must_use]
pub fn cached_project(root: &Path, spec: &DemoSpec) -> PathBuf {
    root.join(spec.dir).join(spec.file)
}

/// 已下载判定：正式文件存在、字节数与清单一致、是合法容器且 SHA-256 匹配（旧缓存或半成品不算）。
#[must_use]
pub fn is_downloaded(root: &Path, spec: &DemoSpec) -> bool {
    let path = cached_project(root, spec);
    verify_cached_file(&path, spec)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_hasher_covers_whole_prefix() {
        let dir = std::env::temp_dir().join(format!("yeban-resume-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("x.bin.part");
        let prefix: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&part, &prefix).unwrap();
        let mut hasher = sha2::Sha256::new();
        seed_hasher_from_part(&part, prefix.len() as u64, &mut hasher).unwrap();
        let digest = hasher.finalize();
        let expected = sha2::Sha256::digest(&prefix);
        assert_eq!(digest, expected);
        // 长度不符 ⇒ 报错（断点不可信）。
        let mut hasher = sha2::Sha256::new();
        assert!(seed_hasher_from_part(&part, prefix.len() as u64 + 1, &mut hasher).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-FIX-2019565：证书/代理类错误单独分类与文案，其余网络错误保留重试文案。
    #[test]
    fn certificate_and_proxy_errors_get_their_own_copy() {
        // rustls 握手证书失败的真实形态：InvalidData 的 IO 错误。
        let (error, message) = request_failure(
            ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid peer certificate: UnknownIssuer",
            )),
            0,
        );
        assert_eq!(error, DownloadError::CertificateOrProxy);
        assert_eq!(error.reason(), "certificate-or-proxy");
        assert!(message.contains("TLS 证书校验未通过"), "{message}");
        assert!(message.contains("代理"), "{message}");
        assert!(message.contains("CA"), "{message}");

        // 代理具名变体同归一类；有断点时保留续传提示。
        for proxy_error in [
            ureq::Error::ConnectProxyFailed("connect refused".to_owned()),
            ureq::Error::InvalidProxyUrl,
        ] {
            let (error, message) = request_failure(proxy_error, 128);
            assert_eq!(error, DownloadError::CertificateOrProxy);
            assert!(message.contains("128"), "{message}");
            assert!(message.contains("断点已保留"), "{message}");
        }

        // 读取路径的同形态错误走同一分类与文案。
        let (error, message) = read_failure(
            std::io::Error::new(std::io::ErrorKind::InvalidData, "tls alert"),
            0,
        );
        assert_eq!(error, DownloadError::CertificateOrProxy);
        assert!(message.contains("CA"), "{message}");

        // 普通网络错误保留原重试文案，不冒充证书问题。
        let (error, message) = request_failure(ureq::Error::HostNotFound, 0);
        assert_eq!(error, DownloadError::Network);
        assert!(message.contains("无法连接 demo 服务器"), "{message}");
        assert!(message.contains("请检查网络后点击重试"), "{message}");
        assert!(!message.contains("证书"), "{message}");

        let (error, message) = request_failure(ureq::Error::StatusCode(503), 0);
        assert_eq!(error, DownloadError::Network);
        assert!(message.contains("HTTP 503"), "{message}");
    }
}
