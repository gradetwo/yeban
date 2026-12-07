//! 整曲多层可视化总览图（设计稿 `yeban-songmap-design.md` Phase 1）：
//!
//! 工程 → 离线总线音频（内存缓冲）→ dsp 四层分析（[`SongOverview`]）的
//! Phase 1 管线 + 整曲哈希缓存。
//!
//! ## 三条入口
//!
//! - [`render_project_to_buffer`]：给定工程，离线渲染整曲总线音频到内存交错
//!   立体声 `f32` 缓冲（[`AudioInput`] 可直接用的形状）+ 采样率。
//! - [`render_stems_to_buffers`]：逐源轨 solo 渲染（设计稿 §8.2 追加，schema 1.2），
//!   分轨频率打架检测的音频来源；复用分轨导出的 clone-mute-re-render 招数。
//! - [`cached_overview`]：同一哈希直接返回缓存结果（不重算）；工程或渲染设置
//!   任一变化即失效（见 [`song_overview_hash`]）。
//!
//! ## 复用，不另写
//!
//! 渲染复用现有管线，不写第二份合成器：快照投影 + SFZ 武装走
//! [`EngineTimbre`]，调度走 [`RenderPlan`]，插入链走 [`project_inserts`]，
//! PDC 延迟走 [`track_latencies`]，声相走 [`centered_pan_gains`] +
//! `yeban_engine::mixer::pan_gains`（与 CLI 离线导出同一条曲线）。
//! 谱面映射走 `yeban_model::song_overview::score_input_from_project`，
//! 分析走 [`yeban_dsp::song_overview::analyze_song_overview_with_stems`]
//! （分轨版；无分轨时退化为旧行为）。
//!
//! ## 帧数口径（与 `yeban_render_master` 同一条公式）
//!
//! 先以 `frames = 1` 编译一份探针计划取保留子图（剪枝后的节点集），再取
//! 保留节点上全部非静音摆放的末端（摆放末端 + 微时值正偏移的音符尾），
//! 经工程速度图换算成帧。未触发的音符一位都不贡献；音频片段摆放的末端
//! 同样计入（即使该轨的音频本身 Phase 1 不渲染 —— 见下）。
//!
//! ## Phase 1 明确不做的事（不是静默缺失，都记在收据里）
//!
//! - **自动化泳道**（`TrackVolume` / `TrackPan` / `SendGain` /
//!   `DeviceParam` / `Macro`）：不挂接。静态推子与声相走引擎快照与源侧，
//!   插入链走静态投影。带非恒等泳道的工程渲染结果与 `yeban_render_master`
//!   不一致 —— 泳道接线是 Phase 2 的工作。
//! - **音频片段轨**：本 crate 没有音频解码器（`yeban-decode` 刻意不下移，
//!   见 `#270` 的禁区），因此音频片段不出声；相关轨进收据的
//!   [`SkippedTrack`]（[`SkippedReason::AudioClipsOnly`]），源位填静音。
//! - **外置乐器轨**（`ExternalInstrument` 设备）：首台非旁通、带插件绑定的
//!   设备由 [`PluginTrackSource`] 实例化执行（乐器首台胜出，与 MCP 同一条
//!   乐器语义）；未绑定（没有 `plugin` 绑定可实例化）的仍进收据
//!   （[`SkippedReason::PluginInstrument`]），源位填静音；加载／激活失败 ⇒
//!   响亮失败，⛔ 不静默回退到干声或引擎音色。
//! - **外置效果器**：**全部**非旁通、带插件绑定的效果器按设备表顺序由
//!   [`PluginEffectSource`] 串在轨源求和输出之外（GUI 离线全链，
//!   T-FIX-2005373）；未绑定或无源总线轨进收据
//!   （[`SkippedReason::PluginEffect`]）。MCP 旧离线渲染仍走 first-source，
//!   不用本函数。
//! - **混响 / 释放尾巴**：帧数只到谱面末端，不加尾巴（与 `yeban_render_master`
//!   的缺省口径一致）。
//!
//! ## 缓存
//!
//! 整曲哈希 = 工程 JSON（确定性序列化）+ 渲染设置（采样率、种子）+
//! 分析选项（曲风档、期望等级表，Phase 2）的 SHA-256。
//! 哈希只认**内容**：工程里任何一位变化（音符、速度、调号、采样器绑定、
//! 设备参数、元数据时间戳）或渲染设置 / 分析选项变化 ⇒ 哈希变 ⇒ 旧结果失效。
//! 缓存是进程内内存（[`SongOverviewCache`]），不写盘、不碰持久化 AST。
//! 采样率必须与工程 `audio_config` 一致（引擎快照按工程采样率投影），
//! 否则 [`SongOverviewError::SampleRateMismatch`] 响亮失败。

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use yeban_dsp::song_overview::{
    AudioInput, StemInput, analyze_song_overview_with_stems,
    analyze_song_overview_with_stems_cached, bar_hashes,
};

/// 同上：真实 provider 的分析选项与纯谱面分析入口（`yeban-mcp` 的
/// `song_overview_provider` 用：曲风档、期望等级表、只吃谱面的分析函数、
/// 频段定义常量；与上条同款已登记例外，不新增依赖边）。`AnalysisOptions`
/// 原本只是本模块的私有 `use`，随这次再导出升为 `pub use`（同一份导入，
/// ⛔ 不写第二条）。
pub use yeban_dsp::song_overview::{
    AnalysisOptions, BAND_DEFINITIONS_HZ, TensionProfile, analyze_song_overview_with_options,
};
/// `yeban-dsp` 总览类型的再导出：`yeban-mcp` 经本 crate 调用 dsp 的 HTML 渲染器
/// （`yeban-mcp → yeban-render` 是已登记例外；`pub use yeban_dsp::loudness` 同款先例
/// 在 `crate::loudness`）。再导出不新增任何依赖边：`yeban-mcp` 的清单里不出现
/// `yeban-dsp`，守卫 `check_mcp_dependency_direction.py` 仍只认那一条已登记边。
pub use yeban_dsp::song_overview::{
    Anomaly, AnomalyType, BarSeries, BestMatch, NO_ENVELOPE, RepeatedPassage, RepetitionSummary,
    SCHEMA_VERSION, SongMeta, SongOverview, StructuralSummary,
};
/// 同上：小节级双键哈希与分轨增量缓存类型（follow-ons (b)，设计稿 §9.3）。
pub use yeban_dsp::song_overview::{BarHashPair, ClashCacheStats, StemBandCache};
/// 同上：分轨频率打架类型（`yeban-mcp` 的 mcp→dsp 反向映射用：HTML 渲染前把
/// mcp 总览拼回 dsp 总览；与上条同款已登记例外，不新增依赖边）。
pub use yeban_dsp::song_overview::{
    BarOverlap, ClashSeverity, ClashTrackRef, FrequencyClashEntry, FrequencyClashSummary,
};
/// 同上：HTML 渲染器（唯一实现，住在 `yeban-dsp` 的 `song_overview_report`）。
pub use yeban_dsp::song_overview_report::{
    DEFAULT_REPORT_TITLE, render_html_report, render_html_report_with_title,
};
use yeban_engine::mixer::{PanLaw, pan_gains};
use yeban_model::{
    ClipContent, DeviceKind, EntityId, PPQ, RoutingKind, YebanProjectV1,
    song_overview::score_input_from_project,
};

