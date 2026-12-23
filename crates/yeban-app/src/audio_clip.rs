//! 音频片段音源：把工程里**已摆放**的 `ClipContent::Audio` 从归档资产池搬进离线母带。

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_engine::mixer::{PanLaw, pan_gains};
use yeban_engine::synth::{samples_per_tick, tick_to_sample};
use yeban_model::clip_fade::{ClipFadeInterval, ClipFadeWindow, plan_fade_windows};
use yeban_model::time_math::TempoMap;
use yeban_model::{AssetHash, AudioClipTransform, ClipContent, EntityId, YebanProjectV1};
use yeban_render::automation::centered_pan_gains;
use yeban_render::dither::{BitDepth, PcmBuffer};
use yeban_render::render::db_to_linear;
use yeban_render::wav::read_plain_wav_bytes;

/// 音频资产 + 弹性参数位型：离线渲染缓存键（`stretch` / `pitch` 按位区分）。
type AudioTransformKey = (AssetHash, u32, u32, bool);

/// 一份已解码的素材：交织 `f32` ＋ 声道数 ＋ 采样率 ＋ 帧数。
#[derive(Debug)]
pub(crate) struct DecodedAsset {
    /// 交织 `f32`（归一化到 `[-1, 1]`）。
    samples: Vec<f32>,
    /// 素材原始声道数（决定声道布局映射）。
    source_channels: u16,
    /// 本份样本的采样率（Hz）—— 实时注入侧按它决定是否重采样（`#138`）；
    sample_rate: u32,
    /// 帧数（= 样本数 / 声道数）。
    frames: u64,
}

impl DecodedAsset {
    /// 拆成交织样本 ＋ 声道数 ＋ 采样率（注入侧要 `Vec<f32>` 进 `Arc<[f32]>`）。
    #[must_use]
    pub(crate) fn into_parts(self) -> (Vec<f32>, u16, u32) {
        (self.samples, self.source_channels, self.sample_rate)
    }

    /// 帧数（导入侧据此把区域帧长换成 tick）。
    #[cfg(feature = "experimental-logic-import")]
    #[must_use]
    pub(crate) const fn frames(&self) -> u64 {
        self.frames
    }

    /// 素材自身的采样率（Hz）。
    #[cfg(feature = "experimental-logic-import")]
    #[must_use]
    pub(crate) const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

/// 一个资产的解析结果（`Skipped` 的原因会进导出报告）。
#[derive(Clone, Debug)]
pub(crate) enum AssetResolution {
    /// 可用（多个摆放共享同一份 `Arc`，只解码一次）。
    Ready(Arc<DecodedAsset>),
    /// **如实跳过**（原因进 `audio_clips_skipped`）。
    Skipped(String),
}

use yeban_render::clip_source::{ClipPcm, ClipSpan, channel_layout};

impl ClipPcm for DecodedAsset {
    fn samples(&self) -> &[f32] {
        &self.samples
    }

    fn source_channels(&self) -> u16 {
        self.source_channels
    }

