//! 渲染核心（**新增项的独立小模块**）：把工程渲染成交错 `f32` 样本。
//!
//! ## 为什么单独一个文件
//!
//! ⚠ 本会话的机械教训：把新增的公开项**追加在 `#[cfg(test)] mod tests` 之后**会触发
//! `clippy::items_after_test_module`（已咬过两次）。把新增项放进**独立模块**可以一次性避开该形态。
//!
//! ## ⭐ 插入链（任务单 `#244`）：导出与 MCP 走**同一条**生产装配
//!
//! 修前本节目的计划编译是 `RenderPlan::compile(...)` —— 它内部把**延迟表与插入表都传空**
//! （`crates/yeban-render/src/render.rs:439`）⇒ `TrackV3.devices` 里的 EQ / Freeverb / 卷积
//! 一个都不进导出（`#226`／`#240` 已登记的口径）。修法**不是**在这里写一份"设备链 → 插入链"
//! 的转换，而是复用两条既有设施：
//!
//! - [`track_latencies`]：`DeviceDefinition::latency_samples` 的唯一累加处（[ARCH-PDC-001]，
//!   旁通设备不计入）；
//! - [`project_inserts_with_forced_strips`]：设备链 → 插入链的唯一转换器（`yeban-render/tests/insert_chain.rs`
//!   与 MCP 的 `domain/render.rs` 都在用它）。
//!
//! ⇒ 计划编译改调 `RenderPlan::compile_with_latencies_and_inserts`。无设备的工程
//! （两张表都为空）逐字节不变；有设备的工程才会变（本单的判据在
//! `tests/export_wav_inserts.rs`）。
//!
//! ## 与 `export_wav.rs` 的关系（**去重已完成**）
//!
//! 本函数是导出与录音的**单一真源**（同一批步骤：慢路径校验 → 计划编译 → 音源装配 → 执行 →
//! digest）。`export_wav.rs` 的四个入口 `export_wav` / `export_wav_with_sfz` /
//! `export_wav_with_sfz_file` / `export_wav_with_sfz_file_and_assets` 逐级收束，末端那个
//! **已改为调用本模块的** [`render_project_f32_with_assets`]（`export_wav.rs:414-417`）；
//! `record_wav::record_project_under` 也走同一条 [`render_project_f32_with_assets_under`]
//! （`record_wav.rs` 的 `record_project` 委托 `project_dir = None` ⇒ 与 `#168` 之前逐位相同）。
//! ⇒ ⭐ "真正的去重（让导出也调用本函数）"**已经落地**，不再是"下一步"。
//! 判据 `recording_the_project_is_bit_identical_to_exporting_it` 仍是这条"两侧逐位一致"契约的
//! **回归网**：一旦漂移，该判据立刻红 ✓
//!
//! ## ⭐ 模型 SFZ 链条（任务单 `#79`）与 `--sfz` 旁路的关系
//!
//! | 入口 | 绑定范围 | 走哪条音源 | 谁读盘 |
//! | :--- | :--- | :--- | :--- |
//! | **`TrackV3.sampler`**（模型链条，本单接线） | **按轨** | 引擎 SFZ 分支（`render_track` 第 3 参 = 快照里的摊平表） | 本模块的构造期（[`crate::sfz_load::arm_pending_sfz`]） |
//! | **`--sfz <文件>`**（旁路，保留） | **整工程** | [`crate::sfz_load::SfzTrackSource`]（整个替换引擎音源） | `sfz_load` 的 SFZ 源构造期 |
//!
//! 两者**同时给** ⇒ **旁路优先**（"整工程用这一份 SFZ 试听"是显式请求，本单⛔ 不改它的语义）；
//! `plans` 注入与模型链条都只在**用引擎音源**时生效（见 [`render_project_f32_with_plans_under`]）。
//! ⭐ 两条入口都**不**合并：旁路是"整工程试听一份 SFZ"的便捷路径，模型链条是"按轨绑定"的
//! 产品语义（模型侧形状见 `TrackV3.sampler`，登记在 `R731`）。
//!
//! ⚠ **SFZ 文件缺失 ⇒ 明确错误**（[`WavExportError::Sfz`]），缺**部分样本** ⇒
//! 该区域静音 ＋ 计数（引擎口径；见 `sfz_load` 与台账 `R711`）；缺**全部**样本
//! 且与排程音符重叠 ⇒ 同样明确拒绝（T-FIX-1125，1049 口径的 CLI 接线）——
//! 三者都**不静默**。
//!
//! ## ⭐ 轨增益（推子／静音／独奏）：三条支路**同径**（本单闭合 `R713` 登记的边界）
//!
//! | 支路 | 音源 | 轨增益从哪来 |
//! | :--- | :--- | :--- |
//! | 引擎乐器（默认） | [`EngineTrackSource`] → `SynthEngine::render_track` | ⭐ 引擎**内部**：鼓机读 `ScheduledNote::gain`、复音读同一个 `note.gain`、SFZ 声部读 `NoteSchedule::track_gain` —— 三者都来自 `snapshot::project_schedules` 里**同一次** [`yeban_engine::synth::track_gain_scale`] |
//! | **SFZ 旁路**（`--sfz`） | [`crate::sfz_load::SfzTrackSource`] | ⭐ **本模块**在构造期逐轨调**同一个** [`track_gain_of`]（⇒ 同一个 `track_gain_scale`）再经 `with_track_gain` 注入 |
//! | 最小音源（`use_engine_source = false`） | [`NoteToneSource`] | ⭐ **本模块**在构造期逐轨调**同一个** [`track_gain_of`]（⇒ 同一个 `track_gain_scale`）再经 `with_track_gain` 注入（与 SFZ 旁路**同形**） |
//!
//! ⚠ **为什么两条旁路原先吃不到**：SFZ 与最小音源都**整个替换**引擎音源，且本模块在带 SFZ 时
//! **不建引擎快照**（上面的 `snapshot` 判据）⇒ 那份"投影期已乘好的"轨增益不存在。
//! 修法**不是**在这里写一份 `volume_db ⇒ 线性`（那会与引擎分叉），而是调引擎的
//! **同一个**算子：两条旁路都在构造期经 `with_track_gain(track_gain_of(...))` 注入。
//!
//! ⭐ **缺口已闭合**（本单落地 `#69` 登记的边界）：最小音源 [`NoteToneSource`] 现在也吃轨增益
//! —— 此前它只作判据对照与极端回退（产品路径 `--export-wav` / `record_wav` 都给
//! `use_engine_source = true` ⇒ ⛔ 产品字节一位没变）。⚠ 唯一受影响的是 `export_wav.rs` 的
//! `the_engine_source_is_not_silent_and_differs_from_the_fallback_tone`：它只断言"两版**逐字节
//! 不同**"＋来源文案，**不钉**回退版的字节；夹具那条 MIDI 轨 `volume_db = -3.0`
//! ⇒ 回退版整体乘 `track_gain(-3.0)`，而**没有一条断言期望值**因此改变。
//!
//! ⚠ **音频片段**（[`crate::audio_clip`]）另有一套自己的"片段增益 ＋ 轨音量 ＋ 声相"
//! 组合（`audio_clip.rs:282` 的 `db_to_linear(clip_gain_db + track_volume_db)`）——
//! 它**不是** `track_gain_scale`，本单如实登记，⛔ 不在此处改（会动既有音频片段判据）。
//!
//! ## ⚠ 红线 7 与**调用方约束**
//!
//! 本函数**允许分配**（解析 SFZ／装载快照／建缓冲）⇒ ⭐ **两侧调用方（导出与录音）都必须是
//! 离线／控制侧**：`--export-wav` 是离线批处理，`record_wav::record_project` 只在**喂环之前**
//! 调它。⛔ **绝不可**在音频回调里调用；录音侧只有 `push_frame` 那一段是"禁止分配／加锁／I/O"的。
//!
//! ## ⭐ 插件宿主（T-FIX-338／T-FIX-2005373）：GUI 导出全链，MCP 保持 first-source
//!
//! 插件乐器／效果器只在**离线**渲染里执行。GUI 离线导出（本模块）是
//! **乐器首台胜出 ＋ 效果器全链**（T-FIX-2005373）；MCP 的旧离线装配仍是
//! first-source，见 [`yeban_render::plugin_hosting`] 的两套收据函数：
//!
//! - 引擎分支里，首台非旁通、带绑定的外置乐器走 [`PluginTrackSource`]
//!   （胜过引擎音色与采样器绑定）；加载／激活失败 ⇒
//!   [`WavExportError::Plugin`] 响亮失败，⛔ 不回退到引擎音色；
//! - 音频片段叠加之后，**全部**非旁通、带绑定的外置效果器按设备表顺序由
//!   [`PluginEffectSource`] 串在轨源求和输出之外；无源总线轨不接；
//! - 已执行与未执行（未绑定／第二台绑定乐器／无源总线轨）分两张表进
//!   [`RenderProjectOutput`]（`plugins_executed`／`plugins_not_executed`），
//!   由 [`WavExportReport`] 如实转发，⛔ 不出现“装了插件、导出却静默没跑”的分叉。
//!
//! `--sfz` 旁路与最小音源（`use_engine_source = false`）整体替换引擎音源，
//! 插件线不接（与 MCP 的旁路口径一致）；实时播放不接插件（回调内禁分配／
//! 锁／IO，见 AGENTS.md §2 红线 7；面板口径见 `PLUGIN_REGISTRATION_NOTE`）。
//!
//! # Errors
//!
//! 与 [`crate::export_wav::export_wav`] 相同（选项非法 / 计划编译 / 引擎装载 / 执行失败）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use yeban_model::{AssetHash, EntityId, RoutingKind, YebanProjectV1};
use yeban_render::automation::{
    TrackGainAutomation, TrackPanAutomation, compressing_nodes_with_lanes,
    device_param_automations, forced_insert_instances, lane_key_layouts, macro_cascade_reaches,
    pan_automations, send_gain_automations,
};
use yeban_render::inserts::project_inserts_with_forced_instances;
use yeban_render::render::{
    AudioSource, BlockContext, InputStage, LaneKeyRoute, OutputStage, RenderError, RenderOptions,
    RenderOutput, RenderPlan, SilentSource, db_to_linear, project_phase_align, track_latencies,
};

use yeban_engine::mixer::{BusLimiter, LOOKAHEAD_SAMPLES, PanLaw, pan_gains};
use yeban_engine::snapshot::EngineSnapshot;
use yeban_engine::synth::SynthEngine;

use crate::audio_clip;
use crate::export_wav::{
    NoteToneSource, WavExportError, WavExportOptions, track_notes_in_frames_checked,
};
// ⭐ `ADR-0011`：引擎音色源已搬到 `yeban-render`；与 MCP 共用同一份实现。
use yeban_render::engine_source::{EngineTrackSource, LaneSplitSource};
use yeban_render::plugin_effect::PluginEffectSource;
use yeban_render::plugin_hosting::{self, PLUGIN_MAX_BLOCK};
use yeban_render::plugin_source::PluginTrackSource;

// **空轨的运行态**：一个不产生任何样本、也不占用任何内存的源。
//
// 实现住在 [`yeban_render::render::SilentSource`] —— CLI 与 MCP 的渲染核心现在
// 共用同一份（两处各写一份时，"空轨"的判据很容易一边改一边忘）。本层直接引用
// 那个类型，调用点写法与真值语义都不变。

/// 一条轨的复合源：**先 MIDI 基座、后音频片段**（顺序与 MCP 的 `TrackSource` 相同，
/// 且与块边界无关 ⇒ 逐位可复现）。
struct TrackSource {
    /// 既有音源（引擎乐器 / SFZ / 最小音源）。
    base: Box<dyn AudioSource>,
    /// 音频片段源（按资产哈希升序，每个素材一个）。
    clips: Vec<audio_clip::AudioClipSource>,
}

impl AudioSource for TrackSource {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：定位转发给基座与每个片段源。
    ///
    /// 基座（引擎／SFZ／最小音源）各自做冷启动定位；片段源按绝对帧寻址
    /// 恒成功。任一子源拒绝 ⇒ 整体拒绝（`execute` 包成点名失败），
    /// ⛔ 不许只定位一半还继续渲。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.base.seek_to(frame)?;
        for clip in &mut self.clips {
            clip.seek_to(frame)?;
        }
        Ok(())
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：lane 键路由属于基座
    /// （引擎分组源），转发给它；片段支是整轨求和的素材、没有
    /// lane 组，⛔ 不冒充落点。基座不是分组源时其 `false` 原样
    /// 上传，真无落点仍旧响亮失败。
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.base.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        // 基座会清零（三个既有源都 `out.fill(0.0)`）；音频片段只**累加**。
        self.base.render_block(context, out)?;
        for clip in &mut self.clips {
            clip.render_block(context, out)?;
        }
        Ok(())
    }
}

/// ⭐ 本条任务的**音量自动化门**：在源输出之后乘 R55 比率（含 MIDI 基座与音频片段）。
///
/// 与 MCP 的 `TrackSource` 里的 `automation` 字段**同一份**实现
/// （[`yeban_render::automation::TrackGainAutomation`]）：块级求值 + 逐样本 5 ms 平滑。
/// 只对**非恒等**的轨包这一层；恒等的轨直接返回原源，一个样本都不碰。
struct AutomationGain {
    /// 既有音源（引擎乐器 / SFZ / 最小音源 ＋ 音频片段）。
    inner: Box<dyn AudioSource>,
    /// 本轨的 `TrackVolume` 自动化（构造期已排除恒等快路径）。
    automation: TrackGainAutomation,
}

impl AudioSource for AutomationGain {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：定位转发给内层源。
    ///
    /// 自动化本身按 `context.first_frame` **绝对帧**读曲线；平滑器的
    /// 状态在 `execute` 的调用点仍是构造初态（定位发生在任何一块
    /// 之前）⇒ 冷启动语义与 MCP 的 `TrackSource` 同一条口径。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：自动化门只乘输出，
    /// lane 键路由转发给内层源（与 `seek_to` 同一条转发纪律）。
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
///
/// 与 MCP 的 `TrackSource::pan_automation` **同一份**实现
/// （[`yeban_render::automation::TrackPanAutomation`]）：块级求值 + 逐样本 5 ms
/// 平滑，曲线由 [`yeban_engine::mixer::pan_gains`] 给出（与静态声相**同一条**：
/// `crate::audio_clip::track_pan_gains` 内部就是它）。只对**非恒等**的轨包这一层；
/// 恒等的轨源侧静态声相原样保留，一个样本都不碰。
///
/// ⚠ 源侧静态声相在**构造期**已经关掉（见 [`track_pan_of`] 的
/// `static_pan_suppressed`）⇒ 这里乘的是**全部**声相，⛔ 不是第二次乘。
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
    /// [`AutomationGain`] 同一条口径：曲线按绝对帧读，平滑器冷启动）。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：声相门只乘输出，
    /// lane 键路由转发给内层源（与 `seek_to` 同一条转发纪律）。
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
///
/// 与 MCP 的 `PeakTap`（`crates/yeban-mcp/src/domain/render.rs`）**同一形态、同一测点**：
/// 每块渲染之后扫一遍已经写进 `out` 的样本，取 `max |sample|`，存进 `AtomicU32`
/// （非负有限 `f32` 的位型与数值同序 ⇒ `fetch_max` 就是"取更大"）。
///
/// ## 它为什么**不改音频**
///
/// - 只调一次 `inner.render_block`，写进去的字节一个不改；
/// - 只读 `out`，⛔ 不写；
/// - 峰值⛔ 不参与增益／归一化／量化。
///
/// 判据：`reporting_readings_does_not_change_a_single_byte` 用**加读数之前**的整文件
/// `sha256` 常量钉住（实测于 `main` @ `95bdfec3`）。
/// 取消闸：包在每条已装配的源外面，块边界检查一次取消令牌。
///
/// ⛔ 只用于离线导出；置位后本源返回 [`RenderError::Cancelled`]，`execute`
/// 在下一块边界收手，已渲染的部分**不落盘**（`export_wav` 只在完整返回后才写）。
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

struct PeakTap {
    /// 真正的音源（引擎乐器 / SFZ / 最小音源 ＋ 音频片段）。
    inner: Box<dyn AudioSource>,
    /// 峰值位型（见类型文档）。
    peak_bits: Arc<AtomicU32>,
}

impl AudioSource for PeakTap {
    /// ⭐ 第五份报告 B-1（app 侧补齐）：定位转发给内层源（探针本身
    /// 无位置状态；与 MCP 的 `PeakTap::seek_to` 同形）。峰值读数不因
    /// 定位清零 —— 定位发生在任何一块渲染之前，读数本就还是 0。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        self.inner.seek_to(frame)
    }