use crate::automation::centered_pan_gains;
use crate::engine_source::{ArmedSfzInput, EngineSourceError, EngineTimbre};
use crate::inserts::project_inserts;
use crate::plugin_effect::PluginEffectSource;
use crate::plugin_hosting::{self, PLUGIN_MAX_BLOCK};
use crate::plugin_source::PluginTrackSource;
use crate::render::{
    AudioSource, BlockContext, RenderError, RenderOptions, RenderPlan, project_phase_align,
    track_latencies,
};

/// 渲染设置（整曲哈希的一半；另一半是工程内容）。
///
/// 采样率必须等于工程 `audio_config.sample_rate`（见模块文档）；线程数不进
/// 哈希 —— 多线程与单线程输出逐位相同（L1 bit-exact 判据守着）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderSettings {
    /// 采样率（Hz）。
    pub sample_rate_hz: u32,
    /// 确定性随机种子（透传给渲染器与样本源）。
    pub seed: u64,
}

impl RenderSettings {
    /// 构造一份渲染设置。
    #[must_use]
    pub const fn new(sample_rate_hz: u32, seed: u64) -> Self {
        Self {
            sample_rate_hz,
            seed,
        }
    }
}

impl Default for RenderSettings {
    /// 48 kHz、种子 0。
    fn default() -> Self {
        Self {
            sample_rate_hz: 48_000,
            seed: 0,
        }
    }
}

/// 本管线的失败原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SongOverviewError {
    /// 引擎快照投影 / SFZ 武装失败。
    Engine(EngineSourceError),
    /// 渲染计划编译 / 执行失败。
    Render(RenderError),
    /// 工程里没有可渲染的内容（帧数为 0）。
    EmptyProject,
    /// 工程里有可见摆放，但没有任何一条位于能到达主总线的轨上。
    ///
    /// 这不是空工程：时间线上有内容，只是路由未接到 Master。状态必须点名
    /// “未路由/不可达内容”，不能退回 [`Self::EmptyProject`] 的中性空文案。
    VisibleContentNotRouted {
        /// 非静音摆放的条数。
        placements: usize,
        /// 承载这些摆放、但不在保留子图里的轨数。
        tracks: usize,
    },
    /// 工程里有可见摆放，且至少一条在保留子图上，但仍推导不出帧数。
    ///
    /// 常见原因：摆放时长为 0、片段池缺条目，或速度图/采样率使
    /// tick → frame 换算失败。仍须响亮失败，⛔ 不当作空工程。
    VisibleContentWithoutFrames {
        /// 非静音摆放的条数。
        placements: usize,
    },
    /// 工程里有摆放，但全部被静音（可见内容存在，但无可听内容）。
    VisibleContentAllMuted {
        /// 摆放总条数。
        placements: usize,
    },
    /// 请求的采样率与工程 `audio_config` 不一致。
    SampleRateMismatch {
        /// 工程的采样率（Hz）。
        expected_hz: u32,
        /// 请求的采样率（Hz）。
        got_hz: u32,
    },
    /// 请求的轨不是源节点（有音频入边或是主总线），不能单独 solo 渲染。
    /// 见 [`render_stems_for_tracks_to_buffers`]。
    NotASourceTrack {
        /// 请求的轨 id。
        track: EntityId,
    },
    /// 谱面投影失败（循环展开超过内存安全上限等）。
    Score(String),
}

impl std::fmt::Display for SongOverviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Engine(error) => write!(f, "引擎快照投影/武装失败: {error}"),
            Self::Render(error) => write!(f, "渲染失败: {error}"),
            Self::EmptyProject => f.write_str("工程里没有可渲染的内容 (0 帧)"),
            Self::VisibleContentNotRouted { placements, tracks } => write!(
                f,
                "工程里有 {placements} 条非静音摆放，但所在的 {tracks} 条轨均未路由到主总线（未路由/不可达内容，未渲染）"
            ),
            Self::VisibleContentWithoutFrames { placements } => write!(
                f,
                "工程里有 {placements} 条非静音摆放，但推导不出帧数（摆放时长为 0、片段池缺条目，或速度图/采样率换算失败）"
            ),
            Self::VisibleContentAllMuted { placements } => write!(
                f,
                "工程里有 {placements} 条摆放，但全部被静音（没有可听内容）"
            ),
            Self::SampleRateMismatch {
                expected_hz,
                got_hz,
            } => write!(
                f,
                "采样率与工程不一致: 工程是 {expected_hz} Hz, 请求是 {got_hz} Hz"
            ),
            Self::NotASourceTrack { track } => {
                write!(f, "轨 {track} 不是源节点，不能单独 solo 渲染")
            }
            Self::Score(error) => write!(f, "谱面投影失败: {error}"),
        }
    }
}

impl std::error::Error for SongOverviewError {}

impl From<EngineSourceError> for SongOverviewError {
    fn from(error: EngineSourceError) -> Self {
        Self::Engine(error)
    }
}

