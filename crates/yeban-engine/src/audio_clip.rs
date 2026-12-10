//! **实时**音频片段（`ClipContent::Audio`）的引擎侧适配层（任务单 `#135`）。

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;
use yeban_model::clip_fade::{ClipFadeInterval, ClipFadeWindow, plan_fade_windows};
use yeban_model::time_math::TempoMap;
use yeban_model::{AssetHash, AudioClipTransform, ClipContent, EntityId, YebanProjectV1};

use crate::synth::{TickTimebase, track_gain, track_gain_scale};

/// 实时音频片段的**注入/形状**错误（全部发生在**控制线程**的构造期）。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum AudioClipError {
    /// 素材采样率与快照采样率不一致（引擎不重采样，⛔ 也不改标签）。
    #[error(
        "audio PCM sample rate {pcm_rate} Hz does not match the snapshot rate {snapshot_rate} Hz"
    )]
    SampleRateMismatch {
        /// 素材自身的采样率 (Hz)。
        pcm_rate: u32,
        /// 快照（工程）的采样率 (Hz)。
        snapshot_rate: u32,
    },
    /// 声道数不是 1（单声道）或 2（立体声）。
    #[error("audio PCM channel count {0} is neither 1 (mono) nor 2 (stereo)")]
    UnsupportedChannels(u16),
    /// 交织样本数不是声道数的整数倍（半帧 ⇒ 长度公式不成立）。
    #[error("audio PCM has {samples} interleaved samples, not a multiple of {channels} channels")]
    RaggedInterleaved {
        /// 交织样本总数。
        samples: usize,
        /// 声道数。
        channels: u16,
    },
    /// 弹性拉伸/音高移动的离线渲染失败（控制线程注入时发生）。
    #[error("audio clip transform failed: {0}")]
    AudioTransform(String),
}

/// 一份**已解码、已归一化**的实时素材 PCM（交织 `f32`）。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioPcm {
    /// 交织样本（`[-1, 1]` 归一化；声道布局见 [`Self::channels`]）。
    samples: Arc<[f32]>,
    /// 素材原始声道数（本模块只接受 1 / 2，见 [`AudioClipError::UnsupportedChannels`]）。
    channels: u16,
    /// 素材采样率 (Hz)——必须等于快照采样率（[`AudioClipError::SampleRateMismatch`]）。
    sample_rate: u32,
    /// 帧数（＝ `samples.len() / channels`，构造期算一次）。
    frames: u64,
}

impl AudioPcm {
    /// 包装一份交织 PCM。
    pub fn new(
        samples: Arc<[f32]>,
        channels: u16,
        sample_rate: u32,
    ) -> Result<Self, AudioClipError> {
        if channels != 1 && channels != 2 {
            return Err(AudioClipError::UnsupportedChannels(channels));
        }
        let channels_usize = usize::from(channels);
        if !samples.len().is_multiple_of(channels_usize) {
            return Err(AudioClipError::RaggedInterleaved {
                samples: samples.len(),
                channels,
            });
        }
        let frames = u64::try_from(samples.len() / channels_usize).unwrap_or(u64::MAX);
        Ok(Self {
            samples,
            channels,
            sample_rate,
            frames,
        })
    }

    /// 交织样本（音频线程只读它）。
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// 素材声道数（1 或 2）。
    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 素材采样率 (Hz)。
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 帧数（`samples.len() / channels`）。
    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.frames
    }
}

