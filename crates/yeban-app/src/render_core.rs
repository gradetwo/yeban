//! 渲染核心（**新增项的独立小模块**）：把工程渲染成交错 `f32` 样本。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use yeban_model::{AssetHash, EntityId, RoutingKind, YebanProjectV1};
use yeban_render::automation::{
    TrackGainAutomation, TrackPanAutomation, compressing_nodes_with_lanes,
    device_param_automations, forced_insert_instances, lane_key_layouts, pan_automations,
    send_gain_automations,
};
use yeban_render::inserts::project_inserts_with_forced_instances;
use yeban_render::render::{
    AudioSource, BlockContext, InputStage, LaneKeyRoute, OutputStage, RenderError, RenderOptions,
    RenderOutput, RenderPlan, SidechainSkip, SilentSource, db_to_linear, project_phase_align,
    track_latencies,
};

use yeban_engine::mixer::{BusLimiter, LOOKAHEAD_SAMPLES, PanLaw, pan_gains};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_engine::synth::SynthEngine;

use crate::audio_clip;
use crate::export_wav::{
    NoteToneSource, WavExportError, WavExportOptions, track_notes_in_frames_checked,
};
use yeban_render::engine_source::{EngineTrackSource, LaneSplitSource};
use yeban_render::plugin_effect::PluginEffectSource;
use yeban_render::plugin_hosting::{self, PLUGIN_MAX_BLOCK};
use yeban_render::plugin_source::PluginTrackSource;

/// 侧链跳过诊断的**唯一**打印点（ADR 4148）：每次编译打印一遍，⛔ 不逐块刷屏。
fn report_sidechain_skips(skips: &[SidechainSkip]) {
    if skips.is_empty() {
        return;
    }
    eprintln!(
        "[yeban-app] 侧链跳过: {} 条侧链边没有生效（不改渲染结果，逐条原因如下）",
        skips.len()
    );
    for skip in skips {
        eprintln!("[yeban-app]   {}", skip.report_line());
    }
}

/// 一条轨的复合源：**先 MIDI 基座、后音频片段**（顺序与 MCP 的 `TrackSource` 相同，
struct TrackSource {
    /// 既有音源（引擎乐器 / SFZ / 最小音源）。
    base: Box<dyn AudioSource>,
    /// 音频片段源（按资产哈希升序，每个素材一个）。
    clips: Vec<audio_clip::AudioClipSource>,
}

impl AudioSource for TrackSource {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：定位转发给基座与每个片段源。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.base.seek_to(frame)?;
        for clip in &mut self.clips {
            clip.seek_to(frame)?;
        }
        Ok(())
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由属于基座
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.base.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        self.base.render_block(context, out)?;
        for clip in &mut self.clips {
            clip.render_block(context, out)?;
        }
        Ok(())
    }
}

/// ⭐ 本条任务的**音量自动化门**：在源输出之后乘 R55 比率（含 MIDI 基座与音频片段）。
struct AutomationGain {
    /// 既有音源（引擎乐器 / SFZ / 最小音源 ＋ 音频片段）。
    inner: Box<dyn AudioSource>,
    /// 本轨的 `TrackVolume` 自动化（构造期已排除恒等快路径）。
    automation: TrackGainAutomation,
}

impl AudioSource for AutomationGain {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：定位转发给内层源。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：自动化门只乘输出，
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        self.inner.render_block(context, out)?;
        self.automation.apply_ratio_block(
            out,
            context.first_frame,
            context.frames,
            context.channels,
        );
        Ok(())
    }
}

/// ⭐ 任务单 `#257`：**声相自动化门** —— 在源输出之后乘自动化位置对应的绝对左右增益。
struct AutomationPan {
    /// 既有音源（引擎乐器 / SFZ / 最小音源 ＋ 音频片段）。
    inner: Box<dyn AudioSource>,
    /// 本轨的 `TrackPan` 自动化（构造期已排除恒等快路径）。
    automation: TrackPanAutomation,
    /// 工程的声相衰减律（与静态路径同一个 `PanLaw::from_model`）。
    law: PanLaw,
}

impl AudioSource for AutomationPan {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：定位转发给内层源（与
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：声相门只乘输出，
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        self.inner.render_block(context, out)?;
        let law = self.law;
        self.automation.apply_pan_block(
            out,
            context.first_frame,
            context.frames,
            context.channels,
            |pan| pan_gains(pan, law),
        );
        Ok(())
    }
}

/// ⭐ 任务单 `#226`：**逐源峰值探针**（只读）。
struct CancelSource {
    inner: Box<dyn AudioSource>,
    cancel: Arc<AtomicBool>,
}

impl AudioSource for CancelSource {
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(RenderError::Cancelled);
        }
        self.inner.render_block(context, out)
    }
}

use yeban_render::clip_source::PeakTap;

/// 一条轨的**引擎层轨增益门**（可闻门 ＝ 静音/独奏 SIP 路由穿透 × 推子）——⭐ **与实时引擎同源**。
fn track_gain_of(
    project: &YebanProjectV1,
    track_id: EntityId,
    audible_map: &BTreeMap<EntityId, bool>,
) -> f32 {
    project.tracks.get(&track_id).map_or(0.0, |track| {
        if audible_map.get(&track_id).copied().unwrap_or(!track.mute) {
            yeban_engine::synth::track_gain(track.volume_db)
        } else {
            0.0
        }
    })
}

/// ⭐ `#296`：同一条轨在**源侧**只乘"可闻门"（SIP 路由可闻性）、不乘推子。
fn track_gain_of_without_fader(
    project: &YebanProjectV1,
    track_id: EntityId,
    audible_map: &BTreeMap<EntityId, bool>,
) -> f32 {
    project.tracks.get(&track_id).map_or(0.0, |track| {
        if audible_map.get(&track_id).copied().unwrap_or(!track.mute) {
            1.0
        } else {
            0.0
        }
    })
}

/// 一条轨的**声相增益** `(左, 右)` —— ⭐ `#251`：MIDI 路径与音频片段路径的**同一个**入口。
fn track_pan_of(
    project: &YebanProjectV1,
    track_id: EntityId,
    static_pan_suppressed: bool,
) -> (f32, f32) {
    if static_pan_suppressed {
        return (1.0, 1.0);
    }
    project.tracks.get(&track_id).map_or((1.0, 1.0), |track| {
        crate::audio_clip::track_pan_gains(project, track)
    })
}

