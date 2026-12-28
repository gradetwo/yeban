//! `get_song_overview` 的**真实 provider**（设计稿 `yeban-songmap-design.md`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{Value, json};

use yeban_model::song_overview::score_input_from_project;
use yeban_model::{AssetHash, EntityId, YebanProjectV1};
use yeban_render::engine_source::{ArmedSfzInput, ArmedSfzSample};
use yeban_render::song_overview::{
    AnalysisOptions, ClashSeverity as DspClashSeverity, NO_ENVELOPE, RenderSettings,
    SongOverview as DspSongOverview, SongOverviewCache, TensionProfile,
    analyze_song_overview_with_options, cached_overview, song_overview_hash,
};

use crate::domain::error::Fault;
use crate::domain::render::resolve_sampler_path;
use crate::domain::sfz::{
    SampleLimits, SampleStore, SampledProviderTable, TrackSampleCache, load_with,
    load_with_embedded,
};
use crate::domain::song_overview::{
    Profile as McpProfile, Resolution, SongOverviewProvider, SongOverviewRequest,
};
use crate::output_schema::{
    BAND_DEFINITIONS_HZ, BarOverlap, BarRow, BestMatch, ClashTrackRef, DetectedAnomaly,
    FrequencyClashEntry, FrequencyClashSummary, RepeatedPassage, RepetitionSummary, SongMeta,
    SongOverview as McpSongOverview, StructuralSummary,
};

/// 真实 provider 的自述名（进响应 `data.provider`；stub 的是 `"stub"`）。
pub const PROVIDER_NAME: &str = "real";

/// provider 的会话上下文：磁盘腿的工程目录 + 内嵌腿的会话 CAS 池。
#[derive(Debug)]
pub struct ProviderContext {
    /// 磁盘腿 SFZ 解析的工程目录（`None` = 内存会话 / 无磁盘对应物）。
    project_dir: Option<PathBuf>,
    /// 会话 CAS 池（内嵌腿的 SFZ 文本与样本由此取；没有内嵌绑定时一次都不读）。
    assets: Arc<BTreeMap<AssetHash, Vec<u8>>>,
    /// 上一次 [`ProviderContext::sync_from`] 记下的同步键
    synced_key: Option<(Option<PathBuf>, Vec<AssetHash>)>,
}

/// [`ProviderContext`] 的共享单元（宿主与 provider 各持一份句柄）。
pub type SharedProviderContext = Arc<RwLock<ProviderContext>>;

impl ProviderContext {
    /// 造一份固定快照的共享上下文（形态 A 挂载 / 批处理导出用）。
    #[must_use]
    pub fn shared(
        project_dir: Option<PathBuf>,
        assets: Arc<BTreeMap<AssetHash, Vec<u8>>>,
    ) -> SharedProviderContext {
        Arc::new(RwLock::new(Self {
            project_dir,
            assets,
            synced_key: None,
        }))
    }

    /// 磁盘腿 SFZ 解析的工程目录。
    #[must_use]
    pub fn project_dir(&self) -> Option<&Path> {
        self.project_dir.as_deref()
    }

    /// 会话 CAS 池（共享句柄；克隆只加引用计数）。
    #[must_use]
    pub fn assets(&self) -> Arc<BTreeMap<AssetHash, Vec<u8>>> {
        Arc::clone(&self.assets)
    }

