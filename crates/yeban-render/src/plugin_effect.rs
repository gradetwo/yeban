//! 插件效果器包装源（`PluginEffectSource`）：内层源 → 宿主效果器 → 输出。

use yeban_model::EntityId;
use yeban_plugin_host::PluginInstance;

use crate::render::{AudioSource, BlockContext, LaneKeyRoute, RenderError};

/// 插件效果器包装源。
pub struct PluginEffectSource {
    /// 内层源（轨的复合源）。
    inner: Box<dyn AudioSource>,
    /// 已激活的效果器实例（构造期激活，见 [`Self::new`]）。
    plugin: Box<dyn PluginInstance>,
    /// 本源负责的轨道（仅错误报文用）。
    track: EntityId,
    /// 本源播放头（绝对帧；与 `BlockContext::first_frame` 对齐）。
    position: u64,
    /// 内层输出暂存（交错缓冲；调用方保证 `out` 已清零，但内层源是累加语义，
    tmp: Vec<f32>,
    /// 左声道暂存（拆交错 → 效果器输入；复用，⛔ 不每块重分容量）。
    in_l: Vec<f32>,
    /// 右声道暂存。
    in_r: Vec<f32>,
    /// 左声道暂存（效果器输出 → 合成交错）。
    out_l: Vec<f32>,
    /// 右声道暂存。
    out_r: Vec<f32>,
}

impl PluginEffectSource {
    /// 构造并激活效果器源。
    pub fn new(
        mut plugin: Box<dyn PluginInstance>,
        inner: Box<dyn AudioSource>,
        track: EntityId,
        sample_rate: f64,
        max_block: usize,
    ) -> Result<Self, RenderError> {
        plugin
            .activate(sample_rate, max_block)
            .map_err(|error| RenderError::Source {
                node: track,
                message: format!("效果器激活失败: {error}"),
            })?;
        Ok(Self {
            inner,
            plugin,
            track,
            position: 0,
            tmp: Vec::new(),
            in_l: Vec::new(),
            in_r: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
        })
    }

    /// 本源负责的轨道 ID。
    #[must_use]
    pub const fn track(&self) -> EntityId {
        self.track
    }

    /// 本源播放头（绝对帧；判据用它证明“每块恰好推进一次”）。
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.position
    }
}

impl AudioSource for PluginEffectSource {
    /// ⭐ 第五份报告 B-1：定位转发给内层源并对齐播放头。效果插件自身
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)?;
        self.position = frame;
        Ok(())
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由转发给内层源。
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if context.first_frame != self.position {
            return Err(RenderError::Source {
                node: self.track,
                message: format!(
                    "效果器包装源的推进契约被违反: `first_frame` = {}，播放头 = {} \
                     （调用方必须从第 0 帧起按连续升序的块渲染，每块恰好一次）",
                    context.first_frame, self.position
                ),
            });
        }
        let channels = context.channels.max(1);
        let frames = context.frames.min(out.len() / channels);
        let width = frames * channels;
        if self.tmp.len() < width {
            self.tmp.resize(width, 0.0);
        }
        if self.in_l.len() < frames {
            self.in_l.resize(frames, 0.0);
            self.in_r.resize(frames, 0.0);
            self.out_l.resize(frames, 0.0);
            self.out_r.resize(frames, 0.0);
        }
        self.tmp[..width].fill(0.0);
        self.inner.render_block(context, &mut self.tmp[..width])?;
        if channels == 1 {
            for (index, sample) in self.tmp[..frames].iter().enumerate() {
                self.in_l[index] = *sample;
                self.in_r[index] = *sample;
            }
        } else {
            for (index, frame) in self.tmp[..width].chunks_exact(channels).enumerate() {
                self.in_l[index] = frame[0];
                self.in_r[index] = frame[1];
            }
        }
        self.plugin
            .process_audio(
                &[],
                &self.in_l[..frames],
                &self.in_r[..frames],
                &mut self.out_l[..frames],
                &mut self.out_r[..frames],
            )
            .map_err(|error| RenderError::Source {
                node: self.track,
                message: format!("效果器渲染失败: {error}"),
            })?;
        self.position += frames as u64;
        out.fill(0.0);
        if channels == 1 {
            for (index, sample) in out.iter_mut().take(frames).enumerate() {
                *sample = (self.out_l[index] + self.out_r[index]) * 0.5;
            }
        } else {
            for (index, frame) in out[..width].chunks_exact_mut(channels).enumerate() {
                frame[0] = self.out_l[index];
                frame[1] = self.out_r[index];
            }
        }
        Ok(())
    }
}