/// 一次离线渲染的**全部读数**（含音频片段的渲染 / 跳过计数）。
#[derive(Clone, Debug, PartialEq)]
pub struct RenderProjectOutput {
    /// 交错 `f32` 样本。
    pub samples: Vec<f32>,
    /// 帧数。
    pub frames: u64,
    /// 音源文案（含音频片段计数）。
    pub source_label: String,
    /// 渲染输出的位级摘要（十六进制）。
    pub digest: String,
    /// 真的进了母带的音频摆放**个数**（不是素材个数、⛔ 也不是 span 数）。
    pub audio_clips_rendered: u64,
    /// ⭐ `#249`：循环展开后实际搬进母带的 **span 数**（与上面的摆放数分开报）。
    pub audio_clip_spans: u64,
    /// 被**如实跳过**的音频片段原因（例如声道无法映射、坏 WAV、重采样失败）。
    pub audio_clips_skipped: Vec<String>,
    /// ⭐ 控制侧 SFZ 解码读数（任务单 `#79`；键 = 轨）。
    pub sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)>,
    /// ⭐ T-FIX-2003195：`--sfz` 旁路里**回退成 440 Hz 正弦**的条目
    pub sfz_fallback_sine: Vec<(String, String)>,
    /// ⭐ 任务单 `#302`：母线限制器**累计压过的帧数**（立体声联动按帧计；
    pub limiter_reductions: u64,
    /// ⭐ 任务单 `#226`：**逐源峰值**（键 = 源节点 = 轨，值 = 该源输出的 `max |sample|`），
    pub source_peaks: Vec<(EntityId, f32)>,
    /// ⭐ **未入路由图音轨**点名（与 MCP `render_master` 的 `unroutedTracks`
    pub unrouted_tracks: Vec<(EntityId, String)>,
    /// ⭐ T-FIX-338：本次渲染里**真的执行了**的插件（`"轨名: 设备名 [乐器|效果器]"`，
    pub plugins_executed: Vec<String>,
    /// ⭐ T-FIX-338／T-FIX-2005373：本次渲染里**没有执行**的外置设备（同形 ＋
    pub plugins_not_executed: Vec<String>,
    /// ⭐ T-FIX-1144：同轨 sampler 与乐器器件并存时的发声源说明（逐轨一句）。
    pub source_coexistence_notes: Vec<String>,
    /// ⭐ T-FIX-721：本次渲染**没有任何可渲染内容**（可渲染轨上既没有 clip，也没有
    pub render_empty: bool,
}

/// 把工程渲染成交错 `f32`：`(样本, 帧数, 音源文案, digest 十六进制)`。
pub fn render_project_f32(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
) -> Result<(Vec<f32>, u64, String, String), WavExportError> {
    let output = render_project_f32_with_assets(project, options, sfz, &[])?;
    Ok((
        output.samples,
        output.frames,
        output.source_label,
        output.digest,
    ))
}

/// 与 [`render_project_f32`] 相同，但**带上归档资产池** ⇒ `ClipContent::Audio` 真的发声。
pub fn render_project_f32_with_assets(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, Vec<u8>)],
) -> Result<RenderProjectOutput, WavExportError> {
    render_project_f32_with_assets_under(project, options, sfz, assets, None)
}

/// 与 [`render_project_f32_with_assets`] 相同，但**知道工程文件所在目录**
#[must_use]
pub fn source_coexistence_notes(project: &yeban_model::YebanProjectV1) -> Vec<String> {
    use yeban_model::DeviceKind;

    let mut notes = Vec::new();
    for track in project.tracks.values() {
        if track.sampler.is_none() {
            continue;
        }
        let instruments: Vec<&str> = track
            .devices
            .iter()
            .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalInstrument)
            .map(|device| device.name.as_str())
            .collect();
        if instruments.is_empty() {
            continue;
        }
        let drum = yeban_engine::drums::DrumsParams::from_devices(&track.devices).is_some();
        let (actual, ignored) = if drum {
            ("鼓机乐器器件", "SFZ 采样器")
        } else {
            ("SFZ 采样器", "复音乐器器件")
        };
        notes.push(format!(
            "音轨「{}」同时挂了 SFZ 采样器与乐器器件（{}）：实际发声源={actual}，{ignored}被忽略（引擎裁决 鼓机＞SFZ＞复音）；要改听被忽略的一方请旁路另一方。",
            track.name,
            instruments.join(" / ")
        ));
    }
    notes
}

/// 把工程离线渲染成交错 `f32`（带资产表与可选 SFZ 旁路），返回逐项读数。
pub fn render_project_f32_with_assets_under(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
) -> Result<RenderProjectOutput, WavExportError> {
    render_project_f32_with_plans_under(
        project,
        options,
        sfz,
        assets,
        BTreeMap::new(),
        project_dir,
        0,
    )
}

/// 与 [`render_project_f32_with_assets_under`] 相同，但带一个**取消令牌**：
pub(crate) fn render_project_f32_with_assets_under_cancellable(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, Vec<u8>)],
    project_dir: Option<&Path>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<RenderProjectOutput, WavExportError> {
    render_project_f32_with_plans_under_impl(
        project,
        options,
        sfz,
        assets,
        BTreeMap::new(),
        project_dir,
        0,
        cancel,
        None,
        false,
    )
}

/// 路由图里**有音频入边**的非主轨节点（总线推子的落点集合）。
fn audio_bus_nodes(project: &YebanProjectV1) -> BTreeSet<EntityId> {
    project
        .routing_graph
        .edges
        .values()
        .filter(|edge| edge.kind != RoutingKind::Sidechain)
        .map(|edge| edge.destination_node)
        .filter(|node| *node != project.master_bus_track_id && project.tracks.contains_key(node))
        .collect()
}