impl From<RenderError> for SongOverviewError {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

/// 一条被跳过的轨（出了静音源、没出声音，原因见 [`SkippedReason`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedTrack {
    /// 轨道身份。
    pub track: EntityId,
    /// 跳过原因。
    pub reason: SkippedReason,
}

/// 跳过一轨的原因（Phase 1 明确不做的两类，见模块文档；插件类见 T-FIX-338）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkippedReason {
    /// 只有音频片段、没有可排程的 MIDI 音符：本 crate 没有音频解码器。
    AudioClipsOnly,
    /// 挂了外置乐器设备但未绑定（没有 `plugin` 绑定可实例化）：源位填静音。
    PluginInstrument,
    /// 外置效果器未执行：未绑定或无源总线轨。第二台及以后绑定效果器已进链。
    PluginEffect,
}

/// 一次整曲离线渲染的产物：内存交错立体声 `f32` 缓冲 + 收据。
#[derive(Clone, Debug)]
pub struct RenderedAudio {
    /// 交错立体声采样（L, R, L, R, …）。
    pub samples: Vec<f32>,
    /// 采样率（Hz；恒等于工程 `audio_config.sample_rate`）。
    pub sample_rate: u32,
    /// 总帧数（= `samples.len() / 2`）。
    pub frames: u64,
    /// 被跳过的轨（出了静音源，原因见 [`SkippedReason`]）。
    pub skipped_tracks: Vec<SkippedTrack>,
}

impl RenderedAudio {
    /// 峰值（最大绝对值；空缓冲为 0）。
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.samples
            .iter()
            .fold(0.0f32, |peak, &sample| peak.max(sample.abs()))
    }

    /// 以 [`AudioInput`] 的形状借出本缓冲（可直接喂
    /// [`analyze_song_overview`]）。
    #[must_use]
    pub fn as_audio_input(&self) -> AudioInput<'_> {
        AudioInput {
            samples: &self.samples,
            sample_rate: self.sample_rate as f32,
        }
    }
}

/// 静音源：给"没有可排程音符的叶节点"占位（`RenderPlan::execute` 要求每个
/// 无入边节点都有源；静音是如实上报的 [`SkippedTrack`] 的另一半）。
struct Silence;

impl AudioSource for Silence {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        out.fill(0.0);
        let _ = context;
        Ok(())
    }
}

/// 工程 + 渲染设置 + 分析选项的整曲哈希（SHA-256）。
///
/// 工程侧是 `serde_json` 确定性序列化（`BTreeMap` 键升序、结构体字段定序）；
/// 设置侧是采样率与种子的定长小端字节；选项侧是曲风档名与期望等级表
/// （`BTreeMap` 升序：段落名 + 等级字节）。任一一位变化 ⇒ 哈希变 ⇒ 缓存失效。
/// Phase 2 加选项侧：同一工程换档 / 改期望等级必须是不命中的另一条缓存项，
/// ⛔ 不许返回 Default 档的旧结果。
#[must_use]
pub fn song_overview_hash(
    project: &YebanProjectV1,
    settings: &RenderSettings,
    options: &AnalysisOptions,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    // `YebanProjectV1` 的 `Serialize` 是确定性的（见上）；序列化失败只可能
    // 是内存分配失败 ⇒ 退回 `Debug` 文本（同样确定），⛔ 不 panic。
    match serde_json::to_vec(project) {
        Ok(bytes) => hasher.update(bytes),
        Err(_) => hasher.update(format!("{project:?}").into_bytes()),
    }
    hasher.update(settings.sample_rate_hz.to_le_bytes());
    hasher.update(settings.seed.to_le_bytes());
    hasher.update(options.profile.as_str().as_bytes());
    for (section, level) in &options.expected_levels {
        hasher.update(section.as_bytes());
        hasher.update([*level]);
    }
    let output = hasher.finalize();
    let mut digest = [0u8; 32];
    for (slot, byte) in digest.iter_mut().zip(output.iter()) {
        *slot = *byte;
    }
    digest
}

/// 整曲哈希缓存（Phase 1）：整曲哈希 → [`SongOverview`]。
///
/// 进程内内存，不写盘、不碰持久化 AST。命中计数（[`Self::hits`] /
/// [`Self::misses`]）是"第二次调用不重算"的可测证据。
#[derive(Clone, Debug, Default)]
pub struct SongOverviewCache {
    entries: BTreeMap<[u8; 32], SongOverview>,
    hits: u64,
    misses: u64,
}

impl SongOverviewCache {
    /// 空缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 按哈希查（不计命中数；计数只走 [`Self::get_or_compute`]）。
    #[must_use]
    pub fn get(&self, hash: &[u8; 32]) -> Option<&SongOverview> {
        self.entries.get(hash)
    }

    /// 存入一条结果（同哈希覆盖旧值）。
    pub fn insert(&mut self, hash: [u8; 32], overview: SongOverview) {
        self.entries.insert(hash, overview);
    }

    /// 查缓存，命中返回克隆结果（`hit = true`），未命中跑 `compute` 后存入
    /// 再返回（`hit = false`）。命中/未命中计数各加一。
    pub fn get_or_compute(
        &mut self,
        hash: [u8; 32],
        compute: impl FnOnce() -> SongOverview,
    ) -> (SongOverview, bool) {
        if let Some(cached) = self.entries.get(&hash) {
            self.hits = self.hits.saturating_add(1);
            return (cached.clone(), true);
        }
        self.misses = self.misses.saturating_add(1);
        let overview = compute();
        self.entries.insert(hash, overview.clone());
        (overview, false)
    }

    /// 缓存命中次数。
    #[must_use]
    pub const fn hits(&self) -> u64 {
        self.hits
    }

    /// 缓存未命中次数。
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
}

