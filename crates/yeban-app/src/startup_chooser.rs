//! 启动工程选择器 —— 学 Logic Pro「Choose a Project」的内容与思想
//! （Wang 2026-11-17 令），布局按夜半自己的设计语言（对话框组件与
//! 主题令牌），⛔ 不照搬 Logic 外观。
//!
//! ## 它解决什么
//!
//! 此前无 `--open` 启动 = 直接拿内置样本工程进主窗口，用户没有
//! 「这次要开哪个工程」的选择点。本模块是选择器的**纯逻辑层**
//! （无 Slint、无对话框）：分类、行模型、数据汇集、新建工程构造、
//! Tap Tempo 测速都在这里，界面接线住在
//! [`crate::host::wire_startup_chooser`]，路由判定住在
//! [`crate::cli::startup_route`]。
//!
//! ## 五个分类（Logic 侧栏去掉 Live Loops，其余都要）
//!
//! | 分类 | 内容来源 | 打开语义 |
//! | :--- | :--- | :--- |
//! | 新建工程 | 空工程 + Details（真实字段） | 未命名新工程 |
//! | 最近 | 设置里的最近清单（[`crate::settings`]） | 按路径打开原文件 |
//! | 演示工程 | 文件型 demo（见下；内置样本已按 Wang 2026-11-23 裁决移出清单） | 未命名副本 |
//! | 工程模板 | 工厂模板目录（[`crate::templates`]） | 未命名副本，永不回写 |
//! | 我的模板 | 用户模板目录（[`crate::templates`]） | 未命名副本，永不回写 |
//!
//! ## 文件型 demo（实验，`YEBAN_DEMOS_DIR`）
//!
//! 环境变量 [`DEMOS_DIR_ENV`] 指向一个目录时，`gather` 扫描其中的
//! `*.yeban` 文件，将本地演示与官方卡片合并。每个本地 demo 的
//! 标题、BPM 与跨度从容器真实读取（清单阶段只流式读 `project.json`，见
//! [`read_demo_project`]），读不出来的文件**响亮报错并跳过**（⛔ 不编造标题）；封面是与工程
//! 同名的 `.png` / `.jpg`，或同名加 `-cover` 后缀的 `.png` / `.jpg`。
//! 曲风等专辑页字段容器里没有，由同名旁挂 `<stem>.meta.json`
//! 提供（`genre` / `released` / `description` / `credits` /
//! `copyright` / `license` / `website`，全可选，缺失即不列该行，
//! ⛔ 不编造）。
//!
//! ### 官方 demo 的独立口径（T-FIX-641）
//!
//! [`crate::demo_download::DEMOS`] 是官方 8 首 demo 的**固定清单**
//! （名字 / 工程文件名 / 封面文件名）。下载落地目录里的 `.yeban`
//! 文件名命中固定清单 ⇒ 这条是**官方 demo**：卡片从固定清单取标题、
//! 从同名旁挂 `<stem>.meta.json` 取作者 / 轨道数 / BPM / 小节 /
//! 时长 / 曲风等展示字段，**⛔ 不读整包**，也不受
//! [`DEMO_METADATA_MAX_BYTES`] 约束（官方 demo 40–269 MB，清单阶段
//! 只读 `project.json`，见 [`read_demo_project`]）。
//! 不在固定清单里的 `.yeban` 是用户手工放入的文件：同样只流式读
//! `project.json`，`project.json` 条目超过 [`DEMO_METADATA_MAX_BYTES`]
//! 才进 [`ChooserData::blocked_demos`] 并写明原因（置灰行对用户可见，
//! 可从「打开工程」直接打开）。
//! 官方 demo 的旁挂元数据缺失 ⇒ 对应字段留空/为 0，⛔ 不猜。
//! 未设置额外目录时，演示分类显示官方清单及每条的下载状态。
//! 文件型 demo 打开时
//! 从磁盘真实加载归档，同样走未命名副本口径（不记最近、不回写源
//! 文件）。
//!
//! ## Details 只放真实字段（普查结论）
//!
//! 工程模型 [`YebanProjectV1`] 里真实存在且落盘的字段：`bpm`
//! （20.0..=999.0）、`time_signature`（分子 1..=32、分母
//! ∈ {1,2,4,8,16,32}）、`key_signature`（升降号 −7..=7 + 大/小调）、
//! `audio_config.sample_rate`（五档枚举）。**输入/输出设备不在
//! 工程模型里**（设备是运行时由 `yeban_engine::device` 协商的），
//! ⛔ 不摆假字段。默认值取规范空工程 `samples::default_project()`
//! 自身的字段值 —— 不改 Details 建出来的工程与既有空工程逐字段
//! 一致（除创建时间）。
//!
//! ## 宿主写入的闭集标签（九语）
//!
//! 行模型里有几处宿主生成的常驻显示文本（最近条目的相对时间与
//! 「文件已不存在」、演示条目「详情」里的轨道数/小节数/时长、调号
//! 名）：与模板来源分组
//! 标题（`templates::TemplateSource::group_label_for`）同一口径 ——
//! 按当前语言从九语闭集取名，本模块内单测看守。其余文字（分类名、
//! 字段名、按钮）都在 .slint 侧走 `@tr` 词表。用户内容（文件名、
//! 模板分类名、工程标题）原样显示、不翻译。

use std::path::{Path, PathBuf};

use yeban_model::YebanProjectV1;
use yeban_model::container::{ContainerLimits, read_project_container};
use yeban_model::project::{KeySignature, SampleRate, TimeSignature};

use crate::cli::Language;
use crate::settings::{RecentProject, Settings};
use crate::templates::{TemplateEntry, TemplateRoots, TemplateSource, list_templates};

/// 选择器行族在 [`crate::elements`] 注册表里登记的**代表窗口**（`startup-row-{0..N}` 等）。
///
/// T-FIX-293 起行模型**无界**：宿主把全部行写进模型，界面用 `Flickable` 纵向滚动
/// 到达任意一行，`hidden_rows` 恒为 0（⛔ 不再按此截断）。这个常数不再限制行数，
/// 只给注册表一个枚举窗口 —— 覆盖判据按 `.slint` 的 `"startup-row-" + row-index`
/// 等模板匹配，与窗口大小无关；运行时第 65 行起与前 64 行共享同一模板、同一 `kind`
/// 与同一 `accessible-action-default` 落点。⛔ 残留缺口（登记在 T-FIX-293 回执）：
/// 若将来有判据对打开的、超过 64 行的选择器做运行时 `coverage_against` 断言，
/// 第 65 行起会报 `unknown_at_runtime` —— 今天没有这样的判据。
pub const CHOOSER_MAX_ROWS: usize = 64;

/// 最近清单灌进选择器时一并算出的条目（存在性在汇集那一刻查）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentEntry {
    /// 显示名（路径的文件名去后缀派生，⛔ 不另存一份）。
    pub name: String,
    /// 工程文件路径。
    pub path: PathBuf,
    /// 最近一次打开时刻（Unix 毫秒）。
    pub opened_at_unix_ms: u64,
    /// 汇集时文件还在不在。不在 ⇒ 条目置灰、不可点（见模块文档）。
    pub exists: bool,
}

/// 文件型 demo 目录的环境变量名（实验开关，见模块文档）。
pub const DEMOS_DIR_ENV: &str = "YEBAN_DEMOS_DIR";

/// 一条演示工程。
///
/// 每条卡片携带本地归档路径或下载目标路径。
#[derive(Debug, Clone, PartialEq)]
pub struct DemoEntry {
    /// 工程文件路径（打开时从磁盘真实加载归档）。
    pub path: PathBuf,
    /// 工程标题（从容器读出 / 官方元数据，原样显示）。
    pub title: String,
    /// 非主总线轨道数（只进卡片「详情」，不上卡片主面）。
    pub track_count: usize,
    /// 作者（容器 `author` 字段实读，经 [`author_name`] 切出作者
    /// 名；空 ⇒ `None`，详情不列作者行）。
    pub author: Option<String>,
    /// 曲风/风格（文件型 demo 读同名旁挂 `<stem>.meta.json` 的
    /// `genre`；容器本身没有曲风字段，缺失即 `None`，卡片不编造）。
    pub genre: Option<String>,
    /// 旁挂 meta（专辑页字段：发布日期 / 简介 / 制作名单 / 版权 /
    /// 许可 / 作者网站；只有文件型 demo 有旁挂文件，无旁挂时恒
    /// 全缺失。曲风也在旁挂里，与 `genre` 字段同源）。
    pub meta: DemoMeta,
    /// 旁挂 meta 的读取/解析错误（`Some` ⇒ 卡片「详情」里有一行
    /// "meta 读失败：原因"）。文件**不存在**时是 `None` —— 那是"没写
    /// meta"，不是失败，⛔ 不把两者混成一种状态。
    pub meta_error: Option<String>,
    /// 工程速度（样本工程 / 容器自带 `bpm`，实读）。
    pub bpm: f64,
    /// 全曲小节数（按片段末端 tick 与拍号实算，只进「详情」）。
    pub bars: usize,
    /// 全曲时长（秒，按片段末端 tick 与 bpm 实算，只进「详情」）。
    pub duration_secs: f64,
    /// 工程文件体积（字节，只读文件元数据、不读整包）。
    ///
    /// 本地文件在列清单时由 `fs::metadata` 取得；已下载的官方 demo 在
    /// 下载落地后由文件元数据补齐；未下载且清单/旁挂都没有体积时为
    /// `None`，界面不显示假数（T-FIX-953）。
    pub size_bytes: Option<u64>,
    /// 封面三态（文件型 demo 的同名图片；T-FIX-541）。
    pub cover: DemoCover,
    /// 官方 demo 的下载态（T-FIX-951）；本地 demo 为 `None`。
    pub download: Option<DemoDownloadState>,
}

/// ⭐ T-FIX-2004182：双击演示条目时的三岔门（纯函数，判据与宿主共用）。
///
/// Wang 2026-12-01 裁决后只剩下载条右侧一个入口：未下载 / 失败（含"标着已下载
/// 但文件不在"的残态）⇒ 先弹「是否下载」确认；正在下载 ⇒ 不重复起下载、只报
/// 当前状态；其余（已下载且文件在盘 / 本地文件型 demo / 内置样本）⇒ 直接打开。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoOpenGate {
    /// 直接打开（已下载就位，或本地文件型 / 内置样本没有下载这一步）。
    Open,
    /// 先问「下不下」；选是才起下载，下完自动打开。
    ConfirmDownload,
    /// 正在下载：不重复起下载，只在下载条/回执里报当前进度。
    Downloading,
}

/// 双击演示条目的判定。`local_file` = 条目有磁盘落点且清单里没有下载态
/// （本地文件型 demo 没有下载态，恒 Open）。
#[must_use]
pub fn demo_open_gate(
    download: Option<&DemoDownloadState>,
    local_file_present: bool,
) -> DemoOpenGate {
    match download {
        // 本地文件型 demo / 内置样本：没有下载概念，按既有打开路径走
        // （文件缺失由打开腿响亮报错，⛔ 不在这里假装能下）。
        None => {
            let _ = local_file_present;
            DemoOpenGate::Open
        }
        Some(DemoDownloadState::Downloading { .. }) => DemoOpenGate::Downloading,
        // 已下载但落点不在（被手删 / 残留）：按未下载处理，先问再下。
        Some(DemoDownloadState::Downloaded) if local_file_present => DemoOpenGate::Open,
        Some(DemoDownloadState::NotDownloaded | DemoDownloadState::Failed(_)) => {
            DemoOpenGate::ConfirmDownload
        }
        Some(DemoDownloadState::Downloaded) => DemoOpenGate::ConfirmDownload,
    }
}

/// ⭐ T-FIX-2004182：下载终态是否该自动打开工程（纯函数）。
///
/// 只有「本次下载确实是由确认面板 / 下载按钮起的那一条（pending 命中）且成功」
/// 才打开；失败 / 取消 / 别的条目的进度事件一律不打开（⛔ 半成品不入工程）。
#[must_use]
pub fn download_settles_open(pending: Option<usize>, index: usize, ok: bool) -> bool {
    ok && pending == Some(index)
}

/// 官方 demo 的下载态（T-FIX-951）：只有命中
/// [`crate::demo_download::DEMOS`] 固定清单的条目才有值；用户自己放进
/// `YEBAN_DEMOS_DIR` 的普通 demo 恒为 `None`（它们是本地文件，没有下载这一步）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemoDownloadState {
    /// 未下载：可点「下载」。
    NotDownloaded,
    /// 下载中：已收字节 / 总量（`None` = 服务端没给 Content-Length）。
    Downloading {
        /// 已收字节数。
        received: u64,
        /// 总字节数（`None` = 服务端没给 Content-Length）。
        total: Option<u64>,
    },
    /// 失败：人读原因，可重试。
    Failed(String),
    /// 已下载：正式文件就位，可直接打开播放。
    Downloaded,
}