/// 用引擎音源离线渲染成交错 `f32`，可**注入已摊平的 SFZ 表**，并**知道工程文件所在目录**
pub fn render_project_f32_with_plans_under(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, Vec<u8>)],
    plans: BTreeMap<EntityId, yeban_engine::sfz_instrument::SfzPlan>,
    project_dir: Option<&Path>,
    start_frame: u64,
) -> Result<RenderProjectOutput, WavExportError> {
    render_project_f32_with_plans_under_impl(
        project,
        options,
        sfz,
        assets,
        plans,
        project_dir,
        start_frame,
        None,
        None,
        false,
    )
}

/// 与 [`render_project_f32_with_plans_under`] 相同，但额外接受取消令牌。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_project_f32_with_plans_under_cancellable<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, B)],
    plans: BTreeMap<EntityId, yeban_engine::sfz_instrument::SfzPlan>,
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<RenderProjectOutput, WavExportError> {
    render_project_f32_with_plans_under_impl(
        project,
        options,
        sfz,
        assets,
        plans,
        project_dir,
        start_frame,
        cancel,
        progress,
        false,
    )
}

/// Batch 16 #19：当 `auto_limiter_if_hot` 开启且请求未显式开限制器时，单通多渲染
/// `LOOKAHEAD_SAMPLES`（33 帧），由调用方就地预检并在过热时直接跑母线限制器，省去整曲二次渲染。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_project_f32_for_auto_limiter_check<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, B)],
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<RenderProjectOutput, WavExportError> {
    render_project_f32_with_plans_under_impl(
        project,
        options,
        sfz,
        assets,
        BTreeMap::new(),
        project_dir,
        start_frame,
        cancel,
        progress,
        true,
    )
}

/// 判断导出区间是否早于工程可闻末端（需要尾帧 5 ms 淡出）；零分配 O(片段数)。
#[must_use]
pub(crate) fn should_apply_tail_fade(
    project: &YebanProjectV1,
    start_frame: u64,
    requested_frames: u64,
    sample_rate: u32,
) -> bool {
    let end_tick = crate::bridge::project_audible_end_tick(project);
    if end_tick == 0 {
        return false;
    }
    let Some(frames) = project
        .tempo()
        .frames_at_tick(end_tick, yeban_model::PPQ, sample_rate)
    else {
        return false;
    };
    let max_clip_offset = project
        .tracks
        .iter()
        .filter(|(id, _)| **id != project.master_bus_track_id && project.track_is_audible(**id))
        .flat_map(|(_, track)| track.clips.values())
        .filter(|placement| project.placement_is_audible(placement))
        .map(|placement| placement.offset_samples.unwrap_or(0))
        .max()
        .unwrap_or(0)
        .max(0);
    let natural = frames.saturating_add(u64::try_from(max_clip_offset).unwrap_or(0));
    natural > 0 && start_frame.saturating_add(requested_frames) < natural
}

/// 在交错样本上原位施加母线限制器并补偿 `LOOKAHEAD_SAMPLES` 帧前瞻延迟（单/双声道逐位一致）。
pub(crate) fn apply_bus_limiter_in_place(
    samples: &mut Vec<f32>,
    channels: usize,
    requested_frames: u64,
) -> Result<u64, WavExportError> {
    apply_bus_limiter_in_place_cancellable(samples, channels, requested_frames, None)
}

/// Cancellable variant of [`apply_bus_limiter_in_place`] checking `cancel` every 4096 frames.
pub(crate) fn apply_bus_limiter_in_place_cancellable(
    samples: &mut Vec<f32>,
    channels: usize,
    requested_frames: u64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<u64, WavExportError> {
    let channels = channels.max(1);
    if channels > 2 {
        return Err(WavExportError::Render(format!(
            "母线限制器只支持单声道或立体声导出（请求的 channels = {channels}）"
        )));
    }
    let requested = usize::try_from(requested_frames).unwrap_or(0);
    let extra = LOOKAHEAD_SAMPLES;
    let total = samples.len() / channels;
    if total < requested + extra {
        return Err(WavExportError::Render(format!(
            "限制器补偿需要 {requested} + {extra} 帧，计划只给出 {total} 帧"
        )));
    }
    let mut limiter = BusLimiter::new();
    if channels == 1 {
        let mut offset = 0usize;
        while offset < total {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(WavExportError::Cancelled);
            }
            let end = (offset + 4096).min(total);
            limiter.process_mono(&mut samples[offset..end]);
            offset = end;
        }
        samples.copy_within(extra..extra + requested, 0);
        samples.truncate(requested);
    } else {
        // 原位 128 帧栈缓冲分块限幅，省去 3 份整曲 `Vec<f32>` 分配与拷贝（逐位等价）。
        let mut left_chunk = [0.0f32; 128];
        let mut right_chunk = [0.0f32; 128];
        let (pairs, _) = samples.as_chunks_mut::<2>();
        let mut offset = 0usize;
        while offset < total {
            if (offset & 4095) == 0
                && cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
            {
                return Err(WavExportError::Cancelled);
            }
            let frames = (total - offset).min(128);
            for (i, pair) in pairs[offset..offset + frames].iter().enumerate() {
                left_chunk[i] = pair[0];
                right_chunk[i] = pair[1];
            }
            limiter.process_stereo(&mut left_chunk[..frames], &mut right_chunk[..frames]);
            for (i, pair) in pairs[offset..offset + frames].iter_mut().enumerate() {
                pair[0] = left_chunk[i];
                pair[1] = right_chunk[i];
            }
            offset += frames;
        }
        let start_sample = extra * 2;
        let keep_samples = requested * 2;
        samples.copy_within(start_sample..start_sample + keep_samples, 0);
        samples.truncate(keep_samples);
    }
    Ok(limiter.reduction_count())
}

/// 工程里是否有会走进程外隔离的外部插件（乐器或效果器绑定）。
fn project_has_isolated_plugins(project: &YebanProjectV1) -> bool {
    project.tracks.values().any(|track| {
        plugin_hosting::hosted_instrument_index(track).is_some()
            || !plugin_hosting::hosted_effect_indices(track).is_empty()
    })
}

