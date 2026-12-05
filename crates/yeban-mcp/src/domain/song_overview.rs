//! `get_song_overview` —— 整曲多层可视化总览图的 MCP 工具
//! （设计稿 `~/workspace/yeban-songmap-design.md` §8，Phase 1）。
//!
//! ## 架构落点：`SongOverviewProvider` trait + 宿主注入
//!
//! 证据（先查再定，不凭假设）：
//!
//! 1. `cargo tree -p yeban-mcp -e normal` 里 **`yeban-dsp` 只出现在
//!    `yeban-render` 的传递依赖里**（`yeban-mcp → yeban-render → yeban-dsp`），
//!    `yeban-mcp/Cargo.toml` 的 `[dependencies]` 里**没有**它；
//! 2. `scripts/gates/check_mcp_dependency_direction.py` 的 `FORBIDDEN` 逐字含
//!    `"yeban-dsp"`（音频栈）、`"yeban-render"`、`"yeban-engine"`，且
//!    `yeban-render` 那条边只是**已登记例外**（`EXCEPTIONS` 里
//!    `(yeban-mcp, yeban-render)` 一条）—— 再加一条 `yeban-dsp`
//!    **直接**依赖边就是第二条未登记违规，守卫会红；
//! 3. `crates/yeban-app/src/mcp_mount.rs` 的既有口径是**宿主注入镜像**
//!    （`Domain::set_engine_readings` + `EngineReadingsHandle`）：
//!    宿主在挂载后把读数交给正在服务的那个 `Domain`，工具只读镜像。
//!
//! 因此分析（STFT / LUFS / 情绪公式 / 异常检测）**不住**在 `yeban-mcp` 里：
//! 本模块只定义
//!
//! - 输出形状（[`crate::output_schema::SongOverview`]，§8.2），
//! - [`SongOverviewProvider`] trait（方法返回那份形状），
//! - [`plan_song_overview`]（参数校验 + 取 provider + 按 §8.2 量化取整 + 组装）。
//!
//! 真实现住在本 crate 的 [`crate::song_overview_provider`]（经
//! `yeban-render` 的再导出取得 dsp 分析入口，⛔ 不新建 `yeban-dsp` 直接
//! 依赖边）：形态 A 由 `yeban-app` 在挂载时经
//! [`super::Domain::set_song_overview_provider`] 注入固定上下文的那份，
//! 形态 B 由独立二进制在启动时经
//! [`super::Domain::install_real_providers`] 装上 —— 两种形态的测量
//! 语义同一份实现。
//!
//! ## provider 怎么拿到工程（round 2 的接线口径）
//!
//! [`SongOverviewProvider::overview`] 的第一个参数就是 [`Domain`] 当前的活跃工程
//! —— `plan_song_overview` 里 `require_active` 取到的那一份**原样传进**，
//! provider 不自己缓存工程快照。三个被否掉的方案：① provider 在构造时领一份
//! 快照 ⇒ 工具改过工程后它看到的还是旧谱面（过期）；② provider 持共享 cell、
//! 宿主在修订号前进时刷新 ⇒ 工具调用与刷新之间有竞态窗口；③ provider 回头读
//! `Domain` ⇒ 调用时正持着分发器的锁，重入即死锁。当前方案三者都没有：
//! 每一次调用都拿到调用那一刻的活跃工程。
//!
//! ## 共享计算与 `cacheHit`（线 H）
//!
//! 总览的各层（能量 / 频率 / 密度 / 张力 / 重复 / 打架）全部派生自 provider
//! 的**一次**分析。此前同一会话里重复调用 `get_song_overview` 时，handler
//! 每次都重新调 provider：stub 与宿主自备的 provider 没有缓存、每次重算；
//! 真实 provider 虽有整曲哈希缓存，命中标志却在 handler 处被丢弃，响应里
//! 没有任何字段能证明"这一次没有重算"。
//!
//! 线 H 在 handler 与 provider 之间加**一层共享缓存**（[`SharedOverviewCache`]，
//! 住在 [`Domain`] 的会话运行态里，`MODEL-ISO-001` 第 2 层）：
//!
//! - 键 = 整曲指纹（`yeban-render` 的 `song_overview_hash`，构成见 [`overview_cache_key`]）+ 分辨率 + provider 名，与真实 provider 的渲染缓存同一把指纹；工程任一位变化 ⇒ 指纹变 ⇒ 未命中、重算（失效不需要显式清缓存），换 provider / 换分辨率同理。
//! - 命中时 provider **一次都不调**：JSON 与 HTML 两种呈现共用同一份
//!   已缓存总览（`format` 与 `include_png_path` 是呈现开关，不进键）。
//! - JSON 响应带 `cacheHit`（camelCase，与既有 `provider` / `pngPath`
//!   等 handler 追加字段同一风格）：命中共享缓存为 `true`，首次计算
//!   为 `false`。HTML 响应的 `data` 是报告字符串本身、没有字段槽位，
//!   只共享计算、不带该字段。
//! - provider 失败 ⇒ 不计数、不留条目（与真实 provider 的缓存口径一致：
//!   失败不毒化缓存，修好后同一会话必须能算）。
//!
//! ## `diagnostics` 的归属
//!
//! 异常检测逻辑（`low_mid_buildup`、`compression_squash` 等）由 dsp 线实现并由
//! 两边共用；本 handler **只消费 provider 已算好的序列与异常条目做映射**，
//! ⛔ 不在 MCP 里复制一份检测算法（阈值扫描、频段超量判定都不出现在这里）。
//! 下面的 stub 只在测试里用：它的异常条目是**手算的固定夹具值**（算术写在注释里），
//! 不是一套检测算法 —— 换真实 provider 时整段 stub 被替掉，handler 一位不动。
//!
//! ## 参数与失败语义
//!
//! - `resolution`：`"bar"`（缺省）或 `"beat"`；其它值 ⇒ `INVALID_PARAMETER_RANGE`
//!   （`reason: "unknownResolution"`）。
//! - `profile`（Phase 2，设计稿 §3.6）：`"default"`（缺省）/ `"orchestral"` /
//!   `"electronic"`；其它值 ⇒ `INVALID_PARAMETER_RANGE`（`reason: "unknownProfile"`）。
//! - `expected_levels`（Phase 2，设计稿 §3.5）：段落名 → 期望张力等级（1–5 级）
//!   的对象，如 `{"Chorus": 5}`；**非对象** ⇒ 协议层 `-32602`（注册表类型
//!   校验先于领域层）；对象内非整数值、越界等级 ⇒
//!   `INVALID_PARAMETER_RANGE`（`reason: "invalidExpectedLevels"`）。空对象
//!   `{}` 合法 = 无标注。等级只活在本次分析请求里，不写工程。
//! - `include_png_path`：缺省 `false`。Phase 1 **只接受参数、不产 PNG**：
//!   给 `true` 时响应带 `pngPath: null` + 一句 `pngNote`（Phase 2 再接 Slint
//!   离屏渲染，设计稿 §8.1），⛔ 不声称已实现未实现的功能。
//! - `format`：`"json"`（缺省，现有行为一字不动）或 `"html"`（返回完整 HTML 报告
//!   字符串，见 [`overview_html_report`]）；其它值 ⇒ `INVALID_PARAMETER_RANGE`
//!   （`reason: "unknownFormat"`）。`format: "html"` 与 `include_png_path: true`
//!   同给 ⇒ 同码（`reason: "includePngPathRequiresJson"`）：HTML 报告没有
//!   `pngPath` 槽位，⛔ 不静默忽略。
//! - 没有活跃工程 ⇒ `NO_ACTIVE_PROJECT`（与其它只读工具同一口径）。
//! - 宿主没有注入 provider ⇒ `CONFLICT` + `reason: "providerUnavailable"`
//!   （与 `yeban_launch_scene` 的 `engineUnavailable` 同一款"响亮拒绝"，
//!   ⛔ 不返回空总览冒充成功）。
//! - 只读：不改工程、不落盘、不进提交图谱（`Plan::SongOverview` 的
//!   `commit_delta` 为 0，`commitModel` 为 `"none"`）。

