//! 音源管理（line/sound-library-manager，Wang 2026-11-17 令）：主菜单

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::Digest;

/// 可下载目录的固定地址（`yeban-extras` 仓 `sounds/catalog.json`）。
pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/gradetwo/yeban-extras/main/sounds/catalog.json";

/// 覆盖目录地址的环境变量（非空即以它为准；测试 / 镜像用）。
pub const CATALOG_URL_ENV: &str = "YEBAN_SOUND_CATALOG_URL";

/// 从本地文件读目录的环境变量（非空即以它为准，**优先于**网络地址；
pub const CATALOG_FILE_ENV: &str = "YEBAN_SOUND_CATALOG_FILE";

/// 目录清单固定 SHA-256 校验值（64 位十六进制，非空时在解析前强制比对，防范代理篡改）。
pub const CATALOG_SHA256_ENV: &str = "YEBAN_SOUND_CATALOG_SHA256";

/// 目录格式版本：解析时只认这一个版本，其余如实报错、不猜。
pub const CATALOG_FORMAT_VERSION: u64 = 1;

/// 装好的包目录里的标记文件（JSON：`id` / `name` / `version` / `sha256`）。
pub const PACK_MARKER_FILE: &str = ".yeban-pack.json";

/// 临时区目录名（库根下，`.` 开头 ⇒ 扫描跳过、界面不可见）。
pub const STAGING_DIR_NAME: &str = ".incoming";

/// 内置音色库条目 id 的前缀（后接目录名）：`builtin:<目录名>`。
pub const BUILTIN_ID_PREFIX: &str = "builtin:";

/// 用户库条目 id 的前缀（后接目录名）：`user:<目录名>`。
pub const USER_ID_PREFIX: &str = "user:";

/// 解包总量上限（zip 炸弹护栏）：单包解出超过这个字节数即中止报错。
pub const MAX_UNPACKED_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// 下载字节上限（T-FIX-24 / P1-7）：流式下载超过这个字节数即中止报错。
pub const MAX_DOWNLOAD_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// 下载读超时（T-FIX-24 / P1-7）：两次连续读之间允许的最长空闲。
pub const DOWNLOAD_READ_TIMEOUT_SECS: u64 = 45;

/// 目录 JSON 的拉取上限（目录只是清单，超过即视为不可用）。
const MAX_CATALOG_BYTES: u64 = 4 * 1024 * 1024;

/// 音源管理的两个根（判据显式注入，生产走 [`SoundRoots::production`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundRoots {
    /// 用户音源目录（包的安装落点、用户库的扫描根）。
    pub library_root: PathBuf,
    /// 内置音色库根（仓库 `assets/samples/`）。
    pub builtin_root: PathBuf,
}

impl SoundRoots {
    /// 生产口径：库根取 [`crate::samples::library_root`]（环境覆盖在
    #[must_use]
    pub fn production() -> Self {
        Self {
            library_root: crate::samples::library_root(),
            builtin_root: crate::sfz_load::repo_root().join("assets/samples"),
        }
    }
}

/// 已安装列表里的一条（内置每件一条 + 用户目录各一条）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledLibrary {
    /// 稳定 id：内置为 `builtin:<目录名>`，用户库为 `user:<目录名>`。
    pub id: String,
    /// 显示名：包取标记里的名字，其余取目录名。
    pub name: String,
    /// 位置（目录的绝对路径）。
    pub location: PathBuf,
    /// 占用大小（字节，递归求和）；`scan_errors` 非空时只是可读部分的**下界**。
    pub size_bytes: u64,
    /// 包内读不到的路径与原因；空 ⇒ 统计完整。一条坏条目不会让整行消失。
    pub scan_errors: Vec<ScanIssue>,
    /// 是否可删（内置恒 `false`）。
    pub deletable: bool,
}

/// 目录里的一个可下载包（字段与 `sounds/catalog.json` 逐字对应）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogPack {
    /// 包 id（同时是安装后的目录名，必须是合法的单段目录名）。
    pub id: String,
    /// 显示名。
    pub name: String,
    /// 一句说明。
    pub description: String,
    /// 包版本（显示用字符串）。
    pub version: String,
    /// 归档字节数（目录里的 `sizeBytes`；下载后逐字节对账）。
    ///
    /// ⚠ 内置 git 形音源例外：见 [`CatalogPack::is_unpacked_total`]——那时这里是
    /// 解压后总量，只供目录行显示「解压后约 X」用，不可当下载总量 / 对账口径用。
    pub size_bytes: u64,
    /// 目录声明的文件数；`Some(0)` 表示登记信息不完整（0 文件），不可下载。
    pub file_count: Option<u64>,
    /// 归档的 SHA-256（64 位十六进制；下载后逐字节对账）。
    pub sha256: String,
    /// 归档直链。
    pub url: String,
}

impl CatalogPack {
    /// `size_bytes` 是不是**解压后**总量（而非归档字节数）。
    ///
    /// 内置 git 形音源（无上游 SHA-256、走 GitHub commit 归档直链）没有登记压缩
    /// 大小：`builtin_catalog()` 把登记表的解压后总量填进 `size_bytes`，只供目录行
    /// 显示「解压后约 X」用。解压后总量 ⛔ 不是下载总量：拿它当下载总量会低估
    /// 百分比（压缩归档比解压后小），且下载中途一旦拿到真实总量读数会从
    /// 「已下 0 / 6.0 MiB」翻回「总量未知」（ISS-MXFP3GQK-235C7F）。
    #[must_use]
    pub fn is_unpacked_total(&self) -> bool {
        self.sha256.is_empty() && self.url.contains("/archive/")
    }

    /// 无自动下载地址、只能手动下载（目录行仍展示，见 T-FIX-2016165）。
    #[must_use]
    pub fn is_manual_download(&self) -> bool {
        self.url.trim().is_empty()
    }

    /// 登记信息不完整（0 文件条目或大小未知）时返回可见原因，目录行禁用 Download。
    #[must_use]
    pub fn download_blocked_reason(&self) -> Option<&'static str> {
        if self.file_count == Some(0) {
            Some("登记信息不完整：0 个文件/大小未知，暂不可下载")
        } else if self.size_bytes == 0 && !self.is_manual_download() {
            Some("登记信息不完整：归档大小未知，暂不可下载")
        } else {
            None
        }
    }

    /// 可当下载总量用的归档字节数：是归档字节数时返回 `Some`，是解压后总量
    /// 或未登记时返回 `None`（调用方保留「总量未知」）。
    #[must_use]
    pub fn archive_size_bytes(&self) -> Option<u64> {
        if self.is_manual_download() || self.is_unpacked_total() {
            None
        } else {
            (self.size_bytes > 0).then_some(self.size_bytes)
        }
    }
}

/// 一份解析好的目录。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    /// 包列表（可为空 —— 空是真实状态）。
    pub packs: Vec<CatalogPack>,
}

/// 目录侧失败（界面据此只显示已安装部分并明确提示离线 / 不可用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogError {
    /// 拉不到：离线、404、地址不可达、文件钩子读不到。
    Unavailable(String),
    /// 拿到了但不是合法目录：JSON 坏 / 缺字段 / 字段类型不对。
    Malformed(String),
    /// 格式版本不是 [`CATALOG_FORMAT_VERSION`]。
    UnsupportedVersion(u64),
}

impl CatalogError {
    /// 用户可见的中文原因（界面原样显示，⛔ 不在这里吞细节）。
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Unavailable(detail) => format!("无法获取下载目录：{detail}"),
            Self::Malformed(detail) => format!("下载目录格式不对：{detail}"),
            Self::UnsupportedVersion(version) => {
                format!("下载目录版本 {version} 不受支持（本机只认版本 {CATALOG_FORMAT_VERSION}）")
            }
        }
    }
}

/// 安装 / 删除侧失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundError {
    /// 下载传输失败（HTTP 状态 / 连接 / 读流）。
    Download(String),
    /// 文件系统失败（建目录 / 写文件 / 改名 / 删除）。
    Io(String),
    /// 下载到的字节数与目录登记不符。
    SizeMismatch {
        /// 目录登记的字节数。
        expected: u64,
        /// 实际拿到的字节数。
        actual: u64,
    },
    /// 下载到的字节算出的 SHA-256 与目录登记不符（包已弃）。
    ChecksumMismatch {
        /// 目录登记的 SHA-256。
        expected: String,
        /// 实际算出的 SHA-256。
        actual: String,
    },
    /// 归档本身不可装：打不开、含不安全路径 / 符号链接、解包超限。
    BadArchive(String),
    /// 下载地址超过 [`MAX_DOWNLOAD_BYTES`]：流式读累计超限即中止，不落满磁盘。
    DownloadTooLarge {
        /// 允许的最大字节数。
        limit: u64,
    },
    /// 下载地址不是 `https://`：scheme 白名单拒绝明文 / `file://` 等。
    InsecureUrl(String),
    /// 内置音色库不可删。
    BuiltInNotDeletable,
    /// 删除目标不存在或 id 不认识。
    NotFound(String),
    /// 用户请求取消（`T-FIX-554`）：传输在下一块读取前退出，临时区由 [`download_pack`] 清空。
    Cancelled,
    /// 用户按了暂停（`T-FIX-106`）：`.part` 与已下字节**原样保留**，等待续传。
    Paused {
        /// 暂停那一刻 `.part` 里的字节数（＝续传起点）。
        downloaded: u64,
    },
}