/// 一个音频摆放投影成的**绝对帧区间 + 增益 + 素材**。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioClipSpan {
    /// 起始帧（含；绝对帧 = 走带 `position_frames` 的同一根时钟）。
    start: u64,
    /// 结束帧（不含；恒 `> start`）。
    end: u64,
    /// 单声道增益（`clip_gain_db → 线性` × 轨增益门；声相由逐轨混音的后续一级施加）。
    gain: f32,
    /// 内容寻址的素材哈希（注入时按它匹配）。
    asset: AssetHash,
    /// 已注入的 PCM（共享；`None` ＝ 尚未注入 ⇒ 静音）。
    pcm: Option<Arc<AudioPcm>>,
    /// T-FIX-374：本摆放的等功率淡入淡出窗口（绝对帧）。
    fade_window: Option<Arc<ClipFadeWindow>>,
    /// 本 span 从素材的**第几帧**开始读（`#249` / `[ADR-0010 D4]`）。
    source_offset: u64,
    /// 本摆放所属音频片段的弹性参数（控制线程注入时按它选择已渲染 PCM）。
    transform: AudioClipTransform,
    /// 逐片段等功率声像（`-1.0` 全左 / `0.0` 居中 / `1.0` 全右）。
    pan: f32,
    /// 逐片段混响送量的线性增益（`send_db ≤ -60` ⇒ `0.0`）。
    /// 在混音时与干声一起 accumulate，使插入式混响设备对该片段贡献更多湿声。
    send_gain: f32,
}

impl AudioClipSpan {
    /// 起始帧（含）。
    #[must_use]
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// 结束帧（不含）。
    #[must_use]
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// 单声道增益（声相之前）。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 本 span 的等功率淡入淡出窗口（T-FIX-374；`None` = 无 fade）。
    #[must_use]
    pub fn fade_window(&self) -> Option<&ClipFadeWindow> {
        self.fade_window.as_deref()
    }

    /// 引用的素材哈希。
    #[must_use]
    pub const fn asset(&self) -> &AssetHash {
        &self.asset
    }

    /// 本 span 的弹性参数（恒等默认；旧工程为 `1.0 / 0.0`）。
    #[must_use]
    pub const fn transform(&self) -> AudioClipTransform {
        self.transform
    }

    /// 本 span 的逐片段声像（`-1.0`..=`1.0`）。
    #[must_use]
    pub const fn pan(&self) -> f32 {
        self.pan
    }

    /// 本 span 的逐片段混响送量（线性增益，`0.0` = 不送）。
    #[must_use]
    pub const fn send_gain(&self) -> f32 {
        self.send_gain
    }

    /// 本 span 从素材的第几帧开始读（`#249`；未裁剪/旧工程为 `0`）。
    #[must_use]
    pub const fn source_offset(&self) -> u64 {
        self.source_offset
    }

    /// 已注入的 PCM（`None` ＝ 尚未注入）。
    #[must_use]
    pub fn pcm(&self) -> Option<&AudioPcm> {
        self.pcm.as_deref()
    }

    /// 本 span 是否有 PCM（判据用来数"真的可发声的摆放"）。
    #[must_use]
    pub const fn has_pcm(&self) -> bool {
        self.pcm.is_some()
    }
}

/// 单条轨道音频 span 的容量上限（条）。
pub const MAX_AUDIO_SPANS_PER_TRACK: usize = 8192;

/// 一条轨道的音频摆放表（`BTreeMap` 的值；⛔ 不含路由/电平语义）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioClipSchedule {
    /// span（一个摆放可以展开成多遍；非循环摆放是 1:1）。
    spans: Vec<AudioClipSpan>,
    /// 产生这些 span 的**摆放数**（`#249` 的读数口径，与 [`Self::len`] 分开）。
    placements: usize,
    /// 因 [`MAX_AUDIO_SPANS_PER_TRACK`] 容量上限而没有物化的 span 数
    dropped_spans: usize,
    /// 已注入 **2 声道** PCM 的 span 数（T-FIX-574）。控制线程在
    stereo_spans: usize,
}

impl AudioClipSchedule {
    /// 全部 span（全序）。
    #[must_use]
    pub fn spans(&self) -> &[AudioClipSpan] {
        &self.spans
    }

    /// 因单轨容量上限而没有物化的 span 数（T-FIX-247）。
    #[must_use]
    pub const fn dropped_spans(&self) -> usize {
        self.dropped_spans
    }

    /// **span 条数**（循环展开后可能多于摆放数）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// 产生本表全部 span 的**摆放数**（`#249`；⛔ 不随循环展开增长）。
    #[must_use]
    pub const fn placements(&self) -> usize {
        self.placements
    }