    /// ⭐ 逐件＋侧链落点修复（2026-11-19）：探针只读、不持状态，
    /// lane 键路由转发给内层源。缺这层转发时每个被探针包住的源
    /// 都会被 `execute` 误判成"不是逐件分组源"（与 MCP 的
    /// `PeakTap` 同一条缝，两个构造器各中一次）。
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        self.inner.attach_lane_keys(routes)
    }

    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        self.inner.render_block(context, out)?;
        let mut peak = 0.0_f32;
        for sample in out.iter() {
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

/// 一条轨的**引擎层轨增益门**（可闻门 ＝ 静音/独奏 × 推子 × …）——⭐ **引擎的同一个算子**。
///
/// ⛔ 本函数**不**自己换算 dB：它只把工程的 `mute` / `solo` / `solo_safe` / `volume_db`
/// 原样交给引擎的 [`yeban_engine::synth::track_gain_scale`] —— 那个函数是引擎快照投影
/// （`snapshot::project_schedules`）与声部槽（`SynthEngine::set_track_gain_scales`）
/// 共用的**唯一**实现（⛔ 不是"这里再写一遍再对齐"）。
///
/// ⚠ `any_solo` 与引擎**同口径**：扫**全部非主总线**轨（主控 solo 按 Logic 口径忽略），见
/// `crates/yeban-engine/src/snapshot.rs:907`。
///
/// ⚠ 找不到该轨（正常不会发生：`renderable` 已按 `project.tracks` 过滤）⇒ `0.0`
/// （静音）—— 宁可无声，⛔ 不是"忘了乘 ⇒ 满增益"。
fn track_gain_of(project: &YebanProjectV1, track_id: EntityId, any_solo: bool) -> f32 {
    project.tracks.get(&track_id).map_or(0.0, |track| {
        yeban_engine::synth::track_gain_scale(
            track.mute,
            track.solo,
            track.solo_safe,
            any_solo,
            track.volume_db,
        )
    })
}

/// ⭐ `#296`：同一条轨在**源侧**只乘"可闻门"（`mute`/`solo`/`solo_safe`）、
/// ⛔ 不乘推子的增益。
///
/// 用途：总线轨（有入边）的推子搬到 `RenderPlan` 的输出级，源侧必须把
/// `volume_db` 置 0，否则"自有音源"会被乘两次。可闻门仍留在源侧（静音的轨
/// 连自己的源都不发），与 [`track_gain_of`] 是**同一个** `track_gain_scale`。
fn track_gain_of_without_fader(
    project: &YebanProjectV1,
    track_id: EntityId,
    any_solo: bool,
) -> f32 {
    project.tracks.get(&track_id).map_or(0.0, |track| {
        yeban_engine::synth::track_gain_scale(
            track.mute,
            track.solo,
            track.solo_safe,
            any_solo,
            0.0,
        )
    })
}

/// 一条轨的**声相增益** `(左, 右)` —— ⭐ `#251`：MIDI 路径与音频片段路径的**同一个**入口。
///
/// 唯一实现住在 [`crate::audio_clip::track_pan_gains`]（`pan == 0` ⇒ `(1.0, 1.0)`，
/// 否则走引擎的等功率曲线）。本函数只补"轨道不在表里 ⇒ 居中"的兜底 ——
/// `renderable` 已按 `project.tracks` 过滤，正常不会走到。
///
/// ⭐ 任务单 `#257`：`static_pan_suppressed` 为真 ⇒ 这条轨有**非恒等**的 `TrackPan`
/// 自动化，源侧静态声相关掉（返回 `(1.0, 1.0)`），改由源输出之后的
/// [`TrackPanAutomation`] 乘**同一条曲线**算出的绝对左右增益。⛔ 不是乘第二次：
/// 自动化的值就是位置的唯一来源。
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
    ///
    /// 非循环工程恒等于 `audio_clips_rendered`；一个 `0..960 / 摆放 1920` 的
    /// 循环摆放 ⇒ `audio_clips_rendered = 1`、`audio_clip_spans = 2`。
    pub audio_clip_spans: u64,
    /// 被**如实跳过**的音频片段原因（例如声道无法映射、坏 WAV、重采样失败）。
    /// ⚠ 采样率不符**不再**进这里：`#141` 起离线导出会重采样到导出率。
    pub audio_clips_skipped: Vec<String>,
    /// ⭐ 控制侧 SFZ 解码读数（任务单 `#79`；键 = 轨）。
    ///
    /// 空 = 本次渲染**没有**可读的 SFZ 读数（没有 `TrackV3.sampler`，或走了**干净**的
    /// `--sfz` 旁路 / 最小音源）。有内容 = 每条 `PendingSfz` 都真的读了盘并摊平
    /// （缺样本也**如实登记**）；`--sfz` 旁路若有读不到的样本，T-FIX-2003038 起也会
    /// 通过 `bypass_decode_report` 在此登记一条同形读数，供导出回执显示 `sfz_missing`。
    pub sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)>,
    /// ⭐ T-FIX-2003195：`--sfz` 旁路里**回退成 440 Hz 正弦**的条目
    /// （`(.sfz 里的 sample= 原文, 原因)`，按 `.sfz` 内的出现序，去重同 [`crate::sfz_load::RegionSampleTable::missing`]）。
    ///
    /// 空 = 本次没有回退（回执逐字不变）。非空 ⇒ 回执里写 `fallback=sine(missing=N)`。
    ///
    /// ## 与 [`Self::sfz_decoded`] 的关系（同一次缺文件，两条腿）
    ///
    /// 走**摊平表**链条（`TrackV3.sampler`）时：缺文件的区域被引擎标 `NO_SAMPLE`
    /// ⇒ **静音**，读数在 [`Self::sfz_decoded`] 的 `silent_region_count` /
    /// `missing_sample_paths` 里。走 **`--sfz` 旁路**时：控制侧回退成正弦 ⇒ **出声**，
    /// 读数在本字段。两者是 `R711` 裁决的两不同行为，⛔ 不是"哪条腿更对"，
    /// 但**两条腿都必须能被回执看见**（修前只有前者有）。
    pub sfz_fallback_sine: Vec<(String, String)>,
    /// ⭐ 任务单 `#302`：母线限制器**累计压过的帧数**（立体声联动按帧计；
    /// `limiter: false` 时恒为 `0`）。这是"on 态真的在工作"的机械读数。
    pub limiter_reductions: u64,
    /// ⭐ 任务单 `#226`：**逐源峰值**（键 = 源节点 = 轨，值 = 该源输出的 `max |sample|`），
    /// 按 `EntityId` 升序（与计划节点同序 ⇒ 同一工程每次同一顺序）。
    ///
    /// 口径与 MCP 的 `sources[].peak` **逐条相同**：测点是**源节点输出**（含轨音量／声像／
    /// 采样器与片段增益），⛔ **不含**该轨插入链与路由边增益，也⛔ **不是**母带峰值。
    ///
    /// ⚠ 这是**只读**读数：探针只读 `out`，⛔ 不写样本、⛔ 不参与增益 ⇒ 产物逐字节不变
    /// （判据 `reporting_readings_does_not_change_a_single_byte` 用加读数之前的
    /// 整文件 `sha256` 常量钉住）。
    pub source_peaks: Vec<(EntityId, f32)>,
    /// ⭐ **未入路由图音轨**点名（与 MCP `render_master` 的 `unroutedTracks`
    /// 预警同一判据）：非主总线轨 ∧（`clips` 非空 ∨ 绑了采样器）∧ 身份不在
    /// 渲染计划节点里（不在图与在图但被剪枝两种情形都算）。这些轨在产物里
    /// **完全静默**；此前 CLI 只报 `audio-clips(rendered=0 skipped=…)` 的计数，
    /// 不点名是哪条轨。逐轨 `(身份, 轨名)`，按 `project.tracks` 的确定序。
    /// 空 = 有内容的轨全部进了渲染计划（此时 `source_label` 逐字不变）。
    pub unrouted_tracks: Vec<(EntityId, String)>,
    /// ⭐ T-FIX-338：本次渲染里**真的执行了**的插件（`"轨名: 设备名 [乐器|效果器]"`，
    /// 按轨确定序）。空 = 本次没有插件参与渲染（此时 `source_label` 逐字不变）。
    pub plugins_executed: Vec<String>,
    /// ⭐ T-FIX-338／T-FIX-2005373：本次渲染里**没有执行**的外置设备（同形 ＋
    /// `(未执行: 原因)`，原因见
    /// [`yeban_render::plugin_hosting::unhosted_external_devices_for_chain`]：
    /// 未绑定插件／第二台绑定乐器／无源总线轨）。空 = 没有外置设备被跳过。
    /// 第二台及以后**绑定效果器已经进链**，不再出现在本表。
    /// 旁通的设备不在此列（旁通是显式选择，不是装配失败）。
    pub plugins_not_executed: Vec<String>,
    /// ⭐ T-FIX-1144：同轨 sampler 与乐器器件并存时的发声源说明（逐轨一句）。
    /// 空 = 没有并存（此时 `source_label` 与导出报告逐字不变）。
    pub source_coexistence_notes: Vec<String>,
    /// ⭐ T-FIX-721：本次渲染**没有任何可渲染内容**（可渲染轨上既没有 clip，也没有
    /// 采样器绑定）。`true` ⇒ 产物是全静音；字段同时进入 [`crate::export_wav::WavExportReport`]，
    /// 由 CLI／GUI 把"导出为静音"写进回执（⛔ 不再只打在 stderr）。
    ///
    /// 口径与下面那段 `render-empty` 检查**同一个判据**：主总线轨上的 clip 按设计不参与渲染
    /// ⇒ 只有主总线素材也算空；有一条 clip 或一个采样器绑定就为 `false`（⛔ 不误报）。
    pub render_empty: bool,
}

/// 把工程渲染成交错 `f32`：`(样本, 帧数, 音源文案, digest 十六进制)`。
///
/// ⚠ 本入口**没有**资产池、也**不知道工程文件在哪** ⇒ 音频片段被如实跳过并计数
/// （既有判据仍用它；⭐ `#170` 起 `record_wav` 改走 [`render_project_f32_with_assets_under`]，
/// `project_dir = None` 时两者**逐位相同**）。
/// 生产导出（`--export-wav`）走 [`render_project_f32_with_assets`]。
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
///
/// `assets` 的形状就是 `ProjectArchive.assets`。给空切片时与 [`render_project_f32`]
/// 逐位相同（音频片段被跳过并计数）。
///
/// # Errors
///
/// 与 [`render_project_f32_with_plans_under`] 相同（`project_dir = None`、
/// `start_frame = 0` 的默认形态）。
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
/// （任务单 `#168`：相对 SFZ 路径的第一个候选根）。
///
/// `project_dir = None` ⇒ 与 [`render_project_f32_with_assets`] **逐位相同**
/// （相对路径按仓库根 ⇒ cwd 解析）。生产 `--export-wav` 从 `--open` 的路径取父目录传进来，
/// 于是"样本放在工程旁边"在**任意 cwd** 下都读得到。
///
/// # Errors
///
/// 与 [`render_project_f32_with_plans_under`] 相同（`project_dir = None`、
/// `start_frame = 0` 的默认形态）。
/// T-FIX-1144：同轨 sampler 与乐器器件并存时，点名**实际发声源**与被忽略的一方。
///
/// 引擎裁决 `鼓机 ＞ SFZ ＞ 复音`（`yeban-engine::drums` §4.1）：模型允许两者并存，
/// 但被压制的那一路静默不出声 ⇒ 必须在导出报告/界面响亮说明，⛔ 不静默。
/// 单一发声源的工程返回空表 ⇒ 既有回执逐字不变。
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
        // 鼓机判定与引擎侧**同一函数**（键位映射完整的非旁通内置乐器），
        // ⛔ 不在应用侧另写一份名字表。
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
///
/// # Errors
///
/// 工程 / 资产 / 落盘前置条件不成立时返回 [`WavExportError`]。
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
/// 渲染块边界检查置位后立即返回 [`WavExportError::Cancelled`]，⛔ 不写半成品。
///
/// 生产入口只给 WAV 导出 worker 用；录音、MCP 与 CLI 仍走上面那条无取消入口。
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
        // T-FIX-2006354: CLI/非 GUI 入口，无进度接收方 ⇒ None（旧行为）。
        None,
    )
}

/// 路由图里**有音频入边**的非主轨节点（总线推子的落点集合）。
///
/// ⭐ 任务单 `#337`：只数**音频边**。`Sidechain` 是键输入、不搬音频 ⇒ 它不能让一个节点
/// 变成"总线"（否则多一条侧链边就会改变推子相对插入链的位置，进而改变压缩器检波器
/// 看到的电平）。这与 `yeban_render::RenderPlan` 的音频子图是**同一条**边界。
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
/// （任务单 `#168`：相对 SFZ 路径的第一个候选根）。这是本渲染族里带 `plans` 的公开入口 ——
/// `project_dir = None`、`start_frame = 0` 即为最简形态。
///
/// `project_dir = None` ⇒ 相对 SFZ 路径按仓库根 ⇒ cwd 解析（即不指定工程目录的默认行为）。
///
/// ⭐ 第五份报告 B-1（app 侧补齐）：末参 `start_frame` 是**区间渲染起点**
/// （绝对帧）。`0`（全部既有公开入口都传 0）⇒ 从头渲染，行为逐位不变。
/// 大于 0 时透传给 [`RenderOptions::start_frame`]：`execute` 先把每个
/// app 侧音源 `seek_to` 到该帧再出块，`options.frames` 是**从该帧起**的
/// 输出帧数。跨起点的音符由引擎音源预滚追补、与全程同段一致，起点前
/// 已结束内容的尾音不带入、效果与平滑器冷启动（语义与 render
/// 侧 `coldStart` 回显同一条）；音频片段按绝对帧寻址，出它在区间内的
/// 部分。本参数只供内部与判据使用，⛔ 没有 CLI／UI 入口。
///
/// # Errors
///
/// 与 [`render_project_f32`] 相同，外加：
/// * [`WavExportError::Sfz`]：模型链条里某个 SFZ 文件**读不到 / 文本非法**（⛔ 不静默回退）；
///   缺**部分样本**不算失败（该区域静音并计数，见 [`crate::sfz_load::decode_sfz_plan`]）；
///   缺**全部**样本且与排程音符重叠 ⇒ 同样明确拒绝（T-FIX-1125）；
/// * "相对路径在全部候选根下都找不到"时的 [`WavExportError::Sfz`]
///   （原文逐字带"试过：⟨根1⟩／⟨根2⟩／⟨根3⟩"）。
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
    // ⭐ B-1（app 侧补齐）：区间渲染起点（绝对帧）；语义见函数文档。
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
    )
}

/// 与 [`render_project_f32_with_plans_under`] 相同，但额外接受取消令牌。
///
/// 区间导出的预检/落盘共用这条入口；`None` ⇒ 与公开入口逐位相同。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_project_f32_with_plans_under_cancellable(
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
    )
}

/// 工程里是否有会走进程外隔离的外部插件（乐器或效果器绑定）。
///
/// 与渲染路径同一条判据：`hosted_instrument_index` 命中或任一
/// `hosted_effect_indices` 命中才谈得上"实例活在子进程"；没有绑定的工程不需要
/// 预检，导出字节逐位不变。
fn project_has_isolated_plugins(project: &YebanProjectV1) -> bool {
    project.tracks.values().any(|track| {
        plugin_hosting::hosted_instrument_index(track).is_some()
            || !plugin_hosting::hosted_effect_indices(track).is_empty()
    })
}

