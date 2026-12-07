//! 音频片段渲染源（`yeban-app` 离线导出与 `yeban-mcp` 母带渲染共用唯一实现）。
//!
//! 将此前分别维护在 `yeban-app/src/audio_clip.rs` 与 `yeban-mcp/src/domain/render.rs`
//! 的 `ChannelLayout`、`ClipSpan` 与 `AudioClipSource` 统一收口到 `yeban-render`，
//! 并把区间有效边界裁剪与无淡入淡出快路径提到逐帧循环外（逐位等价，零逐帧 `Option` 分支）。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use yeban_model::clip_fade::ClipFadeWindow;

use crate::render::{AudioSource, BlockContext, LaneKeyRoute, RenderError};

/// 素材声道数 → 母线声道数的映射方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelLayout {
    /// 声道数相同：逐声道一一对应。
    Identity,
    /// 单声道素材：复制到每一个母线声道。
    MonoToAll,
    /// 双声道素材进单声道母线：`(L + R) / 2`。
    StereoToMono,
}

impl ChannelLayout {
    /// 契约回执中使用的布局名称。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::MonoToAll => "mono-to-all",
            Self::StereoToMono => "stereo-to-mono",
        }
    }
}

/// 判定声道布局；不支持的组合返回 `None`。
#[must_use]
pub const fn channel_layout(asset_channels: u16, out_channels: usize) -> Option<ChannelLayout> {
    if asset_channels == 0 || out_channels == 0 {
        return None;
    }
    if asset_channels as usize == out_channels {
        return Some(ChannelLayout::Identity);
    }
    if asset_channels == 1 {
        return Some(ChannelLayout::MonoToAll);
    }
    if asset_channels == 2 && out_channels == 1 {
        return Some(ChannelLayout::StereoToMono);
    }
    None
}

/// 音频片段底层 PCM 缓冲区抽象（允许 `Vec<f32>` 与 `Arc<[f32]>` 零拷贝接入）。
pub trait ClipPcm: Send + Sync {
    /// 交织 `f32` 样本。
    fn samples(&self) -> &[f32];
    /// 素材原始声道数。
    fn source_channels(&self) -> u16;
    /// 素材总帧数（`i64`）。
    fn frames(&self) -> i64;
}

/// 一个音频片段摆放的绝对帧区间与左右增益。
#[derive(Clone, Debug, PartialEq)]
pub struct ClipSpan {
    /// 起始帧（含）。
    pub start: i64,
    /// 结束帧（不含）。
    pub end: i64,
    /// 素材内的起始帧偏移（循环重复时指向循环区间起点）。
    pub source_offset: i64,
    /// 左声道增益。
    pub gain_l: f32,
    /// 右声道增益。
    pub gain_r: f32,
    /// 等功率淡入淡出窗口（绝对帧；`None` = 无淡化）。
    pub fade_window: Option<Arc<ClipFadeWindow>>,
}

/// 音频片段音源：把一份已解码 PCM 按摆放区间确定性地累加进母带缓冲。
#[derive(Debug)]
pub struct AudioClipSource<A> {
    /// 共享的已解码素材。
    pub asset: Arc<A>,
    /// 对齐拉伸后的替代 PCM（`Some` 时渲染优先读取它）。
    pub warped: Option<Arc<A>>,
    /// 声道布局。
    pub layout: ChannelLayout,
    /// 摆放区间，已按 `(start, end, source_offset, gain_l, gain_r)` 全序排列。
    pub spans: Vec<ClipSpan>,
}

impl<A> AudioClipSource<A> {
    /// 装上对齐拉伸后的替代 PCM（链式调用用）。
    #[must_use]
    pub fn with_warped(mut self, warped: Arc<A>) -> Self {
        self.warped = Some(warped);
        self
    }

    /// 把每个区间夹进 `[0, frames)`。
    pub fn clamp_to(&mut self, frames: u64) {
        let limit = i64::try_from(frames).unwrap_or(i64::MAX);
        for span in &mut self.spans {
            span.start = span.start.clamp(0, limit);
            span.end = span.end.clamp(0, limit);
        }
        self.spans.retain(|span| span.start < span.end);
    }

    /// 按 `[ARCH-DET-002]` 的固定全序排好区间。
    pub fn sort_spans(&mut self) {
        self.spans.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(a.end.cmp(&b.end))
                .then(a.source_offset.cmp(&b.source_offset))
                .then(a.gain_l.to_bits().cmp(&b.gain_l.to_bits()))
                .then(a.gain_r.to_bits().cmp(&b.gain_r.to_bits()))
        });
    }
}

#[inline]
const fn channel_gain(span: &ClipSpan, channel: usize) -> f32 {
    match channel {
        0 => span.gain_l,
        1 => span.gain_r,
        _ => 0.0,
    }
}