use serde_json::Value;

use std::collections::{BTreeMap, BTreeSet};

use yeban_model::YebanProjectV1;
use yeban_render::song_overview::{
    AnalysisOptions as DspAnalysisOptions, Anomaly as DspAnomaly, AnomalyType as DspAnomalyType,
    BarOverlap as DspBarOverlap, BarSeries as DspBarSeries, BestMatch as DspBestMatch,
    ClashSeverity as DspClashSeverity, ClashTrackRef as DspClashTrackRef, DEFAULT_REPORT_TITLE,
    FrequencyClashEntry as DspFrequencyClashEntry,
    FrequencyClashSummary as DspFrequencyClashSummary, NO_ENVELOPE, RenderSettings,
    RepeatedPassage as DspRepeatedPassage, RepetitionSummary as DspRepetitionSummary,
    SCHEMA_VERSION, SongMeta as DspSongMeta, SongOverview as DspSongOverview,
    StructuralSummary as DspStructuralSummary, TensionProfile as DspTensionProfile,
    render_html_report_with_title, song_overview_hash,
};

use crate::output_schema::{
    BAND_DEFINITIONS_HZ, BarRow, DetectedAnomaly, FrequencyClashSummary, RepetitionSummary,
    SongMeta, SongOverview, StructuralSummary,
};
use crate::tools::{ErrorCode, ToolCall};

use super::error::Fault;
use super::{Domain, arg_bool, arg_str, require_active};

/// 宿主没有注入 provider 时的 `data.reason`（与 `engineUnavailable` 同款命名）。
pub const PROVIDER_UNAVAILABLE_REASON: &str = "providerUnavailable";

/// 曲风预设档（Phase 2，设计稿 §3.6；MCP 侧的档名表）。
///
/// 权重本身住在 `yeban-dsp` 的 `TensionProfile::weights`（唯一事实源）；
/// 这里只定档名与解析（MCP crate 禁依赖 dsp，见模块头）。真实 provider
/// （`yeban-app`）把本档名映射成 dsp 档；stub 用同一组数字手算夹具张力
/// （见下面的 `profile_weights`，与 dsp 逐位一致）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Profile {
    /// 均衡流行摇滚（默认）。
    #[default]
    Default,
    /// 管弦 / 原声叙事。
    Orchestral,
    /// 电子 / 律动。
    Electronic,
}

impl Profile {
    /// 档名（进响应 `song_meta.profile`，与 dsp 的档名同一组词）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Orchestral => "orchestral",
            Self::Electronic => "electronic",
        }
    }

    /// 全部合法取值（`as_str` 顺序；`tools/list` 广播与契约枚举的单一真相，T-FIX-2005431）。
    pub const ALL: [Self; 3] = [Self::Default, Self::Orchestral, Self::Electronic];

    /// 按档名解析；未知档名返回 `None`（handler 响亮拒绝，不静默回退）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "default" => Some(Self::Default),
            "orchestral" => Some(Self::Orchestral),
            "electronic" => Some(Self::Electronic),
            _ => None,
        }
    }
}

/// 时间分辨率（设计稿 §8.2：`resolution` 参数，`bar` | `beat`，缺省 `bar`）。
/// `Ord` 供 [`OverviewCacheKey`] 用（共享缓存键的一部分）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resolution {
    /// 小节级（缺省）：`bar_series` 一小节一行。
    Bar,
    /// 拍级：`bar_series` 一拍一行（行里多一个 `beat` 键）。
    Beat,
}

impl Resolution {
    /// 响应里的自述词。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Beat => "beat",
        }
    }

    /// 全部合法取值（`as_str` 顺序；`tools/list` 广播与契约枚举的单一真相，T-FIX-2005431）。
    pub const ALL: [Self; 2] = [Self::Bar, Self::Beat];
}

/// 传给 provider 的请求（分辨率 + Phase 2 的曲风档与期望等级表；
/// `include_png_path` 是 handler 层的呈现开关，不进 provider —— provider
/// 只算数，不产图）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SongOverviewRequest {
    /// 时间分辨率。
    pub resolution: Resolution,
    /// 曲风预设档（缺省 [`Profile::Default`]）。
    pub profile: Profile,
    /// 按段落名给的期望张力等级（段落名 → 1–5 级；空表 = 无标注）。
    pub expected_levels: BTreeMap<String, u8>,
}

impl SongOverviewRequest {
    /// 只有分辨率的请求（缺省档、无期望等级表；测试与旧调用点的简写）。
    #[must_use]
    pub fn with_resolution(resolution: Resolution) -> Self {
        Self {
            resolution,
            profile: Profile::Default,
            expected_levels: BTreeMap::new(),
        }
    }
}

/// 整曲总览分析的**唯一**入口。
///
/// 实现方（`yeban-dsp` 侧的真实分析，或测试里的 stub）只做一件事：对当前活跃
/// 工程算出 §8.2 形状的 [`SongOverview`]。`Debug` 是 trait 约束的一部分 ——
/// [`Domain`] 派生 `Debug`，provider 以 `Arc<dyn SongOverviewProvider>` 住在
/// 会话运行态里，`Arc` 的 `Debug` 要求 trait 本身是 `Debug`。
pub trait SongOverviewProvider: std::fmt::Debug + Send + Sync {
    /// 自述名（进响应 `data.provider`，供调用方与判据区分 stub 与真实实现）。
    fn name(&self) -> &'static str;

    /// 对给定的活跃工程做一次总览分析。
    ///
    /// `project` 是 [`Domain`] 当前的活跃工程（调用那一刻的版本，见模块头的
    /// 接线口径）—— provider 不缓存它、不回头读它。
    ///
    /// # Errors
    ///
    /// 分析不可用（无渲染音频、无谱面）时响亮失败，⛔ 不返回空总览。
    fn overview(
        &self,
        _project: &YebanProjectV1,
        request: &SongOverviewRequest,
    ) -> Result<SongOverview, Fault>;
}

/// 共享总览缓存的键（线 H）：整曲指纹 + provider 名 + 分辨率。
///
/// 指纹与真实 provider 的渲染缓存同一把（`song_overview_hash`：工程确定性
/// JSON + 采样率 + 种子 + 曲风档 + 期望等级表）⇒ "工程变了"在两层缓存里
/// 是同一个判定，不会出现一层失效、另一层还端着旧结果的漂移。分辨率
/// 单独进键：同一份 dsp 分析在小节级与拍级是两份不同的 §8.2 行集。
/// provider 名进键：换一个 provider（stub ↔ real）不得命中前一个的结果。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct OverviewCacheKey {
    /// 整曲指纹（SHA-256，`song_overview_hash`）。
    digest: [u8; 32],
    /// provider 自述名（[`SongOverviewProvider::name`]）。
    provider: String,
    /// 时间分辨率。
    resolution: Resolution,
}

/// 由（工程，请求，provider 名）算共享缓存键。曲风档的映射与真实 provider
/// `overview` 里的映射逐项同义（档名同名同义，见
/// `song_overview_provider` 的 `AnalysisOptions` 构造）。
fn overview_cache_key(
    project: &YebanProjectV1,
    request: &SongOverviewRequest,
    provider_name: &str,
) -> OverviewCacheKey {
    let settings = RenderSettings::new(project.audio_config.sample_rate.hz(), 0);
    let options = DspAnalysisOptions {
        profile: match request.profile {
            Profile::Default => DspTensionProfile::Default,
            Profile::Orchestral => DspTensionProfile::Orchestral,
            Profile::Electronic => DspTensionProfile::Electronic,
        },
        expected_levels: request.expected_levels.clone(),
    };
    OverviewCacheKey {
        digest: song_overview_hash(project, &settings, &options),
        provider: provider_name.to_owned(),
        resolution: request.resolution,
    }
}

