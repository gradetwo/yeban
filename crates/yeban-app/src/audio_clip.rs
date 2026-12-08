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
use yeban_render::render::db_to_linear;
#[cfg(test)]
use yeban_render::render::{AudioSource, BlockContext};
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

use yeban_render::clip_source::{ChannelLayout, ClipPcm, ClipSpan, channel_layout};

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
    let track = some_or_return!(project.tracks.get(&track_id), empty);
    // tempo-aware 时间基（issue ISS-MX4FDIJ3-D9DE67）：空表逐位不变，
    // 非空与引擎 TickTimebase 同源；投影一次供 span/fade/循环/comp 四处复用。
    let tempo = project.tempo();
    // solo 语义与 MCP 的 `build_source` 同式（只作用于源轨）。
    let any_solo = project.any_solo_excluding_master();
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