/// 字节数的人读格式（B/KB/MB，1 位小数；下载进度与 demo 体积共用同一口径）。
#[must_use]
pub fn human_bytes(value: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if value >= 1024 * 1024 {
        format!("{:.1} MB", value as f64 / MB)
    } else if value >= 1024 {
        format!("{:.1} KB", value as f64 / KB)
    } else {
        format!("{value} B")
    }
}

impl DemoDownloadState {
    /// .slint 侧整数编码：0 = 无下载概念，1 = 可下载，2 = 下载中，
    /// 3 = 失败（可重试），4 = 已下载。
    #[must_use]
    pub fn code(&self) -> i32 {
        match self {
            Self::NotDownloaded => 1,
            Self::Downloading { .. } => 2,
            Self::Failed(_) => 3,
            Self::Downloaded => 4,
        }
    }

    /// 进度 / 回执原文（总量未知时明说，⛔ 不编一个假数）。
    #[must_use]
    pub fn progress_text(&self) -> String {
        match self {
            Self::Downloading { received, total } => match total {
                Some(total) => format!("{} / {}", human_bytes(*received), human_bytes(*total)),
                None => format!("{} / 总量未知", human_bytes(*received)),
            },
            Self::Failed(message) => message.clone(),
            // ⭐ T-FIX-1097：下载条选中即要给出可读状态（⛔ 不能是一片空白）。
            Self::NotDownloaded => "未下载".to_owned(),
            Self::Downloaded => "已下载".to_owned(),
        }
    }
}

/// ⭐ T-FIX-2003006：一键试听的推荐条目。
///
/// 优先级：用户已选中且有效 ⇒ 第一首官方 demo（`download.is_some()`）⇒ 第一首本地 demo。
/// 纯函数，宿主与判据共用同一份选择口径。
#[must_use]
pub fn recommended_demo_index(entries: &[DemoEntry], requested: Option<usize>) -> Option<usize> {
    if let Some(index) = requested
        && entries.get(index).is_some()
    {
        return Some(index);
    }
    entries
        .iter()
        .position(|entry| entry.download.is_some())
        .or_else(|| entries.iter().position(|entry| entry.download.is_none()))
}

/// 演示封面的三态（T-FIX-541）：没有封面文件 / 有且解码成功 / 有但解码失败。
///
/// 两态（`Option<PathBuf>`）只能表达"有没有文件"，不能表达"解没解开" ——
/// 坏图与"本来没封面"在界面上长得一模一样。失败态带原因，详情里必须看得见。
#[derive(Debug, Clone, PartialEq)]
pub enum DemoCover {
    /// 没有同名图片。
    None,
    /// 有同名图片，宿主侧解码成功。
    Ready(PathBuf),
    /// 有同名图片，但解码失败（坏图 / 格式不支持 / 读不了）；`reason` 是原样原因。
    Failed {
        /// 解码失败的图片路径。
        path: PathBuf,
        /// 失败原因（解码器原文，⛔ 不吞、⛔ 不编造友好文案）。
        reason: String,
    },
}

impl DemoCover {
    /// 有封面文件时返回它的路径（失败态也给，便于日志/回执指认）。
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            DemoCover::None => None,
            DemoCover::Ready(path) | DemoCover::Failed { path, .. } => Some(path),
        }
    }

    /// 解码失败时返回原因（成功 / 无封面 ⇒ `None`）。
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        match self {
            DemoCover::Failed { reason, .. } => Some(reason.as_str()),
            _ => None,
        }
    }
}

/// 清单阶段**只读**的 `project.json` 条目上限（字节）。
///
/// 列清单只需要标题 / BPM / 轨道数 / 跨度，⛔ 不该为它把整包读进内存：
/// 清单阶段只从 ZIP 的 central directory 定位 `project.json`、流式读这
/// 一个条目（不碰音频资产），见 [`read_demo_project`]。真正的边界放在
/// **这个条目**上：超过本上限（= 工程 JSON 本身异常大）才拒绝，理由写明
/// 上限数字；坏文件同样进 [`ChooserData::blocked_demos`]，在选择器里显示
/// 成一条置灰行（用户仍可从「打开工程」按路径直接打开它）。
///
/// T-FIX-641：**官方 demo**（文件名命中 [`crate::demo_download::DEMOS`]
/// 固定清单）走固定清单 + 旁挂元数据，清单阶段同样不读整包。
/// T-FIX-666：不再有"整包 ≤ 8 MiB 才进清单"的闸 —— 真实 demo 是
/// 228–257 MB，旧闸把它们全部挡成 `blocked_demos`。
pub const DEMO_METADATA_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// 清单阶段愿意读的 central directory 上限（字节）。
///
/// 它是"条目数量 × 约 46 字节 + 文件名"的元数据区，不是载荷；正常工程容器
/// 只有几条（project.json / history.dag / proposals.json / 若干资产），远低于
/// 此值。超过 ⇒ 拒绝并写明原因（⛔ 不把无界的一整段读进内存）。
const DEMO_CENTRAL_DIRECTORY_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// ZIP 本地文件头签名（APPNOTE 4.3.7，`PK\x03\x04`）。
const ZIP_LOCAL_SIGNATURE: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
/// ZIP central directory 头签名（APPNOTE 4.3.12，`PK\x01\x02`）。
const ZIP_CENTRAL_SIGNATURE: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
/// ZIP end-of-central-directory 签名（APPNOTE 4.3.16，`PK\x05\x06`）。
const ZIP_EOCD_SIGNATURE: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];

/// 官方 demo 的固定清单（见 [`crate::demo_download::DEMOS`]）：按文件名
/// 认领，大小写敏感、只认 `.yeban` 的文件名本身（不认目录层级）。
///
/// 为什么按文件名而不是内容哈希：清单阶段不许读整包（官方 demo 最大
/// 269 MB），而下载落地时文件名就是 [`crate::demo_download::DemoSpec::file`]
/// （下载执行器用同一份固定清单拼目标路径），所以文件名是清单阶段唯一
/// 不需要读内容就能拿到的身份。用户把手放同名文件也只是得到"官方卡片"
/// 这一条外观，打开时仍走真实归档解析、坏容器照旧响亮报错。
fn official_demo_spec(path: &Path) -> Option<&'static crate::demo_download::DemoSpec> {
    if path.extension().is_none_or(|ext| ext != "yeban") {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    crate::demo_download::DEMOS
        .iter()
        .find(|spec| spec.file == name)
}

/// 官方 demo 的封面解析（T-FIX-2003114）：先找下载缓存里的同名封面，再找
/// **随应用预置**的 `assets/demo-covers/<歌名.png|jpg>`。
///
/// 预置路径是选择页打开即可见的兜底：未下载的官方 demo 也拿得到真实封面，
/// ⛔ 不再回落到“彩色圆盘 + 汉字”占位。预置图缺失时返回 [`DemoCover::Failed`]
/// 并带路径原因，由详情区和卡片徽标响亮显示，⛔ 不静默当“本来没封面”。
fn official_demo_cover(path: &Path, spec: &crate::demo_download::DemoSpec) -> DemoCover {
    official_demo_cover_with_bundle(
        path,
        spec,
        &crate::templates::assets_root().join("demo-covers"),
    )
}

/// [`official_demo_cover`] 的可注入版本（判据用临时目录模拟预置资源缺失）。
fn official_demo_cover_with_bundle(
    path: &Path,
    spec: &crate::demo_download::DemoSpec,
    bundled_dir: &Path,
) -> DemoCover {
    let cover = path.with_file_name(spec.cover);
    if cover.is_file() {
        return DemoCover::Ready(cover);
    }
    if let Some(cover) = same_stem_cover(path) {
        return DemoCover::Ready(cover);
    }
    let bundled = bundled_dir.join(spec.cover);
    if bundled.is_file() {
        return DemoCover::Ready(bundled);
    }
    DemoCover::Failed {
        path: bundled.clone(),
        reason: format!("预置封面缺失：{}", bundled.display()),
    }
}

/// 与文件同名的封面候选（先到先得）：同名图、同名 + `-cover` 后缀图。
fn same_stem_cover(path: &Path) -> Option<PathBuf> {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    ["png", "jpg"]
        .iter()
        .flat_map(|ext| {
            [
                path.with_extension(ext),
                path.with_file_name(format!("{stem}-cover.{ext}")),
            ]
        })
        .find(|candidate| candidate.is_file())
}

/// 一条没能进演示清单的条目（路径 + 显示名 + 原因）。
///
/// 存在理由：旧行为是 `eprintln!` 后 `continue` —— 用户只看得到"演示工程为空"
/// 或条目凭空消失，分不清是文件坏了、目录没权限，还是本来就没有 demo。这里把
/// 每条失败都留在结构化结果里，选择器用它渲染置灰行（`enabled = false`，
/// 点不动），⛔ 不再只写 stderr。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedDemo {
    /// 出问题的路径（文件或目录）。
    pub path: PathBuf,
    /// 置灰行的主文字：文件名（目录级失败时是目录名）。
    /// ⚠ 不是从容器读出的标题 —— 读不到元数据时只能显示文件名，行副文字
    /// 会同时写明原因，⛔ 不把它当成工程标题冒充。
    pub label: String,
    /// 为什么没进清单（读不了 / 超过列表上限 / 不是可读容器 / 目录不可读）。
    pub reason: String,
}

/// 选择器开屏时汇集的全部数据（汇集一次，分类切换只读不重扫 ——
/// 与模板选择器「两跳之间清单只存一份」同一条纪律，防下标漂移）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChooserData {
    /// 最近清单（最近在前）。
    pub recent: Vec<RecentEntry>,
    /// 演示工程（只有 [`DEMOS_DIR_ENV`] 扫描出的文件型 demo；
    /// 环境变量未设时为空。内置样本已按 Wang 2026-11-23 裁决
    /// 移出本清单）。
    pub demos: Vec<DemoEntry>,
    /// 没能进演示清单的条目（每条带路径与原因，选择器渲染成置灰行）。
    /// ⛔ 不是"静默跳过"的等价物：这些行对用户可见、可读原因。
    pub blocked_demos: Vec<BlockedDemo>,
    /// 演示清单是否**还在后台扫**：`true` ⇒ 演示分类末尾多一条置灰的
    /// "正在扫描演示…"行（先出骨架、后回填），扫完由宿主翻回 `false`。
    pub demos_loading: bool,
    /// 全部模板（工厂在前，与 [`list_templates`] 同序）。
    pub templates: Vec<TemplateEntry>,
    /// 模板扫描被跳过的路径 / 原因（T-ISS-MWXZ1PQZ）。
    ///
    /// 非空 ⇒ 启动选择器的模板分类必须把它们渲染成置灰警告行，不能只取
    /// `templates` 把诊断丢掉。
    pub template_diagnostics: Vec<String>,
    /// 旁挂 meta 解析失败等非阻塞警告（T-FIX-2004679：原 T-FIX-290 的警告半边）。
    ///
    /// 条目照旧进清单（meta 只影响曲风 / 专辑页字段，缺失即缺省），警告进这里 ⇒
    /// 选择器在演示分类顶部给出可见横幅，⛔ 不再只写 stderr。
    pub warnings: Vec<String>,
}

/// 汇集选择器数据：最近清单来自设置（存在性当场查），演示来自
/// 文件型 demo 目录的当场扫描，模板来自两个模板根目录的当场扫描。
#[must_use]
pub fn gather(settings: &Settings, roots: &TemplateRoots) -> ChooserData {
    let recent = settings
        .recent_projects
        .iter()
        // ⭐ ISS-MX334H5B-5CD4FB：失效条目**保留**为 exists=false 的行，
        // 让 UI 的置灰分支、原因文案与点击移除可达（⛔ 不再静默消失）。
        // 写盘 prune 仍由设置层负责；这里只如实报存在性。
        .map(|entry: &RecentProject| RecentEntry {
            name: entry
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default()
                .to_owned(),
            exists: entry.path.is_file(),
            path: entry.path.clone(),
            opened_at_unix_ms: entry.opened_at_unix_ms,
        })
        .collect();
    // 本地归档由额外的 demo 目录提供。
    let mut demos: Vec<DemoEntry> = Vec::new();
    let mut blocked_demos: Vec<BlockedDemo> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if let Some(dir) = std::env::var_os(DEMOS_DIR_ENV)
        && !dir.is_empty()
    {
        let scan = scan_file_demos(Path::new(&dir));
        demos.extend(scan.entries);
        blocked_demos.extend(scan.blocked);
        warnings.extend(scan.warnings);
    }
    // ⭐ T-FIX-951：官方 8 首 demo 常驻清单 —— 即使 `YEBAN_DEMOS_DIR` 没设、
    // 本地一首都没有，演示分类也显示这 8 条带下载入口的卡片，⛔ 不再是
    // "还没有演示工程。" 的空态。已下载的走官方元数据卡片（不读整包），
    // 没下载的走固定清单占位卡片；两条路的 `source` 都指向下载落地路径。
    demos.extend(official_demo_entries(&demos, &mut warnings));
    let templates = list_templates(roots);
    ChooserData {
        recent,
        demos,
        blocked_demos,
        demos_loading: false,
        templates: templates.entries,
        template_diagnostics: templates.diagnostics,
        warnings,
    }
}