/// 端到端 Phase 1 管线（带缓存）：谱面映射 → 渲染 → 分析。
///
/// 命中缓存时不渲染、不分析，直接返回克隆结果（`hit = true`）。
/// 未命中时全量跑一遍后把结果存入缓存（`hit = false`）。
/// `options` 是 Phase 2 分析选项（曲风档 / 期望等级表）：进哈希（见
/// [`song_overview_hash`]），也进分析（[`analyze_song_overview_with_stems`]）。
///
/// # Errors
///
/// [`SongOverviewError`]：采样率不一致 / 工程无内容 / 快照武装失败 /
/// 渲染计划编译或执行失败。
pub fn cached_overview<F>(
    cache: &mut SongOverviewCache,
    project: &YebanProjectV1,
    settings: &RenderSettings,
    options: &AnalysisOptions,
    mut sfz_provider: F,
) -> Result<(SongOverview, bool), SongOverviewError>
where
    F: FnMut(EntityId, &str) -> ArmedSfzInput,
{
    let hash = song_overview_hash(project, settings, options);
    if let Some(cached) = cache.get(&hash).cloned() {
        cache.hits = cache.hits.saturating_add(1);
        return Ok((cached, true));
    }
    cache.misses = cache.misses.saturating_add(1);
    let rendered = render_project_to_buffer(project, settings, &mut sfz_provider)?;
    let stems = render_stems_to_buffers(project, settings, &mut sfz_provider)?;
    let score = score_input_from_project(project)
        .map_err(|error| SongOverviewError::Score(error.to_string()))?;
    let audio = rendered.as_audio_input();
    let stem_ids: Vec<String> = stems
        .iter()
        .map(|stem| stem.track.to_canonical_string())
        .collect();
    let stem_inputs: Vec<StemInput<'_>> = stems
        .iter()
        .zip(&stem_ids)
        .map(|(stem, id)| StemInput {
            track_id: id,
            track_name: &stem.name,
            audio: stem.audio.as_audio_input(),
        })
        .collect();
    let overview = analyze_song_overview_with_stems(&score, Some(&audio), &stem_inputs, options);
    cache.insert(hash, overview.clone());
    Ok((overview, false))
}

