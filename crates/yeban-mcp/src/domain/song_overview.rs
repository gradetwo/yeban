//! `get_song_overview` —— 整曲多层可视化总览图的 MCP 工具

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
    SONG_OVERVIEW_SCHEMA_VERSION, SongMeta as DspSongMeta, SongOverview as DspSongOverview,
    StructuralSummary as DspStructuralSummary, TensionProfile as DspTensionProfile,
    render_html_report_with_title, song_overview_hash,
};

use crate::output_schema::{
    BAND_DEFINITIONS_HZ, BarRow, DetectedAnomaly, FrequencyClashSummary, RepetitionSummary,
    SongMeta, SongOverview, StructuralSummary,
};
use crate::tools::ToolCall;

use super::error::Fault;
use super::{
    Domain, PendingDisclosure, arg_bool, arg_str, pending_proposals_value, require_active,
};

/// 宿主没有注入 provider 时的 `data.reason`（与 `engineUnavailable` 同款命名）。
pub const PROVIDER_UNAVAILABLE_REASON: &str = "providerUnavailable";

/// 曲风预设档（Phase 2，设计稿 §3.6；MCP 侧的档名表）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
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
pub trait SongOverviewProvider: std::fmt::Debug + Send + Sync {
    /// 自述名（进响应 `data.provider`，供调用方与判据区分 stub 与真实实现）。
    fn name(&self) -> &'static str;

    /// 对给定的活跃工程做一次总览分析。
    fn overview(
        &self,
        _project: &YebanProjectV1,
        request: &SongOverviewRequest,
    ) -> Result<SongOverview, Fault>;
}

/// 共享总览缓存的键（线 H）：整曲指纹 + provider 名 + 分辨率。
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

/// 快速缓存键：以 `Domain::project_digest()`（O(1) 缓存）作前置索引，命中时免重算整曲 `song_overview_hash`。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FastOverviewLookupKey {
    project_digest: String,
    sample_rate_hz: u32,
    profile: Profile,
    expected_levels: BTreeMap<String, u8>,
    provider: String,
    resolution: Resolution,
}

/// 线 H 的**共享计算层**：`get_song_overview` 的会话级总览缓存。
#[derive(Debug, Default)]
pub struct SharedOverviewCache {
    /// 键 → 未取整总览（`BTreeMap`：确定性迭代序，红线 4 的精神）。
    entries: BTreeMap<OverviewCacheKey, SongOverview>,
    /// `Domain::project_digest()` → `OverviewCacheKey` 的 O(1) 前置索引（保留 `song_overview_hash` 的装饰性改动不变性）。
    fast_index: BTreeMap<FastOverviewLookupKey, OverviewCacheKey>,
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

    /// 查缓存：先试 `fast_index`（免重算整曲 `song_overview_hash`），未命中再算真键并回填 `fast_index`。
    fn get_or_compute_with_fast_key(
        &mut self,
        fast_key: Option<FastOverviewLookupKey>,
        build_key: impl FnOnce() -> OverviewCacheKey,
        compute: impl FnOnce() -> Result<SongOverview, Fault>,
    ) -> Result<(SongOverview, bool), Fault> {
        if let Some(ref fk) = fast_key
            && let Some(cached_key) = self.fast_index.get(fk)
            && let Some(cached) = self.entries.get(cached_key)
        {
            self.hits = self.hits.saturating_add(1);
            return Ok((cached.clone(), true));
        }
        let key = build_key();
        let (overview, hit) = self.get_or_compute(&key, compute)?;
        if let Some(fk) = fast_key {
            self.fast_index.insert(fk, key);
        }
        Ok((overview, hit))
    }

