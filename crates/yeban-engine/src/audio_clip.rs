//! **实时**音频片段（`ClipContent::Audio`）的引擎侧适配层（任务单 `#135`）。

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;
use yeban_model::clip_fade::{ClipFadeInterval, ClipFadeWindow, plan_fade_windows};
use yeban_model::time_math::TempoMap;
use yeban_model::{AssetHash, AudioClipTransform, ClipContent, EntityId, YebanProjectV1};

use crate::synth::{TickTimebase, track_gain};

/// 弹性变换缓存的精确键（素材 + 源区间 + 目标帧数 + 变换参数）。
///
/// 键只依赖工程与快照口径（不依赖解码后的 PCM），因此 UI 线程可在解码完成后
/// 提前派发给后台线程渲染，下一次发布直接命中缓存（ISS-MY7ONQ4P-4E1EB5）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AudioClipTransformKey {
    asset: AssetHash,
    raw_start: u64,
    out_frames: u64,
    sample_rate: u32,
    stretch_ratio_bits: u32,
    pitch_shift_cents_bits: u32,
    reverse: bool,
}

impl AudioClipTransformKey {
    /// 这份变换对应的素材哈希。
    #[must_use]
    pub const fn asset(&self) -> &AssetHash {
        &self.asset
    }
}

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
    ///
    /// 用 `Arc<Vec<f32>>` 而不是 `Arc<[f32]>`：解码路径交出的已经是 `Vec<f32>`，
    /// `Vec → Arc<[f32]>` 会另分配 Arc 头并整段复制（冷启峰值多一整份 f32 缓冲）；
    /// `Arc<Vec<f32>>` 直接接管原分配，零拷贝且 `clone` 仍只增引用计数。
    samples: Arc<Vec<f32>>,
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
        Self::from_vec(samples.to_vec(), channels, sample_rate)
    }

    /// 零拷贝包装一份已拥有的交织 PCM（解码/重采样路径直接交出的 `Vec<f32>`）。
    pub fn from_vec(
        samples: Vec<f32>,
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
            samples: Arc::new(samples),
            channels,
            sample_rate,
            frames,
        })
    }

    /// 交织样本（音频线程只读它）。
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        self.samples.as_slice()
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
    /// 片段自身增益（`clip_gain_db → 线性`，不含轨增益门），供增量混音更新时
    /// 按 `clip_gain * new_track_gain_scale` 逐位等价重算 `gain`。
    clip_gain: f32,
    /// 内容寻址的素材哈希（注入时按它匹配）。
    asset: AssetHash,
    /// 已注入的 PCM（共享；`None` ＝ 尚未注入 ⇒ 静音）。
    pcm: Option<Arc<AudioPcm>>,
    /// T-FIX-374：本摆放的等功率淡入淡出窗口（绝对帧）。
    fade_window: Option<Arc<ClipFadeWindow>>,
    /// 本 span 从素材的**第几帧**开始读（变换后坐标系；`#249` / `[ADR-0010 D4]`）。
    source_offset: u64,
    /// 本 span 在**变换前原始素材**里的起点帧（区间变换裁剪用；`source_offset = scale_frames(source_start_raw, stretch)`）。
    /// 恒等变换时等于 `source_offset`。
    source_start_raw: u64,
    /// 本 span 在已注入 PCM 内的读取起点帧（区间变换后为 `0`，恒等时为 `source_offset`）。
    /// 与 `source_offset` 分离，使区间裁剪只改动读取口径、不动时间轴投影口径。
    pcm_read_offset: u64,
    /// 本摆放所属音频片段的弹性参数（控制线程注入时按它选择已渲染 PCM）。
    transform: AudioClipTransform,
    /// 逐片段等功率声像（`-1.0` 全左 / `0.0` 居中 / `1.0` 全右）。
    pan: f32,
    /// 投影期预计算的左右声像增益（实时每块免算 `cosf`/`sinf`）。
    pan_l: f32,
    pan_r: f32,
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

    /// 本 span 从素材的第几帧开始读（变换后坐标系；`#249`；未裁剪/旧工程为 `0`）。
    #[must_use]
    pub const fn source_offset(&self) -> u64 {
        self.source_offset
    }

    /// 本 span 在变换前原始素材里的起点帧（区间变换裁剪用）。
    #[must_use]
    pub const fn source_start_raw(&self) -> u64 {
        self.source_start_raw
    }

    /// 本 span 在已注入 PCM 内的读取起点帧。
    #[must_use]
    pub const fn pcm_read_offset(&self) -> u64 {
        self.pcm_read_offset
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
    /// 与 `spans` 同长的前缀最大 `end`（单调非降，支持 `mix_into` O(log N) 跳过已结束 span）。
    max_end_prefix: Vec<u64>,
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

    /// 原地按新轨增益门重算每个 span 的单声道增益（控制线程增量投影用，与全量投影逐位等价）。
    pub fn set_track_gain_scale(&mut self, track_gain_scale: f32) {
        for span in &mut self.spans {
            span.gain = span.clip_gain * track_gain_scale;
        }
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

    /// 与 [`Self::attach_pcm`] 相同，但按每条 span 的 [`AudioClipTransform`]。
    ///
    /// **区间变换**（P0）：只对每条 span 实际引用的源区间
    /// `[source_start_raw, source_start_raw + raw_len)` 做一次弹性变换，而不是对
    /// 整段素材变换。既有调用沿用局部缓存；宿主发布路径用
    /// [`Self::attach_pcm_transformed_with_cache`] 跨轨、跨修订复用全局缓存。
    pub fn attach_pcm_transformed(
        &mut self,
        asset: &AssetHash,
        pcm: &Arc<AudioPcm>,
    ) -> Result<usize, AudioClipError> {
        let mut cache = BTreeMap::new();
        self.attach_pcm_transformed_with_cache(asset, pcm, &mut cache)
    }

    /// 同 [`Self::attach_pcm_transformed`]，使用外部共享变换缓存（未命中时才同步渲染）。
    pub fn attach_pcm_transformed_with_cache(
        &mut self,
        asset: &AssetHash,
        pcm: &Arc<AudioPcm>,
        cache: &mut BTreeMap<AudioClipTransformKey, Arc<AudioPcm>>,
    ) -> Result<usize, AudioClipError> {
        let mut attached = 0usize;
        let sample_rate = pcm.sample_rate();
        for span in &mut self.spans {
            if span.asset != *asset {
                continue;
            }
            let transform = span.transform;
            if transform.is_identity() {
                span.pcm = Some(Arc::clone(pcm));
                span.pcm_read_offset = span.source_offset;
                attached = attached.saturating_add(1);
                continue;
            }
            let key = span_transform_key(span, sample_rate);
            let selected = if let Some(cached) = cache.get(&key) {
                Arc::clone(cached)
            } else {
                let transformed = render_transformed_for_key(pcm, &key)?;
                cache.insert(key, Arc::clone(&transformed));
                transformed
            };
            // 区间变换后的 PCM 从区间头开始 → 读取偏移归零。
            span.pcm = Some(selected);
            span.pcm_read_offset = 0;
            attached = attached.saturating_add(1);
        }
        self.stereo_spans = self
            .spans
            .iter()
            .filter(|span| span.pcm.as_deref().is_some_and(|pcm| pcm.channels() == 2))
            .count();
        Ok(attached)
    }

    /// 本 schedule 所需的非恒等弹性变换键（去重）；后台预渲染与缓存剪枝共用。
    pub fn collect_transform_keys(
        &self,
        sample_rate: u32,
        out: &mut std::collections::BTreeSet<AudioClipTransformKey>,
    ) {
        for span in &self.spans {
            if !span.transform.is_identity() {
                out.insert(span_transform_key(span, sample_rate));
            }
        }
    }
}

fn span_transform_key(span: &AudioClipSpan, sample_rate: u32) -> AudioClipTransformKey {
    AudioClipTransformKey {
        asset: span.asset.clone(),
        raw_start: span.source_start_raw,
        out_frames: span.end.saturating_sub(span.start),
        sample_rate,
        stretch_ratio_bits: span.transform.stretch_ratio.to_bits(),
        pitch_shift_cents_bits: span.transform.pitch_shift_cents.to_bits(),
        reverse: span.transform.reverse,
    }
}

/// 按精确键渲染一段弹性变换 PCM（控制线程同步回退与后台 worker 共用唯一实现）。
pub fn render_transformed_for_key(
    pcm: &AudioPcm,
    key: &AudioClipTransformKey,
) -> Result<Arc<AudioPcm>, AudioClipError> {
    let channels = usize::from(pcm.channels());
    let pcm_frames = pcm.frames();
    let stretch_ratio = f32::from_bits(key.stretch_ratio_bits);
    let pitch_shift_cents = f32::from_bits(key.pitch_shift_cents_bits);
    let raw_len = if stretch_ratio == 1.0 {
        key.out_frames
    } else {
        let needed = (key.out_frames as f64 / f64::from(stretch_ratio)).ceil();
        if !needed.is_finite() || needed <= 0.0 {
            1
        } else if needed >= pcm_frames as f64 {
            pcm_frames
        } else {
            needed as u64
        }
    }
    .max(1)
    .min(pcm_frames.saturating_sub(key.raw_start).max(1));
    let raw_start = key.raw_start.min(pcm_frames);
    let start_sample = (raw_start as usize).saturating_mul(channels);
    let end_sample = (raw_start.saturating_add(raw_len) as usize)
        .saturating_mul(channels)
        .min(pcm.samples().len())
        .max(start_sample);
    let slice = &pcm.samples()[start_sample..end_sample];
    let samples = yeban_dsp::audio_clip_transform::render_transformed_pcm_ex(
        slice,
        pcm.channels(),
        pcm.sample_rate(),
        stretch_ratio,
        pitch_shift_cents,
        key.reverse,
    )
    .map_err(|error| AudioClipError::AudioTransform(error.to_string()))?;
    Ok(Arc::new(AudioPcm::from_vec(
        samples,
        pcm.channels(),
        pcm.sample_rate(),
    )?))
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
    let audible_map = crate::routing::resolve_project_solo_audibility(project);
    let mut schedules: BTreeMap<EntityId, AudioClipSchedule> = BTreeMap::new();

    for (id, track) in &project.tracks {
        let audible = audible_map.get(id).copied().unwrap_or(!track.mute);
        let track_gain_scale = if audible {
            crate::synth::track_gain(track.volume_db)
        } else {
            0.0
        };
        let mut fade_entries: Vec<(EntityId, ClipFadeInterval)> = Vec::new();
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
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
            // 显式 fade 时长与摆放同在时间轴 tick / 输出帧域，不随素材 stretch_ratio 放大。
            let fade_in_frames = placement
                .fade_in_ticks
                .and_then(|ticks| timebase.sample_at(placement.start_tick.saturating_add(ticks)))
                .map_or(0, |frame| frame.saturating_sub(start).min(end - start));
            let fade_out_frames = placement
                .fade_out_ticks
                .and_then(|ticks| timebase.sample_at(base_end_tick.saturating_sub(ticks)))
                .map_or(0, |frame| base_end.saturating_sub(frame).min(end - start));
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
        let fade_by_placement: BTreeMap<EntityId, Arc<ClipFadeWindow>> = if fade_entries.is_empty()
        {
            BTreeMap::new()
        } else {
            fade_entries.sort_by_key(|(_, interval)| interval.start);
            let fade_plan = plan_fade_windows(
                &fade_entries
                    .iter()
                    .map(|(_, interval)| *interval)
                    .collect::<Vec<_>>(),
            );
            let fade_windows = fade_plan.windows();
            fade_entries
                .iter()
                .zip(fade_windows.iter())
                .filter(|(_, window)| !window.is_empty())
                .map(|((id, _), window)| (*id, Arc::new(window.clone())))
                .collect()
        };
        let mut spans: Vec<AudioClipSpan> = Vec::new();
        let mut placements = 0usize;
        let mut dropped_spans = 0usize;
        for placement in track.clips.values() {
            if !project.placement_is_audible(placement) {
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
                    let clip_gain = track_gain(*gain_db);
                    let gain = clip_gain * track_gain_scale;
                    let send_gain = if mix.send_db <= -60.0 {
                        0.0
                    } else {
                        track_gain(mix.send_db)
                    };
                    let source_start_raw =
                        base_source.saturating_add(seg_start.saturating_sub(placement_start));
                    let source_offset = scale_frames(source_start_raw, transform.stretch_ratio);
                    let (pan_l, pan_r) = crate::mixer::centered_pan_gains(
                        mix.pan,
                        crate::mixer::PanLaw::ConstantPowerMinus3dB,
                    );
                    spans.push(AudioClipSpan {
                        start: shift(mapped_start),
                        end: shift(mapped_end),
                        gain,
                        clip_gain,
                        asset: asset.clone(),
                        pcm: None,
                        source_offset,
                        source_start_raw,
                        pcm_read_offset: source_offset,
                        transform,
                        fade_window: fade_window.clone(),
                        pan: mix.pan,
                        pan_l,
                        pan_r,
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
            let clip_gain = track_gain(*gain_db);
            let gain = clip_gain * track_gain_scale;
            let send_gain = if mix.send_db <= -60.0 {
                0.0
            } else {
                track_gain(mix.send_db)
            };
            let pan = mix.pan;
            let (pan_l, pan_r) =
                crate::mixer::centered_pan_gains(pan, crate::mixer::PanLaw::ConstantPowerMinus3dB);
            let source_start_raw = placement.source_start_samples.unwrap_or(0);
            let source_start = scale_frames(source_start_raw, transform.stretch_ratio);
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
            let mut push = |spans: &mut Vec<AudioClipSpan>,
                            start: u64,
                            end: u64,
                            source_offset: u64,
                            source_start_raw: u64| {
                if spans.len() >= MAX_AUDIO_SPANS_PER_TRACK {
                    dropped_spans = dropped_spans.saturating_add(1);
                    return;
                }
                spans.push(AudioClipSpan {
                    start: shift(start),
                    end: shift(end),
                    gain,
                    clip_gain,
                    asset: asset.clone(),
                    pcm: None,
                    source_offset,
                    source_start_raw,
                    pcm_read_offset: source_offset,
                    transform,
                    fade_window: fade_window.clone(),
                    pan,
                    pan_l,
                    pan_r,
                    send_gain,
                });
            };
            match placement.loop_repeat() {
                None => push(&mut spans, start, end, source_start, source_start_raw),
                Some(repeat) => {
                    let region_start_tick = placement.start_tick.saturating_add(repeat.start_tick);
                    let region_end_tick = placement.start_tick.saturating_add(repeat.end_tick);
                    let Some(region_start) = timebase.sample_at(region_start_tick) else {
                        push(&mut spans, start, end, source_start, source_start_raw);
                        placements = placements.saturating_add(1);
                        continue;
                    };
                    let Some(region_end) = timebase.sample_at(region_end_tick) else {
                        push(&mut spans, start, end, source_start, source_start_raw);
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
                    let scaled_period = scale_frames(period, transform.stretch_ratio);
                    if period == 0 || scaled_period == 0 {
                        push(&mut spans, start, end, source_start, source_start_raw);
                    } else {
                        let pre_raw = region_start.saturating_sub(start);
                        let scaled_region_start =
                            start.saturating_add(scale_frames(pre_raw, transform.stretch_ratio));
                        let scaled_base_end = start.saturating_add(scale_frames(
                            base_end.saturating_sub(start),
                            transform.stretch_ratio,
                        ));
                        if scaled_region_start > start {
                            push(
                                &mut spans,
                                start,
                                scaled_region_start,
                                source_start,
                                source_start_raw,
                            );
                        }
                        let raw_offset = source_start_raw.saturating_add(pre_raw);
                        let source_offset = scale_frames(raw_offset, transform.stretch_ratio);
                        let mut iteration = 0u64;
                        loop {
                            let span_start = scaled_region_start
                                .saturating_add(iteration.saturating_mul(scaled_period));
                            if span_start >= scaled_base_end || iteration >= repeat.iterations {
                                break;
                            }
                            let span_end = span_start
                                .saturating_add(scaled_period)
                                .min(scaled_base_end);
                            push(&mut spans, span_start, span_end, source_offset, raw_offset);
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
        let mut max_end_prefix = Vec::with_capacity(spans.len());
        let mut running_end = 0u64;
        for span in &spans {
            if span.end > running_end {
                running_end = span.end;
            }
            max_end_prefix.push(running_end);
        }
        schedules.insert(
            *id,
            AudioClipSchedule {
                spans,
                max_end_prefix,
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
    let first_idx = schedule
        .max_end_prefix
        .partition_point(|&max_end| max_end <= block_start);
    for span in &schedule.spans[first_idx..] {
        if span.start >= block_end {
            break;
        }
        if span.end <= block_start {
            continue;
        }
        let Some(pcm) = span.pcm.as_deref() else {
            continue;
        };
        let frames = pcm.frames();
        if frames == 0 {
            continue;
        }
        let from = span.start.max(block_start);
        let to = span.end.min(block_end);
        let asset_start = from
            .saturating_sub(span.start)
            .saturating_add(span.pcm_read_offset);
        if asset_start >= frames {
            continue;
        }
        let count_u64 = (to - from).min(frames - asset_start);
        let Ok(count) = usize::try_from(count_u64) else {
            continue;
        };
        let Ok(src_start_frame) = usize::try_from(asset_start) else {
            continue;
        };
        let Ok(out_start) = usize::try_from(from - block_start) else {
            continue;
        };
        let Some(out_end) = out_start.checked_add(count) else {
            continue;
        };
        if out_end > frames_len {
            continue;
        }
        // 投影期预计算的逐片段等功率声像增益。
        let (pan_l, pan_r) = (span.pan_l, span.pan_r);
        // 混响送量并入该片段送入轨道效果链的信号：send 越高，插入式混响
        // 对该片段贡献的湿声越多。dry 仍按 1.0 保留（send 是附加量）。
        let send = span.send_gain;
        let gain = span.gain;
        let channels = usize::from(pcm.channels);
        let samples = pcm.samples();
        let out_l = &mut left[out_start..out_end];
        let out_r = &mut right[out_start..out_end];
        let active_fade = span
            .fade_window
            .as_deref()
            .filter(|window| !window.is_unity_on(from, from + count_u64));

        let scale_l = gain * (pan_l + send);
        let scale_r = gain * (pan_r + send);
        match (channels, active_fade) {
            (2, None) => {
                let src_start = src_start_frame.saturating_mul(2);
                let Some(src_end) = src_start.checked_add(count.saturating_mul(2)) else {
                    continue;
                };
                if src_end > samples.len() {
                    continue;
                }
                let (src_pairs, _) = samples[src_start..src_end].as_chunks::<2>();
                for ((l, r), &[sl, sr]) in
                    out_l.iter_mut().zip(out_r.iter_mut()).zip(src_pairs.iter())
                {
                    *l += sl * scale_l;
                    *r += sr * scale_r;
                }
            }
            (1, None) => {
                let Some(src_end) = src_start_frame.checked_add(count) else {
                    continue;
                };
                if src_end > samples.len() {
                    continue;
                }
                let src = &samples[src_start_frame..src_end];
                for ((l, r), &s) in out_l.iter_mut().zip(out_r.iter_mut()).zip(src.iter()) {
                    *l += s * scale_l;
                    *r += s * scale_r;
                }
            }
            (2, Some(window)) => {
                let src_start = src_start_frame.saturating_mul(2);
                let Some(src_end) = src_start.checked_add(count.saturating_mul(2)) else {
                    continue;
                };
                if src_end > samples.len() {
                    continue;
                }
                let (src_pairs, _) = samples[src_start..src_end].as_chunks::<2>();
                for (i, ((l, r), &[sl, sr])) in out_l
                    .iter_mut()
                    .zip(out_r.iter_mut())
                    .zip(src_pairs.iter())
                    .enumerate()
                {
                    let fade = window.gain_at(from + i as u64);
                    *l += sl * (scale_l * fade);
                    *r += sr * (scale_r * fade);
                }
            }
            (1, Some(window)) => {
                let Some(src_end) = src_start_frame.checked_add(count) else {
                    continue;
                };
                if src_end > samples.len() {
                    continue;
                }
                let src = &samples[src_start_frame..src_end];
                for (i, ((l, r), &s)) in out_l
                    .iter_mut()
                    .zip(out_r.iter_mut())
                    .zip(src.iter())
                    .enumerate()
                {
                    let fade = window.gain_at(from + i as u64);
                    *l += s * (scale_l * fade);
                    *r += s * (scale_r * fade);
                }
            }
            _ => {
                for i in 0..count {
                    let index = (src_start_frame + i).saturating_mul(channels);
                    let mut left_value = samples[index] * gain;
                    let mut right_value = samples[index + 1] * gain;
                    if let Some(window) = active_fade {
                        let fade = window.gain_at(from + i as u64);
                        left_value *= fade;
                        right_value *= fade;
                    }
                    let wet_l = left_value * send;
                    let wet_r = right_value * send;
                    out_l[i] += left_value * pan_l + wet_l;
                    out_r[i] += right_value * pan_r + wet_r;
                }
            }
        }
    }
}

#[cfg(test)]
mod p0_interval_transform_tests {
    use super::*;

    fn pcm(n: usize) -> Arc<AudioPcm> {
        let samples: Vec<f32> = (0..n).map(|i| (i as f32) / 100.0).collect();
        Arc::new(AudioPcm::from_vec(samples, 1, 48000).unwrap())
    }

    fn span(
        source_start_raw: u64,
        out_frames: u64,
        transform: AudioClipTransform,
    ) -> AudioClipSpan {
        let source_offset = scale_frames(source_start_raw, transform.stretch_ratio);
        AudioClipSpan {
            start: 0,
            end: out_frames,
            gain: 1.0,
            clip_gain: 1.0,
            asset: AssetHash::of_bytes(b"p0-fixture"),
            pcm: None,
            source_offset,
            source_start_raw,
            pcm_read_offset: source_offset,
            transform,
            fade_window: None,
            pan: 0.0,
            pan_l: 1.0,
            pan_r: 1.0,
            send_gain: 0.0,
        }
    }

    fn schedule(spans: Vec<AudioClipSpan>) -> AudioClipSchedule {
        let placements = spans.len();
        let mut max_end_prefix = Vec::with_capacity(spans.len());
        let mut running = 0u64;
        for s in &spans {
            running = running.max(s.end);
            max_end_prefix.push(running);
        }
        AudioClipSchedule {
            spans,
            max_end_prefix,
            placements,
            dropped_spans: 0,
            stereo_spans: 0,
        }
    }

    #[test]
    fn identity_uses_whole_pcm_and_keeps_offset() {
        // 恒等变换：整段 PCM 直接用，读取偏移 = source_offset（旧行为不变）。
        let asset = AssetHash::of_bytes(b"p0-fixture");
        let p = pcm(1000);
        let mut sch = schedule(vec![span(100, 200, AudioClipTransform::default())]);
        let n = sch.attach_pcm_transformed(&asset, &p).unwrap();
        assert_eq!(n, 1);
        let s = &sch.spans()[0];
        assert_eq!(s.pcm().unwrap().frames(), 1000, "恒等变换不裁剪");
        assert_eq!(s.pcm_read_offset(), 100, "恒等读取偏移 = source_offset");
    }

    #[test]
    fn stretched_span_only_transforms_its_own_region() {
        // 两段引用同一长素材的不同区间 + 不同 stretch：各自只变换自己的源区间，
        // 变换后 PCM 长度 ≈ 源区间长度 × stretch，且从区间头读（pcm_read_offset=0）。
        let asset = AssetHash::of_bytes(b"p0-fixture");
        let p = pcm(10_000); // 222s 级长素材的缩小版
        let t1 = AudioClipTransform {
            stretch_ratio: 2.0,
            ..AudioClipTransform::default()
        };
        let t2 = AudioClipTransform {
            stretch_ratio: 0.5,
            ..AudioClipTransform::default()
        };
        // span1: 源 [0,100) ×2 → 200 帧；span2: 源 [5000,5100) ×0.5 → 50 帧
        let mut sch = schedule(vec![span(0, 200, t1), span(5000, 50, t2)]);
        let n = sch.attach_pcm_transformed(&asset, &p).unwrap();
        assert_eq!(n, 2);
        let s0 = &sch.spans()[0];
        let s1 = &sch.spans()[1];
        assert_eq!(s0.pcm_read_offset(), 0, "区间变换后从区间头读");
        assert_eq!(s1.pcm_read_offset(), 0);
        // 关键 P0：变换后的 PCM 是"区间"而非整段 → 帧数远小于原始 10000。
        assert!(
            s0.pcm().unwrap().frames() <= 260,
            "span1 只变换约 100 帧源区间, 实际 {}",
            s0.pcm().unwrap().frames()
        );
        assert!(
            s1.pcm().unwrap().frames() <= 110,
            "span2 只变换约 100 帧源区间, 实际 {}",
            s1.pcm().unwrap().frames()
        );
        assert!(s0.pcm().unwrap().frames() < p.frames() / 10);
    }

    #[test]
    fn identical_region_and_transform_share_cache() {
        // 相同源区间 + 相同变换的两个 span 必须共享同一份变换 PCM（Arc 指针相同）。
        let asset = AssetHash::of_bytes(b"p0-fixture");
        let p = pcm(4000);
        let t = AudioClipTransform {
            stretch_ratio: 1.5,
            ..AudioClipTransform::default()
        };
        let mut sch = schedule(vec![span(1000, 300, t), span(1000, 300, t)]);
        sch.attach_pcm_transformed(&asset, &p).unwrap();
        let a = sch.spans()[0].pcm().unwrap();
        let b = sch.spans()[1].pcm().unwrap();
        assert!(
            std::ptr::eq(a.samples().as_ptr(), b.samples().as_ptr()),
            "相同区间+变换应命中缓存共享同一份 PCM"
        );
    }

    #[test]
    fn distinct_offsets_do_not_share_cache() {
        // 不同源起点的两个 span 即使变换相同也不得共享（否则会读错区间）。
        let asset = AssetHash::of_bytes(b"p0-fixture");
        let p = pcm(4000);
        let t = AudioClipTransform {
            stretch_ratio: 2.0,
            ..AudioClipTransform::default()
        };
        let mut sch = schedule(vec![span(0, 200, t), span(1000, 200, t)]);
        sch.attach_pcm_transformed(&asset, &p).unwrap();
        let a = sch.spans()[0].pcm().unwrap();
        let b = sch.spans()[1].pcm().unwrap();
        assert!(
            !std::ptr::eq(a.samples().as_ptr(), b.samples().as_ptr()),
            "不同源区间必须各自变换"
        );
        // 区间内容应来自各自起点：两段的整体能量/内容显著不同（stretch 会插值首样本，
        // 故不比较单点，而比较区间整体）。
        let ea: f64 = a
            .samples()
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum();
        let eb: f64 = b
            .samples()
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum();
        assert!(
            ea > 0.0 && eb > ea * 3.0,
            "第二段（源值更大）能量应显著高于第一段: ea={ea} eb={eb}"
        );
    }

    #[test]
    fn external_transform_cache_is_reused_across_schedules() {
        let asset = AssetHash::of_bytes(b"p0-fixture");
        let p = pcm(4000);
        let t = AudioClipTransform {
            stretch_ratio: 1.25,
            pitch_shift_cents: 30.0,
            reverse: false,
        };
        let mut cache = BTreeMap::new();
        let mut first = schedule(vec![span(200, 300, t)]);
        let mut second = schedule(vec![span(200, 300, t)]);
        first
            .attach_pcm_transformed_with_cache(&asset, &p, &mut cache)
            .unwrap();
        second
            .attach_pcm_transformed_with_cache(&asset, &p, &mut cache)
            .unwrap();
        assert_eq!(cache.len(), 1, "相同精确键跨 schedule 只渲染一次");
        let a = first.spans()[0].pcm().unwrap();
        let b = second.spans()[0].pcm().unwrap();
        assert!(
            std::ptr::eq(a.samples().as_ptr(), b.samples().as_ptr()),
            "相同精确键必须共享同一份 Arc PCM"
        );
    }
}

#[cfg(test)]
mod placement_fade_domain_tests {
    use super::*;
    use yeban_model::{
        AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, TrackV3, YebanProjectV1,
    };

    #[test]
    fn explicit_fades_stay_in_timeline_domain_under_stretch() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Audio".to_owned(),
                ..TrackV3::default()
            },
        );
        let clip_id = EntityId::new();
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "clip".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"fade-domain"),
                    gain_db: 0.0,
                    stretch_ratio: 2.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let placement_id = EntityId::new();
        let placement = ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 960,
            fade_in_ticks: Some(480),
            fade_out_ticks: Some(480),
            ..ClipPlacement::default()
        };
        project
            .tracks
            .get_mut(&track_id)
            .expect("track")
            .clips
            .insert(placement_id, placement);
        let schedules = project_audio_clips(&project);
        let span = &schedules.get(&track_id).expect("track schedule").spans()[0];
        let window = span.fade_window().expect("explicit fade window");
        // 120 BPM / 48 kHz: 960 ticks（一拍）= 24000 帧；stretch=2 后摆放长 48000 帧；
        // fade 480 ticks 仍应是 12000 输出帧，而不是被 stretch 放大到 24000。
        assert_eq!(span.end - span.start, 48_000);
        assert_eq!(window.fade_in_end - window.fade_in_start, 12_000);
        assert_eq!(window.fade_out_end - window.fade_out_start, 12_000);
    }
}