/// 一条轨的音频指纹（follow-ons (b)）：该轨决定**声音**的字段
/// （采样器绑定、预制状态、设备链、音量、声相、轨延时、极性反转）的
/// 确定性序列化 SHA-256 前 8 字节。轨名、片段、音符不入指纹——它们归
/// 谱面键管。换音色/换 EQ/改推子 ⇒ 指纹变 ⇒ 该轨发声小节的音频键失效。
fn track_audio_fingerprint(track: &yeban_model::TrackV3) -> u64 {
    let payload = serde_json::json!({
        "sampler": track.sampler,
        "preset": track.preset,
        "devices": track.devices,
        "volume_db": track.volume_db,
        "pan": track.pan,
        "delay_samples": track.delay_samples,
        "invert_polarity": track.invert_polarity,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut fingerprint = [0u8; 8];
    fingerprint.copy_from_slice(&digest[..8]);
    u64::from_le_bytes(fingerprint)
}

/// 每轨音频指纹（键 = 谱面轨道下标，与 `ScoreInput` 的 `track` 同序：
/// `display_track_ids` 的枚举序，`score_input_from_project` 同一口径）。
#[must_use]
pub fn track_audio_fingerprints(project: &YebanProjectV1) -> BTreeMap<u32, u64> {
    project
        .display_track_ids()
        .into_iter()
        .enumerate()
        .filter_map(|(index, id)| {
            project
                .tracks
                .get(&id)
                .map(|track| (index as u32, track_audio_fingerprint(track)))
        })
        .collect()
}

/// 工程的小节级双键哈希表（设计稿 §9.3；follow-ons (b)）：谱面投影 +
/// 每轨音频指纹 → [`bar_hashes`]。失效矩阵见 `yeban-dsp` 的
/// [`BarHashPair`] 文档；本函数是纯投影 + 哈希，不渲染、不分析，
/// 毫秒级，可在每次编辑后廉价重算来决定要不要重跑增量分析。
pub fn project_bar_hashes(project: &YebanProjectV1) -> Result<Vec<BarHashPair>, SongOverviewError> {
    let score = score_input_from_project(project)
        .map_err(|error| SongOverviewError::Score(error.to_string()))?;
    Ok(bar_hashes(&score, &track_audio_fingerprints(project)))
}

/// 增量总览缓存（follow-ons (b)）：整曲哈希缓存（[`SongOverviewCache`]，
/// 决定回不回缓存结果）+ 分轨频段能量缓存（[`StemBandCache`]，决定
/// 未命中时分轨 STFT 要算多少）。
///
/// 语义分工：工程任一位变化 ⇒ 整曲哈希变 ⇒ 总览按新版重算（谱面层与
/// 响度层全量，毫秒至百毫秒级）；但分轨 STFT 是全链最贵的一段，增量
/// 版只重算音频键变了的小节（改一音 ⇒ 两小节；其余小节逐位复用）。
/// 进程内内存，不写盘、不碰持久化 AST（与 [`SongOverviewCache`] 同）。
#[derive(Clone, Debug, Default)]
pub struct IncrementalOverviewCache {
    overviews: SongOverviewCache,
    stem_cache: StemBandCache,
    last_clash_stats: Option<ClashCacheStats>,
}

impl IncrementalOverviewCache {
    /// 空缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 内层整曲缓存（命中计数等收据从这里读）。
    #[must_use]
    pub const fn overviews(&self) -> &SongOverviewCache {
        &self.overviews
    }

    /// 内层分轨频段缓存（累计复用/实算拍数从这里读）。
    #[must_use]
    pub const fn stem_cache(&self) -> &StemBandCache {
        &self.stem_cache
    }

    /// 最近一次未命中计算的增量收据（命中整曲缓存时保持上一次的值；
    /// 从未算过时为 `None`）。
    #[must_use]
    pub const fn last_clash_stats(&self) -> Option<ClashCacheStats> {
        self.last_clash_stats
    }
}

/// 端到端管线（增量版）：与 [`cached_overview`] 同签名、同结果（逐位
/// 一致），未命中时分轨打架检测走 [`StemBandCache`] 增量重算。
/// 分轨指纹按轨 id 现算（预设级指纹，见 [`track_audio_fingerprint`]），
/// 与 `render_stems_to_buffers` 的分轨顺序对位。
///
/// # Errors
///
/// 同 [`cached_overview`]。
pub fn cached_overview_incremental<F>(
    cache: &mut IncrementalOverviewCache,
    project: &YebanProjectV1,
    settings: &RenderSettings,
    options: &AnalysisOptions,
    mut sfz_provider: F,
) -> Result<(SongOverview, bool), SongOverviewError>
where
    F: FnMut(EntityId, &str) -> ArmedSfzInput,
{
    let hash = song_overview_hash(project, settings, options);
    if let Some(cached) = cache.overviews.get(&hash).cloned() {
        cache.overviews.hits = cache.overviews.hits.saturating_add(1);
        return Ok((cached, true));
    }
    cache.overviews.misses = cache.overviews.misses.saturating_add(1);
    let rendered = render_project_to_buffer(project, settings, &mut sfz_provider)?;
    let stems = render_stems_to_buffers(project, settings, &mut sfz_provider)?;
    let score = score_input_from_project(project)
        .map_err(|error| SongOverviewError::Score(error.to_string()))?;
    let audio = rendered.as_audio_input();
    let stem_ids: Vec<String> = stems
        .iter()
        .map(|stem| stem.track.to_canonical_string())
        .collect();
    let stem_inputs: Vec<StemInput<'_>> = stems
        .iter()
        .zip(&stem_ids)
        .map(|(stem, id)| StemInput {
            track_id: id,
            track_name: &stem.name,
            audio: stem.audio.as_audio_input(),
        })
        .collect();
    let stem_fingerprints: Vec<u64> = stems
        .iter()
        .map(|stem| {
            project
                .tracks
                .get(&stem.track)
                .map_or(0, track_audio_fingerprint)
        })
        .collect();
    let (overview, stats) = analyze_song_overview_with_stems_cached(
        &score,
        Some(&audio),
        &stem_inputs,
        options,
        &stem_fingerprints,
        &mut cache.stem_cache,
    );
    cache.last_clash_stats = Some(stats);
    cache.overviews.insert(hash, overview.clone());
    Ok((overview, false))
}

/// 给定工程，离线渲染整曲总线音频到内存交错立体声 `f32` 缓冲。
///
/// 复用现有渲染管线（见模块文档）：快照 + SFZ 武装 + `RenderPlan` 执行。
/// SFZ 采样解析走调用方提供的 `sfz_provider`（与
/// [`EngineTimbre::from_project_armed`] 同一形状）：provider 负责
/// embedded_samples 优先、磁盘回退的解析口径（MCP / CLI 各自的既有实现），
/// 本函数只按它返回的 [`ArmedSfzInput`] 武装，不发明第三份解析规则。
/// 没有采样器绑定的工程不会调用 provider。
///
/// # Errors
///
/// [`SongOverviewError`]：采样率不一致 / 工程无内容 / 快照武装失败 /
/// 渲染计划编译或执行失败。
pub fn render_project_to_buffer<F>(
    project: &YebanProjectV1,
    settings: &RenderSettings,
    sfz_provider: F,
) -> Result<RenderedAudio, SongOverviewError>
where
    F: FnMut(EntityId, &str) -> ArmedSfzInput,
{
    let sample_rate = project.audio_config.sample_rate.hz();
    if settings.sample_rate_hz != sample_rate {
        return Err(SongOverviewError::SampleRateMismatch {
            expected_hz: sample_rate,
            got_hz: settings.sample_rate_hz,
        });
    }
    // 1. 探针计划（frames = 1）取保留子图 —— 与 MCP 的探针同一招数：
    //    帧数推导只看能到达 Master 的节点，不看悬挂轨。
    let probe_options = RenderOptions::l1(1, 2, sample_rate, settings.seed);
    let probe = RenderPlan::compile(
        &project.routing_graph,
        project.master_bus_track_id,
        probe_options,
    )?;
    let kept: BTreeSet<EntityId> = probe.nodes().into_iter().collect();
    let frames = frames_for_project(project, &kept, sample_rate);
    if frames == 0 {
        return Err(zero_frames_error(project, &kept));
    }

    // 2. 快照 + SFZ 武装（一次投影，供全部轨共用）。
    let timbre = EngineTimbre::from_project_armed(project, sample_rate as f32, sfz_provider)?;

    // 3. 正式计划：延迟 + 插入链。
    let latencies = track_latencies(&project.tracks, sample_rate);
    let inserts = project_inserts(&project.tracks, sample_rate, project.bpm);
    let options = RenderOptions::l1(frames, 2, sample_rate, settings.seed);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts_and_phase(
        &project.routing_graph,
        project.master_bus_track_id,
        options,
        &latencies,
        &inserts,
        &project_phase_align(&project.tracks),
    )?;

    // 4. 逐轨装源：插件乐器轨（首台已装载的胜出）走插件源，有排程音符的轨
    //    走引擎源（声相 + CC 探针）；未绑定的外置乐器轨与纯音频轨进收据、源位
    //    填静音；无音符的叶节点填静音；无音符的总线节点不需要源（`execute`
    //    只要求无入边节点有源）。**全部**已装载的效果器按设备表顺序串在基源
    //    之外（GUI 全链）；无基源可包的效果器（静音占位／无源总线轨）与未绑定
    //    效果器一律进收据，⛔ 不静默按干声混过去。
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    let mut skipped_tracks = Vec::new();
    for node in plan.nodes() {
        let Some(track) = project.tracks.get(&node) else {
            continue;
        };
        let has_incoming = has_audio_incoming(project, &kept, node);
        let effect_indices = plugin_hosting::hosted_effect_indices(track);
        let has_unhosted_effect = plugin_hosting::unhosted_external_devices_for_chain(track)
            .iter()
            .any(|device| device.kind == DeviceKind::ExternalEffect);
        // 1. 选基源（插件乐器胜出 > 引擎源 > 静音占位）；未绑定的外置乐器进收据。
        let mut base: Option<Box<dyn AudioSource>> = None;
        let mut base_is_real = false;
        if let Some(index) = plugin_hosting::hosted_instrument_index(track) {
            let instance =
                plugin_hosting::load_hosted_instrument(track, index).map_err(|error| {
                    SongOverviewError::Render(RenderError::Source {
                        node,
                        message: error,
                    })
                })?;
            let pan = centered_pan_gains(track.pan, |pan| {
                pan_gains(pan, PanLaw::from_model(project.audio_config.pan_law))
            });
            base = Some(Box::new(PluginTrackSource::new(
                instance,
                node,
                timbre.schedule(node),
                f64::from(sample_rate),
                PLUGIN_MAX_BLOCK,
                pan,
            )?));
            base_is_real = true;
        } else if is_plugin_track(track) {
            skipped_tracks.push(SkippedTrack {
                track: node,
                reason: SkippedReason::PluginInstrument,
            });
        } else if timbre.scheduled_notes(node) > 0 {
            let pan = centered_pan_gains(track.pan, |pan| {
                pan_gains(pan, PanLaw::from_model(project.audio_config.pan_law))
            });
            base = Some(Box::new(
                timbre.track_source(node)?.with_pan(pan).with_cc(project),
            ));
            base_is_real = true;
        } else {
            if track_has_audio_clips(project, track) {
                skipped_tracks.push(SkippedTrack {
                    track: node,
                    reason: SkippedReason::AudioClipsOnly,
                });
            }
        }
        if base.is_none() && !has_incoming {
            base = Some(Box::new(Silence));
        }
        // 2. 全部效果器按设备表顺序包在基源之外；无基源可包（静音占位／
        //    无源总线轨）或未绑定效果器 ⇒ 进收据（每轨最多一条 `PluginEffect`）。
        if base_is_real {
            if let Some(mut source) = base {
                for index in effect_indices {
                    let instance =
                        plugin_hosting::load_hosted_effect(track, index).map_err(|error| {
                            SongOverviewError::Render(RenderError::Source {
                                node,
                                message: error,
                            })
                        })?;
                    source = Box::new(PluginEffectSource::new(
                        instance,
                        source,
                        node,
                        f64::from(sample_rate),
                        PLUGIN_MAX_BLOCK,
                    )?);
                }
                sources.insert(node, source);
            }
        } else {
            if let Some(source) = base {
                sources.insert(node, source);
            }
            if !effect_indices.is_empty() || has_unhosted_effect {
                skipped_tracks.push(SkippedTrack {
                    track: node,
                    reason: SkippedReason::PluginEffect,
                });
            }
        }
    }

    // 5. 执行：产物即整曲总线音频。
    let output = plan.execute(sources)?;
    Ok(RenderedAudio {
        samples: output.samples,
        sample_rate,
        frames: output.frames,
        skipped_tracks,
    })
}

/// 一条源轨 solo 渲染出的音频（分轨频率打架检测的输入，见 [`render_stems_to_buffers`]）。
#[derive(Clone, Debug)]
pub struct StemBuffer {
    /// 轨 id。
    pub track: EntityId,
    /// 轨名。
    pub name: String,
    /// 该轨 solo 渲染的音频（与混音同采样率、同帧数）。
    pub audio: RenderedAudio,
}

/// 探针计划取保留子图里的**结构**源节点（主总线除外；与 MCP 的
/// `probe_subgraph` / `is_source_node` 同规则）—— **不**剔空轨。
/// [`source_nodes`] 在此之上再剔空轨；两者的差就是空轨集合。
fn structural_source_nodes(
    project: &YebanProjectV1,
    sample_rate: u32,
    seed: u64,
) -> Result<Vec<EntityId>, SongOverviewError> {
    let probe_options = RenderOptions::l1(1, 2, sample_rate, seed);
    let probe = RenderPlan::compile(
        &project.routing_graph,
        project.master_bus_track_id,
        probe_options,
    )?;
    Ok(probe
        .nodes()
        .into_iter()
        .filter(|node| {
            *node != project.master_bus_track_id
                && probe
                    .bus_reduction_order(*node)
                    .is_none_or(|inputs| inputs.is_empty())
        })
        .collect())
}

/// 逐轨渲染用的源节点：在结构源节点里再剔掉空轨。
fn source_nodes(
    project: &YebanProjectV1,
    sample_rate: u32,
    seed: u64,
) -> Result<Vec<EntityId>, SongOverviewError> {
    Ok(structural_source_nodes(project, sample_rate, seed)?
        .into_iter()
        // ⭐⭐ **空轨不进逐轨渲染**（与 `yeban-app` 的渲染核心、`yeban_export_stems`
        // 同一条判据：没有 clip、也没有绑定采样器 ⇒ 确定输出静音）。
        //
        // 每条源轨都要渲一整条母带长度、并且**留在内存里**（`StemBuffer.audio`
        // 是 266 s / 44.1 kHz / 立体声 f32 ≈ 95.8 MB）。78 条源轨的工程
        // （其中 71 条空轨）就是 7.5 GB —— 实测在这个 8 GB 的 cgroup 上限被
        // OOM 杀（`exit=137`、254 s、无 traceback）。空轨的能量层恒为 −∞ / 全 0，
        // ⛔ 不进任何一张图；把它们渲出来只是把静音抄 71 遍。
        .filter(|node| {
            project
                .tracks
                .get(node)
                .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
        })
        .collect())
}

/// 逐轨 solo 渲染给定的源节点（`render_stems_to_buffers` 与
/// [`render_stems_for_tracks_to_buffers`] 共用的循环体；做法见
/// [`render_stems_to_buffers`] 的文档）。
fn render_stems_for_targets<F>(
    project: &YebanProjectV1,
    settings: &RenderSettings,
    mut sfz_provider: F,
    sources: &[EntityId],
    targets: &[EntityId],
) -> Result<Vec<StemBuffer>, SongOverviewError>
where
    F: FnMut(EntityId, &str) -> ArmedSfzInput,
{
    // 侧链键来源轨不可剥离器件/采样器（即使被 mute，侧链键仍可能驱动目标轨压缩器）。
    let sidechain_sources: std::collections::BTreeSet<EntityId> = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == yeban_model::RoutingKind::Sidechain)
        .map(|edge| edge.source_node)
        .collect();
    let mut stems = Vec::with_capacity(targets.len());
    for &target in targets {
        let mut clone = project.clone();
        for track in clone.tracks.values_mut() {
            track.mute = false;
            track.solo = false;
            track.solo_safe = false;
        }
        if let Some(master) = clone.tracks.get_mut(&clone.master_bus_track_id) {
            master.devices.clear();
        }
        // 只 mute 其余源节点：总线与 master 是目标信号的通路，不动。
        // 非侧链键的被静音源轨顺带清空 sampler/devices/automation（保留 clips 维持全曲长度一致），
        // 避免 T 轨分轨渲染时把 T-1 条静音轨的 SFZ/混响/压缩器重复装载与执行 T 遍（O(T²) → O(T)）。
        for &node in sources {
            if node != target
                && let Some(track) = clone.tracks.get_mut(&node)
            {
                track.mute = true;
                if !sidechain_sources.contains(&node) {
                    track.sampler = None;
                    track.devices.clear();
                    track.automation_lanes.clear();
                }
            }
        }
        let audio = render_project_to_buffer(&clone, settings, &mut sfz_provider)?;
        let name = project
            .tracks
            .get(&target)
            .map(|track| track.name.clone())
            .unwrap_or_default();
        stems.push(StemBuffer {
            track: target,
            name,
            audio,
        });
    }
    Ok(stems)
}

/// 逐源轨 solo 渲染（设计稿 §8.2 追加，schema 1.2；分轨频率打架检测的音频来源）。
///
/// 做法与 MCP 的分轨导出（`yeban_mcp::domain::stems::export`）同一招数，
/// 不另建渲染器：每条源轨各 clone 一份工程 → 试听复位（mute/solo/solo_safe
/// 全清，与 `stems.rs` 的 `project_without_audition` 同语义）→ 清主总线
/// devices（与分轨一致：主总线处理是共用的，分轨各涂一遍会扭曲各轨频段
/// 相对关系）→ 除目标轨外的其余**源节点** mute → [`render_project_to_buffer`]。
/// mute 经引擎快照生效（静音轨渲染为静音）。总线与 master **不动** —— 它们
/// 是目标轨信号的通路，静音它们会连目标一起消掉（`stems.rs` 同款注释；
/// 本函数初版误 mute 全轨，演示工程 4 条 MIDI 分轨只剩鼓轨出声，遂改）。
///
/// 源节点 = 探针计划里无入边（`bus_reduction_order` 为 None 或空）的节点，
/// 主总线除外；与 MCP 的 `probe_subgraph` / `is_source_node` 同规则（那侧
/// 是 `pub(super)`，本侧自己实现）。有入边 + 自带 clips 的总线源轨跳过，
/// 是 v1 的已知局限（与分轨后端的 `NotASourceNode` 同规则）。
///
/// 成本：N 次渲染（N = 源轨数），与 `--export-stems` 同量级；调用方
/// （[`cached_overview`]）只在缓存未命中时跑。
///
/// # Errors
///
/// [`SongOverviewError`]：采样率不一致 / 工程无内容 / 快照武装失败 /
/// 渲染计划编译或执行失败。
pub fn render_stems_to_buffers<F>(
    project: &YebanProjectV1,
    settings: &RenderSettings,
    sfz_provider: F,
) -> Result<Vec<StemBuffer>, SongOverviewError>
where
    F: FnMut(EntityId, &str) -> ArmedSfzInput,
{
    let sample_rate = project.audio_config.sample_rate.hz();
    if settings.sample_rate_hz != sample_rate {
        return Err(SongOverviewError::SampleRateMismatch {
            expected_hz: sample_rate,
            got_hz: settings.sample_rate_hz,
        });
    }
    let sources = source_nodes(project, sample_rate, settings.seed)?;
    render_stems_for_targets(project, settings, sfz_provider, &sources, &sources)
}

/// 只渲染给定的几条源轨（自动相位对齐的音频来源；与 [`render_stems_to_buffers`]
/// 同一条 clone-mute-re-render 招数，只是不渲染无关的轨）。
///
/// 成本：一次调用至多渲染 `targets.len()` 次（不是全工程源轨数）。
/// 目标轨分三类：有内容的源轨真渲染；**空轨**（结构上是源节点，但没有
/// clip、也没有绑定采样器 ⇒ 确定输出静音）**不报错、也不真渲染** —— 直接
/// 合成一条与真渲染同帧数的全零 stem，调用方按静音处理（与逐轨总览剔除
/// 空轨同一条内存口径，但本函数的契约是把静音交回调用方判读，⛔ 不能把
/// 空轨误报成「不是源节点」）；其余（主总线、有音频入边的总线轨）不是
/// 源节点 ⇒ [`SongOverviewError::NotASourceTrack`]。
///
/// # Errors
///
/// [`SongOverviewError`]：采样率不一致 / 工程无内容 / 快照武装失败 /
/// 渲染计划编译或执行失败 / 目标轨不是源节点。
pub fn render_stems_for_tracks_to_buffers<F>(
    project: &YebanProjectV1,
    settings: &RenderSettings,
    sfz_provider: F,
    targets: &[EntityId],
) -> Result<Vec<StemBuffer>, SongOverviewError>
where
    F: FnMut(EntityId, &str) -> ArmedSfzInput,
{
    let sample_rate = project.audio_config.sample_rate.hz();
    if settings.sample_rate_hz != sample_rate {
        return Err(SongOverviewError::SampleRateMismatch {
            expected_hz: sample_rate,
            got_hz: settings.sample_rate_hz,
        });
    }
    let structural = structural_source_nodes(project, sample_rate, settings.seed)?;
    let sources = source_nodes(project, sample_rate, settings.seed)?;
    let mut renderable: Vec<EntityId> = Vec::new();
    let mut silent: Vec<EntityId> = Vec::new();
    for &target in targets {
        if sources.contains(&target) {
            renderable.push(target);
        } else if structural.contains(&target) {
            silent.push(target);
        } else {
            return Err(SongOverviewError::NotASourceTrack { track: target });
        }
    }
    let mut by_track: BTreeMap<EntityId, StemBuffer> = BTreeMap::new();
    if !renderable.is_empty() {
        for stem in
            render_stems_for_targets(project, settings, sfz_provider, &sources, &renderable)?
        {
            by_track.insert(stem.track, stem);
        }
    }
    if !silent.is_empty() {
        // 全零 stem 的帧数必须与真渲染一致（调用方在同一条时间轴上比对）：
        // 有真渲染结果就用它的帧数；一条都没有时按工程帧数公式推导
        //（与 `render_project_to_buffer` 同一条公式：探针保留子图上的
        // 摆放末端最大值）。
        let frames = match by_track.values().next() {
            Some(stem) => stem.audio.frames,
            None => {
                let probe_options = RenderOptions::l1(1, 2, sample_rate, settings.seed);
                let probe = RenderPlan::compile(
                    &project.routing_graph,
                    project.master_bus_track_id,
                    probe_options,
                )?;
                let kept: BTreeSet<EntityId> = probe.nodes().into_iter().collect();
                let frames = frames_for_project(project, &kept, sample_rate);
                if frames == 0 {
                    return Err(zero_frames_error(project, &kept));
                }
                frames
            }
        };
        for target in silent {
            let name = project
                .tracks
                .get(&target)
                .map(|track| track.name.clone())
                .unwrap_or_default();
            by_track.insert(
                target,
                StemBuffer {
                    track: target,
                    name,
                    audio: RenderedAudio {
                        samples: vec![0.0; usize::try_from(frames).unwrap_or(0) * 2],
                        sample_rate,
                        frames,
                        skipped_tracks: Vec::new(),
                    },
                },
            );
        }
    }
    Ok(targets
        .iter()
        .map(|target| {
            by_track
                .remove(target)
                .expect("每个目标轨恰有一条 stem（三分类已逐个处理）")
        })
        .collect())
}

/// 该节点是否有一条来自保留子图的音频入边（侧链边不算音频边）。
fn has_audio_incoming(project: &YebanProjectV1, kept: &BTreeSet<EntityId>, node: EntityId) -> bool {
    project.routing_graph.edges.values().any(|edge| {
        edge.kind != RoutingKind::Sidechain
            && edge.destination_node == node
            && kept.contains(&edge.source_node)
    })
}

/// 该轨是否挂了外置乐器设备（未旁通的 `ExternalInstrument`）。
fn is_plugin_track(track: &yeban_model::TrackV3) -> bool {
    track
        .devices
        .iter()
        .any(|device| !device.bypassed && device.kind == DeviceKind::ExternalInstrument)
}

/// 该轨是否有非静音的音频片段摆放。
fn track_has_audio_clips(project: &YebanProjectV1, track: &yeban_model::TrackV3) -> bool {
    track.clips.values().any(|placement| {
        !placement.muted
            && project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }))
    })
}