impl SoundError {
    /// 用户可见的中文原因。
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Download(detail) => format!("下载失败：{detail}"),
            Self::Io(detail) => format!("文件操作失败：{detail}"),
            Self::SizeMismatch { expected, actual } => {
                format!(
                    "包大小不符：目录登记 {expected} 字节（必须是归档文件字节），\
                     实际下载 {actual} 字节，已弃。若登记值接近解包后的样本总量，\
                     说明目录 sizeBytes 记成了「解包口径」而不是「归档口径」"
                )
            }
            Self::ChecksumMismatch { expected, actual } => {
                format!("包校验不符：目录登记 sha256 {expected}，实际 {actual}，已弃")
            }
            Self::BadArchive(detail) => format!("包不可用：{detail}"),
            Self::DownloadTooLarge { limit } => {
                format!("下载字节数超过上限 {limit} 字节，已中止")
            }
            Self::InsecureUrl(url) => {
                format!("下载地址必须使用 https，已拒绝：{url}")
            }
            Self::BuiltInNotDeletable => "内置音色库不可删除".to_owned(),
            Self::NotFound(id) => format!("找不到要删除的音源库：{id}"),
            Self::Cancelled => "已取消（未安装、未留下半成品）".to_owned(),
            Self::Paused { downloaded } => format!(
                "已暂停：已下 {}（断点已保留，点「继续」接着下）",
                format_size(*downloaded)
            ),
        }
    }

    /// 这个失败**要不要把 `.part` 留下来当断点**（T-FIX-106 判据 6 的唯一口径）。
    #[must_use]
    pub fn keeps_part(&self) -> bool {
        match self {
            Self::Paused { .. } | Self::Download(_) | Self::Io(_) => true,
            Self::Cancelled
            | Self::SizeMismatch { .. }
            | Self::ChecksumMismatch { .. }
            | Self::BadArchive(_)
            | Self::DownloadTooLarge { .. }
            | Self::InsecureUrl(_)
            | Self::BuiltInNotDeletable
            | Self::NotFound(_) => false,
        }
    }
}

/// 下载地址的 scheme 白名单（T-FIX-24 / P1-7）：只接受 `https://`。
fn is_https_url(url: &str) -> bool {
    let lowered = url.to_ascii_lowercase();
    let Some(rest) = lowered.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@')
}

/// 流式字节累计 + 上限检查（T-FIX-24 / P1-7 的唯一口径）。
fn accumulate_within_limit(current: u64, chunk: u64, limit: u64) -> Option<u64> {
    let next = current.saturating_add(chunk);
    (next <= limit).then_some(next)
}

/// 下载进度的最小刷新间隔（毫秒）：单包与批量两腿共用（#24.2）。
pub const PROGRESS_EMIT_INTERVAL_MS: u64 = 200;

/// 进度是否该发一行（#24.2 的唯一节流口径，单包 / 批量两腿共用）。
#[must_use]
pub fn should_emit_progress(percent: i32, last_percent: i32, elapsed_ms: u128) -> bool {
    percent != last_percent || elapsed_ms >= u128::from(PROGRESS_EMIT_INTERVAL_MS)
}

/// 目录名 / 包 id 的合法形态：单段、非空、不以 `.` 开头、无路径分隔符。
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

/// 扫描时读不到的一条路径与原因（结构化回执；路径保留原样，供界面/日志点名）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanIssue {
    /// 读失败的具体路径（目录或文件）。
    pub path: PathBuf,
    /// 操作系统给出的错误文本。
    pub reason: String,
}

/// 一次目录字节统计的结果：可读部分的和 + 读不到的条目清单。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirSizeReport {
    /// 可读文件字节之和；有 `errors` 时这只是**下界**，不是真实总量。
    pub size_bytes: u64,
    /// 读不到的路径与原因；空 ⇒ 统计完整。
    pub errors: Vec<ScanIssue>,
}

/// 递归求和一个目录的字节数，并把每个读失败的条目记进 `errors`。
#[must_use]
pub fn dir_size_report(root: &Path) -> DirSizeReport {
    let mut report = DirSizeReport::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                report.errors.push(ScanIssue {
                    path: dir,
                    reason: error.to_string(),
                });
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    report.errors.push(ScanIssue {
                        path: dir.clone(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    report.errors.push(ScanIssue {
                        path: entry.path(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                match entry.metadata() {
                    Ok(meta) => report.size_bytes = report.size_bytes.saturating_add(meta.len()),
                    Err(error) => report.errors.push(ScanIssue {
                        path: entry.path(),
                        reason: error.to_string(),
                    }),
                }
            }
        }
    }
    report
}

/// 读包标记里的显示名（标记缺失 / 坏 ⇒ `None`，调用方按目录名显示）。
fn marker_name(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join(PACK_MARKER_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = value.get("name")?.as_str()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// 扫描已安装列表：**内置逐件一条**（`builtin_root` 下每个非隐藏子目录 = 一件）
#[must_use]
pub fn scan_installed(roots: &SoundRoots) -> Vec<InstalledLibrary> {
    scan_installed_cancellable(roots, |_progress| {}, || false).expect("永不取消的扫描必须完成")
}

/// ⭐ `T-FIX-626`：一次已安装扫描的**按库进度**（`done` 已处理、`total` 总数、
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstalledScanProgress<'a> {
    /// 已经处理完的库数（正在处理的这一件还没计入）。
    pub done: usize,
    /// 本次要处理的库总数（内置逐件 ＋ 库根子目录）。
    pub total: usize,
    /// 正在处理的库目录名。
    pub current: &'a str,
}

/// ⭐ `T-FIX-626`：跨线程搬运用的一份进度（`current` 拥有 `String`，⛔ 不借栈）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledScanProgressOwned {
    /// 已经处理完的库数。
    pub done: usize,
    /// 本次要处理的库总数。
    pub total: usize,
    /// 正在处理的库目录名。
    pub current: String,
}

impl InstalledScanProgressOwned {
    /// 借用形态（渲染文案时用）。
    #[must_use]
    pub fn borrowed(&self) -> InstalledScanProgress<'_> {
        InstalledScanProgress {
            done: self.done,
            total: self.total,
            current: &self.current,
        }
    }
}

/// ⭐ `T-FIX-626`：**可取消**的已安装扫描 —— 每件库处理前查一次 `cancelled()`，
pub fn scan_installed_cancellable(
    roots: &SoundRoots,
    mut on_progress: impl FnMut(InstalledScanProgress<'_>),
    mut cancelled: impl FnMut() -> bool,
) -> Option<Vec<InstalledLibrary>> {
    let mut out = Vec::new();
    let mut builtin_dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&roots.builtin_root) {
        for entry in entries.flatten() {
            let kind = ok_or_continue!(entry.file_type());
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            builtin_dirs.push((name, entry.path()));
        }
    }
    builtin_dirs.sort();
    let mut user_dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&roots.library_root) {
        for entry in entries.flatten() {
            let kind = ok_or_continue!(entry.file_type());
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            user_dirs.push((name, entry.path()));
        }
    }
    user_dirs.sort();
    let total = builtin_dirs.len() + user_dirs.len();
    let mut done = 0usize;
    for (dir_name, path) in builtin_dirs {
        if cancelled() {
            return None;
        }
        on_progress(InstalledScanProgress {
            done,
            total,
            current: &dir_name,
        });
        let (has_audio, size) = scan_dir_audio_and_size(&path, &mut cancelled)?;
        if !has_audio {
            done += 1;
            continue;
        }
        out.push(InstalledLibrary {
            id: format!("{BUILTIN_ID_PREFIX}{dir_name}"),
            name: marker_name(&path).unwrap_or_else(|| dir_name.clone()),
            size_bytes: size.size_bytes,
            scan_errors: size.errors,
            location: path,
            deletable: false,
        });
        done += 1;
    }
    for (dir_name, path) in user_dirs {
        if cancelled() {
            return None;
        }
        on_progress(InstalledScanProgress {
            done,
            total,
            current: &dir_name,
        });
        let (has_audio, size) = scan_dir_audio_and_size(&path, &mut cancelled)?;
        if !has_audio {
            done += 1;
            continue;
        }
        out.push(InstalledLibrary {
            id: format!("{USER_ID_PREFIX}{dir_name}"),
            name: marker_name(&path).unwrap_or_else(|| dir_name.clone()),
            size_bytes: size.size_bytes,
            scan_errors: size.errors,
            location: path,
            deletable: true,
        });
        done += 1;
    }
    debug_assert_eq!(done, total);
    Some(out)
}

fn is_audio_sample_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("wav")
                || ext.eq_ignore_ascii_case("flac")
                || ext.eq_ignore_ascii_case("ogg")
                || ext.eq_ignore_ascii_case("aif")
                || ext.eq_ignore_ascii_case("aiff")
                || ext.eq_ignore_ascii_case("mp3")
                || ext.eq_ignore_ascii_case("opus")
                || ext.eq_ignore_ascii_case("caf")
        })
}