/// 线 H 的**共享计算层**：`get_song_overview` 的会话级总览缓存。
///
/// 住在 [`Domain`] 的会话运行态里（`Mutex` 保护：`plan_song_overview`
/// 只拿到 `&Domain`，与真实 provider 内部的 `Mutex` 缓存同一条先例）。
/// 条目是 provider 的**未取整**总览：§8.2 取整仍由 handler 在每次响应前
/// 用 [`rounded`] 做（命中与现算走同一条取整，逐位一致）。命中 / 未命中
/// 计数是"重复调用不重算"的可测证据（经
/// [`Domain::song_overview_cache_stats`](super::Domain::song_overview_cache_stats)
/// 读回）。
#[derive(Debug, Default)]
pub struct SharedOverviewCache {
    /// 键 → 未取整总览（`BTreeMap`：确定性迭代序，红线 4 的精神）。
    entries: BTreeMap<OverviewCacheKey, SongOverview>,
    /// 命中次数。
    hits: u64,
    /// 未命中次数（只计**成功**算出并存入的调用；失败不计数、不留条目）。
    misses: u64,
}

impl SharedOverviewCache {
    /// 空缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 命中次数。
    #[must_use]
    pub const fn hits(&self) -> u64 {
        self.hits
    }

    /// 未命中次数。
    #[must_use]
    pub const fn misses(&self) -> u64 {
        self.misses
    }

    /// 缓存条目数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否空缓存。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 查缓存：命中返回克隆结果（`hit = true`，`compute` 一次都不调）；
    /// 未命中跑 `compute`，成功后存入再返回（`hit = false`）。
    ///
    /// # Errors
    ///
    /// `compute` 失败时原样透出，且**不计数、不留条目**（失败不毒化缓存）。
    fn get_or_compute(
        &mut self,
        key: &OverviewCacheKey,
        compute: impl FnOnce() -> Result<SongOverview, Fault>,
    ) -> Result<(SongOverview, bool), Fault> {
        if let Some(cached) = self.entries.get(key) {
            self.hits = self.hits.saturating_add(1);
            return Ok((cached.clone(), true));
        }
        let overview = compute()?;
        self.misses = self.misses.saturating_add(1);
        self.entries.insert(key.clone(), overview.clone());
        Ok((overview, false))
    }
}

/// 保留 2 位小数（归一化指标，§8.2）。
/// `pub(crate)`：`compare_snapshots` 的差值取整复用同一份事实源（⛔ 不另写一份）。
pub(crate) fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// 保留 1 位小数（响度与频段能量 dB，§8.2）。
/// `pub(crate)`：`compare_snapshots` 的差值取整复用同一份事实源（⛔ 不另写一份）。
pub(crate) fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// 对 provider 返回的总览按 §8.2 的量化口径取整（handler 的唯一数值动作）。
///
/// ⭐ 公开的理由（`--export-song-overview`）：批处理出口要与 `tools/call get_song_overview`
/// 的 `data` **逐字节**可比 —— 那意味着取整必须走**同一个**函数，⛔ 不是在 app 侧再写一份
/// "看起来一样"的 `round1`/`round2`（两份取整迟早会漂移，而漂移表现为"同一份工程，
/// CLI 的文件与工具的回包差 0.1"）。
///
/// 调用它的**唯一**义务：`provider.overview()` 之后、序列化之前。
pub fn rounded(mut overview: SongOverview) -> SongOverview {
    overview.song_meta.duration_sec = round1(overview.song_meta.duration_sec);
    overview.song_meta.base_bpm = round1(overview.song_meta.base_bpm);
    overview.structural_summary.climax_tension = round2(overview.structural_summary.climax_tension);
    overview.structural_summary.dynamic_range_lu =
        round1(overview.structural_summary.dynamic_range_lu);
    // schema 1.1 的 `repetition`：归一化指标保留 2 位小数（§8.2 同口径）。
    for best in &mut overview.repetition.best_matches {
        best.similarity = round2(best.similarity);
    }
    overview.repetition.mechanical_index = round2(overview.repetition.mechanical_index);
    for passage in &mut overview.repetition.repeated_passages {
        passage.mean_similarity = round2(passage.mean_similarity);
    }
    // schema 1.2 的 `frequency_clash`：重叠度 2 位小数、差距 1 位小数（dB）；
    // 严重度是分档字符串，不取整（§8.2 同口径）。
    overview.frequency_clash.overall_overlap = round2(overview.frequency_clash.overall_overlap);
    for bar in &mut overview.frequency_clash.bar_overlaps {
        bar.overlap = round2(bar.overlap);
        bar.max_overlap = round2(bar.max_overlap);
    }
    for entry in &mut overview.frequency_clash.entries {
        entry.overlap = round2(entry.overlap);
        entry.mean_overlap = round2(entry.mean_overlap);
        entry.gap_db = round1(entry.gap_db);
    }
    for row in &mut overview.bar_series {
        row.time_sec = round2(row.time_sec);
        row.tension = round2(row.tension);
        row.valence_hue = round2(row.valence_hue);
        row.lufs_short = round1(row.lufs_short);
        row.lufs_momentary_max = round1(row.lufs_momentary_max);
        row.score_dyn = round2(row.score_dyn);
        row.envelope_lo = row.envelope_lo.map(round2);
        row.envelope_hi = row.envelope_hi.map(round2);
        row.target_deviation = round2(row.target_deviation);
        row.density_pitched_onsets_per_beat = round2(row.density_pitched_onsets_per_beat);
        row.density_pitched_duty = round2(row.density_pitched_duty);
        row.density_perc_onsets_per_beat = round2(row.density_perc_onsets_per_beat);
        for band in &mut row.bands_tilted_db {
            *band = round1(*band);
        }
    }
    overview
}

/// `format` 参数的响应形态（缺省 `"json"`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewFormat {
    /// §8.2 JSON（既有行为，一字不动）。
    Json,
    /// 单文件 HTML 报告（[`overview_html_report`]）。
    Html,
}

impl OverviewFormat {
    /// 响应形态名（进响应与契约枚举）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Html => "html",
        }
    }

    /// 全部合法取值（`as_str` 顺序；`tools/list` 广播与契约枚举的单一真相，T-FIX-2005431）。
    pub const ALL: [Self; 2] = [Self::Json, Self::Html];
}

/// `u64` 小节号 → dsp 的 `u32`（饱和截断；小节号是小整数，截断臂不可达）。
fn to_u32(value: u64) -> u32 {
    value.min(u32::MAX as u64) as u32
}

/// 把已取整的 §8.2 总览（行式）转置成 dsp 列式并渲染成单文件 HTML 报告（通用标题口径）。
///
/// 唯一 HTML 实现住在 `yeban-dsp` 的 `song_overview_report`（经 `yeban-render` 的
/// 再导出调用，见本文件头的依赖说明）；这里只做机械转置，⛔ 不另写 HTML。
/// CLI 的 `--export-song-overview-html` 调同一函数 ⇒ 两边逐字节一致。
/// 标题口径见 [`overview_html_report_with_title`]：两边都传当前工程的
/// `project.title`，同一工程 ⇒ 同一标题 ⇒ 逐字节一致仍成立。
///
/// 转置口径：
/// - 数值已由 handler 按 §8.2 取整（归一化 2 位、dB 1 位），HTML 显示的正是 JSON 的数；
/// - `envelope_lo` / `envelope_hi` 的 `None`（无等级）→ dsp 哨兵 [`NO_ENVELOPE`]；
/// - `resolution: "beat"` 的拍行按小节去重（取每小节首行；拍行值继承所属小节，
///   逐位相同，去重不丢信息），报告恒为小节级；
/// - `effective_weights` 不在 §8.2 形状里：填所选曲风档的档位权重（[`profile_weights`]），
///   报告不展示该字段（只为凑齐 dsp 结构）；自适应权重只活在 dsp 侧，不经 MCP 形状回传；
/// - `schema_version` 恒为 [`SCHEMA_VERSION`]：§8.2 形状只携带这一版；
/// - 未知异常类型（§8.2 契约外的值）→ `LowMidBuildup` 兜底：类型名不在契约值域里时
///   描述文本仍原样保留在报告里（信息不丢）；两条 in-tree provider 只产出契约内的 4 种，
///   该臂不可达（对照见 `tests/song_overview.rs` 的 `html_report_keeps_unknown_anomaly_text`）。
#[must_use]
pub fn overview_html_report(overview: &SongOverview) -> String {
    overview_html_report_with_title(overview, DEFAULT_REPORT_TITLE)
}