/// 官方 8 首 demo 的卡片（T-FIX-951）：不读整包，只按下载态出卡片。
///
/// `scanned` 是已经进清单的文件型 demo，用来按 `gather` 同口径去重：
/// 下载落地路径已在清单里，或 demos 目录里已有同名官方文件（扫描已按
/// 官方元数据入清单）⇒ 不再补一条目录占位，⛔ 同一首出现两次。
/// `gather` 传扫描结果，`gather_static` 传空片（还没扫），
/// [`apply_scanned_demos`] 传后台回填的扫描结果。
fn official_demo_entries(scanned: &[DemoEntry], warnings: &mut Vec<String>) -> Vec<DemoEntry> {
    let demo_root = crate::demo_download::cache_root();
    let mut entries = Vec::new();
    for spec in crate::demo_download::DEMOS {
        let path = crate::demo_download::cached_project(&demo_root, &spec);
        // 去重：下载落地路径已在清单里，或 demos 目录里已有同名官方文件
        // （扫描已按官方元数据入清单）⇒ 不再补一条目录占位，⛔ 同一首出现两次。
        if scanned.iter().any(|entry| {
            entry.path == path
                || official_demo_spec(&entry.path).is_some_and(|found| found.file == spec.file)
        }) {
            continue;
        }
        if path.is_file() {
            entries.push(load_official_demo_entry(&path, &spec, warnings));
        } else {
            entries.push(pending_official_demo_entry(&spec, warnings));
        }
    }
    entries
}

/// 启动选择器的**轻壳**：最近清单 + 官方演示卡片 + 演示在飞标志，
/// 模板清单留空（由 [`crate::templates::spawn_template_scan`] 在后台线程
/// 扫描后回填）。
///
/// 存在理由（T-FIX-553）：模板扫描逐份读容器 EOCD，目录很大或落在网络盘
/// 时会占住 UI 线程。接线期改用本函数"先出骨架"，同时把模板扫描丢给
/// [`crate::templates::spawn_template_scan`]；扫完在 UI 线程上把结果写回。
#[must_use]
pub fn gather_static_shell(settings: &Settings) -> ChooserData {
    let mut warnings = Vec::new();
    let recent = settings
        .recent_projects
        .iter()
        .map(|entry| RecentEntry {
            name: entry
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default()
                .to_owned(),
            exists: entry.path.is_file(),
            path: entry.path.clone(),
            opened_at_unix_ms: entry.opened_at_unix_ms,
        })
        .collect();
    ChooserData {
        recent,
        demos: official_demo_entries(&[], &mut warnings),
        blocked_demos: Vec::new(),
        demos_loading: std::env::var_os(DEMOS_DIR_ENV).is_some_and(|dir| !dir.is_empty()),
        templates: Vec::new(),
        template_diagnostics: Vec::new(),
        warnings,
    }
}

/// 只汇**轻**的两份（最近清单 + 模板清单 + 官方卡片），演示留空并标
/// [`ChooserData::demos_loading`]。
///
/// 存在理由（T-FIX-510）：演示扫描要读盘 ＋ 解容器，⛔ 不能跑在选择器接线
/// 的 UI 线程上。宿主用本函数"先出骨架"，同时把演示扫描丢给
/// [`spawn_demo_scan`]；扫完在 UI 线程上把结果写回这份数据。
#[must_use]
pub fn gather_static(settings: &Settings, roots: &TemplateRoots) -> ChooserData {
    let mut warnings = Vec::new();
    let recent = settings
        .recent_projects
        .iter()
        // ⭐ ISS-MX334H5B-5CD4FB：失效条目**保留**为 exists=false 的行，
        // 让 UI 的置灰分支、原因文案与点击移除可达（⛔ 不再静默消失）。
        // 写盘 prune 仍由设置层负责；这里只如实报存在性。
        .map(|entry: &RecentProject| RecentEntry {
            name: entry
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default()
                .to_owned(),
            exists: entry.path.is_file(),
            path: entry.path.clone(),
            opened_at_unix_ms: entry.opened_at_unix_ms,
        })
        .collect();
    let templates = list_templates(roots);
    ChooserData {
        recent,
        demos: official_demo_entries(&[], &mut warnings),
        blocked_demos: Vec::new(),
        demos_loading: std::env::var_os(DEMOS_DIR_ENV).is_some_and(|dir| !dir.is_empty()),
        templates: templates.entries,
        template_diagnostics: templates.diagnostics,
        warnings,
    }
}

/// 公开的演示目录扫描入口（宿主后台线程调它；判据也可直接喂临时目录）。
#[must_use]
pub fn scan_demos(dir: &Path) -> DemoScan {
    scan_file_demos(dir)
}

/// 把演示扫描丢到后台线程，完成后用 `deliver` 回传结果。
///
/// `deliver` 在**工作线程**上被调用 ⇒ 生产调用方必须自己把结果搬回 UI
/// 线程才能碰界面（见 `host::wire_startup_chooser`）。返回前⛔ 不做任何读盘 ——
/// 这正是"接线回调返回时不读盘"那条判据的观测面（见本模块判据
/// `demo_scan_is_dispatched_before_any_read`）。
pub fn spawn_demo_scan(dir: PathBuf, deliver: impl FnOnce(DemoScan) + Send + 'static) {
    spawn_demo_scan_with(deliver, move |dir: &Path| scan_file_demos(dir), dir)
}

/// [`spawn_demo_scan`] 的注入版：`scan` 由判据替换成计数/睡眠的假扫描器，
/// 用来证明"返回时还没有发生读盘"。
pub fn spawn_demo_scan_with<F, G>(deliver: G, scan: F, dir: PathBuf)
where
    F: FnOnce(&Path) -> DemoScan + Send + 'static,
    G: FnOnce(DemoScan) + Send + 'static,
{
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scan(&dir)))
            .unwrap_or_else(|_| DemoScan {
                entries: Vec::new(),
                blocked: vec![BlockedDemo {
                    path: dir.clone(),
                    label: dir
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_owned(),
                    reason: "演示扫描线程崩溃（已隔离，界面未改）".to_owned(),
                }],
                warnings: Vec::new(),
            });
        deliver(result);
    });
}

/// 把后台扫描结果并回清单（T-FIX-510）：官方卡片保留在后，扫描到的文件型
/// demo 在前（与 `gather` 同序）；官方卡片按 `gather` 同口径去重，⛔ 同一首
/// 不出现两次；`demos_loading` 翻回 `false`。
pub fn apply_scanned_demos(data: &mut ChooserData, scan: DemoScan) {
    let mut demos = scan.entries;
    let mut warnings = scan.warnings;
    demos.extend(official_demo_entries(&demos, &mut warnings));
    data.demos = demos;
    data.blocked_demos = scan.blocked;
    data.warnings = warnings;
    data.demos_loading = false;
}

/// [`scan_file_demos`] 的结构化结果：进清单的条目 + 没进的（含原因）。
#[derive(Debug, Clone, PartialEq)]
pub struct DemoScan {
    /// 进清单的演示。
    pub entries: Vec<DemoEntry>,
    /// 没进清单的（目录读不了 / 超限 / 坏容器），带原因。
    pub blocked: Vec<BlockedDemo>,
    /// 旁挂 meta 解析失败等非阻塞警告。
    pub warnings: Vec<String>,
}

/// 扫描文件型 demo 目录（实验）：每个 `*.yeban` 文件一条，标题与
/// 轨道数从容器真实读取；读不出的文件**响亮报错并进 `blocked`**（⛔ 不
/// 编造、⛔ 不只写 stderr）；与工程同名的 `.png` / `.jpg` 是封面。条目按
/// 路径排序，⛔ 不依赖 `read_dir` 的文件系统顺序。
///
/// 两处**不读整包**的闸：目录读不了 ⇒ 一条目录级 `BlockedDemo`；单文件
/// 的 `project.json` 读不出（不是 ZIP / 缺条目 / 条目超过
/// [`DEMO_METADATA_MAX_BYTES`]）⇒ 只留一条写明原因的 `BlockedDemo`
/// （读整包的时机是用户点选打开，不是列清单）。
fn scan_file_demos(dir: &Path) -> DemoScan {
    let mut blocked: Vec<BlockedDemo> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let read_dir = match std::fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            let reason = format!("演示目录读不了: {error}");
            eprintln!(
                "startup-chooser: 文件型 demo 目录 `{}` {reason}",
                dir.display()
            );
            blocked.push(BlockedDemo {
                path: dir.to_path_buf(),
                label: dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_owned(),
                reason,
            });
            return DemoScan {
                entries: Vec::new(),
                blocked,
                warnings,
            };
        }
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in read_dir {
        match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "yeban") {
                    paths.push(path);
                }
            }
            Err(error) => {
                let reason = format!("演示目录有条目读不了: {error}");
                eprintln!(
                    "startup-chooser: 文件型 demo 目录 `{}` {reason}",
                    dir.display()
                );
                blocked.push(BlockedDemo {
                    path: dir.to_path_buf(),
                    label: dir
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_owned(),
                    reason,
                });
            }
        }
    }
    paths.sort();
    let mut entries = Vec::new();
    for path in paths {
        // T-FIX-641：官方 demo 先按固定清单认领 —— 命中就不进整包读盘，
        // 也不受体积闸约束（见 [`official_demo_spec`]）。
        if let Some(spec) = official_demo_spec(&path) {
            entries.push(load_official_demo_entry(&path, spec, &mut warnings));
            continue;
        }
        match load_demo_entry(&path, &mut warnings) {
            Ok(entry) => entries.push(entry),
            Err(message) => {
                eprintln!("startup-chooser: 文件型 demo 未进清单: {message}");
                blocked.push(BlockedDemo {
                    path: path.clone(),
                    label: path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or_default()
                        .to_owned(),
                    reason: message,
                });
            }
        }
    }
    DemoScan {
        entries,
        blocked,
        warnings,
    }
}

/// 从磁盘真实读取一条文件型 demo 的标题与轨道数（只流式读 `project.json`，
/// 见 [`read_demo_project`]）。读不出 ⇒ `Err` 写明原因，调用方把它转成
/// [`BlockedDemo`]（置灰行）而不是静默跳过。⛔ 不 `fs::read` 整包 ——
/// 归档整体多大都不影响清单。
fn load_demo_entry(path: &Path, warnings: &mut Vec<String>) -> Result<DemoEntry, String> {
    // 只量体积（文件元数据，不读内容）；体积只用来展示，⛔ 不再是进清单的闸。
    let len = std::fs::metadata(path)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?
        .len();
    let project = read_demo_project(path)?;
    // 封面候选（先到先得）：同名图、同名 + `-cover` 后缀图。
    let cover = same_stem_cover(path);
    let (bars, duration_secs) = demo_span(&project);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let (meta, meta_error) = match read_sidecar_meta(path, stem) {
        Ok(meta) => (meta, None),
        Err(message) => (DemoMeta::default(), Some(message)),
    };
    if let Some(message) = &meta_error {
        warnings.push(format!(
            "旁挂 meta `{}` 解析失败: {message}",
            path.display()
        ));
    }
    Ok(DemoEntry {
        path: path.to_path_buf(),
        title: project.title.clone(),
        track_count: project
            .tracks
            .keys()
            .filter(|id| **id != project.master_bus_track_id)
            .count(),
        author: author_name(&project.author),
        genre: meta.genre.clone(),
        meta,
        meta_error,
        bpm: project.bpm,
        bars,
        duration_secs,
        size_bytes: Some(len),
        cover: cover.map_or(DemoCover::None, DemoCover::Ready),
        download: None,
    })
}

