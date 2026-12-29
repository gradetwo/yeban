//! `--export-song-overview <path.json>` —— 整曲总览图的**批处理出口**。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::song_overview::{
    Profile, Resolution, SongOverviewProvider, SongOverviewRequest, full_precision,
    overview_html_report_score_only_with_title, overview_html_report_with_title,
    strip_audio_fields_for_score_only,
};
use yeban_model::{AssetHash, YebanProjectV1};

use yeban_render::song_overview::{AnalysisOptions, RenderSettings, song_overview_hash};

use crate::save::{SaveError, SaveReport, write_file_atomically};
use yeban_mcp::song_overview_provider::{ProviderContext, RealSongOverviewProvider};

/// 导出成功后回执行的第一段（稳定前缀，判据与脚本据此切片）。
pub const RECEIPT_PREFIX: &str = "exported-song-overview:";

/// HTML 报告出口的回执前缀（与 JSON 出口的唯一区别，判据据此切片）。
pub const RECEIPT_HTML_PREFIX: &str = "exported-song-overview-html:";

/// 导出形态（回执前缀的唯一来源：`line()` 不手写前缀）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// JSON（`exported-song-overview:`）。
    Json,
    /// HTML 报告（`exported-song-overview-html:`）。
    Html,
}

impl ExportFormat {
    /// 回执里的稳定前缀。
    #[must_use]
    pub const fn receipt_prefix(self) -> &'static str {
        match self {
            Self::Json => RECEIPT_PREFIX,
            Self::Html => RECEIPT_HTML_PREFIX,
        }
    }
}

/// 两种渲染口径（写进回执 `render=` 与 JSON 的 `renderMode`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderMode {
    /// 全量：真的把整曲渲染一遍再分析（与 GUI / 工具同一条路）。
    Full,
    /// 只有谱面：`--overview-score-only`，跳过渲染。
    ScoreOnly,
}

impl RenderMode {
    /// 回执 / JSON 里的稳定词。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::ScoreOnly => "score-only",
        }
    }
}

/// 一次导出的实测读数（回执行的**唯一**来源：⛔ 不从入参抄）。
#[derive(Debug)]
pub struct OverviewExportReport {
    /// 实际落点（`write_file_atomically` 报的那个路径）。
    pub path: PathBuf,
    /// 实际字节数。
    pub bytes: usize,
    /// 小节数（`bar_series` 的条数）。
    pub bars: usize,
    /// 行粒度（当前恒为 `bar`：批处理没有 `--overview-resolution`，见模块文档"未做"）。
    pub resolution: &'static str,
    /// 曲风档（当前恒为 `default`）。
    pub profile: &'static str,
    /// provider 自述名（`real`；这个出口**永远**是真 provider，⛔ 没有 stub 档）。
    pub provider: &'static str,
    /// `render=full|score-only`。
    pub mode: RenderMode,
    /// 导出形态（决定回执前缀；JSON 行为一字不动）。
    pub format: ExportFormat,
    /// 有声小节的 `lufs_short` 范围（全静音 ⇒ `None`，⛔ 不写成 −70）。
    pub lufs: Option<(f64, f64)>,
    /// 高潮小节（`structural_summary.climax_bar`，§8.2 里它是 `u64` 的小节号）。
    pub climax_bar: u64,
    /// 自动诊断出的异常条数。
    pub anomalies: usize,
    /// 缓存命中（如实报告共享会话命中，T-FIX-2017560 裁决二选一取此档）：
    /// 单出口的一次性进程恒 `false`；同一次调用两出口共用会话时，
    /// 第二个出口命中同一份已算总览则报 `true`。
    pub cache_hit: bool,
}

impl OverviewExportReport {
    /// 回执行（**一行**，字段顺序即契约）。
    #[must_use]
    pub fn line(&self) -> String {
        let lufs = self.lufs.map_or_else(
            || "lufs=none".to_owned(),
            |(low, high)| format!("lufs={low:.1}..{high:.1}"),
        );
        let prefix = self.format.receipt_prefix();
        format!(
            "{prefix} path={} bytes={} bars={} resolution={} profile={} provider={} \
             render={} {lufs} climaxBar={} anomalies={} cacheHit={}",
            self.path.display(),
            self.bytes,
            self.bars,
            self.resolution,
            self.profile,
            self.provider,
            self.mode.as_str(),
            self.climax_bar,
            self.anomalies,
            self.cache_hit,
        )
    }