    /// 查缓存：命中返回克隆结果（`hit = true`，`compute` 一次都不调）；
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

/// 全精度口径（T-70 / ISS-MY80AOMA-D19A28）：总览数值**不做十进制量化**，
/// 与 query/render 的全精度口径一致。此前 `base_bpm` 舍入到 0.1、
/// `bar_series` 等指标粗舍入到 0.01/0.1 且无步长披露，调用方无法区分
/// 真值与舍入值（如工程 89.999955 BPM 被报成 90.0）。
///
/// 唯一修正：`base_bpm` 以工程的 f64 基准速度为准——provider 侧经 DSP
/// f32 往返（`60.0 / spb`）已丢精度，只有调用方手里的 `project.bpm`
/// 与 query 面逐位一致。派生指标原样透传 provider 的全精度值。
pub fn full_precision(mut overview: SongOverview, base_bpm: f64) -> SongOverview {
    overview.song_meta.base_bpm = base_bpm;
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
#[must_use]
pub fn overview_html_report(overview: &SongOverview) -> String {
    overview_html_report_with_title(overview, DEFAULT_REPORT_TITLE)
}

/// 带标题的转置 + 渲染：标题取当前活跃工程的 `project.title`
#[must_use]
pub fn overview_html_report_with_title(overview: &SongOverview, title: &str) -> String {
    let mut seen = BTreeSet::new();
    let mut rows: Vec<&BarRow> = Vec::new();
    for row in &overview.bar_series {
        if seen.insert(row.bar) {
            rows.push(row);
        }
    }
    let dsp = DspSongOverview {
        schema_version: SONG_OVERVIEW_SCHEMA_VERSION,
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
                        "phase_cancellation" => DspAnomalyType::PhaseCancellation,
                        "dc_offset" => DspAnomalyType::DcOffset,
                        "flat_arrangement" => DspAnomalyType::FlatArrangement,
                        "sub_bass_mud" => DspAnomalyType::SubBassMud,
                        "low_chorus_contrast" => DspAnomalyType::LowChorusContrast,
                        "weak_drop_impact" => DspAnomalyType::WeakDropImpact,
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
    let mut html = render_html_report_with_title(&dsp, title);
    // ISS-MXTGX65Q-C21125: DspBarSeries is bar-level only; disclose clearly when
    // beat-resolution rows were collapsed to bar granularity for the HTML report.
    if rows.len() < overview.bar_series.len() {
        let anchor = "<div class=\"wrap\">";
        let banner = format!(
            "<div class=\"resolution-note\" style=\"padding:10px 12px;margin-bottom:12px;\
             border:1px solid #6b9bd2;background:#182230;color:#dceaff\">\
             Note: HTML report charts render at bar granularity ({} bars; collapsed from {} beat-level rows). \
             Use <code>format: \"json\"</code> to inspect every beat-level row.</div>",
            rows.len(),
            overview.bar_series.len()
        );
        if let Some(pos) = html.find(anchor) {
            html.insert_str(pos + anchor.len(), &banner);
        }
    }
    html
}

/// T-FIX-1132：score-only 的 HTML 报告在通用报告顶部加一条醒目声明。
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

/// 读 `expected_levels` 实参：缺席 ⇒ 空表；对象 ⇒ 逐项校验（值须为 1–5 级，
/// 段落名须是工程实际段落名或 `"Untitled"`，未知键响亮拒绝）。
fn arg_expected_levels(
    call: &ToolCall,
    project: &YebanProjectV1,
) -> Result<BTreeMap<String, u8>, Fault> {
    let Some(value) = call.arguments.get("expected_levels") else {
        return Ok(BTreeMap::new());
    };
    let object = value.as_object().ok_or_else(|| {
        fault_json!(invalid_param, "`expected_levels` 必须是段落名到期望等级（1–5）的对象，如 {\"Chorus\": 5}", "reason": "invalidExpectedLevels",
                "received": value,)
    })?;
    let mut known: Vec<String> = project
        .sections
        .values()
        .map(|section| section.name.clone())
        .collect();
    if !known.iter().any(|name| name == "Untitled") {
        known.push("Untitled".to_owned());
    }
    known.sort();
    known.dedup();
    let mut levels = BTreeMap::new();
    for (section, level) in object {
        if !known.iter().any(|name| name == section) {
            return Err(fault_json!(invalid_param, format!(
                    "`expected_levels` 含未知段落名 `{section}`（不会命中任何小节，不静默忽略）"
                ), "reason": "unknownExpectedLevelSection",
                    "field": format!("expected_levels.{section}"),
                    "section": section,
                    "allowedSections": known,));
        }
        let level = level
            .as_u64()
            .filter(|&v| (1..=5).contains(&v))
            .ok_or_else(|| {
                fault_json!(invalid_param, format!("`expected_levels[\"{section}\"]` 必须是 1–5 的整数，实际收到 {level}"), "reason": "invalidExpectedLevels",
                        "section": section,
                        "received": level,)
            })?;
        levels.insert(section.clone(), u8::try_from(level).expect("1–5 在 u8 内"));
    }
    Ok(levels)
}

/// T-FIX-1132：score-only 下把**音频派生字段**从对外 JSON 里拿掉。
const SCORE_ONLY_AUDIO_BAR_FIELDS: &[&str] =
    &["lufs_short", "lufs_momentary_max", "bands_tilted_db"];
const SCORE_ONLY_AUDIO_SUMMARY_FIELDS: &[&str] = &["dynamic_range_lu"];

/// CLI 出口（`--overview-score-only`）与 MCP 共用同一剥离口径（T-FIX-2017560）。
pub fn strip_audio_fields_for_score_only(object: &mut serde_json::Map<String, Value>) {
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
pub fn plan_song_overview(domain: &Domain, call: &ToolCall) -> Result<super::Plan, Fault> {
    let project = require_active(domain)?;
    let resolution = match arg_str(call, "resolution") {
        None | Some("bar") => Resolution::Bar,
        Some("beat") => Resolution::Beat,
        Some(other) => {
            return Err(
                fault_json!(invalid_param, format!("`resolution` 只接受 \"bar\" 或 \"beat\"，实际收到 \"{other}\""), "reason": "unknownResolution",
                    "accepted": ["bar", "beat"],),
            );
        }
    };
    let profile = match arg_str(call, "profile") {
        None => Profile::Default,
        Some(name) => Profile::from_name(name).ok_or_else(|| {
            fault_json!(invalid_param, format!(
                    "`profile` 只接受 \"default\"、\"orchestral\" 或 \"electronic\"，实际收到 \"{name}\""
                ), "reason": "unknownProfile",
                    "accepted": ["default", "orchestral", "electronic"],)
        })?,
    };
    let format = match arg_str(call, "format") {
        None | Some("json") => OverviewFormat::Json,
        Some("html") => OverviewFormat::Html,
        Some(other) => {
            return Err(
                fault_json!(invalid_param, format!("`format` 只接受 \"json\" 或 \"html\"、实际收到 \"{other}\""), "reason": "unknownFormat",
                    "accepted": ["json", "html"],),
            );
        }
    };
    let expected_levels = arg_expected_levels(call, project)?;
    let include_png_path = arg_bool(call, "include_png_path", false);
    let score_only = arg_bool(call, "scoreOnly", true);
    if format == OverviewFormat::Html && include_png_path {
        return Err(
            fault_json!(invalid_param, "`include_png_path` 只对 `format: \"json\"` 生效：HTML 报告没有 `pngPath` 槽位", "reason": "includePngPathRequiresJson",),
        );
    }
    let projection = yeban_model::song_overview::note_projection_report(project);
    let projection_truncated = projection.truncated();
    let effective_score_only = score_only || projection_truncated;
    // T-81：谱面模式不跑音频分析，`profile`（非缺省档）与非空
    // `expected_levels` 不参与计算——回执必须点名披露，⛔ 不得静默吞掉
    // （否则 anomalies=[] 会被误读成「期望包络无偏离」）。
    let mut ignored_params: Vec<&str> = Vec::new();
    if effective_score_only {
        if profile != Profile::Default {
            ignored_params.push("profile");
        }
        if !expected_levels.is_empty() {
            ignored_params.push("expected_levels");
        }
    }
    let (overview, provider_label, cache_hit) = if effective_score_only {
        let request = SongOverviewRequest {
            resolution,
            profile,
            expected_levels,
        };
        let fast_key = domain
            .project_digest()
            .map(|project_digest| FastOverviewLookupKey {
                project_digest,
                sample_rate_hz: project.audio_config.sample_rate.hz(),
                profile: request.profile,
                expected_levels: request.expected_levels.clone(),
                provider: "score-only".to_owned(),
                resolution: request.resolution,
            });
        let (overview, _internal_hit) = {
            let mut cache = domain
                .song_overview_cache()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.get_or_compute_with_fast_key(
                fast_key,
                || overview_cache_key(project, &request, "score-only"),
                || {
                    crate::song_overview_provider::score_only_overview_with_resolution(
                        project, resolution,
                    )
                },
            )?
        };
        // Preserve documented contract (`cacheHit: false` on scoreOnly) while reusing cached overview.
        (overview, "score-only", false)
    } else {
        let provider = domain.song_overview_provider().ok_or_else(|| {
            fault_json!(conflict, "本会话没有总览分析 provider：宿主既没有注入 provider、也没有装上本 crate \
                 自带的真实 provider，get_song_overview 无法计算总览。", "reason": PROVIDER_UNAVAILABLE_REASON,
                    "form": "stdio",
                    "providerAttached": false,
                    "hint": "宿主应在启动时经 Domain::set_song_overview_provider 注入 provider，\
                             或调用 Domain::install_real_providers 装上自带实现\
                             （分析住在 yeban-dsp、经 yeban-render 接入；\
                             独立 stdio 二进制与 yeban-app 都已这样接线）",)
        })?;
        let request = SongOverviewRequest {
            resolution,
            profile,
            expected_levels,
        };
        let fast_key = domain
            .project_digest()
            .map(|project_digest| FastOverviewLookupKey {
                project_digest,
                sample_rate_hz: project.audio_config.sample_rate.hz(),
                profile: request.profile,
                expected_levels: request.expected_levels.clone(),
                provider: provider.name().to_owned(),
                resolution: request.resolution,
            });
        let (overview, cache_hit) = {
            let mut cache = domain
                .song_overview_cache()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.get_or_compute_with_fast_key(
                fast_key,
                || overview_cache_key(project, &request, provider.name()),
                || provider.overview(project, &request),
            )?
        };
        (overview, provider.name(), cache_hit)
    };
    let mut overview = full_precision(overview, project.bpm);
    populate_project_state_summary(&mut overview, project);
    if format == OverviewFormat::Html {
        let mut html = if effective_score_only {
            overview_html_report_score_only_with_title(&overview, &project.title)
        } else {
            overview_html_report_with_title(&overview, &project.title)
        };
        // ISS-MY7VJDTQ-D6E3D5: HTML 与 JSON 同口径披露未合并提案，
        // 否则报告数值会被误读为已含提案。
        if let Some(pending) = pending_proposals_value(domain, PendingDisclosure::NoSave) {
            let ids = pending["proposalIds"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let notice = format!(
                "<div class=\"pending-proposals-note\" style=\"padding:10px 12px;margin-bottom:12px;\
                 border:1px solid #c8a24a;background:#2a2418;color:#f0e2c0\">\
                pendingProposals: {} 个未合并提案未计入本报告（主分支数值）；\
                 proposalIds: {}{}。{}</div>",
                pending["count"],
                ids,
                if pending["proposalIdsTruncated"].as_bool() == Some(true) {
                    format!("（另有 {} 个未列出）", pending["omittedProposalIdCount"])
                } else {
                    String::new()
                },
                pending["note"].as_str().unwrap_or_default()
            );
            let anchor = "<div class=\"wrap\">";
            if let Some(pos) = html.find(anchor) {
                html.insert_str(pos + anchor.len(), &notice);
            } else {
                html.insert_str(0, &notice);
            }
        }
        if projection_truncated {
            let causes = projection.causes();
            let notice = format!(
                "<div class=\"score-only-note\" style=\"padding:10px 12px;margin-bottom:12px;\
                 border:1px solid #c8a24a;background:#2a2418;color:#f0e2c0\">\
                谱面投影 partial overview：共 {} 个音符事件，超过上限 {}（原因：{}）；\
                 本报告基于前 {} 个音符事件，音频分析已跳过。{}</div>",
                projection.projected_notes,
                projection.cap,
                causes.join(", "),
                projection.cap,
                projection.advice()
            );
            let anchor = "<div class=\"wrap\">";
            if let Some(pos) = html.find(anchor) {
                html.insert_str(pos + anchor.len(), &notice);
            }
        }
        if !ignored_params.is_empty() {
            let notice = format!(
                "<div class=\"score-only-note\" style=\"padding:10px 12px;margin-bottom:12px;\
                 border:1px solid #c8a24a;background:#2a2418;color:#f0e2c0\">\
                 谱面模式未使用参数 {}：它们只在完整音频分析中参与计算\
                 （含 envelope_deviation 异常）；需要其效果请传 scoreOnly:false。</div>",
                ignored_params.join(", ")
            );
            let anchor = "<div class=\"wrap\">";
            if let Some(pos) = html.find(anchor) {
                html.insert_str(pos + anchor.len(), &notice);
            }
        }
        return Ok(super::Plan::SongOverview {
            data: Value::String(html),
        });
    }
    let mut data = serde_json::to_value(&overview).map_err(|error| {
        Fault::io_msg(format!("总览序列化失败（实现级状况，不应发生）: {error}"))
    })?;
    let object = data.as_object_mut().expect("SongOverview 序列化后是对象");
    object.insert("provider".to_owned(), Value::from(provider_label));
    object.insert("resolution".to_owned(), Value::from(resolution.as_str()));
    if effective_score_only {
        object.insert("scoreOnly".to_owned(), Value::from(true));
        strip_audio_fields_for_score_only(object);
    }
    if !ignored_params.is_empty() {
        let warning = serde_json::json!({
            "code": "scoreOnlyParamsIgnored",
            "ignoredParams": ignored_params,
            "hint": "谱面模式（scoreOnly）不跑音频分析，profile/expected_levels 未参与计算，\
                     anomalies 不含 envelope_deviation；需要其效果请传 scoreOnly:false 跑完整分析",
        });
        match object
            .entry("warnings".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
        {
            Some(warnings) => warnings.push(warning),
            None => {
                object.insert("warnings".to_owned(), Value::Array(vec![warning]));
            }
        }
    }
    if projection_truncated {
        object.insert("partial".to_owned(), Value::from(true));
        object.insert("partialReason".to_owned(), Value::from("noteProjectionCap"));
        if !score_only {
            object.insert("requestedScoreOnly".to_owned(), Value::from(false));
        }
    }
    if projection.projected_notes >= projection.cap || projection_truncated {
        let causes = projection.causes();
        let causes_value = Value::Array(
            causes
                .iter()
                .map(|cause| Value::from(*cause))
                .collect::<Vec<_>>(),
        );
        let advice = projection.advice();
        let hint = if projection_truncated {
            format!(
                "谱面投影共 {} 个音符事件，超过上限 {}（原因：{}）：本次返回基于前 {} 个音符事件的 partial overview，音频分析已跳过；{}",
                projection.projected_notes,
                projection.cap,
                causes.join(", "),
                projection.cap,
                advice
            )
        } else {
            format!(
                "谱面投影共 {} 个音符事件，已达到上限 {}（原因：{}）；本次总览完整（cap 恰好用满，未截断）",
                projection.projected_notes,
                projection.cap,
                causes.join(", ")
            )
        };
        object.insert(
            "projection".to_owned(),
            serde_json::json!({
                "projectedNotes": projection.projected_notes,
                "materializedNotes": if projection_truncated { projection.cap } else { projection.projected_notes },
                "cap": projection.cap,
                "truncated": projection_truncated,
                "partial": projection_truncated,
                "loopEnabled": projection.loops_enabled,
                "placementTiling": projection.placement_tiling,
                "audibleMidiPlacements": projection.audible_midi_placements,
                "loopEnabledPlacements": projection.loop_enabled_placements,
                "maxClipPlacementReuse": projection.max_clip_placement_reuse,
                "causes": causes_value,
                "advice": advice,
                "hint": hint,
            }),
        );
    }
    object.insert("cacheHit".to_owned(), Value::from(cache_hit));
    // ISS-MY7VJDTQ-D6E3D5: 与 query/export/save 同口径——有未合并提案
    // 才披露 pendingProposals（count/有界 ids/落盘真话），无则缺席。
    // 披露在缓存之外逐次附加，提案不失效总览缓存也不丢披露。
    if let Some(pending) = pending_proposals_value(domain, PendingDisclosure::NoSave) {
        object.insert("pendingProposals".to_owned(), pending);
    }
    if include_png_path {
        object.insert("pngPath".to_owned(), Value::Null);
        object.insert(
            "pngNote".to_owned(),
            Value::from("Phase 2 再接 Slint 离屏渲染（设计稿 §8.1）：本轮只接受参数、不产 PNG。"),
        );
    }
    Ok(super::Plan::SongOverview { data })
}

/// 一小节的 stub 分量（§3.2 的五个张力分量 + §8.2 的行字段）。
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
pub const ENVELOPE_DEVIATION_ALERT: f64 = 0.15;

/// 期望带偏离异常（Phase 2）：把连续超阈的小节合并成一条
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
fn profile_weights(profile: Profile) -> [f64; 5] {
    match profile {
        Profile::Default => [0.30, 0.20, 0.20, 0.15, 0.15],
        Profile::Orchestral => [0.25, 0.15, 0.30, 0.20, 0.10],
        Profile::Electronic => [0.35, 0.30, 0.10, 0.10, 0.15],
    }
}

/// 期望等级 → 期望带（Phase 2，dsp `envelope_band` 的 f64 复算）：
fn envelope_band_f64(level: u8) -> (f64, f64) {
    let center = 0.1 + 0.2 * f64::from(level - 1);
    ((center - 0.15).max(0.0), (center + 0.15).min(1.0))
}

/// 测试替身 provider：对夹具工程返回上面那组固定序列。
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
        let mut envelope_deviations: Vec<(u64, String, f64)> = Vec::new();
        for (index, bar) in FIXTURE_BARS.iter().enumerate() {
            let bar_no = index as u64 + 1;
            let bar_start_sec = index as f64 * 2.0;
            let tension = tension_of(bar, weights);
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
                time_signature: Some("4/4".to_owned()),
                profile: request.profile.as_str().to_owned(),
            },
            band_definitions_hz: BAND_DEFINITIONS_HZ,
            structural_summary: StructuralSummary {
                climax_bar: climax.bar,
                climax_tension: climax.tension,
                dynamic_range_lu: loudest - quietest,
                detected_anomalies,
            },
            repetition: RepetitionSummary {
                best_matches: Vec::new(),
                mechanical_index: 0.0,
                repeated_passages: Vec::new(),
            },
            frequency_clash: FrequencyClashSummary {
                total_groups: 0,
                overall_overlap: 0.0,
                bar_overlaps: Vec::new(),
                entries: Vec::new(),
            },
            project_state: None,
            bar_series,
        })
    }
}

fn populate_project_state_summary(overview: &mut SongOverview, project: &YebanProjectV1) {
    overview.song_meta.time_signature = Some(format!(
        "{}/{}",
        project.time_signature.numerator, project.time_signature.denominator
    ));
    let mut placement_fade_count = 0usize;
    let mut placement_duration_override_count = 0usize;
    let mut bypassed_device_count = 0usize;
    let mut clip_gain_non_unity_count = 0usize;
    let mut automation_lane_count = 0usize;
    let mut automation_point_count = 0usize;
    for entry in project.clip_pool.values() {
        if let yeban_model::ClipContent::Audio { gain_db, .. } = &entry.content
            && gain_db.abs() > 1e-4
        {
            clip_gain_non_unity_count += 1;
        }
    }
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            if placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some() {
                placement_fade_count += 1;
            }
            if placement.duration_ticks > 0 {
                placement_duration_override_count += 1;
            }
        }
        bypassed_device_count += track.devices.iter().filter(|d| d.bypassed).count();
        automation_lane_count += track.automation_lanes.len();
        automation_point_count += track
            .automation_lanes
            .values()
            .map(|lane| lane.points.len())
            .sum::<usize>();
    }
    overview.project_state = Some(crate::output_schema::ProjectStateSummary {
        scene_count: project.scenes.len(),
        cycle_start_tick: project.transport.cycle_start_tick,
        cycle_end_tick: project.transport.cycle_end_tick,
        cycle_enabled: project.transport.cycle_enabled,
        placement_fade_count,
        placement_duration_override_count,
        bypassed_device_count,
        clip_gain_non_unity_count,
        automation_lane_count,
        automation_point_count,
    });
}