    fn frames(&self) -> i64 {
        i64::try_from(self.frames).unwrap_or(i64::MAX)
    }
}

/// 音频片段音源（复用 `yeban_render::clip_source::AudioClipSource` 唯一实现）。
pub(crate) type AudioClipSource = yeban_render::clip_source::AudioClipSource<DecodedAsset>;

/// 一条轨道解析出的音频片段音源 ＋ 两个**分开的读数**。
pub(crate) struct TrackClips {
    /// 每份素材一个源（同一素材的多个摆放共用一个源）。
    pub(crate) sources: Vec<AudioClipSource>,
    /// 真的进了母带的**摆放数**（`#241` 的口径；⛔ 不随循环展开增长）。
    pub(crate) placements: u64,
    /// 实际搬进母带的 **span 数**（`#249`；一个循环摆放 ⇒ N 个 span）。
    pub(crate) span_count: u64,
}

/// 一条轨道的**声相增益**（`(左, 右)`）—— 离线导出里**唯一**的声相入口。
#[must_use]
pub(crate) fn track_pan_gains(
    project: &YebanProjectV1,
    track: &yeban_model::TrackV3,
) -> (f32, f32) {
    centered_pan_gains(track.pan, |pan| {
        pan_gains(pan, PanLaw::from_model(project.audio_config.pan_law))
    })
}

/// 一个音频片段的**逐片段声相增益**（`(左, 右)`）—— 与实时引擎
/// `AudioClipSpan::pan` 的施加口径**同一个**（等功率 −3 dB；`pan == 0` ⇒ `(1, 1)`，
/// 与项目 `pan_law` 无关，实时路径也不读它）。
#[must_use]
fn clip_pan_gains(mix: yeban_model::project::AudioClipMix) -> (f32, f32) {
    centered_pan_gains(mix.pan, |pan| pan_gains(pan, PanLaw::ConstantPowerMinus3dB))
}

/// 单个 tick 的绝对帧（与 [`clip_frame_span`] 及引擎快照**同源**的换算）。
fn tick_frame(tick: u64, tempo: &TempoMap, sample_rate: u32) -> i64 {
    let frame = if tempo.is_constant() {
        tick_to_sample(tick, samples_per_tick(tempo.base_bpm(), sample_rate))
    } else {
        tempo.frames_at_tick(tick, yeban_model::PPQ, sample_rate)
    };
    i64::try_from(frame.unwrap_or(0)).unwrap_or(i64::MAX)
}

/// 按拉伸比缩放帧数，四舍五入且至少 1 帧；恒等比直返（旧工程逐位不变）。
fn scale_clip_frames(frames: i64, stretch_ratio: f32) -> i64 {
    if stretch_ratio == 1.0 {
        return frames;
    }
    let scaled = (frames as f64 * f64::from(stretch_ratio)).round();
    if scaled <= 0.0 {
        1
    } else if scaled >= i64::MAX as f64 {
        i64::MAX
    } else {
        scaled as i64
    }
}

/// 摆放的帧区间 `[start, end)`：**与引擎 `TickTimebase` 同源**的每 tick 帧换算。
fn clip_frame_span(
    start_tick: u64,
    duration_ticks: u64,
    tempo: &TempoMap,
    sample_rate: u32,
) -> (i64, i64) {
    let start = tick_frame(start_tick, tempo, sample_rate);
    let end_tick = start_tick.saturating_add(duration_ticks.max(1));
    let end = tick_frame(end_tick, tempo, sample_rate);
    (start, end.max(start.saturating_add(1)))
}

/// 解析一条轨道上全部**可渲染**的音频摆放。
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_track_clips<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    track_id: EntityId,
    sample_rate: u32,
    out_channels: usize,
    assets: &[(AssetHash, B)],
    cache: &mut BTreeMap<AssetHash, AssetResolution>,
    skipped: &mut Vec<String>,
    static_pan_suppressed: bool,
    static_volume_suppressed: bool,
) -> TrackClips {
    let empty = TrackClips {
        sources: Vec::new(),
        placements: 0,
        span_count: 0,
    };
    let track = some_or_return!(project.tracks.get(&track_id), empty);
    let tempo = project.tempo();
    let audible_map = yeban_engine::routing::resolve_project_solo_audibility(project);
    let audible = audible_map.get(&track_id).copied().unwrap_or(!track.mute);
    let track_volume_db = if static_volume_suppressed {
        0.0
    } else if track.volume_db.is_finite() {
        track.volume_db
    } else {
        0.0
    };
    let mut fade_entries: Vec<(EntityId, ClipFadeInterval)> = Vec::new();
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        if !matches!(entry.content, ClipContent::Audio { .. }) {
            continue;
        }
        let offset = i64::from(placement.offset_samples.unwrap_or(0));
        let transform = entry.content.audio_transform().unwrap_or_default();
        if !transform.is_identity() && placement.loop_repeat().is_some() {
            continue;
        }
        let (base_start, base_end) = clip_frame_span(
            placement.start_tick,
            placement.duration_ticks,
            &tempo,
            sample_rate,
        );
        let base_end = base_end.max(base_start.saturating_add(1));
        let (start, end) = (
            base_start.saturating_add(offset).max(0),
            base_start
                .saturating_add(scale_clip_frames(
                    base_end.saturating_sub(base_start),
                    transform.stretch_ratio,
                ))
                .saturating_add(offset)
                .max(0),
        );
        let end = end.max(start.saturating_add(1));
        let fade_in_frames = placement.fade_in_ticks.map_or(0, |ticks| {
            tick_frame(
                placement.start_tick.saturating_add(ticks),
                &tempo,
                sample_rate,
            )
            .saturating_sub(tick_frame(placement.start_tick, &tempo, sample_rate))
            .max(0)
        });
        let fade_in_frames =
            scale_clip_frames(fade_in_frames, transform.stretch_ratio).min(end - start);
        let fade_out_frames = placement.fade_out_ticks.map_or(0, |ticks| {
            tick_frame(
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks),
                &tempo,
                sample_rate,
            )
            .saturating_sub(tick_frame(
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks.saturating_sub(ticks)),
                &tempo,
                sample_rate,
            ))
            .max(0)
        });
        let fade_out_frames =
            scale_clip_frames(fade_out_frames, transform.stretch_ratio).min(end - start);
        fade_entries.push((
            placement.id,
            ClipFadeInterval {
                start: u64::try_from(start).unwrap_or(0),
                end: u64::try_from(end).unwrap_or(0),
                fade_in_frames: u64::try_from(fade_in_frames).unwrap_or(0),
                fade_out_frames: u64::try_from(fade_out_frames).unwrap_or(0),
                explicit: placement.fade_in_ticks.is_some() || placement.fade_out_ticks.is_some(),
            },
        ));
    }
    fade_entries.sort_by_key(|(_, interval)| interval.start);
    // 自动交叉淡化只由 plan_fade_windows 的 explicit-gate 决定（T-FIX-2016991）：
    // 同轨至少一条摆放显式设了 fade-in/out 才对重叠生成交叉淡化；无显式 fade 的
    // 重叠硬叠加，与引擎实时/MCP 路径一致。⛔ 不得在此预先抬高 fade 帧数或伪造
    // explicit=true，那会绕过 gate、让离线导出与实时播放不一致。
    let fade_plan = plan_fade_windows(
        &fade_entries
            .iter()
            .map(|(_, interval)| *interval)
            .collect::<Vec<_>>(),
    );
    let fade_windows = fade_plan.windows();
    let fade_by_placement: BTreeMap<EntityId, Arc<ClipFadeWindow>> = fade_entries
        .iter()
        .zip(fade_windows.iter())
        .filter(|(_, window)| !window.is_empty())
        .map(|((id, _), window)| (*id, Arc::new(window.clone())))
        .collect();
    let mut per_asset: BTreeMap<AudioTransformKey, (Arc<DecodedAsset>, Vec<ClipSpan>)> =
        BTreeMap::new();
    let mut transform_cache: BTreeMap<AudioTransformKey, Result<Arc<DecodedAsset>, String>> =
        BTreeMap::new();
    let mut placements_total = 0u64;
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        if project.take_groups.contains_key(&placement.id) {
            placements_total = placements_total.saturating_add(1);
            if !audible {
                skipped.push(format!(
                    "轨 {track_id} 被 mute/solo 门控：take 组 {} 不发声",
                    placement.id.to_canonical_string()
                ));
                continue;
            }
            let (pan_l, pan_r) = if static_pan_suppressed {
                (1.0, 1.0)
            } else {
                track_pan_gains(project, track)
            };
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let shift = |frame: i64| frame.saturating_add(offset).max(0);
            let placement_start = tick_frame(placement.start_tick, &tempo, sample_rate);
            let base_source = i64::try_from(placement.source_start_samples.unwrap_or(0))
                .unwrap_or(i64::MAX)
                .max(0);
            let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
            for segment in project.rendered_placement_segments(placement) {
                let Some(segment_entry) = project.clip_pool.get(&segment.clip_id) else {
                    skipped.push(format!(
                        "take 组 {} 的片段 {} 不在片段池里（已跳过该段）",
                        placement.id.to_canonical_string(),
                        segment.clip_id.to_canonical_string()
                    ));
                    continue;
                };
                let ClipContent::Audio { asset, gain_db, .. } = &segment_entry.content else {
                    continue;
                };
                let transform = segment_entry.content.audio_transform().unwrap_or_default();
                let clip_gain_db = if gain_db.is_finite() { *gain_db } else { 0.0 };
                let gain = db_to_linear(clip_gain_db + track_volume_db);
                let (clip_l, clip_r) =
                    clip_pan_gains(segment_entry.content.audio_mix().unwrap_or_default());
                let (gain_l, gain_r) = (gain * pan_l * clip_l, gain * pan_r * clip_r);
                let prepared = match resolve_asset(asset, sample_rate, assets, cache) {
                    AssetResolution::Ready(prepared) => prepared,
                    AssetResolution::Skipped(reason) => {
                        skipped.push(format!(
                            "take 组 {} 的片段 {}：{reason}",
                            placement.id.to_canonical_string(),
                            segment_entry.name
                        ));
                        continue;
                    }
                };
                if channel_layout(prepared.source_channels, out_channels).is_none() {
                    skipped.push(format!(
                        "take 组 {} 的片段 {}：素材 {} 声道无法映射到 {} 声道母线（已跳过该段）",
                        placement.id.to_canonical_string(),
                        segment_entry.name,
                        prepared.source_channels,
                        out_channels
                    ));
                    continue;
                }
                let (seg_start, seg_end) = clip_frame_span(
                    segment.start_tick,
                    segment.end_tick.saturating_sub(segment.start_tick),
                    &tempo,
                    sample_rate,
                );
                let segment_start_frame = tick_frame(segment.start_tick, &tempo, sample_rate);
                let mapped_start = placement_start.saturating_add(scale_clip_frames(
                    seg_start.saturating_sub(placement_start),
                    transform.stretch_ratio,
                ));
                let mapped_end = mapped_start.saturating_add(scale_clip_frames(
                    seg_end.saturating_sub(seg_start),
                    transform.stretch_ratio,
                ));
                let source_offset = scale_clip_frames(
                    base_source.saturating_add(segment_start_frame.saturating_sub(placement_start)),
                    transform.stretch_ratio,
                );
                let key = (
                    asset.clone(),
                    transform.stretch_ratio.to_bits(),
                    transform.pitch_shift_cents.to_bits(),
                    transform.reverse,
                );
                let transformed = match transform_cache.get(&key) {
                    Some(result) => result.clone(),
                    None => {
                        let result = transformed_asset(&prepared, transform);
                        transform_cache.insert(key.clone(), result.clone());
                        result
                    }
                };
                let transformed = match transformed {
                    Ok(asset) => asset,
                    Err(reason) => {
                        skipped.push(format!(
                            "take 组 {} 的片段 {}：{reason}（已跳过该段）",
                            placement.id.to_canonical_string(),
                            segment_entry.name
                        ));
                        continue;
                    }
                };
                let slot = per_asset
                    .entry(key)
                    .or_insert_with(|| (Arc::clone(&transformed), Vec::new()));
                slot.1.push(ClipSpan {
                    start: shift(mapped_start),
                    end: shift(mapped_end),
                    source_offset,
                    gain_l,
                    gain_r,
                    fade_window: fade_window.clone(),
                });
            }
            continue;
        }
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            skipped.push(format!(
                "摆放 {} 引用了片段池里不存在的片段（已跳过）",
                placement.id.to_canonical_string()
            ));
            continue;
        };
        let ClipContent::Audio { asset, gain_db, .. } = &entry.content else {
            continue;
        };
        let transform = entry.content.audio_transform().unwrap_or_default();
        if !audible {
            skipped.push(format!(
                "轨 {track_id} 被 mute/solo 门控：音频片段 {} 不发声",
                entry.name
            ));
            continue;
        }
        let clip_gain_db = if gain_db.is_finite() { *gain_db } else { 0.0 };
        let gain = db_to_linear(clip_gain_db + track_volume_db);
        let (pan_l, pan_r) = if static_pan_suppressed {
            (1.0, 1.0)
        } else {
            track_pan_gains(project, track)
        };
        let (clip_l, clip_r) = clip_pan_gains(entry.content.audio_mix().unwrap_or_default());
        let (gain_l, gain_r) = (gain * pan_l * clip_l, gain * pan_r * clip_r);
        let source_start = scale_clip_frames(
            i64::try_from(placement.source_start_samples.unwrap_or(0))
                .unwrap_or(i64::MAX)
                .max(0),
            transform.stretch_ratio,
        );
        let resolution = resolve_asset(asset, sample_rate, assets, cache);
        let prepared = match resolution {
            AssetResolution::Ready(prepared) => prepared,
            AssetResolution::Skipped(reason) => {
                skipped.push(format!(
                    "片段 {}（{}）：{reason}",
                    entry.name,
                    asset.as_str()
                ));
                continue;
            }
        };
        if channel_layout(prepared.source_channels, out_channels).is_none() {
            skipped.push(format!(
                "片段 {}（{}）：素材 {} 声道无法映射到 {} 声道母线（已跳过，⛔ 不悄悄丢声道）",
                entry.name,
                asset.as_str(),
                prepared.source_channels,
                out_channels
            ));
            continue;
        }
        let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
        let (base_start, base_end) = clip_frame_span(
            placement.start_tick,
            placement.duration_ticks,
            &tempo,
            sample_rate,
        );
        let base_end = base_start.saturating_add(scale_clip_frames(
            base_end.saturating_sub(base_start),
            transform.stretch_ratio,
        ));
        let offset = i64::from(placement.offset_samples.unwrap_or(0));
        let shift = |frame: i64| frame.saturating_add(offset).max(0);
        let (base_start, base_end) = (shift(base_start), shift(base_end));
        let key = (
            asset.clone(),
            transform.stretch_ratio.to_bits(),
            transform.pitch_shift_cents.to_bits(),
            transform.reverse,
        );
        let transformed = match transform_cache.get(&key) {
            Some(result) => result.clone(),
            None => {
                let result = transformed_asset(&prepared, transform);
                transform_cache.insert(key.clone(), result.clone());
                result
            }
        };
        let transformed = match transformed {
            Ok(asset) => asset,
            Err(reason) => {
                skipped.push(format!(
                    "片段 {}（{}）：{reason}（已跳过）",
                    entry.name,
                    asset.as_str()
                ));
                continue;
            }
        };
        let entry = per_asset
            .entry(key)
            .or_insert_with(|| (Arc::clone(&transformed), Vec::new()));
        if let Some(repeat) = placement.loop_repeat() {
            let base_start_frames = tick_frame(placement.start_tick, &tempo, sample_rate);
            let raw_region_start = tick_frame(
                placement.start_tick.saturating_add(repeat.start_tick),
                &tempo,
                sample_rate,
            );
            let raw_region_end = tick_frame(
                placement.start_tick.saturating_add(repeat.end_tick),
                &tempo,
                sample_rate,
            );
            let raw_base_end = tick_frame(
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks),
                &tempo,
                sample_rate,
            );
            let region_start_frames = base_start_frames.saturating_add(scale_clip_frames(
                raw_region_start.saturating_sub(base_start_frames),
                transform.stretch_ratio,
            ));
            let period_frames = scale_clip_frames(
                raw_region_end.saturating_sub(raw_region_start),
                transform.stretch_ratio,
            );
            let base_end_frames = base_start_frames.saturating_add(scale_clip_frames(
                raw_base_end.saturating_sub(base_start_frames),
                transform.stretch_ratio,
            ));
            if period_frames == 0 {
                entry.1.push(ClipSpan {
                    start: base_start,
                    end: base_end,
                    source_offset: source_start,
                    gain_l,
                    gain_r,
                    fade_window: fade_window.clone(),
                });
            } else {
                if region_start_frames > base_start_frames {
                    entry.1.push(ClipSpan {
                        start: shift(base_start_frames),
                        end: shift(region_start_frames),
                        source_offset: source_start,
                        gain_l,
                        gain_r,
                        fade_window: fade_window.clone(),
                    });
                }
                let source_offset = source_start
                    .saturating_add(region_start_frames.saturating_sub(base_start_frames));
                let max_iterations = i64::try_from(repeat.iterations).unwrap_or(i64::MAX);
                let mut iteration = 0i64;
                loop {
                    let start =
                        region_start_frames.saturating_add(iteration.saturating_mul(period_frames));
                    if start >= base_end_frames || iteration >= max_iterations {
                        break;
                    }
                    let end = start.saturating_add(period_frames).min(base_end_frames);
                    entry.1.push(ClipSpan {
                        start: shift(start),
                        end: shift(end),
                        source_offset,
                        gain_l,
                        gain_r,
                        fade_window: fade_window.clone(),
                    });
                    iteration = iteration.saturating_add(1);
                }
            }
        } else {
            entry.1.push(ClipSpan {
                start: base_start,
                end: base_end,
                source_offset: source_start,
                gain_l,
                gain_r,
                fade_window: fade_window.clone(),
            });
        }
        placements_total = placements_total.saturating_add(1);
    }
    let span_count: u64 = per_asset
        .values()
        .map(|(_, spans)| u64::try_from(spans.len()).unwrap_or(u64::MAX))
        .sum();
    let sources: Vec<AudioClipSource> = per_asset
        .into_iter()
        .map(|(_, (asset, spans))| {
            // 两条入 per_asset 的路径（take 组与普通摆放）都已先筛
            // channel_layout(...).is_none() 并跳过+报告，transformed_asset
            // 又原样保留 source_channels，故此处 None 不可达；若上游筛选
            // 顺序被改动，宁可响亮 panic 也不静默按单声道复制。
            let layout = channel_layout(asset.source_channels, out_channels)
                .expect("per_asset 素材声道映射已在入表前筛过，此处不可达 None");
            let mut source = AudioClipSource {
                asset,
                warped: None,
                layout,
                spans,
            };
            source.sort_spans();
            source
        })
        .collect();
    TrackClips {
        sources,
        placements: placements_total,
        span_count,
    }
}