    /// 全量渲染却**一个小节都没出声**吗？
    #[must_use]
    pub const fn is_silent(&self) -> bool {
        matches!(self.mode, RenderMode::Full) && self.lufs.is_none()
    }

    /// 静音时的**诊断行**（`overview-silent:` 开头；不静音 ⇒ `None`，一行都不多）。
    #[must_use]
    pub fn silent_note(&self) -> Option<String> {
        if !self.is_silent() {
            return None;
        }
        Some(format!(
            "overview-silent: {} 小节全部没有能量（`lufs_short` 全是 −70 哨兵）—— \
             本次导出**成功**但这份总览是静音的。先查三件事：\
             ① 轨上的采样器绑定是否指向读得到的 SFZ（`--export-wav` 的 `source=` 会说明实际音源）；\
             ② SFZ 里引用的样本是否真的存在（缺样本不会让导出失败，只会让该区域静音）；\
             ③ 素材是否挂在主总线轨上（按设计不参与渲染）。",
            self.bars
        ))
    }
}

/// 导出失败的两种来源（退出码由 `cli::CliError` 统一给：都是 `EXIT_EXPORT`）。
#[derive(Debug)]
pub enum OverviewExportError {
    /// 总览算不出来（provider 的 `Fault` 原文：采样器读不到 / 渲染失败）。
    Render(Box<Fault>),
    /// 落盘失败。
    Save {
        /// 目标路径。
        path: PathBuf,
        /// 落盘层原样裁决。
        source: SaveError,
    },
}

impl core::fmt::Display for OverviewExportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Render(fault) => match fault.as_ref() {
                Fault::Domain { message, .. } => write!(formatter, "{message}"),
                Fault::Impl { error } => write!(formatter, "总览计算失败（实现级）: {error:?}"),
            },
            Self::Save { path, source } => {
                write!(formatter, "写入 `{}` 失败: {source}", path.display())
            }
        }
    }
}

/// 一次批处理调用内的**共享总览计算**（线 H）：同一进程里 JSON 与 HTML
pub struct OverviewSession {
    /// 真实 provider（全量口径的计算与它内部的整曲哈希缓存都住在这里）。
    provider: RealSongOverviewProvider,
    /// 本会话已算的那一份（键，已取整总览）；两出口共用。
    cached: Option<([u8; 32], RenderMode, yeban_mcp::output_schema::SongOverview)>,
}

impl OverviewSession {
    /// 造一份会话（provider 的共享池在此构造：磁盘腿要工程目录、内嵌腿
    #[must_use]
    pub fn new(project_dir: Option<&Path>, assets: &[(AssetHash, Vec<u8>)]) -> Self {
        let pool: Arc<BTreeMap<AssetHash, Vec<u8>>> =
            Arc::new(assets.iter().cloned().collect::<BTreeMap<_, _>>());
        Self {
            provider: RealSongOverviewProvider::new(ProviderContext::shared(
                project_dir.map(Path::to_path_buf),
                pool,
            )),
            cached: None,
        }
    }