/// Single-pass directory walk that checks for playable audio samples while accumulating size and scan errors.
fn scan_dir_audio_and_size(
    root: &Path,
    cancelled: &mut impl FnMut() -> bool,
) -> Option<(bool, DirSizeReport)> {
    const MAX_AUDIO_PROBE_ENTRIES: usize = 4096;
    let mut report = DirSizeReport::default();
    let mut has_audio = false;
    let mut visited = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancelled() {
            return None;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                report.errors.push(ScanIssue {
                    path: dir,
                    reason: error.to_string(),
                });
                continue;
            }
        };
        for entry in entries {
            visited += 1;
            if visited.is_multiple_of(64) && cancelled() {
                return None;
            }
            if visited > MAX_AUDIO_PROBE_ENTRIES {
                has_audio = true;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    report.errors.push(ScanIssue {
                        path: dir.clone(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    report.errors.push(ScanIssue {
                        path: entry.path(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                if !has_audio && is_audio_sample_ext(&entry.path()) {
                    has_audio = true;
                }
                match entry.metadata() {
                    Ok(meta) => report.size_bytes = report.size_bytes.saturating_add(meta.len()),
                    Err(error) => report.errors.push(ScanIssue {
                        path: entry.path(),
                        reason: error.to_string(),
                    }),
                }
            }
        }
    }
    Some((has_audio, report))
}

/// 解析目录 JSON（判据与生产共用同一条路径）。
pub fn parse_catalog(text: &str) -> Result<Catalog, CatalogError> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|err| CatalogError::Malformed(crate::trf!("JSON 无法解析（{}）", err)))?;
    let root = value
        .as_object()
        .ok_or_else(|| CatalogError::Malformed(crate::tr!("根不是 JSON 对象")))?;
    let version = match root.get("version") {
        None => return Err(CatalogError::Malformed(crate::tr!("缺少字段 version"))),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| CatalogError::Malformed(crate::tr!("字段 version 不是整数")))?,
    };
    if version != CATALOG_FORMAT_VERSION {
        return Err(CatalogError::UnsupportedVersion(version));
    }
    let packs_value = match root.get("packs") {
        None => return Err(CatalogError::Malformed(crate::tr!("缺少字段 packs"))),
        Some(v) => v
            .as_array()
            .ok_or_else(|| CatalogError::Malformed(crate::tr!("字段 packs 不是数组")))?,
    };
    let mut packs = Vec::with_capacity(packs_value.len());
    for (index, item) in packs_value.iter().enumerate() {
        packs.push(parse_pack(index, item)?);
    }
    Ok(Catalog { packs })
}

/// 解析一个包条目；缺字段 / 类型不对 / id 不合法 / sha256 形态不对，
fn parse_pack(index: usize, item: &serde_json::Value) -> Result<CatalogPack, CatalogError> {
    let obj = item
        .as_object()
        .ok_or_else(|| CatalogError::Malformed(crate::trf!("packs[{}] 不是 JSON 对象", index)))?;
    let string_field = |field: &str| -> Result<String, CatalogError> {
        match obj.get(field) {
            None => Err(CatalogError::Malformed(format!(
                "packs[{index}] 缺少字段 {field}"
            ))),
            Some(v) => v.as_str().map(str::to_owned).ok_or_else(|| {
                CatalogError::Malformed(crate::trf!("packs[{}] 的字段 {} 不是字符串", index, field))
            }),
        }
    };
    let id = string_field("id")?;
    if !is_plain_name(&id) {
        return Err(CatalogError::Malformed(format!(
            "packs[{index}] 的 id 不是合法目录名：{id}"
        )));
    }
    let sha256 = string_field("sha256")?;
    if sha256.len() != 64 || !sha256.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(CatalogError::Malformed(format!(
            "packs[{index}] 的 sha256 不是 64 位十六进制"
        )));
    }
    let file_count = match obj.get("fileCount") {
        None => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            CatalogError::Malformed(crate::trf!(
                "packs[{}] 的字段 fileCount 不是非负整数",
                index
            ))
        })?),
    };
    let size_bytes = match obj.get("sizeBytes") {
        None => {
            return Err(CatalogError::Malformed(format!(
                "packs[{index}] 缺少字段 sizeBytes"
            )));
        }
        Some(v) => v.as_u64().ok_or_else(|| {
            CatalogError::Malformed(crate::trf!(
                "packs[{}] 的字段 sizeBytes 不是非负整数",
                index
            ))
        })?,
    };
    Ok(CatalogPack {
        id,
        name: string_field("name")?,
        description: string_field("description")?,
        version: string_field("version")?,
        size_bytes,
        file_count,
        sha256,
        url: string_field("url")?,
    })
}

/// 带超时的 HTTP 客户端（`global` 是整次操作的墙钟上限；下载大包时
fn http_agent(global: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(DOWNLOAD_READ_TIMEOUT_SECS)))
        .timeout_global(global)
        .max_redirects(5)
        .build()
        .into()
}

/// 拉取并解析目录。环境钩子见模块头：文件钩子优先，其次地址覆盖，
pub fn fetch_catalog() -> Result<Catalog, CatalogError> {
    if let Some(file) = std::env::var_os(CATALOG_FILE_ENV)
        && !file.is_empty()
    {
        let text = fs::read_to_string(&file).map_err(|err| {
            CatalogError::Unavailable(format!(
                "读本地目录文件失败（{}）：{err}",
                file.to_string_lossy()
            ))
        })?;
        verify_catalog_sha256_from_env(&text)?;
        return parse_catalog(&text);
    }
    let url = std::env::var(CATALOG_URL_ENV)
        .ok()
        .filter(|raw| !raw.trim().is_empty())
        .unwrap_or_else(|| CATALOG_URL.to_owned());
    if !is_https_url(&url) {
        return Err(CatalogError::Unavailable(format!(
            "目录地址不是 https：{url}"
        )));
    }
    let agent = http_agent(Some(Duration::from_secs(30)));
    // GitHub 代理加速（开关打开时才改写；非 GitHub 域名原样返回）。
    let accelerated = crate::github_proxy::accelerate_if_enabled(&url);
    let mut response = agent
        .get(&accelerated)
        .call()
        .map_err(|err| CatalogError::Unavailable(err.to_string()))?;
    let final_url = ureq::ResponseExt::get_uri(&response).to_string();
    if !is_https_url(&final_url) {
        return Err(CatalogError::Unavailable(format!(
            "目录重定向到了非 https 地址：{final_url}"
        )));
    }
    let mut text = String::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_CATALOG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|err| CatalogError::Unavailable(crate::trf!("读目录响应失败：{}", err)))?;
    if (text.len() as u64) > MAX_CATALOG_BYTES {
        return Err(CatalogError::Malformed(crate::tr!("目录文件过大")));
    }
    verify_catalog_sha256_from_env(&text)?;
    parse_catalog(&text)
}

/// 校验目录清单字节的 SHA-256 是否匹配预期 64 位十六进制指纹（忽略大小写与首尾空白）。
pub fn verify_catalog_sha256(text: &str, expected_hex: &str) -> Result<(), CatalogError> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CatalogError::Malformed(format!(
            "{CATALOG_SHA256_ENV} 不是合法的 64 位十六进制 SHA-256 指纹"
        )));
    }
    let actual: String = sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err(CatalogError::Malformed(format!(
            "目录清单 SHA-256 不匹配：期望 {expected}，实得 {actual}"
        )));
    }
    Ok(())
}

fn verify_catalog_sha256_from_env(text: &str) -> Result<(), CatalogError> {
    if let Ok(expected) = std::env::var(CATALOG_SHA256_ENV)
        && !expected.trim().is_empty()
    {
        verify_catalog_sha256(text, &expected)?;
    }
    Ok(())
}

/// 流式算一个文件的 SHA-256（十六进制小写）；每读 1 MiB 报一次进度。
fn sha256_file_with(
    path: &Path,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<String, SoundError> {
    let mut file =
        fs::File::open(path).map_err(|err| SoundError::Io(crate::trf!("打开 {} 失败：{}", err)))?;
    let total = file
        .metadata()
        .map_err(|err| SoundError::Io(crate::trf!("读 {} 大小失败：{}", err)))?
        .len();
    on_progress(InstallProgress::Hashing { done: 0, total });
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    let mut reported: u64 = 0;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| SoundError::Io(crate::trf!("读 {} 失败：{}", err)))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        done = done.saturating_add(read as u64);
        if done.saturating_sub(reported) >= 1024 * 1024 {
            reported = done;
            on_progress(InstallProgress::Hashing { done, total });
        }
    }
    if done != reported {
        on_progress(InstallProgress::Hashing { done, total });
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}