/// 帧数为 0 时把“真空白”与“有内容但不可渲染”分开。
///
/// `frames_for_project` 只数保留子图上的摆放；若工程里明明有摆放、却全在
/// 悬挂轨上，旧口径会回报 [`SongOverviewError::EmptyProject`]，界面随即写
/// “工程为空”，与时间线矛盾。这里按内容是否存在、是否可听、是否路由到
/// Master 三档分类，保证只有真正一条摆放都没有时才走中性空状态。
fn zero_frames_error(project: &YebanProjectV1, kept: &BTreeSet<EntityId>) -> SongOverviewError {
    let mut placements = 0usize;
    let mut audible_placements = 0usize;
    let mut kept_audible_placements = 0usize;
    let mut unrouted_tracks = BTreeSet::new();
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            placements = placements.saturating_add(1);
            if placement.muted {
                continue;
            }
            audible_placements = audible_placements.saturating_add(1);
            if kept.contains(&track.id) {
                kept_audible_placements = kept_audible_placements.saturating_add(1);
            } else {
                unrouted_tracks.insert(track.id);
            }
        }
    }
    if placements == 0 {
        return SongOverviewError::EmptyProject;
    }
    if audible_placements == 0 {
        return SongOverviewError::VisibleContentAllMuted { placements };
    }
    if kept_audible_placements == 0 {
        return SongOverviewError::VisibleContentNotRouted {
            placements: audible_placements,
            tracks: unrouted_tracks.len(),
        };
    }
    SongOverviewError::VisibleContentWithoutFrames {
        placements: audible_placements,
    }
}