    /// 是否一个摆放都没有。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// 已注入 PCM 的摆放条数。
    #[must_use]
    pub fn pcm_spans(&self) -> usize {
        self.spans.iter().filter(|span| span.has_pcm()).count()
    }

    /// 是否有任一条已注入 PCM 的 span 是 2 声道（T-FIX-574）。
    #[must_use]
    pub const fn has_stereo_pcm(&self) -> bool {
        self.stereo_spans > 0
    }

    /// 把 `asset` 匹配的摆放接上 `pcm`（**控制线程**；`Arc` 克隆只在这里发生）。
    pub fn attach_pcm(&mut self, asset: &AssetHash, pcm: &Arc<AudioPcm>) -> usize {
        self.attach_pcm_transformed(asset, pcm).unwrap_or(0)
    }

    /// 与 [`Self::attach_pcm`] 相同，但按每条 span 的 [`AudioClipTransform`]
    pub fn attach_pcm_transformed(
        &mut self,
        asset: &AssetHash,
        pcm: &Arc<AudioPcm>,
    ) -> Result<usize, AudioClipError> {
        let mut cache: BTreeMap<(u32, u32, bool), Arc<AudioPcm>> = BTreeMap::new();
        let mut attached = 0usize;
        for span in &mut self.spans {
            if span.asset != *asset {
                continue;
            }
            let transform = span.transform;
            let selected = if transform.is_identity() {
                Arc::clone(pcm)
            } else {
                let key = (
                    transform.stretch_ratio.to_bits(),
                    transform.pitch_shift_cents.to_bits(),
                    transform.reverse,
                );
                if let Some(cached) = cache.get(&key) {
                    Arc::clone(cached)
                } else {
                    let samples = yeban_dsp::audio_clip_transform::render_transformed_pcm_ex(
                        pcm.samples(),
                        pcm.channels(),
                        pcm.sample_rate(),
                        transform.stretch_ratio,
                        transform.pitch_shift_cents,
                        transform.reverse,
                    )
                    .map_err(|error| AudioClipError::AudioTransform(error.to_string()))?;
                    let transformed = Arc::new(AudioPcm::new(
                        Arc::from(samples),
                        pcm.channels(),
                        pcm.sample_rate(),
                    )?);
                    cache.insert(key, Arc::clone(&transformed));
                    transformed
                }
            };
            span.pcm = Some(selected);
            attached = attached.saturating_add(1);
        }
        self.stereo_spans = self
            .spans
            .iter()
            .filter(|span| span.pcm.as_deref().is_some_and(|pcm| pcm.channels() == 2))
            .count();
        Ok(attached)
    }
}

/// 把工程的 `ClipContent::Audio` 摆放投影成"每轨一份绝对帧区间表"（**控制线程**）。
fn scale_frames(frames: u64, stretch_ratio: f32) -> u64 {
    if stretch_ratio == 1.0 {
        return frames;
    }
    let scaled = (frames as f64 * f64::from(stretch_ratio)).round();
    if scaled <= 0.0 {
        1
    } else if scaled > u64::MAX as f64 {
        u64::MAX
    } else {
        scaled as u64
    }
}

#[must_use]
/// 把工程的音频摆放投影成每轨一份绝对帧区间表（恒等变换的旧口径）。
pub fn project_audio_clips(project: &YebanProjectV1) -> BTreeMap<EntityId, AudioClipSchedule> {
    project_audio_clips_with_tempo(project, &TempoMap::constant(project.bpm))
}