/// 从磁盘**流式**读 `project.json` 并解析成工程文档（T-FIX-666）。
///
/// 只碰三小段：文件末尾的 EOCD、central directory、`project.json` 那一个
/// 条目的数据。⛔ 不 `fs::read` 整包，也⛔ 不读任何资产字节 —— 228–257 MB
/// 的真实 demo 与 1 KB 的空工程走同一份代码、同一份耗时量级。
///
/// ZIP 解析刻意只覆盖本仓写出的子集（stored、单卷、无 ZIP64），并像
/// 完整读取器一样核对 central directory 与本地文件头的名字 / 尺寸一致：
/// 两处不一致就拒绝，⛔ 不挑一个"信"。
fn read_demo_project(path: &Path) -> Result<YebanProjectV1, String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|error| format!("`{}` 读不了属性: {error}", path.display()))?
        .len();
    // EOCD 定长 22 字节 + 最多 64 KiB 注释。
    const EOCD_SEARCH_BYTES: u64 = 22 + 65_535;
    if len < 22 {
        return Err(container_error(path, "文件太小，不足 ZIP 结尾记录"));
    }
    let tail_len = len.min(EOCD_SEARCH_BYTES);
    let tail_start = len - tail_len;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let mut tail = vec![0u8; usize::try_from(tail_len).unwrap_or(usize::MAX)];
    file.read_exact(&mut tail)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let (tail_at, eocd) = find_eocd(&tail)
        .ok_or_else(|| container_error(path, "找不到 ZIP 结尾记录（不是 ZIP 容器或结尾损坏）"))?;
    let eocd_abs = tail_start + tail_at as u64;
    let total_entries = eocd.total_entries as usize;
    let central_size = u64::from(eocd.central_size);
    let central_offset = u64::from(eocd.central_offset);
    if total_entries == 0 {
        return Err(container_error(path, "ZIP 里没有任何条目"));
    }
    if eocd.disk_number != 0 || eocd.central_disk != 0 || eocd.entries_on_disk != eocd.total_entries
    {
        return Err(container_error(path, "不支持多卷 / 跨盘 ZIP"));
    }
    if total_entries == usize::from(u16::MAX)
        || central_size == u64::from(u32::MAX)
        || central_offset == u64::from(u32::MAX)
    {
        return Err(container_error(path, "不支持 ZIP64"));
    }
    if central_size > DEMO_CENTRAL_DIRECTORY_MAX_BYTES {
        return Err(format!(
            "`{}` 的 central directory 有 {central_size} 字节，超过清单阶段元数据上限 \
             {DEMO_CENTRAL_DIRECTORY_MAX_BYTES} 字节；拒绝读取",
            path.display()
        ));
    }
    let central_end = central_offset
        .checked_add(central_size)
        .ok_or_else(|| container_error(path, "central directory 范围溢出"))?;
    if central_end > eocd_abs {
        return Err(container_error(
            path,
            "central directory 越过了 ZIP 结尾记录",
        ));
    }
    file.seek(SeekFrom::Start(central_offset))
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let mut central = vec![0u8; usize::try_from(central_size).unwrap_or(usize::MAX)];
    file.read_exact(&mut central)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;

    let mut project_entry: Option<CentralEntry> = None;
    let mut at = 0usize;
    for _ in 0..total_entries {
        let entry = parse_central_entry(&central, at)
            .ok_or_else(|| container_error(path, "central directory 条目损坏"))?;
        at = entry.next_at;
        if entry.name == yeban_model::container::PROJECT_JSON_NAME {
            if project_entry.is_some() {
                return Err(container_error(
                    path,
                    "`project.json` 在 ZIP 里出现了不止一次",
                ));
            }
            project_entry = Some(entry);
        }
    }
    let entry =
        project_entry.ok_or_else(|| container_error(path, "ZIP 里没有 `project.json` 条目"))?;
    if entry.method != 0 {
        return Err(container_error(
            path,
            "`project.json` 不是 stored（压缩法 != 0），清单阶段不引入解压器",
        ));
    }
    if entry.compressed_size != entry.uncompressed_size {
        return Err(container_error(
            path,
            "`project.json` 的压缩 / 原始尺寸不一致（stored 条目必须相等）",
        ));
    }
    if entry.uncompressed_size > DEMO_METADATA_MAX_BYTES {
        return Err(format!(
            "`{}` 的 `project.json` 有 {} 字节，超过清单阶段元数据上限 \
             {DEMO_METADATA_MAX_BYTES} 字节；拒绝读取",
            path.display(),
            entry.uncompressed_size
        ));
    }
    // 本地文件头：与 central directory 逐字段核对（与本仓完整读取器同一纪律）。
    file.seek(SeekFrom::Start(entry.local_offset))
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let mut local = [0u8; 30];
    file.read_exact(&mut local)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    if local[..4] != ZIP_LOCAL_SIGNATURE {
        return Err(container_error(path, "`project.json` 的本地文件头签名不对"));
    }
    let local_method = u16::from_le_bytes([local[8], local[9]]);
    let local_compressed = u64::from(u32::from_le_bytes([
        local[18], local[19], local[20], local[21],
    ]));
    let local_uncompressed = u64::from(u32::from_le_bytes([
        local[22], local[23], local[24], local[25],
    ]));
    let local_name_len = usize::from(u16::from_le_bytes([local[26], local[27]]));
    let local_extra_len = usize::from(u16::from_le_bytes([local[28], local[29]]));
    if local_method != entry.method
        || local_compressed != entry.compressed_size
        || local_uncompressed != entry.uncompressed_size
    {
        return Err(container_error(
            path,
            "`project.json` 的本地文件头与 central directory 不一致",
        ));
    }
    let data_start = entry
        .local_offset
        .checked_add(30 + local_name_len as u64 + local_extra_len as u64)
        .ok_or_else(|| container_error(path, "`project.json` 数据偏移溢出"))?;
    let data_end = data_start
        .checked_add(entry.compressed_size)
        .ok_or_else(|| container_error(path, "`project.json` 数据范围溢出"))?;
    if data_end > central_offset {
        return Err(container_error(
            path,
            "`project.json` 的数据伸进了 central directory",
        ));
    }
    file.seek(SeekFrom::Start(entry.local_offset + 30))
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let mut name_at_local = vec![0u8; local_name_len];
    file.read_exact(&mut name_at_local)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    if name_at_local != entry.name.as_bytes() {
        return Err(container_error(
            path,
            "`project.json` 的本地文件头名字与 central directory 不一致",
        ));
    }
    file.seek(SeekFrom::Start(data_start))
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let mut bytes = vec![0u8; usize::try_from(entry.uncompressed_size).unwrap_or(usize::MAX)];
    file.read_exact(&mut bytes)
        .map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    let project: YebanProjectV1 = serde_json::from_slice(&bytes)
        .map_err(|error| container_error(path, &format!("`project.json` 解析失败: {error}")))?;
    project
        .check_readable()
        .map_err(|error| container_error(path, &format!("工程版本被拒绝: {error}")))?;
    Ok(project)
}

/// 拼一条与既有打开路径同款前缀的错误（`不是可读的工程容器`），
/// 让置灰行原因在日志与界面上保持一致的读法。
fn container_error(path: &Path, detail: &str) -> String {
    format!("`{}` 不是可读的工程容器: {detail}", path.display())
}

/// EOCD 的定长字段。
struct Eocd {
    disk_number: u16,
    central_disk: u16,
    entries_on_disk: u16,
    total_entries: u16,
    central_size: u32,
    central_offset: u32,
}

/// 在 ZIP 末尾的 tail 里找 EOCD，要求注释长度**恰好**顶到文件末尾
/// （否则尾部还有杂字节，central directory 的绝对偏移就不可信）。
fn find_eocd(tail: &[u8]) -> Option<(usize, Eocd)> {
    if tail.len() < 22 {
        return None;
    }
    for at in (0..=tail.len() - 22).rev() {
        if tail[at..at + 4] != ZIP_EOCD_SIGNATURE {
            continue;
        }
        let comment_len = usize::from(u16::from_le_bytes([tail[at + 20], tail[at + 21]]));
        if at + 22 + comment_len != tail.len() {
            continue;
        }
        return Some((
            at,
            Eocd {
                disk_number: u16::from_le_bytes([tail[at + 4], tail[at + 5]]),
                central_disk: u16::from_le_bytes([tail[at + 6], tail[at + 7]]),
                entries_on_disk: u16::from_le_bytes([tail[at + 8], tail[at + 9]]),
                total_entries: u16::from_le_bytes([tail[at + 10], tail[at + 11]]),
                central_size: u32::from_le_bytes([
                    tail[at + 12],
                    tail[at + 13],
                    tail[at + 14],
                    tail[at + 15],
                ]),
                central_offset: u32::from_le_bytes([
                    tail[at + 16],
                    tail[at + 17],
                    tail[at + 18],
                    tail[at + 19],
                ]),
            },
        ));
    }
    None
}

/// 一条 central directory 记录里清单阶段需要的字段。
struct CentralEntry {
    name: String,
    method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_offset: u64,
    /// 下一条记录的起点（相对 central directory 开头）。
    next_at: usize,
}

/// 解析 central directory 里第 `at` 字节起的一条记录（APPNOTE 4.3.12）。
fn parse_central_entry(central: &[u8], at: usize) -> Option<CentralEntry> {
    if central.len() < at + 46 || central[at..at + 4] != ZIP_CENTRAL_SIGNATURE {
        return None;
    }
    let method = u16::from_le_bytes([central[at + 10], central[at + 11]]);
    let compressed_size = u64::from(u32::from_le_bytes([
        central[at + 20],
        central[at + 21],
        central[at + 22],
        central[at + 23],
    ]));
    let uncompressed_size = u64::from(u32::from_le_bytes([
        central[at + 24],
        central[at + 25],
        central[at + 26],
        central[at + 27],
    ]));
    let name_len = usize::from(u16::from_le_bytes([central[at + 28], central[at + 29]]));
    let extra_len = usize::from(u16::from_le_bytes([central[at + 30], central[at + 31]]));
    let comment_len = usize::from(u16::from_le_bytes([central[at + 32], central[at + 33]]));
    let local_offset = u64::from(u32::from_le_bytes([
        central[at + 42],
        central[at + 43],
        central[at + 44],
        central[at + 45],
    ]));
    let name_end = at.checked_add(46)?.checked_add(name_len)?;
    if central.len() < name_end {
        return None;
    }
    let name = std::str::from_utf8(&central[at + 46..name_end])
        .ok()?
        .to_owned();
    let next_at = name_end.checked_add(extra_len)?.checked_add(comment_len)?;
    if central.len() < next_at {
        return None;
    }
    Some(CentralEntry {
        name,
        method,
        compressed_size,
        uncompressed_size,
        local_offset,
        next_at,
    })
}

/// 官方 demo 的清单条目（T-FIX-641）：**不读工程包**，卡片字段全部来自
/// 固定清单（标题 / 封面文件名）与同名旁挂 `<stem>.meta.json`
/// （作者 / 轨道数 / BPM / 小节 / 时长 / 曲风 / 专辑页字段）。
///
/// 与 [`load_demo_entry`] 的差别只有"元数据从哪来"：官方 demo 是
/// 40–269 MB 的整包，清单阶段不读整包（见 [`DEMO_METADATA_MAX_BYTES`] 的
/// 文档）。旁挂缺字段 ⇒ 留空/0，⛔ 不从文件名或封面猜内容。
fn load_official_demo_entry(
    path: &Path,
    spec: &crate::demo_download::DemoSpec,
    warnings: &mut Vec<String>,
) -> DemoEntry {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let (meta, meta_error) = match read_sidecar_meta(path, stem) {
        Ok(meta) => (meta, None),
        Err(message) => (DemoMeta::default(), Some(message)),
    };
    if let Some(message) = &meta_error {
        warnings.push(format!(
            "旁挂 meta `{}` 解析失败: {message}",
            path.display()
        ));
    }
    let cover = official_demo_cover(path, spec);
    // 只读文件元数据，不读整包；元数据拿不到时退回旁挂清单的体积。
    let size_bytes = std::fs::metadata(path)
        .ok()
        .map(|metadata| metadata.len())
        .or(meta.size_bytes);
    DemoEntry {
        path: path.to_path_buf(),
        title: spec.title.to_owned(),
        track_count: meta.track_count.unwrap_or(0),
        author: meta.author.clone(),
        genre: meta.genre.clone().or_else(|| Some(spec.genre.to_owned())),
        bpm: meta.bpm.unwrap_or(0.0),
        bars: meta.bars.unwrap_or(0),
        duration_secs: meta.duration_secs.unwrap_or(0.0),
        size_bytes,
        meta,
        meta_error,
        cover,
        download: Some(DemoDownloadState::Downloaded),
    }
}