/// 把一个**已在本地**的归档装进库根：大小对账 → SHA-256 对账 →
pub fn install_pack_archive(
    pack: &CatalogPack,
    archive_path: &Path,
    roots: &SoundRoots,
) -> Result<InstalledLibrary, SoundError> {
    install_pack_archive_with(pack, archive_path, roots, &mut |_| {})
}

/// [`install_pack_archive`] 的可观察版本（T-FIX-2015989）：把摘要 / 解包 / 落位 / 对账
/// 每个阶段都报给调用方，界面不再停在最后一条「正在下载」。
pub fn install_pack_archive_with(
    pack: &CatalogPack,
    archive_path: &Path,
    roots: &SoundRoots,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstalledLibrary, SoundError> {
    if !is_plain_name(&pack.id) {
        return Err(SoundError::BadArchive(format!(
            "包 id 不是合法目录名：{}",
            pack.id
        )));
    }
    let actual_size = fs::metadata(archive_path)
        .map_err(|err| SoundError::Io(crate::trf!("读归档 {} 失败：{}", err)))?
        .len();
    if pack.size_bytes > 0 && actual_size != pack.size_bytes {
        return Err(SoundError::SizeMismatch {
            expected: pack.size_bytes,
            actual: actual_size,
        });
    }
    let actual_sha = sha256_file_with(archive_path, &mut *on_progress)?;
    if !pack.sha256.trim().is_empty() && !actual_sha.eq_ignore_ascii_case(&pack.sha256) {
        return Err(SoundError::ChecksumMismatch {
            expected: pack.sha256.clone(),
            actual: actual_sha,
        });
    }
    if pack.sha256.trim().is_empty() {
        crate::etr!(
            "yeban-app: 安装 {}：该包没有上游 SHA-256（{}），已跳过摘要校验，仅做结构校验",
            pack.id,
            pack.url
        );
    }
    fs::create_dir_all(&roots.library_root).map_err(|err| {
        SoundError::Io(format!(
            "建音源目录 {} 失败：{err}",
            roots.library_root.display()
        ))
    })?;
    let staging_root = roots.library_root.join(STAGING_DIR_NAME);
    let staging = staging_root.join(format!("extract-{}", pack.id));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging)
        .map_err(|err| SoundError::Io(crate::trf!("建临时区 {} 失败：{}", err)))?;
    let outcome = extract_and_place(pack, archive_path, &staging, roots, &mut *on_progress);
    if outcome.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    outcome
}

/// [`install_pack_archive`] 的解包 + 落位段（失败时临时区由调用方清）。
/// 检查文件头 8 字节是否为只读分块采样包（`YBPAK001`）。
fn is_sample_pak_file(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).is_ok() && magic == yeban_model::sample_pak::SAMPLE_PAK_MAGIC
}

fn extract_and_place(
    pack: &CatalogPack,
    archive_path: &Path,
    staging: &Path,
    roots: &SoundRoots,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstalledLibrary, SoundError> {
    if is_sample_pak_file(archive_path) {
        let pak_file = fs::File::open(archive_path)
            .map_err(|err| SoundError::Io(crate::trf!("打开归档失败：{}", err)))?;
        let mut reader = yeban_model::sample_pak::SamplePakReader::open(pak_file)
            .map_err(|err| SoundError::BadArchive(format!("invalid .ybpak archive: {err}")))?;
        let chunks_total = reader.index().chunks.len();
        on_progress(InstallProgress::Extracting {
            entries_done: 0,
            entries_total: chunks_total.max(1),
        });
        for chunk_idx in 0..chunks_total {
            reader.verify_chunk(chunk_idx).map_err(|err| {
                SoundError::BadArchive(format!("ybpak chunk verification failed: {err}"))
            })?;
            on_progress(InstallProgress::Extracting {
                entries_done: chunk_idx + 1,
                entries_total: chunks_total.max(1),
            });
        }
        let pak_dest = staging.join(format!("{}.ybpak", pack.id));
        fs::copy(archive_path, &pak_dest)
            .map_err(|err| SoundError::Io(format!("copy ybpak to staging failed: {err}")))?;
        let idx = reader.index();
        let marker = serde_json::json!({
            "id": pack.id,
            "name": pack.name,
            "version": pack.version,
            "sha256": pack.sha256,
            "format": "ybpak",
            "category": idx.category,
            "uniqueBlobs": idx.unique_blobs,
            "entries": idx.entries.len(),
            "chunks": idx.chunks.len(),
        });
        fs::write(staging.join(PACK_MARKER_FILE), marker.to_string())
            .map_err(|err| SoundError::Io(crate::trf!("写包标记失败：{}", err)))?;
        let dest = roots.library_root.join(&pack.id);
        let staging_root = staging.parent().unwrap_or(&roots.library_root);
        let backup = staging_root.join(format!("{}.backup-{}", pack.id, STAGING_DIR_NAME));
        if backup.exists() {
            fs::remove_dir_all(&backup)
                .map_err(|err| SoundError::Io(crate::trf!("清理旧备份 {} 失败：{}", err)))?;
        }
        let had_old = dest.exists();
        if had_old {
            fs::rename(&dest, &backup)
                .map_err(|err| SoundError::Io(crate::trf!("备份旧目录 {} 失败：{}", err)))?;
        }
        if let Err(err) = fs::rename(staging, &dest) {
            if had_old {
                let _ = fs::rename(&backup, &dest);
            }
            return Err(SoundError::Io(format!(
                "install ybpak {} failed (rolled back): {err}",
                dest.display()
            )));
        }
        if had_old && fs::remove_dir_all(&backup).is_err() {
            crate::etr!(
                "yeban-app: 安装 {}：旧备份 {} 清理失败，将在下次安装时重试",
                pack.id,
                backup.display()
            );
        }
        let size = dir_size_report(&dest);
        return Ok(InstalledLibrary {
            id: format!("{USER_ID_PREFIX}{}", pack.id),
            name: pack.name.clone(),
            size_bytes: size.size_bytes,
            scan_errors: size.errors,
            location: dest,
            deletable: true,
        });
    }
    let file = fs::File::open(archive_path)
        .map_err(|err| SoundError::Io(crate::trf!("打开归档失败：{}", err)))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| SoundError::BadArchive(crate::trf!("打不开 zip 归档：{}", err)))?;
    let entries_total = archive.len();
    let mut unpacked: u64 = 0;
    on_progress(InstallProgress::Extracting {
        entries_done: 0,
        entries_total,
    });
    for index in 0..entries_total {
        let mut entry = archive.by_index(index).map_err(|err| {
            SoundError::BadArchive(crate::trf!("读归档条目 {} 失败：{}", index, err))
        })?;
        let relative = some_or_return!(
            entry.enclosed_name(),
            Err(SoundError::BadArchive(format!(
                "归档含不安全路径：{}",
                String::from_utf8_lossy(entry.name_raw())
            )))
        );
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(SoundError::BadArchive(format!(
                "归档含符号链接条目：{}",
                String::from_utf8_lossy(entry.name_raw())
            )));
        }
        let dest = staging.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&dest)
                .map_err(|err| SoundError::Io(crate::trf!("建目录 {} 失败：{}", err)))?;
            on_progress(InstallProgress::Extracting {
                entries_done: index + 1,
                entries_total,
            });
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| SoundError::Io(crate::trf!("建目录 {} 失败：{}", err)))?;
        }
        let mut out = fs::File::create(&dest)
            .map_err(|err| SoundError::Io(crate::trf!("写 {} 失败：{}", err)))?;
        let mut chunk = [0u8; 64 * 1024];
        loop {
            let read = entry
                .read(&mut chunk)
                .map_err(|err| SoundError::Io(crate::trf!("解包 {} 失败：{}", err)))?;
            if read == 0 {
                break;
            }
            let next = some_or_return!(
                accumulate_within_limit(unpacked, read as u64, MAX_UNPACKED_BYTES),
                Err(SoundError::BadArchive(format!(
                    "解包总量超过上限 {} 字节",
                    MAX_UNPACKED_BYTES
                )))
            );
            unpacked = next;
            out.write_all(&chunk[..read])
                .map_err(|err| SoundError::Io(crate::trf!("写 {} 失败：{}", err)))?;
        }
        on_progress(InstallProgress::Extracting {
            entries_done: index + 1,
            entries_total,
        });
    }
    let marker = serde_json::json!({
        "id": pack.id,
        "name": pack.name,
        "version": pack.version,
        "sha256": pack.sha256,
    });
    fs::write(staging.join(PACK_MARKER_FILE), marker.to_string())
        .map_err(|err| SoundError::Io(crate::trf!("写包标记失败：{}", err)))?;
    let dest = roots.library_root.join(&pack.id);
    let staging_root = staging.parent().unwrap_or(&roots.library_root);
    let backup = staging_root.join(format!("{}.backup-{}", pack.id, STAGING_DIR_NAME));
    if backup.exists() {
        fs::remove_dir_all(&backup)
            .map_err(|err| SoundError::Io(crate::trf!("清理旧备份 {} 失败：{}", err)))?;
    }
    let had_old = dest.exists();
    if had_old {
        fs::rename(&dest, &backup)
            .map_err(|err| SoundError::Io(crate::trf!("备份旧目录 {} 失败：{}", err)))?;
    }
    if let Err(err) = fs::rename(staging, &dest) {
        if had_old {
            let _ = fs::rename(&backup, &dest);
        }
        return Err(SoundError::Io(format!(
            "安装落位 {} 失败（旧目录已回滚）：{err}",
            dest.display()
        )));
    }
    if had_old && fs::remove_dir_all(&backup).is_err() {
        crate::etr!(
            "yeban-app: 安装 {}：旧备份 {} 清理失败，将在下次安装时重试",
            pack.id,
            backup.display()
        );
    }
    let size = dir_size_report(&dest);
    Ok(InstalledLibrary {
        id: format!("{USER_ID_PREFIX}{}", pack.id),
        name: pack.name.clone(),
        size_bytes: size.size_bytes,
        scan_errors: size.errors,
        location: dest,
        deletable: true,
    })
}