    /// 按**当前活跃工程**同步（`Domain` 托管形态专用）：工程路径或资产
    pub(crate) fn sync_from(
        &mut self,
        active_path: Option<&Path>,
        assets: Option<&BTreeMap<AssetHash, Vec<u8>>>,
    ) {
        let key = (
            active_path.map(Path::to_path_buf),
            assets
                .map(|pool| pool.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default(),
        );
        if self.synced_key.as_ref() == Some(&key) {
            return;
        }
        self.project_dir = active_path
            .and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
        self.assets = Arc::new(assets.cloned().unwrap_or_default());
        self.synced_key = Some(key);
    }
}

/// 武装时的样本预算：不限（`0` = 不限，见 [`SampleLimits`] 的字段口径）。
const UNLIMITED_SAMPLE_LIMITS: SampleLimits = SampleLimits {
    max_files: 0,
    max_frames: 0,
};

/// 整曲总览图的真实 provider：B 线管线 + §8.2 映射 + 整曲哈希缓存。
#[derive(Debug)]
pub struct RealSongOverviewProvider {
    /// 整曲哈希缓存（`cached_overview` 的那一份；命中时不渲染、不解码）。
    cache: Mutex<SongOverviewCache>,
    /// 会话上下文（工程目录 + CAS 池；见 [`ProviderContext`]）。
    context: SharedProviderContext,
}

impl RealSongOverviewProvider {
    /// 造一个真实 provider（上下文的两种接法见 [`ProviderContext`]）。
    #[must_use]
    pub fn new(context: SharedProviderContext) -> Self {
        Self {
            cache: Mutex::new(SongOverviewCache::new()),
            context,
        }
    }

    /// 缓存命中次数（判据用：第二次同一调用不重算的证据）。
    #[must_use]
    pub fn cache_hits(&self) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .hits()
    }