/// 帧数推导（与 `yeban_render_master` 同一条公式）：保留节点上全部非静音
/// 摆放的末端取最大 —— 摆放末端打底，未触发的音符不贡献，循环展开的音符
/// 尾巴按 `note_copies` + 微时值正偏移计；再经工程速度图换算成帧。
/// 换算失败（非法速度/采样率）⇒ 0 帧（调用方经 [`zero_frames_error`] 分类，
fn frames_for_project(
    project: &YebanProjectV1,
    kept: &BTreeSet<EntityId>,
    sample_rate: u32,
) -> u64 {
    let mut end_tick = 0u64;
    for track in project.tracks.values() {
        if !kept.contains(&track.id) {
            continue;
        }
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            end_tick = end_tick.max(
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks),
            );
            let ClipContent::Midi { notes } = &entry.content else {
                continue;
            };
            for note in notes.values() {
                if !note.triggers(project.rng_seed) {
                    continue;
                }
                let micro = u64::try_from(note.micro_timing_ticks.unwrap_or(0).max(0)).unwrap_or(0);
                // 只求循环展开后的**末端**，不物化逐遍副本：末遍起点可用整数算出。
                // 语义与 `note_copies_limited` 的末项逐位一致（见 `loop_plan.rs`）。
                let copies_end = if let Some(repeat) = placement.loop_repeat().filter(|repeat| {
                    (repeat.start_tick..repeat.end_tick).contains(&note.start_tick)
                }) {
                    let clipped = note
                        .duration_ticks
                        .min(repeat.end_tick.saturating_sub(note.start_tick));
                    if clipped == 0 || note.start_tick >= placement.duration_ticks {
                        None
                    } else {
                        let total = placement
                            .duration_ticks
                            .saturating_sub(note.start_tick)
                            .div_ceil(repeat.period_ticks);
                        let last_start = note.start_tick.saturating_add(
                            total.saturating_sub(1).saturating_mul(repeat.period_ticks),
                        );
                        Some((
                            last_start,
                            clipped.min(placement.duration_ticks.saturating_sub(last_start)),
                        ))
                    }
                } else {
                    Some((note.start_tick, note.duration_ticks))
                };
                if let Some((copy_start, copy_duration)) = copies_end {
                    end_tick = end_tick.max(
                        placement
                            .start_tick
                            .saturating_add(copy_start)
                            .saturating_add(micro)
                            .saturating_add(copy_duration),
                    );
                }
            }
        }
    }
    project
        .tempo()
        .frames_at_tick(end_tick, PPQ, sample_rate)
        .unwrap_or(0)
}