/// 带标题的转置 + 渲染：标题取当前活跃工程的 `project.title`
/// （`YebanProjectV1.title`，顶层唯一权威；调用点见 `plan_song_overview` 的
/// HTML 分支，`project` 就是 `require_active` 取到的活跃工程）。
/// 空标题时渲染器回退到通用标题。
#[must_use]
pub fn overview_html_report_with_title(overview: &SongOverview, title: &str) -> String {
    // 拍级行按小节去重（取每小节首行）。
    let mut seen = BTreeSet::new();
    let mut rows: Vec<&BarRow> = Vec::new();
    for row in &overview.bar_series {
        if seen.insert(row.bar) {
            rows.push(row);
        }
    }
    let dsp = DspSongOverview {
        schema_version: SCHEMA_VERSION,
        song_meta: DspSongMeta {
            total_bars: to_u32(overview.song_meta.total_bars),
            duration_sec: overview.song_meta.duration_sec as f32,
            base_bpm: overview.song_meta.base_bpm as f32,
            key_signature: overview.song_meta.key_signature.clone(),
            profile: overview.song_meta.profile.clone(),
        },
        band_definitions_hz: overview
            .band_definitions_hz
            .map(|[lo, hi]| [lo as f32, hi as f32]),
        effective_weights: profile_weights(
            Profile::from_name(&overview.song_meta.profile).unwrap_or_default(),
        )
        .map(|weight| weight as f32),
        structural_summary: DspStructuralSummary {
            climax_bar: to_u32(overview.structural_summary.climax_bar),
            climax_tension: overview.structural_summary.climax_tension as f32,
            dynamic_range_lu: overview.structural_summary.dynamic_range_lu as f32,
            detected_anomalies: overview
                .structural_summary
                .detected_anomalies
                .iter()
                .map(|anomaly| DspAnomaly {
                    bars: [to_u32(anomaly.bars[0]), to_u32(anomaly.bars[1])],
                    anomaly_type: match anomaly.anomaly_type.as_str() {
                        "low_mid_buildup" => DspAnomalyType::LowMidBuildup,
                        "compression_squash" => DspAnomalyType::CompressionSquash,
                        "envelope_deviation" => DspAnomalyType::EnvelopeDeviation,
                        "arrangement_repetition" => DspAnomalyType::ArrangementRepetition,
                        _ => DspAnomalyType::LowMidBuildup,
                    },
                    description: anomaly.description.clone(),
                })
                .collect(),
        },
        repetition: DspRepetitionSummary {
            best_matches: overview
                .repetition
                .best_matches
                .iter()
                .map(|best| DspBestMatch {
                    bar_a: to_u32(best.bar_a),
                    bar_b: to_u32(best.bar_b),
                    similarity: best.similarity as f32,
                })
                .collect(),
            mechanical_index: overview.repetition.mechanical_index as f32,
            repeated_passages: overview
                .repetition
                .repeated_passages
                .iter()
                .map(|passage| DspRepeatedPassage {
                    bars: [to_u32(passage.bars[0]), to_u32(passage.bars[1])],
                    source_bars: [
                        to_u32(passage.source_bars[0]),
                        to_u32(passage.source_bars[1]),
                    ],
                    mean_similarity: passage.mean_similarity as f32,
                })
                .collect(),
        },
        // schema 1.2：分轨频率打架摘要反向搬运（f64 → f32；严重度字符串 → 枚举，
        // 与 `song_overview_provider` 的正向映射逐项对仗；未知分档落 `"mild"`）。
        frequency_clash: DspFrequencyClashSummary {
            total_groups: overview.frequency_clash.total_groups as usize,
            overall_overlap: overview.frequency_clash.overall_overlap as f32,
            bar_overlaps: overview
                .frequency_clash
                .bar_overlaps
                .iter()
                .map(|bar| DspBarOverlap {
                    bar: to_u32(bar.bar),
                    overlap: bar.overlap as f32,
                    max_overlap: bar.max_overlap as f32,
                })
                .collect(),
            entries: overview
                .frequency_clash
                .entries
                .iter()
                .map(|entry| DspFrequencyClashEntry {
                    bar: to_u32(entry.bar),
                    band: entry.band,
                    track_a: DspClashTrackRef {
                        track_id: entry.track_a.track_id.clone(),
                        track_name: entry.track_a.track_name.clone(),
                    },
                    track_b: DspClashTrackRef {
                        track_id: entry.track_b.track_id.clone(),
                        track_name: entry.track_b.track_name.clone(),
                    },
                    overlap: entry.overlap as f32,
                    mean_overlap: entry.mean_overlap as f32,
                    gap_db: entry.gap_db as f32,
                    severity: match entry.severity.as_str() {
                        "severe" => DspClashSeverity::Severe,
                        "moderate" => DspClashSeverity::Moderate,
                        _ => DspClashSeverity::Mild,
                    },
                    beats: to_u32(entry.beats),
                })
                .collect(),
        },
        bar_series: DspBarSeries {
            bar: rows.iter().map(|row| to_u32(row.bar)).collect(),
            time_sec: rows.iter().map(|row| row.time_sec as f32).collect(),
            section: rows.iter().map(|row| row.section.clone()).collect(),
            tension: rows.iter().map(|row| row.tension as f32).collect(),
            valence_hue: rows.iter().map(|row| row.valence_hue as f32).collect(),
            lufs_short: rows.iter().map(|row| row.lufs_short as f32).collect(),
            lufs_momentary_max: rows
                .iter()
                .map(|row| row.lufs_momentary_max as f32)
                .collect(),
            score_dyn: rows.iter().map(|row| row.score_dyn as f32).collect(),
            envelope_lo: rows
                .iter()
                .map(|row| row.envelope_lo.map_or(NO_ENVELOPE, |value| value as f32))
                .collect(),
            envelope_hi: rows
                .iter()
                .map(|row| row.envelope_hi.map_or(NO_ENVELOPE, |value| value as f32))
                .collect(),
            target_deviation: rows.iter().map(|row| row.target_deviation as f32).collect(),
            density_pitched_onsets_per_beat: rows
                .iter()
                .map(|row| row.density_pitched_onsets_per_beat as f32)
                .collect(),
            density_pitched_duty: rows
                .iter()
                .map(|row| row.density_pitched_duty as f32)
                .collect(),
            density_perc_onsets_per_beat: rows
                .iter()
                .map(|row| row.density_perc_onsets_per_beat as f32)
                .collect(),
            bands_tilted_db: rows
                .iter()
                .map(|row| row.bands_tilted_db.map(|value| value as f32))
                .collect(),
        },
    };
    render_html_report_with_title(&dsp, title)
}