    /// 缓存未命中次数。
    #[must_use]
    pub fn cache_misses(&self) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .misses()
    }

    /// 此刻的上下文快照（工程目录 + CAS 池句柄；只克隆句柄，不克隆字节）。
    fn context_snapshot(&self) -> (Option<PathBuf>, Arc<BTreeMap<AssetHash, Vec<u8>>>) {
        let context = self
            .context
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            context.project_dir().map(Path::to_path_buf),
            context.assets(),
        )
    }

    /// 预检：只为指定轨子集武装 SFZ（相位对齐只需 2 轨，避免全工程 `O(T)` 装载）。
    pub(crate) fn arm_tracks(
        &self,
        project: &YebanProjectV1,
        engine_hz: f32,
        target_tracks: &[EntityId],
    ) -> Result<BTreeMap<EntityId, ArmedSfzInput>, Fault> {
        let (project_dir, assets) = self.context_snapshot();
        let mut store = SampleStore::new();
        let mut armed = BTreeMap::new();
        for &track_id in target_tracks {
            let Some(binding) = project
                .tracks
                .get(&track_id)
                .and_then(|track| track.sampler.as_ref())
            else {
                continue;
            };
            let external_shift = binding.effective_octave_override().unwrap_or(0);
            let input = self.arm_track(
                &binding.path,
                project,
                engine_hz,
                &mut store,
                project_dir.as_deref(),
                &assets,
                external_shift,
            )?;
            armed.insert(track_id, input);
        }
        Ok(armed)
    }

    /// 预检：把工程里全部待摊平的 SFZ 武装成 `ArmedSfzInput`。
    pub(crate) fn arm_all(
        &self,
        project: &YebanProjectV1,
        engine_hz: f32,
    ) -> Result<BTreeMap<EntityId, ArmedSfzInput>, Fault> {
        let tracks: Vec<EntityId> = project
            .tracks
            .iter()
            .filter_map(|(&id, track)| track.sampler.is_some().then_some(id))
            .collect();
        self.arm_tracks(project, engine_hz, &tracks)
    }

    /// 武装一条轨的 SFZ：内嵌腿与磁盘腿按绑定登记分流。
    // 与 `sfz::load_with` 同一组加载参数，拆结构体反而要跨模块搬运。
    #[allow(clippy::too_many_arguments)]
    fn arm_track(
        &self,
        raw: &str,
        project: &YebanProjectV1,
        engine_hz: f32,
        store: &mut SampleStore,
        project_dir: Option<&Path>,
        assets: &BTreeMap<AssetHash, Vec<u8>>,
        external_shift: i32,
    ) -> Result<ArmedSfzInput, Fault> {
        if project.embedded_samples.contains_key(raw) {
            self.arm_embedded(raw, project, engine_hz, assets, external_shift)
        } else {
            self.arm_disk(raw, engine_hz, store, project_dir, external_shift)
        }
    }

    /// 磁盘腿：解析 → 一次装载（解析 + 逐样本解码）→ 提供表。
    fn arm_disk(
        &self,
        raw: &str,
        engine_hz: f32,
        store: &mut SampleStore,
        project_dir: Option<&Path>,
        external_shift: i32,
    ) -> Result<ArmedSfzInput, Fault> {
        let anchor = match project_dir {
            Some(dir) => dir.join("__active_project__.yeban"),
            None => PathBuf::from("__no_project__"),
        };
        let resolved = resolve_sampler_path(raw, &anchor)?;
        let mut cache = TrackSampleCache::with_limits(store, UNLIMITED_SAMPLE_LIMITS);
        let (load, table) = load_with(
            &resolved,
            engine_hz,
            0,
            false,
            &mut cache,
            None,
            &BTreeMap::new(),
            external_shift,
        )
        .map_err(|fault| {
            sampler_fault(
                raw,
                format!("采样器定义文件读不到或解析不了: {}", fault_message(&fault)),
                Some(resolved.display().to_string()),
            )
        })?;
        Ok(ArmedSfzInput::new(load.path, samples_from_table(table)))
    }

    /// 内嵌腿：SFZ 文本与样本全从会话 CAS 池取，⛔ 不读盘。
    fn arm_embedded(
        &self,
        raw: &str,
        project: &YebanProjectV1,
        engine_hz: f32,
        assets: &BTreeMap<AssetHash, Vec<u8>>,
        external_shift: i32,
    ) -> Result<ArmedSfzInput, Fault> {
        let hash_text = project
            .embedded_samples
            .get(raw)
            .expect("调用方已确认绑定登记在 embedded_samples 里");
        let hash = AssetHash::parse(hash_text).map_err(|error| {
            sampler_fault(
                raw,
                format!("内嵌采样器绑定 `{raw}` 的哈希 `{hash_text}` 非法: {error}"),
                None,
            )
        })?;
        let bytes = assets.get(&hash).ok_or_else(|| {
            sampler_fault(
                raw,
                format!("内嵌采样器定义文件 `{raw}` 的资产 `{hash}` 不在会话 CAS 池里"),
                None,
            )
        })?;
        let text = String::from_utf8(bytes.clone()).map_err(|error| {
            sampler_fault(
                raw,
                format!("内嵌采样器定义文件 `{raw}` 不是合法 UTF-8: {error}"),
                None,
            )
        })?;
        if text
            .lines()
            .any(|line| line.trim_start().starts_with("#include"))
        {
            return Err(sampler_fault(
                raw,
                "内嵌采样器定义文件含 `#include`，Phase 1 不展开（请用磁盘腿）".to_owned(),
                None,
            ));
        }
        let (load, table) = load_with_embedded(
            text.clone(),
            hash_text.clone(),
            raw,
            &project.embedded_samples,
            assets,
            engine_hz,
            0,
            false,
            UNLIMITED_SAMPLE_LIMITS,
            None,
            external_shift,
        )
        .map_err(|fault| {
            sampler_fault(
                raw,
                format!(
                    "内嵌采样器定义文件 `{raw}` 文本非法: {}",
                    fault_message(&fault)
                ),
                None,
            )
        })?;
        Ok(ArmedSfzInput::new(load.path, samples_from_table(table)).with_sfz_text(text))
    }
}