#[allow(clippy::too_many_arguments)]
fn render_project_f32_with_plans_under_impl<B: AsRef<[u8]>>(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, B)],
    plans: BTreeMap<EntityId, yeban_engine::sfz_instrument::SfzPlan>,
    project_dir: Option<&Path>,
    start_frame: u64,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    reserve_auto_limiter_lookahead: bool,
) -> Result<RenderProjectOutput, WavExportError> {
    let sfz_roots = match project_dir {
        Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
        None => crate::sfz_load::SfzRoots::none(),
    };
    if options.frames == 0 {
        return Err(WavExportError::Empty("请求的帧数为 0".to_owned()));
    }
    crate::export_wav::ensure_export_frames(options.frames)?;
    if options.channels > 2 {
        return Err(WavExportError::Render(format!(
            "声道数是 {}；本应用只支持单声道或立体声导出，额外声道没有信号映射",
            options.channels
        )));
    }
    if project_has_isolated_plugins(project)
        && let Err(error) = yeban_plugin_host::isolated::isolation_preflight()
    {
        return Err(WavExportError::Plugin(format!(
            "插件装载失败（进程外隔离，未回退进程内）: {error}"
        )));
    }
    let bus_nodes = audio_bus_nodes(project);
    let mut sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)> = Vec::new();
    let snapshot = if options.use_engine_source && sfz.is_none() {
        let bus_needs_clone = bus_nodes.iter().any(|node| {
            project.tracks.get(node).is_some_and(|track| {
                track.volume_db != 0.0 && (!track.clips.is_empty() || !track.macros.is_empty())
            })
        });
        let snapshot = if bus_needs_clone {
            let mut copy = project.clone();
            for node in &bus_nodes {
                if let Some(track) = copy.tracks.get_mut(node) {
                    track.volume_db = 0.0;
                }
            }
            EngineSnapshot::from_project_with_tempo(&copy, 1, &copy.tempo())
        } else if bus_nodes.is_empty() {
            EngineSnapshot::from_project_with_tempo(project, 1, &project.tempo())
        } else {
            EngineSnapshot::from_project_with_tempo_and_unity_tracks(
                project,
                1,
                &project.tempo(),
                &bus_nodes,
            )
        }
        .map_err(|error| WavExportError::Engine(error.to_string()))?;
        let (snapshot, decoded) = crate::sfz_load::arm_pending_sfz(
            snapshot,
            options.sample_rate as f32,
            plans,
            sfz_roots,
        )
        .map_err(|error| WavExportError::Sfz(error.to_string()))?;
        sfz_decoded = decoded;
        for (track_id, report) in &mut sfz_decoded {
            if let Some(plan) = snapshot.sfz_plan(track_id) {
                let (count, pitches) = count_unmatched_notes(project, *track_id, plan.prepared());
                report.unmatched_note_count = count;
                report.unmatched_note_pitches = pitches;
            }
        }
        let snapshot = std::sync::Arc::new(snapshot);
        SynthEngine::validate_snapshot(&snapshot)
            .map_err(|error| WavExportError::Engine(error.to_string()))?;
        Some(snapshot)
    } else {
        None
    };

    let render_frames = if options.limiter || reserve_auto_limiter_lookahead {
        options
            .frames
            .saturating_add(u64::try_from(LOOKAHEAD_SAMPLES).unwrap_or(0))
    } else {
        options.frames
    };
    let options_render = RenderOptions {
        frames: render_frames,
        start_frame,
        // 与 yeban_render_master 同口径：起点 > 0 时先预滚默认 2 秒追补跨起点音符。
        pre_roll_frames: yeban_model::render_range::pre_roll_frames(
            start_frame,
            options.sample_rate,
            None,
        ),
        sample_rate: options.sample_rate,
        channels: options.channels,
        seed: options.seed,
        threads: options.threads,
        compensate_output_latency: true,
        ..RenderOptions::default()
    };

    let latencies = track_latencies(&project.tracks, options.sample_rate);
    let device_automations = device_param_automations(project, options.sample_rate);
    let forced = forced_insert_instances(&device_automations);
    let inserts = project_inserts_with_forced_instances(
        &project.tracks,
        options.sample_rate,
        project.bpm,
        &forced,
    );
    let tempo = project.tempo();
    let mut tempo_points = vec![(0_u64, tempo.base_bpm())];
    if !tempo.is_constant() {
        for (tick, bpm) in tempo.points() {
            if let Some(frame) = tempo.frames_at_tick(tick, yeban_model::PPQ, options.sample_rate) {
                tempo_points.push((frame, bpm));
            }
        }
    }
    let mut plan = RenderPlan::compile_with_latencies_and_inserts_and_phase(
        &project.routing_graph,
        project.master_bus_track_id,
        options_render,
        &latencies,
        &inserts,
        &project_phase_align(&project.tracks),
    )
    .map_err(|error| WavExportError::Render(error.to_string()))?
    .with_tempo_points(tempo_points);

    let compressing = compressing_nodes_with_lanes(&project.tracks, &device_automations);

    for automation in send_gain_automations(project, options.sample_rate).into_values() {
        plan.attach_send_automation(automation);
    }

    for automation in device_automations.into_values().flatten() {
        plan.attach_device_param_automation(automation);
    }

    plan.attach_key_armed_nodes(&compressing);
    plan.attach_lane_key_routes(&lane_key_layouts(project, options.sample_rate));
    report_sidechain_skips(plan.sidechain_skips());

    let audible_map = yeban_engine::routing::resolve_project_solo_audibility(project);
    let pan_law = PanLaw::from_model(project.audio_config.pan_law);
    let macro_index = yeban_render::automation::MacroCascade::index_for_project(project);
    let all_pan_automations = pan_automations(project, options.sample_rate);
    for &node in &bus_nodes {
        let track = some_or_continue!(project.tracks.get(&node));
        let mut stage = OutputStage::new().with_gain(track_gain_of(project, node, &audible_map));
        let vol_target = yeban_model::AutomationTarget::TrackVolume { track_id: node };
        if track
            .automation_lanes
            .keys()
            .any(|target| matches!(target, yeban_model::AutomationTarget::TrackVolume { .. }))
            || macro_index.contains_key(&vol_target)
        {
            stage = stage.with_gain_automation(TrackGainAutomation::new_with_macro_index(
                project,
                node,
                options.sample_rate,
                &macro_index,
            ));
        }
        let bus_pan = all_pan_automations.get(&node).filter(|a| !a.is_identity());
        let static_pan = if bus_pan.is_some() { 0.0 } else { track.pan };
        stage = stage
            .with_pan(static_pan, |pan| pan_gains(pan, pan_law))
            .with_pan_mode(track.pan_mode);
        if let Some(automation) = bus_pan.cloned() {
            stage = stage.with_pan_automation(automation, move |pan| pan_gains(pan, pan_law));
        }
        plan.attach_output_stage(node, stage);
    }
    let mut master_pan_automation: Option<TrackPanAutomation> = None;
    if let Some(master) = project.tracks.get(&project.master_bus_track_id) {
        let automation = TrackPanAutomation::new_with_macro_index(
            project,
            master.id,
            options.sample_rate,
            &macro_index,
        );
        let static_pan = if automation.is_identity() {
            master.pan
        } else {
            0.0
        };
        plan.attach_output_stage(
            master.id,
            OutputStage::new().with_pan(static_pan, |pan| pan_gains(pan, pan_law)),
        );
        if !automation.is_identity() {
            master_pan_automation = Some(automation);
        }
        let master_gain = if master.mute {
            0.0
        } else {
            db_to_linear(master.volume_db)
        };
        plan.attach_input_stage(
            master.id,
            InputStage::new()
                .with_gain(master_gain)
                .with_gain_automation(TrackGainAutomation::new_with_macro_index(
                    project,
                    master.id,
                    options.sample_rate,
                    &macro_index,
                )),
        );
    }

    for &node in &compressing {
        if bus_nodes.contains(&node) || node == project.master_bus_track_id {
            continue;
        }
        let track = some_or_continue!(project.tracks.get(&node));
        let pan_automation = all_pan_automations
            .get(&node)
            .filter(|automation| !automation.is_identity());
        let static_pan = if pan_automation.is_some() {
            0.0
        } else {
            track.pan
        };
        let mut stage = OutputStage::new().with_pan(static_pan, |pan| pan_gains(pan, pan_law));
        if let Some(automation) = pan_automation.cloned() {
            stage = stage.with_pan_automation(automation, move |pan| pan_gains(pan, pan_law));
        }
        plan.attach_output_stage(node, stage);
    }

    let renderable: Vec<EntityId> = plan
        .nodes()
        .into_iter()
        .filter(|id| *id != project.master_bus_track_id && project.tracks.contains_key(id))
        .collect();
    let unrouted_tracks: Vec<(EntityId, String)> = project
        .tracks
        .iter()
        .filter(|(track_id, track)| {
            **track_id != project.master_bus_track_id
                && (!track.clips.is_empty() || track.sampler.is_some())
                && !renderable.contains(track_id)
        })
        .map(|(track_id, track)| (*track_id, track.name.clone()))
        .collect();
    let sourced: Vec<EntityId> = renderable
        .iter()
        .copied()
        .filter(|id| {
            project
                .tracks
                .get(id)
                .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
        })
        .collect();
    let audible_map = yeban_engine::routing::resolve_project_solo_audibility(project);
    let is_audible = |track_id: EntityId| {
        audible_map.get(&track_id).copied().unwrap_or_else(|| {
            project
                .tracks
                .get(&track_id)
                .is_some_and(|track| !track.mute)
        })
    };
    let render_empty = !sourced.iter().any(|id| is_audible(*id));
    if render_empty {
        let master_clips = project
            .tracks
            .get(&project.master_bus_track_id)
            .map_or(0, |track| track.clips.len());
        crate::etr!(
            "render-empty: 可渲染轨上没有任何可闻 clip 或采样器（可能为空、静音或独奏过滤排除；\
             主总线轨上有 {} 个 clip，按设计**不参与渲染**）—— 导出会是全静音。",
            master_clips
        );
    }
    for (track_id, report) in &sfz_decoded {
        if !renderable.contains(track_id) {
            continue;
        }
        let plan = some_or_continue!(
            snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.sfz_plan(track_id))
        );
        let matched = count_matched_notes(project, *track_id, plan.prepared());
        let track = some_or_continue!(project.tracks.get(track_id));
        if let Some(error) = sfz_silent_track_refusal(&track.name, report, matched) {
            return Err(error);
        }
    }
    let mut pan_gates: BTreeMap<EntityId, TrackPanAutomation> = all_pan_automations;
    pan_gates.retain(|track_id, _| !bus_nodes.contains(track_id));
    pan_gates.retain(|track_id, _| !compressing.contains(track_id));
    pan_gates.retain(|_, automation| !automation.is_identity());
    let suppress_static_pan = |track_id: EntityId| {
        bus_nodes.contains(&track_id)
            || pan_gates.contains_key(&track_id)
            || compressing.contains(&track_id)
    };
    let mut plugins_executed: Vec<String> = Vec::new();
    let mut plugins_not_executed: Vec<String> = Vec::new();
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    let mut sfz_fallback_sine: Vec<(String, String)> = Vec::new();
    let mut source_label: String = if let Some((instrument, sfz_path)) = sfz.as_ref() {
        let mut labels: Vec<String> = Vec::new();
        let shared_samples = sfz_path
            .as_ref()
            .map(|path| crate::sfz_load::build_region_samples(instrument, path))
            .transpose()
            .map_err(|error| WavExportError::Sfz(error.to_string()))?;
        if let Some(table) = shared_samples.as_ref() {
            if !table.missing.is_empty() {
                const SHOWN: usize = 3;
                crate::etr!(
                    "sample-missing: {} 个区域的采样读不到，已**回退为 440 Hz 正弦**（音色会完全不对）：",
                    table.missing.len()
                );
                for (raw, why) in table.missing.iter().take(SHOWN) {
                    eprintln!("  - {raw}: {why}");
                }
                if table.missing.len() > SHOWN {
                    crate::etr!("  …… 另有 {} 个，未列出", table.missing.len() - SHOWN);
                }
            }
            if let Some(path) = sfz_path.as_ref() {
                sfz_decoded.push((
                    yeban_model::EntityId::default(),
                    crate::sfz_load::bypass_decode_report(path, table, instrument.region_count()),
                ));
            }
            sfz_fallback_sine.clone_from(&table.missing);
        }
        for track_id in sourced.clone() {
            if !is_audible(track_id) {
                continue;
            }
            let notes = track_notes_in_frames_checked(project, track_id, options.sample_rate)?;
            let track_gain = if bus_nodes.contains(&track_id) {
                track_gain_of_without_fader(project, track_id, &audible_map)
            } else {
                track_gain_of(project, track_id, &audible_map)
            };
            let track_source = match shared_samples.as_ref() {
                Some(table) => crate::sfz_load::SfzTrackSource::new(
                    instrument.clone(),
                    &notes,
                    options.sample_rate as f32,
                    options.channels,
                )
                .with_shared_samples(
                    std::sync::Arc::clone(&table.samples),
                    table.describe.clone(),
                )
                .with_missing_samples(table.missing.clone()),
                None => crate::sfz_load::SfzTrackSource::new(
                    instrument.clone(),
                    &notes,
                    options.sample_rate as f32,
                    options.channels,
                ),
            }
            .with_track_gain(track_gain)
            .with_pan(track_pan_of(
                project,
                track_id,
                suppress_static_pan(track_id),
            ));
            labels.push(track_source.sample_source());
            sources.insert(track_id, Box::new(track_source));
        }
        labels
            .first()
            .map_or_else(|| "sfz(无区域)".to_owned(), |label| format!("sfz({label})"))
    } else if let Some(snapshot) = snapshot.as_ref() {
        for track_id in sourced.clone() {
            if !is_audible(track_id) {
                continue;
            }
            let pan = track_pan_of(project, track_id, suppress_static_pan(track_id));
            if let Some(index) = project
                .tracks
                .get(&track_id)
                .and_then(plugin_hosting::hosted_instrument_index)
            {
                let track = project.tracks.get(&track_id).expect("轨在 sourced 里");
                let instance = plugin_hosting::load_hosted_instrument(track, index)
                    .map_err(WavExportError::Plugin)?;
                let source = PluginTrackSource::new(
                    instance,
                    track_id,
                    snapshot.schedule(&track_id).cloned(),
                    f64::from(options.sample_rate),
                    PLUGIN_MAX_BLOCK,
                    pan,
                )
                .map_err(|error| WavExportError::Plugin(error.to_string()))?
                .with_cc(project, options.sample_rate);
                plugins_executed.push(plugin_hosting::executed_label(
                    &track.name,
                    &track.devices[index].name,
                    yeban_model::DeviceKind::ExternalInstrument,
                ));
                sources.insert(track_id, Box::new(source));
                continue;
            }
            let lane_chains: &[yeban_model::LaneChainDef] = project
                .tracks
                .get(&track_id)
                .map_or(&[], |track| track.lane_chains.as_slice());
            if lane_chains.is_empty() {
                sources.insert(
                    track_id,
                    Box::new(
                        EngineTrackSource::new(std::sync::Arc::clone(snapshot), track_id)?
                            .with_pan(pan)
                            .with_cc(project)
                            .with_instrument_automation(project),
                    ),
                );
            } else {
                sources.insert(
                    track_id,
                    Box::new(
                        LaneSplitSource::new(
                            std::sync::Arc::clone(snapshot),
                            track_id,
                            lane_chains,
                            project.bpm,
                        )?
                        .with_pan(pan)
                        .with_cc(project)
                        .with_instrument_automation(project),
                    ),
                );
            }
        }
        let mut label = "引擎乐器（SynthEngine::arm_from_snapshot + render_track）".to_owned();
        if !sfz_decoded.is_empty() {
            label.push_str(&format!(" + {}", sfz_decode_label(&sfz_decoded)));
        }
        label
    } else {
        for track_id in sourced.clone() {
            if !is_audible(track_id) {
                continue;
            }
            let track_gain = if bus_nodes.contains(&track_id) {
                track_gain_of_without_fader(project, track_id, &audible_map)
            } else {
                track_gain_of(project, track_id, &audible_map)
            };
            sources.insert(
                track_id,
                Box::new(
                    NoteToneSource::from_track(project, track_id, options.sample_rate)
                        .with_track_gain(track_gain)
                        .with_pan(track_pan_of(
                            project,
                            track_id,
                            suppress_static_pan(track_id),
                        )),
                ),
            );
        }
        "最小音源（方波 + 首尾包络；回退）".to_owned()
    };

    for track_id in renderable.iter().copied() {
        if !is_audible(track_id)
            || (!sourced.contains(&track_id) && !sources.contains_key(&track_id))
        {
            let silent: Box<dyn AudioSource> = Box::new(SilentSource);
            sources.insert(track_id, silent);
        }
    }
    if render_empty && !sources.contains_key(&project.master_bus_track_id) {
        sources.insert(
            project.master_bus_track_id,
            Box::new(SilentSource) as Box<dyn AudioSource>,
        );
    }

    let mut audio_cache = BTreeMap::new();
    let mut audio_skipped: Vec<String> = Vec::new();
    let mut audio_rendered = 0_u64;
    let mut audio_clip_spans = 0_u64;
    for track_id in renderable.clone() {
        let clips = audio_clip::resolve_track_clips(
            project,
            track_id,
            options.sample_rate,
            options.channels,
            assets,
            &mut audio_cache,
            &mut audio_skipped,
            suppress_static_pan(track_id),
            bus_nodes.contains(&track_id),
        );
        if clips.sources.is_empty() {
            continue;
        }
        audio_rendered = audio_rendered.saturating_add(clips.placements);
        audio_clip_spans = audio_clip_spans.saturating_add(clips.span_count);
        if let Some(base) = sources.remove(&track_id) {
            sources.insert(
                track_id,
                Box::new(TrackSource {
                    base,
                    clips: clips.sources,
                }),
            );
        }
    }
    if audio_rendered > 0 || !audio_skipped.is_empty() {
        source_label.push_str(&format!(
            " + audio-clips(rendered={audio_rendered} skipped={}) spans={audio_clip_spans}",
            audio_skipped.len()
        ));
    }

    if let Some(master) = project.tracks.get(&project.master_bus_track_id) {
        for device in &master.devices {
            if !device.bypassed
                && matches!(
                    device.kind,
                    yeban_model::DeviceKind::ExternalInstrument
                        | yeban_model::DeviceKind::ExternalEffect
                )
            {
                plugins_not_executed.push(plugin_hosting::not_executed_label(
                    &master.name,
                    &device.name,
                    device.kind,
                    "master-bus-external-plugin-unhosted",
                ));
            }
        }
    }
    for track_id in renderable.clone() {
        let track = some_or_continue!(project.tracks.get(&track_id));
        for unhosted in plugin_hosting::unhosted_external_devices_for_chain(track) {
            plugins_not_executed.push(plugin_hosting::not_executed_label(
                &track.name,
                &unhosted.name,
                unhosted.kind,
                unhosted.reason,
            ));
        }
        let effect_indices = plugin_hosting::hosted_effect_indices(track);
        if effect_indices.is_empty() {
            continue;
        }
        if !sourced.contains(&track_id) {
            for index in effect_indices {
                plugins_not_executed.push(plugin_hosting::not_executed_label(
                    &track.name,
                    &track.devices[index].name,
                    yeban_model::DeviceKind::ExternalEffect,
                    "无源总线轨，效果器不接",
                ));
            }
            continue;
        }
        let mut base = some_or_continue!(sources.remove(&track_id));
        for index in effect_indices {
            let mut instance =
                plugin_hosting::load_hosted_effect(track, index).map_err(WavExportError::Plugin)?;
            let param_lanes = plugin_hosting::collect_external_plugin_param_lanes(
                project,
                track_id,
                index,
                options.sample_rate,
                instance.as_mut(),
            );
            base = Box::new(
                PluginEffectSource::new(
                    instance,
                    base,
                    track_id,
                    f64::from(options.sample_rate),
                    PLUGIN_MAX_BLOCK,
                )
                .map_err(|error| WavExportError::Plugin(error.to_string()))?
                .with_param_lanes(param_lanes),
            );
            plugins_executed.push(plugin_hosting::executed_label(
                &track.name,
                &track.devices[index].name,
                yeban_model::DeviceKind::ExternalEffect,
            ));
        }
        sources.insert(track_id, base);
    }

    let mut automated: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    for (track_id, source) in std::mem::take(&mut sources) {
        let source: Box<dyn AudioSource> = if let Some(automation) = pan_gates.remove(&track_id) {
            Box::new(AutomationPan {
                inner: source,
                automation,
                law: pan_law,
            })
        } else {
            source
        };
        let automation = TrackGainAutomation::new_with_macro_index(
            project,
            track_id,
            options.sample_rate,
            &macro_index,
        );
        if automation.is_identity() || bus_nodes.contains(&track_id) {
            automated.insert(track_id, source);
        } else {
            automated.insert(
                track_id,
                Box::new(AutomationGain {
                    inner: source,
                    automation,
                }),
            );
        }
    }
    let mut sources = automated;

    let mut peak_bits: BTreeMap<EntityId, Arc<AtomicU32>> = BTreeMap::new();
    let mut tapped: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    for (track_id, source) in std::mem::take(&mut sources) {
        let bits = Arc::new(AtomicU32::new(0));
        peak_bits.insert(track_id, Arc::clone(&bits));
        let tapped_source: Box<dyn AudioSource> = Box::new(PeakTap::new(source, bits));
        let tapped_source: Box<dyn AudioSource> = match &cancel {
            Some(cancel) => Box::new(CancelSource {
                inner: tapped_source,
                cancel: Arc::clone(cancel),
            }),
            None => tapped_source,
        };
        tapped.insert(track_id, tapped_source);
    }

    if cancel
        .as_ref()
        .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
    {
        return Err(WavExportError::Cancelled);
    }

    let mut output = plan
        .execute_with_progress_cancellable(tapped, progress, cancel.as_deref())
        .map_err(|error| match error {
            RenderError::Cancelled => WavExportError::Cancelled,
            other => WavExportError::Render(other.to_string()),
        })?;

    if cancel
        .as_ref()
        .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
    {
        return Err(WavExportError::Cancelled);
    }

    let mut samples_mutated = false;
    if let Some(automation) = master_pan_automation.as_mut() {
        let channels = options.channels.max(1);
        let frames = output.samples.len() / channels;
        automation.apply_pan_block(&mut output.samples, start_frame, frames, channels, |pan| {
            pan_gains(pan, pan_law)
        });
        samples_mutated = true;
    }

    let mut limiter_reductions = 0u64;
    if options.limiter {
        // T-FIX-2017675：单声道与立体声都支持（GUI 自动限制器预检热时会
        // 无条件置 limiter=true，单声道用户不得被自动路径带进硬失败）；
        // 多于 2 声道仍响亮拒绝，不静默跳过。
        limiter_reductions =
            apply_bus_limiter_in_place(&mut output.samples, options.channels, options.frames)?;
        output.frames = options.frames;
        samples_mutated = true;
    }

    // REQ-03: 截断渲染（请求终点早于工程可闻末端）尾帧淡出，与 MCP 同一实现。
    // 当 `reserve_auto_limiter_lookahead` 开启时，留给 `export_wav` 在预检/就地限幅后施加。
    if !reserve_auto_limiter_lookahead
        && !options.exact_range
        && should_apply_tail_fade(project, start_frame, options.frames, options.sample_rate)
    {
        yeban_render::render::apply_tail_fade(
            &mut output.samples,
            options.channels.max(1),
            options.sample_rate,
        );
        samples_mutated = true;
    }

    if samples_mutated && !reserve_auto_limiter_lookahead {
        output.digest = RenderOutput::digest_of(&output.samples);
    }

    let source_peaks: Vec<(EntityId, f32)> = peak_bits
        .iter()
        .map(|(track_id, bits)| (*track_id, f32::from_bits(bits.load(Ordering::Relaxed))))
        .collect();

    let mut digest = String::with_capacity(output.digest.len() * 2);
    for byte in &output.digest {
        use core::fmt::Write;
        let _ = write!(digest, "{byte:02x}");
    }
    if !unrouted_tracks.is_empty() {
        let ids: Vec<String> = unrouted_tracks
            .iter()
            .map(|(track_id, _name)| track_id.to_canonical_string())
            .collect();
        source_label.push_str(&format!(
            " + unrouted-tracks(count={} ids=[{}])",
            unrouted_tracks.len(),
            ids.join(",")
        ));
    }
    if !plugins_executed.is_empty() || !plugins_not_executed.is_empty() {
        source_label.push_str(&format!(
            " + plugins(executed={} not-executed={})",
            plugins_executed.len(),
            plugins_not_executed.len()
        ));
    }
    let source_coexistence_notes = source_coexistence_notes(project);
    if !source_coexistence_notes.is_empty() {
        source_label.push_str(&format!(
            " + ignored-sources(count={} notes=[{}])",
            source_coexistence_notes.len(),
            source_coexistence_notes.join(" | ")
        ));
    }
    Ok(RenderProjectOutput {
        samples: output.samples,
        frames: output.frames,
        source_label,
        digest,
        audio_clips_rendered: audio_rendered,
        audio_clip_spans,
        audio_clips_skipped: audio_skipped,
        sfz_decoded,
        sfz_fallback_sine,
        source_peaks,
        limiter_reductions,
        unrouted_tracks,
        plugins_executed,
        plugins_not_executed,
        source_coexistence_notes,
        render_empty,
    })
}