    /// 算（或命中）一份总览：返回（已取整总览，provider 名，本次请求，
    pub(crate) fn compute(
        &mut self,
        project: &YebanProjectV1,
        mode: RenderMode,
    ) -> Result<
        (
            yeban_mcp::output_schema::SongOverview,
            &'static str,
            SongOverviewRequest,
            bool,
        ),
        OverviewExportError,
    > {
        let request = SongOverviewRequest {
            resolution: Resolution::Bar,
            profile: Profile::Default,
            expected_levels: BTreeMap::new(),
        };
        let settings = RenderSettings::new(project.audio_config.sample_rate.hz(), 0);
        let digest = song_overview_hash(project, &settings, &AnalysisOptions::default());
        if let Some((cached_digest, cached_mode, overview)) = &self.cached
            && *cached_digest == digest
            && *cached_mode == mode
        {
            return Ok((overview.clone(), self.provider.name(), request, true));
        }
        let overview = match mode {
            RenderMode::Full => self
                .provider
                .overview(project, &request)
                .map_err(|fault| OverviewExportError::Render(Box::new(fault)))?,
            RenderMode::ScoreOnly => {
                yeban_mcp::song_overview_provider::score_only_overview(project)
                    .map_err(|fault| OverviewExportError::Render(Box::new(fault)))?
            }
        };
        let overview = full_precision(overview, project.bpm);
        self.cached = Some((digest, mode, overview.clone()));
        Ok((overview, self.provider.name(), request, false))
    }
}

/// 算一份总览并**原子**落盘成 JSON，返回实测读数。
pub fn export_song_overview(
    project: &YebanProjectV1,
    path: &Path,
    project_dir: Option<&Path>,
    assets: &[(AssetHash, Vec<u8>)],
    mode: RenderMode,
) -> Result<OverviewExportReport, OverviewExportError> {
    let mut session = OverviewSession::new(project_dir, assets);
    export_song_overview_in(&mut session, project, path, mode)
}

/// [`export_song_overview`] 的共享会话版：总览经 `session` 算（或命中），
pub fn export_song_overview_in(
    session: &mut OverviewSession,
    project: &YebanProjectV1,
    path: &Path,
    mode: RenderMode,
) -> Result<OverviewExportReport, OverviewExportError> {
    let (overview, provider, request, cache_hit) = session.compute(project, mode)?;
    let mut data = serde_json::to_value(&overview).map_err(|error| {
        OverviewExportError::Render(Box::new(Fault::domain(
            yeban_mcp::tools::ErrorCode::IoError,
            format!("总览序列化失败（实现级状况，不应发生）: {error}"),
        )))
    })?;
    let object = data.as_object_mut().expect("SongOverview 序列化后是对象");
    object.insert("provider".to_owned(), serde_json::Value::from(provider));
    object.insert(
        "resolution".to_owned(),
        serde_json::Value::from(request.resolution.as_str()),
    );
    if mode == RenderMode::ScoreOnly {
        // 与 MCP `get_song_overview` scoreOnly 同语义（T-FIX-2017560）：
        // 剥离音频派生字段哨兵、写 audioUnavailable/scoreOnly。
        object.insert("scoreOnly".to_owned(), serde_json::Value::from(true));
        strip_audio_fields_for_score_only(object);
    }
    object.insert("cacheHit".to_owned(), serde_json::Value::from(cache_hit));
    object.insert(
        "renderMode".to_owned(),
        serde_json::Value::from(mode.as_str()),
    );

    let mut text = serde_json::to_string_pretty(&data).map_err(|error| {
        OverviewExportError::Render(Box::new(Fault::domain(
            yeban_mcp::tools::ErrorCode::IoError,
            format!("总览序列化失败（实现级状况，不应发生）: {error}"),
        )))
    })?;
    text.push('\n');

    let report: SaveReport = write_file_atomically(text.as_bytes(), path).map_err(|source| {
        OverviewExportError::Save {
            path: path.to_path_buf(),
            source,
        }
    })?;

    Ok(OverviewExportReport {
        path: report.path,
        bytes: report.bytes,
        bars: overview.bar_series.len(),
        resolution: request.resolution.as_str(),
        profile: "default",
        provider,
        mode,
        format: ExportFormat::Json,
        lufs: lufs_range(&overview),
        climax_bar: overview.structural_summary.climax_bar,
        anomalies: overview.structural_summary.detected_anomalies.len(),
        cache_hit,
    })
}

/// 算一份总览并**原子**落盘成 HTML 报告，返回实测读数。
pub fn export_song_overview_html(
    project: &YebanProjectV1,
    path: &Path,
    project_dir: Option<&Path>,
    assets: &[(AssetHash, Vec<u8>)],
    mode: RenderMode,
) -> Result<OverviewExportReport, OverviewExportError> {
    let mut session = OverviewSession::new(project_dir, assets);
    export_song_overview_html_in(&mut session, project, path, mode)
}

