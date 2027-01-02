//! 整曲多层可视化总览图（设计稿 `yeban-songmap-design.md` Phase 1）：

use std::collections::{BTreeMap, BTreeSet};

use rayon::prelude::*;
use sha2::{Digest, Sha256};
use yeban_dsp::song_overview::{
    AudioInput, StemInput, analyze_song_overview_with_stems,
    analyze_song_overview_with_stems_cached, bar_hashes,
};

/// 同上：真实 provider 的分析选项与纯谱面分析入口（`yeban-mcp` 的
pub use yeban_dsp::song_overview::{
    AnalysisOptions, BAND_DEFINITIONS_HZ, TensionProfile, analyze_song_overview_with_options,
};
/// `yeban-dsp` 总览类型的再导出：`yeban-mcp` 经本 crate 调用 dsp 的 HTML 渲染器
pub use yeban_dsp::song_overview::{
    Anomaly, AnomalyType, BarSeries, BestMatch, NO_ENVELOPE, RepeatedPassage, RepetitionSummary,
    SONG_OVERVIEW_SCHEMA_VERSION, SongMeta, SongOverview, StructuralSummary,
};
/// 同上：小节级双键哈希与分轨增量缓存类型（follow-ons (b)，设计稿 §9.3）。
pub use yeban_dsp::song_overview::{BarHashPair, ClashCacheStats, StemBandCache};
/// 同上：分轨频率打架类型（`yeban-mcp` 的 mcp→dsp 反向映射用：HTML 渲染前把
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
            sample_rate_hz: yeban_model::DEFAULT_SAMPLE_RATE_HZ,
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
    VisibleContentNotRouted {
        /// 非静音摆放的条数。
        placements: usize,
        /// 承载这些摆放、但不在保留子图里的轨数。
        tracks: usize,
    },
    /// 工程里有可见摆放，且至少一条在保留子图上，但仍推导不出帧数。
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
    #[must_use]
    pub fn as_audio_input(&self) -> AudioInput<'_> {
        AudioInput {
            samples: &self.samples,
            sample_rate: self.sample_rate as f32,
        }
    }
}

/// 静音源：给"没有可排程音符的叶节点"占位（`RenderPlan::execute` 要求每个
struct Silence;

impl AudioSource for Silence {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        out.fill(0.0);
        let _ = context;
        Ok(())
    }
}

/// 流式将 `serde_json` 写入 `Sha256`，免去全工程/单轨中间 `Vec<u8>` 与 DOM 分配。
struct Sha256Writer<'a>(&'a mut Sha256);

impl std::io::Write for Sha256Writer<'_> {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 工程 + 渲染设置 + 分析选项的整曲哈希（SHA-256）。
#[must_use]
pub fn song_overview_hash(
    project: &YebanProjectV1,
    settings: &RenderSettings,
    options: &AnalysisOptions,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let streamed_ok = {
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, Sha256Writer(&mut hasher));
        serde_json::to_writer(&mut writer, project).is_ok()
            && std::io::Write::flush(&mut writer).is_ok()
    };
    if !streamed_ok {
        hasher = Sha256::new();
        hasher.update(format!("{project:?}").into_bytes());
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

/// 一条轨的音频指纹（follow-ons (b)）：该轨决定**声音**的字段。
/// 直接流式写入 `Sha256`，免去 `serde_json::Value` DOM 与 `Vec<u8>` 堆分配。
fn track_audio_fingerprint(track: &yeban_model::TrackV3) -> u64 {
    let mut hasher = Sha256::new();
    let streamed_ok = {
        use std::io::Write;
        let mut writer = std::io::BufWriter::with_capacity(4096, Sha256Writer(&mut hasher));
        writer.write_all(b"{\"delay_samples\":").is_ok()
            && serde_json::to_writer(&mut writer, &track.delay_samples).is_ok()
            && writer.write_all(b",\"devices\":").is_ok()
            && serde_json::to_writer(&mut writer, &track.devices).is_ok()
            && writer.write_all(b",\"invert_polarity\":").is_ok()
            && serde_json::to_writer(&mut writer, &track.invert_polarity).is_ok()
            && writer.write_all(b",\"pan\":").is_ok()
            && serde_json::to_writer(&mut writer, &f64::from(track.pan)).is_ok()
            && writer.write_all(b",\"preset\":").is_ok()
            && serde_json::to_writer(&mut writer, &track.preset).is_ok()
            && writer.write_all(b",\"sampler\":").is_ok()
            && serde_json::to_writer(&mut writer, &track.sampler).is_ok()
            && writer.write_all(b",\"volume_db\":").is_ok()
            && serde_json::to_writer(&mut writer, &f64::from(track.volume_db)).is_ok()
            && writer.write_all(b"}").is_ok()
            && writer.flush().is_ok()
    };
    if !streamed_ok {
        hasher = Sha256::new();
    }
    let digest = hasher.finalize();
    let mut fingerprint = [0u8; 8];
    fingerprint.copy_from_slice(&digest[..8]);
    u64::from_le_bytes(fingerprint)
}

/// 每轨音频指纹（键 = 谱面轨道下标，与 `ScoreInput` 的 `track` 同序：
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
pub fn project_bar_hashes(project: &YebanProjectV1) -> Result<Vec<BarHashPair>, SongOverviewError> {
    let score = score_input_from_project(project)
        .map_err(|error| SongOverviewError::Score(error.to_string()))?;
    Ok(bar_hashes(&score, &track_audio_fingerprints(project)))
}

/// 增量总览缓存（follow-ons (b)）：整曲哈希缓存（[`SongOverviewCache`]，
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
    #[must_use]
    pub const fn last_clash_stats(&self) -> Option<ClashCacheStats> {
        self.last_clash_stats
    }
}