impl<A: ClipPcm> AudioSource for AudioClipSource<A> {
    fn seek_to(&mut self, _frame: u64) -> Result<(), String> {
        Ok(())
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        let channels = context.channels;
        let asset = self.warped.as_deref().unwrap_or(self.asset.as_ref());
        let asset_frames = asset.frames();
        if channels == 0 || self.spans.is_empty() || asset_frames <= 0 {
            return Ok(());
        }
        let samples = asset.samples();
        let source_channels = usize::from(asset.source_channels());
        let block_start = i64::try_from(context.first_frame).unwrap_or(i64::MAX);
        let block_end =
            block_start.saturating_add(i64::try_from(context.frames).unwrap_or(i64::MAX));
        for span in &self.spans {
            if span.start >= block_end {
                break;
            }
            if span.end <= block_start {
                continue;
            }
            // 把素材有效范围 `[0, asset_frames)` 提到循环外求交集，避免逐帧 Option 判断。
            let valid_from = span.start.saturating_sub(span.source_offset);
            let valid_to = span
                .start
                .saturating_add(asset_frames.saturating_sub(span.source_offset));
            let from = span.start.max(block_start).max(valid_from);
            let to = span.end.min(block_end).min(valid_to);
            if from >= to {
                continue;
            }
            let count = usize::try_from(to - from).unwrap_or(0);
            let first_asset = usize::try_from(
                from.saturating_sub(span.start)
                    .saturating_add(span.source_offset),
            )
            .unwrap_or(0);
            let first_out = usize::try_from(from - block_start).unwrap_or(0);

            if let Some(window) = span.fade_window.as_deref() {
                for i in 0..count {
                    let global = from + i as i64;
                    let fade_gain = window.gain_at(u64::try_from(global).unwrap_or(0));
                    let source_base = (first_asset + i) * source_channels;
                    let out_base = (first_out + i) * channels;
                    match self.layout {
                        ChannelLayout::Identity => {
                            for channel in 0..channels {
                                let gain = channel_gain(span, channel);
                                out[out_base + channel] +=
                                    samples[source_base + channel] * gain * fade_gain;
                            }
                        }
                        ChannelLayout::MonoToAll => {
                            let value = samples[source_base];
                            for channel in 0..channels {
                                let gain = channel_gain(span, channel);
                                out[out_base + channel] += value * gain * fade_gain;
                            }
                        }
                        ChannelLayout::StereoToMono => {
                            let mixed = (samples[source_base] + samples[source_base + 1]) * 0.5;
                            out[out_base] += mixed * span.gain_l * fade_gain;
                        }
                    }
                }
            } else {
                // 无淡化快路径：`x * gain * 1.0 == x * gain`（IEEE 754 逐位等价），零逐帧分支。
                let gl = span.gain_l;
                let gr = span.gain_r;
                match (self.layout, channels) {
                    (ChannelLayout::Identity, 2) => {
                        let s_slice = &samples[first_asset * 2..(first_asset + count) * 2];
                        let d_slice = &mut out[first_out * 2..(first_out + count) * 2];
                        for (src, dst) in s_slice
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .zip(d_slice.as_chunks_mut::<2>().0.iter_mut())
                        {
                            dst[0] += src[0] * gl;
                            dst[1] += src[1] * gr;
                        }
                    }
                    (ChannelLayout::MonoToAll, 2) => {
                        let s_slice = &samples[first_asset..first_asset + count];
                        let d_slice = &mut out[first_out * 2..(first_out + count) * 2];
                        for (&value, dst) in s_slice
                            .iter()
                            .zip(d_slice.as_chunks_mut::<2>().0.iter_mut())
                        {
                            dst[0] += value * gl;
                            dst[1] += value * gr;
                        }
                    }
                    (ChannelLayout::StereoToMono, 1) => {
                        let s_slice = &samples[first_asset * 2..(first_asset + count) * 2];
                        let d_slice = &mut out[first_out..first_out + count];
                        for (src, dst) in s_slice.as_chunks::<2>().0.iter().zip(d_slice.iter_mut())
                        {
                            let mixed = (src[0] + src[1]) * 0.5;
                            *dst += mixed * gl;
                        }
                    }
                    (ChannelLayout::Identity, _) => {
                        for i in 0..count {
                            let source_base = (first_asset + i) * source_channels;
                            let out_base = (first_out + i) * channels;
                            for channel in 0..channels {
                                out[out_base + channel] +=
                                    samples[source_base + channel] * channel_gain(span, channel);
                            }
                        }
                    }
                    (ChannelLayout::MonoToAll, _) => {
                        for i in 0..count {
                            let value = samples[(first_asset + i) * source_channels];
                            let out_base = (first_out + i) * channels;
                            for channel in 0..channels {
                                out[out_base + channel] += value * channel_gain(span, channel);
                            }
                        }
                    }
                    (ChannelLayout::StereoToMono, _) => {
                        for i in 0..count {
                            let source_base = (first_asset + i) * source_channels;
                            let out_base = (first_out + i) * channels;
                            let mixed = (samples[source_base] + samples[source_base + 1]) * 0.5;
                            out[out_base] += mixed * gl;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// 音源峰值探针：透传内层 [`AudioSource`] 渲染并原子记录最大绝对样本峰值位型。
///
/// 由 `yeban-app` 离线导出与 `yeban-mcp` 母带渲染共用，避免重复实现 `seek_to` 与
/// `attach_lane_keys` 转发。
pub struct PeakTap {
    inner: Box<dyn AudioSource>,
    peak_bits: Arc<AtomicU32>,
}

impl PeakTap {
    /// 包装一个音源并共享峰值原子槽。
    #[must_use]
    pub fn new(inner: Box<dyn AudioSource>, peak_bits: Arc<AtomicU32>) -> Self {
        Self { inner, peak_bits }
    }
}

impl AudioSource for PeakTap {
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        self.inner.render_block(context, out)?;
        let mut peak = 0.0_f32;
        for &sample in out.iter() {
            if sample.is_finite() {
                peak = peak.max(sample.abs());
            }
        }
        if peak > 0.0 {
            self.peak_bits.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
        Ok(())
    }
}