/// 还没下载的官方 demo 卡片（T-FIX-951）：只来自固定清单，**不读包**。
///
/// `path` 指向下载落地后的正式路径，因此下载成功回调把 `download` 改成
/// `Downloaded` 之后，现有的「打开」臂无需改动就能直接打开播放；未下载时
/// 卡片带 `NotDownloaded`，界面给出下载入口而不是一个点了就报错的路径。
fn pending_official_demo_entry(
    spec: &crate::demo_download::DemoSpec,
    warnings: &mut Vec<String>,
) -> DemoEntry {
    let path = crate::demo_download::cached_project(&crate::demo_download::cache_root(), spec);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    // 还没下载时整包不可读；只有同名旁挂清单能提供字段与体积，缺就留空。
    let (meta, meta_error) = match read_sidecar_meta(&path, stem) {
        Ok(meta) => (meta, None),
        Err(message) => (DemoMeta::default(), Some(message)),
    };
    if let Some(message) = &meta_error {
        warnings.push(format!(
            "旁挂 meta `{}` 解析失败: {message}",
            path.display()
        ));
    }
    let track_count = meta.track_count.unwrap_or(0);
    let author = meta.author.clone();
    let genre = meta.genre.clone().or_else(|| Some(spec.genre.to_owned()));
    let bpm = meta.bpm.unwrap_or(0.0);
    let bars = meta.bars.unwrap_or(0);
    let duration_secs = meta.duration_secs.unwrap_or(0.0);
    let size_bytes = meta.size_bytes;
    let cover = official_demo_cover(&path, spec);
    DemoEntry {
        path,
        title: spec.title.to_owned(),
        track_count,
        author,
        genre,
        meta,
        meta_error,
        bpm,
        bars,
        duration_secs,
        size_bytes,
        cover,
        download: Some(DemoDownloadState::NotDownloaded),
    }
}

/// 全曲跨度实算：取全部轨道片段末端 tick 的最大值，按拍号换
/// 小节、按 bpm 换秒。无片段 ⇒ (0, 0.0)，「详情」里不列这两项。
fn demo_span(project: &YebanProjectV1) -> (usize, f64) {
    let end_tick = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .map(|clip| clip.start_tick.saturating_add(clip.duration_ticks))
        .max()
        .unwrap_or(0);
    // T-FIX-168：每小节 tick = PPQ × 4 × 分子 ÷ 分母。分母不是固定 4 —— 6/8 的一小节
    // 是 6 个八分音符（3 拍 × 2），按旧式「只乘分子」会算成 6 个四分音符 ⇒ 小节数减半。
    let numerator = u64::from(project.time_signature.numerator.max(1));
    let denominator = u64::from(project.time_signature.denominator.max(1));
    let ticks_per_bar = yeban_model::ids::PPQ
        .saturating_mul(4)
        .saturating_mul(numerator)
        / denominator;
    let bars = if ticks_per_bar == 0 {
        0
    } else {
        usize::try_from(end_tick.div_ceil(ticks_per_bar)).unwrap_or(usize::MAX)
    };
    let duration_secs = if project.bpm > 0.0 {
        end_tick as f64 / yeban_model::ids::PPQ as f64 / project.bpm * 60.0
    } else {
        0.0
    };
    (bars, duration_secs)
}

/// 作者名切法：容器 `author` 是自由文本注记，常把作者名与风格 /
/// 版本注记写在同一段里（《雨声太吵》实测为
/// `雨窗 · Rain-window Grunge-Pop（4:24 版）`）。专辑页的「作者」
/// 只取首个 `·` 之前的段并去两端空白；整段为空 ⇒ `None`
/// （详情不列作者行），⛔ 不从注记段里猜作者。
fn author_name(author: &str) -> Option<String> {
    author
        .split('·')
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// 旁挂 meta（实验）：容器没有的专辑页字段由工程同目录的
/// `<stem>.meta.json` 提供（`genre` / `released` / `description` /
/// `credits` / `copyright` / `license` / `website`，全部可选）。
/// 文件缺失 ⇒ 全 `None`（对应详情行不出现）；文件在但解析失败
/// ⇒ **响亮**报错并按全缺失处理，⛔ 不编造。字段不是非空字符串
/// ⇒ 按缺失处理。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DemoMeta {
    /// 曲风/风格（同时是卡片主面的曲风行来源）。
    pub genre: Option<String>,
    /// 发布日期（原文显示，如 `2026-11-20`）。
    pub released: Option<String>,
    /// 简介。
    pub description: Option<String>,
    /// 制作名单。
    pub credits: Option<String>,
    /// 版权声明。
    pub copyright: Option<String>,
    /// 许可协议。
    pub license: Option<String>,
    /// 作者网站（只展示 URL 文本）。
    pub website: Option<String>,
    /// 作者名（官方 demo 清单阶段不读容器，作者由此提供）。
    pub author: Option<String>,
    /// 非主总线轨道数（官方 demo 的卡片「详情」用）。
    pub track_count: Option<usize>,
    /// 工程速度（官方 demo 清单阶段不读容器，速度由此提供）。
    pub bpm: Option<f64>,
    /// 全曲小节数（官方 demo 清单阶段不读容器，跨度由此提供）。
    pub bars: Option<usize>,
    /// 全曲时长（秒）。
    pub duration_secs: Option<f64>,
    /// 工程包体积（字节；官方 demo 清单/旁挂可提供，缺失即 `None`，⛔ 不猜）。
    pub size_bytes: Option<u64>,
}

fn read_sidecar_meta(path: &Path, stem: &str) -> Result<DemoMeta, String> {
    let meta_path = path.with_file_name(format!("{stem}.meta.json"));
    // 文件**不存在** ⇒ 空 meta（"没写"不是失败）；存在但读不了 → Err。
    let text = match std::fs::read_to_string(&meta_path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DemoMeta::default());
        }
        Err(error) => {
            return Err(format!("`{}` 读不了: {error}", meta_path.display()));
        }
    };
    let field = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let integer = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|number| usize::try_from(number).ok())
    };
    let number = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .filter(|number| number.is_finite() && *number >= 0.0)
    };
    let bytes = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .filter(|number| *number > 0)
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) => Ok(DemoMeta {
            genre: field(&value, "genre"),
            released: field(&value, "released"),
            description: field(&value, "description"),
            credits: field(&value, "credits"),
            copyright: field(&value, "copyright"),
            license: field(&value, "license"),
            website: field(&value, "website"),
            author: field(&value, "author").and_then(|name| author_name(&name)),
            track_count: integer(&value, "trackCount"),
            bpm: number(&value, "bpm"),
            bars: integer(&value, "bars"),
            duration_secs: number(&value, "durationSecs"),
            size_bytes: bytes(&value, "sizeBytes"),
        }),
        Err(error) => {
            eprintln!(
                "startup-chooser: 旁挂 meta `{}` 解析失败: {error}",
                meta_path.display()
            );
            Err(format!("`{}` 解析失败: {error}", meta_path.display()))
        }
    }
}

/// 从磁盘真实加载一份文件型 demo 的完整归档（打开语义用）。
///
/// # Errors
///
/// 文件读不了或容器不合法时返回写明原因的错误，调用方走既有
/// fail 回执路径响亮报错。
pub fn load_file_demo_archive(
    path: &Path,
) -> Result<yeban_model::container::ProjectArchive, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("`{}` 读不了: {error}", path.display()))?;
    read_project_container(&bytes, &ContainerLimits::default())
        .map_err(|error| format!("`{}` 不是可读的工程容器: {error}", path.display()))
}

// ---------------------------------------------------------------------------
// 行模型（分组列表形态，与模板选择器同款：标题行与条目行同列）
// ---------------------------------------------------------------------------

/// 选择器内容区的一行种类。`code()` 是 .slint 侧的整数编码
/// （`StartupChooserRow.kind`），两处必须同值，判据对账。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChooserRowKind {
    /// 一级分组标题（模板的曲风）。
    StyleHeader,
    /// 二级分组标题（模板的子曲风）。
    SubstyleHeader,
    /// 条目行（可点；`entry_index` 有效）。
    Entry,
}

impl ChooserRowKind {
    /// .slint 侧的整数编码。
    #[must_use]
    pub fn code(self) -> i32 {
        match self {
            ChooserRowKind::StyleHeader => 0,
            ChooserRowKind::SubstyleHeader => 1,
            ChooserRowKind::Entry => 2,
        }
    }
}

/// 演示卡片「详情」展开区里的一行：标签（弱化显示）+ 值。
/// 只由 [`demo_detail_rows`] 产出（专辑页顺序、有数据才有行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoDetailRow {
    /// 字段标签（九语闭集，见 [`detail_field_label`]）。
    pub label: String,
    /// 字段值（实读实算 / 旁挂原文）。
    pub value: String,
}

/// 选择器内容区的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChooserRow {
    /// 行种类。
    pub kind: ChooserRowKind,
    /// 主文字（条目名 / 分组名）。
    pub label: String,
    /// 副文字（路径＋时间 / 轨道数；标题行为空）。
    pub detail: String,
    /// 曲风/风格（只演示条目有；其余行为空串）。
    pub genre: String,
    /// 弱化速度行（如 `129 BPM`；只演示条目有，其余行为空串）。
    pub bpm_label: String,
    /// 体积行（如 `12.3 MB`；体积未知时为空串，⛔ 不显示假数）。
    pub size_label: String,
    /// 「详情」展开文本（`details` 行的纯文本拼法，供无障碍标签；
    /// 只演示条目有，其余行为空串）。
    pub details: String,
    /// 「详情」展开区的带标签行（专辑页构成，只演示条目有）。
    pub detail_rows: Vec<DemoDetailRow>,
    /// 展开区高度估算（px，界面层据此把卡片长高；非演示行 0）。
    pub details_height_px: u32,
    /// 同一展开区在唱片架紧凑卡里的高度估算（px；值列窄、折行多，
    /// 故大于 details_height_px；非演示行 0）。堆叠信息块不用它。
    pub details_height_compact_px: u32,
    /// 「详情」入口是否可用。待下载官方 demo 尚未读包，没有任何可展示
    /// 的字段；置 false 让界面禁用入口，⛔ 不用 0 占位冒充详情。其余
    /// 条目保持既有语义（含已下载/文件 demo）。
    pub details_available: bool,
    /// 条目行指向其分类数据表的下标；标题行为 `None`。
    pub entry_index: Option<usize>,
    /// 条目是否可点（最近条目文件已不存在 ⇒ false；标题行恒 false）。
    pub enabled: bool,
    /// 封面图路径（只有文件型 demo 条目有；其余行一律 `None`）。
    pub cover: Option<PathBuf>,
    /// 封面加载失败的可读原因（卡片上的徽标用；成功 / 无封面时 `None`）。
    /// T-FIX-2003114：预置封面缺失 / 坏图必须在上层看得见，⛔ 不静默占位。
    pub cover_error: Option<String>,
    /// 官方 demo 的下载态（T-FIX-951），随行灌给 Slint 卡片/面板；其余行 `None`。
    pub download: Option<DemoDownloadState>,
}

fn header(kind: ChooserRowKind, label: String) -> ChooserRow {
    ChooserRow {
        kind,
        label,
        detail: String::new(),
        genre: String::new(),
        bpm_label: String::new(),
        size_label: String::new(),
        details: String::new(),
        detail_rows: Vec::new(),
        details_height_px: 0,
        details_height_compact_px: 0,
        details_available: false,
        entry_index: None,
        enabled: false,
        cover: None,
        cover_error: None,
        download: None,
    }
}

/// 搜索串的子串匹配（T-FIX-293）：空串命中全部；非空时不区分大小写、子串匹配。
#[must_use]
fn query_matches(haystack: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || haystack.to_lowercase().contains(&query)
}

/// 「最近」分类的行模型：一条一工程，副文字 = 路径 + 相对时间；
/// 文件已不存在的条目副文字换成「文件已不存在」，且不可点。
#[must_use]
pub fn recent_rows(entries: &[RecentEntry], lang: Language, now_ms: u64) -> Vec<ChooserRow> {
    recent_rows_matching(entries, lang, now_ms, "")
}