/// 按片段参数把已解码素材整段变成新 PCM（离线/控制线程一次性）。
fn transformed_asset(
    asset: &Arc<DecodedAsset>,
    transform: AudioClipTransform,
) -> Result<Arc<DecodedAsset>, String> {
    if transform.is_identity() {
        return Ok(Arc::clone(asset));
    }
    let samples = yeban_dsp::audio_clip_transform::render_transformed_pcm_ex(
        &asset.samples,
        asset.source_channels,
        asset.sample_rate,
        transform.stretch_ratio,
        transform.pitch_shift_cents,
        transform.reverse,
    )
    .map_err(|error| format!("弹性渲染失败：{error}"))?;
    let channels = usize::from(asset.source_channels);
    if channels == 0 || !samples.len().is_multiple_of(channels) {
        return Err("弹性渲染输出形状非法（样本数不是声道数整数倍）".to_owned());
    }
    let frames = u64::try_from(samples.len() / channels).unwrap_or(u64::MAX);
    Ok(Arc::new(DecodedAsset {
        samples,
        source_channels: asset.source_channels,
        sample_rate: asset.sample_rate,
        frames,
    }))
}

/// 解析一个资产：先查缓存，再校验哈希，再解码，最后查采样率。
fn resolve_asset<B: AsRef<[u8]>>(
    hash: &AssetHash,
    target_rate: u32,
    assets: &[(AssetHash, B)],
    cache: &mut BTreeMap<AssetHash, AssetResolution>,
) -> AssetResolution {
    if let Some(cached) = cache.get(hash) {
        return cached.clone();
    }
    let resolution = match assets.iter().find(|(candidate, _)| candidate == hash) {
        None => AssetResolution::Skipped(
            "归档资产池里没有这份字节（工程引用了它，但池里没有）".to_owned(),
        ),
        Some((_, bytes)) => match decode_checked(hash, bytes.as_ref(), target_rate) {
            Ok(asset) => AssetResolution::Ready(Arc::new(asset)),
            Err(reason) => AssetResolution::Skipped(reason),
        },
    };
    cache.insert(hash.clone(), resolution.clone());
    resolution
}