/// 同 [`project_audio_clips`]，但 tick → 帧换算读传入的 `tempo_map`
#[must_use]
pub fn project_audio_clips_with_tempo(
    project: &YebanProjectV1,
    tempo: &TempoMap,
) -> BTreeMap<EntityId, AudioClipSchedule> {
    let sample_rate = project.audio_config.sample_rate.hz();
    let timebase = TickTimebase::new(tempo, sample_rate);
    let any_solo = project.any_solo_excluding_master();
    let mut schedules: BTreeMap<EntityId, AudioClipSchedule> = BTreeMap::new();

    for (id, track) in &project.tracks {
        let track_gain_scale = track_gain_scale(
            track.mute,
            track.solo,
            track.solo_safe,
            any_solo,
            track.volume_db,
        );
        let mut fade_entries: Vec<(EntityId, ClipFadeInterval)> = Vec::new();
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            if !matches!(entry.content, ClipContent::Audio { .. }) {
                continue;
            }
            let transform = entry.content.audio_transform().unwrap_or_default();
            if !transform.is_identity() && placement.loop_repeat().is_some() {
                continue;
            }
            let Some(start) = timebase.sample_at(placement.start_tick) else {
                continue;
            };
            let base_end_tick = placement
                .start_tick
                .saturating_add(placement.duration_ticks.max(1));
            let Some(base_end) = timebase.sample_at(base_end_tick) else {
                continue;
            };
            let base_end = base_end.max(start.saturating_add(1));
            let end = start.saturating_add(scale_frames(
                base_end.saturating_sub(start),
                transform.stretch_ratio,
            ));
            let fade_in_frames = placement
                .fade_in_ticks
                .and_then(|ticks| timebase.sample_at(placement.start_tick.saturating_add(ticks)))
                .map_or(0, |frame| {
                    scale_frames(frame.saturating_sub(start), transform.stretch_ratio)
                        .min(end - start)
                });
            let fade_out_frames = placement
                .fade_out_ticks
                .and_then(|ticks| timebase.sample_at(base_end_tick.saturating_sub(ticks)))
                .map_or(0, |frame| {
                    scale_frames(base_end.saturating_sub(frame), transform.stretch_ratio)
                        .min(end - start)
                });
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let shift = |frame: u64| -> u64 {
                u64::try_from(
                    i64::try_from(frame)
                        .unwrap_or(i64::MAX)
                        .saturating_add(offset)
                        .max(0),
                )
                .unwrap_or(0)
            };
            let (start, end) = (shift(start), shift(end));
            fade_entries.push((
                placement.id,
                ClipFadeInterval {
                    start,
                    end,
                    fade_in_frames: fade_in_frames.min(end - start),
                    fade_out_frames: fade_out_frames.min(end - start),
                    explicit: placement.fade_in_ticks.is_some()
                        || placement.fade_out_ticks.is_some(),
                },
            ));
        }
        fade_entries.sort_by_key(|(_, interval)| interval.start);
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
        let mut spans: Vec<AudioClipSpan> = Vec::new();
        let mut placements = 0usize;
        let mut dropped_spans = 0usize;
        for placement in track.clips.values() {
            if placement.muted {
                continue;
            }
            if project.take_groups.contains_key(&placement.id) {
                placements = placements.saturating_add(1);
                let Some(placement_start) = timebase.sample_at(placement.start_tick) else {
                    continue;
                };
                let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
                let offset = i64::from(placement.offset_samples.unwrap_or(0));
                let shift = |frame: u64| -> u64 {
                    u64::try_from(
                        i64::try_from(frame)
                            .unwrap_or(i64::MAX)
                            .saturating_add(offset)
                            .max(0),
                    )
                    .unwrap_or(0)
                };
                let base_source = placement.source_start_samples.unwrap_or(0);
                for segment in project.rendered_placement_segments(placement) {
                    let Some(entry) = project.clip_pool.get(&segment.clip_id) else {
                        continue;
                    };
                    let ClipContent::Audio { asset, gain_db, .. } = &entry.content else {
                        continue;
                    };
                    let (Some(seg_start), Some(seg_end)) = (
                        timebase.sample_at(segment.start_tick),
                        timebase.sample_at(segment.end_tick),
                    ) else {
                        continue;
                    };
                    let seg_end = seg_end.max(seg_start.saturating_add(1));
                    if spans.len() >= MAX_AUDIO_SPANS_PER_TRACK {
                        dropped_spans = dropped_spans.saturating_add(1);
                        continue;
                    }
                    let transform = entry.content.audio_transform().unwrap_or_default();
                    let mix = entry.content.audio_mix().unwrap_or_default();
                    let mapped_start = placement_start.saturating_add(scale_frames(
                        seg_start.saturating_sub(placement_start),
                        transform.stretch_ratio,
                    ));
                    let mapped_end = mapped_start.saturating_add(scale_frames(
                        seg_end.saturating_sub(seg_start),
                        transform.stretch_ratio,
                    ));
                    let gain = track_gain(*gain_db) * track_gain_scale;
                    let send_gain = track_gain(mix.send_db);
                    let source_offset = scale_frames(
                        base_source.saturating_add(seg_start.saturating_sub(placement_start)),
                        transform.stretch_ratio,
                    );
                    spans.push(AudioClipSpan {
                        start: shift(mapped_start),
                        end: shift(mapped_end),
                        gain,
                        asset: asset.clone(),
                        pcm: None,
                        source_offset,
                        transform,
                        fade_window: fade_window.clone(),
                        pan: mix.pan,
                        send_gain,
                    });
                }
                continue;
            }
            let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
                continue;
            };
            let ClipContent::Audio { asset, gain_db, .. } = &entry.content else {
                continue;
            };
            let transform = entry.content.audio_transform().unwrap_or_default();
            let mix = entry.content.audio_mix().unwrap_or_default();
            if !transform.is_identity() && placement.loop_repeat().is_some() {
                placements = placements.saturating_add(1);
                dropped_spans = dropped_spans.saturating_add(1);
                continue;
            }
            let Some(start) = timebase.sample_at(placement.start_tick) else {
                continue;
            };
            let end_tick = placement
                .start_tick
                .saturating_add(placement.duration_ticks.max(1));
            let Some(end) = timebase.sample_at(end_tick) else {
                continue;
            };
            let end = end.max(start.saturating_add(1));
            let end = start.saturating_add(scale_frames(
                end.saturating_sub(start),
                transform.stretch_ratio,
            ));
            let gain = track_gain(*gain_db) * track_gain_scale;
            let send_gain = track_gain(mix.send_db);
            let pan = mix.pan;
            let source_start = scale_frames(
                placement.source_start_samples.unwrap_or(0),
                transform.stretch_ratio,
            );
            let fade_window = fade_by_placement.get(&placement.id).map(Arc::clone);
            let offset = i64::from(placement.offset_samples.unwrap_or(0));
            let shift = |frame: u64| -> u64 {
                u64::try_from(
                    i64::try_from(frame)
                        .unwrap_or(i64::MAX)
                        .saturating_add(offset)
                        .max(0),
                )
                .unwrap_or(0)
            };
            let mut push =
                |spans: &mut Vec<AudioClipSpan>, start: u64, end: u64, source_offset: u64| {
                    if spans.len() >= MAX_AUDIO_SPANS_PER_TRACK {
                        dropped_spans = dropped_spans.saturating_add(1);
                        return;
                    }
                    spans.push(AudioClipSpan {
                        start: shift(start),
                        end: shift(end),
                        gain,
                        asset: asset.clone(),
                        pcm: None,
                        source_offset,
                        transform,
                        fade_window: fade_window.clone(),
                        pan,
                        send_gain,
                    });
                };
            match placement.loop_repeat() {
                None => push(&mut spans, start, end, source_start),
                Some(repeat) => {
                    let region_start_tick = placement.start_tick.saturating_add(repeat.start_tick);
                    let region_end_tick = placement.start_tick.saturating_add(repeat.end_tick);
                    let Some(region_start) = timebase.sample_at(region_start_tick) else {
                        push(&mut spans, start, end, source_start);
                        placements = placements.saturating_add(1);
                        continue;
                    };
                    let Some(region_end) = timebase.sample_at(region_end_tick) else {
                        push(&mut spans, start, end, source_start);
                        placements = placements.saturating_add(1);
                        continue;
                    };
                    let period = region_end.saturating_sub(region_start);
                    let base_end = timebase
                        .sample_at(
                            placement
                                .start_tick
                                .saturating_add(placement.duration_ticks),
                        )
                        .unwrap_or(end);
                    if period == 0 {
                        push(&mut spans, start, end, source_start);
                    } else {
                        if region_start > start {
                            push(&mut spans, start, region_start, source_start);
                        }
                        let source_offset =
                            source_start.saturating_add(region_start.saturating_sub(start));
                        let mut iteration = 0u64;
                        loop {
                            let span_start =
                                region_start.saturating_add(iteration.saturating_mul(period));
                            if span_start >= base_end || iteration >= repeat.iterations {
                                break;
                            }
                            let span_end = span_start.saturating_add(period).min(base_end);
                            push(&mut spans, span_start, span_end, source_offset);
                            iteration = iteration.saturating_add(1);
                        }
                    }
                }
            }
            placements = placements.saturating_add(1);
        }
        if spans.is_empty() {
            continue;
        }
        spans.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(a.end.cmp(&b.end))
                .then(a.source_offset.cmp(&b.source_offset))
                .then(a.gain.to_bits().cmp(&b.gain.to_bits()))
        });
        schedules.insert(
            *id,
            AudioClipSchedule {
                spans,
                placements,
                dropped_spans,
                stereo_spans: 0,
            },
        );
    }

    schedules
}