#[inline]
fn sfz_bitset_accepts(cov: &[u128; 128], pitch: u8, velocity: u8) -> bool {
    if pitch > 127 || velocity > 127 {
        return false;
    }
    (cov[usize::from(pitch)] & (1u128 << velocity)) != 0
}

/// ⭐ **未命中音符统计**：一条 sampler 轨的工程音符里，打不中任何 region
fn count_unmatched_notes(
    project: &YebanProjectV1,
    track_id: EntityId,
    prepared: &yeban_engine::sfz_instrument::PreparedSfz,
) -> (usize, Vec<u8>) {
    let track = some_or_return!(project.tracks.get(&track_id), (0, Vec::new()));
    if !project.track_is_audible(track_id) {
        return (0, Vec::new());
    }
    let cov = prepared.key_velocity_coverage();
    let mut count = 0usize;
    let mut pitch_mask = 0u128;
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        let notes = some_or_continue!(entry.content.notes());
        for note in notes.values() {
            if !sfz_bitset_accepts(&cov, note.pitch, note.velocity) {
                count += 1;
                if note.pitch <= 127 {
                    pitch_mask |= 1u128 << note.pitch;
                }
            }
        }
    }
    let mut pitches = Vec::new();
    let mut m = pitch_mask;
    while m != 0 {
        let p = m.trailing_zeros() as u8;
        pitches.push(p);
        m &= m - 1;
    }
    (count, pitches)
}

