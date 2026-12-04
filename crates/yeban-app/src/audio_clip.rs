//! 音频片段音源：把工程里**已摆放**的 `ClipContent::Audio` 从归档资产池搬进离线母带。
//!
//! ## 为什么需要它
//!
//! `EngineSnapshot::from_project` 的文档说得很清楚：`ClipContent::Audio` **不产生声音**
//! （`crates/yeban-engine/src/snapshot.rs` 的 `project_schedules` 第 5 条）⇒ 走引擎音源的
//! `--export-wav` 对音频摆放**全程静音**。MCP 的渲染器（`crates/yeban-mcp/src/domain/render.rs`
//! 的 `AudioClipSource`）**已经**真的渲染它们；本模块把**同一套语义**接到 app 的离线导出上。
//!
//! ## 语义（逐条对齐 MCP 的 `render_clip_math` / `AudioClipSource`，⛔ 不另立规则）
//!
//! | 维度 | 口径 |
//! | :--- | :--- |
//! | 帧区间 | `[ticks_to_frames(start), ticks_to_frames(start + max(duration, 1)))`，四舍五入、终点至少 `start + 1`。这里**复用引擎的** [`samples_per_tick`] / [`tick_to_sample`]（与 `EngineSnapshot` 的排程同一个函数），而不另写一份换算。 |
//! | 循环展开 | ⭐ `#249` / `[ADR-0010 D4]`：与引擎、MCP **同一份** `ClipPlacement::loop_repeat()`；循环区间 `[start, end)` 每一遍只搬对应素材段（`source_offset`），区间之前的内容（pickup）原样播一遍。不循环 / `end >= D` / 关掉 ⇒ 单个从摆放素材内起点读的区间；旧工程该起点为 0 ⇒ **逐位等于**展开之前。 |
//! | 硬切 | 摆放时值之外一律不加；素材比区间长就截断，比区间短就留静音尾巴。 |
//! | 叠加 | **累加**（调用方已清零）；同一素材的多个 span 按 `(start, end, source_offset, 增益位型)` 全序依次累加（[ARCH-DET-002]，浮点加法不满足结合律）。 |
//! | 增益 | `db_to_linear(clip.gain_db + track.volume_db)`（一次超越函数；非有限按 0 dB），`mute`/`solo` 门控与 MCP 的 `combined_gain_db` 同式。 |
//! | 声相 | `pan == 0` ⇒ `(gain, gain)`；否则 `yeban_engine::mixer::pan_gains`（与 MCP 同一条等功率曲线）。 |
//! | 声道 | `Identity` / `MonoToAll` / `StereoToMono`；其余组合**拒绝**（⛔ 不悄悄丢声道）。 |
//!
//! ## 三条**如实登记**的 app 侧差异（⛔ 不假装与 MCP 完全一致）
//!
//! 1. **WAV 解码与 MCP 共用同一个入口**：资产字节在 `ProjectArchive.assets` 里（内存），
//!    本模块的 WAV 腿直接调 `yeban_decode::decode_bytes`（symphonia）—— 与 MCP 渲染腿
//!    （`crates/yeban-mcp/src/domain/render.rs`）**同一个函数、同一份 `DecodeOptions::default()`**。
//!    此前本腿写临时文件走 `hound` 的 `read_plain_wav`，它对 `byteRate ≠ block_align × 采样率`
//!    的 WAV 直接拒绝，而 symphonia 不校验 `byteRate`、解码成功 ⇒ 同一资产在 CLI 静默跳过、
//!    在 MCP 正常出声。统一到**宽容腿**后两腿判定一致（判据见本文件单元测试
//!    `a_wav_with_a_wrong_byte_rate_decodes_like_the_mcp_leg` 与
//!    `tests/export_wav_audio_clips.rs` 的同名集成判据）。
//!    ⛔ 不另写第二份 WAV 解析器；AIFF 仍走本模块自己的 `decode_aiff_bytes`
//!    （`yeban-decode` 明确不启用 AIFF，见该函数的文档）。
//! 2. **离线导出这条支路也重采样**（⭐ 任务单 `#141` 闭合了 `#138` 留下的另一半）：
//!    解码后的素材率 ≠ 导出率时，`decode_checked` 调用**实时注入侧同一个**
//!    [`crate::audio_inject::resample_to_target`]（＝ `yeban_decode::resample_interleaved`，
//!    rubato sinc，[ARCH-DSP-002] / D26 的唯一实现），把样本转到导出率再交给渲染。
//!    ⛔ 没有第二份重采样器、⛔ 没有第二份"钉帧数"逻辑。
//!    ⛔ 绝不"改个采样率标签"（那是改时长）或"丢帧"（那是改音高）—— 两者都是静默的错误音频。
//!    ⚠ **仍不能处理的形态照旧响亮跳过**：声道无法映射（例如 3 声道 → 立体声母线）、
//!    坏 WAV、重采样失败 ⇒ 逐字原因进 `audio_clips_skipped`，且导出报告里
//!    `audio-clips(rendered=… skipped=…)` 的计数**明说少了几段**（⛔ 不静默少一段）。
//! 3. **多声道归一化**：共享的 `read_plain_wav_mono_f32` 会把多声道折成**第 0 声道**，
//!    而 MCP 支持 `Identity`（立体声素材进立体声母线）。⇒ 本模块取 `decode_bytes` 的
//!    **保留声道数**的交织 `f32` 样本。归一化由 symphonia 完成，分母同为 `2^(bits-1)`
//!    （`#254` 已实测两侧对整数素材逐位相同），⛔ 本模块不再自带第二张归一化表。
//!
//! ## 本模块只服务**离线导出**（实时那半在 `crate::audio_inject`）
//!
//! 本模块只在离线导出（`render_core` → `RenderPlan::execute` 的源）里被构造。
//! 实时快照的音频 PCM 注入与采样率转换住 `crate::audio_inject`（`#136`／`#138`），
//! ⛔ 本模块不参与实时回调。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use yeban_engine::mixer::{PanLaw, pan_gains};
use yeban_engine::synth::{samples_per_tick, tick_to_sample};
use yeban_model::clip_fade::{ClipFadeInterval, ClipFadeWindow, plan_fade_windows};
use yeban_model::time_math::TempoMap;
use yeban_model::{AssetHash, AudioClipTransform, ClipContent, EntityId, YebanProjectV1};
use yeban_render::automation::centered_pan_gains;
use yeban_render::dither::{BitDepth, PcmBuffer};
use yeban_render::render::{AudioSource, BlockContext, RenderError, db_to_linear};
use yeban_render::wav::read_plain_wav;

/// 音频资产 + 弹性参数位型：离线渲染缓存键（`stretch` / `pitch` 按位区分）。
type AudioTransformKey = (AssetHash, u32, u32);

/// 一份已解码的素材：交织 `f32` ＋ 声道数 ＋ 采样率 ＋ 帧数。
///
/// ⚠ 两个来源：`decode_asset_bytes`（实时注入侧）保留**素材自身**的采样率；
/// `decode_checked`（离线导出侧）在两率不同时已把样本换成**导出率**（`#141`）。
#[derive(Debug)]
pub(crate) struct DecodedAsset {
    /// 交织 `f32`（归一化到 `[-1, 1]`）。
    samples: Vec<f32>,
    /// 素材原始声道数（决定声道布局映射）。
    source_channels: u16,
    /// 本份样本的采样率（Hz）—— 实时注入侧按它决定是否重采样（`#138`）；
    /// 离线导出侧由 `decode_checked` 换算到导出率（`#141`）。
    sample_rate: u32,
    /// 帧数（= 样本数 / 声道数）。
    frames: u64,
}