/// T-FIX-1132：score-only 的 HTML 报告在通用报告顶部加一条醒目声明。
///
/// 不另写一套 HTML 生成代码（与 `render_html_report_with_title` 同源）；只是
/// 明确告诉读者"本模式没有做音频分析"，⛔ 不把哨兵读成静音或动态为零。
#[must_use]
pub fn overview_html_report_score_only_with_title(overview: &SongOverview, title: &str) -> String {
    let mut html = overview_html_report_with_title(overview, title);
    let anchor = "<div class=\"wrap\">";
    let banner = "<div class=\"score-only-note\" style=\"padding:10px 12px;margin-bottom:12px;\
                  border:1px solid #c8a24a;background:#2a2418;color:#f0e2c0\">\
                  谱面模式：本次没有做音频分析。能量 / 响度 / 频段 / 动态范围数值不可用，\
                  表中的哨兵不是静音或动态为零的测量结果。</div>";
    if let Some(pos) = html.find(anchor) {
        html.insert_str(pos + anchor.len(), banner);
    }
    html
}

/// 读 `expected_levels` 实参：缺席 ⇒ 空表；对象 ⇒ 逐项校验（值须为 1–5 级
/// 的整数）；其它形状 ⇒ `INVALID_PARAMETER_RANGE`（`reason: "invalidExpectedLevels"`）。
fn arg_expected_levels(call: &ToolCall) -> Result<BTreeMap<String, u8>, Fault> {
    let Some(value) = call.arguments.get("expected_levels") else {
        return Ok(BTreeMap::new());
    };
    let object = value.as_object().ok_or_else(|| {
        Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`expected_levels` 必须是段落名到期望等级（1–5）的对象，如 {\"Chorus\": 5}",
            serde_json::json!({
                "reason": "invalidExpectedLevels",
                "received": value,
            }),
        )
    })?;
    let mut levels = BTreeMap::new();
    for (section, level) in object {
        let level = level
            .as_u64()
            .filter(|&v| (1..=5).contains(&v))
            .ok_or_else(|| {
                Fault::domain_with_data(
                    ErrorCode::InvalidParameterRange,
                    format!("`expected_levels[\"{section}\"]` 必须是 1–5 的整数，实际收到 {level}"),
                    serde_json::json!({
                        "reason": "invalidExpectedLevels",
                        "section": section,
                        "received": level,
                    }),
                )
            })?;
        levels.insert(section.clone(), u8::try_from(level).expect("1–5 在 u8 内"));
    }
    Ok(levels)
}

/// T-FIX-1132：score-only 下把**音频派生字段**从对外 JSON 里拿掉。
///
/// 谱面模式不跑音频分析，DSP 仍按同一映射填了哨兵（频段 −120 dB、响度 −70 LUFS、
/// 动态范围 0.0）。这些数在 JSON 里冒充"测量值"会被调用方读成"全静音 / 动态为零"。
/// 内部哨兵保留（DSP 契约不变），只在 MCP 边界**省略**这些字段，并给顶层
/// `audioUnavailable: true` 显式标明音频面不可用。谱面派生字段（张力 / 密度 /
/// 重复 / 打架 / 段落 / 谱面动态）一位不动。
const SCORE_ONLY_AUDIO_BAR_FIELDS: &[&str] =
    &["lufs_short", "lufs_momentary_max", "bands_tilted_db"];
const SCORE_ONLY_AUDIO_SUMMARY_FIELDS: &[&str] = &["dynamic_range_lu"];

fn strip_audio_fields_for_score_only(object: &mut serde_json::Map<String, Value>) {
    if let Some(rows) = object.get_mut("bar_series").and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(row) = row.as_object_mut() {
                for field in SCORE_ONLY_AUDIO_BAR_FIELDS {
                    row.remove(*field);
                }
            }
        }
    }
    if let Some(summary) = object
        .get_mut("structural_summary")
        .and_then(Value::as_object_mut)
    {
        for field in SCORE_ONLY_AUDIO_SUMMARY_FIELDS {
            summary.remove(*field);
        }
    }
    object.insert("audioUnavailable".to_owned(), Value::from(true));
}

/// `get_song_overview` 的只读规划（`plan` / `apply` 分工见 `domain/mod.rs` 模块头）。
///
/// # Errors
///
/// 无活跃工程（`NO_ACTIVE_PROJECT`）、`resolution` 非法
/// （`INVALID_PARAMETER_RANGE`）、`profile` 非法（同码 +
/// `reason: "unknownProfile"`）、`expected_levels` 非法（同码 +
/// `reason: "invalidExpectedLevels"`）、全量模式下宿主未注入 provider
/// （`CONFLICT` + `providerUnavailable`；`scoreOnly: true` 时不要求
/// provider），或 provider 自身响亮失败（原样转发）。
pub fn plan_song_overview(domain: &Domain, call: &ToolCall) -> Result<super::Plan, Fault> {
    let project = require_active(domain)?;
    let resolution = match arg_str(call, "resolution") {
        None | Some("bar") => Resolution::Bar,
        Some("beat") => Resolution::Beat,
        Some(other) => {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!("`resolution` 只接受 \"bar\" 或 \"beat\"，实际收到 \"{other}\""),
                serde_json::json!({
                    "reason": "unknownResolution",
                    "accepted": ["bar", "beat"],
                }),
            ));
        }
    };
    let profile = match arg_str(call, "profile") {
        None => Profile::Default,
        Some(name) => Profile::from_name(name).ok_or_else(|| {
            Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!(
                    "`profile` 只接受 \"default\"、\"orchestral\" 或 \"electronic\"，实际收到 \"{name}\""
                ),
                serde_json::json!({
                    "reason": "unknownProfile",
                    "accepted": ["default", "orchestral", "electronic"],
                }),
            )
        })?,
    };
    let format = match arg_str(call, "format") {
        None | Some("json") => OverviewFormat::Json,
        Some("html") => OverviewFormat::Html,
        Some(other) => {
            return Err(Fault::domain_with_data(
                ErrorCode::InvalidParameterRange,
                format!("`format` 只接受 \"json\" 或 \"html\"、实际收到 \"{other}\""),
                serde_json::json!({
                    "reason": "unknownFormat",
                    "accepted": ["json", "html"],
                }),
            ));
        }
    };
    let expected_levels = arg_expected_levels(call)?;
    let include_png_path = arg_bool(call, "include_png_path", false);
    // ⭐ T-FIX-62 / P2-C：`scoreOnly` 开关（与 app CLI 的
    // `--overview-score-only` 同一个模式）：只要谱面那一份总览，跳过整曲
    // 渲染与音频面分析 —— 大工程的总览不再被音频面数据撑大，也不再要求
    // 宿主注入 provider。`profile` / `expected_levels` 是全量模式的分析
    // 参数，在本模式下不参与计算（纯函数用缺省分析选项，与 app 批处理
    // 的 ScoreOnly 同一条口径）；它们仍在上面被解析校验，非法值照样响亮拒绝。
    let score_only = arg_bool(call, "scoreOnly", false);
    if format == OverviewFormat::Html && include_png_path {
        return Err(Fault::domain_with_data(
            ErrorCode::InvalidParameterRange,
            "`include_png_path` 只对 `format: \"json\"` 生效：HTML 报告没有 `pngPath` 槽位",
            serde_json::json!({
                "reason": "includePngPathRequiresJson",
            }),
        ));
    }
    // 两种模式共用下游的取整与成形：全量模式走 provider + 共享缓存；
    // `scoreOnly` 走纯函数（不查缓存 —— 缓存键没有模式维度，把谱面结果
    // 放进去会毒化全量模式的条目），`provider` 字段如实报 `score-only`。
    let (overview, provider_label, cache_hit) = if score_only {
        let overview = crate::song_overview_provider::score_only_overview_with_resolution(
            project, resolution,
        )?;
        (overview, "score-only", false)
    } else {
        let provider = domain.song_overview_provider().ok_or_else(|| {
            Fault::domain_with_data(
                ErrorCode::Conflict,
                "本会话没有总览分析 provider：宿主既没有注入 provider、也没有装上本 crate \
                 自带的真实 provider，get_song_overview 无法计算总览。",
                serde_json::json!({
                    "reason": PROVIDER_UNAVAILABLE_REASON,
                    "form": "stdio",
                    "providerAttached": false,
                    "hint": "宿主应在启动时经 Domain::set_song_overview_provider 注入 provider，\
                             或调用 Domain::install_real_providers 装上自带实现\
                             （分析住在 yeban-dsp、经 yeban-render 接入；\
                             独立 stdio 二进制与 yeban-app 都已这样接线）",
                }),
            )
        })?;
        let request = SongOverviewRequest {
            resolution,
            profile,
            expected_levels,
        };
        // 线 H 的共享计算层：同一 (工程指纹, provider, 分辨率) 的重复调用直接
        // 命中 `Domain` 的共享缓存，provider 一次都不调（见模块头）。持锁期间
        // 调 provider 是安全的：provider 的契约就是不回头读 `Domain`（见模块头
        // "provider 怎么拿到工程"），不存在重入死锁。
        let key = overview_cache_key(project, &request, provider.name());
        let (overview, cache_hit) = {
            let mut cache = domain
                .song_overview_cache()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.get_or_compute(&key, || provider.overview(project, &request))?
        };
        (overview, provider.name(), cache_hit)
    };
    let overview = rounded(overview);
    if format == OverviewFormat::Html {
        // HTML 形态：`data` 就是报告字符串本身（不是对象；`commitModel` 只注入对象，
        // 见 `ToolResponse::with_commit_model` 的第二条口径）。它与 JSON 共用上面
        // 那一次共享计算（命中时同样不重算），但字符串没有字段槽位 ⇒ 不带
        // `cacheHit`（线 H，见模块头）。
        // 标题取当前活跃工程的 `project.title`：`project` 是本函数开头
        // `require_active(domain)` 取到的那一份，即 `domain.active_project()`；
        // 没有活跃工程时上面那一步已 `NO_ACTIVE_PROJECT` 报错，不必另设回退。
        let html = if score_only {
            overview_html_report_score_only_with_title(&overview, &project.title)
        } else {
            overview_html_report_with_title(&overview, &project.title)
        };
        return Ok(super::Plan::SongOverview {
            data: Value::String(html),
        });
    }
    let mut data = serde_json::to_value(&overview).map_err(|error| {
        Fault::domain(
            ErrorCode::IoError,
            format!("总览序列化失败（实现级状况，不应发生）: {error}"),
        )
    })?;
    let object = data.as_object_mut().expect("SongOverview 序列化后是对象");
    object.insert("provider".to_owned(), Value::from(provider_label));
    object.insert("resolution".to_owned(), Value::from(resolution.as_str()));
    // ⭐ T-FIX-62 / P2-C：模式如实出现在响应里（缺省全量模式不加这个键，
    // 与 `provider: "score-only"` 互相印证；调用方据此知道音频面没算）。
    if score_only {
        object.insert("scoreOnly".to_owned(), Value::from(true));
        strip_audio_fields_for_score_only(object);
    }
    // 线 H：本次响应是否命中共享缓存（首次计算 `false`、重复调用 `true`；
    // 工程 / 请求 / provider 任一变化后回到 `false`）。与 `provider` /
    // `pngPath` 同款的 handler 追加字段，⛔ 不进 §8.2 的 struct 本体。
    object.insert("cacheHit".to_owned(), Value::from(cache_hit));
    if include_png_path {
        // Phase 1 只接受参数、不产 PNG（设计稿 §8.1 的 PNG 是 Phase 2 的 Slint
        // 离屏渲染）：`pngPath: null` + 一句如实说明，⛔ 不编造路径。
        object.insert("pngPath".to_owned(), Value::Null);
        object.insert(
            "pngNote".to_owned(),
            Value::from("Phase 2 再接 Slint 离屏渲染（设计稿 §8.1）：本轮只接受参数、不产 PNG。"),
        );
    }
    Ok(super::Plan::SongOverview { data })
}