/// 下载控制信号（下载线程每 64 KiB 块读一次，无锁）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadSignal {
    /// 继续（默认）。
    #[default]
    Continue,
    /// 暂停：停手但**保留** `.part`，已下字节就是断点。
    Pause,
    /// 取消：停手并**删除** `.part`。
    Cancel,
}

impl DownloadSignal {
    fn as_u8(self) -> u8 {
        match self {
            Self::Continue => 0,
            Self::Pause => 1,
            Self::Cancel => 2,
        }
    }

    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Pause,
            2 => Self::Cancel,
            _ => Self::Continue,
        }
    }
}

/// 跨线程的下载控制句柄：界面写、下载线程读。
#[derive(Clone, Debug, Default)]
pub struct DownloadControl {
    flag: std::sync::Arc<std::sync::atomic::AtomicU8>,
}

impl DownloadControl {
    /// 新建一个「继续」态的控制句柄。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前信号。
    #[must_use]
    pub fn signal(&self) -> DownloadSignal {
        DownloadSignal::from_u8(self.flag.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// 写一个信号（界面侧）。
    pub fn request(&self, signal: DownloadSignal) {
        self.flag
            .store(signal.as_u8(), std::sync::atomic::Ordering::Relaxed);
    }

    /// 请求暂停（保留断点）。
    pub fn pause(&self) {
        self.request(DownloadSignal::Pause);
    }

    /// 清掉暂停 / 取消，回到继续态。
    pub fn resume(&self) {
        self.request(DownloadSignal::Continue);
    }

    /// 请求取消（删除断点）。
    pub fn cancel(&self) {
        self.request(DownloadSignal::Cancel);
    }

    /// 是否处于暂停态。
    #[must_use]
    pub fn is_paused(&self) -> bool {
        matches!(self.signal(), DownloadSignal::Pause)
    }

    /// 是否处于取消态。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        matches!(self.signal(), DownloadSignal::Cancel)
    }
}

/// 一次下载过程中**必须让人看见**的事实（⛔ 不许静默）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DownloadNotes {
    /// 续传时服务器没给 206 / 远端长度与登记不符 ⇒ 已丢弃旧字节、从零重下。
    pub restart_from_zero: Option<u64>,
    /// 服务器没给 `Content-Length`、目录也没登记 ⇒ 总量未知（读数写「总量未知」）。
    pub total_unknown: bool,
}

impl DownloadNotes {
    /// 界面状态行用的一句话；没有任何异常时是空串。
    #[must_use]
    pub fn message(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(2);
        if let Some(dropped) = self.restart_from_zero {
            parts.push(format!(
                "服务器不支持断点续传（或远端已变），已丢弃旧的 {} 从头重下",
                format_size(dropped)
            ));
        }
        if self.total_unknown {
            parts.push("服务器与目录都没给总量，只能显示已下字节".to_owned());
        }
        parts.join("；")
    }
}

/// 下载完成后的本地安装阶段（T-FIX-2015989）。
///
/// 2 GiB 级音源在解包 / 落位 / 对账上可能花几分钟；这些阶段过去一条事件都不发，
/// 界面只能停在最后一条「正在下载」。这里把每个阶段都报给界面，⛔ 不允许静默。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallProgress {
    /// 在校验归档摘要（`done` / `total` 为归档字节）。
    Hashing {
        /// 已读字节。
        done: u64,
        /// 归档总字节（0 ＝ 未知）。
        total: u64,
    },
    /// 正在解包（`entries_done` / `entries_total` 为 zip 条目数）。
    Extracting {
        /// 已解包条目数。
        entries_done: usize,
        /// 归档总条目数。
        entries_total: usize,
    },
    /// 正在把解包结果落位（`entries_done` / `entries_total` 为顶层条目数）。
    Finalizing {
        /// 已落位条目数。
        entries_done: usize,
        /// 待落位条目总数。
        entries_total: usize,
    },
    /// 正在核对安装结果（`files_done` / `files_total`，0 表示未知总数）。
    Verifying {
        /// 已核对文件数（不含包标记文件）。
        files_done: u64,
        /// 登记的文件总数（0 ＝ 未知）。
        files_total: u64,
    },
}

impl InstallProgress {
    /// 阶段种类（界面只在换阶段或每 250 ms 刷一条，避免把事件队列刷爆）。
    #[must_use]
    pub fn kind(self) -> u8 {
        match self {
            Self::Hashing { .. } => 0,
            Self::Extracting { .. } => 1,
            Self::Finalizing { .. } => 2,
            Self::Verifying { .. } => 3,
        }
    }
}

/// 暂存区根（`<library>/.incoming`）：`.part` / `.zip` 的唯一落点。
#[must_use]
pub fn staging_root(roots: &SoundRoots) -> std::path::PathBuf {
    roots.library_root.join(STAGING_DIR_NAME)
}

/// 某包在暂存区里的 `.part` 路径（唯一拼法，⛔ 不许调用方自己拼）。
#[must_use]
pub fn staged_part_path(roots: &SoundRoots, pack_id: &str) -> std::path::PathBuf {
    staging_root(roots).join(format!("{pack_id}.zip.part"))
}

/// 某包断点已下的字节数（没有 `.part` 或读不到 ⇒ 0）。
#[must_use]
pub fn staged_part_len(roots: &SoundRoots, pack_id: &str) -> u64 {
    fs::metadata(staged_part_path(roots, pack_id))
        .map(|meta| meta.len())
        .unwrap_or(0)
}

/// 一次性扫描暂存区里所有 `.zip.part` 的已下字节数（无暂存目录时仅 1 次 syscall 直接返回空表），
/// 避免在搜索过滤和下载进度刷新时对目录下每个包逐一 `fs::metadata`。
type StagedLensCacheEntry = (
    std::path::PathBuf,
    std::time::Instant,
    std::collections::HashMap<String, u64>,
);

static STAGED_PART_LENS_CACHE: std::sync::Mutex<Option<StagedLensCacheEntry>> =
    std::sync::Mutex::new(None);

const STAGED_PART_LENS_TTL: std::time::Duration = std::time::Duration::from_secs(2);

/// 主动失效暂存区断点大小缓存（丢弃断点或下载结束时调用）。
pub fn invalidate_staged_part_lens_cache() {
    if let Ok(mut guard) = STAGED_PART_LENS_CACHE.lock() {
        *guard = None;
    }
}

/// 统计暂存区里所有 `.zip.part` 断点的字节长度（带 2 秒 TTL 内存缓存）。
#[must_use]
pub fn staged_part_lens(roots: &SoundRoots) -> std::collections::HashMap<String, u64> {
    let dir = staging_root(roots);
    if let Ok(guard) = STAGED_PART_LENS_CACHE.lock()
        && let Some((cached_dir, cached_at, cached_map)) = guard.as_ref()
        && *cached_dir == dir
        && cached_at.elapsed() < STAGED_PART_LENS_TTL
    {
        return cached_map.clone();
    }
    let mut out = std::collections::HashMap::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(pack_id) = name_str.strip_suffix(".zip.part") else {
                continue;
            };
            let len = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            if len > 0 {
                out.insert(pack_id.to_owned(), len);
            }
        }
    }
    if let Ok(mut guard) = STAGED_PART_LENS_CACHE.lock() {
        *guard = Some((dir, std::time::Instant::now(), out.clone()));
    }
    out
}