/// ⭐ T-FIX-1125：与 [`count_unmatched_notes`] 同一次遍历的**命中**计数 ——
fn count_matched_notes(
    project: &YebanProjectV1,
    track_id: EntityId,
    prepared: &yeban_engine::sfz_instrument::PreparedSfz,
) -> usize {
    let track = some_or_return!(project.tracks.get(&track_id), 0);
    if !project.track_is_audible(track_id) {
        return 0;
    }
    let cov = prepared.key_velocity_coverage();
    let mut count = 0usize;
    for placement in track.clips.values() {
        if !project.placement_is_audible(placement) {
            continue;
        }
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        let notes = some_or_continue!(entry.content.notes());
        for note in notes.values() {
            if sfz_bitset_accepts(&cov, note.pitch, note.velocity) {
                count += 1;
            }
        }
    }
    count
}

/// ⭐ T-FIX-1125：模型 SFZ 链条的「全静音轨」拒绝判据 —— 与 MCP
fn sfz_silent_track_refusal(
    track_name: &str,
    report: &crate::sfz_load::SfzDecodeReport,
    matched_notes: usize,
) -> Option<WavExportError> {
    if report.decoded_samples != 0 || report.unreadable_samples.is_empty() || matched_notes == 0 {
        return None;
    }
    let shown: Vec<&str> = report
        .unreadable_samples
        .iter()
        .take(5)
        .map(String::as_str)
        .collect();
    Some(WavExportError::Sfz(format!(
        "拒绝导出：SFZ 轨「{track_name}」没有可读样本（{} 个样本读失败：{shown:?}），\
         且 {matched_notes} 条排程音符打中了它的区域——导出会是缺轨的静音文件；\
         先修 sample= 相对路径并确认样本字节已按 assets/samples/manifest.json 外取，\
         或把该轨的采样器解绑",
        report.unreadable_samples.len(),
    )))
}