/// 校验哈希 ⇒ 解码 ⇒ 采样率不符则**重采样到导出率**（⭐ `#141`）。
fn decode_checked(
    hash: &AssetHash,
    bytes: &[u8],
    target_rate: u32,
) -> Result<DecodedAsset, String> {
    let mut decoded = decode_asset_bytes(hash, bytes)?;
    if decoded.sample_rate == target_rate {
        return Ok(decoded);
    }
    let source_rate = decoded.sample_rate;
    let channels = decoded.source_channels;
    let samples = crate::audio_inject::resample_to_target(
        &decoded.samples,
        channels,
        source_rate,
        target_rate,
    )
    .map_err(|reason| {
        format!(
            "素材采样率 {source_rate} Hz ≠ 导出采样率 {target_rate} Hz，{reason}；\
             已**跳过**而不是按错误音高播放"
        )
    })?;
    decoded.frames = u64::try_from(samples.len() / usize::from(channels.max(1))).unwrap_or(0);
    decoded.samples = samples;
    decoded.sample_rate = target_rate;
    Ok(decoded)
}

/// 校验哈希 ⇒ 解码（**不**比对采样率）。
pub(crate) fn decode_asset_bytes(hash: &AssetHash, bytes: &[u8]) -> Result<DecodedAsset, String> {
    let actual = AssetHash::of_bytes(bytes);
    if actual != *hash {
        return Err(format!(
            "资产池里的字节与声明的 SHA-256 不符（声明 {hash}，实际 {actual}）"
        ));
    }
    if bytes.len() >= 12 && &bytes[..4] == b"FORM" {
        if &bytes[8..12] == b"AIFC" {
            return Err("AIFC（压缩 AIFF）不在本仓支持面内（只支持未压缩 AIFF/PCM）".to_owned());
        }
        if &bytes[8..12] == b"AIFF" {
            return decode_aiff_bytes(bytes);
        }
    }
    decode_wav_bytes(bytes)
}