impl SongOverviewProvider for RealSongOverviewProvider {
    fn name(&self) -> &'static str {
        PROVIDER_NAME
    }

    fn overview(
        &self,
        project: &YebanProjectV1,
        request: &SongOverviewRequest,
    ) -> Result<McpSongOverview, Fault> {
        let sample_rate_hz = project.audio_config.sample_rate.hz();
        let settings = RenderSettings::new(sample_rate_hz, 0);
        let options = AnalysisOptions {
            profile: match request.profile {
                McpProfile::Default => TensionProfile::Default,
                McpProfile::Orchestral => TensionProfile::Orchestral,
                McpProfile::Electronic => TensionProfile::Electronic,
            },
            expected_levels: request.expected_levels.clone(),
        };
        let hash = song_overview_hash(project, &settings, &options);
        let peek_hit = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&hash)
            .is_some();
        let armed = if peek_hit {
            None
        } else {
            Some(self.arm_all(project, sample_rate_hz as f32)?)
        };
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (dsp_overview, _hit) =
            cached_overview(&mut cache, project, &settings, &options, |track, raw| {
                armed
                    .as_ref()
                    .and_then(|armed| armed.get(&track).cloned())
                    .unwrap_or_else(|| ArmedSfzInput::empty(raw))
            })
            .map_err(|error| {
                Fault::render_failed(
                    format!("总览渲染失败: {error}"),
                    json!({
                        "reason": "renderFailed",
                        "cause": error.to_string(),
                    }),
                )
            })?;
        let beats = score_input_from_project(project)
            .map_err(|error| {
                Fault::render_failed(
                    format!("谱面投影失败: {error}"),
                    json!({"reason": "loopExpansionTooLarge", "cause": error.to_string()}),
                )
            })?
            .beats_per_bar();
        let tempo_map =
            yeban_model::time_math::TempoMap::new(project.bpm, project.tempo_map.clone());
        let bar_grid =
            yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map);
        Ok(map_song_overview_with_timing(
            &dsp_overview,
            Some(project.id.to_canonical_string()),
            request.resolution,
            beats,
            Some(&tempo_map),
            bar_grid.as_ref(),
        ))
    }
}

/// **纯谱面**总览：不渲染、不解码、不读盘 —— 只有谱面分析与它产生的哨兵。
pub fn score_only_overview(project: &YebanProjectV1) -> Result<McpSongOverview, Fault> {
    score_only_overview_with_resolution(project, Resolution::Bar)
}

/// [`score_only_overview`] 的分辨率形：谱面分析本身是小节级的，拍级行由
pub fn score_only_overview_with_resolution(
    project: &YebanProjectV1,
    resolution: Resolution,
) -> Result<McpSongOverview, Fault> {
    let score = score_input_from_project(project).map_err(|error| {
        Fault::render_failed(
            format!("谱面投影失败: {error}"),
            json!({"reason": "loopExpansionTooLarge", "cause": error.to_string()}),
        )
    })?;
    let beats = score.beats_per_bar();
    let options = AnalysisOptions::default();
    let dsp = analyze_song_overview_with_options(&score, None, &options);
    let tempo_map = yeban_model::time_math::TempoMap::new(project.bpm, project.tempo_map.clone());
    let bar_grid = yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map);
    Ok(map_song_overview_with_timing(
        &dsp,
        Some(project.id.to_canonical_string()),
        resolution,
        beats,
        Some(&tempo_map),
        bar_grid.as_ref(),
    ))
}

/// 采样器失败的结构化错误（`RENDER_FAILED` + `reason: "samplerUnreadable"`，
fn sampler_fault(raw: &str, detail: String, resolved: Option<String>) -> Fault {
    let mut data = json!({
        "reason": "samplerUnreadable",
        "path": raw,
    });
    if let Some(resolved) = resolved
        && let Some(object) = data.as_object_mut()
    {
        object.insert("resolvedPath".to_owned(), Value::from(resolved));
    }
    Fault::render_failed(format!("总览渲染失败：采样器 `{raw}`：{detail}"), data)
}

/// 一份 [`Fault`] 的人话信息（领域失败取 `message`；实现级状况取错误对象
fn fault_message(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => error.message.clone(),
    }
}

/// 提供表 → 引擎武装样本：读到的进表（`Arc` 共享同一份 PCM），读不到的
fn samples_from_table(table: SampledProviderTable) -> Vec<ArmedSfzSample> {
    table
        .into_iter()
        .filter_map(|(raw_path, outcome)| {
            outcome.ok().map(|reading| {
                (
                    raw_path,
                    (
                        Arc::clone(&reading.pcm),
                        reading.channels,
                        reading.sample_hz,
                    ),
                )
            })
        })
        .collect()
}