/// [`recent_rows`] 的带搜索过滤版（T-FIX-293）：只放名字或路径命中 `query` 的条目；
/// `entry_index` 仍是**全量最近清单**的下标（宿主按它打开文件），⛔ 不因过滤重排。
#[must_use]
pub fn recent_rows_matching(
    entries: &[RecentEntry],
    lang: Language,
    now_ms: u64,
    query: &str,
) -> Vec<ChooserRow> {
    let mut rows = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if !query_matches(&format!("{} {}", entry.name, entry.path.display()), query) {
            continue;
        }
        let detail = if entry.exists {
            format!(
                "{} · {}",
                entry.path.display(),
                relative_time_label(lang, now_ms, entry.opened_at_unix_ms)
            )
        } else {
            format!("{} · {}", entry.path.display(), missing_file_label(lang))
        };
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: entry.name.clone(),
            detail,
            genre: String::new(),
            bpm_label: String::new(),
            size_label: String::new(),
            details: String::new(),
            detail_rows: Vec::new(),
            details_height_px: 0,
            details_height_compact_px: 0,
            details_available: false,
            entry_index: Some(index),
            enabled: entry.exists,
            cover: None,
            cover_error: None,
            download: None,
        });
    }
    rows
}

/// 「演示工程」分类的行模型（唱片架卡片口径，Wang 2026-11-23
/// 定）：主面只留标题、曲风与弱化的 BPM；专辑页字段只进「详情」
/// 展开区（带标签行，见 [`demo_detail_rows`]），⛔ 不上主面。
#[must_use]
pub fn demo_rows(entries: &[DemoEntry], lang: Language) -> Vec<ChooserRow> {
    demo_rows_matching(entries, lang, "")
}

/// [`demo_rows`] 的带搜索过滤版（T-FIX-293）：只放标题或曲风命中 `query` 的条目；
/// `entry_index` 仍是**全量演示清单**的下标（宿主按它打开文件），⛔ 不因过滤重排。
#[must_use]
pub fn demo_rows_matching(entries: &[DemoEntry], lang: Language, query: &str) -> Vec<ChooserRow> {
    demo_rows_matching_with_blocked(entries, &[], false, lang, query)
}

/// [`demo_rows_matching`] 的带"未进清单条目"版：正常条目之后追加每条
/// [`BlockedDemo`] 的置灰行（`enabled = false` ⇒ 界面层点不动、不给打开
/// 回调），副文字写原因，`entry_index = None`（没有可打开的下标）。
/// 搜索同样过滤这些行（按显示名 + 原因），⛔ 不让坏条目从搜索里消失。
#[must_use]
pub fn demo_rows_matching_with_blocked(
    entries: &[DemoEntry],
    blocked: &[BlockedDemo],
    loading: bool,
    lang: Language,
    query: &str,
) -> Vec<ChooserRow> {
    let mut rows = demo_rows_matching_entries(entries, lang, query);
    for blocked_entry in blocked {
        if !query_matches(
            &format!("{} {}", blocked_entry.label, blocked_entry.reason),
            query,
        ) {
            continue;
        }
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: blocked_entry.label.clone(),
            detail: blocked_entry.reason.clone(),
            genre: String::new(),
            bpm_label: String::new(),
            size_label: String::new(),
            details: blocked_entry.reason.clone(),
            detail_rows: Vec::new(),
            details_height_px: 0,
            details_height_compact_px: 0,
            details_available: false,
            entry_index: None,
            enabled: false,
            cover: None,
            cover_error: None,
            download: None,
        });
    }
    // 后台扫描未完成 ⇒ 末尾一条置灰的"正在扫描演示…"（先出骨架、后回填）。
    // ⛔ 不把它做成可点条目，也不冒充一条真 demo；`entry_index = None`。
    if loading {
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: demo_scanning_label(lang).to_owned(),
            detail: String::new(),
            genre: String::new(),
            bpm_label: String::new(),
            size_label: String::new(),
            details: String::new(),
            detail_rows: Vec::new(),
            details_height_px: 0,
            details_height_compact_px: 0,
            details_available: false,
            entry_index: None,
            enabled: false,
            cover: None,
            cover_error: None,
            download: None,
        });
    }
    rows
}

fn demo_rows_matching_entries(
    entries: &[DemoEntry],
    lang: Language,
    query: &str,
) -> Vec<ChooserRow> {
    let mut rows = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if !query_matches(
            &format!(
                "{} {}",
                entry.title,
                entry.genre.clone().unwrap_or_default()
            ),
            query,
        ) {
            continue;
        }
        let details_available = !matches!(
            entry.download.as_ref(),
            Some(
                DemoDownloadState::NotDownloaded
                    | DemoDownloadState::Downloading { .. }
                    | DemoDownloadState::Failed(_)
            )
        ) || entry.cover.failure().is_some();
        let detail_rows = if details_available {
            demo_detail_rows(lang, entry)
        } else {
            Vec::new()
        };
        let cover_error = entry.cover.failure().map(|reason| {
            format!(
                "{}: {reason}",
                detail_field_label(lang, DetailField::CoverError)
            )
        });
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: entry.title.clone(),
            detail: String::new(),
            genre: entry.genre.clone().unwrap_or_default(),
            bpm_label: bpm_label(entry.bpm),
            size_label: entry.size_bytes.map_or_else(String::new, human_bytes),
            details: detail_rows
                .iter()
                .map(|row| format!("{} {}", row.label, row.value))
                .collect::<Vec<_>>()
                .join("\n"),
            details_height_px: detail_rows_height_px(&detail_rows, 28),
            details_height_compact_px: detail_rows_height_px(&detail_rows, 7),
            details_available,
            detail_rows,
            entry_index: Some(index),
            enabled: true,
            cover: match &entry.cover {
                DemoCover::Ready(path) => Some(path.clone()),
                _ => None,
            },
            cover_error,
            download: entry.download.clone(),
        });
    }
    rows
}

/// 卡片上的弱化速度行（语言中立写法：整数不带小数尾巴）。
#[must_use]
pub fn bpm_label(bpm: f64) -> String {
    if bpm.fract().abs() < f64::EPSILON {
        format!("{bpm:.0} BPM")
    } else {
        format!("{bpm:.1} BPM")
    }
}

/// 详情字段（专辑详情页的构成与顺序，Wang 2026-11-23 定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailField {
    Author,
    Genre,
    Released,
    Duration,
    Size,
    Bars,
    Tracks,
    Description,
    Credits,
    Copyright,
    License,
    Website,
    /// 封面读不了（T-FIX-541；只在解码失败时出现，⛔ 没有封面不列）。
    CoverError,
}

/// 详情字段标签（九语闭集；时长 / 小节 / 轨道的词根与
/// [`duration_label`] / [`bars_label`] / [`tracks_label`] 同源）。
/// ⚠ 非中文译文按既有词汇拼成，未经专业复核（实验口径）。
fn detail_field_label(lang: Language, field: DetailField) -> &'static str {
    use DetailField as F;
    use Language as L;
    match (lang, field) {
        (L::ZhCn, F::Author) => "作者",
        (L::ZhCn, F::Genre) => "曲风",
        (L::ZhCn, F::Released) => "发布日期",
        (L::ZhCn, F::Duration) => "时长",
        (L::ZhCn, F::Size) => "体积",
        (L::ZhCn, F::Bars) => "小节数",
        (L::ZhCn, F::Tracks) => "轨道数",
        (L::ZhCn, F::Description) => "简介",
        (L::ZhCn, F::Credits) => "制作名单",
        (L::ZhCn, F::Copyright) => "版权声明",
        (L::ZhCn, F::License) => "许可协议",
        (L::ZhCn, F::Website) => "作者网站",
        (L::ZhCn, F::CoverError) => "封面读不了",
        (L::EnUs, F::Author) => "Author",
        (L::EnUs, F::Genre) => "Genre",
        (L::EnUs, F::Released) => "Release date",
        (L::EnUs, F::Duration) => "Length",
        (L::EnUs, F::Size) => "Size",
        (L::EnUs, F::Bars) => "Bars",
        (L::EnUs, F::Tracks) => "Tracks",
        (L::EnUs, F::Description) => "About",
        (L::EnUs, F::Credits) => "Credits",
        (L::EnUs, F::Copyright) => "Copyright",
        (L::EnUs, F::License) => "License",
        (L::EnUs, F::Website) => "Website",
        (L::EnUs, F::CoverError) => "Cover unreadable",
        (L::FrFr, F::Author) => "Artiste",
        (L::FrFr, F::Genre) => "Genre",
        (L::FrFr, F::Released) => "Date de sortie",
        (L::FrFr, F::Duration) => "Durée",
        (L::FrFr, F::Size) => "Taille",
        (L::FrFr, F::Bars) => "Mesures",
        (L::FrFr, F::Tracks) => "Pistes",
        (L::FrFr, F::Description) => "Présentation",
        (L::FrFr, F::Credits) => "Crédits",
        (L::FrFr, F::Copyright) => "Droits d'auteur",
        (L::FrFr, F::License) => "Licence",
        (L::FrFr, F::Website) => "Site web",
        (L::FrFr, F::CoverError) => "Couverture illisible",
        (L::EsEs, F::Author) => "Artista",
        (L::EsEs, F::Genre) => "Género",
        (L::EsEs, F::Released) => "Fecha de lanzamiento",
        (L::EsEs, F::Duration) => "Duración",
        (L::EsEs, F::Size) => "Tamaño",
        (L::EsEs, F::Bars) => "Compases",
        (L::EsEs, F::Tracks) => "Pistas",
        (L::EsEs, F::Description) => "Sinopsis",
        (L::EsEs, F::Credits) => "Créditos",
        (L::EsEs, F::Copyright) => "Derechos de autor",
        (L::EsEs, F::License) => "Licencia",
        (L::EsEs, F::Website) => "Sitio web",
        (L::EsEs, F::CoverError) => "Portada ilegible",
        (L::PtBr, F::Author) => "Artista",
        (L::PtBr, F::Genre) => "Gênero",
        (L::PtBr, F::Released) => "Data de lançamento",
        (L::PtBr, F::Duration) => "Duração",
        (L::PtBr, F::Size) => "Tamanho",
        (L::PtBr, F::Bars) => "Compassos",
        (L::PtBr, F::Tracks) => "Faixas",
        (L::PtBr, F::Description) => "Sinopse",
        (L::PtBr, F::Credits) => "Créditos",
        (L::PtBr, F::Copyright) => "Direitos autorais",
        (L::PtBr, F::License) => "Licença",
        (L::PtBr, F::Website) => "Site",
        (L::PtBr, F::CoverError) => "Capa ilegível",
        (L::JaJp, F::Author) => "アーティスト",
        (L::JaJp, F::Genre) => "ジャンル",
        (L::JaJp, F::Released) => "リリース日",
        (L::JaJp, F::Duration) => "長さ",
        (L::JaJp, F::Size) => "サイズ",
        (L::JaJp, F::Bars) => "小節",
        (L::JaJp, F::Tracks) => "トラック",
        (L::JaJp, F::Description) => "紹介",
        (L::JaJp, F::Credits) => "クレジット",
        (L::JaJp, F::Copyright) => "著作権",
        (L::JaJp, F::License) => "ライセンス",
        (L::JaJp, F::Website) => "ウェブサイト",
        (L::JaJp, F::CoverError) => "カバーを読み込めません",
        (L::KoKr, F::Author) => "아티스트",
        (L::KoKr, F::Genre) => "장르",
        (L::KoKr, F::Released) => "발매일",
        (L::KoKr, F::Duration) => "길이",
        (L::KoKr, F::Size) => "크기",
        (L::KoKr, F::Bars) => "마디",
        (L::KoKr, F::Tracks) => "트랙",
        (L::KoKr, F::Description) => "소개",
        (L::KoKr, F::Credits) => "크레딧",
        (L::KoKr, F::Copyright) => "저작권",
        (L::KoKr, F::License) => "라이선스",
        (L::KoKr, F::Website) => "웹사이트",
        (L::KoKr, F::CoverError) => "커버를 읽을 수 없음",
        (L::RuRu, F::Author) => "Автор",
        (L::RuRu, F::Genre) => "Жанр",
        (L::RuRu, F::Released) => "Дата выпуска",
        (L::RuRu, F::Duration) => "Длительность",
        (L::RuRu, F::Size) => "Размер",
        (L::RuRu, F::Bars) => "Такты",
        (L::RuRu, F::Tracks) => "Дорожки",
        (L::RuRu, F::Description) => "Аннотация",
        (L::RuRu, F::Credits) => "Создатели",
        (L::RuRu, F::Copyright) => "Авторские права",
        (L::RuRu, F::License) => "Лицензия",
        (L::RuRu, F::Website) => "Сайт",
        (L::RuRu, F::CoverError) => "Обложку не удалось прочитать",
        (L::DeDe, F::Author) => "Künstler",
        (L::DeDe, F::Genre) => "Genre",
        (L::DeDe, F::Released) => "Veröffentlichungsdatum",
        (L::DeDe, F::Duration) => "Dauer",
        (L::DeDe, F::Size) => "Größe",
        (L::DeDe, F::Bars) => "Takte",
        (L::DeDe, F::Tracks) => "Spuren",
        (L::DeDe, F::Description) => "Kurzbeschreibung",
        (L::DeDe, F::Credits) => "Mitwirkende",
        (L::DeDe, F::Copyright) => "Urheberrecht",
        (L::DeDe, F::License) => "Lizenz",
        (L::DeDe, F::Website) => "Website",
        (L::DeDe, F::CoverError) => "Cover nicht lesbar",
    }
}