/// AIFF（`FORM`/`AIFF`，**未压缩 PCM**）解码：16 / 24 / 32-bit 大端整数。
fn decode_aiff_bytes(bytes: &[u8]) -> Result<DecodedAsset, String> {
    let mut channels: Option<u16> = None;
    let mut declared_frames: Option<u64> = None;
    let mut bits: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut sound: Option<(usize, usize)> = None;
    let mut at = 12usize;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_be_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
            as usize;
        let body = at + 8;
        let end = body.checked_add(size).ok_or("AIFF 块长度溢出")?;
        if end > bytes.len() {
            return Err(format!(
                "AIFF 块 `{}` 越过文件末尾",
                String::from_utf8_lossy(id)
            ));
        }
        match id {
            b"COMM" => {
                if size < 18 {
                    return Err(format!("AIFF COMM 块只有 {size} 字节（至少 18）"));
                }
                channels = Some(u16::from_be_bytes([bytes[body], bytes[body + 1]]));
                declared_frames = Some(u64::from(u32::from_be_bytes([
                    bytes[body + 2],
                    bytes[body + 3],
                    bytes[body + 4],
                    bytes[body + 5],
                ])));
                bits = Some(u16::from_be_bytes([bytes[body + 6], bytes[body + 7]]));
                sample_rate = Some(read_extended_80(&bytes[body + 8..body + 18])?);
            }
            b"SSND" => {
                if size < 8 {
                    return Err(format!("AIFF SSND 块只有 {size} 字节（至少 8）"));
                }
                let offset = u32::from_be_bytes([
                    bytes[body],
                    bytes[body + 1],
                    bytes[body + 2],
                    bytes[body + 3],
                ]) as usize;
                let start = body
                    .checked_add(8)
                    .and_then(|value| value.checked_add(offset))
                    .ok_or("AIFF SSND 偏移溢出")?;
                if start > end {
                    return Err("AIFF SSND 的 offset 越过块末尾".to_owned());
                }
                sound = Some((start, end));
            }
            _ => {}
        }
        at = end.checked_add(size & 1).ok_or("AIFF 块对齐溢出")?;
    }
    let channels = channels.ok_or_else(|| "AIFF 缺 COMM 块".to_owned())?;
    let declared_frames = declared_frames.ok_or_else(|| "AIFF 缺 COMM 块".to_owned())?;
    let bits = bits.ok_or_else(|| "AIFF 缺 COMM 块".to_owned())?;
    let sample_rate = sample_rate.ok_or_else(|| "AIFF 缺 COMM 块".to_owned())?;
    let (start, end) = sound.ok_or_else(|| "AIFF 缺 SSND 块".to_owned())?;
    if channels == 0 || channels > 64 {
        return Err(format!("AIFF 声道数 {channels} 不在 1..=64"));
    }
    if !matches!(bits, 8 | 16 | 24 | 32) {
        return Err(format!("AIFF 位深 {bits} 不是 8/16/24/32"));
    }
    if sample_rate == 0 || sample_rate > 768_000 {
        return Err(format!("AIFF 采样率 {sample_rate} Hz 不在 1..=768000"));
    }
    let bytes_per_sample = usize::from(bits / 8);
    let frame_bytes = bytes_per_sample
        .checked_mul(usize::from(channels))
        .ok_or("AIFF 帧字节数溢出")?;
    if frame_bytes == 0 {
        return Err("AIFF 帧字节数为 0".to_owned());
    }
    let available = (end - start) / frame_bytes;
    let frames = usize::try_from(declared_frames).map_err(|_| "AIFF 帧数溢出".to_owned())?;
    if available < frames {
        return Err(format!(
            "AIFF SSND 数据不足：声明 {frames} 帧，实际只有 {available} 帧"
        ));
    }
    let total_samples = frames
        .checked_mul(usize::from(channels))
        .ok_or("AIFF 样本数溢出")?;
    let mut samples = Vec::with_capacity(total_samples);
    let scale = 1.0_f32 / (1u64 << (bits - 1)) as f32;
    let mut cursor = start;
    for _ in 0..total_samples {
        let value = match bits {
            8 => {
                let raw = bytes[cursor] as i8;
                cursor += 1;
                f32::from(raw)
            }
            16 => {
                let raw = i16::from_be_bytes([bytes[cursor], bytes[cursor + 1]]);
                cursor += 2;
                f32::from(raw)
            }
            24 => {
                let raw =
                    i32::from_be_bytes([bytes[cursor], bytes[cursor + 1], bytes[cursor + 2], 0])
                        >> 8;
                cursor += 3;
                raw as f32
            }
            _ => {
                let raw = i32::from_be_bytes([
                    bytes[cursor],
                    bytes[cursor + 1],
                    bytes[cursor + 2],
                    bytes[cursor + 3],
                ]);
                cursor += 4;
                raw as f32
            }
        };
        samples.push(value * scale);
    }
    Ok(DecodedAsset {
        samples,
        source_channels: channels,
        sample_rate,
        frames: u64::try_from(frames).unwrap_or(u64::MAX),
    })
}