/// [`export_song_overview_html`] 的共享会话版：与 JSON 出口共用 `session`
pub fn export_song_overview_html_in(
    session: &mut OverviewSession,
    project: &YebanProjectV1,
    path: &Path,
    mode: RenderMode,
) -> Result<OverviewExportReport, OverviewExportError> {
    let (overview, provider, request, cache_hit) = session.compute(project, mode)?;
    let text = if mode == RenderMode::ScoreOnly {
        overview_html_report_score_only_with_title(&overview, &project.title)
    } else {
        overview_html_report_with_title(&overview, &project.title)
    };
    let report: SaveReport = write_file_atomically(text.as_bytes(), path).map_err(|source| {
        OverviewExportError::Save {
            path: path.to_path_buf(),
            source,
        }
    })?;
    Ok(OverviewExportReport {
        path: report.path,
        bytes: report.bytes,
        bars: overview.bar_series.len(),
        resolution: request.resolution.as_str(),
        profile: "default",
        provider,
        mode,
        format: ExportFormat::Html,
        lufs: lufs_range(&overview),
        climax_bar: overview.structural_summary.climax_bar,
        anomalies: overview.structural_summary.detected_anomalies.len(),
        cache_hit,
    })
}

/// 有声小节的 `lufs_short` 范围。
fn lufs_range(overview: &yeban_mcp::output_schema::SongOverview) -> Option<(f64, f64)> {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for row in &overview.bar_series {
        if row.lufs_short > -69.9 {
            low = low.min(row.lufs_short);
            high = high.max(row.lufs_short);
        }
    }
    (low <= high).then_some((low, high))
}

#[cfg(test)]
mod score_only_cli_alignment_tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "yeban-overview-score-only-{}-{name}",
            std::process::id()
        ))
    }

    /// T-FIX-2017560：CLI score-only JSON 与 MCP 同语义——剥离音频派生
    /// 字段、写 `audioUnavailable:true` 与 `scoreOnly:true`。
    #[test]
    fn cli_score_only_json_strips_audio_fields() {
        let project = YebanProjectV1::default();
        let path = temp_path("score.json");
        let report = export_song_overview(&project, &path, None, &[], RenderMode::ScoreOnly)
            .expect("score-only JSON 导出应成功");
        assert_eq!(report.mode, RenderMode::ScoreOnly);
        let text = std::fs::read_to_string(&path).expect("读回 JSON");
        let _ = std::fs::remove_file(&path);
        let data: serde_json::Value = serde_json::from_str(&text).expect("JSON 可解析");
        assert_eq!(data["scoreOnly"], serde_json::Value::from(true));
        assert_eq!(data["audioUnavailable"], serde_json::Value::from(true));
        assert_eq!(data["renderMode"], serde_json::Value::from("score-only"));
        assert!(
            data["structural_summary"].get("dynamic_range_lu").is_none(),
            "dynamic_range_lu 哨兵不得留存: {text}"
        );
        for row in data["bar_series"].as_array().expect("bar_series 数组") {
            for field in ["lufs_short", "lufs_momentary_max", "bands_tilted_db"] {
                assert!(row.get(field).is_none(), "{field} 应被剥离: {row}");
            }
        }
    }

    /// T-FIX-2017560：CLI score-only HTML 带与 MCP 相同的声明横幅。
    #[test]
    fn cli_score_only_html_carries_banner() {
        let project = YebanProjectV1::default();
        let path = temp_path("score.html");
        export_song_overview_html(&project, &path, None, &[], RenderMode::ScoreOnly)
            .expect("score-only HTML 导出应成功");
        let text = std::fs::read_to_string(&path).expect("读回 HTML");
        let _ = std::fs::remove_file(&path);
        assert!(
            text.contains("score-only-note") && text.contains("本次没有做音频分析"),
            "HTML 应带 score-only 声明横幅"
        );
    }
}