/// 卡片「详情」展开区的带标签行（专辑详情页口径，Wang
/// 2026-11-23 定）：按 作者 / 曲风 / 发布日期 / 时长 / 小节数 /
/// 轨道数 / 简介 / 制作名单 / 版权声明 / 许可协议 / 作者网站 的
/// 顺序排列，**有数据才出现该行**，无数据整行不出现、不留空
/// 占位。数据来源：作者与时长 / 小节数 / 轨道数是容器实读实算；
/// 其余字段容器没有，统一走旁挂 meta（见 [`DemoMeta`]）。
#[must_use]
pub fn demo_detail_rows(lang: Language, entry: &DemoEntry) -> Vec<DemoDetailRow> {
    let mut rows: Vec<DemoDetailRow> = Vec::new();
    let mut push = |field: DetailField, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            rows.push(DemoDetailRow {
                label: detail_field_label(lang, field).to_owned(),
                value,
            });
        }
    };
    push(DetailField::Author, entry.author.clone());
    push(DetailField::Genre, entry.genre.clone());
    push(DetailField::Released, entry.meta.released.clone());
    if entry.duration_secs > 0.0 {
        push(
            DetailField::Duration,
            Some(duration_clock(entry.duration_secs)),
        );
    }
    push(DetailField::Size, entry.size_bytes.map(human_bytes));
    if entry.bars > 0 {
        push(DetailField::Bars, Some(entry.bars.to_string()));
    }
    push(DetailField::Tracks, Some(entry.track_count.to_string()));
    push(DetailField::Description, entry.meta.description.clone());
    push(DetailField::Credits, entry.meta.credits.clone());
    push(DetailField::Copyright, entry.meta.copyright.clone());
    push(DetailField::License, entry.meta.license.clone());
    push(DetailField::Website, entry.meta.website.clone());
    // ⭐ T-FIX-541：封面解码失败必须在详情里看得见（⛔ 只写默认关闭的 module 回执）。
    push(
        DetailField::CoverError,
        entry.cover.failure().map(str::to_owned),
    );
    if let Some(error) = entry.meta_error.clone() {
        rows.push(DemoDetailRow {
            label: meta_error_label(lang).to_owned(),
            value: error,
        });
    }
    rows
}

/// 「详情」里 meta 读失败那一行的字段标签（九语闭集）。
fn meta_error_label(lang: Language) -> &'static str {
    match lang {
        Language::ZhCn => "meta 读失败",
        Language::EnUs => "meta read failed",
        Language::FrFr => "échec de lecture du meta",
        Language::EsEs => "fallo de lectura de meta",
        Language::PtBr => "falha ao ler o meta",
        Language::JaJp => "meta の読み込み失敗",
        Language::KoKr => "meta 읽기 실패",
        Language::RuRu => "ошибка чтения meta",
        Language::DeDe => "Meta-Lesefehler",
    }
}

/// 后台扫描未完成时演示分类末尾那行置灰提示（九语闭集）。
fn demo_scanning_label(lang: Language) -> &'static str {
    match lang {
        Language::ZhCn => "正在扫描演示…",
        Language::EnUs => "Scanning demos…",
        Language::FrFr => "Analyse des démos…",
        Language::EsEs => "Analizando demos…",
        Language::PtBr => "Analisando demos…",
        Language::JaJp => "デモをスキャン中…",
        Language::KoKr => "데모 스캔 중…",
        Language::RuRu => "Сканирование демо…",
        Language::DeDe => "Demos werden geprüft…",
    }
}

/// 展开区高度估算（px，界面层据此把卡片长高、本行架板与下方
/// 专辑下移）：与 .slint 侧展开区的版式常数对账——分界线 1 +
/// 线后间距 4 + 每行（估算行数 × 18）+ 行间距 4 × (n − 1) +
/// 底部留白 10。值列可用宽决定每行容纳的窄字单位数：
/// 248 宽的卡 / 堆叠信息块是 248 − 标签列 72 − 间距 8 = 168px、
/// 每行约 28 个窄字单位；唱片架紧凑卡是 122 − 72 − 8 = 42px、
/// 每行约 7 个窄字单位。12px 字体的字宽估算：宽字（CJK 等）
/// 12px、窄字 6px。估算偏大只多留白、偏小会裁字，宁可略偏大。
fn detail_rows_height_px(rows: &[DemoDetailRow], units_per_line: u32) -> u32 {
    if rows.is_empty() {
        return 0;
    }
    let mut total: u32 = 1 + 4 + 10;
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            total += 4;
        }
        let units: u32 = row
            .value
            .chars()
            .map(|c| if is_wide_char(c) { 2 } else { 1 })
            .sum();
        let lines = units.max(1).div_ceil(units_per_line.max(1));
        total += lines * 18;
    }
    total
}

/// 字宽估算用的宽字判定（CJK 表意 / 假名 / 谚文 / 全角段）。
fn is_wide_char(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{11FF}'   // 谚文字母
        | '\u{2E80}'..='\u{9FFF}' // CJK 部首 / 假名 / 表意
        | '\u{A000}'..='\u{A4CF}' // 彝文
        | '\u{AC00}'..='\u{D7A3}' // 谚文音节
        | '\u{F900}'..='\u{FAFF}' // CJK 兼容表意
        | '\u{FF00}'..='\u{FF60}' // 全角形
        | '\u{20000}'..='\u{2FA1F}')
}

/// 时长时钟写法（`4:32`，语言中立；带标签的整句见
/// [`duration_label`]）。
#[must_use]
pub fn duration_clock(secs: f64) -> String {
    let total = secs.round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// 「N 小节」（演示条目「详情」，九语闭集）。
#[must_use]
pub fn bars_label(lang: Language, count: usize) -> String {
    match lang {
        Language::ZhCn => format!("{count} 小节"),
        Language::EnUs => format!("{count} bars"),
        Language::FrFr => format!("{count} mesures"),
        Language::EsEs => format!("{count} compases"),
        Language::PtBr => format!("{count} compassos"),
        Language::JaJp => format!("{count} 小節"),
        Language::KoKr => format!("{count}마디"),
        Language::RuRu => format!("тактов: {count}"),
        Language::DeDe => format!("{count} Takte"),
    }
}

/// 「时长 M:SS」（演示条目「详情」，九语闭集；时分秒写法语言中立）。
#[must_use]
pub fn duration_label(lang: Language, secs: f64) -> String {
    let clock = duration_clock(secs);
    match lang {
        Language::ZhCn => format!("时长 {clock}"),
        Language::EnUs => format!("Length {clock}"),
        Language::FrFr => format!("Durée {clock}"),
        Language::EsEs => format!("Duración {clock}"),
        Language::PtBr => format!("Duração {clock}"),
        Language::JaJp => format!("長さ {clock}"),
        Language::KoKr => format!("길이 {clock}"),
        Language::RuRu => format!("длительность {clock}"),
        Language::DeDe => format!("Dauer {clock}"),
    }
}

/// 模板分类（工厂 / 我的）的行模型：只取该来源的条目，按
/// 曲风 → 子曲风 分组；`entry_index` 是**全量模板清单**的下标
/// （与 [`crate::templates::build_chooser_rows`] 同口径，宿主持
/// 有的那一份清单就是全量清单）。
#[must_use]
pub fn template_rows(entries: &[TemplateEntry], source: TemplateSource) -> Vec<ChooserRow> {
    // 空串不过滤，`lang` 不会被查（见 `entry_matches_query` 的短路）。
    template_rows_matching(entries, source, Language::ZhCn, "")
}

/// [`template_rows`] 的带搜索过滤版（T-FIX-293）：只放来源 / 曲风 / 子曲风 / 模板名
/// 命中 `query` 的条目（匹配口径与模板选择器同款，见
/// [`crate::templates::entry_matches_query`]）；分组标题只在它名下出现第一条
/// 命中条目时才出现；`entry_index` 仍是**全量模板清单**的下标，⛔ 不因过滤重排。
#[must_use]
pub fn template_rows_matching(
    entries: &[TemplateEntry],
    source: TemplateSource,
    lang: Language,
    query: &str,
) -> Vec<ChooserRow> {
    let mut rows = Vec::new();
    let mut current_style: Option<&str> = None;
    let mut current_substyle: Option<&str> = None;
    for (index, entry) in entries.iter().enumerate() {
        if entry.source != source {
            continue;
        }
        if !crate::templates::entry_matches_query(entry, lang, query) {
            continue;
        }
        if current_style != Some(entry.style.as_str()) {
            rows.push(header(ChooserRowKind::StyleHeader, entry.style.clone()));
            current_style = Some(entry.style.as_str());
            current_substyle = None;
        }
        if current_substyle != Some(entry.substyle.as_str()) {
            rows.push(header(
                ChooserRowKind::SubstyleHeader,
                entry.substyle.clone(),
            ));
            current_substyle = Some(entry.substyle.as_str());
        }
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: entry.name.clone(),
            detail: entry.invalid_reason.clone().unwrap_or_default(),
            genre: String::new(),
            bpm_label: String::new(),
            size_label: String::new(),
            details: String::new(),
            detail_rows: Vec::new(),
            details_height_px: 0,
            details_height_compact_px: 0,
            details_available: false,
            entry_index: Some(index),
            enabled: entry.valid,
            cover: None,
            cover_error: None,
            download: None,
        });
    }
    rows
}

/// [`template_rows_matching`] ＋ 模板扫描诊断行（T-ISS-MWXZ1PQZ）。
///
/// 诊断行是置灰的普通条目行：`entry_index = None`（不可打开），`detail`
/// 原样写扫描器给的路径 / 原因。正常条目仍按原序在前。
#[must_use]
pub fn template_rows_matching_with_diagnostics(
    entries: &[TemplateEntry],
    diagnostics: &[String],
    source: TemplateSource,
    lang: Language,
    query: &str,
) -> Vec<ChooserRow> {
    let mut rows = template_rows_matching(entries, source, lang, query);
    for diagnostic in diagnostics {
        rows.push(ChooserRow {
            kind: ChooserRowKind::Entry,
            label: template_scan_warning_label(lang).to_owned(),
            detail: diagnostic.clone(),
            genre: String::new(),
            bpm_label: String::new(),
            size_label: String::new(),
            details: String::new(),
            detail_rows: Vec::new(),
            details_height_px: 0,
            details_height_compact_px: 0,
            details_available: false,
            entry_index: None,
            enabled: false,
            cover: None,
            cover_error: None,
            download: None,
        });
    }
    rows
}

fn template_scan_warning_label(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "模板扫描警告",
        EnUs => "Template scan warning",
        FrFr => "Avertissement d'analyse des modèles",
        EsEs => "Advertencia de escaneo de plantillas",
        PtBr => "Aviso de varredura de modelos",
        JaJp => "テンプレート走査の警告",
        KoKr => "템플릿 스캔 경고",
        RuRu => "Предупреждение сканирования шаблонов",
        DeDe => "Vorlagen-Scanwarnung",
    }
}

// ---------------------------------------------------------------------------
// 新建工程（Empty Project + Details）
// ---------------------------------------------------------------------------

/// 新建工程的 Details（全部是工程模型里的真实字段，见模块文档）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NewProjectDetails {
    /// 速度（BPM，20.0..=999.0）。
    pub bpm: f64,
    /// 调号；`None` = 无调号（规范空工程的出厂态）。
    pub key_signature: Option<KeySignature>,
    /// 拍号。
    pub time_signature: TimeSignature,
    /// 采样率。
    pub sample_rate: SampleRate,
}

impl NewProjectDetails {
    /// 从一份工程读出 Details 初值（生产装配喂规范空工程，于是
    /// 「不改 Details」与既有空工程逐字段一致）。
    #[must_use]
    pub fn from_project(project: &YebanProjectV1) -> Self {
        Self {
            bpm: project.bpm,
            key_signature: project.key_signature,
            time_signature: project.time_signature,
            sample_rate: project.audio_config.sample_rate,
        }
    }