/// 丢掉某包在暂存区里的半成品（`.part` ＋ 改名后的 `.zip`）。
pub fn discard_staging(roots: &SoundRoots, pack_id: &str) -> u64 {
    let part = staged_part_path(roots, pack_id);
    let dropped = fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
    let _ = fs::remove_file(&part);
    invalidate_staged_part_lens_cache();
    let _ = fs::remove_file(staging_root(roots).join(format!("{pack_id}.zip")));
    dropped
}

/// 续传时该发的 `Range` 头；`resume_from == 0` 时不发（`None`）。
#[must_use]
pub fn range_header(resume_from: u64) -> Option<String> {
    (resume_from > 0).then(|| format!("bytes={resume_from}-"))
}

/// 从头下但**想拿总量**时发的 `Range` 头（T-FIX-2015989）：`bytes=0-` 等价于全量，
/// 支持 Range 的服务器会回 206 + `Content-Range: bytes 0-…/总量`，界面就能算百分比 / ETA。
#[must_use]
pub fn range_header_want_total(resume_from: u64, want_total: bool) -> Option<String> {
    if resume_from == 0 && want_total {
        Some("bytes=0-".to_owned())
    } else {
        range_header(resume_from)
    }
}

/// 解析 `Content-Range: bytes 100-999/1000` 的**起点**。
#[must_use]
pub fn parse_content_range_start(value: Option<&str>) -> Option<u64> {
    let rest = value?.trim().strip_prefix("bytes")?.trim_start();
    let range = rest.split('/').next()?;
    let start = range.split('-').next()?;
    start.trim().parse::<u64>().ok()
}

/// 解析 `Content-Range: bytes 100-999/1000` 的**总量**（`*` ⇒ `None`）。
#[must_use]
pub fn parse_content_range_total(value: Option<&str>) -> Option<u64> {
    let rest = value?.trim().strip_prefix("bytes")?.trim_start();
    let total = rest.split('/').nth(1)?;
    let total = total.trim();
    if total == "*" {
        return None;
    }
    total.parse::<u64>().ok()
}

/// 一次续传尝试的判定结果（判据 5 的**唯一**决策表，纯函数好钉）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResumePlan {
    /// 从文件里的哪个字节开始写（0 ＝ 从零重下）。
    pub start_at: u64,
    /// 要不要把旧字节丢掉（非 0 时界面必须响亮说明）。
    pub restart_from_zero: bool,
    /// 响应侧给的总量（`None` ＝ 服务器也没说）。
    pub total: Option<u64>,
}

/// 续传决策（HTTP 状态 ＋ `Content-Range` ＋ 登记长度 ⇒ 怎么下）。
#[must_use]
pub fn resume_plan(
    resume_from: u64,
    status: u16,
    content_range: Option<&str>,
    registry_size: u64,
) -> ResumePlan {
    if resume_from == 0 {
        return ResumePlan {
            start_at: 0,
            restart_from_zero: false,
            total: (status == 206)
                .then(|| parse_content_range_total(content_range))
                .flatten(),
        };
    }
    if status != 206 {
        return ResumePlan {
            start_at: 0,
            restart_from_zero: true,
            total: None,
        };
    }
    let start = parse_content_range_start(content_range);
    let total = parse_content_range_total(content_range);
    if start != Some(resume_from) {
        return ResumePlan {
            start_at: 0,
            restart_from_zero: true,
            total,
        };
    }
    if registry_size > 0 && total.is_some_and(|total| total != registry_size) {
        return ResumePlan {
            start_at: 0,
            restart_from_zero: true,
            total,
        };
    }
    ResumePlan {
        start_at: resume_from,
        restart_from_zero: false,
        total,
    }
}

/// 目录行的大小口径（判据 3）。
#[must_use]
pub fn format_pack_size(size_bytes: u64, size_is_unpacked_total: bool) -> String {
    if size_bytes == 0 {
        return crate::tr!("大小未知");
    }
    if size_is_unpacked_total {
        crate::trf!("解压后约 {}", format_size(size_bytes))
    } else {
        format_size(size_bytes)
    }
}

/// 一个包的下载行状态种类（判据 4）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundRowKind {
    /// 正在下这一件。
    Downloading,
    /// 暂停在这一件上（断点已留）。
    Paused,
    /// 没有在跑，但暂存区里有断点 ⇒ 可续传。
    Resumable,
}

/// 行状态投影结果（界面直接照抄，⛔ 不在 slint 里算）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundRowState {
    /// 状态种类。
    pub kind: SoundRowKind,
    /// 行内徽标文字（`下载中 42%` / `已暂停 · 已下 12.1 / 67.1 MiB` / `可续传 · 已下 12.1 MiB`）。
    pub label: String,
    /// 行进度条百分比；`-1` ＝ 未知（⛔ 不拿 0 冒充）。
    pub percent: i32,
}

/// 一件包的行状态投影（判据 4 的**唯一**口径）。
#[must_use]
pub fn project_row_state(
    pack_id: &str,
    active_pack_id: &str,
    paused: bool,
    percent: i32,
    downloaded: u64,
    total: Option<u64>,
    staged_part_len: u64,
) -> Option<SoundRowState> {
    if !active_pack_id.is_empty() && pack_id == active_pack_id {
        if paused {
            return Some(SoundRowState {
                kind: SoundRowKind::Paused,
                label: format!("已暂停 · {}", done_of(downloaded, total)),
                percent,
            });
        }
        let label = if percent >= 0 {
            format!("下载中 {percent}%")
        } else {
            "下载中".to_owned()
        };
        return Some(SoundRowState {
            kind: SoundRowKind::Downloading,
            label,
            percent,
        });
    }
    if staged_part_len > 0 {
        return Some(SoundRowState {
            kind: SoundRowKind::Resumable,
            label: format!("可续传 · 已下 {}", format_size(staged_part_len)),
            percent: download_percent(staged_part_len, total),
        });
    }
    None
}

/// 「已下 X / Y」；总量未知时如实写「总量未知」（判据 B）。
#[must_use]
pub fn done_of(downloaded: u64, total: Option<u64>) -> String {
    match total {
        Some(total) if total > 0 => {
            format!("已下 {} / {}", format_size(downloaded), format_size(total))
        }
        _ => format!("已下 {} / 总量未知", format_size(downloaded)),
    }
}

/// 剩余时间读数（总量与速率都已知、且还没下完时才有；`None` = 不显示）。
///
/// 口径：剩余字节 / 最近速率（整数秒，向下取整）；不足 1 分钟写「剩余约 N 秒」，
/// 1 分钟以上写「剩余约 M 分 S 秒」，1 小时以上写「剩余约 H 小时 M 分」。
/// 速率是两次进度回调之间的滑动采样，抖动时 ETA 只作参考，不承诺精确。
#[must_use]
pub fn format_eta_remaining(done: u64, total: u64, bytes_per_sec: u64) -> Option<String> {
    if total == 0 || bytes_per_sec == 0 || done >= total {
        return None;
    }
    let secs = (total - done) / bytes_per_sec;
    Some(if secs < 60 {
        crate::trf!("剩余约 {} 秒", secs)
    } else if secs < 3600 {
        crate::trf!("剩余约 {} 分 {} 秒", secs / 60, secs % 60)
    } else {
        crate::trf!("剩余约 {} 小时 {} 分", secs / 3600, (secs % 3600) / 60)
    })
}

/// 一次下载的完整读数（判据 2 的**唯一**口径）。总量与速率都已知时末尾追加
/// 剩余时间（[`format_eta_remaining`]）；总量未知时不编造 ETA。
#[must_use]
pub fn format_pack_download_readout(
    index: Option<(usize, usize)>,
    name: &str,
    finished: Option<usize>,
    percent: i32,
    done: u64,
    total: Option<u64>,
    bytes_per_sec: Option<u64>,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(7);
    if let Some((current, count)) = index {
        parts.push(format!("第 {current} / {count} 个"));
    }
    if !name.trim().is_empty() {
        parts.push(name.trim().to_owned());
    }
    if let Some(finished) = finished {
        parts.push(format!("已完成 {finished} 件"));
    }
    let over_declared = total.is_some_and(|total| total > 0 && done > total);
    if percent >= 0 && !over_declared {
        parts.push(format!("{percent}%"));
    }
    match total {
        Some(total) if total > 0 && done > total => parts.push(format!(
            "已下 {} / 宣称 {}（超出 {}）",
            format_size(done),
            format_size(total),
            format_size(done - total)
        )),
        Some(total) if total > 0 => parts.push(done_of(done, Some(total))),
        _ => parts.push(done_of(done, None)),
    }
    if let Some(rate) = bytes_per_sec.filter(|rate| *rate > 0) {
        parts.push(format!("{}/s", format_size(rate)));
    }
    if let Some(total) = total.filter(|total| *total > 0)
        && let Some(rate) = bytes_per_sec.filter(|rate| *rate > 0)
        && let Some(eta) = format_eta_remaining(done, total, rate)
    {
        parts.push(eta);
    }
    parts.join(" · ")
}