impl DecodedAsset {
    /// 拆成交织样本 ＋ 声道数 ＋ 采样率（注入侧要 `Vec<f32>` 进 `Arc<[f32]>`）。
    ///
    /// `frames` 不进返回值：它是 `samples.len() / channels`，而引擎的
    /// `AudioPcm::new` 会**现算**一次（同一份事实，⛔ 不搬第二份）。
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

/// 素材声道数 → 母线声道数的映射方式（与 MCP 的 `ChannelLayout` 逐条同义）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelLayout {
    /// 声道数相同：逐声道一一对应。
    Identity,
    /// 单声道素材：复制到每一个母线声道。
    MonoToAll,
    /// 双声道素材进单声道母线：`(L + R) / 2`。
    StereoToMono,
}

/// 一个摆放的**帧区间**与左右增益。
#[derive(Clone, Debug)]
struct ClipSpan {
    /// 起始帧（含）。
    start: i64,
    /// 结束帧（不含）。
    end: i64,
    /// 素材里的起始帧（`#249` / `[ADR-0010 D4]`）：循环重复时每一遍只搬循环区间
    /// 那一段素材。未裁剪/旧工程的非循环摆放为 `0` ⇒ 与加循环展开之前逐位相同。
    source_offset: i64,
    /// 左声道增益。
    gain_l: f32,
    /// 右声道增益。
    gain_r: f32,
    /// T-FIX-374：等功率淡入淡出窗口（绝对帧；`None` = 无 fade，旧行为）。
    fade_window: Option<Arc<ClipFadeWindow>>,
}

/// 音频片段音源：把一份**已经解码好**的 PCM 按摆放的帧区间搬进母带。
///
/// `pub(crate)`：只有 `render_core` 需要把它与 MIDI 音源叠成一条轨的复合源。
pub(crate) struct AudioClipSource {
    /// 共享的已解码素材。
    asset: Arc<DecodedAsset>,
    /// 对齐拉伸后的替代 PCM（[ADR-0067] Pre-Insert warped 缓存）。
    /// `Some` 时渲染读它、不读 `asset`；`None`（默认）时行为与旧版逐位
    /// 相同。调用方（声乐导入管线）负责保证替代 PCM 与 `asset` 同采样
    /// 率、同声道数；本类型不做重采样、不做声道转换。
    warped: Option<Arc<DecodedAsset>>,
    /// 声道布局。
    layout: ChannelLayout,
    /// 摆放区间，**已按 `(start, end, source_offset, 增益位型)` 全序排好**。
    spans: Vec<ClipSpan>,
}

impl AudioClipSource {
    /// 装上对齐拉伸后的替代 PCM（链式调用用）。
    /// 当前仅测试调用：声乐导入管线（后续接线）将在 Pre-Insert 阶段调用它。
    #[allow(dead_code)]
    pub(crate) fn with_warped(mut self, warped: Arc<DecodedAsset>) -> Self {
        self.warped = Some(warped);
        self
    }

    /// 本块内某一帧在**素材**里的下标（超出素材则 `None`）。
    fn asset_frame(asset: &DecodedAsset, span: &ClipSpan, global: i64) -> Option<usize> {
        let offset = global
            .saturating_sub(span.start)
            .saturating_add(span.source_offset);
        if offset < 0 || u64::try_from(offset).ok()? >= asset.frames {
            return None;
        }
        usize::try_from(offset).ok()
    }