/// 端到端管线（增量版）：与 [`cached_overview`] 同签名、同结果（逐位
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

    let timbre = EngineTimbre::from_project_armed(project, sample_rate as f32, sfz_provider)?;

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

    let macro_index = crate::automation::MacroCascade::index_for_project(project);
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    let mut skipped_tracks = Vec::new();
    for node in plan.nodes() {
        let track = some_or_continue!(project.tracks.get(&node));
        let has_incoming = has_audio_incoming(project, &kept, node);
        let effect_indices = plugin_hosting::hosted_effect_indices(track);
        let has_unhosted_effect = plugin_hosting::unhosted_external_devices_for_chain(track)
            .iter()
            .any(|device| device.kind == DeviceKind::ExternalEffect);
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
            base = Some(Box::new(
                PluginTrackSource::new(
                    instance,
                    node,
                    timbre.schedule(node),
                    f64::from(sample_rate),
                    PLUGIN_MAX_BLOCK,
                    pan,
                )?
                .with_cc(project, sample_rate),
            ));
            base_is_real = true;
        } else if is_plugin_track(track) {
            skipped_tracks.push(SkippedTrack {
                track: node,
                reason: SkippedReason::PluginInstrument,
            });
        } else if timbre.scheduled_notes(node) > 0 || timbre.has_cc_trigger_regions(node) {
            let pan = centered_pan_gains(track.pan, |pan| {
                pan_gains(pan, PanLaw::from_model(project.audio_config.pan_law))
            });
            base = Some(Box::new(
                timbre
                    .track_source(node)?
                    .with_pan(pan)
                    .with_cc(project)
                    .with_instrument_automation(project),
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
        if base_is_real {
            if let Some(mut source) = base {
                for index in effect_indices {
                    let mut instance =
                        plugin_hosting::load_hosted_effect(track, index).map_err(|error| {
                            SongOverviewError::Render(RenderError::Source {
                                node,
                                message: error,
                            })
                        })?;
                    let param_lanes = plugin_hosting::collect_external_plugin_param_lanes(
                        project,
                        node,
                        index,
                        sample_rate,
                        instance.as_mut(),
                    );
                    source = Box::new(
                        PluginEffectSource::new(
                            instance,
                            source,
                            node,
                            f64::from(sample_rate),
                            PLUGIN_MAX_BLOCK,
                        )?
                        .with_param_lanes(param_lanes),
                    );
                }
                let auto = crate::automation::TrackGainAutomation::new_with_macro_index(
                    project,
                    node,
                    sample_rate,
                    &macro_index,
                );
                if !auto.is_identity() {
                    source = Box::new(AutomatedGainSource {
                        inner: source,
                        auto,
                    });
                }
                sources.insert(node, source);
            }
        } else {
            if let Some(mut source) = base {
                let auto = crate::automation::TrackGainAutomation::new_with_macro_index(
                    project,
                    node,
                    sample_rate,
                    &macro_index,
                );
                if !auto.is_identity() {
                    source = Box::new(AutomatedGainSource {
                        inner: source,
                        auto,
                    });
                }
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

/// 逐轨渲染用的源节点：在结构源节点里再剔掉空轨与不可听（静音/被独奏排除）轨。
fn source_nodes(
    project: &YebanProjectV1,
    sample_rate: u32,
    seed: u64,
) -> Result<Vec<EntityId>, SongOverviewError> {
    Ok(structural_source_nodes(project, sample_rate, seed)?
        .into_iter()
        .filter(|node| {
            project.track_is_audible(*node)
                && project
                    .tracks
                    .get(node)
                    .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
        })
        .collect())
}

/// 逐轨 solo 渲染给定的源节点（`render_stems_to_buffers` 与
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
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let sidechain_sources: BTreeSet<EntityId> = project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind == yeban_model::RoutingKind::Sidechain)
        .map(|edge| edge.source_node)
        .collect();

    let sample_rate = project.audio_config.sample_rate.hz();
    if settings.sample_rate_hz != sample_rate {
        return Err(SongOverviewError::SampleRateMismatch {
            expected_hz: sample_rate,
            got_hz: settings.sample_rate_hz,
        });
    }
    let probe_options = RenderOptions::l1(1, 2, sample_rate, settings.seed);
    let probe = RenderPlan::compile(
        &project.routing_graph,
        project.master_bus_track_id,
        probe_options,
    )?;
    let plan_nodes = probe.nodes();
    let kept: BTreeSet<EntityId> = plan_nodes.iter().copied().collect();
    let frames = frames_for_project(project, &kept, sample_rate);
    if frames == 0 {
        return Err(zero_frames_error(project, &kept));
    }

    let has_hosted_plugins = kept.iter().any(|node| {
        project.tracks.get(node).is_some_and(|track| {
            plugin_hosting::hosted_instrument_index(track).is_some()
                || !plugin_hosting::hosted_effect_indices(track).is_empty()
        })
    });

    // 无侧链与外部托管插件的常规工程：共享单次 EngineTimbre / 延迟 / 插入链投影，
    // 非目标静音源轨直接喂 Silence，并用 Rayon 并行渲染各条目标分轨（结果逐位一致且保序）。
    if sidechain_sources.is_empty() && !has_hosted_plugins {
        let target_set: BTreeSet<EntityId> = targets.iter().copied().collect();
        let source_set: BTreeSet<EntityId> = sources.iter().copied().collect();

        let mut base_project = project.clone();
        for track in base_project.tracks.values_mut() {
            track.mute = false;
            track.solo = false;
            track.solo_safe = false;
        }
        if let Some(master) = base_project
            .tracks
            .get_mut(&base_project.master_bus_track_id)
        {
            master.devices.clear();
        }
        for &node in sources {
            if !target_set.contains(&node)
                && let Some(track) = base_project.tracks.get_mut(&node)
            {
                track.mute = true;
                track.sampler = None;
                track.devices.clear();
                track.automation_lanes.clear();
            }
        }

        let timbre =
            EngineTimbre::from_project_armed(&base_project, sample_rate as f32, &mut sfz_provider)?;
        let base_latencies = track_latencies(&base_project.tracks, sample_rate);
        let muted_source_latencies: BTreeMap<EntityId, u32> = sources
            .iter()
            .map(|&node| {
                let lat = base_project.tracks.get(&node).map_or(0, |track| {
                    crate::inserts::lane_chains_max_latency_frames(track, sample_rate)
                });
                (node, lat)
            })
            .collect();
        let base_inserts = project_inserts(&base_project.tracks, sample_rate, base_project.bpm);
        let base_phase_align = project_phase_align(&base_project.tracks);

        // 零延迟且出边仅指向主总线或无插入链汇流总线的静音非目标源轨，
        // 从分轨子图剪除后与保留 Silence 节点 100% 逐位等价，避免 O(T^2) 缓冲分配与嵌套 Rayon 争用。
        let prunable_muted_sources: BTreeSet<EntityId> = sources
            .iter()
            .copied()
            .filter(|&node| {
                muted_source_latencies.get(&node).copied().unwrap_or(0) == 0
                    && base_project.routing_graph.edges.values().all(|edge| {
                        edge.source_node != node
                            || edge.destination_node == base_project.master_bus_track_id
                            || !base_inserts.contains_key(&edge.destination_node)
                    })
            })
            .collect();

        let stem_macro_index = crate::automation::MacroCascade::index_for_project(&base_project);
        let node_audio_clips: BTreeMap<EntityId, bool> = plan_nodes
            .iter()
            .map(|&node| {
                let has = base_project
                    .tracks
                    .get(&node)
                    .is_some_and(|track| track_has_audio_clips(&base_project, track));
                (node, has)
            })
            .collect();
        let node_is_plugin: BTreeMap<EntityId, bool> = plan_nodes
            .iter()
            .map(|&node| {
                let flag = base_project.tracks.get(&node).is_some_and(is_plugin_track);
                (node, flag)
            })
            .collect();
        let node_has_unhosted_effect: BTreeMap<EntityId, bool> = plan_nodes
            .iter()
            .map(|&node| {
                let flag = base_project.tracks.get(&node).is_some_and(|track| {
                    plugin_hosting::unhosted_external_devices_for_chain(track)
                        .iter()
                        .any(|device| device.kind == DeviceKind::ExternalEffect)
                });
                (node, flag)
            })
            .collect();

        return targets
            .par_iter()
            .map(|&target| -> Result<StemBuffer, SongOverviewError> {
                let mut stem_latencies = base_latencies.clone();
                for (&node, &muted_lat) in &muted_source_latencies {
                    if node != target {
                        stem_latencies.insert(node, muted_lat);
                    }
                }
                let stem_inserts: BTreeMap<EntityId, crate::inserts::InsertChain> = base_inserts
                    .iter()
                    .filter(|(id, _)| **id == target || !source_set.contains(id))
                    .map(|(&id, chain)| (id, chain.clone()))
                    .collect();

                let mut stem_graph = yeban_model::RoutingGraph {
                    nodes: base_project
                        .routing_graph
                        .nodes
                        .iter()
                        .copied()
                        .filter(|node| *node == target || !prunable_muted_sources.contains(node))
                        .collect(),
                    edges: base_project
                        .routing_graph
                        .edges
                        .iter()
                        .filter(|(_, edge)| {
                            edge.source_node == target
                                || !prunable_muted_sources.contains(&edge.source_node)
                        })
                        .map(|(&id, &edge)| (id, edge))
                        .collect(),
                };
                stem_graph.sort_nodes();

                let mut options = RenderOptions::l1(frames, 2, sample_rate, settings.seed);
                options.threads = Some(1);
                let mut plan = RenderPlan::compile_with_latencies_and_inserts_and_phase(
                    &stem_graph,
                    base_project.master_bus_track_id,
                    options,
                    &stem_latencies,
                    &stem_inserts,
                    &base_phase_align,
                )?;

                let mut stem_sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
                let mut skipped_tracks = Vec::new();
                let active_nodes: BTreeSet<EntityId> = plan.nodes().into_iter().collect();
                for &node in &plan_nodes {
                    let track = some_or_continue!(base_project.tracks.get(&node));
                    let in_stem_plan = active_nodes.contains(&node);
                    // Compute incoming edges from the pruned stem_graph so AuxReturn nodes whose
                    // upstream muted sources were pruned receive a Silence placeholder instead of
                    // failing RenderPlan::execute.
                    let has_incoming =
                        has_audio_incoming_in_graph(&stem_graph, &active_nodes, node);
                    let is_muted_other = node != target && source_set.contains(&node);
                    let has_unhosted_effect = !is_muted_other
                        && node_has_unhosted_effect
                            .get(&node)
                            .copied()
                            .unwrap_or(false);
                    let is_plugin =
                        !is_muted_other && node_is_plugin.get(&node).copied().unwrap_or(false);
                    let mut base: Option<Box<dyn AudioSource>> = None;
                    let mut base_is_real = false;
                    if is_plugin {
                        skipped_tracks.push(SkippedTrack {
                            track: node,
                            reason: SkippedReason::PluginInstrument,
                        });
                    } else if !is_muted_other
                        && (timbre.scheduled_notes(node) > 0 || timbre.has_cc_trigger_regions(node))
                    {
                        let pan = centered_pan_gains(track.pan, |pan| {
                            pan_gains(pan, PanLaw::from_model(base_project.audio_config.pan_law))
                        });
                        base = Some(Box::new(
                            timbre
                                .track_source(node)?
                                .with_pan(pan)
                                .with_cc(&base_project)
                                .with_instrument_automation(&base_project),
                        ));
                        base_is_real = true;
                    } else if is_muted_other {
                        if timbre.scheduled_notes(node) == 0
                            && node_audio_clips.get(&node).copied().unwrap_or(false)
                        {
                            skipped_tracks.push(SkippedTrack {
                                track: node,
                                reason: SkippedReason::AudioClipsOnly,
                            });
                        }
                    } else if node_audio_clips.get(&node).copied().unwrap_or(false) {
                        skipped_tracks.push(SkippedTrack {
                            track: node,
                            reason: SkippedReason::AudioClipsOnly,
                        });
                    }
                    if in_stem_plan {
                        if base.is_none() && !has_incoming {
                            base = Some(Box::new(Silence));
                        }
                        if let Some(mut source) = base {
                            if !is_muted_other {
                                let auto =
                                    crate::automation::TrackGainAutomation::new_with_macro_index(
                                        &base_project,
                                        node,
                                        sample_rate,
                                        &stem_macro_index,
                                    );
                                if !auto.is_identity() {
                                    source = Box::new(AutomatedGainSource {
                                        inner: source,
                                        auto,
                                    });
                                }
                            }
                            stem_sources.insert(node, source);
                        }
                    }
                    if !base_is_real && has_unhosted_effect {
                        skipped_tracks.push(SkippedTrack {
                            track: node,
                            reason: SkippedReason::PluginEffect,
                        });
                    }
                }

                let output = plan.execute(stem_sources)?;
                let name = project
                    .tracks
                    .get(&target)
                    .map(|track| track.name.clone())
                    .unwrap_or_default();
                Ok(StemBuffer {
                    track: target,
                    name,
                    audio: RenderedAudio {
                        samples: output.samples,
                        sample_rate,
                        frames: output.frames,
                        skipped_tracks,
                    },
                })
            })
            .collect();
    }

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
    let sources: Vec<EntityId> = structural
        .iter()
        .copied()
        .filter(|node| {
            project
                .tracks
                .get(node)
                .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
        })
        .collect();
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

/// 在指定子图内判定节点是否有保留下来的音频入边（排除 Sidechain 键边）。
fn has_audio_incoming_in_graph(
    graph: &yeban_model::RoutingGraph,
    kept: &BTreeSet<EntityId>,
    node: EntityId,
) -> bool {
    graph.edges.values().any(|edge| {
        edge.kind != RoutingKind::Sidechain
            && edge.destination_node == node
            && kept.contains(&edge.source_node)
    })
}

/// 包裹 `TrackGainAutomation` 的轻量音源适配层（仅在存在有效自动化车道时挂载）。
struct AutomatedGainSource {
    inner: Box<dyn AudioSource>,
    auto: crate::automation::TrackGainAutomation,
}

impl AudioSource for AutomatedGainSource {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        self.inner.render_block(context, out)?;
        self.auto
            .apply_ratio_block(out, context.first_frame, context.frames, context.channels);
        Ok(())
    }

    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }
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
        project.placement_is_audible(placement)
            && project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| matches!(entry.content, ClipContent::Audio { .. }))
    })
}

/// 帧数为 0 时把“真空白”与“有内容但不可渲染”分开。
fn zero_frames_error(project: &YebanProjectV1, kept: &BTreeSet<EntityId>) -> SongOverviewError {
    let mut placements = 0usize;
    let mut audible_placements = 0usize;
    let mut kept_audible_placements = 0usize;
    let mut unrouted_tracks = BTreeSet::new();
    for track in project.tracks.values() {
        for placement in track.clips.values() {
            placements = placements.saturating_add(1);
            if !project.placement_is_audible(placement) {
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
            if !project.placement_is_audible(placement) {
                continue;
            }
            let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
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