/// 「全部下载」的待办集合（判据 1 的**唯一**口径）：**尊重当前过滤词**。
#[must_use]
pub fn filter_pending_packs<'a, F>(
    packs: &'a [CatalogPack],
    filter: &str,
    is_installed: F,
) -> Vec<&'a CatalogPack>
where
    F: Fn(&CatalogPack) -> bool,
{
    let needle = filter.trim().to_lowercase();
    packs
        .iter()
        .filter(|pack| {
            if !needle.is_empty()
                && !crate::bridge::contains_case_insensitive(&pack.id, &needle)
                && !crate::bridge::contains_case_insensitive(&pack.name, &needle)
                && !crate::bridge::contains_case_insensitive(&pack.version, &needle)
                && !crate::bridge::contains_case_insensitive(&pack.description, &needle)
            {
                return false;
            }
            !pack.is_manual_download()
                && pack.download_blocked_reason().is_none()
                && !is_installed(pack)
        })
        .collect()
}

/// 下载一个包并安装：字节先落临时区 `.part`，下完改名 `.zip`，再走
pub fn download_pack(
    pack: &CatalogPack,
    roots: &SoundRoots,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<InstalledLibrary, SoundError> {
    let control = DownloadControl::new();
    let mut notes = DownloadNotes::default();
    download_pack_controlled(pack, roots, &control, &mut notes, progress)
}

/// 可取消的 [`download_pack`]（`T-FIX-554`）：`cancel` 置位后传输在下一块前退出，
pub fn download_pack_cancellable(
    pack: &CatalogPack,
    roots: &SoundRoots,
    cancel: &crate::demo_download::CancelFlag,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<InstalledLibrary, SoundError> {
    let control = DownloadControl::new();
    let mut notes = DownloadNotes::default();
    download_pack_impl(
        pack,
        roots,
        &control,
        Some(cancel),
        &mut notes,
        progress,
        &mut |_| {},
    )
}

/// 支持暂停 / 取消 / 断点续传的 [`download_pack`]（`T-FIX-106`）。
pub fn download_pack_controlled(
    pack: &CatalogPack,
    roots: &SoundRoots,
    control: &DownloadControl,
    notes: &mut DownloadNotes,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<InstalledLibrary, SoundError> {
    download_pack_impl(pack, roots, control, None, notes, progress, &mut |_| {})
}

/// [`download_pack_controlled`] 的可观察版本（T-FIX-2015989）：下载完成后的摘要 /
/// 解包 / 落位 / 对账阶段也逐条报给界面，⛔ 不让 2 GiB 安装变成无声长停。
pub fn download_pack_controlled_with(
    pack: &CatalogPack,
    roots: &SoundRoots,
    control: &DownloadControl,
    notes: &mut DownloadNotes,
    progress: &mut dyn FnMut(u64, Option<u64>),
    install_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstalledLibrary, SoundError> {
    download_pack_impl(
        pack,
        roots,
        control,
        None,
        notes,
        progress,
        install_progress,
    )
}

fn download_pack_impl(
    pack: &CatalogPack,
    roots: &SoundRoots,
    control: &DownloadControl,
    cancel: Option<&crate::demo_download::CancelFlag>,
    notes: &mut DownloadNotes,
    progress: &mut dyn FnMut(u64, Option<u64>),
    install_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstalledLibrary, SoundError> {
    let staging = staging_root(roots);
    fs::create_dir_all(&staging)
        .map_err(|err| SoundError::Io(crate::trf!("建临时区失败：{}", err)))?;
    let part_path = staging.join(format!("{}.zip.part", pack.id));
    let zip_path = staging.join(format!("{}.zip", pack.id));
    let cancelled = || control.is_cancelled() || cancel.is_some_and(|flag| flag.is_cancelled());
    let outcome = if cancelled() {
        Err(SoundError::Cancelled)
    } else {
        download_to_file(pack, &part_path, control, cancel, notes, progress)
            .and_then(|()| {
                if cancelled() {
                    return Err(SoundError::Cancelled);
                }
                fs::rename(&part_path, &zip_path)
                    .map_err(|err| SoundError::Io(crate::trf!("下载落盘改名失败：{}", err)))
            })
            .and_then(|()| install_pack_archive_with(pack, &zip_path, roots, install_progress))
    };
    if !outcome.as_ref().is_err_and(SoundError::keeps_part) {
        let _ = fs::remove_file(&part_path);
    }
    let _ = fs::remove_file(&zip_path);
    outcome
}

/// 传输编码口径：`identity` / 缺省 = 直接就是归档字节；其它一律拒绝。
fn classify_content_encoding(value: Option<&str>) -> Result<(), String> {
    match value {
        None => Ok(()),
        Some(raw) if raw.trim().is_empty() => Ok(()),
        Some(raw) if raw.trim().eq_ignore_ascii_case("identity") => Ok(()),
        Some(raw) => Err(format!(
            "服务器以 Content-Encoding: {raw} 发送归档，但本构建未启用解压；\
             读到的不是归档本体，字节/摘要对账会错位，已在写盘前中止"
        )),
    }
}

/// 短超时的 HEAD 探测：服务器愿意给 `Content-Length` 时，界面开工前就知道总量。
///
/// 只用于「目录也没登记归档字节」的包（如 GitHub commit 归档）。HEAD 失败 / 不给长度
/// 都不是错误：随后的 GET 会再试 `Range: bytes=0-`，仍拿不到就如实显示「总量未知」。
fn probe_archive_size(url: &str) -> Option<u64> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(4)))
        .timeout_per_read(Some(Duration::from_secs(4)))
        .timeout_global(Some(Duration::from_secs(6)))
        .max_redirects(5)
        .build()
        .into();
    let accelerated = crate::github_proxy::accelerate_if_enabled(url);
    let response = agent.head(&accelerated).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let final_url = ureq::ResponseExt::get_uri(&response).to_string();
    if !is_https_url(&final_url) {
        return None;
    }
    response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|len| *len > 0)
}

/// [`download_pack`] 的传输段：流式写 `.part`，支持 `Range` 续传与暂停/取消。
fn download_to_file(
    pack: &CatalogPack,
    part_path: &Path,
    control: &DownloadControl,
    cancel: Option<&crate::demo_download::CancelFlag>,
    notes: &mut DownloadNotes,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), SoundError> {
    let is_cancelled = || control.is_cancelled() || cancel.is_some_and(|flag| flag.is_cancelled());
    if is_cancelled() {
        return Err(SoundError::Cancelled);
    }
    if !is_https_url(&pack.url) {
        return Err(SoundError::InsecureUrl(pack.url.clone()));
    }
    let resume_from = fs::metadata(part_path).map(|meta| meta.len()).unwrap_or(0);
    let agent = http_agent(None);
    let probe_total = if resume_from == 0 && pack.size_bytes == 0 {
        probe_archive_size(&pack.url)
    } else {
        None
    };
    let want_total = resume_from == 0 && pack.size_bytes == 0 && probe_total.is_none();
    let accelerated = crate::github_proxy::accelerate_if_enabled(&pack.url);
    let mut request = agent.get(&accelerated);
    if let Some(header) = range_header_want_total(resume_from, want_total) {
        request = request.header("Range", &header);
    }
    let mut response = request
        .call()
        .map_err(|err| SoundError::Download(err.to_string()))?;
    let final_url = ureq::ResponseExt::get_uri(&response).to_string();
    if !is_https_url(&final_url) {
        return Err(SoundError::InsecureUrl(final_url));
    }
    if let Some(encoding) = response
        .headers()
        .get("content-encoding")
        .and_then(|value| value.to_str().ok())
        && let Err(detail) = classify_content_encoding(Some(encoding))
    {
        return Err(SoundError::Download(detail));
    }
    let status = response.status().as_u16();
    let content_range = response
        .headers()
        .get("content-range")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let plan = resume_plan(
        resume_from,
        status,
        content_range.as_deref(),
        pack.size_bytes,
    );
    if plan.restart_from_zero {
        notes.restart_from_zero = Some(resume_from);
    }
    let response_total = plan
        .total
        .or_else(|| {
            response
                .body()
                .content_length()
                .map(|len| plan.start_at + len)
        })
        .or(probe_total);
    let total = response_total.or(if pack.size_bytes > 0 {
        Some(pack.size_bytes)
    } else {
        None
    });
    if total.is_none() {
        notes.total_unknown = true;
    }
    let mut reader = response.body_mut().as_reader();
    let mut out = if plan.start_at > 0 {
        fs::OpenOptions::new()
            .append(true)
            .open(part_path)
            .map_err(|err| SoundError::Io(crate::trf!("打开断点文件失败：{}", err)))?
    } else {
        fs::File::create(part_path)
            .map_err(|err| SoundError::Io(crate::trf!("建临时文件失败：{}", err)))?
    };
    let mut downloaded: u64 = plan.start_at;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if is_cancelled() {
            out.flush()
                .map_err(|err| SoundError::Io(crate::trf!("写临时文件失败：{}", err)))?;
            return Err(SoundError::Cancelled);
        }
        if control.is_paused() {
            out.flush()
                .map_err(|err| SoundError::Io(crate::trf!("写临时文件失败：{}", err)))?;
            return Err(SoundError::Paused { downloaded });
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|err| SoundError::Download(crate::trf!("读下载流失败：{}", err)))?;
        if read == 0 {
            break;
        }
        let next = some_or_return!(
            accumulate_within_limit(downloaded, read as u64, MAX_DOWNLOAD_BYTES),
            Err(SoundError::DownloadTooLarge {
                limit: MAX_DOWNLOAD_BYTES,
            })
        );
        downloaded = next;
        out.write_all(&buffer[..read])
            .map_err(|err| SoundError::Io(crate::trf!("写临时文件失败：{}", err)))?;
        progress(downloaded, total);
    }
    out.flush()
        .map_err(|err| SoundError::Io(crate::trf!("写临时文件失败：{}", err)))?;
    if let Some(declared) = response_total
        && declared > 0
        && downloaded != declared
    {
        return Err(SoundError::Download(format!(
            "下载不完整：收到 {downloaded} 字节 / 服务器宣称 {declared} 字节（断点已保留，可继续）"
        )));
    }
    Ok(())
}