/// 把一个量子内的音频摆放**分别累加**进左右逐轨暂存（**实时路径**）。
pub fn mix_into(
    schedule: &AudioClipSchedule,
    block_start: u64,
    left: &mut [f32],
    right: &mut [f32],
) {
    if schedule.spans.is_empty() {
        return;
    }
    let frames_len = left.len().min(right.len());
    if frames_len == 0 {
        return;
    }
    let Ok(block_len) = u64::try_from(frames_len) else {
        return;
    };
    let block_end = block_start.saturating_add(block_len);
    for span in &schedule.spans {
        let Some(pcm) = span.pcm.as_deref() else {
            continue;
        };
        if span.end <= block_start || span.start >= block_end {
            continue;
        }
        let frames = pcm.frames();
        if frames == 0 {
            continue;
        }
        // 逐片段声像（等功率 −3 dB）；pan == 0 时 (1,1)，无额外开销。
        let (pan_l, pan_r) = crate::mixer::centered_pan_gains(
            span.pan,
            crate::mixer::PanLaw::ConstantPowerMinus3dB,
        );
        // 混响送量并入该片段送入轨道效果链的信号：send 越高，插入式混响
        // 对该片段贡献的湿声越多。dry 仍按 1.0 保留（send 是附加量）。
        let send = span.send_gain;
        let from = span.start.max(block_start);
        let to = span.end.min(block_end);
        let channels = usize::from(pcm.channels);
        let samples = pcm.samples();
        for frame in from..to {
            let asset_frame = frame
                .saturating_sub(span.start)
                .saturating_add(span.source_offset);
            if asset_frame >= frames {
                break;
            }
            let Ok(asset_frame) = usize::try_from(asset_frame) else {
                break;
            };
            let index = asset_frame.saturating_mul(channels);
            let offset = frame - block_start;
            let Ok(offset) = usize::try_from(offset) else {
                break;
            };
            let mut left_value = samples[index] * span.gain;
            let mut right_value = if channels == 1 {
                left_value
            } else {
                samples[index + 1] * span.gain
            };
            if let Some(window) = span.fade_window.as_deref() {
                let fade = window.gain_at(frame);
                left_value *= fade;
                right_value *= fade;
            }
            // 干声按等功率声像分配；混响送量走同一路（附加），令轨道效果链
            // 中的混响设备看到该片段更高的输入法平。
            let wet_l = left_value * send;
            let wet_r = right_value * send;
            left[offset] += left_value * pan_l + wet_l;
            right[offset] += right_value * pan_r + wet_r;
        }
    }
}