// 内部唯一实现：比公开入口多一个取消令牌；参数都是已装配好的输入，拆结构体
// 只会把公开入口的签名一起改掉，得不偿失。
#[allow(clippy::too_many_arguments)]
fn render_project_f32_with_plans_under_impl(
    project: &YebanProjectV1,
    options: WavExportOptions,
    sfz: Option<(
        std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
        Option<PathBuf>,
    )>,
    assets: &[(AssetHash, Vec<u8>)],
    plans: BTreeMap<EntityId, yeban_engine::sfz_instrument::SfzPlan>,
    project_dir: Option<&Path>,
    // ⭐ B-1（app 侧补齐）：区间渲染起点（绝对帧）；语义见函数文档。
    start_frame: u64,
    cancel: Option<Arc<AtomicBool>>,
    // ⭐ T-FIX-2006354：逐块进度回调（`Some` 时每块上报已处理帧数；`None` ⇒ 旧行为）。
    progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<RenderProjectOutput, WavExportError> {
    // ⭐ `#168`：唯一的解析上下文（工程目录 ⇒ 仓库根 ⇒ cwd）。
    let sfz_roots = match project_dir {
        Some(dir) => crate::sfz_load::SfzRoots::under_project(dir),
        None => crate::sfz_load::SfzRoots::none(),
    };
    if options.frames == 0 {
        return Err(WavExportError::Empty("请求的帧数为 0".to_owned()));
    }
    // T-FIX-2003144：导出侧的信号映射只覆盖单声道（1）与立体声（2）。
    // 源侧 `audio_clip::channel_gain` 只读声道 0/1，`TrackPan` 级把 `channel >= 2`
    // 清零 ⇒ 旧实现虽然能按 `frames * channels` 分配并写 N 声道 WAV，但第 3 声道
    // 起恒为静音，却仍返回成功。这里在任何引擎装载/分配/落盘之前响亮拒绝，
    // ⛔ 不再产出“额外声道全静音”的容器。
    if options.channels > 2 {
        return Err(WavExportError::Render(format!(
            "声道数是 {}；本应用只支持单声道或立体声导出，额外声道没有信号映射",
            options.channels
        )));
    }
    // ⭐ T-FIX-2004125：含外部插件的工程，导出与 GUI 装载**共用同一句**隔离预检。
    // 平台没有共享内存后端（或探针定位不到）⇒ 在计划编译/任何渲染之前响亮失败，
    // ⛔ 不先把"已装载"记在工程里、等渲染到一半才以 exit 5 失败；仍不回退进程内。
    if project_has_isolated_plugins(project)
        && let Err(error) = yeban_plugin_host::isolated::isolation_preflight()
    {
        return Err(WavExportError::Plugin(format!(
            "插件装载失败（进程外隔离，未回退进程内）: {error}"
        )));
    }
    // ⭐ `#296`：**总线节点**（路由图里**有入边**的非主轨）。它们的推子从
    // **源侧**搬到 `RenderPlan` 的**输出级**（插入链之后），这样推子乘的是
    // "自有音源 ＋ 入边求和"整条通道，而不是只乘自己的那一份。
    //
    // 口径与计划的剪枝同解：任何一条**音频**入边的源只要能到达这个节点，就能经它到达
    // master ⇒ 两端都会被保留。因此"图里有音频入边"＝"计划里 `incoming` 非空"。
    //
    // ⭐ 任务单 `#337`：`Sidechain` 边**不搬音频** ⇒ 它**不能**让目的节点变成"总线"。
    // 否则同一份工程只因为多了一条侧链边，推子就从源侧搬到输出级（推子在插入链之前
    // vs 之后）⇒ 会改变压缩器检波器看到的电平 ⇒ "加侧链 vs 去掉侧链"的母带不再相同。
    // 这与 `RenderPlan` 的音频子图是**同一条**边界（`edge.kind != Sidechain`）。
    let bus_nodes = audio_bus_nodes(project);
    // ---- 0. 引擎装载（**慢路径校验先行**：引擎文档要求先做慢路径校验，再进入渲染循环）----
    //
    // 为什么提前：`arm_from_snapshot` 在**没有可武装的轨/音色/鼓**时返回 `NoMasterBus`；
    // 它是"这个工程能不能用引擎渲染"的判定，理应在计划编译与任何 I/O 之前发生
    // ⇒ 失败时一个字节都不会落盘，也不会先被计划层的次生错误（例如"没有注册样本源"）掩盖。
    // 带 SFZ ⇒ 走 SFZ 音源（⛔ 不需要引擎快照；SFZ 自己的解析在离线路径里做）。
    let mut sfz_decoded: Vec<(EntityId, crate::sfz_load::SfzDecodeReport)> = Vec::new();
    let snapshot = if options.use_engine_source && sfz.is_none() {
        // ⭐ `#296`：总线轨的推子改由计划的**输出级**乘 ⇒ 快照投影时把它们的
        // `volume_db` 置 0（⛔ 不动 `mute`/`solo`：可闻门仍在源侧），否则自有音源
        // 会被乘两次。没有总线节点的工程**不 clone**（默认路径零改动）。
        let bus_snapshot_project;
        let snapshot_source = if bus_nodes.is_empty() {
            project
        } else {
            bus_snapshot_project = {
                let mut copy = project.clone();
                for node in &bus_nodes {
                    if let Some(track) = copy.tracks.get_mut(node) {
                        track.volume_db = 0.0;
                    }
                }
                copy
            };
            &bus_snapshot_project
        };
        // ⭐ T-FIX-1439：离线导出必须读工程的 `tempo_map`（与 MCP `render_master`
        // 走同一个 `from_project_with_tempo`），⛔ 不再用恒定 BPM 的 `from_project`
        // —— 否则变速点之后的 CPU/MIDI 音符全部按旧速度落点。空表时该入口与
        // `from_project` **逐位相同**（`EngineSnapshot` 的契约），旧行为不回归。
        let snapshot =
            EngineSnapshot::from_project_with_tempo(snapshot_source, 1, &snapshot_source.tempo())
                .map_err(|error| WavExportError::Engine(error.to_string()))?;
        // ⭐ ⭐ **本单接线（`#79`）**：`TrackV3.sampler` 已经在快照里是"待摊平项"
        //    （`#78`，引擎⛔ 不读盘）⇒ 控制侧（**这里**，允许 I/O 与分配）把它走完六步，
        //    `with_sfz` 注入摊平表（并取代待摊平项）。失败 ⇒ `Sfz` 错误（⛔ 不静默）。
        let (snapshot, decoded) = crate::sfz_load::arm_pending_sfz(
            snapshot,
            options.sample_rate as f32,
            plans,
            sfz_roots,
        )
        .map_err(|error| WavExportError::Sfz(error.to_string()))?;
        sfz_decoded = decoded;
        // ⭐ **未命中音符统计**（默认不能静默）：摊平表已进快照 ⇒ 逐轨数
        //    工程音符里打不中任何 region 的个数并回填解码报告；CLI 导出
        //    据此产响亮告警行（`SfzDecodeReport::unmatched_notes_line`）。
        //    在此之前这类音符**完全静默** —— SSO 鼓组八度错位时 60/61/62
        //    全部打空、导出全程静音而报告一个字都没有。
        for (track_id, report) in &mut sfz_decoded {
            if let Some(plan) = snapshot.sfz_plan(track_id) {
                let (count, pitches) = count_unmatched_notes(project, *track_id, plan.prepared());
                report.unmatched_note_count = count;
                report.unmatched_note_pitches = pitches;
            }
        }
        // ⭐ 快照以 `Arc` 共享给逐轨音源：`render_track` 只**借用**里面的摊平表
        //    （⛔ 不 clone PCM —— 与实时路径同一条纪律）。
        let snapshot = std::sync::Arc::new(snapshot);
        // ⭐ **慢路径校验只做一次**，且必须在这里做：武装是**逐源**发生的，
        // 而"没有任何可渲染轨"时一个源都不会被造出来 ⇒ 引擎的 `NoMasterBus` 裁决会被
        // 计划层的次生错误（"没有注册样本源"）掩盖（本机实测：清空轨道表时正是这样）。
        // ⇒ 用一个**探针引擎**先武装一次，让"能不能用引擎渲染这个工程"的判定发生在
        //   计划编译与任何 I/O **之前**（引擎文档要求先做慢路径校验）。
        let mut probe = SynthEngine::new(snapshot.sample_rate());
        probe
            .arm_from_snapshot(&snapshot)
            .map_err(|error| WavExportError::Engine(error.to_string()))?;
        Some(snapshot)
    } else {
        None
    };

    // ⭐ 任务单 `#302`：限制器开启时要**多渲 33 帧**，用于补偿它自己的前瞻延迟
    // （丢前 33 帧之后输出长度与时间轴都不变）。默认关 ⇒ 逐字节不变。
    let render_frames = if options.limiter {
        options
            .frames
            .saturating_add(u64::try_from(LOOKAHEAD_SAMPLES).unwrap_or(0))
    } else {
        options.frames
    };
    let options_render = RenderOptions {
        frames: render_frames,
        // ⭐ B-1（app 侧补齐）：区间起点透传（0 ⇒ 旧行为逐位不变）。
        start_frame,
        sample_rate: options.sample_rate,
        channels: options.channels,
        seed: options.seed,
        // ⭐ 审评 2026-10-31（P1-1）：CLI `--render-threads` 透传；`None` ⇒ 多线程默认。
        threads: options.threads,
        ..RenderOptions::default()
    };

    // ---- 1. 编译计划（图与 master 都来自工程本身，⛔ 不猜）----
    //
    // ⭐ 任务单 `#244`：离线导出与 MCP（`yeban-mcp/src/domain/render.rs:2020`）走
    // **同一条生产装配** —— 延迟表与插入链都从同一份 `TrackV3.devices` 投影：
    //
    // - [`track_latencies`] 是 `DeviceDefinition::latency_samples` 的**唯一累加处**
    //   （[ARCH-PDC-001]；旁通设备不计入 ⇒ 旁通 = 没有那台设备）；
    // - [`project_inserts_with_forced_instances`] 是"设备链 → 插入链"的**唯一转换器**
    //   （EQ / Freeverb / 卷积；`#266` 起带"强制实例化通道条"、`#293` 起带"强制实例化
    //   Freeverb/卷积"的编译期开关），`yeban-render/tests/insert_chain.rs` 与 MCP 都在用它
    //   ⇒ ⛔ 这里不写第二份。
    //
    // 修前这里调 `RenderPlan::compile(...)`，它内部等价于传**两张空表**
    // （`crates/yeban-render/src/render.rs:439` 的 `&BTreeMap::new()`）⇒ 用户装的
    // EQ / 混响 / 卷积**完全不进导出**（`#226`／`#240` 登记的口径）。
    let latencies = track_latencies(&project.tracks, options.sample_rate);
    // ⭐ 任务单 `#266`/`#293`：有**非恒等** `DeviceParam` 泳道的轨，对应器件被**强制
    // 实例化**（通道条：`effective_strip` 在全恒等参数下也返回 `Some`；Freeverb/卷积：
    // 静态 `wet = 0` 时 `is_active()` 为假，但块边界仍需有器件可改）。扫描器与 MCP 的
    // `yeban_render_master` 共用同一份（`yeban_render::automation`），
    // ⛔ 本层不复制"哪些泳道/哪一族"的判定。
    let device_automations = device_param_automations(project, options.sample_rate);
    let forced = forced_insert_instances(&device_automations);
    let inserts = project_inserts_with_forced_instances(
        &project.tracks,
        options.sample_rate,
        project.bpm,
        &forced,
    );
    let mut plan = RenderPlan::compile_with_latencies_and_inserts_and_phase(
        &project.routing_graph,
        project.master_bus_track_id,
        options_render,
        &latencies,
        &inserts,
        &project_phase_align(&project.tracks),
    )
    .map_err(|error| WavExportError::Render(error.to_string()))?;

    // ⭐ 任务单 `#303` / `#309`：**会执行压缩**的轨（pre-pan tap 的唯一判据）。
    // 与 MCP 的 `yeban_render_master` 共用**同一份**
    // `compressing_nodes_with_lanes` —— 静态投影（`InsertChain::compresses_statically()`
    // 同解的 `statically_compressing_nodes`）∪ **非恒等 `compressor_enabled` 泳道**。
    // ⭐ `#308` 的缺陷：只看静态位 ⇒ 静态关的压缩器被泳道 `0 → 1` 打开时，声相仍
    // 留在源侧、检波器落到声相之后（`GR` 随 pan 变，Δ = `+0.515761 dB`）。
    // ⛔ 本层不复制"哪些参数算压缩"的判定。
    let compressing = compressing_nodes_with_lanes(&project.tracks, &device_automations);

    // ---- 1b. ⭐ 发送增益自动化（`SendGain`，任务单 `#256`）----
    //
    // 落点是**这条路由边的入边归约**（`RenderPlan::render_node`），因此与 MCP 的
    // `yeban_render_master` 共用同一份求值/平滑实现（`yeban_render::automation`）。
    // 没有 `SendGain` 泳道的工程一个计划槽都不改 ⇒ 产物逐字节不变。
    for automation in send_gain_automations(project, options.sample_rate).into_values() {
        plan.attach_send_automation(automation);
    }

    // ---- 1c. ⭐ 设备参数自动化（`DeviceParam`，任务单 `#266`）----
    //
    // 落点是**该节点的插入链运行态**（`InsertRuntime::apply_device_params`，块边界
    // 一次对应器件的 `set_params`）。恒等泳道也挂（`value_at_block` 返回 `None`，
    // 一个参数都不改）；没有设备参数泳道的工程一个槽都不改 ⇒ 产物逐字节不变。
    for automation in device_automations.into_values().flatten() {
        plan.attach_device_param_automation(automation);
    }

    // ⭐ 侧链键输入（v1）：与 MCP 的 `yeban_render_master` 同一挂接点 —— 主计划
    // 编译好、设备泳道挂好之后，武装集合 `compressing` 挂接键路由（求值规则见
    // `RenderPlan::attach_key_armed_nodes`）。没有侧链边的工程不改任何计划槽 ⇒
    // 产物逐字节不变。
    plan.attach_key_armed_nodes(&compressing);
    // ⭐ 逐件＋侧链期 4：lane 级侧链边与 MCP 同一挂接点、同一解析规则。
    plan.attach_lane_key_routes(&lane_key_layouts(project, options.sample_rate));

    // ---- 1d. ⭐ 输出级（任务单 `#296` ＋ B2）：总线推子 / 声相 / mute / solo ＋ 主总线声相 ----
    //
    // 与 MCP 的 `yeban_render_master` **同一份** `RenderPlan::attach_output_stage`：
    // - **总线轨**（有入边的非主轨）挂
    //   ① 推子（静态 `track_gain_of` ＋ 可选的 `TrackVolume` 自动化）——`track_gain_of`
    //      已经含 `mute`/`solo`/`solo_safe` 门，因此静音/独奏是**整条总线** ×0；
    //   ② 声相（静态 `pan`，或有非恒等 `TrackPan` 泳道时挂自动化、静态关成中心）；
    //   落点都是插入链之后。源侧推子已在 `snapshot` 投影／三个源分支里被置成 1.0
    //   （`mute`/`solo` 门保留），声相也关掉（见 2a-pre）⇒ **不会乘两次**；
    // - **主总线**挂声相（既有等功率曲线 ＋ `centered_pan_gains` 的中心规则）；
    //   `TrackPan` 非恒等时静态声相被关掉，改由执行之后乘绝对左右增益（`#257` 纪律）。
    //
    // 没有总线 / 中性总线 / `master.pan == 0` 的工程：输出级是恒等 ⇒
    // `render_node` 的最后一级一个样本都不碰 ⇒ 默认路径逐位不变。
    let any_solo = project.any_solo_excluding_master();
    let pan_law = PanLaw::from_model(project.audio_config.pan_law);
    // ⭐ B2：总线的声相自动化与源轨共用**同一份**扫描器（`pan_automations`），
    // 但落点不同 —— 总线在输出级（整条通道），源轨在源输出之后。这里先建全表，
    // 总线取走自己那一份；源侧的表在 2a-pre 再把总线剔掉。
    let all_pan_automations = pan_automations(project, options.sample_rate);
    for &node in &bus_nodes {
        let Some(track) = project.tracks.get(&node) else {
            continue;
        };
        let mut stage = OutputStage::new().with_gain(track_gain_of(project, node, any_solo));
        if track
            .automation_lanes
            .keys()
            .any(|target| matches!(target, yeban_model::AutomationTarget::TrackVolume { .. }))
            || macro_cascade_reaches(
                project,
                &yeban_model::AutomationTarget::TrackVolume { track_id: node },
            )
        {
            stage = stage.with_gain_automation(TrackGainAutomation::new(
                project,
                node,
                options.sample_rate,
            ));
        }
        // ⭐ B2a：总线声相 —— 静态 `pan` 与 `TrackPan` 泳道**同一处**落点。泳道非恒等
        // 时静态声相关掉（`pan = 0` ⇒ `(1,1)`），由自动化逐块乘绝对左右增益；否则
        // 静态 `pan` 乘在**整条总线**（自有源 ＋ 入边）上。
        let bus_pan = all_pan_automations.get(&node).filter(|a| !a.is_identity());
        let static_pan = if bus_pan.is_some() { 0.0 } else { track.pan };
        stage = stage.with_pan(static_pan, |pan| pan_gains(pan, pan_law));
        if let Some(automation) = bus_pan.cloned() {
            stage = stage.with_pan_automation(automation, move |pan| pan_gains(pan, pan_law));
        }
        // 不在保留子图（不可达）⇒ 返回 false；本层不改任何东西。
        plan.attach_output_stage(node, stage);
    }
    let mut master_pan_automation: Option<TrackPanAutomation> = None;
    if let Some(master) = project.tracks.get(&project.master_bus_track_id) {
        let automation = TrackPanAutomation::new(project, master.id, options.sample_rate);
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
        // ⭐ 母带链序修复（与 MCP `yeban_render_master` 同一条）：主总线**推子**
        // （静态 `volume_db`/`mute` ＋ `TrackVolume` 泳道）挂**输入级** ——
        // 求和之后、插入链（含限幅器）之前。修复前推子在第 3b 步、执行之后
        // 乘整段输出，限幅器被排到推子之前 ⇒ 推子 > 0 dB 直接削波。
        // 恒等（0 dB ＋ 泳道恒等 ＋ 未 mute）⇒ `render_node` 一个样本都不碰，
        // 无推子增益的工程逐位不变。
        let master_gain = if master.mute {
            0.0
        } else {
            db_to_linear(master.volume_db)
        };
        plan.attach_input_stage(
            master.id,
            InputStage::new()
                .with_gain(master_gain)
                .with_gain_automation(TrackGainAutomation::new(
                    project,
                    master.id,
                    options.sample_rate,
                )),
        );
    }

    // ⭐ 任务单 `#303`：**pre-pan tap** —— 会执行压缩的**纯源轨**把声相搬到输出级。
    //
    // 实时的检波器在**声相之前**（`crates/yeban-engine/src/rt.rs:1857-1867` →
    // `:1888-1903`：插入 → PDC → 声相）。离线侧纯源轨的声相原本在源里（下面三个源
    // 分支与音频片段的增益），那会让压缩器看到**声相之后**的电平。这里给这些轨挂一个
    // **只含声相**的 [`OutputStage`]（`render_node` 里在插入链之后执行），并在下方把
    // 源侧声相关掉（`suppress_static_pan`）⇒ 插入点与实时同序。
    //
    // 边界（⛔ 不是"所有轨都搬家"）：只对 `compressing` 生效 ⇒ 没有压缩参数的工程
    // **一个落点都不改**（逐字节不变）。总线/主总线不在这里 —— 它们的声相本来就在
    // 输出级，插入点一直就在声相之前。
    for &node in &compressing {
        if bus_nodes.contains(&node) || node == project.master_bus_track_id {
            continue;
        }
        let Some(track) = project.tracks.get(&node) else {
            continue;
        };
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

    // ---- 2. 每条非 master 轨道一个源 ----
    //
    // 默认走**引擎乐器**：先投影快照（`EngineSnapshot::from_project`），再按轨武装
    // （`arm_from_snapshot`，与实时路径同一条装配序列）。任何一步失败都在**落盘之前**返回
    // ⇒ 不留半成品。`use_engine_source = false` 时用最小音源（判据的对照 + 极端回退）。
    // 计划**自己**的节点表是唯一权威：`RenderPlan::nodes()`（图里存在但不可达的节点会被剪枝，
    // 给它塞源会得到"节点 … 不在渲染计划里（未知或被剪枝）" —— 本机实测踩过两次）。
    //
    // ⭐ 任务单 `#240`（Logic Pro 的通道条语义）：**每一条非主总线轨都注册自己的源**，
    // 包括有入边的 `AuxReturn`。Logic 的通道条只有一种形状：
    // `输入端求和（送进来的 send ＋ 自己的音源输出）→ 插入链 → 输出`
    // ⇒ "总线既有自己的音源、又接别处的发送"是常态，两路相加。
    //
    // 历史：`#237` 曾把"有入边的 `AuxReturn`"从源表里**拿掉**（`aux_return_is_a_bus`），
    // 因为当时的 `RenderPlan::execute` 拒绝"源 ＋ 入边"（`RenderError::SourceOnBusNode`
    // ⇒ 逐字"节点 … 有入边, 不能注册样本源"），于是 aux 的采样器被整个跳过。
    // 本单在渲染器里定义了那个缺失的语义（源进输入端、与入边同权相加），因此这层
    // 绕法**不再需要**：aux 既注册源，也仍然接受入边。
    //
    // ⚠ `Sidechain`（任务单 `#337`）：侧链边**不是音频边** —— 它是键输入的数据形态。
    // 侧链键输入（v1）：`RenderPlan` 不把侧链边放进 `incoming`（仍不搬音频），但
    // `attach_key_armed_nodes` 按目的武装 / 源在保留子图 / 源层号 ≤ 目的层号（同层按拓扑序求值，成环边整组落选） /
    // 每目的边身份升序第一条合格边，把键信号送进目的压缩器的检波器；侧链的目标
    // 节点只按"自己有没有真正的音频入边"参与源/总线判定。未求值的侧链边仍保留为
    // "声明了、尚未求值"的数据（MCP 的 `yeban_render_master` 响应里如实报
    // `sidechainEdgesDeclaredWithoutKeyInput`），⛔ 不再把源材料悄悄加进目的轨。
    let renderable: Vec<EntityId> = plan
        .nodes()
        .into_iter()
        .filter(|id| *id != project.master_bus_track_id && project.tracks.contains_key(id))
        .collect();
    // ⭐ **未入路由图音轨**点名（与 MCP `render_master` 的 `unroutedTracks` 预警
    //    同一判据）：`renderable` 是计划剪枝后的节点集 ⇒ 身份不在里面的有内容轨
    //    在产物里完全静默。此前它们连 `audio-clips(skipped=…)` 都不进（片段解析
    //    循环只遍历 `renderable`），计数与点名双缺。⛔ 只读读数，不动样本；
    //    孤儿集为空时 `source_label` 与产物逐字不变（见函数末尾的追加点）。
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
    // ⭐⭐ **空轨不建源**（内存缺陷修复）。
    //
    // 修前：`renderable` 是"计划里的**全部**非主总线节点"，源表对它们一视同仁 ⇒
    // 一条**没有任何 clip、也没绑采样器**的轨照样建一个 `AudioSource` —— 引擎音源
    // 那台 `SynthEngine`（每源一份，1024 槽 × 每槽 `DrumMachine<16>` ＋ `PolySynth`
    // ＋ `SfzVoicePool`）≈ 32 MiB **一条**。这是"轨数 × 32 MiB"的常量开销，
    // 与工程长度无关：
    //
    // | 工程 | 非 master 节点 | 单次整曲渲染峰值 |
    // |:--|--:|--:|
    // | 79 轨（7 条有声） | 78 | 3.33 GB |
    // | 同工程剪掉空轨 | 7 | 1.05 GB |
    // | 内置演示工程 | — | 0.40 GB |
    //
    // 于是 `--export-stems`（N+1 次渲染）与 `--export-song-overview-html`
    // （母带 1 次 ＋ 逐源轨各 1 次）在一个进程里双双撞 8 GB cgroup 上限，
    // `exit=137` 且没有 traceback。
    //
    // 判据与 `#311` 的 `has_content`（下面那个块）**完全同一条**：一条 MIDI 轨只要
    // **没有 clip 也没有采样器**，就没有任何能产生样本的东西 —— 引擎音源只会输出
    // 静音，SFZ 源没有音符可放，最小音源同理。节点本身**仍然留在计划里**（求和、
    // 发送、插入链、自动化照样参与），只是不再配一台"确定输出 0"的源
    // ⇒ 音频逐位不变，省掉的是纯开销。
    //
    // ⚠ 只筛 `clips` / `sampler` 两样，⛔ 不把 `devices`、发送、自动化算进判据：
    // 那些是**节点**行为，与"这条轨会不会出声音"无关；把它们算进来会让
    // "挂了混响的空 aux" 掉源，而那台混响仍要给别的轨处理。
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
    // ⭐⭐ **"空渲染"必须说出来**（任务 `#311`）。
    //
    // 修前：`renderable` 静默排掉主总线轨（那是**对的** —— 总线不产生素材），但如果工程的
    // 素材恰好**全在**主总线轨上（导入的工程、手改过的 `.yeban`、把 clip 拖错轨），
    // 导出会**成功**、`exported-wav:` 一切正常、拿到一条**全静音**的带子。
    // 这不是假设：一次编曲里我先怀疑了音色、采样率、包络，最后才发现素材挂错了轨。
    //
    // ⇒ 只在"**可渲染轨上真的什么都没有**"时报（有一条 clip 或一个采样器绑定就不报，
    //    ⛔ 不出假警）。
    let has_content = renderable.iter().any(|id| {
        project
            .tracks
            .get(id)
            .is_some_and(|track| !track.clips.is_empty() || track.sampler.is_some())
    });
    let render_empty = !has_content;
    if render_empty {
        let master_clips = project
            .tracks
            .get(&project.master_bus_track_id)
            .map_or(0, |track| track.clips.len());
        crate::etr!(
            "render-empty: 可渲染轨上没有任何 clip 或采样器（主总线轨上有 {} 个 clip，\
             按设计**不参与渲染**）—— 导出会是全静音。请检查素材是否挂在了主总线轨上。",
            master_clips
        );
    }
    // ⭐ T-FIX-1125：模型 SFZ 链条的「全静音轨」拒绝（1049 口径的 CLI 接线）。
    //
    // 判定点在这里（计划已编译、`renderable` 已知）⇒ 未入图轨（产物里本来就
    // 不发声）⛔ 不误伤；拒绝发生在任何落盘之前（WAV 由调用方在返回后才写）。
    // `--sfz` 旁路与最小音源不走模型链条（`sfz_decoded` 为空 ⇒ 循环零次）；
    // 旁路读不到样本时回退内存正弦（本来就出声），不在本单范围。
    // 录音侧（`record_wav`）与内嵌装配走同一条核心 ⇒ 同一条拒绝（缺轨的
    // 录音与缺轨的导出是同一个错）。
    for (track_id, report) in &sfz_decoded {
        if !renderable.contains(track_id) {
            continue;
        }
        let Some(plan) = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.sfz_plan(track_id))
        else {
            continue;
        };
        let matched = count_matched_notes(project, *track_id, plan.prepared());
        let Some(track) = project.tracks.get(track_id) else {
            continue;
        };
        if let Some(error) = sfz_silent_track_refusal(&track.name, report, matched) {
            return Err(error);
        }
    }
    // ---- 2a-pre. ⭐ `TrackPan` 自动化（任务单 `#257`）----
    //
    // 两个导出的**同一份**扫描器（`yeban_render::automation::pan_automations`）。
    // 有**非恒等**泳道的轨才进这张表：源侧静态声相在下面三个分支与音频片段里被
    // 关掉（`pan = 0` ⇒ `(1, 1)`，乘上去逐位恒等），改由一个
    // [`AutomationPan`] 门在**源输出之后**乘自动化位置对应的绝对左右增益 ——
    // 与静态声相**同一条**曲线（[`crate::audio_clip::track_pan_gains`]）。
    // 恒等（没有泳道 / 关掉 / 空泳道 / 处处等于静态 `pan`）⇒ 这张表里没有它，
    // 源侧静态声相原样保留 ⇒ 产物逐字节不变。
    //
    // ⭐ B2：有入边的总线轨**不进**这张表 —— 它们的声相在**输出级**（整条通道），
    // 而不是只乘自有源。`pan_gates` 只留源轨的自动化；总线那份已在 1d 取走。
    let mut pan_gates: BTreeMap<EntityId, TrackPanAutomation> = all_pan_automations;
    pan_gates.retain(|track_id, _| !bus_nodes.contains(track_id));
    // ⭐ 任务单 `#303`：会压缩的纯源轨，声相自动化也搬到输出级（见 1d-2 的 pre-pan tap）；
    // 留在源侧会被乘两次，而且会把检波器推到声相之后。
    pan_gates.retain(|track_id, _| !compressing.contains(track_id));
    pan_gates.retain(|_, automation| !automation.is_identity());
    // ⭐ B2：总线轨的静态声相**一律**在输出级乘（整条通道），源侧必须关掉，否则
    // 自有源会被乘两次；源轨只在"有非恒等 `TrackPan` 泳道"时关（`#257` 纪律）。
    // ⭐ `#303`：会压缩的纯源轨同样把声相交给输出级（pre-pan tap）。
    let suppress_static_pan = |track_id: EntityId| {
        bus_nodes.contains(&track_id)
            || pan_gates.contains_key(&track_id)
            || compressing.contains(&track_id)
    };
    // ⭐ T-FIX-338：插件执行收据（loaded 与 executed 分开报）—— 已执行的行
    //    （`"轨名: 设备名 [乐器|效果器]"`）与未执行的行（同形 ＋ `(未执行: 原因)`），
    //    由下面的引擎分支（乐器）与 2b-ter（效果器）分别填，最终进
    //    `RenderProjectOutput` 与 `WavExportReport`。
    let mut plugins_executed: Vec<String> = Vec::new();
    let mut plugins_not_executed: Vec<String> = Vec::new();
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    // ⭐ T-FIX-2003195：`--sfz` 旁路里**回退成正弦**的条目（`sample=` 原文 ＋ 原因）。
    //    与摊平表那条腿的 `silent_region_count` 是同一批缺文件的两个读数：那里静音、
    //    这里出声（正弦）⇒ 两个数都要进回执。空 = 没有回退（回执逐字不变）。
    let mut sfz_fallback_sine: Vec<(String, String)> = Vec::new();
    let mut source_label: String = if let Some((instrument, sfz_path)) = sfz.as_ref() {
        let mut labels: Vec<String> = Vec::new();
        // ⭐ **轨增益门**（推子 × 静音/独奏）：`any_solo` 与引擎同口径（扫全部非主总线轨；主控 solo 忽略）。
        // ⚠ 这段必须在这里算：SFZ 分支**不建引擎快照**（见上面的 `snapshot` 判据），
        // 因此拿不到 `NoteSchedule::track_gain`；改调**同一个** `track_gain_scale` 就不会分叉。
        let any_solo = project.any_solo_excluding_master();
        // ⭐ **region 级样本表：全工程只建一次**（任务 `#310`）。
        //    逐轨各建一次会把每个采样解码 N 遍（79 轨 × 212 个鼓采样 ⇒ OOM，
        //    实测 `exit=137`）；共享 `Arc` 之后 PCM 全进程一份。
        let shared_samples = sfz_path
            .as_ref()
            .map(|path| crate::sfz_load::build_region_samples(instrument, path))
            .transpose()
            .map_err(|error| WavExportError::Sfz(error.to_string()))?;
        // ⭐⭐ **读不到的采样必须说出来**（任务 `#311`）。
        //
        // 修前这里什么都没有：`build_region_samples` 静默回退 440 Hz 正弦，导出照常成功，
        // 用户只听到"音色完全不对"。一次真实排查里我先怀疑了音源、采样率、包络三条错路。
        // ⇒ 现在逐条报到 stderr（`sample-missing:` 前缀，与 `loaded-sfz:` 同族的机器可读行），
        //    并给出**上限**（坏掉一百个采样时不要刷屏 —— 剩下的只报条数）。
        //
        // ⭐ T-FIX-2003195：**同一份失败清单还要进回执**。stderr 是给盯着终端的开发者的，
        //    而"回执"（`exported-wav:` 行 / `WavExportReport.source`）才是管道与 GUI
        //    读的那一份；修前它在这条路上一个字都没有 ⇒ 同一个缺文件，走 `--sfz` 出声
        //    却没人说"这是正弦"，走模型采样器链却静音（引擎 `NO_SAMPLE`）。两条腿的
        //    **声音**不同是 `R711` 的裁决，**说不说**不该不同。
        if let Some(table) = shared_samples.as_ref() {
            if !table.missing.is_empty() {
                const SHOWN: usize = 10;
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
            // ⭐ T-FIX-2003038：stderr 只是一半 —— 同步产出结构化读数进 `sfz_decoded`，
            // 让 `--sfz` 旁路的 GUI/CLI 导出回执也带 `sfz_missing` 与可见警告。
            // 复用既有报告通道，⛔ 不新造第二套口径；干净旁路（missing 为空）一位不动。
            if let Some(path) = sfz_path.as_ref() {
                sfz_decoded.push((
                    yeban_model::EntityId::default(),
                    crate::sfz_load::bypass_decode_report(path, table, instrument.region_count()),
                ));
            }
            sfz_fallback_sine.clone_from(&table.missing);
        }
        for track_id in sourced.clone() {
            let notes = track_notes_in_frames_checked(project, track_id, options.sample_rate)?;
            // ⭐ `#296`：总线轨的推子改由输出级乘 ⇒ 源侧只保留 `mute`/`solo` 门
            // （`volume_db = 0` 的同一个 `track_gain_scale`），⛔ 不乘两次。
            let track_gain = if bus_nodes.contains(&track_id) {
                track_gain_of_without_fader(project, track_id, any_solo)
            } else {
                track_gain_of(project, track_id, any_solo)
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
                // ⭐ T-FIX-2003195：失败清单跟到**每一条**轨的来源文案上
                //（清单属于共享表，文案是逐轨印的）。
                .with_missing_samples(table.missing.clone()),
                None => crate::sfz_load::SfzTrackSource::new(
                    instrument.clone(),
                    &notes,
                    options.sample_rate as f32,
                    options.channels,
                ),
            }
            // ⭐ 与引擎侧同形（`NoteSchedule::with_track_gain`）：轨增益乘在**乐器层输出之外**。
            // ⭐ `#255`：`--sfz` 旁路也吃**轨声相** —— 值来自 [`crate::audio_clip::track_pan_gains`]
            //    （与引擎乐器路径／MCP 的采样器轨同一条等功率曲线）。
            //    `pan == 0` ⇒ `(1.0, 1.0)` ⇒ 导出字节逐位不变。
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
            // ⭐ `#255`：**采样器轨也乘 pan**。修前这里按 `snapshot.sfz().contains_key`
            // 分流、把绑了采样器的轨钉成 `(1.0, 1.0)`（对齐当时**不应用**声相的 MCP
            // 采样器源）。⭐ `#274`：MCP 的采样器轨也走同一个 `EngineTrackSource` ⇒
            // 分流取消，全部走 [`track_pan_of`]（它内部是 `audio_clip::track_pan_gains`）。
            // `render_track` 输出的是**声相之前**的单声道 ⇒ 在这里注入 pan（`#251` 的落点不变）。
            let pan = track_pan_of(project, track_id, suppress_static_pan(track_id));
            // ⭐ T-FIX-338：首台已装载的插件乐器胜出（与 MCP 同一条 first-source
            //    语义：胜过引擎音色、采样器绑定与逐件链）。加载／激活失败 ⇒
            //    `WavExportError::Plugin` 响亮失败，⛔ 不回退到引擎音色。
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
                .map_err(|error| WavExportError::Plugin(error.to_string()))?;
                plugins_executed.push(plugin_hosting::executed_label(
                    &track.name,
                    &track.devices[index].name,
                    yeban_model::DeviceKind::ExternalInstrument,
                ));
                sources.insert(track_id, Box::new(source));
                continue;
            }
            // ⭐ 逐件链（期 3）：带 `lane_chains` 的轨走分组源（与 MCP 同一份
            //    `LaneSplitSource`），否则走单引擎源 ⇒ 无逐件链的轨逐位不变。
            // ⭐ `Arc::clone` 是**指针复制**（ADR：实时侧只借快照）：摊平表的 PCM 留在
            //    快照里，⛔ 不按源再 clone 一份（见 `EngineTrackSource` 的字段文档）。
            // ⭐ `#251`：`render_track` 输出的是**声相之前**的单声道 ⇒ 在这里注入 pan。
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
                            // ⭐ `#341`：把 `MidiCc` 泳道接成离线探针（无 CC 泳道时内部仍是
                            // `None` ⇒ 输出与接线前逐位相同）。
                            .with_cc(project),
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
                        .with_cc(project),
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
        // ⭐ **轨增益门**（推子 × 静音/独奏）：与 SFZ 分支**同一个** [`track_gain_of`]
        // （⇒ 同一个 `track_gain_scale`）。⚠ 这段必须在这里算：最小音源同样是**整体替换**
        // 引擎音源的旁路（见上面 `snapshot` 判据），拿不到投影期已乘好的那一份。
        let any_solo = project.any_solo_excluding_master();
        for track_id in sourced.clone() {
            // ⭐ `#296`：与 SFZ 分支同一条 —— 总线轨的推子改由输出级乘。
            let track_gain = if bus_nodes.contains(&track_id) {
                track_gain_of_without_fader(project, track_id, any_solo)
            } else {
                track_gain_of(project, track_id, any_solo)
            };
            sources.insert(
                track_id,
                Box::new(
                    NoteToneSource::from_track(project, track_id, options.sample_rate)
                        // ⭐ 与 SFZ 侧同形（`SfzTrackSource::with_track_gain`）：轨增益乘在
                        //    **本源输出之外**；`1.0` ⇒ 跳过乘法、读数逐位不变。
                        .with_track_gain(track_gain)
                        // ⭐ `#251`：与音频片段**同一条**等功率曲线（`pan = 0` ⇒ 恒等）。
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

    // ---- 2a-bis. 空轨：注册**零成本静音源**（见 [`SilentSource`] 的内存注释）----
    //
    // 上面的三个分支都只给 `sourced`（有 clip 或绑了采样器）建源；计划里剩下的
    // 非 master 节点仍要求"有源或有入边"，否则 `RenderPlan::execute` 响亮失败。
    // 这里把它们的源补成静音 —— 不是绕过那条检查，而是如实声明"这条轨什么都不产出"。
    for track_id in renderable.iter().copied() {
        if !sourced.contains(&track_id) && !sources.contains_key(&track_id) {
            let silent: Box<dyn AudioSource> = Box::new(SilentSource);
            sources.insert(track_id, silent);
        }
    }
    // ⭐ T-FIX-721：**只有 Master 的空工程**也要能导出成静音（否则计划层先报
    // `MissingSource(master)`，用户看到的是"导出失败"而不是本单要标注的静音）。
    // `render_empty` 时主总线必然没有任何自有素材；注册零成本静音源后，计划执行
    // 把"这条总线什么都不产出"如实走完，产物仍是全静音，且本单的回执能标注原因。
    // 有内容时⛔ 不加这一步（主总线按设计不产生素材，源表逐字不变）。
    if render_empty && !sources.contains_key(&project.master_bus_track_id) {
        sources.insert(
            project.master_bus_track_id,
            Box::new(SilentSource) as Box<dyn AudioSource>,
        );
    }

    // ---- 2b. 音频片段（`ClipContent::Audio`）叠加 ----
    //
    // 引擎快照把音频片段当静音（`snapshot.rs` 的 `project_schedules` 第 5 条登记），
    // 因此音频摆放必须由**本层**叠加；语义与 MCP 的 `AudioClipSource` 逐条对齐
    // （见 `crate::audio_clip` 的模块文档：帧区间 / 硬切 / 累加 / 增益 / 声道布局）。
    let mut audio_cache = BTreeMap::new();
    let mut audio_skipped: Vec<String> = Vec::new();
    let mut audio_rendered = 0_u64;
    // `#249`：`audio_rendered` 保持 `#241` 的**摆放数**口径；循环展开出的
    // span 数单独计（⛔ 两个口径不混）。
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
            // ⭐ `#296`：总线轨的推子改由输出级乘 ⇒ 片段增益里不带 track volume。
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

    // ---- 2b-ter. 宿主效果器全链（T-FIX-2005373）：按设备表顺序串在轨源输出之外 ----
    //
    // 挂点在音频片段叠加（2b）之后、音量自动化门（2b-bis）之前 ⇒ 全部效果器
    // 处理“乐器＋片段”的求和输出，自动化再乘 effected 的和。
    // 只对 `sourced` 里的轨串（有真源）；无源总线轨的效果器不接（逐台登记）。
    // 未绑定的效果器与未绑定／第二台乐器一律进 `plugins_not_executed`；第二台
    // 及以后**绑定效果器不再进未执行表**（它们真的在链里）。旁通设备不进收据。
    // 任一加载／激活失败 ⇒ `WavExportError::Plugin` 响亮失败，⛔ 不回退干声。
    for track_id in renderable.clone() {
        let Some(track) = project.tracks.get(&track_id) else {
            continue;
        };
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
        let Some(mut base) = sources.remove(&track_id) else {
            continue;
        };
        for index in effect_indices {
            let instance =
                plugin_hosting::load_hosted_effect(track, index).map_err(WavExportError::Plugin)?;
            base = Box::new(
                PluginEffectSource::new(
                    instance,
                    base,
                    track_id,
                    f64::from(options.sample_rate),
                    PLUGIN_MAX_BLOCK,
                )
                .map_err(|error| WavExportError::Plugin(error.to_string()))?,
            );
            plugins_executed.push(plugin_hosting::executed_label(
                &track.name,
                &track.devices[index].name,
                yeban_model::DeviceKind::ExternalEffect,
            ));
        }
        sources.insert(track_id, base);
    }

    // ---- 2b-bis. ⭐ 音量自动化（`TrackVolume`）：每条可渲染轨一个门 ----
    //
    // 挂点与 MCP 的 `TrackSource` 相同：**源输出之后**（引擎乐器 / SFZ / 最小音源
    // ＋ 音频片段三路都已相加），因此自动化对这条轨的全部贡献一视同仁。
    // 恒等的轨**不包**这一层（没有泳道 / 关掉 / 空泳道 / 曲线处处等于静态推子）。
    // ⭐ `#296`：`TrackVolume` 现在有三个落点（与 MCP 同口径）—— 源节点（没有入边，
    // 就是这一层）、总线节点（`RenderPlan` 的输出级，见上面 1d）与主总线（执行之后）。
    // 因此总线轨**不**在这里包门：它的自动化已挂到输出级，包这里会把推子只乘到
    // "自己的源"上（⛔ 漏掉入边求和）。
    // ⭐ `#257`：`TrackPan` 的门**先于**音量门（与静态路径同序：源里的声相 → 音量），
    // 且只在 `pan_gates` 里（非恒等 + 非总线）时才包。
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
        let automation = TrackGainAutomation::new(project, track_id, options.sample_rate);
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

    // ---- 2c. 逐源峰值探针（⭐ `#226`；只读）----
    //
    // ⚠ 必须在**全部源都装配完**（含音频片段）之后套：峰值要涵盖这一条轨真正进母带的
    // 全部贡献。⛔ 探针只读 `out`、不改一个样本（见 [`PeakTap`] 的文档）。
    let mut peak_bits: BTreeMap<EntityId, Arc<AtomicU32>> = BTreeMap::new();
    let mut tapped: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    for (track_id, source) in std::mem::take(&mut sources) {
        let bits = Arc::new(AtomicU32::new(0));
        peak_bits.insert(track_id, Arc::clone(&bits));
        let tapped_source: Box<dyn AudioSource> = Box::new(PeakTap {
            inner: source,
            peak_bits: bits,
        });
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

    // ---- 3. 执行（全部在内存里）----
    let mut output = plan
        .execute_with_progress(tapped, progress)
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

    // ---- 3b. ⭐ 主总线的 `TrackPan` 自动化（推子之后、归一化之前）----
    //
    // ⭐ 母带链序修复：主总线**推子**（静态 `volume_db`/`mute` ＋ `TrackVolume`
    // 泳道）原在本步、执行之后乘整段输出 —— 主总线插入链里的限幅器因此跑在
    // 推子**之前**，推子 > 0 dB 直接削波。现已改挂第 1d 步的计划**输入级**
    // （求和之后、插入链之前），与 MCP `yeban_render_master` 同一条。
    // ⚠ `mute` 与 MCP 同口径：主总线静音 ⇒ 输入级静态增益 `0.0`（全静音）。
    // 本步只剩声相：静态声相已在计划的输出级里乘过；非恒等时它被关掉，
    // 这里乘的是**绝对**左右增益（裁决 B4：推子 → 声相）。声相走等功率曲线
    // （`pan_gains` 逐声道增益恒 ≤ 1.0），留在限幅器之后也不会把样本推过天花板。
    if let Some(automation) = master_pan_automation.as_mut() {
        let channels = options.channels.max(1);
        let frames = output.samples.len() / channels;
        // ⭐ B-1（app 侧补齐）：曲线按**绝对帧**读 ⇒ 区间渲染时
        // 必须从 `start_frame` 起算（写 0 会静默读错一段曲线）。
        automation.apply_pan_block(&mut output.samples, start_frame, frames, channels, |pan| {
            pan_gains(pan, pan_law)
        });
    }

    // ---- 3c. ⭐ 母线限制器（任务单 `#302`；默认关）----
    //
    // 位置与实时腿一致：**主总线推子/声相之后**、量化/抖动之前。器件本身带
    // `LOOKAHEAD_SAMPLES` 帧前瞻延迟 ⇒ 这里做**同一段延迟的补偿**：
    // 上面多渲了 33 帧，限制之后丢掉前 33 帧，输出仍是用户请求的 `options.frames`。
    // 默认关 ⇒ 整段不跑、样本一位不动。
    let mut limiter_reductions = 0u64;
    if options.limiter {
        if options.channels.max(1) != 2 {
            return Err(WavExportError::Render(format!(
                "母线限制器只支持立体声导出（请求的 channels = {}）",
                options.channels
            )));
        }
        let requested = usize::try_from(options.frames).unwrap_or(0);
        let extra = LOOKAHEAD_SAMPLES;
        let total = output.samples.len() / 2;
        if total < requested + extra {
            return Err(WavExportError::Render(format!(
                "限制器补偿需要 {requested} + {extra} 帧，计划只给出 {total} 帧"
            )));
        }
        let mut left = Vec::with_capacity(total);
        let mut right = Vec::with_capacity(total);
        for pair in output.samples.as_chunks::<2>().0 {
            left.push(pair[0]);
            right.push(pair[1]);
        }
        let mut limiter = BusLimiter::new();
        let mut offset = 0usize;
        while offset < total {
            let frames = (total - offset).min(128);
            limiter.process_stereo(
                &mut left[offset..offset + frames],
                &mut right[offset..offset + frames],
            );
            offset += frames;
        }
        limiter_reductions = limiter.reduction_count();
        let mut limited = Vec::with_capacity(requested * 2);
        for frame in 0..requested {
            limited.push(left[extra + frame]);
            limited.push(right[extra + frame]);
        }
        output.samples = limited;
        output.frames = options.frames;
    }

    // 主总线声相自动化与母线限制器是**执行之后**才乘的，而 `RenderOutput::digest`
    // 在 `execute` 里就按当时（未乘声相自动化）的样本算好了。
    // `RenderProjectOutput::digest` 的文档是
    // “渲染输出的位级摘要” ⇒ 对**最终**样本重算，否则摘要与 `samples` 分叉。
    // （主推子已在计划内乘，摘要本来就含它；本行对推子是幂等重算。）
    output.digest = RenderOutput::digest_of(&output.samples);

    // 渲染结束后取回读数：⛔ 此后一个样本都不再改（只生成报告字段）。
    let source_peaks: Vec<(EntityId, f32)> = peak_bits
        .iter()
        .map(|(track_id, bits)| (*track_id, f32::from_bits(bits.load(Ordering::Relaxed))))
        .collect();

    // ---- 4. 逐个样本量化（TPDF 抖动；位深 24 bit 整数 PCM）----
    let mut digest = String::with_capacity(output.digest.len() * 2);
    for byte in &output.digest {
        use core::fmt::Write;
        let _ = write!(digest, "{byte:02x}");
    }
    // ⭐ 未入图轨点名追加进 `source_label`（CLI 回执与导出报告都读这一份文案）；
    //    孤儿集为空时**一个字都不追加** ⇒ 既有输出逐字不变。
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
    // ⭐ T-FIX-338：插件执行读数追加进 `source_label`（同上：两张表都空时
    //    **一个字都不追加** ⇒ 没有插件的工程输出逐字不变）。
    if !plugins_executed.is_empty() || !plugins_not_executed.is_empty() {
        source_label.push_str(&format!(
            " + plugins(executed={} not-executed={})",
            plugins_executed.len(),
            plugins_not_executed.len()
        ));
    }
    // ⭐ T-FIX-1144：并存音源点名（无并存时一字不加）。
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

/// ⭐ **未命中音符统计**：一条 sampler 轨的工程音符里，打不中任何 region
/// 的个数（单位：个）与不同音高（升序去重）。
///
/// 判定用引擎摊平表自己的静态接受谓词
/// [`PreparedRegion::accepts`](yeban_engine::sfz_instrument::PreparedRegion::accepts)
/// （与声部池 note-on 选择同一张键/力度掩码），⛔ 不在 app 侧另拼键位/力度
/// 范围 —— 两份口径必然漂移。动态门控（`trigger=first/legato` 的按住数等
/// 会话状态）不在静态掩码内，掩码对那几族照常放行 ⇒ 本统计**不会**把
/// 它们误报成未命中。
///
/// 口径（写死在此，告警行与判据都按它读）：
/// * 静音轨整轨跳过（它在本次渲染里本就不该出声）；
/// * 静音摆放（`ClipPlacement::muted`）跳过（有意不发声）；
/// * 每条摆放按谱面音符各计一次，⛔ 不展开循环重复（数的是「写错的
///   键位」，不是「响了几次」）；
/// * 片段内容不是音符（音频片段）的摆放不计。
fn count_unmatched_notes(
    project: &YebanProjectV1,
    track_id: EntityId,
    prepared: &yeban_engine::sfz_instrument::PreparedSfz,
) -> (usize, Vec<u8>) {
    let Some(track) = project.tracks.get(&track_id) else {
        return (0, Vec::new());
    };
    if track.mute {
        return (0, Vec::new());
    }
    let regions = prepared.regions();
    let mut count = 0usize;
    let mut pitches: Vec<u8> = Vec::new();
    for placement in track.clips.values() {
        if placement.muted {
            continue;
        }
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            continue;
        };
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        for note in notes.values() {
            if !regions
                .iter()
                .any(|region| region.accepts(note.pitch, note.velocity))
            {
                count += 1;
                if !pitches.contains(&note.pitch) {
                    pitches.push(note.pitch);
                }
            }
        }
    }
    pitches.sort_unstable();
    (count, pitches)
}

/// ⭐ T-FIX-1125：与 [`count_unmatched_notes`] 同一次遍历的**命中**计数 ——
///
/// 该轨工程音符里打中了**至少一条 region** 的个数（口径与未命中计数逐条相同：
/// 静音轨 ⇒ 0；静音摆放跳过；每摆放按谱面音符各计一次，不展开循环重复）。
/// 它与 `unmatched_note_count` 相加 = 该轨的排程音符总数。
fn count_matched_notes(
    project: &YebanProjectV1,
    track_id: EntityId,
    prepared: &yeban_engine::sfz_instrument::PreparedSfz,
) -> usize {
    let Some(track) = project.tracks.get(&track_id) else {
        return 0;
    };
    if track.mute {
        return 0;
    }
    let regions = prepared.regions();
    let mut count = 0usize;
    for placement in track.clips.values() {
        if placement.muted {
            continue;
        }
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            continue;
        };
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        for note in notes.values() {
            if regions
                .iter()
                .any(|region| region.accepts(note.pitch, note.velocity))
            {
                count += 1;
            }
        }
    }
    count
}

/// ⭐ T-FIX-1125：模型 SFZ 链条的「全静音轨」拒绝判据 —— 与 MCP
/// `yeban_render_sfz_wav` 的 1049 口径（`yeban-mcp` 的
/// `no_source_render_fault`，提交 `6611c454`）**同一条规则**，只换了数据源：
///
/// MCP 侧按**逐音符分类计数**（`notes_using_builtin_silence` 等）；CLI 这条路
/// 没有逐音符分类，只有解码报告 ＋ 命中计数 ⇒ 三条等价条件：
///
/// 1. `decoded_samples == 0`（一份可读样本都没有）；
/// 2. `unreadable_samples` 非空（确有样本读失败）—— 纯 `sample=*silence`
///    夹具（用户明确要静音）一条样本都没声明、也不会读失败，⛔ 不误伤；
/// 3. `matched_notes > 0`（至少一条排程音符打中了某个 region）—— 没有音符、或
///    音符全打不中 region 的轨，本来就不经这份 SFZ 发声（未命中已有
///    `unmatched_notes_line` 告警）。
///
/// 三条全满足 ⇒ 返回 `Some(WavExportError::Sfz(…))`（点名轨名、缺失样本与命中
/// 音符数，前 5 条失败样本 —— 与 MCP 的 `take(5)` 同一条上限）；否则 `None`。
///
/// ⚠ 独奏门**不**进判据（与 `count_unmatched_notes` 同一条口径：只认静音轨）：
/// 被独奏排除的轨仍可能被拒绝 —— 破损的 SFZ 是工程问题，不是混音决定；
/// 明确不要它发声请静音该轨。管理侧若裁决独奏也应豁免，再补一条。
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
///
/// 形态：`sfz(tracks=1 regions=4 samples=1 silent=1 missing=["missing.wav:2"] not_loaded=[] escaped=[] unreadable(not_found=0,unsupported=0,other=0,escape=0))`。
/// ⭐ T-FIX-2003193：`missing` 每条是 `sample=原样:region 段头行`，用户可直接跳到缺采样的 region。
/// ⭐ `unreadable(...)` 是任务单 `#83` 加的可判别计数：**文件不存在**与**格式不受支持**
/// （FLAC／OGG）分开报 —— 否则用户会把"格式不支持"读成"缺文件"。
/// ⭐ 第五份报告 A-2：`missing` 只收**文件不存在**（与 `unreadable` 的
/// `not_found` 恒等），新增 `not_loaded` 收**未加载** —— 本解码路逐个真读
/// 全部引用 ⇒ 恒为空，字段为与 MCP 渲染侧逐字同形而设。
/// ⭐ T-FIX-1137：`escaped` 收**沙箱拒绝**的 `sample=` 原样字符串，
/// `unreadable(...)` 加 `escape=N` —— 逃逸 ⛔ 不再只落 `other`。
/// ⚠ 逗号分隔、**无空格**（报告行按空格切词，⛔ 不引入第二种切法）。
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
    // ⭐ `#83`：读失败的**可判别**计数（not_found / unsupported / other）。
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

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::TrackV3;

    /// ⭐⭐ **空轨判据**：给工程插 8 条空轨（无 `clips`、无 `sampler`）后，
    /// 渲染结果**逐样本相同**，且不报 [`RenderError::MissingSource`]。
    ///
    /// # 这条判据守着什么
    ///
    /// 修前：`renderable` 里的每条轨都建一个引擎源 ⇒ 空轨也吃一台 `SynthEngine`
    /// （≈ 32 MiB，见 [`EngineTrackSource::new`] 的内存注释）；79 轨工程单次整曲
    /// 渲染 3.33 GB，`--export-stems` / `--export-song-overview-html` 双双 OOM。
    /// 修后：空轨只拿一个 [`SilentSource`]（0 字节）。
    ///
    /// ⚠ 这条判据的**牙齿**不是"修前会红"（修前空轨有引擎源，音频同样对），
    /// 而是钉住"删源"这条路走不通：`RenderPlan::execute` 对"无源无入边"会响亮失败，
    /// 谁把 [`SilentSource`] 那一步去掉，本测试立刻变红（而不是等到导出时才发现）。
    /// 内存本身的判据在 `yeban-render` 的
    /// `engine_source::tests::an_offline_source_arms_exactly_one_track_slot`。
    #[test]
    fn empty_tracks_change_no_sample_and_do_not_fail() {
        use std::str::FromStr as _;

        use yeban_model::{RoutingEdge, RoutingKind};

        /// 26 字符 ULID（与 `yeban_model::samples::demo_id` 同一形状）。
        fn ulid(tail: &str) -> EntityId {
            EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}"))
                .expect("夹具 ULID 必须是合法 Crockford Base32")
        }
        fn render(project: &YebanProjectV1) -> Vec<f32> {
            let options = WavExportOptions {
                frames: 24_000,
                ..Default::default()
            };
            render_project_f32(project, options, None)
                .expect("渲染必须成功：空轨不得让计划报「没有注册样本源」")
                .0
        }

        let base = yeban_model::samples::filled_project();
        let reference = render(&base);

        let mut with_empty = base.clone();
        let master = with_empty.master_bus_track_id;
        for index in 0..8_u32 {
            let track_id = ulid(&format!("X{index}"));
            let mut track = TrackV3 {
                id: track_id,
                name: format!("空轨 {index}"),
                ..TrackV3::default()
            };
            track.clips.clear();
            track.sampler = None;
            with_empty.insert_track(track).expect("插空轨必须成功");
            with_empty.routing_graph.nodes.push(track_id);
            let edge_id = ulid(&format!("Y{index}"));
            with_empty.routing_graph.edges.insert(
                edge_id,
                RoutingEdge {
                    id: edge_id,
                    source_node: track_id,
                    destination_node: master,
                    kind: RoutingKind::TrackToBus,
                    gain_db: None,
                    source_lane: None,
                    dest_lane: None,
                },
            );
        }

        let with_empty_samples = render(&with_empty);
        assert_eq!(
            reference.len(),
            with_empty_samples.len(),
            "空轨不得改变渲染长度"
        );
        assert_eq!(
            reference, with_empty_samples,
            "8 条空轨必须**逐样本**不改变母带（它们是确定输出 0 的静音源）"
        );
    }

    /// ⭐ **未入图轨判据**：有摆放、不在路由图里的轨必须进
    /// [`RenderProjectOutput::unrouted_tracks`] 并追加进 `source_label`，
    /// 且样本逐个不变；全入图工程两处都为空/逐字不变。
    #[test]
    fn unrouted_tracks_are_named_and_change_no_sample() {
        use std::str::FromStr as _;

        use yeban_model::{ClipPlacement, LoopConfig};

        fn render_full(project: &YebanProjectV1) -> RenderProjectOutput {
            let options = WavExportOptions {
                frames: 24_000,
                ..Default::default()
            };
            render_project_f32_with_assets(project, options, None, &[]).expect("渲染必须成功")
        }

        let base = yeban_model::samples::filled_project();
        let base_out = render_full(&base);
        assert!(
            base_out.unrouted_tracks.is_empty(),
            "全入图工程的孤儿集必须为空: {:?}",
            base_out.unrouted_tracks
        );
        assert!(
            !base_out.source_label.contains("unrouted-tracks"),
            "孤儿集为空时 source_label 逐字不变: {}",
            base_out.source_label
        );

        let orphan_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P0ZZ").expect("ULID");
        let clip_id = *base.clip_pool.keys().next().expect("池里有片段");
        let placement_id = EntityId::from_str("01J8Z5Q0R7K3M9X2V4B6N8P0ZY").expect("ULID");
        let mut orphan = TrackV3 {
            id: orphan_id,
            name: "未入图音效".to_owned(),
            ..TrackV3::default()
        };
        orphan.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let mut with_orphan = base.clone();
        with_orphan.insert_track(orphan).expect("插孤儿轨");
        let out = render_full(&with_orphan);
        assert_eq!(
            out.unrouted_tracks,
            vec![(orphan_id, "未入图音效".to_owned())],
            "孤儿集必须逐轨点名（身份 + 轨名）"
        );
        assert!(
            out.source_label.contains("unrouted-tracks(count=1"),
            "source_label 必须追加点名: {}",
            out.source_label
        );
        assert_eq!(out.samples, base_out.samples, "孤儿轨不许改一个样本");
        assert_eq!(out.digest, base_out.digest, "摘要必须一致");
    }

    /// 夹具：`filled_project` 里那条**带 MIDI 音符**的非主总线轨（＝ 工程里唯一会发声的
    /// 可渲染轨：另一条音频轨没有资产池 ⇒ 被如实跳过），把三个自变量写进去。
    fn fixture(volume_db: f32, mute: bool, solo_elsewhere: bool) -> (YebanProjectV1, EntityId) {
        let mut project = yeban_model::samples::filled_project();
        let lead = *project
            .tracks
            .iter()
            .find(|(id, track)| {
                **id != project.master_bus_track_id
                    && track.clips.values().any(|placement| {
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .is_some_and(|entry| entry.content.notes().is_some())
                    })
            })
            .map(|(id, _)| id)
            .expect("filled_project 必须有一条带 MIDI 音符的非主总线轨");
        {
            let track = project.tracks.get_mut(&lead).expect("上面刚找到");
            track.volume_db = volume_db;
            track.mute = mute;
        }
        if solo_elsewhere {
            let other = EntityId::new();
            project.tracks.insert(
                other,
                TrackV3 {
                    id: other,
                    name: "Solo".to_owned(),
                    solo: true,
                    ..TrackV3::default()
                },
            );
            project.routing_graph.nodes.push(other);
        }
        (project, lead)
    }

    /// ⭐ 判据（本单新增）：**同一个算子**。
    ///
    /// # 量什么（先说再跑）
    ///
    /// 同一份工程上，[`track_gain_of`]（＝ SFZ 旁路注入的那个标量）与引擎快照投影写进
    /// `NoteSchedule::track_gain` 的那个标量，**逐位相同的 f32**（单位：线性增益）。
    ///
    /// * 对象 ＝ 一条轨的轨增益门（可闻门 × 推子）；
    /// * 单位 ＝ 线性幅度倍数（无量纲，`1.0` ＝ 单位增益、`0.0` ＝ 静音）。
    ///
    /// # 为什么必须逐位比
    ///
    /// 判据是"**与引擎用同一个函数／同一套字段**，⛔ 不另写一份 `volume_db ⇒ 线性` 换算"。
    /// 只比"接近"会放过"两份实现恰好都差不多"的情形；逐位比恰好就是"同一次调用的结果"
    /// （引擎侧注释的原话：`slot.gain_scale` 与 `NoteSchedule::track_gain` **逐位相等**）。
    ///
    /// # 怎么变红
    ///
    /// 把 [`track_gain_of`] 改成自己换算（例如 `db_to_linear(volume_db)` 而丢掉
    /// `track_is_audible` 门）⇒ 静音档 / 别轨独奏档当场不等；换成
    /// `10f32.powf(db / 20.0)` ⇒ 末位与引擎的 `exp2` 口径不同，`to_bits()` 也当场不等。
    #[test]
    fn the_sfz_track_gain_is_bit_identical_to_the_engine_projection() {
        for (volume_db, mute, solo_elsewhere) in [
            (0.0_f32, false, false),
            (-6.0, false, false),
            (-3.5, false, false),
            (0.0, true, false),
            (0.0, false, true),
        ] {
            let (project, lead) = fixture(volume_db, mute, solo_elsewhere);
            let any_solo = project.any_solo_excluding_master();
            let ours = track_gain_of(&project, lead, any_solo);
            let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具工程必须成快照");
            let theirs = snapshot
                .schedules()
                .get(&lead)
                .expect("本轨必须有调度表")
                .track_gain();
            println!(
                "[app-sfz-gain] volume_db={volume_db} mute={mute} solo_elsewhere={solo_elsewhere}: \
                 app={ours:.9} ({:#010x}) vs 引擎投影={theirs:.9} ({:#010x})",
                ours.to_bits(),
                theirs.to_bits()
            );
            assert_eq!(
                ours.to_bits(),
                theirs.to_bits(),
                "⭐ SFZ 旁路注入的轨增益必须与引擎投影 `NoteSchedule::track_gain` **逐位相同**\
                 （volume_db={volume_db} mute={mute} solo_elsewhere={solo_elsewhere}）"
            );
        }
    }

    /// 峰值（绝对值最大；单位：线性幅度）—— 本模块的两条最小音源判据用它排除"全零也算恒等"。
    fn peak(samples: &[f32]) -> f32 {
        samples
            .iter()
            .fold(0.0_f32, |acc, sample| acc.max(sample.abs()))
    }

    /// 一块 8 秒 48 kHz 的单声道上下文（与 `WavExportOptions::default()` 同长）。
    fn block_context(frames: usize) -> BlockContext {
        BlockContext {
            block_index: 0,
            first_frame: 0,
            frames,
            channels: 1,
            sample_rate: 48_000,
            seed: 1,
        }
    }

    /// ⭐ 判据（本单新增，`#71`）：**同一个算子** —— 最小音源注入的那一份 vs 引擎投影。
    ///
    /// # 量什么（先说再跑）
    ///
    /// 同一份工程上，[`NoteToneSource::with_track_gain`] 收到的那个标量
    /// （读回＝[`NoteToneSource::track_gain`]）与引擎快照投影写进
    /// `NoteSchedule::track_gain` 的那个标量，**逐位相同的 f32**（单位：线性增益）。
    ///
    /// 做法与 [`the_sfz_track_gain_is_bit_identical_to_the_engine_projection`] 逐条对齐
    /// —— 两条旁路用的是**同一个** [`track_gain_of`]（⇒ 同一个 `track_gain_scale`）。
    ///
    /// # 怎么变红
    ///
    /// 把 [`NoteToneSource`] 的注入换成自己换算（例如 `10f32.powf(db / 20.0)` 而丢掉
    /// 可闻门）⇒ 静音档 / 别轨独奏档当场不等，其余档末位 `to_bits()` 也不等。
    #[test]
    fn the_minimum_tone_track_gain_is_bit_identical_to_the_engine_projection() {
        for (volume_db, mute, solo_elsewhere) in [
            (0.0_f32, false, false),
            (-6.0, false, false),
            (-3.5, false, false),
            (0.0, true, false),
            (0.0, false, true),
        ] {
            let (project, lead) = fixture(volume_db, mute, solo_elsewhere);
            let any_solo = project.any_solo_excluding_master();
            let ours = NoteToneSource::from_track(&project, lead, 48_000)
                .with_track_gain(track_gain_of(&project, lead, any_solo))
                .track_gain();
            let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具工程必须成快照");
            let theirs = snapshot
                .schedules()
                .get(&lead)
                .expect("本轨必须有调度表")
                .track_gain();
            println!(
                "[app-tone-gain/operator] volume_db={volume_db} mute={mute} \
                 solo_elsewhere={solo_elsewhere}: 最小音源注入={ours:.9} ({:#010x}) vs \
                 引擎投影={theirs:.9} ({:#010x})",
                ours.to_bits(),
                theirs.to_bits()
            );
            assert_eq!(
                ours.to_bits(),
                theirs.to_bits(),
                "⭐ 最小音源注入的轨增益必须与引擎投影 `NoteSchedule::track_gain` **逐位相同**\
                 （volume_db={volume_db} mute={mute} solo_elsewhere={solo_elsewhere}）"
            );
        }
    }

    /// ⭐ 判据（本单新增，`#71`）：**单位增益（`1.0`）⇒ 跳过乘法 ⇒ 逐位恒等**。
    ///
    /// 判定量：同一条轨、同一段帧区间上，`with_track_gain(1.0)` 的输出与**完全不注入**
    /// 的输出**逐位相同**（单位：线性幅度，单声道 8 秒）；并断言该段**非静音**
    /// （否则"全零 ＝ 全零"也算恒等，判据没有牙）。
    ///
    /// ⚠ 这条腿解释"为什么 `1.0` 那档的字节一位没变"。
    #[test]
    fn the_default_tone_track_gain_is_a_bit_exact_identity() {
        let (project, lead) = fixture(-6.0, false, false);
        let frames = 48_000 * 8;
        let mut implicit = NoteToneSource::from_track(&project, lead, 48_000);
        assert_eq!(
            implicit.track_gain(),
            1.0,
            "缺省必须是**单位增益**，⛔ 不是 0.0"
        );
        let mut explicit = NoteToneSource::from_track(&project, lead, 48_000).with_track_gain(1.0);
        assert_eq!(
            explicit.track_gain().to_bits(),
            1.0_f32.to_bits(),
            "`with_track_gain` 必须原样存下注入的门"
        );
        let mut without = vec![0.0_f32; frames];
        let mut with = vec![0.0_f32; frames];
        implicit
            .render_block(block_context(frames), &mut without)
            .expect("最小音源渲染不得失败");
        explicit
            .render_block(block_context(frames), &mut with)
            .expect("最小音源渲染不得失败");
        assert!(
            peak(&without) > 0.0,
            "该段必须真的出声（否则恒等没有判别力）"
        );
        assert_eq!(
            without
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            with.iter().map(|value| value.to_bits()).collect::<Vec<_>>(),
            "⭐ 单位增益 ⇒ 输出必须与**不注入**逐位相同（`1.0` 是 IEEE 恒等、跳过乘法）"
        );
    }

    /// ⭐ 判据（本单新增，`#71`）：**轨增益乘在本源输出之外**（⛔ 不是折进每个音符的幅度）。
    ///
    /// 判定量：`with_track_gain(g)` 的输出与"单位增益输出 × `g`"**逐位相同**
    /// （单位：线性幅度，单声道 8 秒，`g = track_gain(−6 dB)`）。
    ///
    /// ⚠ 与 `SfzTrackSource` 同形：增益乘在**源的输出**上，与引擎侧
    /// `NoteSchedule::track_gain` 一次乘法同口径。
    #[test]
    fn the_tone_source_output_is_the_unit_gain_output_times_the_track_gain() {
        let gain = yeban_engine::synth::track_gain(-6.0);
        assert!(gain > 0.0 && gain < 1.0, "夹具档必须是非恒等衰减");
        let (project, lead) = fixture(-6.0, false, false);
        let frames = 48_000 * 8;
        let mut raw_source = NoteToneSource::from_track(&project, lead, 48_000);
        let mut gated_source =
            NoteToneSource::from_track(&project, lead, 48_000).with_track_gain(gain);
        let mut raw = vec![0.0_f32; frames];
        let mut gated = vec![0.0_f32; frames];
        raw_source
            .render_block(block_context(frames), &mut raw)
            .expect("最小音源渲染不得失败");
        gated_source
            .render_block(block_context(frames), &mut gated)
            .expect("最小音源渲染不得失败");
        let expected: Vec<f32> = raw.iter().map(|value| value * gain).collect();
        println!(
            "[app-tone-gain/shape] 单位增益峰值 {:.9} × {gain:.9} = {:.9}，注入档峰值 {:.9}",
            peak(&raw),
            peak(&raw) * gain,
            peak(&gated)
        );
        assert!(peak(&raw) > 0.0 && peak(&gated) > 0.0, "两臂都必须出声");
        assert_eq!(
            gated
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            "⭐ 注入档必须 ＝ 单位增益输出 × 轨增益（逐位相同）"
        );
    }

    /// ⭐ `#337`：`Sidechain` 边**不得**让目的节点成为"总线"（否则推子相对插入链的
    /// 位置会因一条不搬音频的边而改变 ⇒ 压缩器检波器看到的电平变了）。
    ///
    /// 负对照：把同一条边改成 `TrackToBus` ⇒ 它**必须**成为总线。没有这半边，
    /// 判据可能是"这个函数永远返回空集"的假绿。
    #[test]
    fn a_sidechain_edge_does_not_make_its_destination_a_bus() {
        use yeban_model::{RoutingEdge, RoutingKind, TrackKind};

        let mut project = yeban_model::samples::filled_project();
        let master = project.master_bus_track_id;
        let lead = *project
            .tracks
            .keys()
            .find(|id| **id != master)
            .expect("filled_project 必须有非主总线轨");
        let bus = EntityId::new();
        project.tracks.insert(
            bus,
            TrackV3 {
                id: bus,
                name: "SidechainTarget".to_owned(),
                kind: TrackKind::AuxReturn,
                ..TrackV3::default()
            },
        );
        project.routing_graph.nodes.push(bus);
        project.routing_graph.edges.clear();
        let audio = EntityId::new();
        project.routing_graph.edges.insert(
            audio,
            RoutingEdge {
                id: audio,
                source_node: lead,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let sidechain = EntityId::new();
        project.routing_graph.edges.insert(
            sidechain,
            RoutingEdge {
                id: sidechain,
                source_node: lead,
                destination_node: bus,
                kind: RoutingKind::Sidechain,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.validate().expect("夹具合法");

        assert!(
            !audio_bus_nodes(&project).contains(&bus),
            "只有侧链入边的目的节点不是总线"
        );

        // 负对照：同一个目的节点的一条**普通音频边**必须让它成为总线。
        let ordinary = EntityId::new();
        project.routing_graph.edges.insert(
            ordinary,
            RoutingEdge {
                id: ordinary,
                source_node: lead,
                destination_node: bus,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        project.validate().expect("夹具合法");
        assert!(
            audio_bus_nodes(&project).contains(&bus),
            "普通音频边必须让目的节点成为总线（负对照）"
        );
    }

    /// ⭐ B-1 探针夹具：bpm 120、48 kHz ⇒ 1 tick = 25 帧。一条 MIDI 轨
    /// ＋主总线，音符由调用方按 tick 给（`(起始 tick, 时值 tick, 音高)`）。
    fn range_project(notes: &[(u64, u64, u8)]) -> (YebanProjectV1, EntityId) {
        use std::str::FromStr as _;

        use yeban_model::{
            ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, MidiNote, RoutingEdge,
            RoutingKind, TrackKind,
        };

        fn ulid(tail: &str) -> EntityId {
            EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}"))
                .expect("夹具 ULID 必须合法")
        }
        let master = ulid("M0");
        let track_id = ulid("T0");
        let clip_id = ulid("C0");
        let placement_id = ulid("P0");
        let mut project = YebanProjectV1 {
            id: ulid("Z0"),
            bpm: 120.0,
            master_bus_track_id: master,
            ..YebanProjectV1::default()
        };
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        project.routing_graph.nodes.push(master);
        let mut track = TrackV3 {
            id: track_id,
            name: "Range".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 2_880,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(track_id, track);
        project.routing_graph.nodes.push(track_id);
        let mut map = BTreeMap::new();
        for (index, (start, duration, pitch)) in notes.iter().enumerate() {
            let note_id = ulid(&format!("N{index}"));
            map.insert(
                note_id,
                MidiNote {
                    velocity: 100,
                    ..MidiNote::new(note_id, *start, *pitch, *duration)
                },
            );
        }
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "range-clip".to_owned(),
                content: ClipContent::Midi { notes: map },
            },
        );
        let edge_id = ulid("E0");
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        (project, track_id)
    }

    /// 走**生产装配**渲染（直调内层核心 ⇒ 可给区间起点；公开入口传 0）。
    fn render_range(
        project: &YebanProjectV1,
        use_engine: bool,
        start: u64,
        frames: u64,
    ) -> Vec<f32> {
        let options = WavExportOptions {
            frames,
            use_engine_source: use_engine,
            ..Default::default()
        };
        render_project_f32_with_plans_under(
            project,
            options,
            None,
            &[],
            BTreeMap::new(),
            None,
            start,
        )
        .expect("渲染必须成功")
        .samples
    }

    /// ⭐ 判据（第五份报告 B-1，app 侧补齐）：**最小音源**的区间等价。
    ///
    /// 音符（帧口径）：A `[0, 12_000)`、B `[24_000, 72_000)`（跨起点
    /// 48_000）、C `[60_000, 72_000)`。区间渲染 `[48_000, 96_000)` 必须
    /// 与"没有 B 的工程全程渲染"的同段切片**逐样本相同**（线性幅度）。
    #[test]
    fn range_render_minimal_source_matches_full_slice_bitwise() {
        let (with_cross, _) = range_project(&[(0, 480, 60), (960, 1_920, 64), (2_400, 480, 67)]);
        let (no_cross, _) = range_project(&[(0, 480, 60), (2_400, 480, 67)]);
        let full = render_range(&no_cross, false, 0, 96_000);
        let ranged = render_range(&with_cross, false, 48_000, 48_000);
        assert_eq!(ranged.len(), 48_000 * 2, "区间输出长度 = 请求帧数 × 声道");
        assert_eq!(
            ranged,
            full[48_000 * 2..],
            "最小音源区间渲染必须与全程切片逐样本相同"
        );
        assert!(peak(&ranged) > 0.0, "区间内音符必须发声（牙齿）");
        let cross_full = render_range(&with_cross, false, 0, 96_000);
        assert!(
            cross_full[48_000 * 2..]
                .iter()
                .zip(ranged.iter())
                .any(|(a, b)| a != b),
            "跨起点音符的尾巴必须在全程里存在（牙齿）"
        );
    }

    /// ⭐ 判据（B-1，app 侧补齐）：跨起点音符独占时区间渲染全零。
    #[test]
    fn range_render_cross_start_note_alone_is_silent() {
        let (project, _) = range_project(&[(960, 1_920, 64)]);
        let ranged = render_range(&project, false, 48_000, 48_000);
        assert_eq!(ranged.len(), 48_000 * 2, "区间输出长度 = 请求帧数 × 声道");
        assert!(
            ranged.iter().all(|sample| *sample == 0.0),
            "跨起点音符不得发声（含尾巴）"
        );
        let full = render_range(&project, false, 0, 96_000);
        assert!(
            peak(&full[48_000 * 2..]) > 0.0,
            "不定位时同一区间必须有尾巴（牙齿）"
        );
    }

    /// ⭐ 判据（B-1 的引擎路径，2026-11-18 按 Wang 区间渲染修复委托
    /// 改语义）：**引擎音源**的区间等价（经 app 的复合源与探针包装
    /// 走生产装配）。
    ///
    /// 旧 B-1 口径要求跨起点音符在区间内不发声（与无跨起点工程的
    /// 全程切片比对）。2026-11-18 Wang 实测区间导出 −70 LUFS 静默、
    /// 成品同段 −18.43 LUFS，委托改为「区间产物与全程同段一致」：
    /// `EngineTrackSource::seek_to` 对跨起点音符做预滚追补（自该音
    /// 起点内部渲染到区间起点再丢弃），故本判据改与**带跨起点音符
    /// 的全程渲染**同段比对。最小音源路径未随本次修复改动，仍按
    /// B-1 旧口径（其判据未动）。SfzTrackSource 的追补一致性当时
    /// 另立缺口，后已对齐：`SfzTrackSource::seek_to` 保留跨点音符
    /// （其整段预渲染的 scratch 按绝对帧取窗，保留即追补），判据
    /// `seek_to_chases_cross_start_notes_and_matches_the_full_slice`。
    ///
    /// 容差：引擎声部槽的分配顺序在冷启动下可不同 ⇒ 求和顺序可不同，
    /// 只允许浮点结合律量级的差（最大绝对差 ≤ 1e-5，线性幅度），
    /// ⛔ 不是音质容差。
    #[test]
    fn range_render_engine_source_matches_full_slice_within_tolerance() {
        let (with_cross, _) = range_project(&[(0, 480, 60), (960, 1_920, 64), (2_400, 480, 67)]);
        let (no_cross, _) = range_project(&[(0, 480, 60), (2_400, 480, 67)]);
        let full = render_range(&with_cross, true, 0, 96_000);
        let ranged = render_range(&with_cross, true, 48_000, 48_000);
        let expected = &full[48_000 * 2..];
        assert_eq!(ranged.len(), expected.len());
        let max_diff = ranged
            .iter()
            .zip(expected.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff <= 1e-5,
            "引擎区间渲染与全程切片的最大差 {max_diff} 超过容差 1e-5"
        );
        assert!(peak(&ranged) > 0.0, "区间内音符必须发声（牙齿）");
        // 牙齿：区间产物必须与无跨起点工程的同段不同（跨起点音符
        // 经追补后在区间内有真实贡献，不是把旧口径的静默又测回来）。
        let no_cross_full = render_range(&no_cross, true, 0, 96_000);
        assert!(
            ranged
                .iter()
                .zip(no_cross_full[48_000 * 2..].iter())
                .any(|(a, b)| (a - b).abs() > 1e-5),
            "跨起点音符经追补必须在区间内留下与全程一致的贡献（牙齿）"
        );
        // 跨起点独占：不再全零，与自身全程切片同段一致。
        let (cross_only, _) = range_project(&[(960, 1_920, 64)]);
        let cross_ranged = render_range(&cross_only, true, 48_000, 48_000);
        let cross_full = render_range(&cross_only, true, 0, 96_000);
        assert_eq!(
            cross_ranged.len(),
            48_000 * 2,
            "区间输出长度 = 请求帧数 × 声道"
        );
        let cross_diff = cross_ranged
            .iter()
            .zip(cross_full[48_000 * 2..].iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            cross_diff <= 1e-5,
            "跨起点独占时区间渲染与全程切片的最大差 {cross_diff} 超过容差 1e-5"
        );
        assert!(
            peak(&cross_ranged) > 0.0,
            "跨起点音符经追补必须在区间内发声（牙齿）"
        );
    }

    /// 探针桩源：记录 `seek_to` 调用，可设定拒绝。
    struct SeekStub {
        /// 最后一次定位的帧。
        seen: std::sync::Arc<std::sync::atomic::AtomicU64>,
        /// 定位调用次数。
        calls: std::sync::Arc<AtomicU32>,
        /// 是否拒绝定位。
        fail: bool,
    }

    impl AudioSource for SeekStub {
        fn render_block(
            &mut self,
            _context: BlockContext,
            _out: &mut [f32],
        ) -> Result<(), RenderError> {
            Ok(())
        }

        fn seek_to(&mut self, frame: u64) -> Result<(), String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.seen.store(frame, Ordering::Relaxed);
            if self.fail {
                Err("桩源拒绝定位".to_owned())
            } else {
                Ok(())
            }
        }
    }

    /// ⭐ 判据（B-1，app 侧补齐）：四个包装层的定位都**转发**给内层源，
    /// 且子源拒绝时整体拒绝（错误原文透传）。
    #[test]
    fn app_wrappers_forward_seek_to_the_inner_source() {
        use std::sync::atomic::AtomicU64;

        let (project, track_id) = range_project(&[(0, 480, 60)]);
        let make = |fail: bool| {
            let seen = std::sync::Arc::new(AtomicU64::new(0));
            let calls = std::sync::Arc::new(AtomicU32::new(0));
            let stub = SeekStub {
                seen: std::sync::Arc::clone(&seen),
                calls: std::sync::Arc::clone(&calls),
                fail,
            };
            (stub, seen, calls)
        };
        let check = |seen: &std::sync::Arc<AtomicU64>, calls: &std::sync::Arc<AtomicU32>| {
            assert_eq!(calls.load(Ordering::Relaxed), 1, "内层必须恰好被定位一次");
            assert_eq!(seen.load(Ordering::Relaxed), 48_000, "帧必须原样转发");
        };
        // 复合源（基座转发；片段表为空）。
        let (stub, seen, calls) = make(false);
        let mut source = TrackSource {
            base: Box::new(stub),
            clips: Vec::new(),
        };
        source.seek_to(48_000).expect("复合源定位必须成功");
        check(&seen, &calls);
        // 音量自动化门。
        let (stub, seen, calls) = make(false);
        let mut source = AutomationGain {
            inner: Box::new(stub),
            automation: TrackGainAutomation::new(&project, track_id, 48_000),
        };
        source.seek_to(48_000).expect("音量门定位必须成功");
        check(&seen, &calls);
        // 声相自动化门。
        let (stub, seen, calls) = make(false);
        let mut source = AutomationPan {
            inner: Box::new(stub),
            automation: TrackPanAutomation::new(&project, track_id, 48_000),
            law: PanLaw::from_model(project.audio_config.pan_law),
        };
        source.seek_to(48_000).expect("声相门定位必须成功");
        check(&seen, &calls);
        // 峰值探针。
        let (stub, seen, calls) = make(false);
        let mut source = PeakTap {
            inner: Box::new(stub),
            peak_bits: std::sync::Arc::new(AtomicU32::new(0)),
        };
        source.seek_to(48_000).expect("探针定位必须成功");
        check(&seen, &calls);
        // 子源拒绝 ⇒ 整体拒绝，错误原文透传。
        let (stub, _, _) = make(true);
        let mut source = TrackSource {
            base: Box::new(stub),
            clips: Vec::new(),
        };
        let error = source
            .seek_to(48_000)
            .expect_err("子源拒绝时复合源必须拒绝");
        assert!(error.contains("桩源拒绝定位"), "错误必须原文透传: {error}");
    }

    /// ⭐ T-FIX-1125：缺样本 SFZ 夹具（本单新增）。
    ///
    /// 临时夹具目录（`Drop` 删掉自己；工作树里不留临时文件）—— 与
    /// `tests/sfz_model_chain.rs` 的 `scratch` 同形。
    struct SfzScratch {
        dir: PathBuf,
    }

    impl SfzScratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "yeban-render-core-sfz-{tag}-{}-{}",
                std::process::id(),
                EntityId::new().to_canonical_string()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建临时目录");
            Self { dir }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for SfzScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 写一条**常量** PCM 样本（24-bit 单声道）—— 与 `tests/sfz_model_chain.rs`
    /// 的 `write_const_sample` 同形。
    fn write_const_sample(path: &Path, value: f32) {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;
        let scale = (8_388_608.0_f32 * value) as i32;
        let buffer = PcmBuffer::Int24(vec![scale; 4_800]);
        let format = PcmFormat::integer(1, 48_000, 24);
        write_plain_wav(path, &format, &buffer).expect("写样本夹具");
    }

    /// 给一条轨绑一份 SFZ（`TrackV3.sampler = Some(路径)`）。
    fn bind_sampler(project: &mut YebanProjectV1, track_id: EntityId, path: &Path) {
        project.tracks.get_mut(&track_id).expect("轨必须在").sampler =
            Some(yeban_model::SamplerBinding {
                note_octave_override: None,
                path: path.to_string_lossy().into_owned(),
            });
    }

    /// 写一份 SFZ（每条 `(音高, 样本名)` 一条区域；`sample=` 用相对路径 ⇒
    /// 按 SFZ 所在目录解析）。
    fn write_sfz(path: &Path, regions: &[(u8, &str)]) {
        let mut text = String::new();
        for (pitch, sample) in regions {
            text.push_str(&format!(
                "<region> sample={sample} key={pitch} pitch_keycenter={pitch}\n"
            ));
        }
        std::fs::write(path, text).expect("写 SFZ 夹具");
    }

    /// 渲染选项（2 秒 48 kHz —— 覆盖 `range_project` 全部音符）。
    fn sfz_options() -> WavExportOptions {
        WavExportOptions {
            frames: 96_000,
            ..Default::default()
        }
    }

    /// ⭐ T-FIX-1125（本单核心）：SFZ 轨**没有可读样本**、且排程音符打中了它的区域
    /// ⇒ 导出必须**响亮拒绝**（点名轨名与缺失样本），⛔ 不静默写出缺轨 WAV。
    ///
    /// # 量什么（先说再跑）
    ///
    /// 对象 = 一条绑了全缺样本 SFZ 的 MIDI 轨；量 =
    /// `render_project_f32_with_assets` 的返回值（`Err(WavExportError::Sfz)` vs
    /// `Ok`）＋ 错误文案是否点名轨名与缺失样本。
    ///
    /// # 怎么变红
    ///
    /// 把拒绝判据删掉 ⇒ 本测试立刻红（渲染成功、写出缺轨 WAV）。
    #[test]
    fn sfz_track_with_no_readable_samples_and_overlapping_notes_is_refused_by_name() {
        let scratch = SfzScratch::new("silent-refusal");
        let (mut project, lead) = range_project(&[(0, 480, 60)]);
        let name = project.tracks[&lead].name.clone();
        let sfz_path = scratch.join("all-missing.sfz");
        write_sfz(&sfz_path, &[(60, "missing.wav")]);
        bind_sampler(&mut project, lead, &sfz_path);
        let error = render_project_f32_with_assets(&project, sfz_options(), None, &[])
            .expect_err("全缺样本且音符重叠 ⇒ 必须响亮拒绝");
        let WavExportError::Sfz(message) = &error else {
            panic!("必须是 `WavExportError::Sfz`（实得 {error:?}）");
        };
        assert!(message.contains(&name), "拒绝必须点名轨名：{message}");
        assert!(
            message.contains("missing.wav"),
            "拒绝必须点名缺失样本：{message}"
        );
    }

    /// ⭐ T-FIX-1125：同一份全缺样本 SFZ，轨上**没有音符** ⇒ 不拒绝（没有排程音符
    /// 与它重叠，拒绝没有意义）。
    #[test]
    fn sfz_track_with_no_notes_is_not_refused() {
        let scratch = SfzScratch::new("silent-no-notes");
        let (mut project, lead) = range_project(&[]);
        let sfz_path = scratch.join("all-missing.sfz");
        write_sfz(&sfz_path, &[(60, "missing.wav")]);
        bind_sampler(&mut project, lead, &sfz_path);
        let out = render_project_f32_with_assets(&project, sfz_options(), None, &[])
            .expect("没有音符 ⇒ 不拒绝");
        assert_eq!(out.sfz_decoded.len(), 1, "解码读数仍在");
        assert_eq!(
            out.sfz_decoded[0].1.decoded_samples, 0,
            "确实一份样本都没读到"
        );
    }

    /// ⭐ T-FIX-1125：音符**打不中任何区域** ⇒ 不拒绝（未命中音符已有
    /// `unmatched_notes_line` 告警；本单的拒绝只管「打中了、却没声」的情形）。
    #[test]
    fn sfz_track_with_unmatched_notes_only_is_not_refused() {
        let scratch = SfzScratch::new("silent-unmatched");
        let (mut project, lead) = range_project(&[(0, 480, 72)]);
        let sfz_path = scratch.join("all-missing.sfz");
        write_sfz(&sfz_path, &[(60, "missing.wav")]);
        bind_sampler(&mut project, lead, &sfz_path);
        let out = render_project_f32_with_assets(&project, sfz_options(), None, &[])
            .expect("音符全未命中 ⇒ 不拒绝");
        let (_, report) = &out.sfz_decoded[0];
        assert_eq!(report.unmatched_note_count, 1, "该音符必须计入未命中");
        assert_eq!(report.decoded_samples, 0, "确实一份样本都没读到");
    }

    /// ⭐ T-FIX-1125：只有**部分**样本缺失 ⇒ 不拒绝（缺的那条区域静音 ＋ 计数，
    /// 其余照常发声 —— 与 `tests/sfz_model_chain.rs` 的判据三第一腿同一条口径）。
    #[test]
    fn sfz_track_with_a_readable_sample_is_not_refused() {
        let scratch = SfzScratch::new("silent-partial");
        write_const_sample(&scratch.join("present.wav"), 0.25);
        let (mut project, lead) = range_project(&[(0, 480, 60), (960, 480, 64)]);
        let sfz_path = scratch.join("partial.sfz");
        write_sfz(&sfz_path, &[(60, "present.wav"), (64, "missing.wav")]);
        bind_sampler(&mut project, lead, &sfz_path);
        let out = render_project_f32_with_assets(&project, sfz_options(), None, &[])
            .expect("有可读样本 ⇒ 不拒绝");
        assert_eq!(
            out.sfz_decoded[0].1.decoded_samples, 1,
            "只有 present.wav 进表"
        );
        assert!(
            peak(&out.samples) > 0.0,
            "有样本的那条区域必须照常发声（峰值 {}）",
            peak(&out.samples)
        );
    }

    /// ⭐ T-FIX-1125：纯 `sample=*silence` 夹具（用户明确要静音）⇒ 不拒绝
    /// （一条样本都没声明、也不会读失败 —— 与 MCP `no_source_render_fault`
    /// 的「不误伤纯 *silence* 夹具」同一条口径）。
    #[test]
    fn pure_silence_sfz_track_is_not_refused() {
        let scratch = SfzScratch::new("silent-pure");
        let (mut project, lead) = range_project(&[(0, 480, 60)]);
        let sfz_path = scratch.join("pure-silence.sfz");
        write_sfz(&sfz_path, &[(60, "*silence")]);
        bind_sampler(&mut project, lead, &sfz_path);
        let out = render_project_f32_with_assets(&project, sfz_options(), None, &[])
            .expect("纯 *silence* ⇒ 不拒绝");
        let (_, report) = &out.sfz_decoded[0];
        assert_eq!(report.decoded_samples, 0);
        assert!(report.unreadable_samples.is_empty(), "纯静音没有读失败");
        assert!(
            !out.samples.is_empty() && out.samples.iter().all(|sample| sample.to_bits() == 0),
            "纯静音必须全零"
        );
    }

    /// ⭐ T-FIX-1125：**未入图**的轨（产物里本来就不发声）⇒ 不拒绝
    /// （拒绝它没有意义 —— 与 `unrouted_tracks_are_named_and_change_no_sample`
    /// 同一条「未入图轨不参与渲染」的口径）。
    #[test]
    fn unrouted_sfz_track_with_no_readable_samples_is_not_refused() {
        use std::str::FromStr as _;
        use yeban_model::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig, MidiNote};

        fn ulid(tail: &str) -> EntityId {
            EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}"))
                .expect("夹具 ULID 必须是合法 Crockford Base32")
        }
        let scratch = SfzScratch::new("silent-unrouted");
        let (mut project, _lead) = range_project(&[(0, 480, 60)]);
        let orphan_id = ulid("RA");
        let clip_id = ulid("RB");
        let placement_id = ulid("RC");
        let mut orphan = TrackV3 {
            id: orphan_id,
            name: "未入图 SFZ".to_owned(),
            ..TrackV3::default()
        };
        orphan.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let mut notes = BTreeMap::new();
        let note_id = ulid("RD");
        notes.insert(
            note_id,
            MidiNote {
                velocity: 100,
                ..MidiNote::new(note_id, 0, 60, 480)
            },
        );
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "orphan-clip".to_owned(),
                content: ClipContent::Midi { notes },
            },
        );
        // ⛔ 注意：只 `insert_track`，**不**进路由图（无节点、无边）。
        project.insert_track(orphan).expect("插孤儿轨必须成功");
        let sfz_path = scratch.join("all-missing.sfz");
        write_sfz(&sfz_path, &[(60, "missing.wav")]);
        bind_sampler(&mut project, orphan_id, &sfz_path);
        let out = render_project_f32_with_assets(&project, sfz_options(), None, &[])
            .expect("未入图轨 ⇒ 不拒绝");
        assert_eq!(
            out.unrouted_tracks,
            vec![(orphan_id, "未入图 SFZ".to_owned())],
            "孤儿轨必须仍在未入图集里"
        );
    }

    /// ⭐ T-FIX-1125：拒绝判据的纯函数矩阵（不跑渲染，只断判定本身）。
    #[test]
    fn sfz_silent_track_refusal_decision_matrix() {
        use yeban_engine::sfz_instrument::NotationShiftSource;

        fn report(decoded: usize, unreadable: &[&str]) -> crate::sfz_load::SfzDecodeReport {
            crate::sfz_load::SfzDecodeReport {
                path: PathBuf::from("kit.sfz"),
                bytes: 128,
                regions: 2,
                referenced_sample_paths: vec!["a.wav".to_owned()],
                decoded_samples: decoded,
                missing_sample_paths: unreadable
                    .iter()
                    .map(|sample| (*sample).to_owned())
                    .collect(),
                not_loaded_sample_paths: Vec::new(),
                escaped_sample_paths: Vec::new(),
                silent_region_count: 2,
                builtin_silent_region_count: 0,
                unreadable_samples: unreadable
                    .iter()
                    .map(|sample| format!("{sample}: 不存在"))
                    .collect(),
                unreadable_sample_reasons: Vec::new(),
                plan_bytes: 0,
                notation: None,
                notation_shift: 0,
                notation_source: NotationShiftSource::None,
                declared_shifts: Vec::new(),
                key_range: None,
                unmatched_note_count: 0,
                unmatched_note_pitches: Vec::new(),
            }
        }
        // 三条全满足 ⇒ 拒绝。
        let error = sfz_silent_track_refusal("弦乐", &report(0, &["missing.wav"]), 3)
            .expect("三条全满足 ⇒ 必须拒绝");
        let WavExportError::Sfz(message) = &error else {
            panic!("必须是 `WavExportError::Sfz`（实得 {error:?}）");
        };
        assert!(message.contains("弦乐"), "必须点名轨名：{message}");
        assert!(
            message.contains("missing.wav"),
            "必须点名缺失样本：{message}"
        );
        // 有一份可读样本 ⇒ 不拒绝。
        assert!(
            sfz_silent_track_refusal("弦乐", &report(1, &["missing.wav"]), 3).is_none(),
            "有可读样本 ⇒ 不拒绝"
        );
        // 没有读失败（纯 *silence*）⇒ 不拒绝。
        assert!(
            sfz_silent_track_refusal("弦乐", &report(0, &[]), 3).is_none(),
            "没有读失败 ⇒ 不拒绝"
        );
        // 没有重叠音符 ⇒ 不拒绝。
        assert!(
            sfz_silent_track_refusal("弦乐", &report(0, &["missing.wav"]), 0).is_none(),
            "没有重叠音符 ⇒ 不拒绝"
        );
    }
}