// ===========================================================================
// 测试替身：StubSongOverviewProvider
//
// 8 小节、120 BPM、4/4、D minor 的固定夹具。张力按设计稿 §3.2 的公式从每小节
// 的分量算出（不是手抄的"看起来对"的数），异常条目是手算的固定值。
// 独立重算的对照在 `crates/yeban-mcp/tests/song_overview.rs` 里：
// 那里的重算函数与这里的公式是**两份独立实现**，同一组分量必须逐位一致。
// ===========================================================================

/// 一小节的 stub 分量（§3.2 的五个张力分量 + §8.2 的行字段）。
///
/// 字段顺序 = 下面 `FIXTURE_BARS` 逐行的顺序：
/// `lufs_short` / `lufs_momentary_max` / `score_dyn` /
/// `density_pitched_onsets_per_beat` / `density_pitched_duty` /
/// `density_perc_onsets_per_beat` / `pitch_center_midi` / `harmony` /
/// `active_tracks` / `octave_bandwidth` / `valence_hue` / `density` / `section`。
#[derive(Clone, Copy, Debug)]
struct FixtureBar {
    lufs_short: f64,
    lufs_momentary_max: f64,
    score_dyn: f64,
    density_pitched_onsets_per_beat: f64,
    density_pitched_duty: f64,
    density_perc_onsets_per_beat: f64,
    pitch_center_midi: f64,
    harmony: f64,
    active_tracks: f64,
    octave_bandwidth: f64,
    valence_hue: f64,
    /// 预计算归一化密度 `D̂ = clamp(ln(1+d)/ln(17))`（`d` = 每秒等效触发数，
    /// 设计稿 §3.2；6 位小数，与现场算的 2 位小数取整逐位相同）。
    /// 夹具数据固定 ⇒ 密度是常量，直接写死；生产区不得调用超越函数
    /// （`probe_authenticity` R56：`.ln()` 等会让位级硬断言变成跨平台假设）。
    density: f64,
    section: &'static str,
}