/// dsp 列式总览 → MCP 行式 §8.2 structs（无外部速度图/拍号图时使用固定 BPM）。
#[must_use]
pub fn map_song_overview(
    overview: &DspSongOverview,
    project_id: Option<String>,
    resolution: Resolution,
    beats_per_bar: u32,
) -> McpSongOverview {
    map_song_overview_with_timing(overview, project_id, resolution, beats_per_bar, None, None)
}

/// dsp 列式总览 → MCP 行式 §8.2 structs（拍级展开尊重 `TempoMap` 与 `BarGrid`）。
#[must_use]
pub fn map_song_overview_with_timing(
    overview: &DspSongOverview,
    project_id: Option<String>,
    resolution: Resolution,
    beats_per_bar: u32,
    tempo_map: Option<&yeban_model::time_math::TempoMap>,
    bar_grid: Option<&yeban_model::BarGrid>,
) -> McpSongOverview {
    let total_bars = overview.song_meta.total_bars as usize;
    let series = &overview.bar_series;
    debug_assert_eq!(series.bar.len(), total_bars, "dsp bar 列长度");
    debug_assert_eq!(series.time_sec.len(), total_bars, "dsp time_sec 列长度");
    debug_assert_eq!(series.section.len(), total_bars, "dsp section 列长度");
    debug_assert_eq!(series.tension.len(), total_bars, "dsp tension 列长度");
    debug_assert_eq!(
        series.valence_hue.len(),
        total_bars,
        "dsp valence_hue 列长度"
    );
    debug_assert_eq!(series.lufs_short.len(), total_bars, "dsp lufs_short 列长度");
    debug_assert_eq!(
        series.lufs_momentary_max.len(),
        total_bars,
        "dsp lufs_momentary_max 列长度"
    );
    debug_assert_eq!(series.score_dyn.len(), total_bars, "dsp score_dyn 列长度");
    debug_assert_eq!(
        series.envelope_lo.len(),
        total_bars,
        "dsp envelope_lo 列长度"
    );
    debug_assert_eq!(
        series.envelope_hi.len(),
        total_bars,
        "dsp envelope_hi 列长度"
    );
    debug_assert_eq!(
        series.target_deviation.len(),
        total_bars,
        "dsp target_deviation 列长度"
    );
    debug_assert_eq!(
        series.density_pitched_onsets_per_beat.len(),
        total_bars,
        "dsp density_pitched 列长度"
    );
    debug_assert_eq!(
        series.density_pitched_duty.len(),
        total_bars,
        "dsp density_pitched_duty 列长度"
    );
    debug_assert_eq!(
        series.density_perc_onsets_per_beat.len(),
        total_bars,
        "dsp density_perc 列长度"
    );
    debug_assert_eq!(series.bands_tilted_db.len(), total_bars, "dsp bands 列长度");

    let ppq = yeban_model::ids::PPQ;
    let mut bar_series: Vec<BarRow> = Vec::with_capacity(total_bars);
    for index in 0..total_bars {
        let envelope_lo = f64::from(series.envelope_lo[index]);
        let envelope_hi = f64::from(series.envelope_hi[index]);
        let bar_num = series.bar[index] as u64;
        let bar_time_sec = if let Some(tm) = tempo_map {
            let bar_idx = bar_num.saturating_sub(1);
            let start_tick = bar_grid
                .and_then(|g| g.bar_start_tick(bar_idx))
                .unwrap_or_else(|| {
                    bar_idx
                        .saturating_mul(u64::from(beats_per_bar.max(1)))
                        .saturating_mul(ppq)
                });
            tm.micros_at_tick(start_tick, ppq)
                .map_or(f64::from(series.time_sec[index]), |us| {
                    us as f64 / 1_000_000.0
                })
        } else {
            f64::from(series.time_sec[index])
        };
        bar_series.push(BarRow {
            bar: bar_num,
            beat: None,
            time_sec: bar_time_sec,
            section: series.section[index].clone(),
            tension: f64::from(series.tension[index]),
            valence_hue: f64::from(series.valence_hue[index]),
            lufs_short: f64::from(series.lufs_short[index]),
            lufs_momentary_max: f64::from(series.lufs_momentary_max[index]),
            score_dyn: f64::from(series.score_dyn[index]),
            envelope_lo: if envelope_lo == f64::from(NO_ENVELOPE) {
                None
            } else {
                Some(envelope_lo)
            },
            envelope_hi: if envelope_hi == f64::from(NO_ENVELOPE) {
                None
            } else {
                Some(envelope_hi)
            },
            target_deviation: f64::from(series.target_deviation[index]),
            density_pitched_onsets_per_beat: f64::from(
                series.density_pitched_onsets_per_beat[index],
            ),
            density_pitched_duty: f64::from(series.density_pitched_duty[index]),
            density_perc_onsets_per_beat: f64::from(series.density_perc_onsets_per_beat[index]),
            bands_tilted_db: series.bands_tilted_db[index].map(f64::from),
        });
    }
    if resolution == Resolution::Beat {
        bar_series = expand_to_beats(
            bar_series,
            beats_per_bar,
            f64::from(overview.song_meta.base_bpm),
            tempo_map,
            bar_grid,
        );
    }
    McpSongOverview {
        schema_version: overview.schema_version.to_owned(),
        project_id,
        song_meta: SongMeta {
            total_bars: overview.song_meta.total_bars as u64,
            duration_sec: f64::from(overview.song_meta.duration_sec),
            base_bpm: f64::from(overview.song_meta.base_bpm),
            key_signature: overview.song_meta.key_signature.clone(),
            profile: overview.song_meta.profile.clone(),
        },
        band_definitions_hz: BAND_DEFINITIONS_HZ,
        structural_summary: StructuralSummary {
            climax_bar: overview.structural_summary.climax_bar as u64,
            climax_tension: f64::from(overview.structural_summary.climax_tension),
            dynamic_range_lu: f64::from(overview.structural_summary.dynamic_range_lu),
            detected_anomalies: overview
                .structural_summary
                .detected_anomalies
                .iter()
                .map(|anomaly| DetectedAnomaly {
                    bars: [u64::from(anomaly.bars[0]), u64::from(anomaly.bars[1])],
                    anomaly_type: anomaly.anomaly_type.as_str().to_owned(),
                    description: anomaly.description.clone(),
                })
                .collect(),
        },
        repetition: RepetitionSummary {
            best_matches: overview
                .repetition
                .best_matches
                .iter()
                .map(|best| BestMatch {
                    bar_a: u64::from(best.bar_a),
                    bar_b: u64::from(best.bar_b),
                    similarity: f64::from(best.similarity),
                })
                .collect(),
            mechanical_index: f64::from(overview.repetition.mechanical_index),
            repeated_passages: overview
                .repetition
                .repeated_passages
                .iter()
                .map(|passage| RepeatedPassage {
                    bars: [u64::from(passage.bars[0]), u64::from(passage.bars[1])],
                    source_bars: [
                        u64::from(passage.source_bars[0]),
                        u64::from(passage.source_bars[1]),
                    ],
                    mean_similarity: f64::from(passage.mean_similarity),
                })
                .collect(),
        },
        frequency_clash: FrequencyClashSummary {
            total_groups: overview.frequency_clash.total_groups as u64,
            overall_overlap: f64::from(overview.frequency_clash.overall_overlap),
            bar_overlaps: overview
                .frequency_clash
                .bar_overlaps
                .iter()
                .map(|bar| BarOverlap {
                    bar: u64::from(bar.bar),
                    overlap: f64::from(bar.overlap),
                    max_overlap: f64::from(bar.max_overlap),
                })
                .collect(),
            entries: overview
                .frequency_clash
                .entries
                .iter()
                .map(|entry| FrequencyClashEntry {
                    bar: u64::from(entry.bar),
                    band: entry.band,
                    track_a: ClashTrackRef {
                        track_id: entry.track_a.track_id.clone(),
                        track_name: entry.track_a.track_name.clone(),
                    },
                    track_b: ClashTrackRef {
                        track_id: entry.track_b.track_id.clone(),
                        track_name: entry.track_b.track_name.clone(),
                    },
                    overlap: f64::from(entry.overlap),
                    mean_overlap: f64::from(entry.mean_overlap),
                    gap_db: f64::from(entry.gap_db),
                    severity: match entry.severity {
                        DspClashSeverity::Severe => "severe".to_owned(),
                        DspClashSeverity::Moderate => "moderate".to_owned(),
                        DspClashSeverity::Mild => "mild".to_owned(),
                    },
                    beats: u64::from(entry.beats),
                })
                .collect(),
        },
        bar_series,
    }
}