/// ⭐ 模型 SFZ 链条的**读数文案**（进 `source_label` ⇒ ⛔ 缺样本不静默）。
fn sfz_decode_label(decoded: &[(EntityId, crate::sfz_load::SfzDecodeReport)]) -> String {
    let regions: usize = decoded.iter().map(|(_, report)| report.regions).sum();
    let samples: usize = decoded
        .iter()
        .map(|(_, report)| report.decoded_samples)
        .sum();
    let silent: usize = decoded
        .iter()
        .map(|(_, report)| report.silent_region_count)
        .sum();
    let missing: Vec<&str> = decoded
        .iter()
        .flat_map(|(_, report)| report.missing_sample_paths.iter().map(String::as_str))
        .collect();
    let not_loaded: Vec<&str> = decoded
        .iter()
        .flat_map(|(_, report)| report.not_loaded_sample_paths.iter().map(String::as_str))
        .collect();
    let escaped: Vec<&str> = decoded
        .iter()
        .flat_map(|(_, report)| report.escaped_sample_paths.iter().map(String::as_str))
        .collect();
    let not_found: usize = decoded
        .iter()
        .map(|(_, report)| report.unreadable_not_found_count())
        .sum();
    let unsupported: usize = decoded
        .iter()
        .map(|(_, report)| report.unreadable_unsupported_format_count())
        .sum();
    let other: usize = decoded
        .iter()
        .map(|(_, report)| report.unreadable_other_count())
        .sum();
    let escape: usize = decoded
        .iter()
        .map(|(_, report)| report.unreadable_escape_count())
        .sum();
    format!(
        "sfz(tracks={} regions={regions} samples={samples} silent={silent} missing={missing:?} \
         not_loaded={not_loaded:?} escaped={escaped:?} \
         unreadable(not_found={not_found},unsupported={unsupported},other={other},escape={escape}))",
        decoded.len()
    )
}