/// 8 小节夹具分量（`bands_tilted_db` 另见 [`FIXTURE_BANDS`]）。
const FIXTURE_BARS: [FixtureBar; 8] = [
    FixtureBar {
        lufs_short: -22.4,
        lufs_momentary_max: -19.8,
        score_dyn: 0.28,
        density_pitched_onsets_per_beat: 1.5,
        density_pitched_duty: 0.65,
        density_perc_onsets_per_beat: 0.5,
        pitch_center_midi: 57.0,
        harmony: 0.20,
        active_tracks: 2.0,
        octave_bandwidth: 1.5,
        valence_hue: -0.62,
        density: 0.568061,
        section: "Intro",
    },
    FixtureBar {
        lufs_short: -20.1,
        lufs_momentary_max: -17.5,
        score_dyn: 0.34,
        density_pitched_onsets_per_beat: 2.0,
        density_pitched_duty: 0.68,
        density_perc_onsets_per_beat: 1.0,
        pitch_center_midi: 59.0,
        harmony: 0.25,
        active_tracks: 3.0,
        octave_bandwidth: 2.0,
        valence_hue: -0.58,
        density: 0.686821,
        section: "Intro",
    },
    FixtureBar {
        lufs_short: -18.6,
        lufs_momentary_max: -16.0,
        score_dyn: 0.42,
        density_pitched_onsets_per_beat: 2.5,
        density_pitched_duty: 0.70,
        density_perc_onsets_per_beat: 1.0,
        pitch_center_midi: 60.0,
        harmony: 0.30,
        active_tracks: 3.0,
        octave_bandwidth: 2.0,
        valence_hue: -0.55,
        density: 0.733952,
        section: "Verse",
    },
    FixtureBar {
        lufs_short: -16.2,
        lufs_momentary_max: -13.6,
        score_dyn: 0.48,
        density_pitched_onsets_per_beat: 3.0,
        density_pitched_duty: 0.72,
        density_perc_onsets_per_beat: 2.0,
        pitch_center_midi: 62.0,
        harmony: 0.35,
        active_tracks: 4.0,
        octave_bandwidth: 2.5,
        valence_hue: -0.50,
        density: 0.846352,
        section: "Verse",
    },
    FixtureBar {
        lufs_short: -13.8,
        lufs_momentary_max: -11.2,
        score_dyn: 0.52,
        density_pitched_onsets_per_beat: 3.5,
        density_pitched_duty: 0.75,
        density_perc_onsets_per_beat: 2.5,
        pitch_center_midi: 64.0,
        harmony: 0.42,
        active_tracks: 5.0,
        octave_bandwidth: 3.0,
        valence_hue: -0.44,
        density: 0.905315,
        section: "Chorus",
    },
    FixtureBar {
        lufs_short: -14.0,
        lufs_momentary_max: -11.4,
        score_dyn: 0.40,
        density_pitched_onsets_per_beat: 2.0,
        density_pitched_duty: 0.60,
        density_perc_onsets_per_beat: 1.0,
        pitch_center_midi: 60.0,
        harmony: 0.30,
        active_tracks: 3.0,
        octave_bandwidth: 2.0,
        valence_hue: -0.52,
        density: 0.686821,
        section: "Chorus",
    },
    FixtureBar {
        lufs_short: -13.6,
        lufs_momentary_max: -11.0,
        score_dyn: 0.54,
        density_pitched_onsets_per_beat: 4.0,
        density_pitched_duty: 0.78,
        density_perc_onsets_per_beat: 3.0,
        pitch_center_midi: 65.0,
        harmony: 0.48,
        active_tracks: 6.0,
        octave_bandwidth: 3.5,
        valence_hue: -0.40,
        density: 0.955823,
        section: "Chorus",
    },
    FixtureBar {
        lufs_short: -12.4,
        lufs_momentary_max: -9.8,
        score_dyn: 0.58,
        density_pitched_onsets_per_beat: 4.5,
        density_pitched_duty: 0.80,
        density_perc_onsets_per_beat: 3.5,
        pitch_center_midi: 67.0,
        harmony: 0.55,
        active_tracks: 7.0,
        octave_bandwidth: 4.0,
        valence_hue: -0.35,
        density: 1.0,
        section: "Outro",
    },
];

/// 8 小节夹具的 8 频段倾斜能量（dB，§4.3；列序 = [`BAND_DEFINITIONS_HZ`]）。
///
/// 第 5、6 小节的 Band 3（250–500 Hz）为 −6.8 dB，其余小节约 −12.0 dB ⇒
/// 超量 **+5.2 dB**（异常条目 `low_mid_buildup` 的算术，见 [`fixture_anomalies`]）。
const FIXTURE_BANDS: [[f64; 8]; 8] = [
    [-18.2, -14.5, -12.0, -11.4, -15.0, -19.2, -24.0, -31.5],
    [-17.0, -13.8, -12.1, -11.0, -14.6, -18.8, -23.5, -31.0],
    [-16.2, -13.2, -11.9, -10.6, -14.0, -18.0, -22.8, -30.2],
    [-15.0, -12.4, -12.2, -10.2, -13.5, -17.4, -22.0, -29.5],
    [-14.2, -11.8, -6.8, -10.0, -13.2, -17.0, -21.6, -29.0],
    [-14.6, -12.0, -6.8, -10.4, -13.6, -17.5, -22.2, -29.6],
    [-13.8, -11.2, -12.0, -9.8, -13.0, -16.8, -21.2, -28.6],
    [-13.0, -10.6, -11.8, -9.4, -12.6, -16.2, -20.8, -28.0],
];

/// 夹具的异常条目（**手算固定值**，不是检测算法；算术逐条写明）：
///
/// - `low_mid_buildup` [5, 6]：Band 3 在这两小节为 −6.8 dB，其余小节约
///   −12.0 dB ⇒ 超量 **+5.2 dB**；
/// - `compression_squash` [7, 8]：谱面力度从第 6 小节 0.40 涨到第 7 小节
///   0.54（**+35.0%**），而渲染 LUFS 只从 −14.0 变到 −13.6（**+0.4 LU**）。
///
/// 偏离告警阈值（Phase 2）：实际张力超出期望带边界超过 0.15 即告警。
/// 与 dsp 的 `ENVELOPE_DEVIATION_ALERT` 同值（dsp 是唯一事实源；stub 侧
/// 的复制值由 mcp 测试钉死，见 `envelope_deviation_anomaly_appears`）。
pub const ENVELOPE_DEVIATION_ALERT: f64 = 0.15;

/// 期望带偏离异常（Phase 2）：把连续超阈的小节合并成一条
/// `envelope_deviation` 异常（`bars: [起, 止]`，含端点；描述带最大偏离量）。
/// 输入是小节级 `(bar, section, deviation)`，须按小节升序。
fn envelope_anomalies(deviations: &[(u64, String, f64)]) -> Vec<DetectedAnomaly> {
    let mut anomalies = Vec::new();
    let mut run: Option<(u64, u64, String, f64)> = None;
    let flush = |run: &mut Option<(u64, u64, String, f64)>,
                 anomalies: &mut Vec<DetectedAnomaly>| {
        if let Some((start, end, section, max_deviation)) = run.take() {
            anomalies.push(DetectedAnomaly {
                bars: [start, end],
                anomaly_type: "envelope_deviation".to_owned(),
                description: format!(
                    "Section \"{section}\" tension deviates from its expected band by up to {max_deviation:.2}"
                ),
            });
        }
    };
    for &(bar, ref section, deviation) in deviations {
        match &mut run {
            Some((_, end, run_section, max_deviation))
                if bar == *end + 1 && section == run_section =>
            {
                *end = bar;
                *max_deviation = max_deviation.max(deviation);
            }
            _ => {
                flush(&mut run, &mut anomalies);
                run = Some((bar, bar, section.clone(), deviation));
            }
        }
    }
    flush(&mut run, &mut anomalies);
    anomalies
}

fn fixture_anomalies() -> Vec<DetectedAnomaly> {
    vec![
        DetectedAnomaly {
            bars: [5, 6],
            anomaly_type: "low_mid_buildup".to_owned(),
            description: "Band 3 (250-500Hz) exceeds tilted balance by +5.2 dB".to_owned(),
        },
        DetectedAnomaly {
            bars: [7, 8],
            anomaly_type: "compression_squash".to_owned(),
            description: "Score velocity rises +35% but rendered LUFS changes only +0.4 LU"
                .to_owned(),
        },
    ]
}

/// §3.2 的张力公式（固定心理声学锚点，⛔ 不用全曲 Min-Max）。
///
/// `T = w_L·L̂ + w_D·D̂ + w_P·P̂ + w_H·Ĥ + w_O·Ô`，其中
/// `L̂ = clamp((LUFS + 36) / 28)`（锚点 −36 / −8 LUFS）、
/// `D̂ = clamp(ln(1 + d) / ln(17))`（每秒 16 音符满分）、
/// `P̂ = clamp((p − 36) / 48)`（锚点 C2 / C6）、
/// `Ô = 0.5·min(N/8, 1) + 0.5·min(B/5, 1)`。
/// 密度项 `D̂ = clamp(ln(1+d)/ln(1+16))` 里 `d` 是**每秒等效触发数**
/// （设计稿 §3.2：速度是密度计算的时基乘数）。stub 的夹具只有"每拍触发数"，
/// 故 `d = (旋律起音/拍 + 打击起音/拍) × 拍/秒`（120 BPM ⇒ 2 拍/秒）。
/// ⚠ 两处与真实 provider 的差别（stub 口径，如实写明）：
/// ① 真实 provider 用 dsp 的聚类后 Onset 数（同拍 30 ms 内柱式和弦记 1 次），
/// stub 没有逐音时序、聚不了类，用未聚类的两组之和（聚类数的上界）；
/// ② 占空比 `density_pitched_duty` 不进密度公式（只作行字段回传，与 dsp 同口径）。
/// 权重按请求的曲风档取（Phase 2）：唯一事实源是 dsp 的
/// `TensionProfile::weights`，这里的表与之逐位一致（见 `profile_weights`）。
/// 密度项 `D̂` 直接读 `FixtureBar::density` 预计算值（现场算含 `ln`，
/// 生产区调用超越函数会红 `probe_authenticity`（R56）；夹具数据固定，
/// 预计算值与公式的 2 位小数取整逐位相同）。
fn tension_of(bar: &FixtureBar, weights: [f64; 5]) -> f64 {
    let loudness = ((bar.lufs_short + 36.0) / 28.0).clamp(0.0, 1.0);
    let pitch = ((bar.pitch_center_midi - 36.0) / 48.0).clamp(0.0, 1.0);
    let orchestration =
        0.5 * (bar.active_tracks / 8.0).min(1.0) + 0.5 * (bar.octave_bandwidth / 5.0).min(1.0);
    weights[0] * loudness
        + weights[1] * bar.density
        + weights[2] * pitch
        + weights[3] * bar.harmony
        + weights[4] * orchestration
}