/// 小节行 → 拍行：有 `BarGrid` 时按小节真实拍数展开；有 `TempoMap` 时按真实变速时间轴换算 `time_sec`。
fn expand_to_beats(
    bar_series: Vec<BarRow>,
    beats_per_bar: u32,
    base_bpm: f64,
    tempo_map: Option<&yeban_model::time_math::TempoMap>,
    bar_grid: Option<&yeban_model::BarGrid>,
) -> Vec<BarRow> {
    let default_beats = beats_per_bar.max(1);
    let beat_sec = if base_bpm > 0.0 && base_bpm.is_finite() {
        60.0 / base_bpm
    } else {
        0.5
    };
    let ppq = yeban_model::ids::PPQ;
    let mut beat_series: Vec<BarRow> =
        Vec::with_capacity(bar_series.len() * default_beats as usize);
    for row in bar_series {
        let bar_idx = row.bar.saturating_sub(1);
        let (bar_start_tick, ticks_per_beat, bar_beats) = if let Some(grid) = bar_grid {
            let start = grid
                .bar_start_tick(bar_idx)
                .unwrap_or(bar_idx * u64::from(default_beats) * ppq);
            let next = grid
                .bar_start_tick(bar_idx + 1)
                .unwrap_or(start + u64::from(default_beats) * ppq);
            let position = grid.position_at(start);
            let ticks_per_beat = position.ticks_per_beat.max(1);
            let beats = next.saturating_sub(start).div_ceil(ticks_per_beat).max(1) as u32;
            (Some(start), ticks_per_beat, beats)
        } else {
            (
                Some(bar_idx * u64::from(default_beats) * ppq),
                ppq,
                default_beats,
            )
        };
        let beat_sec = beat_sec * (ticks_per_beat as f64 / ppq as f64);
        for beat in 1..=bar_beats {
            let mut beat_row = row.clone();
            beat_row.beat = Some(u64::from(beat));
            beat_row.time_sec = if let (Some(tm), Some(start_tick)) = (tempo_map, bar_start_tick) {
                let tick =
                    start_tick.saturating_add(u64::from(beat - 1).saturating_mul(ticks_per_beat));
                tm.micros_at_tick(tick, ppq).map_or_else(
                    || row.time_sec + f64::from(beat - 1) * beat_sec,
                    |us| us as f64 / 1_000_000.0,
                )
            } else {
                row.time_sec + f64::from(beat - 1) * beat_sec
            };
            beat_series.push(beat_row);
        }
    }
    beat_series
}

#[cfg(test)]
mod beat_expansion_tests {
    use super::*;

    #[test]
    fn beat_rows_use_time_signature_beat_length_and_stay_monotonic() {
        let mut project = yeban_model::samples::filled_project();
        project.time_signature = yeban_model::TimeSignature {
            numerator: 6,
            denominator: 8,
        };
        project.time_signature_map.clear();
        let overview = score_only_overview_with_resolution(&project, Resolution::Beat)
            .expect("谱面总览应成功");
        assert!(!overview.bar_series.is_empty(), "fixture 应产生小节/拍行");
        let mut previous = None;
        let mut first_bar_beats = 0usize;
        for row in &overview.bar_series {
            if let Some(previous_time) = previous {
                assert!(
                    row.time_sec > previous_time,
                    "拍行时间必须严格递增: {:?} 之后出现 {}",
                    previous_time,
                    row.time_sec
                );
            }
            previous = Some(row.time_sec);
            if row.bar == 1 {
                first_bar_beats += 1;
            }
        }
        assert_eq!(first_bar_beats, 6, "6/8 小节应展开 6 个八分音符拍");
    }
}