    /// 按 `[ARCH-DET-002]` 的固定全序排好区间（与 MCP 的 `sort_spans` 同一个 key 序列）。
    fn sort_spans(&mut self) {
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

/// 某一输出声道的增益（第 0 声道左、第 1 声道右，其余不参与）。
fn channel_gain(span: &ClipSpan, channel: usize) -> f32 {
    match channel {
        0 => span.gain_l,
        1 => span.gain_r,
        _ => 0.0,
    }
}

impl AudioSource for AudioClipSource {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：本源按 `context.first_frame`
    /// **绝对寻址**（片段区间与素材偏移都是绝对帧算术），没有顺序
    /// 播放头 ⇒ 定位恒成功；跨过区间起点已开始的片段照常出它在区间
    /// 内的部分（与引擎音符的冷启动不同 —— 片段是录音材料，起点是
    /// 切口不是触发点）。与 MCP 的 `AudioClipSource::seek_to` 同一条
    /// 口径。
    fn seek_to(&mut self, _frame: u64) -> Result<(), String> {
        Ok(())
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        // 调用方（`TrackSource` 的 MIDI 基座）已经写过/清过 `out`；这里只**累加**。
        let channels = context.channels;
        // Warped 替代优先：有替代 PCM 时整块读它（帧数/声道/采样率由调用方保证一致）。
        let asset = self.warped.as_ref().unwrap_or(&self.asset);
        if channels == 0 || self.spans.is_empty() || asset.frames == 0 {
            return Ok(());
        }
        let source_channels = usize::from(asset.source_channels);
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
            let from = span.start.max(block_start);
            let to = span.end.min(block_end);
            for global in from..to {
                let Some(asset_frame) = Self::asset_frame(asset, span, global) else {
                    continue;
                };
                let source_base = asset_frame * source_channels;
                let fade_gain = span.fade_window.as_deref().map_or(1.0, |window| {
                    window.gain_at(u64::try_from(global).unwrap_or(0))
                });
                let index = usize::try_from(global - block_start).unwrap_or(0);
                let out_base = index * channels;
                match self.layout {
                    ChannelLayout::Identity => {
                        for channel in 0..channels {
                            let gain = channel_gain(span, channel);
                            out[out_base + channel] +=
                                asset.samples[source_base + channel] * gain * fade_gain;
                        }
                    }
                    ChannelLayout::MonoToAll => {
                        let value = asset.samples[source_base];
                        for channel in 0..channels {
                            out[out_base + channel] +=
                                value * channel_gain(span, channel) * fade_gain;
                        }
                    }
                    ChannelLayout::StereoToMono => {
                        let mixed =
                            (asset.samples[source_base] + asset.samples[source_base + 1]) * 0.5;
                        out[out_base] += mixed * span.gain_l * fade_gain;
                    }
                }
            }
        }
        Ok(())
    }
}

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
///
/// ⭐ `#251`：音频片段路径与 MIDI 振荡器路径（引擎乐器 / 最小音源）都调本函数，
/// 因此两边不可能漂移成两条曲线。
///
/// ⭐ `#255`：**采样器路径也调本函数**（两条入口：`--sfz` 旁路由
/// [`crate::sfz_load::SfzTrackSource::with_pan`] 接收；绑定了 `TrackV3.sampler` 的
/// 引擎轨仍是引擎乐器源，由 `EngineTrackSource::with_pan` 接收）—— ⭐ `#274` 起
/// MCP 的采样器轨也走 `EngineTrackSource::with_pan` ⇒ **全部路径**（片段 / MIDI /
/// 两条采样器入口）共用同一条等功率曲线与同一条 `pan = 0` 快路径。
///
/// - `pan == 0`（或非有限）⇒ `(1.0, 1.0)`。乘 `1.0` 是 IEEE 恒等 ⇒ 居中工程的导出
///   字节与接线前**逐位相同**（`pan = 0` 是绝大多数工程；这条恒等也是正对照的判据）。
/// - 否则走引擎的等功率曲线 [`pan_gains`]（`θ = (pan + 1)·π/4`）。它与 MCP 的
///   `render.rs::pan_gains` 是**同一条**曲线、衰减律同源于
///   `project.audio_config.pan_law` —— ⛔ 本模块不另写第二份 `cos`/`sin`。
///
/// ⚠ 只返回**声相**那一半：轨增益（推子 × 可闻门）由调用方另乘，⛔ 不在这里重复。
///
/// ⭐ 任务单 `#257`：“居中 = 不衰减”这条恒等规则搬进
/// [`yeban_render::automation::centered_pan_gains`]，与**声相自动化**共用同一个入口
/// ⇒ 同一 `pan` 值下静态轨与自动化曲线逐位同解。数值与搬前完全相同。
#[must_use]
pub(crate) fn track_pan_gains(
    project: &YebanProjectV1,
    track: &yeban_model::TrackV3,
) -> (f32, f32) {
    centered_pan_gains(track.pan, |pan| {
        pan_gains(pan, PanLaw::from_model(project.audio_config.pan_law))
    })
}

/// 判定声道布局；不支持的组合返回 `None`（调用方据此**跳过并报告**）。
fn channel_layout(asset_channels: u16, out_channels: usize) -> Option<ChannelLayout> {
    if asset_channels == 0 || out_channels == 0 {
        return None;
    }
    if usize::from(asset_channels) == out_channels {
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

/// 单个 tick 的绝对帧（与 [`clip_frame_span`] 及引擎快照**同源**的换算）。
///
/// tempo-aware（`#339` / `[ADR-0021]`；issue ISS-MX4FDIJ3-D9DE67）：
/// - **空 tempo_map** ⇒ 走 [`tick_to_sample`] / [`samples_per_tick`]，与 `#339` 之前
///   逐位相同（兼容性承诺，与引擎 `TickTimebase::sample_at` 的空表分支同式）；
/// - **非空** ⇒ 走 [`TempoMap::frames_at_tick`]，与引擎 `TickTimebase::sample_at`
///   **同一个函数**（分段积分，速度点含在该段内）。
///
/// `#249` 的循环展开要用它算"循环区间起点 / 终点"的帧位置。
fn tick_frame(tick: u64, tempo: &TempoMap, sample_rate: u32) -> i64 {
    let frame = if tempo.is_constant() {
        // 与引擎 `TickTimebase::sample_at` 空表分支逐字同式：省一次分支，且让
        // "空表 = 旧行为"在代码上显然（逐位不变判据依赖这条）。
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
///
/// 空表逐位等于旧实现（`ticks_to_frames` = `tick_to_sample(tick, samples_per_tick)`）；
/// 非空按 tempo_map 分段积分。这样片段 span、显式 fade 帧数、循环展开、take 组
/// comp 切段**四处**都走同一条 tempo-aware 时间基，不会出现"只补一处"的口径分叉。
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
///
/// `cache` 按资产哈希缓存解码结果（同一素材只解码一次）；`skipped` 收集**如实跳过**的原因。
/// `static_pan_suppressed` 与 [`crate::render_core::track_pan_of`] 同一个开关（任务单
/// `#257`）：这条轨有**非恒等**的 `TrackPan` 自动化 ⇒ 片段增益里不带静态声相
/// （`(1.0, 1.0)`），声相由源输出之后的自动化门**只乘一次**。
///
/// `static_volume_suppressed`（任务单 `#296`）：这条轨是**总线节点**（有入边）⇒
/// 推子改由 `RenderPlan` 的输出级乘，片段增益里**不带** `TrackV3::volume_db`
/// （可闻门仍在）。否则"自有音源"会被乘两次。
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_track_clips(
    project: &YebanProjectV1,
    track_id: EntityId,
    sample_rate: u32,
    out_channels: usize,
    assets: &[(AssetHash, Vec<u8>)],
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
    let Some(track) = project.tracks.get(&track_id) else {
        return empty;
    };
    // tempo-aware 时间基（issue ISS-MX4FDIJ3-D9DE67）：空表逐位不变，
    // 非空与引擎 TickTimebase 同源；投影一次供 span/fade/循环/comp 四处复用。
    let tempo = project.tempo();
    // solo 语义与 MCP 的 `build_source` 同式（只作用于源轨）。
    let any_solo = project.tracks.values().any(|candidate| candidate.solo);
    let audible = !track.mute && (!any_solo || track.solo || track.solo_safe);
    let track_volume_db = if static_volume_suppressed {
        0.0
    } else if track.volume_db.is_finite() {
        track.volume_db
    } else {
        0.0
    };
    // T-FIX-374：先把本轨全部音频摆放的帧区间与显式 fade 收齐，由模型层
    // 唯一一份 `plan_fade_windows` 规划（含重叠自动等功率交叉淡化），再按
    // 摆放身份贴回每个 span。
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
    // 渲染只消费窗口；包含式重叠的"无 XF"诊断由 TUI / MCP 回执读同一份 FadePlan，
    // ⛔ 不在这里另算第二套，也不把"窗口没扩展"当成"没有重叠"。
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
    // 每个资产 → 它在这条轨道上的摆放区间（BTreeMap 的哈希序 = 确定的叠加顺序）。
    // 键里带变换位型：同一素材的原速/拉伸/移调是**三份不同的 PCM**，不能共用
    // 一个源（否则一种参数会静默串到另一种摆放上）。
    let mut per_asset: BTreeMap<AudioTransformKey, (Arc<DecodedAsset>, Vec<ClipSpan>)> =
        BTreeMap::new();
    let mut transform_cache: BTreeMap<(AssetHash, u32, u32), Result<Arc<DecodedAsset>, String>> =
        BTreeMap::new();
    // `#241` 的口径：`placements` 数**摆放**，`span_count` 数**循环展开后的区间**。
    let mut placements_total = 0u64;
    for placement in track.clips.values() {
        if placement.muted {
            continue;
        }
        // T-FIX-637：带 take 组的摆放按 comp 区间逐段解析（每段可能是不同资产/增益）。
        // 与实时侧 engine::audio_clip 同一份模型投影（rendered_placement_segments）。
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
                if !transform.is_identity() && placement.loop_repeat().is_some() {
                    skipped.push(format!(
                        "take 组 {} 的片段 {}：循环 ＋ 非恒等弹性变换暂不支持（已跳过该段）",
                        placement.id.to_canonical_string(),
                        segment_entry.name
                    ));
                    continue;
                }
                let clip_gain_db = if gain_db.is_finite() { *gain_db } else { 0.0 };
                let gain = db_to_linear(clip_gain_db + track_volume_db);
                let (gain_l, gain_r) = (gain * pan_l, gain * pan_r);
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
        if !transform.is_identity() && placement.loop_repeat().is_some() {
            skipped.push(format!(
                "片段 {}（{}）：循环 ＋ 非恒等弹性变换暂不支持（已跳过）",
                entry.name,
                asset.as_str()
            ));
            continue;
        }
        if !audible {
            skipped.push(format!(
                "轨 {track_id} 被 mute/solo 门控：音频片段 {} 不发声",
                entry.name
            ));
            continue;
        }
        let clip_gain_db = if gain_db.is_finite() { *gain_db } else { 0.0 };
        let gain = db_to_linear(clip_gain_db + track_volume_db);
        // ⭐ `#251`：声相走 [`track_pan_gains`] —— 与 MIDI 路径**同一条**曲线
        //    （`pan == 0` ⇒ `(1.0, 1.0)`，乘上去逐位不变）。
        // ⭐ `#257`：有非恒等 `TrackPan` 自动化时静态声相在这里**关掉**，由
        //    `AutomationPan` 在源输出之后乘自动化位置（同一条曲线、只乘一次）。
        let (pan_l, pan_r) = if static_pan_suppressed {
            (1.0, 1.0)
        } else {
            track_pan_gains(project, track)
        };
        let (gain_l, gain_r) = (gain * pan_l, gain * pan_r);
        // T-FIX-488：摆放的素材内起点（帧）。`None` = 旧工程/未裁剪 ⇒ 0，逐位不变。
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
        // 手动相位对齐：片段采样偏移在 tick→帧换算**之后**加，负值结果夹到 0
        // （与 `micro_timing_ticks` 负值夹 0 同一条口径）。`source_offset` 与
        // 循环周期是 tick 差值，移位下不变 ⇒ 下面只移 span 边界，不动那两处。
        let offset = i64::from(placement.offset_samples.unwrap_or(0));
        let shift = |frame: i64| frame.saturating_add(offset).max(0);
        let (base_start, base_end) = (shift(base_start), shift(base_end));
        let key = (
            asset.clone(),
            transform.stretch_ratio.to_bits(),
            transform.pitch_shift_cents.to_bits(),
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
            // `#249` / `[ADR-0010 D4]`：与 MCP 的 `render.rs` 逐条同式 ——
            // 循环区间 `[start, end)` 对应的素材段（`source_offset`），
            // 第一遍之前的内容（若有）原样播一遍。
            let base_start_frames = tick_frame(placement.start_tick, &tempo, sample_rate);
            let region_start_frames = tick_frame(
                placement.start_tick.saturating_add(repeat.start_tick),
                &tempo,
                sample_rate,
            );
            let region_end_frames = tick_frame(
                placement.start_tick.saturating_add(repeat.end_tick),
                &tempo,
                sample_rate,
            );
            let period_frames = region_end_frames.saturating_sub(region_start_frames);
            let base_end_frames = tick_frame(
                placement
                    .start_tick
                    .saturating_add(placement.duration_ticks),
                &tempo,
                sample_rate,
            );
            if period_frames == 0 {
                // tick 太短、帧换算后不足一帧 ⇒ 没有可重复的区间，
                // 按单遍播放（不静默丢内容；与 MCP 同一条守卫）。
                entry.1.push(ClipSpan {
                    start: base_start,
                    end: base_end,
                    source_offset: source_start,
                    gain_l,
                    gain_r,
                    fade_window: fade_window.clone(),
                });
            } else {
                // 区间之前的内容：播放一遍（从摆放的素材内起点开始）。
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
            // `None` ＝ 不循环（含 `end >= duration` / 关掉 / 非法区间）⇒
            // 单 span，从摆放的素材内起点读；旧工程 `source_start = 0` ⇒ 逐位不变。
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
            let layout = channel_layout(asset.source_channels, out_channels)
                .unwrap_or(ChannelLayout::MonoToAll);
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
///
/// 恒等参数直接返回原 `Arc`（⛔ 不复制 ⇒ 旧工程逐位不变）。非恒等调用
/// `yeban-dsp` 的唯一弹性实现，失败原因逐字返回给调用方进 `skipped`。
fn transformed_asset(
    asset: &Arc<DecodedAsset>,
    transform: AudioClipTransform,
) -> Result<Arc<DecodedAsset>, String> {
    if transform.is_identity() {
        return Ok(Arc::clone(asset));
    }
    let samples = yeban_dsp::audio_clip_transform::render_transformed_pcm(
        &asset.samples,
        asset.source_channels,
        asset.sample_rate,
        transform.stretch_ratio,
        transform.pitch_shift_cents,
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
fn resolve_asset(
    hash: &AssetHash,
    target_rate: u32,
    assets: &[(AssetHash, Vec<u8>)],
    cache: &mut BTreeMap<AssetHash, AssetResolution>,
) -> AssetResolution {
    if let Some(cached) = cache.get(hash) {
        return cached.clone();
    }
    let resolution = match assets.iter().find(|(candidate, _)| candidate == hash) {
        None => AssetResolution::Skipped(
            "归档资产池里没有这份字节（工程引用了它，但池里没有）".to_owned(),
        ),
        Some((_, bytes)) => match decode_checked(hash, bytes, target_rate) {
            Ok(asset) => AssetResolution::Ready(Arc::new(asset)),
            Err(reason) => AssetResolution::Skipped(reason),
        },
    };
    cache.insert(hash.clone(), resolution.clone());
    resolution
}

/// 校验哈希 ⇒ 解码 ⇒ 采样率不符则**重采样到导出率**（⭐ `#141`）。
///
/// 重采样复用实时注入侧的 **同一个** [`crate::audio_inject::resample_to_target`]
/// （＝ `yeban_decode::resample_interleaved`，rubato sinc）：输出帧数被钉到
/// `ceil(源帧数 × 导出率 / 素材率)`，因此**时长不变、音高不变**（⛔ 不是"改标签"）。
///
/// 两率相同 ⇒ **原样返回解码结果**（⛔ 不复制、⛔ 不滤波 ⇒ 逐位不变；判据见本文件
/// 单元测试 `same_rate_decode_is_bit_identical_to_the_plain_decoder`）。
///
/// 重采样失败 ⇒ 返回**逐字原因**（调用方 `AssetResolution::Skipped` ⇒ 进导出报告），
/// ⛔ 不静默替换成静音。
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
///
/// 任务单 `#136`／`#138` 的实时注入侧复用它：采样率**换算**由
/// `crate::audio_inject` 在注入前做（`#138`：重采样到快照率）；引擎的
/// `EngineSnapshot::with_audio_asset` 仍是**最后一道**拒绝（采样率不符 ⇒
/// `AudioClipError::SampleRateMismatch`，⛔ 不在 app 侧删它）。这里只负责"字节是不是
/// 它声明的那个哈希"与"WAV 能不能解码"两件事 —— 与离线 `decode_checked` 的**前两步
/// 逐字相同**，⛔ 没有第二份解码器。
pub(crate) fn decode_asset_bytes(hash: &AssetHash, bytes: &[u8]) -> Result<DecodedAsset, String> {
    let actual = AssetHash::of_bytes(bytes);
    if actual != *hash {
        return Err(format!(
            "资产池里的字节与声明的 SHA-256 不符（声明 {hash}，实际 {actual}）"
        ));
    }
    // ⭐ `#152`：容器里可以放**源文件原样字节**（Logic demo 的 `.aif` 就是 AIFF/PCM）。
    // 这不改变"唯一一份归一化表"：解码后仍走下面同一个 `DecodedAsset` 形状。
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
///
/// 为什么 app 侧自己读：`yeban-render` 的 `read_plain_wav` 是 WAV 专用（`#152` 的
/// 容器要放 Logic demo 的 `.aif` 原样字节，而 `yeban-decode` 明确不启用 AIFF）。
/// 只覆盖 AIFF 的 PCM 子集；`AIFC`（压缩变体）**明确拒绝**，⛔ 不猜压缩格式。
///
/// 读法与公开的 AIFF 结构一致：`COMM` 给声道/帧/位深/80-bit 采样率，`SSND` 给
/// 大端交织样本。所有长度都做边界检查 → 畸形文件返回逐字原因（⛔ 不 panic）。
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
    // ⭐ `#234`：这里的 `powi` **不**换成 `libm` —— 底数恒为 `2`、指数是整数 ⇒ 结果
    // 是 2 的整数次幂；对**全部有效采样率**（1 Hz–384 kHz ⇒ 指数 `0..=18`）逐位精确、
    // 与宿主 libm 的实现无关（`powi` 是整数指数求幂，不是超越函数）⇒ 不进 `libm` 收口面。
    // 极端非规格化输入（|指数| > 1022）由下面的有限性／正数检查兜住，同样不产生音频字节。
    let value = (mantissa as f64 / (1u64 << 63) as f64) * 2f64.powi(i32::from(exponent) - 16383);
    if !value.is_finite() || value <= 0.0 {
        return Err("AIFF 采样率不是有限正数".to_owned());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(value.round() as u32)
}

/// WAV 解码：与 MCP 渲染腿共用 `yeban_decode::decode_bytes`（symphonia）这**同一个入口**。
///
/// 此前本腿写临时文件走 `hound` 的 `read_plain_wav`：`hound` 对
/// `byteRate ≠ block_align × 采样率` 的 WAV 直接拒绝，而 symphonia 不校验 `byteRate`、
/// 解码成功 ⇒ 同一资产 CLI 跳过、MCP 出声。统一到宽容腿后，两腿共用同一解码与
/// 同一容忍口径（`DecodeOptions::default()`，与 MCP 的 `domain/render.rs` 逐字相同）。
///
/// 格式覆盖核对（改前 ⇒ 改后，⛔ 不得回退的面全部保持或扩大）：
/// - 旧腿（`read_plain_wav`）只收 Int16 / Int24 / Float32，其余位深一律
///   `UnsupportedDepth`；新腿经 symphonia 收 8 / 16 / 24 / 32-bit 整数与
///   32 / 64-bit 浮点 ⇒ **严格扩大**，旧腿能解的三种逐一仍能解。
/// - 归一化分母同为 `2^(bits-1)`（`#254` 已实测两侧对整数素材逐位相同）⇒
///   样本值不变；声道数与采样率原样保留，后续 `decode_checked` 的重采样衔接不变。
/// - 新腿多出的闸门与 MCP 腿**同款**（这正是"共用校验"的含义）：解码预算
///   （`PcmBudget`：声道 ≤ 64、采样率 ≤ 768 kHz，与本模块 AIFF 腿的既有上限相同）、
///   声明帧数与实解帧数对账、浮点非有限样本拒绝（旧腿 `is_in_range` 同样拒绝
///   NaN / ±∞ 的浮点样本）。
/// - 唯一保留的旧腿回退：**零帧 WAV**。`yeban-decode` 按设计拒绝零帧资产，
///   而本腿注入侧的既有判据钉住「0 帧素材必须能注入」⇒ 只对 `EmptyStream`
///   的 RIFF/WAVE 输入回退 `hound` 腿取空结果（见函数内注）。
fn decode_wav_bytes(bytes: &[u8]) -> Result<DecodedAsset, String> {
    let decoded = match yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default()) {
        Ok(decoded) => decoded,
        Err(yeban_decode::DecodeError::EmptyStream)
            if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" =>
        {
            // ⭐ 零帧 WAV 的既有口径（⛔ 不是第二套判定）：`yeban-decode` 按其设计
            // **拒绝**零帧资产（`EmptyStream`：「夜半不导入零长资产」），但本腿的
            // 注入侧判据（`audio_inject::tests::degenerate_lengths_stay_exact_and_do_not_panic`）
            // 钉住「0 帧素材必须能注入、帧数读数 = 0」。⇒ 只有这一类输入回退到
            // 旧 `hound` 腿取空结果；一切非空内容仍只走上面的 symphonia 入口，
            // `byteRate` 等头字段的容忍口径不因回退而改变（零帧文件没有样本，
            // 无所谓音高/帧数分歧）。
            return decode_wav_bytes_via_plain_reader(bytes);
        }
        Err(error) => return Err(format!("WAV 解码失败: {error}")),
    };
    Ok(DecodedAsset {
        samples: decoded.samples().to_vec(),
        source_channels: decoded.channels().max(1),
        sample_rate: decoded.sample_rate(),
        frames: decoded.frame_count(),
    })
}

/// 把资产字节写进唯一临时文件、用 `hound` 的 `read_plain_wav` 解码、随即删除。
///
/// ⛔ 只剩一个调用方：上面 `decode_wav_bytes` 对**零帧 WAV** 的回退
/// （`yeban-decode` 按设计拒绝零帧、本腿注入侧判据要求能注入）。非空内容
/// 一律走 symphonia，⛔ 不得把本函数重新变成主腿（那会把 `byteRate` 的
/// 两腿两口径带回来）。
fn decode_wav_bytes_via_plain_reader(bytes: &[u8]) -> Result<DecodedAsset, String> {
    use std::io::Write;

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut last_error = String::new();
    for _ in 0..8 {
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "yeban-audio-clip-{}-{serial}.wav",
            std::process::id()
        ));
        // ⭐ `create_new`（`O_EXCL`）⇒ 不跟随既有符号链接、不覆盖别人的文件：
        // 临时目录是共享的，普通 `write` 会跟着一个预先放好的符号链接写到别处去。
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _guard = TempFile(path.clone());
                file.write_all(bytes)
                    .map_err(|error| format!("写临时 WAV 失败: {error}"))?;
                drop(file);
                let (format, buffer) =
                    read_plain_wav(&path).map_err(|error| format!("读临时 WAV 失败: {error}"))?;
                let samples = normalize_samples(&buffer);
                let source_channels = format.channels.max(1);
                let frames =
                    u64::try_from(samples.len() / usize::from(source_channels)).unwrap_or(0);
                return Ok(DecodedAsset {
                    samples,
                    source_channels,
                    sample_rate: format.sample_rate,
                    frames,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = error.to_string();
                continue;
            }
            Err(error) => return Err(format!("创建临时 WAV 失败: {error}")),
        }
    }
    Err(format!("创建临时 WAV 失败（连续重名）: {last_error}"))
}

/// 临时文件的删除守卫（`Drop` 时删除，成功失败都不留垃圾）。
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 交织 PCM ⇒ 归一化 `f32`（**保留声道数**）。
///
/// ⛔ 只服务上面的零帧回退腿。归一化表与
/// [`yeban_render::wav::read_plain_wav_mono_f32`] 的文档**逐条相同**
/// （浮点直用；`Int16` / `Int24` 除以 `BitDepth::scale` ＝ `2^(bits-1)`；
/// `#254`：分母不得改回 `2^(n-1) - 1`）。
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
    use std::sync::atomic::{AtomicU64, Ordering};

    use yeban_render::dither::PcmBuffer;
    use yeban_render::rf64::PcmFormat;
    use yeban_render::wav::write_plain_wav;

    use super::*;

    /// 造一份**合成 AIFF**（16-bit / 2 声道 / 3 帧 / 48 kHz；⛔ 不含任何 demo 字节）。
    ///
    /// 结构：`FORM` + `AIFF` + `COMM`（channels / frames / bits / 80-bit rate）+ `SSND`。
    fn synthetic_aiff() -> Vec<u8> {
        let channels: u16 = 2;
        let frames: u32 = 3;
        let rate: u32 = 48_000;
        // 80-bit extended：48000 = 1.46484375 × 2^15 ⇒ 指数 16383+15，尾数 = 48000 << 48。
        let exponent = (16_383 + 15u16).to_be_bytes();
        let mantissa = (u64::from(rate) << 48).to_be_bytes();
        let mut comm = Vec::new();
        comm.extend_from_slice(&channels.to_be_bytes());
        comm.extend_from_slice(&frames.to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        comm.extend_from_slice(&exponent);
        comm.extend_from_slice(&mantissa);
        assert_eq!(comm.len(), 18);
        let samples: [i16; 6] = [0, 16_384, -16_384, 32_767, -32_768, 100];
        let mut ssnd = Vec::new();
        ssnd.extend_from_slice(&0u32.to_be_bytes()); // offset
        ssnd.extend_from_slice(&0u32.to_be_bytes()); // block size
        for sample in samples {
            ssnd.extend_from_slice(&sample.to_be_bytes());
        }
        let mut file = Vec::new();
        file.extend_from_slice(b"FORM");
        file.extend_from_slice(&0u32.to_be_bytes()); // 回填
        file.extend_from_slice(b"AIFF");
        file.extend_from_slice(b"COMM");
        file.extend_from_slice(&(comm.len() as u32).to_be_bytes());
        file.extend_from_slice(&comm);
        file.extend_from_slice(b"SSND");
        file.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
        file.extend_from_slice(&ssnd);
        let size = u32::try_from(file.len() - 8).expect("夹具长度");
        file[4..8].copy_from_slice(&size.to_be_bytes());
        file
    }

    /// 判据（`#152`）：AIFF/PCM 真的能解码，且事实来自字节本身。
    #[test]
    fn aiff_pcm_is_decoded_from_the_source_bytes() {
        let bytes = synthetic_aiff();
        let hash = AssetHash::of_bytes(&bytes);
        let decoded = decode_asset_bytes(&hash, &bytes).expect("合成 AIFF 必须能解码");
        assert_eq!(decoded.frames, 3);
        assert_eq!(decoded.source_channels, 2);
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.samples.len(), 6);
        assert!((decoded.samples[0] - 0.0).abs() < 1e-6);
        assert!((decoded.samples[1] - 0.5).abs() < 1e-3);
        assert!((decoded.samples[2] + 0.5).abs() < 1e-3);
        assert!((decoded.samples[3] - 0.999_969).abs() < 1e-3);
        assert!((decoded.samples[4] + 1.0).abs() < 1e-6);
        // 哈希键仍必须是**源字节**的 sha256（⛔ 解码不改写它）。
        assert_eq!(hash, AssetHash::of_bytes(&bytes));
    }

    /// 写一份**真 WAV** 字节（440 Hz / 16-bit / 单声道；写完即删临时文件）。
    fn wav_bytes(tag: &str, rate: u32, frames: usize) -> Vec<u8> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "yeban-141-audio-clip-{tag}-{}-{serial}.wav",
            std::process::id()
        ));
        let samples: Vec<i16> = (0..frames)
            .map(|index| {
                let phase = core::f64::consts::TAU * 440.0 * (index as f64) / f64::from(rate);
                (0.25 * 32_767.0 * phase.sin()).round() as i16
            })
            .collect();
        write_plain_wav(
            &path,
            &PcmFormat::integer(1, rate, 16),
            &PcmBuffer::Int16(samples),
        )
        .expect("写夹具 WAV");
        let bytes = std::fs::read(&path).expect("读夹具 WAV");
        std::fs::remove_file(&path).expect("删夹具 WAV");
        bytes
    }

    /// 判据（CLI/MCP WAV 判定统一）：`byteRate` 写错的 WAV 必须能解码，且与 MCP 腿
    /// （`yeban_decode::decode_bytes`）帧数、声道、采样率、样本**逐项一致**。
    ///
    /// 夹具：48 kHz / 16-bit / 单声道 ⇒ 正确 `byteRate` = 48000 × 2 = 96000；
    /// 这里把 `fmt ` 块的 `byteRate` 字段（RIFF 偏移 28）改写成 144000。
    /// 旧腿（`hound` 的 `read_plain_wav`）对这类文件直接拒绝（CLI 静默跳过），
    /// symphonia 不校验 `byteRate` ⇒ 解码成功。⛔ 不许改回两腿两口径。
    #[test]
    fn a_wav_with_a_wrong_byte_rate_decodes_like_the_mcp_leg() {
        let mut bytes = wav_bytes("byterate", 48_000, 4_800);
        // RIFF 头 12 字节 + `fmt ` 块头 8 字节 + audio_format(2) + channels(2)
        // + sample_rate(4) ⇒ byteRate 在偏移 28..32（小端）。
        assert_eq!(
            u32::from_le_bytes(bytes[28..32].try_into().expect("偏移 28 是 byteRate")),
            96_000,
            "夹具前提：原 byteRate 必须是 48000 × 2 = 96000"
        );
        bytes[28..32].copy_from_slice(&144_000u32.to_le_bytes());
        let hash = AssetHash::of_bytes(&bytes);
        let cli = decode_asset_bytes(&hash, &bytes).expect("byteRate 写错的 WAV 必须能解码");
        let mcp = yeban_decode::decode_bytes(&bytes, &yeban_decode::DecodeOptions::default())
            .expect("MCP 腿必须能解码同一份字节");
        assert_eq!(cli.frames, mcp.frame_count(), "帧数必须与 MCP 腿一致");
        assert_eq!(cli.frames, 4_800);
        assert_eq!(cli.source_channels, mcp.channels());
        assert_eq!(cli.sample_rate, mcp.sample_rate());
        assert_eq!(
            cli.samples.len(),
            mcp.samples().len(),
            "样本数必须与 MCP 腿一致"
        );
        let cli_bits: Vec<u32> = cli.samples.iter().map(|value| value.to_bits()).collect();
        let mcp_bits: Vec<u32> = mcp.samples().iter().map(|value| value.to_bits()).collect();
        assert_eq!(cli_bits, mcp_bits, "样本必须与 MCP 腿逐位相同");
        println!(
            "[cli-wav/byte-rate] byteRate=144000（真值 96000）⇒ frames={} channels={} rate={}",
            cli.frames, cli.source_channels, cli.sample_rate
        );
    }

    /// 判据 §4③（单元级）：48k 素材 + 48k 导出 ⇒ **逐位相同**（`f32::to_bits`），
    /// 即 `decode_checked` 在同率时不复制、不滤波、不改样本。
    #[test]
    fn same_rate_decode_is_bit_identical_to_the_plain_decoder() {
        let bytes = wav_bytes("same", 48_000, 4_800);
        let hash = AssetHash::of_bytes(&bytes);
        let plain = decode_asset_bytes(&hash, &bytes).expect("纯解码必须成功");
        let checked = decode_checked(&hash, &bytes, 48_000).expect("同率检查必须成功");
        assert_eq!(checked.sample_rate, 48_000, "同率 ⇒ 采样率原样");
        assert_eq!(checked.frames, plain.frames, "同率 ⇒ 帧数原样");
        assert_eq!(checked.samples.len(), plain.samples.len());
        let plain_bits: Vec<u32> = plain.samples.iter().map(|value| value.to_bits()).collect();
        let checked_bits: Vec<u32> = checked
            .samples
            .iter()
            .map(|value| value.to_bits())
            .collect();
        assert_eq!(
            checked_bits, plain_bits,
            "同率样本必须逐位相同（f32::to_bits）"
        );
        println!(
            "[#141/same-rate] frames={} samples={} f32-bits-equal=true",
            checked.frames,
            checked.samples.len()
        );
    }

    /// 判据 §4①②（单元级）：44.1k → 48k 的输出帧数被钉到
    /// `ceil(源帧 × 48000 / 44100)` ⇒ 时长不变；样本数确实变了 ⇒ ⛔ 不是"只改标签"。
    #[test]
    fn a_44k1_decode_is_resampled_and_the_frame_count_is_pinned() {
        let frames = 4_410usize;
        let bytes = wav_bytes("up", 44_100, frames);
        let hash = AssetHash::of_bytes(&bytes);
        let checked = decode_checked(&hash, &bytes, 48_000).expect("44.1k ⇒ 48k 必须成功");
        let expected = (frames as u128 * 48_000).div_ceil(44_100);
        assert_eq!(checked.sample_rate, 48_000, "换算后采样率 = 导出率");
        assert_eq!(
            u128::from(checked.frames),
            expected,
            "帧数必须按时长口径 ceil 钉死"
        );
        assert_eq!(
            checked.samples.len(),
            usize::try_from(expected).expect("帧数放得进 usize")
        );
        assert_ne!(
            checked.samples.len(),
            frames,
            "44.1k→48k 必须真的多出样本（⛔ 只改采样率标签）"
        );
        println!(
            "[#141/44k1] frames {frames} → {}（{:.3} s 不变）；samples {frames} → {}",
            checked.frames,
            checked.frames as f64 / 48_000.0,
            checked.samples.len()
        );
    }

    /// 判据 §4④（单元级）：重采样失败必须是**逐字可读的 Err**（调用方据此记跳过），
    /// ⛔ 不是静默静音。
    #[test]
    fn a_resample_failure_returns_a_loud_reason() {
        let bytes = wav_bytes("fail", 44_100, 441);
        let hash = AssetHash::of_bytes(&bytes);
        let reason = decode_checked(&hash, &bytes, 0).expect_err("0 Hz 目标率必须失败");
        assert!(
            reason.contains("重采样失败"),
            "失败原因必须明说重采样失败: {reason}"
        );
        assert!(
            reason.contains("已**跳过**"),
            "失败原因必须明说会跳过（⛔ 不静默）: {reason}"
        );
        println!("[#141/resample-failure] reason={reason}");
    }

    /// [ADR-0067] warped 覆盖：无覆盖时渲染原素材；有覆盖时逐位渲染
    /// warped PCM（同一份 warped 字节在 app 与 MCP 两侧必须读出同一结果，
    /// 见 MCP 侧同名判据）。
    #[test]
    fn warped_override_renders_warped_samples_bit_for_bit() {
        let original = DecodedAsset {
            samples: vec![0.1, 0.2, 0.3, 0.4],
            source_channels: 1,
            sample_rate: 48_000,
            frames: 4,
        };
        let warped = DecodedAsset {
            samples: vec![0.9, 0.8, 0.7, 0.6],
            source_channels: 1,
            sample_rate: 48_000,
            frames: 4,
        };
        let span = ClipSpan {
            start: 0,
            end: 4,
            source_offset: 0,
            gain_l: 1.0,
            gain_r: 1.0,
            fade_window: None,
        };
        let context = BlockContext {
            block_index: 0,
            first_frame: 0,
            frames: 4,
            channels: 1,
            sample_rate: 48_000,
            seed: 0,
        };
        let mut plain = AudioClipSource {
            asset: Arc::new(original),
            warped: None,
            layout: ChannelLayout::MonoToAll,
            spans: vec![span.clone()],
        };
        let mut out = vec![0.0_f32; 4];
        plain
            .render_block(context, &mut out)
            .expect("原素材必须能渲染");
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);

        let mut covered = AudioClipSource {
            asset: plain.asset.clone(),
            warped: None,
            layout: ChannelLayout::MonoToAll,
            spans: vec![span.clone()],
        }
        .with_warped(Arc::new(warped));
        let mut out = vec![0.0_f32; 4];
        covered
            .render_block(context, &mut out)
            .expect("覆盖必须能渲染");
        assert_eq!(
            out,
            vec![0.9, 0.8, 0.7, 0.6],
            "有覆盖时必须逐位渲染 warped PCM，而不是原素材"
        );
    }

    /// ⭐ 判据（第五份报告 B-1，app 侧补齐）：片段源的定位。
    ///
    /// 量什么：常量 `0.5` 的双声道素材、一个 `[24_000, 72_000)` 的摆放。
    /// `seek_to(48_000)` 必须成功，且其后的区间渲染与全程渲染的切片
    /// **逐样本相同**（单位：线性幅度）—— 含跨起点片段在区间内的那
    /// 一部分（片段是录音材料：起点是切口、不是触发点，与音符的冷
    /// 启动丢弃**相反**，这条判据同时钉住这个区别）。
    #[test]
    fn seek_to_is_ok_and_a_cross_start_clip_matches_the_full_slice() {
        fn source() -> AudioClipSource {
            AudioClipSource {
                asset: Arc::new(DecodedAsset {
                    samples: vec![0.5; 96_000 * 2],
                    source_channels: 2,
                    sample_rate: 48_000,
                    frames: 96_000,
                }),
                warped: None,
                layout: ChannelLayout::Identity,
                spans: vec![ClipSpan {
                    start: 24_000,
                    end: 72_000,
                    source_offset: 0,
                    gain_l: 1.0,
                    gain_r: 1.0,
                    fade_window: None,
                }],
            }
        }
        fn render(source: &mut AudioClipSource, start: u64, frames: u64) -> Vec<f32> {
            let mut out = vec![0.0_f32; frames as usize * 2];
            let mut done = 0u64;
            let mut index = 0u64;
            while done < frames {
                let n = 8192u64.min(frames - done);
                let context = BlockContext {
                    block_index: index,
                    first_frame: start + done,
                    frames: n as usize,
                    channels: 2,
                    sample_rate: 48_000,
                    seed: 0,
                };
                let from = done as usize * 2;
                let to = (done + n) as usize * 2;
                source
                    .render_block(context, &mut out[from..to])
                    .expect("片段渲染必须成功");
                done += n;
                index += 1;
            }
            out
        }
        let full = render(&mut source(), 0, 96_000);
        let mut ranged = source();
        ranged.seek_to(48_000).expect("片段源定位必须恒成功");
        let actual = render(&mut ranged, 48_000, 48_000);
        assert_eq!(
            actual,
            full[48_000 * 2..],
            "片段区间渲染必须与全程切片逐样本相同"
        );
        assert!(
            actual.contains(&0.5),
            "跨起点片段必须在区间内照常出声（牙齿：与音符冷启动的区别）"
        );
    }

    /// T-FIX-637：多 take / comping 的**离线**投影。
    ///
    /// 读数：取某帧在 `TrackClips` 里的最终样本值（素材常量 × span 增益）。
    /// 两条 take 的素材分别是 0.5 与 0.25 ⇒ 哪条在响可以直接读出来。
    #[test]
    fn take_groups_project_into_offline_spans() {
        use std::str::FromStr;

        use yeban_model::{
            ClipContent, ClipPlacement, ClipPoolEntry, CompRegion, EntityId, LoopConfig, Op,
            TakeGroup, TrackKind, TrackV3, YebanProjectV1,
        };

        fn id(index: u128) -> EntityId {
            EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("fixture ulid")
        }

        fn const_wav(value: f32, frames: usize, tag: &str) -> Vec<u8> {
            let path = std::env::temp_dir().join(format!(
                "yeban-637-{tag}-{}-{}.wav",
                std::process::id(),
                frames
            ));
            let samples: Vec<i16> = vec![(value * 32_767.0).round() as i16; frames];
            write_plain_wav(
                &path,
                &PcmFormat::integer(1, 48_000, 16),
                &PcmBuffer::Int16(samples),
            )
            .expect("写夹具 WAV");
            let bytes = std::fs::read(&path).expect("读夹具 WAV");
            let _ = std::fs::remove_file(&path);
            bytes
        }

        fn sample_at(clips: &TrackClips, frame: i64) -> Option<f32> {
            for source in &clips.sources {
                for span in &source.spans {
                    if frame >= span.start && frame < span.end {
                        let asset_frame = (frame - span.start + span.source_offset).max(0);
                        let index = usize::try_from(asset_frame).ok()?;
                        if index >= source.asset.samples.len() {
                            continue;
                        }
                        return Some(source.asset.samples[index] * span.gain_l);
                    }
                }
            }
            None
        }

        let master = id(1);
        let track = id(2);
        let take_a = id(10);
        let take_b = id(11);
        let placement = id(50);

        let bytes_a = const_wav(0.5, 96_000, "a");
        let bytes_b = const_wav(0.25, 96_000, "b");
        let asset_a = AssetHash::of_bytes(&bytes_a);
        let asset_b = AssetHash::of_bytes(&bytes_b);
        let assets = vec![(asset_a.clone(), bytes_a), (asset_b.clone(), bytes_b)];

        let mut project = YebanProjectV1 {
            master_bus_track_id: master,
            ..YebanProjectV1::default()
        };
        assert_eq!(project.audio_config.sample_rate.hz(), 48_000);
        assert!((project.bpm - 120.0).abs() < f64::EPSILON, "夹具 bpm 120");
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        project.tracks.insert(
            track,
            TrackV3 {
                id: track,
                name: "Vox".to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
        );
        for (clip_id, name, asset) in [
            (take_a, "Take 1", asset_a.clone()),
            (take_b, "Take 2", asset_b.clone()),
        ] {
            project.clip_pool.insert(
                clip_id,
                ClipPoolEntry {
                    id: clip_id,
                    name: name.to_owned(),
                    content: ClipContent::Audio {
                        asset,
                        gain_db: 0.0,
                        stretch_ratio: 1.0,
                        pitch_shift_cents: 0.0,
                    },
                },
            );
        }
        Op::AddClipPlacement {
            track_id: track,
            placement: ClipPlacement {
                id: placement,
                clip_id: take_a,
                start_tick: 0,
                duration_ticks: 3_840,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        }
        .apply(&mut project)
        .expect("fixture placement");
        for node in [master, track] {
            Op::AddRoutingNode { node }
                .apply(&mut project)
                .expect("routing node");
        }

        let resolve = |project: &YebanProjectV1| {
            let mut cache = BTreeMap::new();
            resolve_track_clips(
                project,
                track,
                48_000,
                2,
                &assets,
                &mut cache,
                &mut Vec::new(),
                false,
                false,
            )
        };

        Op::SetClipTakes {
            track_id: track,
            placement_id: placement,
            old_clip_id: take_a,
            new_clip_id: take_a,
            old_group: None,
            new_group: Some(TakeGroup {
                id: placement,
                takes: vec![take_a, take_b],
                active_take: 0,
                comp_regions: Vec::new(),
            }),
        }
        .apply(&mut project)
        .expect("create take group");
        let clips = resolve(&project);
        let active_a = sample_at(&clips, 12_000).expect("take A 必须出声");
        assert!((active_a - 0.5).abs() < 1e-3, "激活 take A：{active_a}");

        Op::SetClipTakes {
            track_id: track,
            placement_id: placement,
            old_clip_id: take_a,
            new_clip_id: take_b,
            old_group: project.take_groups.get(&placement).cloned(),
            new_group: Some(TakeGroup {
                id: placement,
                takes: vec![take_a, take_b],
                active_take: 1,
                comp_regions: Vec::new(),
            }),
        }
        .apply(&mut project)
        .expect("switch active take");
        let clips = resolve(&project);
        let active_b = sample_at(&clips, 12_000).expect("take B 必须出声");
        assert!((active_b - 0.25).abs() < 1e-3, "切到 take B：{active_b}");

        // comp：tick 960..1920 = 帧 24000..48000 改播 take B；其余仍是激活 take B
        // （激活已是 B）⇒ 换回 A 更能证明"区间外播激活 take"。
        Op::SetClipTakes {
            track_id: track,
            placement_id: placement,
            old_clip_id: take_b,
            new_clip_id: take_a,
            old_group: project.take_groups.get(&placement).cloned(),
            new_group: Some(TakeGroup {
                id: placement,
                takes: vec![take_a, take_b],
                active_take: 0,
                comp_regions: vec![CompRegion {
                    start_tick: 960,
                    end_tick: 1_920,
                    take: 1,
                }],
            }),
        }
        .apply(&mut project)
        .expect("set comp regions");
        let clips = resolve(&project);
        assert_eq!(clips.span_count, 3, "comp 把一条摆放切成三段 span");
        let before = sample_at(&clips, 0).expect("区间前");
        let inside = sample_at(&clips, 24_000).expect("区间内");
        let after = sample_at(&clips, 48_000).expect("区间后");
        assert!((before - 0.5).abs() < 1e-3, "区间前 take A：{before}");
        assert!((inside - 0.25).abs() < 1e-3, "区间内 take B：{inside}");
        assert!((after - 0.5).abs() < 1e-3, "区间后回 take A：{after}");
        assert!(sample_at(&clips, 96_000).is_none(), "摆放之后没有 span");
    }

    /// ISS-MX4FDIJ3-D9DE67：空 tempo_map 的 tick→帧换算必须与 `#339` 之前
    /// **逐位相同**（`tick_to_sample(tick, samples_per_tick(bpm, rate))`），
    /// 这是无变速工程导出逐字节不变的兼容性承诺。
    #[test]
    fn tempo_constant_tick_frame_matches_legacy_bit_for_bit() {
        let bpm = 120.0;
        let rate = 48_000;
        let tempo = TempoMap::constant(bpm);
        // 逐个 tick 比对（含 0、小值、canonical 960 网格、大值）。
        for tick in [
            0u64, 1, 7, 239, 240, 480, 960, 1920, 4800, 96_000, 1_000_000,
        ] {
            let legacy =
                i64::try_from(tick_to_sample(tick, samples_per_tick(bpm, rate)).unwrap_or(0))
                    .unwrap_or(i64::MAX);
            assert_eq!(
                tick_frame(tick, &tempo, rate),
                legacy,
                "空表逐位不变：tick={tick}"
            );
        }
        // 非法/病态 tempo 不能让空表行为漂移（工程 validate 已挡非法 bpm，
        // 这里钉住换算函数的兜底口径不因改造而改变）。
        let odd = TempoMap::constant(93.7);
        for tick in [0u64, 333, 1440, 7777] {
            let legacy =
                i64::try_from(tick_to_sample(tick, samples_per_tick(93.7, rate)).unwrap_or(0))
                    .unwrap_or(i64::MAX);
            assert_eq!(
                tick_frame(tick, &odd, rate),
                legacy,
                "非整 bpm 空表 tick={tick}"
            );
        }
    }

    /// ISS-MX4FDIJ3-D9DE67：非空 tempo_map 的 tick→帧必须与引擎
    /// `TickTimebase::sample_at` **同源**（都走 `TempoMap::frames_at_tick`），
    /// 且片段 span / fade 帧数都吃到变速——不再静默忽略 tempo_map。
    #[test]
    fn tempo_mapped_tick_frame_and_span_follow_engine_timebase() {
        let rate = 48_000;
        let mut points = BTreeMap::new();
        points.insert(480u64, 60.0f64); // tick 480 起速度减半 ⇒ 每 tick 帧数翻倍
        let tempo = TempoMap::new(120.0, points);

        // ① 绝对帧：每个 tick 都等于引擎投影用的 frames_at_tick。
        for tick in [0u64, 1, 479, 480, 481, 960, 1920, 2400] {
            let engine = tempo
                .frames_at_tick(tick, yeban_model::PPQ, rate)
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX))
                .unwrap_or(0);
            assert_eq!(
                tick_frame(tick, &tempo, rate),
                engine,
                "非空表与引擎 TickTimebase 同源：tick={tick}"
            );
        }

        // ② 变速点之后帧位置真的后移（口径生效，而不是仍按单一 bpm）。
        let flat = TempoMap::constant(120.0);
        let at_1920_flat = tick_frame(1920, &flat, rate);
        let at_1920_mapped = tick_frame(1920, &tempo, rate);
        assert!(
            at_1920_mapped > at_1920_flat,
            "加变速后 tick 1920 的帧位置必须后移：flat={at_1920_flat} mapped={at_1920_mapped}"
        );

        // ③ 片段 span 吃到变速：duration 1920 tick 的结束帧随变速点后移。
        let (fs, fe) = clip_frame_span(0, 1920, &flat, rate);
        let (ms, me) = clip_frame_span(0, 1920, &tempo, rate);
        assert_eq!(fs, ms, "start_tick=0 时起点不变");
        assert!(me > fe, "变速后片段结束帧必须后移：flat={fe} mapped={me}");
    }
}