/// AIFF 的 80-bit IEEE 754 扩展精度采样率（1 位符号 + 15 位指数 + 64 位尾数）。
fn read_extended_80(bytes: &[u8]) -> Result<u32, String> {
    if bytes.len() < 10 {
        return Err("AIFF 采样率字段短于 10 字节".to_owned());
    }
    let exponent = u16::from_be_bytes([bytes[0], bytes[1]]);
    let mantissa = u64::from_be_bytes([
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
    ]);
    if exponent == 0 || mantissa == 0 {
        return Ok(0);
    }
    let value = (mantissa as f64 / (1u64 << 63) as f64) * 2f64.powi(i32::from(exponent) - 16383);
    if !value.is_finite() || value <= 0.0 {
        return Err("AIFF 采样率不是有限正数".to_owned());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(value.round() as u32)
}

/// 标准未压缩 RIFF/WAVE（16/24-bit PCM 或 32-bit IEEE 浮点，1–2 声道）零 Symphonia 快路径，
/// 与 `yeban_decode::decode_bytes` 逐样本完全一致；遇非标准/损坏/扩展格式无缝回退到 `yeban_decode`。
fn try_decode_plain_wav_fast(bytes: &[u8]) -> Option<DecodedAsset> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.checked_add(size)?;
        if payload_end > bytes.len() {
            return None;
        }
        let payload = &bytes[payload_start..payload_end];
        if id == b"fmt " {
            if payload.len() < 16 {
                return None;
            }
            audio_format = Some(u16::from_le_bytes([payload[0], payload[1]]));
            channels = Some(u16::from_le_bytes([payload[2], payload[3]]));
            sample_rate = Some(u32::from_le_bytes([
                payload[4], payload[5], payload[6], payload[7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([payload[14], payload[15]]));
        } else if id == b"data" {
            data_slice = Some(payload);
            if audio_format.is_some() {
                break;
            }
        }
        offset = payload_end.checked_add(size & 1)?;
    }

    let fmt = audio_format?;
    let ch = channels?;
    let sr = sample_rate?;
    let bits = bits_per_sample?;
    let data = data_slice?;
    if sr == 0 || ch == 0 || ch > 2 {
        return None;
    }
    let ch_usize = usize::from(ch);
    match (fmt, bits) {
        (1, 16) => {
            let bytes_per_frame = ch_usize * 2;
            let frames = data.len() / bytes_per_frame;
            if frames == 0 || data.len() != frames * bytes_per_frame {
                return None;
            }
            const INV_32768: f32 = 1.0 / 32_768.0;
            let total_samples = frames * ch_usize;
            let mut samples = Vec::with_capacity(total_samples);
            let (chunks, _) = data.as_chunks::<2>();
            for &raw in chunks {
                samples.push(f32::from(i16::from_le_bytes(raw)) * INV_32768);
            }
            Some(DecodedAsset {
                samples,
                source_channels: ch,
                sample_rate: sr,
                frames: frames as u64,
            })
        }
        (1, 24) => {
            let bytes_per_frame = ch_usize * 3;
            let frames = data.len() / bytes_per_frame;
            if frames == 0 || data.len() != frames * bytes_per_frame {
                return None;
            }
            const INV_8388608: f32 = 1.0 / 8_388_608.0;
            let total_samples = frames * ch_usize;
            let mut samples = Vec::with_capacity(total_samples);
            let (chunks, _) = data.as_chunks::<3>();
            for &[b0, b1, b2] in chunks {
                let sign = if b2 & 0x80 != 0 { 0xFF } else { 0x00 };
                let value = i32::from_le_bytes([b0, b1, b2, sign]);
                samples.push((value as f32) * INV_8388608);
            }
            Some(DecodedAsset {
                samples,
                source_channels: ch,
                sample_rate: sr,
                frames: frames as u64,
            })
        }
        (3, 32) => {
            let bytes_per_frame = ch_usize * 4;
            let frames = data.len() / bytes_per_frame;
            if frames == 0 || data.len() != frames * bytes_per_frame {
                return None;
            }
            let total_samples = frames * ch_usize;
            let mut samples = Vec::with_capacity(total_samples);
            let (chunks, _) = data.as_chunks::<4>();
            for &raw in chunks {
                let v = f32::from_le_bytes(raw);
                if !v.is_finite() {
                    return None;
                }
                samples.push(v);
            }
            Some(DecodedAsset {
                samples,
                source_channels: ch,
                sample_rate: sr,
                frames: frames as u64,
            })
        }
        _ => None,
    }
}

/// WAV 解码：标准未压缩 PCM/Float WAV 走零开销快路径，其余格式回退到 `yeban_decode::decode_bytes`（symphonia）。
fn decode_wav_bytes(bytes: &[u8]) -> Result<DecodedAsset, String> {
    if let Some(decoded) = try_decode_plain_wav_fast(bytes) {
        return Ok(decoded);
    }
    let decoded = match yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default()) {
        Ok(decoded) => decoded,
        Err(yeban_decode::DecodeError::EmptyStream)
            if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" =>
        {
            return decode_wav_bytes_via_plain_reader(bytes);
        }
        Err(error) => return Err(format!("WAV 解码失败: {error}")),
    };
    let source_channels = decoded.channels().max(1);
    let sample_rate = decoded.sample_rate();
    let frames = decoded.frame_count();
    Ok(DecodedAsset {
        samples: decoded.into_samples(),
        source_channels,
        sample_rate,
        frames,
    })
}

/// 直接在内存里通过 `read_plain_wav_bytes` 解码 WAV 字节，避免临时文件落盘与回读。
fn decode_wav_bytes_via_plain_reader(bytes: &[u8]) -> Result<DecodedAsset, String> {
    let (format, buffer) =
        read_plain_wav_bytes(bytes).map_err(|error| format!("内存 WAV 解码失败: {error}"))?;
    let samples = normalize_samples(&buffer);
    let source_channels = format.channels.max(1);
    let frames = u64::try_from(samples.len() / usize::from(source_channels)).unwrap_or(0);
    Ok(DecodedAsset {
        samples,
        source_channels,
        sample_rate: format.sample_rate,
        frames,
    })
}

/// 交织 PCM ⇒ 归一化 `f32`（**保留声道数**）。
fn normalize_samples(buffer: &PcmBuffer) -> Vec<f32> {
    let scale = match buffer.depth() {
        BitDepth::Float32 => 1.0_f32,
        depth => 1.0_f32 / depth.scale(),
    };
    match buffer {
        PcmBuffer::Int16(values) => values
            .iter()
            .map(|value| f32::from(*value) * scale)
            .collect(),
        PcmBuffer::Int24(values) => values.iter().map(|value| *value as f32 * scale).collect(),
        PcmBuffer::Float32(values) => values.iter().map(|value| *value * scale).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::{ClipPlacement, ClipPoolEntry, TrackV3};

    /// 48 kHz 单声道 16-bit 静音 WAV（手拼 44 字节头 + 数据）。
    fn silent_wav(frames: usize) -> Vec<u8> {
        let data_len = u32::try_from(frames * 2).expect("frames fit u32");
        let mut bytes = Vec::with_capacity(44 + frames * 2);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1_u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&48_000_u32.to_le_bytes());
        bytes.extend_from_slice(&96_000_u32.to_le_bytes()); // byte rate
        bytes.extend_from_slice(&2_u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16_u16.to_le_bytes()); // bits
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + frames * 2, 0);
        bytes
    }

    /// 同轨两条重叠音频摆放（0..1920 与 960..2880 tick）；`explicit` 时前者带显式 fade-out。
    fn overlapping_project(explicit: bool) -> (YebanProjectV1, EntityId, Vec<u8>) {
        let wav = silent_wav(48_000);
        let asset = AssetHash::of_bytes(&wav);
        let clip_id = EntityId::new();
        let track_id = EntityId::new();
        let mut project = YebanProjectV1::default();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Audio {
                    asset,
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let first = ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 0,
            duration_ticks: 1920,
            fade_out_ticks: explicit.then_some(480),
            ..ClipPlacement::default()
        };
        let second = ClipPlacement {
            id: EntityId::new(),
            clip_id,
            start_tick: 960,
            duration_ticks: 1920,
            ..ClipPlacement::default()
        };
        let mut track = TrackV3 {
            id: track_id,
            ..TrackV3::default()
        };
        track.clips.insert(first.id, first);
        track.clips.insert(second.id, second);
        project.tracks.insert(track_id, track);
        (project, track_id, wav)
    }

    fn resolved_fade_windows(explicit: bool) -> Vec<bool> {
        let (project, track_id, wav) = overlapping_project(explicit);
        let asset = AssetHash::of_bytes(&wav);
        let assets = vec![(asset, wav)];
        let mut cache = BTreeMap::new();
        let mut skipped = Vec::new();
        let resolved = resolve_track_clips(
            &project,
            track_id,
            48_000,
            2,
            &assets,
            &mut cache,
            &mut skipped,
            false,
            false,
        );
        assert_eq!(resolved.placements, 2, "skipped: {skipped:?}");
        assert_eq!(resolved.span_count, 2, "skipped: {skipped:?}");
        resolved
            .sources
            .iter()
            .flat_map(|source| source.spans.iter())
            .map(|span| span.fade_window.is_some())
            .collect()
    }

    /// T-FIX-2016991：无显式 fade 的重叠在离线解析里不得生成自动交叉淡化窗口
    /// （与引擎实时/MCP 的 explicit-gate 一致，硬叠加）。
    #[test]
    fn overlap_without_explicit_fade_gets_no_crossfade_window() {
        assert_eq!(resolved_fade_windows(false), vec![false, false]);
    }

    /// 正对照：同轨任一摆放显式设 fade 后，重叠自动交叉淡化照常生成。
    #[test]
    fn overlap_with_explicit_fade_still_crossfades() {
        assert_eq!(resolved_fade_windows(true), vec![true, true]);
    }
}