/// 删除一个用户音源库（删后由接线层重扫）。内置 id 与非法 id 都在
pub fn delete_library(roots: &SoundRoots, id: &str) -> Result<(), SoundError> {
    if id.starts_with(BUILTIN_ID_PREFIX) {
        return Err(SoundError::BuiltInNotDeletable);
    }
    let dir_name = some_or_return!(
        id.strip_prefix(USER_ID_PREFIX),
        Err(SoundError::NotFound(id.to_owned()))
    );
    if !is_plain_name(dir_name) {
        return Err(SoundError::NotFound(id.to_owned()));
    }
    let path = roots.library_root.join(dir_name);
    if !path.is_dir() {
        return Err(SoundError::NotFound(id.to_owned()));
    }
    fs::remove_dir_all(&path).map_err(|err| SoundError::Io(crate::trf!("删除 {} 失败：{}", err)))
}

/// 一条轨的采样器路径是不是落在这件用户库的目录里。
#[must_use]
pub fn track_uses_library(sampler_path: &str, library_dir: &Path) -> bool {
    fn normalized(text: &str) -> String {
        let replaced = text.replace('/', "\\");
        let trimmed = replaced.trim_end_matches('\\');
        if cfg!(windows) {
            trimmed.to_lowercase()
        } else {
            trimmed.to_owned()
        }
    }
    let file = normalized(sampler_path);
    let dir = normalized(&library_dir.to_string_lossy());
    if file.is_empty() || dir.is_empty() {
        return false;
    }
    file == dir || file.starts_with(&format!("{dir}\\"))
}

/// 工程里**正在用**这件库的音轨名（删除回执的"谁会没声"）。
#[must_use]
pub fn tracks_using_library(
    project: &yeban_model::YebanProjectV1,
    library_dir: &Path,
) -> Vec<String> {
    project
        .tracks
        .iter()
        .filter(|(track_id, _)| *track_id != &project.master_bus_track_id)
        .filter(|(_, track)| {
            track
                .sampler
                .as_ref()
                .is_some_and(|binding| track_uses_library(&binding.path, library_dir))
        })
        .map(|(_, track)| track.name.clone())
        .collect()
}

/// 界面用的大小读数（`B` 原样，往上 `KiB` / `MiB` / `GiB` / `TiB`
#[must_use]
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// 下载读数（**唯一**把"进度 → 人话"的地方）：`42% · 12.1 / 67.1 MiB · 3.2 MiB/s`。
#[must_use]
pub fn format_download_readout(
    percent: i32,
    done: u64,
    total: Option<u64>,
    bytes_per_sec: Option<u64>,
) -> String {
    format_download_readout_in(
        percent,
        done,
        total,
        bytes_per_sec,
        crate::host::current_language(),
    )
}

/// 在 `lang` 下的下载读数。中文态与旧实现逐字相同（单测钉死）；其余
#[must_use]
pub fn format_download_readout_in(
    percent: i32,
    done: u64,
    total: Option<u64>,
    bytes_per_sec: Option<u64>,
    lang: crate::cli::Language,
) -> String {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    let over_declared = total.is_some_and(|total| total > 0 && done > total);
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if percent >= 0 && !over_declared {
        parts.push(format!("{percent}%"));
    }
    match total {
        Some(total) if total > 0 && done > total => {
            let done_size = format_size(done);
            let total_size = format_size(total);
            let over_size = format_size(done - total);
            parts.push(match lang {
                ZhCn => format!("{done_size} / 宣称 {total_size}（超出 {over_size}）"),
                EnUs => format!("{done_size} / declared {total_size} (over by {over_size})"),
                FrFr => format!("{done_size} / déclaré {total_size} (dépassement de {over_size})"),
                EsEs => format!("{done_size} / declarado {total_size} (exceso de {over_size})"),
                PtBr => format!("{done_size} / declarado {total_size} (excesso de {over_size})"),
                JaJp => format!("{done_size} / 公称 {total_size}（{over_size} 超過）"),
                KoKr => format!("{done_size} / 공칭 {total_size}({over_size} 초과)"),
                RuRu => format!("{done_size} / заявлено {total_size} (превышение на {over_size})"),
                DeDe => {
                    format!("{done_size} / angegeben {total_size} (um {over_size} überschritten)")
                }
            });
        }
        Some(total) if total > 0 => {
            parts.push(format!("{} / {}", format_size(done), format_size(total)))
        }
        _ => parts.push(format_size(done)),
    }
    if let Some(rate) = bytes_per_sec.filter(|rate| *rate > 0) {
        parts.push(format!("{}/s", format_size(rate)));
    }
    parts.join(" · ")
}

/// T-FIX-58：进度百分比**唯一**计算口径。
#[must_use]
pub fn download_percent(done: u64, total: Option<u64>) -> i32 {
    match total {
        Some(total) if total > 0 && done <= total => {
            i32::try_from(done.saturating_mul(100) / total).unwrap_or(100)
        }
        _ => -1,
    }
}

#[cfg(test)]
mod install_progress_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn pending_filter_excludes_manual_download_packs() {
        let pack = |id: &str, url: &str| CatalogPack {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            version: String::new(),
            size_bytes: 1,
            file_count: Some(1),
            sha256: String::new(),
            url: url.to_owned(),
        };
        let packs = vec![
            pack("auto", "https://example.invalid/auto.zip"),
            pack("manual", ""),
        ];
        let pending = filter_pending_packs(&packs, "", |_| false);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "auto");
    }

    #[test]
    fn archive_install_reports_hashing_and_extracting() {
        let temp = tempfile::tempdir().expect("tempdir");
        let archive_path = temp.path().join("fixture.zip");
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for index in 0..3 {
                zip.start_file(format!("sample-{index}.wav"), options)
                    .expect("start_file");
                zip.write_all(&[index as u8; 8]).expect("write");
            }
            zip.finish().expect("finish");
        }
        let bytes = cursor.into_inner();
        fs::write(&archive_path, &bytes).expect("archive");
        let roots = SoundRoots {
            library_root: temp.path().join("library"),
            builtin_root: temp.path().join("builtin"),
        };
        let pack = CatalogPack {
            id: "fixture".to_owned(),
            name: "Fixture".to_owned(),
            description: String::new(),
            version: String::new(),
            size_bytes: 0,
            file_count: Some(3),
            sha256: String::new(),
            url: "https://example.invalid/fixture.zip".to_owned(),
        };
        let mut phases = Vec::new();
        install_pack_archive_with(&pack, &archive_path, &roots, &mut |phase| {
            phases.push(phase);
        })
        .expect("install");
        let archive_bytes = bytes.len() as u64;
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Hashing { done: 0, total } if *total == archive_bytes
            )),
            "摘要阶段必须从 0 报到总量：{phases:?}"
        );
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Hashing { done, total }
                    if *done == archive_bytes && *total == archive_bytes
            )),
            "摘要阶段必须报到 100%：{phases:?}"
        );
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Extracting {
                    entries_done: 0,
                    entries_total: 3,
                }
            )),
            "解包阶段必须发起点：{phases:?}"
        );
        assert!(
            phases.iter().any(|phase| matches!(
                phase,
                InstallProgress::Extracting {
                    entries_done: 3,
                    entries_total: 3,
                }
            )),
            "解包阶段必须发终点：{phases:?}"
        );
    }

    #[test]
    fn zero_start_range_response_carries_total() {
        let plan = resume_plan(0, 206, Some("bytes 0-99/2281088764"), 0);
        assert_eq!(plan.start_at, 0);
        assert_eq!(plan.total, Some(2_281_088_764));
    }
}
