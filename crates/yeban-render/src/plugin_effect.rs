//! 插件效果器包装源（`PluginEffectSource`）：内层源 → 宿主效果器 → 输出。
//!
//! 效果器线 v1 的信号位置（见 MCP 渲染装配）：
//! - 本源包在**轨源输出**之外：内层是轨的复合源（MIDI／插件乐器／音频片段＋
//!   轨音量／声相自动化），效果器处理它的求和输出；内置插入链
//!   （`render_node` 的 `inserts.process`）在**本源之后**才跑，因此效果器
//!   在内置链之前 —— 设备顺序跨家族时以此为准，⛔ 不是设备表顺序。
//! - 每轨接**全部**非旁通带绑定效果器（按设备表顺序由调用方套成
//!   `effect1(effect2(...))`）：GUI 离线全链（T-FIX-2005373）与 MCP 渲染
//!   （T-FIX-2012324 起同样全链）共用；本源不做选择，只负责被调用方选中的
//!   那一级。未绑定效果器仍进收据。
//! - 无源总线轨（只有入边求和）不走本源：效果器线 v1 只覆盖有源轨；
//!   总线／主总线上的效果器仍进收据，节点级效果器链是后续项。
//!
//! 推进契约与插件源同款：`first_frame` 必须等于本源播放头，否则响亮失败；
//! 每块恰好推进一次（内层与效果器各一次）。
//!
//! ⚠ 本文件不含 `unsafe`（本 crate `#![forbid(unsafe_code)]`）：插件交互只走
//! `PluginInstance` 的安全 trait；`Send + Sync` 由 trait 约束保证。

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
    /// 故本暂存每块先清零再交给内层 —— 与 `render_node` 对源的契约同款）。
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
    ///
    /// `max_block` 是插件 `setupProcessing` 的块上限：必须 ≥ 渲染计划的块大小
    /// （调用方保证；超限时 `process_audio` 响亮失败，不静默截断）。
    /// 激活失败 ⇒ [`RenderError::Source`]（响亮失败，与插件乐器源同款）。
    ///
    /// # Errors
    ///
    /// 插件激活失败 ⇒ [`RenderError::Source`]。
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
    /// 的内部状态（延迟线等）没有复位通路 ⇒ 区间起点按插件当前状态
    /// 继续（这是本源的冷启动边界，如实登记：内层声部冷启动、效果
    /// 状态不回滚）。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)?;
        self.position = frame;
        Ok(())
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由转发给内层源。
    ///
    /// 本源只处理内层求和输出，键路由的落点在内层（分组源）里；
    /// 不转发 ⇒ 特征缺省 `false` 会让 `RenderPlan::execute` 把一条
    /// 本可落点的路由误判成"源不是逐件分组源"而响亮失败 —— 假拒绝
    /// 与假收据同样不可接受。内层不是分组源时其 `false` 原样上传，
    /// 真无落点仍旧响亮失败。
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
        // 拆交错：单声道复制到双声道（与插件乐器源的单声道口径对称：
        // 效果器是立体声，单声道输入先扩成双声道，输出再混回单声道）。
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
                // 渲染层目前不向效果器路由 MIDI：传空片，通道已接通，
                // 路由落地后弯音即随同块送达（见 trait 文档）。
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