    /// 把字段钳回模型合法域（界面输入是自由文本/步进，越界值在
    /// 这里收口，⛔ 不把非法值写进工程）。
    #[must_use]
    pub fn sanitized(self) -> Self {
        let mut out = self;
        out.bpm = if out.bpm.is_finite() {
            out.bpm.clamp(20.0, 999.0)
        } else {
            120.0
        };
        out.time_signature.numerator = out.time_signature.numerator.clamp(1, 32);
        if ![1, 2, 4, 8, 16, 32].contains(&out.time_signature.denominator) {
            out.time_signature.denominator = 4;
        }
        if let Some(key) = &mut out.key_signature {
            key.sharps_flats = key.sharps_flats.clamp(-7, 7);
        }
        out
    }

    /// 检查 Details 是否在模型合法域内；越界时**响亮**返回原因，
    /// 交给启动选择器留在 Details 页显示，而不是静默钳值。
    ///
    /// 与 [`Self::sanitized`] 的分工：`sanitized` 仍是防御性收口（供
    /// 程序内部兜底），用户输入的路径必须先过这里。
    ///
    /// # Errors
    ///
    /// 速度非有限 / 越出 20–999、拍号越界或分母不在 `1/2/4/8/16/32`、
    /// 调号升降号越出 −7..=7。
    pub fn validate(&self) -> Result<Self, String> {
        if !self.bpm.is_finite() {
            return Err(format!(
                "速度「{}」不是有限数值，请输入 20–999 的数字",
                self.bpm
            ));
        }
        if !(20.0..=999.0).contains(&self.bpm) {
            return Err(format!(
                "速度「{}」超出允许范围 20–999，新工程没有创建",
                self.bpm
            ));
        }
        if !(1..=32).contains(&self.time_signature.numerator) {
            return Err(format!(
                "拍号分子「{}」超出 1–32，新工程没有创建",
                self.time_signature.numerator
            ));
        }
        if ![1, 2, 4, 8, 16, 32].contains(&self.time_signature.denominator) {
            return Err(format!(
                "拍号分母「{}」不在 1/2/4/8/16/32 之内，新工程没有创建",
                self.time_signature.denominator
            ));
        }
        if let Some(key) = &self.key_signature
            && !(-7..=7).contains(&key.sharps_flats)
        {
            return Err(format!(
                "调号升降号「{}」超出 −7..=7，新工程没有创建",
                key.sharps_flats
            ));
        }
        Ok(*self)
    }

    /// 按 Details 构造一份新工程：以规范空工程为底（0 轨 + 主
    /// 总线），覆盖四个字段，记下创建时间。其余字段与空工程
    /// 逐一相同（标题、种子、元数据口径都不另发明）。
    #[must_use]
    pub fn build_project(&self, now_ms: u64) -> YebanProjectV1 {
        let details = self.sanitized();
        let mut project = yeban_model::samples::default_project();
        project.bpm = details.bpm;
        project.key_signature = details.key_signature;
        project.time_signature = details.time_signature;
        project.audio_config.sample_rate = details.sample_rate;
        project.record_creation_time(now_ms);
        project
    }
}

/// 调号步进表的长度：`None`（无调号）+ 大调 15 + 小调 15。
pub const KEY_CHOICE_COUNT: i32 = 31;

/// 调号步进下标 → 调号：0 = 无调号；1..=15 = 大调（升降号
/// −7..=7）；16..=30 = 小调（升降号 −7..=7）。界外落回 `None`。
#[must_use]
pub fn key_choice(index: i32) -> Option<KeySignature> {
    match index {
        1..=15 => Some(KeySignature {
            sharps_flats: (index - 8) as i8,
            is_minor: false,
        }),
        16..=30 => Some(KeySignature {
            sharps_flats: (index - 23) as i8,
            is_minor: true,
        }),
        _ => None,
    }
}

/// 调号 → 步进下标（[`key_choice`] 的逆）。
#[must_use]
pub fn key_choice_index(key: Option<KeySignature>) -> i32 {
    match key {
        None => 0,
        Some(key) if key.is_minor => i32::from(key.sharps_flats.clamp(-7, 7)) + 23,
        Some(key) => i32::from(key.sharps_flats.clamp(-7, 7)) + 8,
    }
}

/// 下一格调号：`key_choice` 步进表的下一项（越过末格回绕）。界面点击只回送这一格
/// 的稳定身份，⛔ 不再由界面写死“C Minor → D Dorian → F Major”三连候选。
#[must_use]
pub fn next_key_choice(key: Option<KeySignature>) -> Option<KeySignature> {
    key_choice((key_choice_index(key) + 1).rem_euclid(KEY_CHOICE_COUNT))
}

/// 大调根音名（按升降号数查表，标准调号表）。
const MAJOR_ROOTS: [&str; 15] = [
    "C♭", "G♭", "D♭", "A♭", "E♭", "B♭", "F", "C", "G", "D", "A", "E", "B", "F♯", "C♯",
];
/// 小调根音名（按升降号数查表，标准调号表）。
const MINOR_ROOTS: [&str; 15] = [
    "A♭", "E♭", "B♭", "F", "C", "G", "D", "A", "E", "B", "F♯", "C♯", "G♯", "D♯", "A♯",
];

/// 调号的显示名（九语闭集）：无调号显示「—」；有调号显示
/// 「根音 + 大调/小调词」。根音名是记谱符号（各语言同形），只有
/// 大/小调词随语言变。
#[must_use]
pub fn key_signature_label(key: Option<KeySignature>, lang: Language) -> String {
    let key = some_or_return!(key, "—".to_owned());
    let slot = usize::try_from(i32::from(key.sharps_flats.clamp(-7, 7)) + 7).unwrap_or(7);
    let (root, word) = if key.is_minor {
        (MINOR_ROOTS[slot], minor_word(lang))
    } else {
        (MAJOR_ROOTS[slot], major_word(lang))
    };
    format!("{root} {word}")
}

fn major_word(lang: Language) -> &'static str {
    match lang {
        Language::ZhCn => "大调",
        Language::EnUs => "Major",
        Language::FrFr => "majeur",
        Language::EsEs => "mayor",
        Language::PtBr => "maior",
        Language::JaJp => "長調",
        Language::KoKr => "장조",
        Language::RuRu => "мажор",
        Language::DeDe => "Dur",
    }
}

fn minor_word(lang: Language) -> &'static str {
    match lang {
        Language::ZhCn => "小调",
        Language::EnUs => "Minor",
        Language::FrFr => "mineur",
        Language::EsEs => "menor",
        Language::PtBr => "menor",
        Language::JaJp => "短調",
        Language::KoKr => "단조",
        Language::RuRu => "минор",
        Language::DeDe => "Moll",
    }
}

// ---------------------------------------------------------------------------
// Tap Tempo（点按测速，Logic 的做法）
// ---------------------------------------------------------------------------

/// 两次点按间隔超过这个值（毫秒）视为新一轮测速（旧样本作废）。
pub const TAP_TEMPO_RESET_MS: u64 = 2000;

/// 由一串点按时刻（Unix 毫秒，升序）算 BPM：先按
/// [`TAP_TEMPO_RESET_MS`] 切出最后一轮连续点按，轮内不足两次
/// ⇒ `None`（还测不出）；否则按轮内平均间隔换算并钳回
/// 20..=999。纯函数：宿主持有点按时刻表，点击时追加、算完
/// 把结果写回速度字段。
#[must_use]
pub fn tap_tempo_bpm(taps_ms: &[u64]) -> Option<f64> {
    let mut run_start = 0usize;
    for i in 1..taps_ms.len() {
        if taps_ms[i].saturating_sub(taps_ms[i - 1]) > TAP_TEMPO_RESET_MS {
            run_start = i;
        }
    }
    let run = &taps_ms[run_start..];
    if run.len() < 2 {
        return None;
    }
    let span = run[run.len() - 1].saturating_sub(run[0]);
    if span == 0 {
        return None;
    }
    let mean_interval = span as f64 / (run.len() - 1) as f64;
    Some((60_000.0 / mean_interval).clamp(20.0, 999.0))
}

// ---------------------------------------------------------------------------
// 宿主闭集显示标签（九语）
// ---------------------------------------------------------------------------

/// 「文件已不存在」（最近条目置灰时的副文字后缀，九语闭集）。
#[must_use]
pub fn missing_file_label(lang: Language) -> &'static str {
    match lang {
        Language::ZhCn => "文件已不存在",
        Language::EnUs => "file no longer exists",
        Language::FrFr => "le fichier n'existe plus",
        Language::EsEs => "el archivo ya no existe",
        Language::PtBr => "o arquivo não existe mais",
        Language::JaJp => "ファイルは存在しません",
        Language::KoKr => "파일이 더 이상 없습니다",
        Language::RuRu => "файл больше не существует",
        Language::DeDe => "Datei existiert nicht mehr",
    }
}

/// 「N 条轨道」（演示条目副文字，九语闭集）。
#[must_use]
pub fn tracks_label(lang: Language, count: usize) -> String {
    match lang {
        Language::ZhCn => format!("{count} 条轨道"),
        Language::EnUs => format!("{count} tracks"),
        Language::FrFr => format!("{count} pistes"),
        Language::EsEs => format!("{count} pistas"),
        Language::PtBr => format!("{count} faixas"),
        Language::JaJp => format!("{count} トラック"),
        Language::KoKr => format!("트랙 {count}개"),
        Language::RuRu => format!("дорожек: {count}"),
        Language::DeDe => format!("{count} Spuren"),
    }
}

/// 最近打开时间的相对说法（九语闭集）：刚刚 / N 分钟前 /
/// N 小时前 / N 天前。相对说法不需要时区，⛔ 不拿 UTC 冒充
/// 本地时间。`opened_ms` 晚于 `now_ms`（时钟回拨）按「刚刚」。
#[must_use]
pub fn relative_time_label(lang: Language, now_ms: u64, opened_ms: u64) -> String {
    let diff = now_ms.saturating_sub(opened_ms);
    if diff < 60_000 {
        return just_now_label(lang).to_owned();
    }
    if diff < 3_600_000 {
        return minutes_ago_label(lang, diff / 60_000);
    }
    if diff < 86_400_000 {
        return hours_ago_label(lang, diff / 3_600_000);
    }
    days_ago_label(lang, diff / 86_400_000)
}

fn just_now_label(lang: Language) -> &'static str {
    match lang {
        Language::ZhCn => "刚刚",
        Language::EnUs => "just now",
        Language::FrFr => "à l'instant",
        Language::EsEs => "ahora mismo",
        Language::PtBr => "agora mesmo",
        Language::JaJp => "たった今",
        Language::KoKr => "방금",
        Language::RuRu => "только что",
        Language::DeDe => "gerade eben",
    }
}

fn minutes_ago_label(lang: Language, n: u64) -> String {
    match lang {
        Language::ZhCn => format!("{n} 分钟前"),
        Language::EnUs => format!("{n} min ago"),
        Language::FrFr => format!("il y a {n} min"),
        Language::EsEs => format!("hace {n} min"),
        Language::PtBr => format!("há {n} min"),
        Language::JaJp => format!("{n} 分前"),
        Language::KoKr => format!("{n}분 전"),
        Language::RuRu => format!("{n} мин назад"),
        Language::DeDe => format!("vor {n} Min."),
    }
}

fn hours_ago_label(lang: Language, n: u64) -> String {
    match lang {
        Language::ZhCn => format!("{n} 小时前"),
        Language::EnUs => format!("{n} h ago"),
        Language::FrFr => format!("il y a {n} h"),
        Language::EsEs => format!("hace {n} h"),
        Language::PtBr => format!("há {n} h"),
        Language::JaJp => format!("{n} 時間前"),
        Language::KoKr => format!("{n}시간 전"),
        Language::RuRu => format!("{n} ч назад"),
        Language::DeDe => format!("vor {n} Std."),
    }
}

fn days_ago_label(lang: Language, n: u64) -> String {
    match lang {
        Language::ZhCn => format!("{n} 天前"),
        Language::EnUs => format!("{n} d ago"),
        Language::FrFr => format!("il y a {n} j"),
        Language::EsEs => format!("hace {n} d"),
        Language::PtBr => format!("há {n} d"),
        Language::JaJp => format!("{n} 日前"),
        Language::KoKr => format!("{n}일 전"),
        Language::RuRu => format!("{n} дн назад"),
        Language::DeDe => format!("vor {n} Tg."),
    }
}