/// 曲风档权重（Phase 2）：与 dsp `TensionProfile::weights` 逐位一致。
/// Default [0.30, 0.20, 0.20, 0.15, 0.15]；Orchestral [0.25, 0.15, 0.30, 0.20, 0.10]；
/// Electronic [0.35, 0.30, 0.10, 0.10, 0.15]。
/// ⚠ 方差自适应**不在** stub 里：夹具是 8 行固定值、无逐拍分量，算不出 σ；
/// stub 只证“档位换权重 ⇒ 张力跟着换”这一层，自适应由 dsp 专测钉死。
fn profile_weights(profile: Profile) -> [f64; 5] {
    match profile {
        Profile::Default => [0.30, 0.20, 0.20, 0.15, 0.15],
        Profile::Orchestral => [0.25, 0.15, 0.30, 0.20, 0.10],
        Profile::Electronic => [0.35, 0.30, 0.10, 0.10, 0.15],
    }
}

/// 期望等级 → 期望带（Phase 2，dsp `envelope_band` 的 f64 复算）：
/// 中心 `0.1 + 0.2 × (L − 1)`，半宽 0.15，夹到 [0, 1]。
fn envelope_band_f64(level: u8) -> (f64, f64) {
    let center = 0.1 + 0.2 * f64::from(level - 1);
    ((center - 0.15).max(0.0), (center + 0.15).min(1.0))
}

/// 测试替身 provider：对夹具工程返回上面那组固定序列。
///
/// ⚠ 只供测试与本地开发用：真实 provider 由 dsp 线提供（见模块头）。
#[derive(Clone, Copy, Debug, Default)]
pub struct StubSongOverviewProvider;

impl SongOverviewProvider for StubSongOverviewProvider {
    fn name(&self) -> &'static str {
        "stub"
    }

    fn overview(
        &self,
        _project: &YebanProjectV1,
        request: &SongOverviewRequest,
    ) -> Result<SongOverview, Fault> {
        let weights = profile_weights(request.profile);
        let mut bar_series: Vec<BarRow> = Vec::new();
        // 小节级偏离（拍级展开前收集：异常按小节合并，与 dsp 同口径）。
        let mut envelope_deviations: Vec<(u64, String, f64)> = Vec::new();
        for (index, bar) in FIXTURE_BARS.iter().enumerate() {
            let bar_no = index as u64 + 1;
            let bar_start_sec = index as f64 * 2.0;
            let tension = tension_of(bar, weights);
            // 期望带（Phase 2）：按段落名查期望等级表；有等级时填带与偏离量，
            // 无等级时两端为 None、偏离为 0.0（与 dsp 的 −1 哨兵对应，见 app 映射）。
            let (envelope_lo, envelope_hi, target_deviation) =
                match request.expected_levels.get(bar.section) {
                    Some(&level) => {
                        let (lo, hi) = envelope_band_f64(level);
                        let deviation = if tension < lo {
                            lo - tension
                        } else if tension > hi {
                            tension - hi
                        } else {
                            0.0
                        };
                        (Some(lo), Some(hi), deviation)
                    }
                    None => (None, None, 0.0),
                };
            if target_deviation > ENVELOPE_DEVIATION_ALERT {
                envelope_deviations.push((bar_no, bar.section.to_owned(), target_deviation));
            }
            let row = BarRow {
                bar: bar_no,
                beat: None,
                time_sec: bar_start_sec,
                section: bar.section.to_owned(),
                tension,
                valence_hue: bar.valence_hue,
                lufs_short: bar.lufs_short,
                lufs_momentary_max: bar.lufs_momentary_max,
                score_dyn: bar.score_dyn,
                envelope_lo,
                envelope_hi,
                target_deviation,
                density_pitched_onsets_per_beat: bar.density_pitched_onsets_per_beat,
                density_pitched_duty: bar.density_pitched_duty,
                density_perc_onsets_per_beat: bar.density_perc_onsets_per_beat,
                bands_tilted_db: FIXTURE_BANDS[index],
            };
            match request.resolution {
                Resolution::Bar => bar_series.push(row),
                // stub 的拍级展开（文档化的替身行为）：4/4 拍，一小节 4 拍，
                // 每拍 0.5 s，值沿用所属小节。真实 provider 在 Phase 1 也走同一条
                // 继承口径：dsp 只输出小节级序列，逐拍重算需要 dsp 的拍级输出，
                // 那是 Phase 2 的事（见 `yeban-app` 的 `song_overview_provider`）。
                Resolution::Beat => {
                    for beat in 1..=4u64 {
                        let mut beat_row = row.clone();
                        beat_row.beat = Some(beat);
                        beat_row.time_sec = bar_start_sec + (beat - 1) as f64 * 0.5;
                        bar_series.push(beat_row);
                    }
                }
            }
        }
        let climax = bar_series
            .iter()
            .max_by(|left, right| {
                left.tension
                    .partial_cmp(&right.tension)
                    .expect("张力是有限数")
            })
            .expect("夹具至少有一行");
        let loudest = bar_series
            .iter()
            .map(|row| row.lufs_short)
            .fold(f64::NEG_INFINITY, f64::max);
        let quietest = bar_series
            .iter()
            .map(|row| row.lufs_short)
            .fold(f64::INFINITY, f64::min);
        let mut detected_anomalies = fixture_anomalies();
        detected_anomalies.extend(envelope_anomalies(&envelope_deviations));
        Ok(SongOverview {
            schema_version: "1.2".to_owned(),
            project_id: None,
            song_meta: SongMeta {
                total_bars: FIXTURE_BARS.len() as u64,
                duration_sec: 16.0,
                base_bpm: 120.0,
                key_signature: "D minor".to_owned(),
                profile: request.profile.as_str().to_owned(),
            },
            band_definitions_hz: BAND_DEFINITIONS_HZ,
            structural_summary: StructuralSummary {
                climax_bar: climax.bar,
                climax_tension: climax.tension,
                dynamic_range_lu: loudest - quietest,
                detected_anomalies,
            },
            // stub 不算重复检测（检测在 dsp；见模块头"diagnostics 的归属"）：
            // 8 行夹具不声称重复与否，字段只保形状完整，值为空摘要。
            repetition: RepetitionSummary {
                best_matches: Vec::new(),
                mechanical_index: 0.0,
                repeated_passages: Vec::new(),
            },
            // stub 不算打架检测（检测在 dsp；见模块头"diagnostics 的归属"）：
            // 夹具不声称重叠与否，字段只保形状完整，值为空摘要。
            frequency_clash: FrequencyClashSummary {
                total_groups: 0,
                overall_overlap: 0.0,
                bar_overlaps: Vec::new(),
                entries: Vec::new(),
            },
            bar_series,
        })
    }
}
